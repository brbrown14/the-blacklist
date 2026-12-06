//! The public read surface and the three public inserts
//! (`docs/06-public-api-web/`).
//!
//! Every statement here must work for role `bb_api_public`, which may only
//! `SELECT` from `entity`, `entity_alias`, `entity_resolved`, `site_stats` and
//! the `public_*` views, `EXECUTE` the public functions, and `INSERT` into
//! `dispute`, `tip` and `analysis_request` (migrations 0011 and 0018). In
//! particular there is no `RETURNING` on those inserts (it would need
//! `SELECT`), and nothing reads `assessment`, `claim`, `chunk`, `edge` or
//! `job` directly.

use bb_core::ids::{EntityId, JobId};
use bb_core::jobs::{AnalysisRun, AnalysisTrigger, JobPayload};
use bb_core::Result;
use serde_json::Value;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{Conn, DbResultExt};

// ---------------------------------------------------------------------------
// Session helpers
// ---------------------------------------------------------------------------

/// Sets `statement_timeout` for the current transaction only.
pub async fn set_local_statement_timeout(conn: &mut Conn, millis: u64) -> Result<()> {
    sqlx::query("SELECT set_config('statement_timeout', $1, true)")
        .bind(millis.to_string())
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Search
// ---------------------------------------------------------------------------

/// One search candidate, ranked.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct SearchHit {
    /// Entity ID.
    pub id: Uuid,
    /// Display name.
    pub canonical_name: String,
    /// Matching form of the display name.
    pub name_norm: String,
    /// Disambiguation text.
    pub disambiguation: Option<String>,
    /// ISO alpha-2 country.
    pub country: Option<String>,
    /// First active year.
    pub begin_year: Option<i16>,
    /// Last active year.
    pub end_year: Option<i16>,
    /// The alias that matched best.
    pub matched_alias: String,
    /// Whether the match was on the canonical name.
    pub primary_name: bool,
    /// Ranking score (`search.md`, "Ranking"). The tier is not an input.
    pub score: f64,
}

/// The smallest string that sorts (byte-wise) after every string starting
/// with `prefix`: the prefix with its last character incremented.
#[must_use]
pub fn prefix_upper_bound(prefix: &str) -> String {
    let mut chars: Vec<char> = prefix.chars().collect();
    while let Some(last) = chars.pop() {
        let mut next = u32::from(last) + 1;
        if (0xD800..=0xDFFF).contains(&next) {
            next = 0xE000;
        }
        if let Some(c) = char::from_u32(next) {
            chars.push(c);
            return chars.into_iter().collect();
        }
    }
    // Only reachable for an empty prefix or one made of U+10FFFF alone.
    format!("{prefix}\u{10FFFF}")
}

/// Name search over in-scope, active bands: prefix matches and (when `fuzzy`)
/// trigram matches on aliases and canonical names, best alias per entity,
/// ranked by name match and a small demand term (`search.md`).
pub async fn search_bands(
    conn: &mut Conn,
    q_norm: &str,
    fuzzy: bool,
    threshold: f32,
    country: Option<&str>,
    limit: i64,
) -> Result<Vec<SearchHit>> {
    let upper = prefix_upper_bound(q_norm);
    sqlx::query_as(
        "WITH cand AS (
           (SELECT a.entity_id, a.alias, a.alias_norm, 1.0::real AS sim, true AS is_prefix
              FROM entity_alias a
             WHERE a.alias_norm ~>=~ $1 AND a.alias_norm ~<~ $2
             LIMIT 500)
           UNION ALL
           (SELECT e.id, e.canonical_name, e.name_norm, 1.0::real, true
              FROM entity e
             WHERE e.name_norm ~>=~ $1 AND e.name_norm ~<~ $2
               AND e.kind = 'band' AND e.in_scope AND e.status = 'active'
             LIMIT 500)
           UNION ALL
           (SELECT a.entity_id, a.alias, a.alias_norm, similarity(a.alias_norm, $1)::real, false
              FROM entity_alias a
             WHERE $6::boolean AND a.alias_norm % $1 AND similarity(a.alias_norm, $1) >= $3::real
             LIMIT 500)
           UNION ALL
           (SELECT e.id, e.canonical_name, e.name_norm, similarity(e.name_norm, $1)::real, false
              FROM entity e
             WHERE $6::boolean AND e.name_norm % $1 AND similarity(e.name_norm, $1) >= $3::real
               AND e.kind = 'band' AND e.in_scope AND e.status = 'active'
             LIMIT 500)
         ),
         best AS (
           SELECT DISTINCT ON (entity_id) entity_id, alias, alias_norm, sim, is_prefix
             FROM cand
            ORDER BY entity_id, (alias_norm = $1) DESC, is_prefix DESC, sim DESC
         )
         SELECT e.id, e.canonical_name, e.name_norm, e.disambiguation, e.country::text AS country,
                e.begin_year, e.end_year,
                b.alias AS matched_alias,
                (b.alias_norm = e.name_norm) AS primary_name,
                (0.50::float8 * b.sim::float8
                 + 0.20::float8 * (b.alias_norm = $1)::int::float8
                 + 0.15::float8 * b.is_prefix::int::float8
                 + 0.05::float8 * (b.alias_norm = e.name_norm)::int::float8
                 + 0.10::float8 * LEAST(1.0::float8,
                                        ln(1 + GREATEST(e.search_demand, 0)::float8) / ln(501::float8))) AS score
           FROM best b
           JOIN entity e ON e.id = b.entity_id
          WHERE e.kind = 'band' AND e.in_scope AND e.status = 'active'
            AND ($4::text IS NULL OR e.country = $4::char(2))
          ORDER BY score DESC, e.canonical_name, e.id
          LIMIT $5",
    )
    .bind(q_norm)
    .bind(upper)
    .bind(threshold)
    .bind(country)
    .bind(limit.clamp(1, 500))
    .bind(fuzzy)
    .fetch_all(conn)
    .await
    .db()
}

/// How many in-scope, active bands share each matching-form name.
pub async fn same_name_counts(
    conn: &mut Conn,
    name_norms: &[String],
) -> Result<Vec<(String, i64)>> {
    if name_norms.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT name_norm, count(*) FROM entity
          WHERE kind = 'band' AND in_scope AND status = 'active' AND name_norm = ANY($1)
          GROUP BY name_norm",
    )
    .bind(name_norms)
    .fetch_all(conn)
    .await
    .db()
}

/// What the public may know about one entity's analysis.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct EntityState {
    /// Entity ID.
    pub id: Uuid,
    /// `published`, `pending` or `none`.
    pub state: String,
    /// Published tier, when published.
    pub tier: Option<i16>,
    /// Whether a person reviewed the published assessment.
    pub reviewed: Option<bool>,
}

/// Analysis state (and published tier) for several entities.
pub async fn entity_states(conn: &mut Conn, ids: &[Uuid]) -> Result<Vec<EntityState>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT u.id, COALESCE(s.state, 'none') AS state, pa.tier, pa.reviewed
           FROM unnest($1::uuid[]) AS u(id)
           CROSS JOIN LATERAL public_analysis_state(u.id) AS s
           LEFT JOIN public_assessment pa ON pa.entity_id = u.id",
    )
    .bind(ids)
    .fetch_all(conn)
    .await
    .db()
}

/// Analysis state of one entity: `published`, `pending` or `none`.
pub async fn analysis_state(conn: &mut Conn, entity_id: EntityId) -> Result<String> {
    let state: Option<String> = sqlx::query_scalar("SELECT state FROM public_analysis_state($1)")
        .bind(entity_id.0)
        .fetch_optional(conn)
        .await
        .db()?;
    Ok(state.unwrap_or_else(|| "none".to_owned()))
}

// ---------------------------------------------------------------------------
// Band profile
// ---------------------------------------------------------------------------

/// One alias shown on the band page.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PublicAlias {
    /// As written.
    pub alias: String,
    /// ISO 15924 script.
    pub script: Option<String>,
    /// Alias kind.
    pub kind: String,
}

/// Aliases of an entity other than its display name.
pub async fn aliases(
    conn: &mut Conn,
    entity_id: EntityId,
    canonical_name: &str,
) -> Result<Vec<PublicAlias>> {
    sqlx::query_as(
        "SELECT alias, script, kind FROM entity_alias
          WHERE entity_id = $1 AND alias <> $2
          ORDER BY array_position(ARRAY['primary','legal_name','former_name','alias','transliteration','abbreviation'], kind),
                   alias
          LIMIT 50",
    )
    .bind(entity_id.0)
    .bind(canonical_name)
    .fetch_all(conn)
    .await
    .db()
}

/// Another band with the same matching-form name.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SameName {
    /// Entity ID.
    pub id: Uuid,
    /// Display name.
    pub canonical_name: String,
    /// Disambiguation text.
    pub disambiguation: Option<String>,
    /// ISO alpha-2 country.
    pub country: Option<String>,
}

/// Other in-scope, active bands with the same matching-form name.
pub async fn same_name(
    conn: &mut Conn,
    entity_id: EntityId,
    name_norm: &str,
) -> Result<Vec<SameName>> {
    sqlx::query_as(
        "SELECT id, canonical_name, disambiguation, country::text AS country FROM entity
          WHERE kind = 'band' AND in_scope AND status = 'active' AND name_norm = $2 AND id <> $1
          ORDER BY search_demand DESC, id
          LIMIT 20",
    )
    .bind(entity_id.0)
    .bind(name_norm)
    .fetch_all(conn)
    .await
    .db()
}

/// One external profile link.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ExternalLink {
    /// `mb`, `wikidata`, `discogs`, `ma`, …
    pub source: String,
    /// ID at that source.
    pub external_id: String,
    /// Canonical page, when the connector stored one.
    pub url: Option<String>,
}

/// External profile links of an entity (`public_external_link`).
pub async fn external_links(conn: &mut Conn, entity_id: EntityId) -> Result<Vec<ExternalLink>> {
    sqlx::query_as(
        "SELECT source, external_id, url FROM public_external_link
          WHERE entity_id = $1 ORDER BY source, external_id LIMIT 30",
    )
    .bind(entity_id.0)
    .fetch_all(conn)
    .await
    .db()
}

/// The published assessment of an entity, as `public_assessment` shows it.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct PublicAssessment {
    /// Assessment ID.
    pub id: Uuid,
    /// Entity.
    pub entity_id: Uuid,
    /// Effective tier (override applied).
    pub tier: i16,
    /// Confidence 0–1.
    pub confidence: f32,
    /// Template summary with `[c:<claim_id>]` markers.
    pub summary: Option<String>,
    /// `template@<n>` or `human@<id>`.
    pub summary_version: Option<String>,
    /// Coverage block, passed through.
    pub coverage: Value,
    /// Public form of the rule trace, passed through.
    pub basis: Option<Value>,
    /// Public part of the temporal block, passed through.
    pub temporal: Option<Value>,
    /// Whether a person reviewed it.
    pub reviewed: bool,
    /// Whether a dispute is being investigated.
    pub under_dispute: bool,
    /// Ruleset version stamp.
    pub ruleset_version: Option<String>,
    /// Scorer version stamp.
    pub scorer_version: Option<String>,
    /// Stage model versions.
    pub model_versions: Value,
    /// Publication time.
    pub published_at: Option<OffsetDateTime>,
    /// Last change.
    pub updated_at: OffsetDateTime,
}

/// The published assessment of an entity, if any.
pub async fn assessment(conn: &mut Conn, entity_id: EntityId) -> Result<Option<PublicAssessment>> {
    sqlx::query_as(
        "SELECT id, entity_id, tier, confidence, summary, summary_version, coverage, basis, temporal,
                reviewed, under_dispute, ruleset_version, scorer_version, model_versions, published_at, updated_at
           FROM public_assessment WHERE entity_id = $1",
    )
    .bind(entity_id.0)
    .fetch_optional(conn)
    .await
    .db()
}

/// Claim counts of an assessment by claim type.
pub async fn claim_counts(conn: &mut Conn, assessment_id: Uuid) -> Result<Vec<(String, i64)>> {
    sqlx::query_as(
        "SELECT claim_type::text, count(*) FROM public_claim WHERE assessment_id = $1
          GROUP BY claim_type ORDER BY claim_type::text",
    )
    .bind(assessment_id)
    .fetch_all(conn)
    .await
    .db()
}

/// Number of distinct documents an assessment cites.
pub async fn cited_documents(conn: &mut Conn, assessment_id: Uuid) -> Result<i64> {
    sqlx::query_scalar("SELECT count(DISTINCT doc_id) FROM public_claim WHERE assessment_id = $1")
        .bind(assessment_id)
        .fetch_one(conn)
        .await
        .db()
}

/// How many of `claim_ids` belong to the (published) assessment.
pub async fn count_claims_in_assessment(
    conn: &mut Conn,
    assessment_id: Uuid,
    claim_ids: &[Uuid],
) -> Result<i64> {
    if claim_ids.is_empty() {
        return Ok(0);
    }
    sqlx::query_scalar(
        "SELECT count(DISTINCT id) FROM public_claim WHERE assessment_id = $1 AND id = ANY($2)",
    )
    .bind(assessment_id)
    .bind(claim_ids)
    .fetch_one(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// Evidence
// ---------------------------------------------------------------------------

/// One cited claim of a published assessment (`public_evidence`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct EvidenceRow {
    /// Claim ID.
    pub id: Uuid,
    /// `decisive`, `supporting` or `context`.
    pub role: String,
    /// Claim type.
    pub claim_type: String,
    /// Polarity.
    pub polarity: String,
    /// Verbatim quote.
    pub quote: String,
    /// Language of the quote.
    pub quote_lang: String,
    /// Machine translation, when it passed the faithfulness check.
    pub translation: Option<String>,
    /// S6 model version that translated.
    pub translation_model: Option<String>,
    /// Date of the event.
    pub event_date: Option<Date>,
    /// Precision of `event_date`.
    pub event_precision: String,
    /// Date used on the timeline.
    pub effective_date: Option<Date>,
    /// Precision of `effective_date`.
    pub effective_precision: String,
    /// `event`, `published` or `first_seen`.
    pub effective_source: String,
    /// Who the source attributes the statement to.
    pub attributed_to: Option<String>,
    /// Other entity the claim is about.
    pub related_entity_id: Option<Uuid>,
    /// Whether a reviewer approved the claim.
    pub human_reviewed: bool,
    /// Whether a reviewer wrote the claim.
    pub human_authored: Option<bool>,
    /// Source document.
    pub doc_id: Uuid,
    /// Source URL.
    pub source_url: String,
    /// Source domain.
    pub source_domain: String,
    /// Source title.
    pub source_title: Option<String>,
    /// Source publication time.
    pub source_published_at: Option<OffsetDateTime>,
    /// When the source was archived.
    pub source_fetched_at: OffsetDateTime,
    /// Reputation class of the source domain.
    pub source_reputation: String,
    /// Keyset part 1: 0 decisive, 1 supporting, 2 context.
    pub role_rank: i32,
    /// Keyset part 2: negated day number of the effective date (unknown last).
    pub date_rank: i32,
}

/// Position after which an evidence page starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvidenceKey {
    /// Role rank of the last row seen.
    pub role_rank: i32,
    /// Date rank of the last row seen.
    pub date_rank: i32,
    /// Claim ID of the last row seen.
    pub claim_id: Uuid,
}

/// One page of evidence: role, then effective date descending (unknown
/// last), then claim ID. `types` and `polarity` filter when given.
pub async fn evidence_page(
    conn: &mut Conn,
    assessment_id: Uuid,
    types: Option<&[String]>,
    polarity: Option<&str>,
    after: Option<EvidenceKey>,
    limit: i64,
) -> Result<Vec<EvidenceRow>> {
    sqlx::query_as(
        "SELECT * FROM (
           SELECT pe.id, pe.role, pe.claim_type::text AS claim_type, pe.polarity::text AS polarity,
                  pe.quote, pe.quote_lang, pe.translation, pe.translation_model,
                  pe.event_date, pe.event_precision::text AS event_precision,
                  pe.effective_date, pe.effective_precision::text AS effective_precision, pe.effective_source,
                  pe.attributed_to, pe.related_entity_id, pe.human_reviewed, pe.human_authored,
                  pe.doc_id, pe.source_url, pe.source_domain, pe.source_title,
                  pe.source_published_at, pe.source_fetched_at, pe.source_reputation::text AS source_reputation,
                  (CASE pe.role WHEN 'decisive' THEN 0 WHEN 'supporting' THEN 1 ELSE 2 END)::int AS role_rank,
                  (-(COALESCE(pe.effective_date, DATE '0001-01-01') - DATE '0001-01-01'))::int AS date_rank
             FROM public_evidence pe
            WHERE pe.assessment_id = $1
              AND ($2::text[] IS NULL OR pe.claim_type::text = ANY($2::text[]))
              AND ($3::text IS NULL OR pe.polarity::text = $3::text)
         ) x
         WHERE ($4::int IS NULL OR (x.role_rank, x.date_rank, x.id) > ($4::int, $5::int, $6::uuid))
         ORDER BY x.role_rank, x.date_rank, x.id
         LIMIT $7",
    )
    .bind(assessment_id)
    .bind(types)
    .bind(polarity)
    .bind(after.map(|k| k.role_rank))
    .bind(after.map(|k| k.date_rank))
    .bind(after.map(|k| k.claim_id))
    .bind(limit.clamp(1, 101))
    .fetch_all(conn)
    .await
    .db()
}

/// Name and kind of an entity that may be named publicly.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct EntityName {
    /// Entity ID.
    pub id: Uuid,
    /// Kind.
    pub kind: String,
    /// Display name.
    pub canonical_name: String,
}

/// Names of active, non-person entities (persons are never looked up, G-12).
pub async fn entity_names(conn: &mut Conn, ids: &[Uuid]) -> Result<Vec<EntityName>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT id, kind::text AS kind, canonical_name FROM entity
          WHERE id = ANY($1) AND status = 'active' AND kind <> 'person'",
    )
    .bind(ids)
    .fetch_all(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// History
// ---------------------------------------------------------------------------

/// One published version of an entity's assessment.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct HistoryRow {
    /// Effective tier.
    pub tier: i16,
    /// Why this version replaced the previous one.
    pub change_cause: Option<String>,
    /// Plain-words note (method changes).
    pub change_note: Option<String>,
    /// `published` or `superseded`.
    pub status: String,
    /// Start of the period.
    pub published_at: Option<OffsetDateTime>,
    /// End of the period.
    pub superseded_at: Option<OffsetDateTime>,
}

/// Published and superseded assessments of an entity in order; withdrawn
/// rows are left out (`api-spec.md`, history).
pub async fn history(conn: &mut Conn, entity_id: EntityId) -> Result<Vec<HistoryRow>> {
    sqlx::query_as(
        "SELECT tier, change_cause, change_note, status, published_at, superseded_at
           FROM public_rating_change
          WHERE entity_id = $1 AND status <> 'withdrawn'
          ORDER BY published_at
          LIMIT 500",
    )
    .bind(entity_id.0)
    .fetch_all(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// Graph
// ---------------------------------------------------------------------------

/// A direct edge between two public entities (`public_graph_edge`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct GraphEdgeRow {
    /// Source entity.
    pub src_id: Uuid,
    /// Destination entity.
    pub dst_id: Uuid,
    /// Edge kind.
    pub kind: String,
    /// Start date.
    pub start_date: Option<Date>,
    /// End date.
    pub end_date: Option<Date>,
    /// Release the link goes through.
    pub via_release_id: Option<Uuid>,
    /// Title of that release.
    pub via_name: Option<String>,
    /// Year of that release.
    pub via_year: Option<i16>,
    /// Connector that asserted the edge.
    pub source: String,
}

/// Direct edges with an endpoint in `ids`, at most `limit` rows.
pub async fn graph_edges(conn: &mut Conn, ids: &[Uuid], limit: i64) -> Result<Vec<GraphEdgeRow>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "(SELECT src_id, dst_id, kind, start_date, end_date, via_release_id, via_name, via_year, source
            FROM public_graph_edge WHERE src_id = ANY($1) LIMIT $2)
         UNION ALL
         (SELECT src_id, dst_id, kind, start_date, end_date, via_release_id, via_name, via_year, source
            FROM public_graph_edge WHERE dst_id = ANY($1) AND NOT (src_id = ANY($1)) LIMIT $2)
         LIMIT $2",
    )
    .bind(ids)
    .bind(limit.clamp(1, 10_000))
    .fetch_all(conn)
    .await
    .db()
}

/// Band–band links through shared members, as a count and no names (G-12).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SharedMembersRow {
    /// One band (in the set asked for).
    pub src_id: Uuid,
    /// The other band.
    pub dst_id: Uuid,
    /// Number of shared members.
    pub shared_members: Option<i64>,
}

/// Shared-member links of the bands in `ids`.
pub async fn shared_member_edges(
    conn: &mut Conn,
    ids: &[Uuid],
    limit: i64,
) -> Result<Vec<SharedMembersRow>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT src_id, dst_id, shared_members FROM public_edge
          WHERE kind = 'shared_member' AND src_id = ANY($1)
          LIMIT $2",
    )
    .bind(ids)
    .bind(limit.clamp(1, 10_000))
    .fetch_all(conn)
    .await
    .db()
}

/// A candidate graph node.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct GraphNodeRow {
    /// Entity ID.
    pub id: Uuid,
    /// Kind (never `person` or `release`).
    pub kind: String,
    /// Display name.
    pub canonical_name: String,
    /// Published tier, if any.
    pub tier: Option<i16>,
}

/// Active, non-person, non-release entities among `ids`, with their
/// published tier.
pub async fn graph_nodes(conn: &mut Conn, ids: &[Uuid]) -> Result<Vec<GraphNodeRow>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT e.id, e.kind::text AS kind, e.canonical_name, pa.tier
           FROM entity e
           LEFT JOIN public_assessment pa ON pa.entity_id = e.id
          WHERE e.id = ANY($1) AND e.status = 'active' AND e.kind NOT IN ('person', 'release')",
    )
    .bind(ids)
    .fetch_all(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// Sources
// ---------------------------------------------------------------------------

/// A cited source document (`public_source`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PublicSource {
    /// Document ID.
    pub id: Uuid,
    /// URL.
    pub url: String,
    /// Domain.
    pub domain: String,
    /// Title.
    pub title: Option<String>,
    /// Language.
    pub language: Option<String>,
    /// Publication time.
    pub published_at: Option<OffsetDateTime>,
    /// When it was archived.
    pub fetched_at: OffsetDateTime,
    /// SHA-256 of the archived body, hex.
    pub content_hash: String,
    /// Whether this is the latest snapshot of the URL.
    pub is_latest: bool,
    /// Reputation class of the domain.
    pub reputation: String,
}

/// A source document, if a published assessment cites it.
pub async fn source(conn: &mut Conn, doc_id: Uuid) -> Result<Option<PublicSource>> {
    sqlx::query_as(
        "SELECT id, url, domain, title, language, published_at, fetched_at, content_hash, is_latest,
                reputation::text AS reputation
           FROM public_source WHERE id = $1",
    )
    .bind(doc_id)
    .fetch_optional(conn)
    .await
    .db()
}

/// A cited span with its context (`public_excerpt`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Excerpt {
    /// Claim the span belongs to.
    pub claim_id: Option<Uuid>,
    /// Text before the quote.
    pub before: Option<String>,
    /// The quote.
    pub quote: Option<String>,
    /// Text after the quote.
    pub after: Option<String>,
    /// Heading path of the chunk.
    pub heading_path: Option<String>,
}

/// Excerpts of every public claim that cites `doc_id`, with at most
/// `context_chars` characters either side.
pub async fn source_excerpts(
    conn: &mut Conn,
    doc_id: Uuid,
    context_chars: i32,
) -> Result<Vec<Excerpt>> {
    sqlx::query_as(
        "SELECT x.claim_id, x.before, x.quote, x.after, x.heading_path
           FROM (SELECT DISTINCT pc.id FROM public_claim pc WHERE pc.doc_id = $1) c
           CROSS JOIN LATERAL public_excerpt(c.id, $2) AS x
          ORDER BY x.claim_id
          LIMIT 200",
    )
    .bind(doc_id)
    .bind(context_chars)
    .fetch_all(conn)
    .await
    .db()
}

/// Bands whose published assessments cite `doc_id`.
pub async fn source_cited_by(conn: &mut Conn, doc_id: Uuid) -> Result<Vec<EntityName>> {
    sqlx::query_as(
        "SELECT DISTINCT e.id, e.kind::text AS kind, e.canonical_name
           FROM public_claim pc
           JOIN entity e ON e.id = pc.entity_id
          WHERE pc.doc_id = $1 AND e.status = 'active' AND e.kind = 'band'
          ORDER BY e.canonical_name, e.id
          LIMIT 50",
    )
    .bind(doc_id)
    .fetch_all(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// Meta and sitemap
// ---------------------------------------------------------------------------

/// The public counters of `site_stats`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct SiteStats {
    /// Bands in the seed universe.
    pub bands_in_scope: i64,
    /// Bands with a published assessment.
    pub bands_assessed: i64,
    /// Published assessments by tier.
    pub per_tier: Value,
    /// When `maint.site_stats` last refreshed the row.
    pub updated_at: OffsetDateTime,
}

/// The single `site_stats` row.
pub async fn site_stats(conn: &mut Conn) -> Result<Option<SiteStats>> {
    sqlx::query_as(
        "SELECT bands_in_scope, bands_assessed, per_tier, updated_at FROM site_stats LIMIT 1",
    )
    .fetch_optional(conn)
    .await
    .db()
}

/// `provisional` or `reviewed` (W-14).
pub async fn method_status(conn: &mut Conn, min_serious: i32, min_other: i32) -> Result<String> {
    let status: Option<String> = sqlx::query_scalar("SELECT public_method_status($1, $2)")
        .bind(min_serious)
        .bind(min_other)
        .fetch_one(conn)
        .await
        .db()?;
    Ok(status.unwrap_or_else(|| "provisional".to_owned()))
}

/// One indexable band page.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SitemapRow {
    /// Entity ID.
    pub entity_id: Uuid,
    /// Display name (the slug is derived from it).
    pub canonical_name: String,
    /// `lastmod`.
    pub published_at: Option<OffsetDateTime>,
}

/// Band pages that may be indexed: published, reviewed by a person, not T0
/// and not under dispute (`seo-prerender.md`, indexing policy).
pub async fn sitemap_rows(conn: &mut Conn, limit: i64) -> Result<Vec<SitemapRow>> {
    sqlx::query_as(
        "SELECT pa.entity_id, e.canonical_name, pa.published_at
           FROM public_assessment pa
           JOIN entity e ON e.id = pa.entity_id
          WHERE e.kind = 'band' AND e.status = 'active'
            AND pa.reviewed AND pa.tier <> 0 AND NOT pa.under_dispute
          ORDER BY pa.entity_id
          LIMIT $1",
    )
    .bind(limit.clamp(1, 1_000_000))
    .fetch_all(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// Analysis requests and demand
// ---------------------------------------------------------------------------

/// Counts behind the request-analysis throttling steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RequestCounts {
    /// Requests by this client since the cut-off.
    pub by_client: i64,
    /// Requests for this entity since the cut-off.
    pub by_entity: i64,
    /// Requests by this client for this entity.
    pub by_client_entity: i64,
    /// Distinct clients that asked for this entity.
    pub distinct_clients: i64,
    /// Distinct entities asked for by anyone (the daily budget).
    pub distinct_entities: i64,
}

/// Counts of `analysis_request` rows since `since`.
pub async fn analysis_request_counts(
    conn: &mut Conn,
    client_hash: &[u8],
    entity_id: EntityId,
    since: OffsetDateTime,
) -> Result<RequestCounts> {
    let (by_client, by_entity): (Option<i64>, Option<i64>) =
        sqlx::query_as("SELECT by_client, by_entity FROM count_analysis_requests($1, $2, $3)")
            .bind(client_hash)
            .bind(entity_id.0)
            .bind(since)
            .fetch_one(&mut *conn)
            .await
            .db()?;
    let (by_client_entity, distinct_clients, distinct_entities): (Option<i64>, Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT by_client_entity, distinct_clients, distinct_entities FROM analysis_request_demand($1, $2, $3)",
    )
    .bind(client_hash)
    .bind(entity_id.0)
    .bind(since)
    .fetch_one(conn)
    .await
    .db()?;
    Ok(RequestCounts {
        by_client: by_client.unwrap_or(0),
        by_entity: by_entity.unwrap_or(0),
        by_client_entity: by_client_entity.unwrap_or(0),
        distinct_clients: distinct_clients.unwrap_or(0),
        distinct_entities: distinct_entities.unwrap_or(0),
    })
}

/// Records one analysis request.
pub async fn insert_analysis_request(
    conn: &mut Conn,
    entity_id: EntityId,
    client_hash: &[u8],
    requested_at: OffsetDateTime,
) -> Result<()> {
    sqlx::query("INSERT INTO analysis_request (id, entity_id, requested_at, client_hash) VALUES ($1, $2, $3, $4)")
        .bind(Uuid::now_v7())
        .bind(entity_id.0)
        .bind(requested_at)
        .bind(client_hash)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// Enqueues `analysis.run` for a public request through
/// `enqueue_public_job`. The payload and the dedup key are those of
/// [`AnalysisRun`] with trigger `public_request`. Returns the job ID, or
/// `None` when an identical job is already running.
pub async fn enqueue_public_analysis(
    conn: &mut Conn,
    entity_id: EntityId,
    priority: i16,
    trace_parent: Option<&str>,
) -> Result<Option<JobId>> {
    let run = AnalysisRun::new(entity_id, AnalysisTrigger::PublicRequest);
    let payload = serde_json::to_value(&run)?;
    let dedup_key = run
        .dedup_key()
        .unwrap_or_else(|| format!("{}:{}", <AnalysisRun as JobPayload>::KIND, entity_id));
    let id: Option<Uuid> =
        sqlx::query_scalar("SELECT enqueue_public_job($1, $2, $3, $4::smallint, $5, $6)")
            .bind(Uuid::now_v7())
            .bind(<AnalysisRun as JobPayload>::KIND)
            .bind(payload)
            .bind(priority)
            .bind(dedup_key)
            .bind(trace_parent)
            .fetch_one(conn)
            .await
            .db()?;
    Ok(id.map(JobId))
}

/// Adds batched page-view and request counts to `entity.search_demand`.
pub async fn bump_search_demand(conn: &mut Conn, ids: &[Uuid], counts: &[i32]) -> Result<()> {
    if ids.is_empty() || ids.len() != counts.len() {
        return Ok(());
    }
    sqlx::query("SELECT bump_search_demand($1, $2)")
        .bind(ids)
        .bind(counts)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Disputes and tips
// ---------------------------------------------------------------------------

/// Counts behind the per-client and per-entity caps on the forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SubmissionCounts {
    /// Disputes by this client since the cut-off.
    pub disputes_by_client: i64,
    /// Open disputes by this client for this entity since the cut-off.
    pub open_disputes_by_client_entity: i64,
    /// Tips by this client since the cut-off.
    pub tips_by_client: i64,
    /// Disputes for this entity in the flood window.
    pub disputes_for_entity: i64,
    /// Tips for this entity in the flood window.
    pub tips_for_entity: i64,
}

/// Counts of `dispute` and `tip` rows (`count_public_submissions`).
pub async fn submission_counts(
    conn: &mut Conn,
    client_hash: &[u8],
    entity_id: Option<Uuid>,
    since: OffsetDateTime,
    flood_since: OffsetDateTime,
) -> Result<SubmissionCounts> {
    let row: (Option<i64>, Option<i64>, Option<i64>, Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT disputes_by_client, open_disputes_by_client_entity, tips_by_client, disputes_for_entity, tips_for_entity
           FROM count_public_submissions($1, $2, $3, $4)",
    )
    .bind(client_hash)
    .bind(entity_id)
    .bind(since)
    .bind(flood_since)
    .fetch_one(conn)
    .await
    .db()?;
    Ok(SubmissionCounts {
        disputes_by_client: row.0.unwrap_or(0),
        open_disputes_by_client_entity: row.1.unwrap_or(0),
        tips_by_client: row.2.unwrap_or(0),
        disputes_for_entity: row.3.unwrap_or(0),
        tips_for_entity: row.4.unwrap_or(0),
    })
}

/// A dispute as the public submits it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDispute {
    /// Primary key (`UUIDv7`).
    pub id: Uuid,
    /// Bearer reference shown once to the submitter.
    pub public_ref: String,
    /// Disputed entity.
    pub entity_id: Uuid,
    /// Disputed (published) assessment.
    pub assessment_id: Uuid,
    /// Disputed claims of that assessment.
    pub claim_ids: Vec<Uuid>,
    /// `band_member`, `representative` or `third_party`.
    pub claimant_role: String,
    /// Encrypted contact address.
    pub contact_enc: Option<Vec<u8>>,
    /// Plain-text body.
    pub body: String,
    /// Evidence URLs (stored as text, never fetched by the API).
    pub evidence_urls: Vec<String>,
    /// Decision due date.
    pub sla_due_at: OffsetDateTime,
    /// Daily-salted client hash.
    pub client_hash: Vec<u8>,
    /// Submission time.
    pub created_at: OffsetDateTime,
}

/// Inserts a dispute with status `open`. A `public_ref` collision is a
/// `Conflict`; the caller retries with a fresh reference.
pub async fn insert_dispute(conn: &mut Conn, d: &NewDispute) -> Result<()> {
    sqlx::query(
        "INSERT INTO dispute (id, public_ref, entity_id, assessment_id, claim_ids, claimant_role, contact_enc,
                              body, evidence_urls, sla_due_at, client_hash, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $12)",
    )
    .bind(d.id)
    .bind(&d.public_ref)
    .bind(d.entity_id)
    .bind(d.assessment_id)
    .bind(&d.claim_ids)
    .bind(&d.claimant_role)
    .bind(&d.contact_enc)
    .bind(&d.body)
    .bind(&d.evidence_urls)
    .bind(d.sla_due_at)
    .bind(&d.client_hash)
    .bind(d.created_at)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// What the holder of a `public_ref` may see.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct DisputeStatusRow {
    /// The reference.
    pub public_ref: String,
    /// Status.
    pub status: String,
    /// Submission time.
    pub created_at: OffsetDateTime,
    /// Decision due date.
    pub sla_due_at: Option<OffsetDateTime>,
    /// Resolution time.
    pub resolved_at: Option<OffsetDateTime>,
    /// Public-facing resolution text.
    pub resolution_public: Option<String>,
}

/// Status of a dispute by its bearer reference.
pub async fn dispute_status(conn: &mut Conn, public_ref: &str) -> Result<Option<DisputeStatusRow>> {
    sqlx::query_as(
        "SELECT public_ref, status::text AS status, created_at, sla_due_at, resolved_at, resolution_public
           FROM public_dispute_status WHERE public_ref = $1",
    )
    .bind(public_ref)
    .fetch_optional(conn)
    .await
    .db()
}

/// A tip as the public submits it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTip {
    /// Primary key (`UUIDv7`).
    pub id: Uuid,
    /// Entity the tip is about, when known.
    pub entity_id: Option<Uuid>,
    /// Free-text entity name otherwise.
    pub entity_name: Option<String>,
    /// URL of the lead (stored as text, never fetched by the API).
    pub url: String,
    /// Plain-text note.
    pub note: Option<String>,
    /// Daily-salted client hash.
    pub client_hash: Vec<u8>,
    /// Submission time.
    pub created_at: OffsetDateTime,
}

/// Inserts a tip with status `new`.
pub async fn insert_tip(conn: &mut Conn, t: &NewTip) -> Result<()> {
    sqlx::query(
        "INSERT INTO tip (id, entity_id, entity_name_text, url, note, client_hash, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $7)",
    )
    .bind(t.id)
    .bind(t.entity_id)
    .bind(&t.entity_name)
    .bind(&t.url)
    .bind(&t.note)
    .bind(&t.client_hash)
    .bind(t.created_at)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upper_bound_increments_the_last_character() {
        assert_eq!(prefix_upper_bound("dark"), "darl");
        assert_eq!(prefix_upper_bound("a"), "b");
        assert_eq!(prefix_upper_bound("ab\u{10FFFF}"), "ac");
        assert!(prefix_upper_bound("мот").as_str() > "мот");
    }

    #[test]
    fn upper_bound_covers_every_extension() {
        let p = "burz";
        let hi = prefix_upper_bound(p);
        for s in ["burz", "burzum", "burz\u{10FFFF}zz", "burzż"] {
            assert!(s >= p && s < hi.as_str(), "{s}");
        }
        assert!("bus" >= hi.as_str());
        assert!("bury" < p);
    }

    #[test]
    fn upper_bound_skips_surrogates() {
        assert_eq!(prefix_upper_bound("\u{D7FF}"), "\u{E000}");
    }
}
