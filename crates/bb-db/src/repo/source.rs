//! `source_domain`, `source_doc`, `doc_entity`, `robots_cache`, `suppression`
//! (owner: 02 ingestion), plus the few statements ingestion needs on tables
//! owned by other sections (`tip`, `weak_label`, `merge_candidate`,
//! `lexicon_term`, alias look-ups). Those are kept here because a section may
//! not call into another section's repository file.

use bb_core::enums::{AccessBasis, EntityKind, ReputationTier};
use bb_core::ids::{DocId, EntityId};
use bb_core::{Error, Result};
use serde::Serialize;
use serde_json::Value;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{Conn, DbResultExt};

// ---------------------------------------------------------------------------
// source_domain
// ---------------------------------------------------------------------------

const DOMAIN_COLS: &str =
    "domain, reputation::text AS reputation, weight, independence_group, min_delay_ms, strict, \
                           breaker_trips, daily_cap, blocked_until, enabled, notes";

#[derive(Debug, sqlx::FromRow)]
struct DomainRow {
    domain: String,
    reputation: String,
    weight: f32,
    independence_group: String,
    min_delay_ms: i32,
    strict: bool,
    breaker_trips: i16,
    daily_cap: Option<i32>,
    blocked_until: Option<OffsetDateTime>,
    enabled: bool,
    notes: Option<String>,
}

/// One row of `source_domain`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourceDomain {
    /// Registrable domain (primary key).
    pub domain: String,
    /// Reputation class, used by 04.
    pub reputation: ReputationTier,
    /// Evidence weight 0–1, used by 04.
    pub weight: f32,
    /// Sources in one group count once.
    pub independence_group: String,
    /// Floor between two requests.
    pub min_delay_ms: i32,
    /// Strict breaker (first block signal opens it for 24 h).
    pub strict: bool,
    /// How often the breaker has opened.
    pub breaker_trips: i16,
    /// Requests per day allowed; `None` = no cap beyond the delay.
    pub daily_cap: Option<i32>,
    /// The breaker is open (or an operator paused the domain) until then.
    pub blocked_until: Option<OffsetDateTime>,
    /// Master switch.
    pub enabled: bool,
    /// Free text.
    pub notes: Option<String>,
}

impl TryFrom<DomainRow> for SourceDomain {
    type Error = Error;

    fn try_from(r: DomainRow) -> Result<Self> {
        Ok(Self {
            domain: r.domain,
            reputation: r.reputation.parse()?,
            weight: r.weight,
            independence_group: r.independence_group,
            min_delay_ms: r.min_delay_ms,
            strict: r.strict,
            breaker_trips: r.breaker_trips,
            daily_cap: r.daily_cap,
            blocked_until: r.blocked_until,
            enabled: r.enabled,
            notes: r.notes,
        })
    }
}

/// One domain row.
pub async fn get_domain(conn: &mut Conn, domain: &str) -> Result<Option<SourceDomain>> {
    let row: Option<DomainRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {DOMAIN_COLS} FROM source_domain WHERE domain = $1"
    )))
    .bind(domain)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(SourceDomain::try_from).transpose()
}

/// Returns the domain row, creating it with defaults (`unknown` reputation,
/// weight 0.3, its own independence group) when it does not exist yet.
pub async fn ensure_domain(
    conn: &mut Conn,
    domain: &str,
    default_delay_ms: i32,
) -> Result<SourceDomain> {
    sqlx::query(
        "INSERT INTO source_domain (domain, independence_group, min_delay_ms) VALUES ($1, $1, $2)
         ON CONFLICT (domain) DO NOTHING",
    )
    .bind(domain)
    .bind(default_delay_ms.max(1000))
    .execute(&mut *conn)
    .await
    .db()?;
    get_domain(conn, domain)
        .await?
        .ok_or_else(|| Error::Internal(format!("source_domain {domain} vanished")))
}

/// Reviewed reference values of one domain (`deploy/seed/source_domains.toml`).
#[derive(Debug, Clone, PartialEq)]
pub struct DomainSeed {
    /// Registrable domain.
    pub domain: String,
    /// Reputation class.
    pub reputation: ReputationTier,
    /// Evidence weight 0–1.
    pub weight: f32,
    /// Independence group.
    pub independence_group: String,
    /// Floor between two requests.
    pub min_delay_ms: i32,
    /// Strict breaker.
    pub strict: bool,
    /// Requests per day.
    pub daily_cap: Option<i32>,
    /// Initial state of the switch (only applied when the row is created).
    pub enabled: bool,
    /// Free text.
    pub notes: Option<String>,
}

/// Applies a seed row. Operator state (`enabled`, `blocked_until`,
/// `breaker_trips`) of an existing row is left alone. Returns `true` when the
/// row was created.
pub async fn upsert_domain_seed(conn: &mut Conn, s: &DomainSeed) -> Result<bool> {
    let inserted: bool = sqlx::query_scalar(
        "INSERT INTO source_domain (domain, reputation, weight, independence_group, min_delay_ms, strict, daily_cap, enabled, notes)
         VALUES ($1, $2::reputation_tier, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT (domain) DO UPDATE SET
           reputation = EXCLUDED.reputation, weight = EXCLUDED.weight,
           independence_group = EXCLUDED.independence_group, min_delay_ms = EXCLUDED.min_delay_ms,
           strict = EXCLUDED.strict, daily_cap = EXCLUDED.daily_cap,
           notes = COALESCE(EXCLUDED.notes, source_domain.notes), updated_at = now()
         RETURNING (xmax = 0)",
    )
    .bind(&s.domain)
    .bind(s.reputation.as_str())
    .bind(s.weight.clamp(0.0, 1.0))
    .bind(&s.independence_group)
    .bind(s.min_delay_ms.max(1000))
    .bind(s.strict)
    .bind(s.daily_cap)
    .bind(s.enabled)
    .bind(&s.notes)
    .fetch_one(conn)
    .await
    .db()?;
    Ok(inserted)
}

/// Writes the breaker state of a domain.
pub async fn set_block(
    conn: &mut Conn,
    domain: &str,
    blocked_until: Option<OffsetDateTime>,
    trips: i16,
    enabled: bool,
) -> Result<()> {
    sqlx::query(
        "UPDATE source_domain SET blocked_until = $2, breaker_trips = $3, enabled = $4, updated_at = now() WHERE domain = $1",
    )
    .bind(domain)
    .bind(blocked_until)
    .bind(trips)
    .bind(enabled)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Sets `blocked_until` without touching the trip counter (`Retry-After`,
/// operator pause).
pub async fn set_blocked_until(
    conn: &mut Conn,
    domain: &str,
    until: Option<OffsetDateTime>,
) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE source_domain SET blocked_until = $2, updated_at = now() WHERE domain = $1",
    )
    .bind(domain)
    .bind(until)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// A half-open probe succeeded: the breaker closes. The trip counter is
/// forgotten once the last change is older than 30 days.
pub async fn clear_block(conn: &mut Conn, domain: &str) -> Result<()> {
    sqlx::query(
        "UPDATE source_domain SET blocked_until = NULL,
                breaker_trips = CASE WHEN updated_at < now() - interval '30 days' THEN 0 ELSE breaker_trips END
         WHERE domain = $1",
    )
    .bind(domain)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Operator re-enable: clears the block, the trip counter and the switch.
pub async fn resume_domain(conn: &mut Conn, domain: &str) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE source_domain SET blocked_until = NULL, breaker_trips = 0, enabled = true, updated_at = now() WHERE domain = $1",
    )
    .bind(domain)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// Every domain row, by name.
pub async fn list_domains(conn: &mut Conn) -> Result<Vec<SourceDomain>> {
    let rows: Vec<DomainRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {DOMAIN_COLS} FROM source_domain ORDER BY domain"
    )))
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(SourceDomain::try_from).collect()
}

/// Of `domains`, those that are switched off.
pub async fn disabled_domains(conn: &mut Conn, domains: &[String]) -> Result<Vec<String>> {
    if domains.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar("SELECT domain FROM source_domain WHERE domain = ANY($1) AND NOT enabled")
        .bind(domains)
        .fetch_all(conn)
        .await
        .db()
}

/// Documents stored per domain today (for `crawl status`).
pub async fn docs_per_domain_since(
    conn: &mut Conn,
    since: OffsetDateTime,
) -> Result<Vec<(String, i64)>> {
    sqlx::query_as("SELECT domain, count(*) FROM source_doc WHERE fetched_at >= $1 GROUP BY domain")
        .bind(since)
        .fetch_all(conn)
        .await
        .db()
}

// ---------------------------------------------------------------------------
// source_doc
// ---------------------------------------------------------------------------

const DOC_COLS: &str = "id, url, url_canonical, domain, connector, fetched_at, http_status, content_type, content_hash, \
                        snapshot_key, snapshot_bytes, etag, last_modified, language, title, published_at, first_seen_at, \
                        robots_ok, access_basis, uploaded_by, parse_status, pinned, supersedes, is_latest";

#[derive(Debug, sqlx::FromRow)]
struct DocRow {
    id: Uuid,
    url: String,
    url_canonical: String,
    domain: String,
    connector: String,
    fetched_at: OffsetDateTime,
    http_status: i16,
    content_type: Option<String>,
    content_hash: Vec<u8>,
    snapshot_key: String,
    snapshot_bytes: i64,
    etag: Option<String>,
    last_modified: Option<String>,
    language: Option<String>,
    title: Option<String>,
    published_at: Option<OffsetDateTime>,
    first_seen_at: OffsetDateTime,
    robots_ok: bool,
    access_basis: String,
    uploaded_by: Option<Uuid>,
    parse_status: String,
    pinned: bool,
    supersedes: Option<Uuid>,
    is_latest: bool,
}

/// One row of `source_doc`.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceDoc {
    /// Primary key.
    pub id: DocId,
    /// URL as cited (may carry a revision parameter).
    pub url: String,
    /// Canonical URL; versions of one page share it.
    pub url_canonical: String,
    /// Registrable domain.
    pub domain: String,
    /// Connector that fetched it.
    pub connector: String,
    /// Fetch time.
    pub fetched_at: OffsetDateTime,
    /// HTTP status of the response (200 for uploads).
    pub http_status: i16,
    /// `Content-Type` without parameters.
    pub content_type: Option<String>,
    /// SHA-256 of the uncompressed body.
    pub content_hash: Vec<u8>,
    /// Object key of the snapshot.
    pub snapshot_key: String,
    /// Compressed size.
    pub snapshot_bytes: i64,
    /// `ETag` validator.
    pub etag: Option<String>,
    /// `Last-Modified` validator.
    pub last_modified: Option<String>,
    /// Document language, when parsed.
    pub language: Option<String>,
    /// Title, when parsed.
    pub title: Option<String>,
    /// Publication time, when known.
    pub published_at: Option<OffsetDateTime>,
    /// First time any version of this URL was seen.
    pub first_seen_at: OffsetDateTime,
    /// Whether robots.txt allowed the fetch.
    pub robots_ok: bool,
    /// Access basis (I-05).
    pub access_basis: AccessBasis,
    /// Staff member who uploaded it (manual uploads).
    pub uploaded_by: Option<Uuid>,
    /// `pending`, `parsed`, `failed` or `skipped`.
    pub parse_status: String,
    /// Cited by a claim; never evicted.
    pub pinned: bool,
    /// Previous version of the same URL.
    pub supersedes: Option<DocId>,
    /// Newest version of its URL.
    pub is_latest: bool,
}

impl TryFrom<DocRow> for SourceDoc {
    type Error = Error;

    fn try_from(r: DocRow) -> Result<Self> {
        Ok(Self {
            id: DocId(r.id),
            url: r.url,
            url_canonical: r.url_canonical,
            domain: r.domain,
            connector: r.connector,
            fetched_at: r.fetched_at,
            http_status: r.http_status,
            content_type: r.content_type,
            content_hash: r.content_hash,
            snapshot_key: r.snapshot_key,
            snapshot_bytes: r.snapshot_bytes,
            etag: r.etag,
            last_modified: r.last_modified,
            language: r.language,
            title: r.title,
            published_at: r.published_at,
            first_seen_at: r.first_seen_at,
            robots_ok: r.robots_ok,
            access_basis: r.access_basis.parse()?,
            uploaded_by: r.uploaded_by,
            parse_status: r.parse_status,
            pinned: r.pinned,
            supersedes: r.supersedes.map(DocId),
            is_latest: r.is_latest,
        })
    }
}

/// One document by ID.
pub async fn get_doc(conn: &mut Conn, id: DocId) -> Result<Option<SourceDoc>> {
    let row: Option<DocRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {DOC_COLS} FROM source_doc WHERE id = $1"
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(SourceDoc::try_from).transpose()
}

/// The newest version of a canonical URL.
pub async fn latest_for_url(conn: &mut Conn, url_canonical: &str) -> Result<Option<SourceDoc>> {
    let row: Option<DocRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {DOC_COLS} FROM source_doc WHERE url_canonical = $1 AND is_latest"
    )))
    .bind(url_canonical)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(SourceDoc::try_from).transpose()
}

/// Of `canonicals`, those that already have a document.
pub async fn known_urls(conn: &mut Conn, canonicals: &[String]) -> Result<Vec<String>> {
    if canonicals.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        "SELECT DISTINCT url_canonical FROM source_doc WHERE url_canonical = ANY($1)",
    )
    .bind(canonicals)
    .fetch_all(conn)
    .await
    .db()
}

/// A document about to be stored. Its snapshot object must already exist.
#[derive(Debug, Clone, PartialEq)]
pub struct NewDoc {
    /// ID chosen by the caller (the sidecar object is keyed by it).
    pub id: DocId,
    /// URL as cited.
    pub url: String,
    /// Canonical URL.
    pub url_canonical: String,
    /// Registrable domain; the `source_domain` row must exist.
    pub domain: String,
    /// Connector.
    pub connector: String,
    /// Fetch time.
    pub fetched_at: OffsetDateTime,
    /// HTTP status.
    pub http_status: i16,
    /// `Content-Type` without parameters.
    pub content_type: Option<String>,
    /// SHA-256 of the uncompressed body (32 bytes).
    pub content_hash: Vec<u8>,
    /// Object key of the snapshot.
    pub snapshot_key: String,
    /// Compressed size.
    pub snapshot_bytes: i64,
    /// `ETag`.
    pub etag: Option<String>,
    /// `Last-Modified`.
    pub last_modified: Option<String>,
    /// Whether robots.txt allowed the fetch.
    pub robots_ok: bool,
    /// Access basis.
    pub access_basis: AccessBasis,
    /// Uploader, for manual uploads.
    pub uploaded_by: Option<Uuid>,
    /// Title known before parsing (uploads).
    pub title: Option<String>,
    /// Publication time known before parsing (uploads, feed items).
    pub published_at: Option<OffsetDateTime>,
}

/// What [`insert_doc`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocInsert {
    /// A new row was written (a first version, or one that supersedes the
    /// previous latest).
    Inserted(DocId),
    /// The body equals the stored latest version; nothing was written.
    Unchanged(DocId),
    /// The body equals an older, superseded version (the page went back to
    /// earlier content); that row is the latest again.
    Reverted(DocId),
}

impl DocInsert {
    /// The document that now is the latest version.
    #[must_use]
    pub const fn doc_id(&self) -> DocId {
        match self {
            Self::Inserted(id) | Self::Unchanged(id) | Self::Reverted(id) => *id,
        }
    }
}

/// Stores a fetched version (F-04: a new version is a new row). Call inside a
/// transaction. `first_seen_at` is copied forward through `supersedes`, and
/// the previous latest row loses `is_latest`.
pub async fn insert_doc(conn: &mut Conn, d: &NewDoc) -> Result<DocInsert> {
    let prev: Option<(Uuid, Vec<u8>, OffsetDateTime)> = sqlx::query_as(
        "SELECT id, content_hash, first_seen_at FROM source_doc WHERE url_canonical = $1 AND is_latest FOR UPDATE",
    )
    .bind(&d.url_canonical)
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    if let Some((prev_id, prev_hash, _)) = &prev {
        if prev_hash == &d.content_hash {
            return Ok(DocInsert::Unchanged(DocId(*prev_id)));
        }
    }
    let older: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM source_doc WHERE url_canonical = $1 AND content_hash = $2 AND NOT is_latest")
            .bind(&d.url_canonical)
            .bind(&d.content_hash)
            .fetch_optional(&mut *conn)
            .await
            .db()?;
    if let Some((prev_id, _, _)) = &prev {
        sqlx::query("UPDATE source_doc SET is_latest = false WHERE id = $1")
            .bind(prev_id)
            .execute(&mut *conn)
            .await
            .db()?;
    }
    if let Some(older_id) = older {
        sqlx::query("UPDATE source_doc SET is_latest = true, fetched_at = $2 WHERE id = $1")
            .bind(older_id)
            .bind(d.fetched_at)
            .execute(&mut *conn)
            .await
            .db()?;
        return Ok(DocInsert::Reverted(DocId(older_id)));
    }
    let first_seen = prev.as_ref().map_or(d.fetched_at, |(_, _, seen)| *seen);
    sqlx::query(
        "INSERT INTO source_doc (id, url, url_canonical, domain, connector, fetched_at, http_status, content_type,
                                 content_hash, snapshot_key, snapshot_bytes, etag, last_modified, title, published_at,
                                 first_seen_at, robots_ok, access_basis, uploaded_by, supersedes, is_latest)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, true)",
    )
    .bind(d.id.0)
    .bind(&d.url)
    .bind(&d.url_canonical)
    .bind(&d.domain)
    .bind(&d.connector)
    .bind(d.fetched_at)
    .bind(d.http_status)
    .bind(&d.content_type)
    .bind(&d.content_hash)
    .bind(&d.snapshot_key)
    .bind(d.snapshot_bytes)
    .bind(&d.etag)
    .bind(&d.last_modified)
    .bind(&d.title)
    .bind(d.published_at)
    .bind(first_seen)
    .bind(d.robots_ok)
    .bind(d.access_basis.as_str())
    .bind(d.uploaded_by)
    .bind(prev.as_ref().map(|(id, _, _)| *id))
    .execute(conn)
    .await
    .db()?;
    Ok(DocInsert::Inserted(d.id))
}

/// Sets `parse_status` (`pending`, `parsed`, `failed`, `skipped`).
pub async fn set_parse_status(conn: &mut Conn, id: DocId, status: &str) -> Result<()> {
    sqlx::query("UPDATE source_doc SET parse_status = $2 WHERE id = $1")
        .bind(id.0)
        .bind(status)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// Writes the outcome of a parse: status plus whatever metadata the parser
/// found. Values already present are kept when the parser found none.
pub async fn set_parse_result(
    conn: &mut Conn,
    id: DocId,
    status: &str,
    title: Option<&str>,
    language: Option<&str>,
    published_at: Option<OffsetDateTime>,
) -> Result<()> {
    sqlx::query(
        "UPDATE source_doc SET parse_status = $2, title = COALESCE($3, title), language = COALESCE($4, language),
                               published_at = COALESCE($5, published_at)
         WHERE id = $1",
    )
    .bind(id.0)
    .bind(status)
    .bind(title)
    .bind(language)
    .bind(published_at)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Moves a document to another canonical URL (`<link rel="canonical">` on a
/// syndicated copy) when no document uses that URL yet. Returns whether it
/// moved.
pub async fn set_canonical_if_free(
    conn: &mut Conn,
    id: DocId,
    url_canonical: &str,
) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE source_doc SET url_canonical = $2
         WHERE id = $1 AND NOT EXISTS (SELECT 1 FROM source_doc o WHERE o.url_canonical = $2)",
    )
    .bind(id.0)
    .bind(url_canonical)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// Links a document to an entity. `about` wins over `mentions`.
pub async fn link_doc_entity(
    conn: &mut Conn,
    doc_id: DocId,
    entity_id: EntityId,
    about: bool,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO doc_entity (doc_id, entity_id, relation) VALUES ($1, $2, $3)
         ON CONFLICT (doc_id, entity_id) DO UPDATE
           SET relation = CASE WHEN EXCLUDED.relation = 'about' THEN 'about' ELSE doc_entity.relation END",
    )
    .bind(doc_id.0)
    .bind(entity_id.0)
    .bind(if about { "about" } else { "mentions" })
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Entities a document is linked to, with `true` for `about`.
pub async fn doc_entities(conn: &mut Conn, doc_id: DocId) -> Result<Vec<(Uuid, bool)>> {
    sqlx::query_as("SELECT entity_id, relation = 'about' FROM doc_entity WHERE doc_id = $1")
        .bind(doc_id.0)
        .fetch_all(conn)
        .await
        .db()
}

/// Latest documents of a connector in ID order, for `crawl reparse`.
pub async fn docs_for_reparse(
    conn: &mut Conn,
    connector: &str,
    since: Option<OffsetDateTime>,
    after: Option<DocId>,
    limit: i64,
) -> Result<Vec<DocId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM source_doc
         WHERE connector = $1 AND is_latest AND ($2::timestamptz IS NULL OR fetched_at >= $2)
           AND ($3::uuid IS NULL OR id > $3)
         ORDER BY id LIMIT $4",
    )
    .bind(connector)
    .bind(since)
    .bind(after.map(|d| d.0))
    .bind(limit.clamp(1, 10_000))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(ids.into_iter().map(DocId).collect())
}

/// Sets `parse_status = 'pending'` on several documents.
pub async fn reset_parse_pending(conn: &mut Conn, ids: &[DocId]) -> Result<u64> {
    let raw: Vec<Uuid> = ids.iter().map(|d| d.0).collect();
    let n = sqlx::query("UPDATE source_doc SET parse_status = 'pending' WHERE id = ANY($1)")
        .bind(&raw)
        .execute(conn)
        .await
        .db()?
        .rows_affected();
    Ok(n)
}

// ---------------------------------------------------------------------------
// Snapshot retention
// ---------------------------------------------------------------------------

/// Guards shared by the eviction queries: never a cited document, never one
/// whose chunks are in a run that is open or finished in the last 24 hours.
const EVICT_GUARD: &str = "NOT d.pinned
    AND NOT EXISTS (SELECT 1 FROM claim c WHERE c.doc_id = d.id)
    AND NOT EXISTS (SELECT 1 FROM chunk ch JOIN run_chunk rc ON rc.chunk_id = ch.id
                    JOIN analysis_run r ON r.id = rc.run_id
                    WHERE ch.doc_id = d.id
                      AND (r.status NOT IN ('done', 'failed') OR r.finished_at > now() - interval '24 hours'))";

/// A document picked for eviction.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct EvictDoc {
    /// Document ID.
    pub id: Uuid,
    /// Snapshot object key.
    pub snapshot_key: String,
    /// Compressed size.
    pub snapshot_bytes: i64,
}

/// Bytes used by snapshots: the sum of `snapshot_bytes` over distinct
/// content hashes.
pub async fn snapshot_bytes_used(conn: &mut Conn) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT COALESCE(sum(b), 0)::bigint FROM (SELECT max(snapshot_bytes) AS b FROM source_doc GROUP BY content_hash) s",
    )
    .fetch_one(conn)
    .await
    .db()
}

/// Eviction candidates of one class (`snapshot-storage.md`, "Eviction order"):
/// 1 = superseded versions, 2 = latest rows whose parse produced nothing,
/// 3 = latest rows of entities with no published tier above T0, lowest crawl
/// priority first.
pub async fn evict_candidates(conn: &mut Conn, class: u8, limit: i64) -> Result<Vec<EvictDoc>> {
    let sql = match class {
        1 => format!(
            "SELECT d.id, d.snapshot_key, d.snapshot_bytes FROM source_doc d
             WHERE NOT d.is_latest AND {EVICT_GUARD} ORDER BY d.fetched_at LIMIT $1"
        ),
        2 => format!(
            "SELECT d.id, d.snapshot_key, d.snapshot_bytes FROM source_doc d
             WHERE d.is_latest AND d.parse_status = 'skipped' AND {EVICT_GUARD} ORDER BY d.fetched_at LIMIT $1"
        ),
        3 => format!(
            "SELECT d.id, d.snapshot_key, d.snapshot_bytes FROM source_doc d
             LEFT JOIN LATERAL (SELECT max(e.crawl_priority) AS p FROM doc_entity de
                                JOIN entity e ON e.id = de.entity_id WHERE de.doc_id = d.id) pr ON true
             WHERE d.is_latest AND {EVICT_GUARD}
               AND NOT EXISTS (SELECT 1 FROM doc_entity de
                               JOIN assessment a ON a.entity_id = de.entity_id AND a.status = 'published'
                               WHERE de.doc_id = d.id AND COALESCE(a.override_tier, a.tier) >= 1)
             ORDER BY COALESCE(pr.p, 0), d.fetched_at LIMIT $1"
        ),
        other => return Err(Error::Invalid(format!("unknown eviction class {other}"))),
    };
    sqlx::query_as(crate::dynsql(&sql))
        .bind(limit.clamp(1, 10_000))
        .fetch_all(conn)
        .await
        .db()
}

/// Deletes one evictable document (chunks and mentions cascade). Call inside
/// a transaction: the guards are re-checked under `FOR UPDATE SKIP LOCKED`.
/// Returns `false` when the row is now pinned, in use, locked or gone.
pub async fn evict_delete(conn: &mut Conn, id: Uuid) -> Result<bool> {
    let locked: Option<Uuid> = sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT d.id FROM source_doc d WHERE d.id = $1 AND {EVICT_GUARD} FOR UPDATE OF d SKIP LOCKED"
    )))
    .bind(id)
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    if locked.is_none() {
        return Ok(false);
    }
    sqlx::query("UPDATE source_doc SET supersedes = NULL WHERE supersedes = $1")
        .bind(id)
        .execute(&mut *conn)
        .await
        .db()?;
    sqlx::query("UPDATE edge SET source_doc_id = NULL WHERE source_doc_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await
        .db()?;
    let n = sqlx::query("DELETE FROM source_doc WHERE id = $1")
        .bind(id)
        .execute(conn)
        .await
        .db()?
        .rows_affected();
    Ok(n == 1)
}

/// Of `keys`, the snapshot keys some document still uses.
pub async fn snapshot_keys_in_use(conn: &mut Conn, keys: &[String]) -> Result<Vec<String>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar("SELECT DISTINCT snapshot_key FROM source_doc WHERE snapshot_key = ANY($1)")
        .bind(keys)
        .fetch_all(conn)
        .await
        .db()
}

/// Of `ids`, the document IDs that exist.
pub async fn existing_doc_ids(conn: &mut Conn, ids: &[Uuid]) -> Result<Vec<Uuid>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar("SELECT id FROM source_doc WHERE id = ANY($1)")
        .bind(ids)
        .fetch_all(conn)
        .await
        .db()
}

/// A page of `(id, snapshot_key, content_hash, pinned)` in ID order, for the
/// garbage collector's integrity pass.
pub async fn docs_page(
    conn: &mut Conn,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<(Uuid, String, Vec<u8>, bool)>> {
    sqlx::query_as(
        "SELECT id, snapshot_key, content_hash, pinned FROM source_doc
         WHERE ($1::uuid IS NULL OR id > $1) ORDER BY id LIMIT $2",
    )
    .bind(after)
    .bind(limit.clamp(1, 10_000))
    .fetch_all(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// robots_cache
// ---------------------------------------------------------------------------

/// One row of `robots_cache`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RobotsRow {
    /// Origin (`https://host[:port]`).
    pub origin: String,
    /// robots.txt body, when the fetch returned one.
    pub body: Option<String>,
    /// HTTP status of the robots.txt fetch; 0 = unreachable.
    pub status: i16,
    /// When it was fetched.
    pub fetched_at: OffsetDateTime,
}

/// The cached robots.txt of an origin.
pub async fn robots_get(conn: &mut Conn, origin: &str) -> Result<Option<RobotsRow>> {
    sqlx::query_as("SELECT origin, body, status, fetched_at FROM robots_cache WHERE origin = $1")
        .bind(origin)
        .fetch_optional(conn)
        .await
        .db()
}

/// Stores a robots.txt fetch result.
pub async fn robots_put(conn: &mut Conn, row: &RobotsRow) -> Result<()> {
    sqlx::query(
        "INSERT INTO robots_cache (origin, body, status, fetched_at) VALUES ($1, $2, $3, $4)
         ON CONFLICT (origin) DO UPDATE SET body = EXCLUDED.body, status = EXCLUDED.status, fetched_at = EXCLUDED.fetched_at",
    )
    .bind(&row.origin)
    .bind(&row.body)
    .bind(row.status)
    .bind(row.fetched_at)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Origins whose cached robots.txt is older than `before`, oldest first.
pub async fn robots_stale(
    conn: &mut Conn,
    before: OffsetDateTime,
    limit: i64,
) -> Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT origin FROM robots_cache WHERE fetched_at < $1 ORDER BY fetched_at LIMIT $2",
    )
    .bind(before)
    .bind(limit.clamp(1, 10_000))
    .fetch_all(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// suppression
// ---------------------------------------------------------------------------

/// Every `match_value` of one suppression scope (`entity`, `alias`, `url`,
/// `domain`). The table is small; callers load a scope once per document.
pub async fn suppressed_values(conn: &mut Conn, scope: &str) -> Result<Vec<String>> {
    sqlx::query_scalar("SELECT match_value FROM suppression WHERE scope = $1")
        .bind(scope)
        .fetch_all(conn)
        .await
        .db()
}

/// Whether any of `values` is suppressed in `scope`.
pub async fn is_suppressed(conn: &mut Conn, scope: &str, values: &[String]) -> Result<bool> {
    if values.is_empty() {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM suppression WHERE scope = $1 AND match_value = ANY($2))",
    )
    .bind(scope)
    .bind(values)
    .fetch_one(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// Record-writer helpers
// ---------------------------------------------------------------------------

/// Serialises writers of one `(source, external_id)` for the rest of the
/// transaction, so two parsers cannot both create an entity for it.
pub async fn lock_external_id(conn: &mut Conn, source: &str, external_id: &str) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("ext:{source}:{external_id}"))
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// External IDs of one source, optionally limited to an entity kind and to
/// in-scope entities. Dump imports load these once as their filter sets.
pub async fn external_ids_of_source(
    conn: &mut Conn,
    source: &str,
    kind: Option<EntityKind>,
    in_scope_only: bool,
) -> Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT x.external_id FROM entity_external_id x JOIN entity e ON e.id = x.entity_id
         WHERE x.source = $1 AND ($2::text IS NULL OR e.kind = $2::entity_kind) AND (NOT $3 OR e.in_scope)",
    )
    .bind(source)
    .bind(kind.map(|k| k.as_str()))
    .bind(in_scope_only)
    .fetch_all(conn)
    .await
    .db()
}

/// Records that an ID assertion points at an ID owned by another entity
/// (`merge_candidate` with `features.reason = "id_assertion"`). Nothing is
/// moved; 03 scores and decides. Returns `true` when a row was written.
pub async fn propose_merge(
    conn: &mut Conn,
    a: EntityId,
    b: EntityId,
    score: f32,
    features: &Value,
) -> Result<bool> {
    if a == b {
        return Ok(false);
    }
    let (lo, hi) = if a.0 < b.0 { (a, b) } else { (b, a) };
    let n = sqlx::query(
        "INSERT INTO merge_candidate (id, a_id, b_id, score, features) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (a_id, b_id) DO NOTHING",
    )
    .bind(Uuid::now_v7())
    .bind(lo.0)
    .bind(hi.0)
    .bind(score)
    .bind(features)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// Writes an entity-level weak signal (G-16). Never evidence, never a tier
/// input.
pub async fn upsert_weak_label(
    conn: &mut Conn,
    entity_id: EntityId,
    source: &str,
    signal: &str,
    value: f32,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO weak_label (id, entity_id, source, signal, value) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (COALESCE(entity_id, chunk_id), source, signal)
         DO UPDATE SET value = EXCLUDED.value, observed_at = now()",
    )
    .bind(Uuid::now_v7())
    .bind(entity_id.0)
    .bind(source)
    .bind(signal)
    .bind(value)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Inserts a lead as a `tip` (status `new`). De-duplicated by URL and capped
/// per entity per week for notes with the same prefix. Returns `true` when a
/// row was written.
pub async fn insert_lead_tip(
    conn: &mut Conn,
    entity_id: Option<EntityId>,
    url: &str,
    note: &str,
    note_prefix: &str,
    weekly_cap: i64,
) -> Result<bool> {
    let n = sqlx::query(
        "INSERT INTO tip (id, entity_id, url, note)
         SELECT $1, $2, $3, $4
         WHERE NOT EXISTS (SELECT 1 FROM tip WHERE url = $3)
           AND ($2::uuid IS NULL OR
                (SELECT count(*) FROM tip WHERE entity_id = $2 AND note LIKE $5 || '%'
                   AND created_at > now() - interval '7 days') < $6)",
    )
    .bind(Uuid::now_v7())
    .bind(entity_id.map(|e| e.0))
    .bind(url)
    .bind(note)
    .bind(note_prefix)
    .bind(weekly_cap)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// An active lexicon term.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct LexTerm {
    /// As written.
    pub term: String,
    /// Matching form.
    pub term_norm: String,
    /// Language (`und` = any).
    pub lang: String,
    /// Category (`ideology`, `scene_label`, `disavowal_marker`, …).
    pub category: String,
}

/// Active, unambiguous lexicon terms, optionally of some categories.
pub async fn lexicon_terms(conn: &mut Conn, categories: Option<&[String]>) -> Result<Vec<LexTerm>> {
    sqlx::query_as(
        "SELECT term, term_norm, lang, category FROM lexicon_term
         WHERE active AND NOT ambiguous AND ($1::text[] IS NULL OR category = ANY($1))
         ORDER BY lang, term_norm",
    )
    .bind(categories)
    .fetch_all(conn)
    .await
    .db()
}

/// Unambiguous aliases of active, in-scope bands, labels and festivals whose
/// matching form is one of `norms`. Returns `(alias_norm, entity_id)`.
pub async fn match_aliases(conn: &mut Conn, norms: &[String]) -> Result<Vec<(String, Uuid)>> {
    if norms.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT a.alias_norm, a.entity_id FROM entity_alias a JOIN entity e ON e.id = a.entity_id
         WHERE a.alias_norm = ANY($1) AND NOT a.ambiguous AND e.status = 'active' AND e.in_scope
           AND e.kind IN ('band', 'label', 'festival')",
    )
    .bind(norms)
    .fetch_all(conn)
    .await
    .db()
}
