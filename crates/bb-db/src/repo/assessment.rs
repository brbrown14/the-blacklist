//! `assessment`, `assessment_claim`, and the read side of scoring
//! (`docs/04-analysis-engine/scoring.md`, `assessment-lifecycle.md`).
//!
//! Scoring reads claims **only** through the `usable_claim` view
//! ([`usable_claims`]); its predicate is never repeated here.
//!
//! An `assessment` row is immutable in its judgement fields once written.
//! Change happens by writing a new row and moving statuses; the functions
//! below are those moves. Every status change is conditional on the status it
//! expects, so a handler that runs twice does nothing the second time.

use bb_core::enums::{
    AssessmentStatus, ChangeCause, ClaimPolarity, ClaimRole, ClaimType, DatePrecision,
    EffectiveSource, ReputationTier, ReviewStatus,
};
use bb_core::ids::{AssessmentId, ClaimId, DocId, EntityId, RunId, StaffId};
use bb_core::time::PartialDate;
use bb_core::{Error, Result, Tier};
use serde_json::{json, Value};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use super::audit::{self, AuditEntry};
use super::graph;
use crate::{channels, Conn, DbResultExt};

// ---------------------------------------------------------------------------
// Claims for scoring
// ---------------------------------------------------------------------------

/// A usable claim with what scoring needs to know about its source.
#[derive(Debug, Clone, PartialEq)]
pub struct ScoringClaim {
    /// Claim ID.
    pub id: ClaimId,
    /// Claim type.
    pub claim_type: ClaimType,
    /// Polarity.
    pub polarity: ClaimPolarity,
    /// Verbatim quote.
    pub quote: String,
    /// Language of the quote.
    pub quote_lang: String,
    /// Machine translation that passed S6's check, if any.
    pub translation: Option<String>,
    /// Date of the event the claim describes (S2 `DATE` span).
    pub event: Option<PartialDate>,
    /// Effective date (event, else published, else first seen).
    pub effective: Option<PartialDate>,
    /// Which date `effective` is.
    pub effective_source: EffectiveSource,
    /// Citing document.
    pub doc_id: DocId,
    /// When the citing document was published, if known.
    pub doc_published_at: Option<OffsetDateTime>,
    /// When the citing document was first fetched.
    pub doc_first_seen_at: OffsetDateTime,
    /// Connector that fetched the document.
    pub connector: String,
    /// Source domain.
    pub domain: String,
    /// Reputation class of the domain.
    pub reputation: ReputationTier,
    /// Weight of the domain, 0–1.
    pub weight: f32,
    /// Independence group of the domain.
    pub independence_group: String,
    /// `source_domain.enabled`; claims from disabled domains are ignored
    /// (HR-00).
    pub domain_enabled: bool,
    /// Speaker the statement is attributed to.
    pub attributed_to: Option<String>,
    /// Related entity (label, festival, organisation, other band).
    pub related_entity_id: Option<EntityId>,
    /// Its display name, from the entity table.
    pub related_entity_name: Option<String>,
    /// Calibrated S3 probability of the chosen type.
    pub extract_confidence: Option<f32>,
    /// S5 entailment probability.
    pub p_entail: Option<f32>,
    /// Review status (never `rejected` here).
    pub review_status: ReviewStatus,
    /// Whether a reviewer wrote the claim.
    pub human_authored: bool,
    /// Stage model versions that produced the claim.
    pub model_versions: Value,
    /// When the claim row was created.
    pub created_at: OffsetDateTime,
}

impl ScoringClaim {
    /// Whether a reviewer approved the claim.
    #[must_use]
    pub fn approved(&self) -> bool {
        self.review_status == ReviewStatus::Approved
    }
}

#[derive(Debug, sqlx::FromRow)]
struct ClaimRow {
    id: Uuid,
    claim_type: String,
    polarity: String,
    quote: String,
    quote_lang: String,
    translation: Option<String>,
    event_date: Option<Date>,
    event_precision: String,
    effective_date: Option<Date>,
    effective_precision: String,
    effective_source: String,
    doc_id: Uuid,
    attributed_to: Option<String>,
    related_entity_id: Option<Uuid>,
    related_entity_name: Option<String>,
    extract_confidence: Option<f32>,
    verify_scores: Option<Value>,
    review_status: String,
    model_versions: Value,
    created_at: OffsetDateTime,
    doc_published_at: Option<OffsetDateTime>,
    doc_first_seen_at: OffsetDateTime,
    connector: String,
    domain: String,
    reputation: String,
    weight: f32,
    independence_group: String,
    domain_enabled: bool,
}

fn partial(date: Option<Date>, precision: &str) -> Result<Option<PartialDate>> {
    let precision: DatePrecision = precision.parse()?;
    Ok(date.map(|date| PartialDate {
        date,
        // A stored date with precision `unknown` is still a date; treat it
        // as known to the year, the coarsest real precision.
        precision: if precision == DatePrecision::Unknown {
            DatePrecision::Year
        } else {
            precision
        },
    }))
}

impl TryFrom<ClaimRow> for ScoringClaim {
    type Error = Error;

    fn try_from(r: ClaimRow) -> Result<Self> {
        #[allow(clippy::cast_possible_truncation)]
        let p_entail = r
            .verify_scores
            .as_ref()
            .and_then(|v| v.get("p_entail"))
            .and_then(Value::as_f64)
            .map(|p| p as f32);
        let human_authored =
            r.model_versions.get("author").and_then(Value::as_str) == Some("human");
        Ok(Self {
            id: ClaimId(r.id),
            claim_type: r.claim_type.parse()?,
            polarity: r.polarity.parse()?,
            quote: r.quote,
            quote_lang: r.quote_lang,
            translation: r.translation.filter(|t| !t.trim().is_empty()),
            event: partial(r.event_date, &r.event_precision)?,
            effective: partial(r.effective_date, &r.effective_precision)?,
            effective_source: r.effective_source.parse()?,
            doc_id: DocId(r.doc_id),
            doc_published_at: r.doc_published_at,
            doc_first_seen_at: r.doc_first_seen_at,
            connector: r.connector,
            domain: r.domain,
            reputation: r.reputation.parse()?,
            weight: r.weight,
            independence_group: r.independence_group,
            domain_enabled: r.domain_enabled,
            attributed_to: r.attributed_to.filter(|t| !t.trim().is_empty()),
            related_entity_id: r.related_entity_id.map(EntityId),
            related_entity_name: r.related_entity_name,
            extract_confidence: r.extract_confidence,
            p_entail,
            review_status: r.review_status.parse()?,
            human_authored,
            model_versions: r.model_versions,
            created_at: r.created_at,
        })
    }
}

/// The usable claims about an entity (already resolved to its survivor),
/// with their source's reputation, weight and independence group. Ordered by
/// claim ID so that scoring is deterministic.
pub async fn usable_claims(conn: &mut Conn, entity_id: EntityId) -> Result<Vec<ScoringClaim>> {
    let rows: Vec<ClaimRow> = sqlx::query_as(
        "SELECT uc.id, uc.claim_type::text AS claim_type, uc.polarity::text AS polarity,
                uc.quote, uc.quote_lang, uc.translation,
                uc.event_date, uc.event_precision::text AS event_precision,
                uc.effective_date, uc.effective_precision::text AS effective_precision, uc.effective_source,
                uc.doc_id, uc.attributed_to, uc.related_entity_id, re.canonical_name AS related_entity_name,
                uc.extract_confidence, uc.verify_scores, uc.review_status::text AS review_status,
                uc.model_versions, uc.created_at,
                s.published_at AS doc_published_at, s.first_seen_at AS doc_first_seen_at, s.connector, s.domain,
                sd.reputation::text AS reputation, sd.weight, sd.independence_group, sd.enabled AS domain_enabled
         FROM usable_claim uc
         JOIN source_doc s     ON s.id = uc.doc_id
         JOIN source_domain sd ON sd.domain = s.domain
         LEFT JOIN entity re   ON re.id = uc.related_entity_id
         WHERE uc.subject_entity_id = $1
         ORDER BY uc.id",
    )
    .bind(entity_id.0)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(ScoringClaim::try_from).collect()
}

/// Which of some claims are still in `usable_claim`.
pub async fn still_usable(conn: &mut Conn, claim_ids: &[ClaimId]) -> Result<Vec<ClaimId>> {
    if claim_ids.is_empty() {
        return Ok(Vec::new());
    }
    let raw: Vec<Uuid> = claim_ids.iter().map(|c| c.0).collect();
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM usable_claim WHERE id = ANY($1)")
        .bind(&raw)
        .fetch_all(conn)
        .await
        .db()?;
    Ok(ids.into_iter().map(ClaimId).collect())
}

// ---------------------------------------------------------------------------
// Coverage and verification context
// ---------------------------------------------------------------------------

/// Documents about an entity from one connector.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct SourceCoverage {
    /// Connector name.
    pub source: String,
    /// Latest parsed documents linked to the entity.
    pub documents: i64,
    /// Languages of those documents.
    pub languages: Vec<String>,
    /// Most recent fetch.
    pub last_fetched_at: Option<OffsetDateTime>,
}

/// The latest finished analysis run of an entity.
#[derive(Debug, Clone, PartialEq)]
pub struct LatestRun {
    /// Run ID.
    pub id: RunId,
    /// Why it ran (`new_evidence`, `version_change`, …).
    pub trigger: String,
    /// Stage model versions of the run.
    pub model_versions: Value,
    /// Whether no chunk passed the S1 gate.
    pub short_circuit: bool,
    /// When it finished.
    pub finished_at: Option<OffsetDateTime>,
    /// `wrong_subject` verdicts among the run's claims.
    pub wrong_subject: i64,
    /// Whether a chunk of the run matched an injection pattern.
    pub injection_suspect: bool,
}

/// Everything scoring needs besides claims and the graph.
#[derive(Debug, Clone, PartialEq)]
pub struct ScoringContext {
    /// Documents per connector.
    pub sources: Vec<SourceCoverage>,
    /// Whether a document *about* the entity (a profile) exists.
    pub has_profile_doc: bool,
    /// Connectors that fetched for, or hold documents about, the entity.
    pub connectors_checked: i64,
    /// Documents about the entity published since the given date.
    pub docs_recent: i64,
    /// Other active entities of the same kind with the same matching name.
    pub same_name_entities: i64,
    /// Claims about the entity that carry a verdict.
    pub verified_total: i64,
    /// Of those, the ones whose verdict is not `supported`.
    pub not_supported: i64,
    /// Claims a reviewer rejected.
    pub rejected_by_reviewer: i64,
    /// Strongest Last.fm weak signal, when one exists.
    pub lastfm_tag_weight: Option<f64>,
    /// Latest finished run.
    pub latest_run: Option<LatestRun>,
}

/// Loads the coverage and verification context of an entity. `recent_since`
/// is the start of the "recent activity" window (24 months before now).
pub async fn scoring_context(
    conn: &mut Conn,
    entity_id: EntityId,
    recent_since: OffsetDateTime,
) -> Result<ScoringContext> {
    let sources: Vec<SourceCoverage> = sqlx::query_as(
        "SELECT s.connector AS source, count(*) AS documents,
                COALESCE(array_agg(DISTINCT s.language) FILTER (WHERE s.language IS NOT NULL AND s.language <> 'und'),
                         '{}'::text[]) AS languages,
                max(s.fetched_at) AS last_fetched_at
         FROM doc_entity de
         JOIN source_doc s ON s.id = de.doc_id
         WHERE de.entity_id = $1 AND s.is_latest AND s.parse_status = 'parsed'
         GROUP BY s.connector
         ORDER BY s.connector",
    )
    .bind(entity_id.0)
    .fetch_all(&mut *conn)
    .await
    .db()?;

    let (has_profile_doc, connectors_checked, docs_recent, same_name_entities): (bool, i64, i64, i64) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM doc_entity de WHERE de.entity_id = $1 AND de.relation = 'about'),
                (SELECT count(*) FROM (
                   SELECT cs.connector FROM crawl_state cs WHERE cs.entity_id = $1 AND cs.last_fetched_at IS NOT NULL
                   UNION
                   SELECT s.connector FROM doc_entity de JOIN source_doc s ON s.id = de.doc_id WHERE de.entity_id = $1
                 ) c),
                (SELECT count(*) FROM doc_entity de JOIN source_doc s ON s.id = de.doc_id
                  WHERE de.entity_id = $1 AND s.is_latest AND s.published_at >= $2),
                (SELECT count(*) FROM entity o JOIN entity me ON me.id = $1
                  WHERE o.name_norm = me.name_norm AND o.kind = me.kind AND o.status = 'active' AND o.id <> me.id)",
    )
    .bind(entity_id.0)
    .bind(recent_since)
    .fetch_one(&mut *conn)
    .await
    .db()?;

    let (verified_total, not_supported, rejected_by_reviewer): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE verdict IS NOT NULL),
                count(*) FILTER (WHERE verdict IS NOT NULL AND verdict <> 'supported'),
                count(*) FILTER (WHERE review_status = 'rejected')
         FROM claim WHERE subject_entity_id = $1",
    )
    .bind(entity_id.0)
    .fetch_one(&mut *conn)
    .await
    .db()?;

    let lastfm_tag_weight: Option<f64> = sqlx::query_scalar(
        "SELECT max(value)::float8 FROM weak_label WHERE entity_id = $1 AND source = 'lastfm'",
    )
    .bind(entity_id.0)
    .fetch_one(&mut *conn)
    .await
    .db()?;

    let run: Option<(Uuid, String, Value, Value, Option<OffsetDateTime>, i64, bool)> = sqlx::query_as(
        "SELECT r.id, r.trigger, r.model_versions, r.stats, r.finished_at,
                (SELECT count(*) FROM claim c WHERE c.run_id = r.id AND c.verdict = 'wrong_subject'),
                EXISTS (SELECT 1 FROM run_chunk rc WHERE rc.run_id = r.id AND rc.injection_suspect)
         FROM analysis_run r
         WHERE r.entity_id = $1 AND r.status = 'done'
         ORDER BY r.created_at DESC
         LIMIT 1",
    )
    .bind(entity_id.0)
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    let latest_run = run.map(
        |(id, trigger, model_versions, stats, finished_at, wrong_subject, injection_suspect)| {
            let short_circuit = stats
                .get("short_circuit")
                .or_else(|| stats.get("retrieval").and_then(|r| r.get("short_circuit")))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            LatestRun {
                id: RunId(id),
                trigger,
                model_versions,
                short_circuit,
                finished_at,
                wrong_subject,
                injection_suspect,
            }
        },
    );

    Ok(ScoringContext {
        sources,
        has_profile_doc,
        connectors_checked,
        docs_recent,
        same_name_entities,
        verified_total,
        not_supported,
        rejected_by_reviewer,
        lastfm_tag_weight,
        latest_run,
    })
}

// ---------------------------------------------------------------------------
// Assessment rows
// ---------------------------------------------------------------------------

const COLS: &str = "id, entity_id, run_id, tier, model_tier, score, confidence, features, rule_trace, summary, coverage, \
                    status::text AS status, override_tier, override_reason, ruleset_version, scorer_version, \
                    summary_version, model_versions, change_cause, change_note, publish_hold, withdrawn_reason, \
                    reviewed_by, second_reviewed_by, published_at, superseded_at, created_at, updated_at";

#[derive(Debug, sqlx::FromRow)]
struct Row {
    id: Uuid,
    entity_id: Uuid,
    run_id: Option<Uuid>,
    tier: i16,
    model_tier: Option<i16>,
    score: Option<f32>,
    confidence: f32,
    features: Value,
    rule_trace: Value,
    summary: Option<String>,
    coverage: Value,
    status: String,
    override_tier: Option<i16>,
    override_reason: Option<String>,
    ruleset_version: Option<String>,
    scorer_version: Option<String>,
    summary_version: Option<String>,
    model_versions: Value,
    change_cause: Option<String>,
    change_note: Option<String>,
    publish_hold: bool,
    withdrawn_reason: Option<String>,
    reviewed_by: Option<Uuid>,
    second_reviewed_by: Option<Uuid>,
    published_at: Option<OffsetDateTime>,
    superseded_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

/// One row of `assessment`.
#[derive(Debug, Clone, PartialEq)]
pub struct Assessment {
    /// Primary key.
    pub id: AssessmentId,
    /// Assessed entity.
    pub entity_id: EntityId,
    /// Run that produced new claims, if any.
    pub run_id: Option<RunId>,
    /// Tier computed by rules and scorer.
    pub tier: Tier,
    /// Tier the scorer proposed (the rule ceiling in `rules-only` mode).
    pub model_tier: Option<Tier>,
    /// Calibrated `p_serious`; `None` in `rules-only` mode.
    pub score: Option<f32>,
    /// Confidence, 0–1.
    pub confidence: f32,
    /// Feature vector by name.
    pub features: Value,
    /// Rule trace (internal), with the public `public_basis` and `temporal`
    /// projections inside.
    pub rule_trace: Value,
    /// Template summary with `[c:<claim_id>]` markers.
    pub summary: Option<String>,
    /// Coverage object, public as is.
    pub coverage: Value,
    /// Lifecycle status.
    pub status: AssessmentStatus,
    /// Reviewer override.
    pub override_tier: Option<Tier>,
    /// Its reason.
    pub override_reason: Option<String>,
    /// Hard-rules version.
    pub ruleset_version: Option<String>,
    /// Scorer version or `rules-only`.
    pub scorer_version: Option<String>,
    /// `template@<n>`.
    pub summary_version: Option<String>,
    /// Stage model versions of the latest run.
    pub model_versions: Value,
    /// Why this row replaced the previous published one.
    pub change_cause: Option<ChangeCause>,
    /// Note for `method_change`.
    pub change_note: Option<String>,
    /// Blocks publication until a reviewer clears it.
    pub publish_hold: bool,
    /// Why the row was withdrawn.
    pub withdrawn_reason: Option<String>,
    /// Reviewer who published or marked it reviewed.
    pub reviewed_by: Option<StaffId>,
    /// Second approver (T4).
    pub second_reviewed_by: Option<StaffId>,
    /// Publication time.
    pub published_at: Option<OffsetDateTime>,
    /// When a successor replaced it.
    pub superseded_at: Option<OffsetDateTime>,
    /// Creation time.
    pub created_at: OffsetDateTime,
    /// Last change.
    pub updated_at: OffsetDateTime,
}

impl Assessment {
    /// `COALESCE(override_tier, tier)`.
    #[must_use]
    pub fn effective_tier(&self) -> Tier {
        self.override_tier.unwrap_or(self.tier)
    }

    /// `rule_trace.fingerprint`.
    #[must_use]
    pub fn fingerprint(&self) -> Option<&str> {
        self.rule_trace.get("fingerprint").and_then(Value::as_str)
    }

    /// `rule_trace.review_reasons`.
    #[must_use]
    pub fn review_reasons(&self) -> Vec<String> {
        self.rule_trace
            .get("review_reasons")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl TryFrom<Row> for Assessment {
    type Error = Error;

    fn try_from(r: Row) -> Result<Self> {
        Ok(Self {
            id: AssessmentId(r.id),
            entity_id: EntityId(r.entity_id),
            run_id: r.run_id.map(RunId),
            tier: Tier::new(r.tier)?,
            model_tier: r.model_tier.map(Tier::new).transpose()?,
            score: r.score,
            confidence: r.confidence,
            features: r.features,
            rule_trace: r.rule_trace,
            summary: r.summary,
            coverage: r.coverage,
            status: r.status.parse()?,
            override_tier: r.override_tier.map(Tier::new).transpose()?,
            override_reason: r.override_reason,
            ruleset_version: r.ruleset_version,
            scorer_version: r.scorer_version,
            summary_version: r.summary_version,
            model_versions: r.model_versions,
            change_cause: r.change_cause.as_deref().map(str::parse).transpose()?,
            change_note: r.change_note,
            publish_hold: r.publish_hold,
            withdrawn_reason: r.withdrawn_reason,
            reviewed_by: r.reviewed_by.map(StaffId),
            second_reviewed_by: r.second_reviewed_by.map(StaffId),
            published_at: r.published_at,
            superseded_at: r.superseded_at,
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
    }
}

/// Takes the transaction-level lock that serialises lifecycle work on one
/// entity's assessments (scoring inserts, publish-or-queue, publish,
/// withdraw). Released at commit or rollback.
pub async fn lock_entity(conn: &mut Conn, entity_id: EntityId) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('bb_assessment:' || $1::text, 0))")
        .bind(entity_id.0.to_string())
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// One assessment by ID.
pub async fn get(conn: &mut Conn, id: AssessmentId) -> Result<Option<Assessment>> {
    let row: Option<Row> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM assessment WHERE id = $1"
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(Assessment::try_from).transpose()
}

/// One assessment by ID, locked `FOR UPDATE`.
pub async fn get_for_update(conn: &mut Conn, id: AssessmentId) -> Result<Option<Assessment>> {
    let row: Option<Row> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM assessment WHERE id = $1 FOR UPDATE"
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(Assessment::try_from).transpose()
}

/// The entity's currently published assessment (held or not).
pub async fn published_for(conn: &mut Conn, entity_id: EntityId) -> Result<Option<Assessment>> {
    let row: Option<Row> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM assessment WHERE entity_id = $1 AND status = 'published'"
    )))
    .bind(entity_id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(Assessment::try_from).transpose()
}

/// The entity's newest `draft` or `in_review` assessment.
pub async fn newest_open(conn: &mut Conn, entity_id: EntityId) -> Result<Option<Assessment>> {
    let row: Option<Row> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM assessment
         WHERE entity_id = $1 AND status IN ('draft', 'in_review')
         ORDER BY created_at DESC, id DESC LIMIT 1"
    )))
    .bind(entity_id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(Assessment::try_from).transpose()
}

/// The entity's newest assessment of any status.
pub async fn newest_any(conn: &mut Conn, entity_id: EntityId) -> Result<Option<Assessment>> {
    let row: Option<Row> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM assessment WHERE entity_id = $1 ORDER BY created_at DESC, id DESC LIMIT 1"
    )))
    .bind(entity_id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(Assessment::try_from).transpose()
}

/// The entity's `in_review` assessment, if one exists (at most one is kept).
pub async fn in_review_for(conn: &mut Conn, entity_id: EntityId) -> Result<Option<Assessment>> {
    let row: Option<Row> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM assessment
         WHERE entity_id = $1 AND status = 'in_review'
         ORDER BY created_at DESC, id DESC LIMIT 1"
    )))
    .bind(entity_id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(Assessment::try_from).transpose()
}

/// Whether the entity has a live (`draft`, `in_review`, `published`)
/// assessment created after the given one.
pub async fn has_newer(conn: &mut Conn, a: &Assessment) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
           SELECT 1 FROM assessment
           WHERE entity_id = $1 AND id <> $2 AND status IN ('draft', 'in_review', 'published')
             AND (created_at, id) > ($3, $2))",
    )
    .bind(a.entity_id.0)
    .bind(a.id.0)
    .bind(a.created_at)
    .fetch_one(conn)
    .await
    .db()
}

/// Whether the entity's most recently published row (published or since
/// withdrawn) carries `publish_hold`: an emergency withdrawal blocks
/// automatic publication until a reviewer clears the hold or publishes.
pub async fn held(conn: &mut Conn, entity_id: EntityId) -> Result<bool> {
    let hold: Option<bool> = sqlx::query_scalar(
        "SELECT publish_hold FROM assessment
         WHERE entity_id = $1 AND published_at IS NOT NULL AND status IN ('published', 'withdrawn')
         ORDER BY published_at DESC LIMIT 1",
    )
    .bind(entity_id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(hold.unwrap_or(false))
}

/// Whether a dispute about the entity is under investigation
/// (`public_assessment.under_dispute`).
pub async fn under_dispute(conn: &mut Conn, entity_id: EntityId) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM dispute WHERE entity_id = $1 AND status = 'investigating')",
    )
    .bind(entity_id.0)
    .fetch_one(conn)
    .await
    .db()
}

/// A claim cited by an assessment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitedClaim {
    /// The claim.
    pub claim_id: ClaimId,
    /// Its role in the assessment.
    pub role: ClaimRole,
    /// Its current review status.
    pub review_status: ReviewStatus,
    /// When the claim row was created.
    pub created_at: OffsetDateTime,
    /// Whether it is still in `usable_claim`.
    pub usable: bool,
}

/// The claims an assessment cites, with their current state.
pub async fn cited_claims(conn: &mut Conn, id: AssessmentId) -> Result<Vec<CitedClaim>> {
    let rows: Vec<(Uuid, String, String, OffsetDateTime, bool)> = sqlx::query_as(
        "SELECT ac.claim_id, ac.role, c.review_status::text, c.created_at,
                EXISTS (SELECT 1 FROM usable_claim uc WHERE uc.id = c.id)
         FROM assessment_claim ac
         JOIN claim c ON c.id = ac.claim_id
         WHERE ac.assessment_id = $1
         ORDER BY ac.claim_id",
    )
    .bind(id.0)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter()
        .map(|(claim_id, role, review_status, created_at, usable)| {
            Ok(CitedClaim {
                claim_id: ClaimId(claim_id),
                role: role.parse()?,
                review_status: review_status.parse()?,
                created_at,
                usable,
            })
        })
        .collect()
}

/// A draft to insert.
#[derive(Debug, Clone, PartialEq)]
pub struct NewAssessment {
    /// ID chosen by the caller (`UUIDv7`).
    pub id: AssessmentId,
    /// Assessed entity.
    pub entity_id: EntityId,
    /// Run that produced new claims, if any.
    pub run_id: Option<RunId>,
    /// Tier.
    pub tier: Tier,
    /// Scorer's proposal.
    pub model_tier: Option<Tier>,
    /// Calibrated `p_serious`.
    pub score: Option<f32>,
    /// Confidence, 0–1.
    pub confidence: f32,
    /// Feature vector by name.
    pub features: Value,
    /// Rule trace.
    pub rule_trace: Value,
    /// Summary, when it passed the validator.
    pub summary: Option<String>,
    /// Coverage object.
    pub coverage: Value,
    /// Hard-rules version.
    pub ruleset_version: String,
    /// Scorer version.
    pub scorer_version: String,
    /// `template@<n>`.
    pub summary_version: String,
    /// Stage model versions.
    pub model_versions: Value,
    /// Cited claims with their roles.
    pub cited: Vec<(ClaimId, ClaimRole)>,
    /// Clock time of creation.
    pub created_at: OffsetDateTime,
}

/// Inserts a `draft` assessment with its cited claims.
pub async fn insert_draft(conn: &mut Conn, a: &NewAssessment) -> Result<()> {
    sqlx::query(
        "INSERT INTO assessment (id, entity_id, run_id, tier, model_tier, score, confidence, features, rule_trace,
                                 summary, coverage, status, ruleset_version, scorer_version, summary_version,
                                 model_versions, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'draft', $12, $13, $14, $15, $16, $16)",
    )
    .bind(a.id.0)
    .bind(a.entity_id.0)
    .bind(a.run_id.map(|r| r.0))
    .bind(a.tier.value())
    .bind(a.model_tier.map(|t| t.value()))
    .bind(a.score)
    .bind(a.confidence.clamp(0.0, 1.0))
    .bind(&a.features)
    .bind(&a.rule_trace)
    .bind(&a.summary)
    .bind(&a.coverage)
    .bind(&a.ruleset_version)
    .bind(&a.scorer_version)
    .bind(&a.summary_version)
    .bind(&a.model_versions)
    .bind(a.created_at)
    .execute(&mut *conn)
    .await
    .db()?;
    if !a.cited.is_empty() {
        let ids: Vec<Uuid> = a.cited.iter().map(|(c, _)| c.0).collect();
        let roles: Vec<String> = a.cited.iter().map(|(_, r)| r.as_str().to_owned()).collect();
        sqlx::query(
            "INSERT INTO assessment_claim (assessment_id, claim_id, role)
             SELECT $1, c.id, c.role FROM UNNEST($2::uuid[], $3::text[]) AS c(id, role)
             ON CONFLICT (assessment_id, claim_id) DO NOTHING",
        )
        .bind(a.id.0)
        .bind(&ids)
        .bind(&roles)
        .execute(&mut *conn)
        .await
        .db()?;
    }
    metrics::counter!("bb_assessment_transitions_total", "from" => "none", "to" => "draft")
        .increment(1);
    Ok(())
}

/// Moves the entity's rows in the given open statuses (`draft`,
/// `in_review`) to `superseded`, except `keep`. Returns how many moved.
pub async fn supersede_open(
    conn: &mut Conn,
    entity_id: EntityId,
    keep: Option<AssessmentId>,
    statuses: &[AssessmentStatus],
    now: OffsetDateTime,
) -> Result<u64> {
    let statuses: Vec<String> = statuses
        .iter()
        .filter(|s| matches!(s, AssessmentStatus::Draft | AssessmentStatus::InReview))
        .map(|s| s.as_str().to_owned())
        .collect();
    if statuses.is_empty() {
        return Ok(0);
    }
    let n = sqlx::query(
        "UPDATE assessment SET status = 'superseded', superseded_at = $3, updated_at = $3
         WHERE entity_id = $1 AND status::text = ANY($2) AND ($4::uuid IS NULL OR id <> $4)",
    )
    .bind(entity_id.0)
    .bind(&statuses)
    .bind(now)
    .bind(keep.map(|k| k.0))
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    if n > 0 {
        metrics::counter!("bb_assessment_transitions_total", "from" => "open", "to" => "superseded").increment(n);
    }
    Ok(n)
}

/// `draft → superseded`. Returns `false` when the row was not a draft.
pub async fn supersede_draft(
    conn: &mut Conn,
    id: AssessmentId,
    now: OffsetDateTime,
) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE assessment SET status = 'superseded', superseded_at = $2, updated_at = $2
         WHERE id = $1 AND status = 'draft'",
    )
    .bind(id.0)
    .bind(now)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    if n == 1 {
        metrics::counter!("bb_assessment_transitions_total", "from" => "draft", "to" => "superseded").increment(1);
    }
    Ok(n == 1)
}

/// `draft → in_review`, merging `trace_patch` (a JSON object: queue-entry
/// time, extra review reasons) into `rule_trace`. Returns `false` when the
/// row was not a draft.
pub async fn move_to_review(
    conn: &mut Conn,
    id: AssessmentId,
    trace_patch: &Value,
    now: OffsetDateTime,
) -> Result<bool> {
    let patch = if trace_patch.is_object() {
        trace_patch.clone()
    } else {
        json!({})
    };
    let n = sqlx::query(
        "UPDATE assessment SET status = 'in_review', rule_trace = rule_trace || $2, updated_at = $3
         WHERE id = $1 AND status = 'draft'",
    )
    .bind(id.0)
    .bind(&patch)
    .bind(now)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    if n == 1 {
        metrics::counter!("bb_assessment_transitions_total", "from" => "draft", "to" => "in_review").increment(1);
    }
    Ok(n == 1)
}

/// Deletes a draft whose fingerprint equals the public assessment's (its
/// `assessment_claim` rows go with it). Returns `false` when the row was not
/// a draft.
pub async fn delete_draft(conn: &mut Conn, id: AssessmentId) -> Result<bool> {
    let n = sqlx::query("DELETE FROM assessment WHERE id = $1 AND status = 'draft'")
        .bind(id.0)
        .execute(conn)
        .await
        .db()?
        .rows_affected();
    Ok(n == 1)
}

/// Replaces an assessment's `coverage` (a refresh that found the same
/// evidence again).
pub async fn refresh_coverage(
    conn: &mut Conn,
    id: AssessmentId,
    coverage: &Value,
    now: OffsetDateTime,
) -> Result<()> {
    sqlx::query("UPDATE assessment SET coverage = $2, updated_at = $3 WHERE id = $1")
        .bind(id.0)
        .bind(coverage)
        .bind(now)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Publish, withdraw, hold
// ---------------------------------------------------------------------------

/// 0 for a tier that does not propagate, else the tier (3 or 4). Two rows
/// with different classes mean the T3/T4 boundary was crossed.
fn propagation_class(tier: Option<i16>) -> i16 {
    tier.unwrap_or_default()
}

#[derive(Debug, sqlx::FromRow)]
#[allow(dead_code)] // entity_id is selected for the row mapping only
struct PublishTarget {
    entity_id: Uuid,
    status: String,
    publish_hold: bool,
    tier: i16,
    override_tier: Option<i16>,
    created_at: OffsetDateTime,
}

#[allow(clippy::too_many_arguments)]
async fn do_publish(
    conn: &mut Conn,
    id: AssessmentId,
    actor: &str,
    reviewed_by: Option<StaffId>,
    second_reviewed_by: Option<StaffId>,
    cause: Option<ChangeCause>,
    note: Option<&str>,
    now: OffsetDateTime,
    carried_forward: bool,
) -> Result<EntityId> {
    let entity: Option<Uuid> = sqlx::query_scalar("SELECT entity_id FROM assessment WHERE id = $1")
        .bind(id.0)
        .fetch_optional(&mut *conn)
        .await
        .db()?;
    let entity_id = EntityId(entity.ok_or_else(|| Error::NotFound(format!("assessment {id}")))?);
    lock_entity(conn, entity_id).await?;

    let target: PublishTarget = sqlx::query_as(
        "SELECT entity_id, status::text AS status, publish_hold, tier, override_tier, created_at
         FROM assessment WHERE id = $1 FOR UPDATE",
    )
    .bind(id.0)
    .fetch_optional(&mut *conn)
    .await
    .db()?
    .ok_or_else(|| Error::NotFound(format!("assessment {id}")))?;
    if target.status != "draft" && target.status != "in_review" {
        return Err(Error::Conflict(format!(
            "assessment {id} is {} and cannot be published",
            target.status
        )));
    }
    if target.publish_hold {
        return Err(Error::Conflict(format!(
            "assessment {id} is on publish hold"
        )));
    }
    let new_tier = target.override_tier.unwrap_or(target.tier);

    // `change_cause` is null on the first entry of a band's history.
    let has_history: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM assessment WHERE entity_id = $1 AND published_at IS NOT NULL AND id <> $2)",
    )
    .bind(entity_id.0)
    .bind(id.0)
    .fetch_one(&mut *conn)
    .await
    .db()?;
    let cause = if has_history {
        cause.or(if reviewed_by.is_some() && !carried_forward {
            Some(ChangeCause::ReviewDecision)
        } else {
            None
        })
    } else {
        None
    };
    let note = if cause.is_some() { note } else { None };

    // Order matters for the partial unique index: supersede first.
    let previous: Option<(Uuid, i16, Option<i16>, Option<Uuid>)> = sqlx::query_as(
        "UPDATE assessment SET status = 'superseded', superseded_at = $2, updated_at = $2
         WHERE entity_id = $1 AND status = 'published' AND id <> $3
         RETURNING id, tier, override_tier, reviewed_by",
    )
    .bind(entity_id.0)
    .bind(now)
    .bind(id.0)
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    // Older drafts and the older in-review row are stale now.
    sqlx::query(
        "UPDATE assessment SET status = 'superseded', superseded_at = $2, updated_at = $2
         WHERE entity_id = $1 AND status IN ('draft', 'in_review') AND id <> $3 AND created_at <= $4",
    )
    .bind(entity_id.0)
    .bind(now)
    .bind(id.0)
    .bind(target.created_at)
    .execute(&mut *conn)
    .await
    .db()?;

    let n = sqlx::query(
        "UPDATE assessment
         SET status = 'published', published_at = $2, updated_at = $2,
             reviewed_by = COALESCE($3, reviewed_by),
             second_reviewed_by = COALESCE($4, second_reviewed_by),
             change_cause = $5, change_note = $6
         WHERE id = $1 AND status IN ('draft', 'in_review')",
    )
    .bind(id.0)
    .bind(now)
    .bind(reviewed_by.map(|s| s.0))
    .bind(second_reviewed_by.map(|s| s.0))
    .bind(cause.map(|c| c.as_str()))
    .bind(note)
    .execute(&mut *conn)
    .await
    .db()?
    .rows_affected();
    if n != 1 {
        return Err(Error::Conflict(format!(
            "assessment {id} changed while publishing"
        )));
    }

    // Cited documents are kept for as long as the citation stands.
    sqlx::query(
        "UPDATE source_doc SET pinned = true
         WHERE NOT pinned AND id IN (
           SELECT c.doc_id FROM assessment_claim ac JOIN claim c ON c.id = ac.claim_id WHERE ac.assessment_id = $1)",
    )
    .bind(id.0)
    .execute(&mut *conn)
    .await
    .db()?;

    let previous_tier = previous.as_ref().map(|(_, t, o, _)| o.unwrap_or(*t));
    let previous_reviewed = previous.as_ref().is_some_and(|(_, _, _, r)| r.is_some());
    let action = if reviewed_by.is_some() {
        "assessment.publish"
    } else {
        "assessment.publish_auto"
    };
    audit::append(
        conn,
        &AuditEntry::new(actor, action)
            .target("assessment", id)
            .payload(json!({
                "entity_id": entity_id.to_string(),
                "tier": new_tier,
                "previous_assessment_id": previous.as_ref().map(|(p, _, _, _)| p.to_string()),
                "previous_tier": previous_tier,
                "change_cause": cause.map(|c| c.as_str()),
                "carried_forward": carried_forward,
                "from_status": target.status,
            })),
    )
    .await?;

    // Neighbours: one wave of CPU re-scores when the T3/T4 boundary was
    // crossed, or when a serious result changed between unreviewed and
    // reviewed (so that `from_unreviewed` clears).
    let old_class = propagation_class(previous_tier);
    let new_class = propagation_class(Some(new_tier));
    if old_class != new_class {
        graph::enqueue_dependent_rescores(
            conn,
            entity_id,
            graph::FANOUT_HOP1_PRIORITY,
            Some(graph::FANOUT_HOP2_PRIORITY),
        )
        .await?;
    } else if new_class != 0 && previous_reviewed != reviewed_by.is_some() {
        graph::enqueue_dependent_rescores(conn, entity_id, graph::FANOUT_HOP2_PRIORITY, None)
            .await?;
    }

    crate::notify(conn, channels::PUBLIC_INVALIDATE, &entity_id.to_string()).await?;
    metrics::counter!("bb_assessment_transitions_total", "from" => target.status.clone(), "to" => "published").increment(1);
    if previous.is_some() {
        metrics::counter!("bb_assessment_transitions_total", "from" => "published", "to" => "superseded").increment(1);
    }
    Ok(entity_id)
}

/// Publishes an assessment: supersedes the entity's currently published row
/// (status `superseded`, `superseded_at`), sets status `published` and
/// `published_at` (plus `reviewed_by` / `second_reviewed_by` when given, and
/// `change_cause` / `change_note`), pins the cited `source_doc` rows, appends
/// an audit entry (action `assessment.publish`, or `assessment.publish_auto`
/// when `reviewed_by` is `None`), enqueues neighbour re-scores when the T3/T4
/// boundary was crossed, and issues `NOTIFY bb_public_invalidate` with the
/// entity ID. Fails with [`Error::Conflict`] when the row is not `draft` or
/// `in_review`, or is on `publish_hold`. `now` is the clock time to stamp.
///
/// `change_cause` is stored as null for the first published row of an
/// entity. When `cause` is `None` and a reviewer publishes a successor, it
/// defaults to `review_decision`.
///
/// In `before` mode the database trigger `assessment_publish_guard` rejects
/// an effective tier of 1, 3 or 4 without `reviewed_by` ([`Error::Invalid`]).
#[allow(clippy::too_many_arguments)]
pub async fn publish(
    conn: &mut Conn,
    id: AssessmentId,
    actor: &str,
    reviewed_by: Option<StaffId>,
    second_reviewed_by: Option<StaffId>,
    cause: Option<ChangeCause>,
    note: Option<&str>,
    now: OffsetDateTime,
) -> Result<()> {
    do_publish(
        conn,
        id,
        actor,
        reviewed_by,
        second_reviewed_by,
        cause,
        note,
        now,
        false,
    )
    .await?;
    Ok(())
}

/// Carry-forward publication (`assessment-lifecycle.md`, row 4): the new row
/// has the same tier as the reviewed row it replaces and its decisive
/// evidence only grew, so the earlier reviewer's judgement is copied. Writes
/// the `review_action` `carried_forward` in the earlier reviewer's name and
/// otherwise behaves like [`publish`].
#[allow(clippy::too_many_arguments)]
pub async fn publish_carried_forward(
    conn: &mut Conn,
    id: AssessmentId,
    actor: &str,
    reviewed_by: StaffId,
    second_reviewed_by: Option<StaffId>,
    previous: AssessmentId,
    cause: Option<ChangeCause>,
    note: Option<&str>,
    now: OffsetDateTime,
) -> Result<()> {
    do_publish(
        conn,
        id,
        actor,
        Some(reviewed_by),
        second_reviewed_by,
        cause,
        note,
        now,
        true,
    )
    .await?;
    sqlx::query(
        "INSERT INTO review_action (id, actor_id, action, target_type, target_id, reason, before, after, at)
         VALUES ($1, $2, 'carried_forward', 'assessment', $3, $4, $5, $6, $7)",
    )
    .bind(Uuid::now_v7())
    .bind(reviewed_by.0)
    .bind(id.0)
    .bind("same tier, decisive evidence unchanged or grown, all approved")
    .bind(json!({ "assessment_id": previous.to_string() }))
    .bind(json!({ "assessment_id": id.to_string() }))
    .bind(now)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Withdraws a published assessment (status `withdrawn`,
/// `withdrawn_reason`), appends the audit entry `assessment.withdraw`,
/// enqueues neighbour re-scores when the entity was flagged (T3/T4), and
/// issues `NOTIFY bb_public_invalidate`. An `in_review` row can be withdrawn
/// the same way (a reviewer rejecting it). Fails with [`Error::Conflict`] for
/// any other status.
pub async fn withdraw(
    conn: &mut Conn,
    id: AssessmentId,
    actor: &str,
    reason: &str,
    now: OffsetDateTime,
) -> Result<()> {
    let entity: Option<Uuid> = sqlx::query_scalar("SELECT entity_id FROM assessment WHERE id = $1")
        .bind(id.0)
        .fetch_optional(&mut *conn)
        .await
        .db()?;
    let entity_id = EntityId(entity.ok_or_else(|| Error::NotFound(format!("assessment {id}")))?);
    lock_entity(conn, entity_id).await?;

    let row: Option<(String, i16, Option<i16>)> = sqlx::query_as(
        "SELECT status::text, tier, override_tier FROM assessment WHERE id = $1 FOR UPDATE",
    )
    .bind(id.0)
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    let (status, tier, override_tier) =
        row.ok_or_else(|| Error::NotFound(format!("assessment {id}")))?;
    if status != "published" && status != "in_review" {
        return Err(Error::Conflict(format!(
            "assessment {id} is {status} and cannot be withdrawn"
        )));
    }
    let effective = override_tier.unwrap_or(tier);

    sqlx::query(
        "UPDATE assessment SET status = 'withdrawn', withdrawn_reason = $2, updated_at = $3
         WHERE id = $1 AND status IN ('published', 'in_review')",
    )
    .bind(id.0)
    .bind(reason)
    .bind(now)
    .execute(&mut *conn)
    .await
    .db()?;

    audit::append(
        conn,
        &AuditEntry::new(actor, "assessment.withdraw")
            .target("assessment", id)
            .payload(json!({
                "entity_id": entity_id.to_string(),
                "tier": effective,
                "from_status": status,
                "reason": reason,
            })),
    )
    .await?;

    if status == "published" {
        if propagation_class(Some(effective)) != 0 {
            graph::enqueue_dependent_rescores(
                conn,
                entity_id,
                graph::FANOUT_HOP1_PRIORITY,
                Some(graph::FANOUT_HOP2_PRIORITY),
            )
            .await?;
        }
        crate::notify(conn, channels::PUBLIC_INVALIDATE, &entity_id.to_string()).await?;
    }
    metrics::counter!("bb_assessment_transitions_total", "from" => status, "to" => "withdrawn")
        .increment(1);
    Ok(())
}

/// Sets or clears `publish_hold` on an assessment. A held published row is
/// hidden from the public views; a hold on the entity's most recently
/// published row also stops automatic publication ([`held`]). Appends the
/// audit entry `assessment.publish_hold` and invalidates the public cache.
pub async fn set_publish_hold(
    conn: &mut Conn,
    id: AssessmentId,
    actor: &str,
    hold: bool,
    now: OffsetDateTime,
) -> Result<()> {
    let entity: Option<Uuid> = sqlx::query_scalar(
        "UPDATE assessment SET publish_hold = $2, updated_at = $3 WHERE id = $1 RETURNING entity_id",
    )
    .bind(id.0)
    .bind(hold)
    .bind(now)
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    let entity_id = EntityId(entity.ok_or_else(|| Error::NotFound(format!("assessment {id}")))?);
    audit::append(
        conn,
        &AuditEntry::new(actor, "assessment.publish_hold")
            .target("assessment", id)
            .payload(json!({ "entity_id": entity_id.to_string(), "hold": hold })),
    )
    .await?;
    crate::notify(conn, channels::PUBLIC_INVALIDATE, &entity_id.to_string()).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Maintenance reads
// ---------------------------------------------------------------------------

/// A published assessment sampled by `maint.assessment_audit`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct AuditSample {
    /// Assessment ID.
    pub id: Uuid,
    /// Entity.
    pub entity_id: Uuid,
    /// Computed tier.
    pub tier: i16,
    /// Reviewer override.
    pub override_tier: Option<i16>,
    /// Whether a person reviewed it.
    pub reviewed: bool,
    /// Rule trace.
    pub rule_trace: Value,
    /// Summary.
    pub summary: Option<String>,
    /// Cited claim IDs.
    pub cited: Vec<Uuid>,
    /// Number of decisive claims.
    pub decisive: i64,
    /// Cited claims that are no longer in `usable_claim`.
    pub unusable: i64,
}

/// A random sample of published assessments with what the nightly audit
/// checks.
pub async fn audit_sample(conn: &mut Conn, limit: i64) -> Result<Vec<AuditSample>> {
    sqlx::query_as(
        "SELECT a.id, a.entity_id, a.tier, a.override_tier, (a.reviewed_by IS NOT NULL) AS reviewed,
                a.rule_trace, a.summary,
                COALESCE((SELECT array_agg(ac.claim_id) FROM assessment_claim ac WHERE ac.assessment_id = a.id),
                         '{}'::uuid[]) AS cited,
                (SELECT count(*) FROM assessment_claim ac
                  WHERE ac.assessment_id = a.id AND ac.role = 'decisive') AS decisive,
                (SELECT count(*) FROM assessment_claim ac
                  WHERE ac.assessment_id = a.id
                    AND NOT EXISTS (SELECT 1 FROM usable_claim uc WHERE uc.id = ac.claim_id)) AS unusable
         FROM assessment a
         WHERE a.status = 'published'
         ORDER BY random()
         LIMIT $1",
    )
    .bind(limit.clamp(1, 10_000))
    .fetch_all(conn)
    .await
    .db()
}

/// Number of published assessments whose temporal block says `dormant`.
pub async fn count_dormant(conn: &mut Conn) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM assessment
         WHERE status = 'published' AND rule_trace -> 'temporal' ->> 'dormant' = 'true'",
    )
    .fetch_one(conn)
    .await
    .db()
}

/// Entities whose scheduled re-analysis is due: analysed before, in scope or
/// with a published assessment, and last analysed more than
/// `serious_days` ago (published effective tier 1, 3 or 4) or `other_days`
/// ago (everything else). Oldest first. Returns the entity and its published
/// effective tier.
pub async fn refresh_due(
    conn: &mut Conn,
    now: OffsetDateTime,
    serious_days: i32,
    other_days: i32,
    limit: i64,
) -> Result<Vec<(EntityId, Option<i16>)>> {
    let rows: Vec<(Uuid, Option<i16>)> = sqlx::query_as(
        "SELECT e.id, COALESCE(a.override_tier, a.tier)
         FROM entity e
         LEFT JOIN assessment a ON a.entity_id = e.id AND a.status = 'published'
         WHERE e.status = 'active' AND (e.in_scope OR a.id IS NOT NULL)
           AND e.last_analysed_at IS NOT NULL
           AND e.last_analysed_at < $1 - make_interval(
                 days => CASE WHEN COALESCE(a.override_tier, a.tier) IN (1, 3, 4) THEN $2::integer ELSE $3::integer END)
         ORDER BY e.last_analysed_at
         LIMIT $4",
    )
    .bind(now)
    .bind(serious_days.max(1))
    .bind(other_days.max(1))
    .bind(limit.clamp(1, 100_000))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|(id, tier)| (EntityId(id), tier))
        .collect())
}

/// In-scope entities that have documents but were never analysed, by
/// backfill priority (search demand, then crawl priority). Returns the entity
/// and its search demand.
pub async fn backfill_candidates(conn: &mut Conn, limit: i64) -> Result<Vec<(EntityId, i32)>> {
    let rows: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT e.id, e.search_demand
         FROM entity e
         WHERE e.in_scope AND e.status = 'active' AND e.last_analysed_at IS NULL
           AND EXISTS (SELECT 1 FROM doc_entity de WHERE de.entity_id = e.id)
         ORDER BY e.search_demand DESC, e.crawl_priority DESC, e.id
         LIMIT $1",
    )
    .bind(limit.clamp(1, 100_000))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|(id, demand)| (EntityId(id), demand))
        .collect())
}
