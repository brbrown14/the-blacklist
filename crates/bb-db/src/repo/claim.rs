//! `claim`: inserts with content de-duplication, re-verification of pending
//! rows, pinning of cited documents and the quote audit
//! (`docs/04-analysis-engine/verification.md`).
//!
//! Invariant: no row exists whose quote is not the byte slice
//! `chunk.text[quote_start..quote_end]`. [`insert`] re-checks that against
//! the stored chunk inside the writing transaction, on top of the Gate 1
//! check in `bb-analysis`.

use bb_core::enums::{
    ClaimPolarity, ClaimType, DatePrecision, EffectiveSource, ReviewStatus, Verdict,
};
use bb_core::ids::{ChunkId, ClaimId, DocId, EntityId, RunId};
use bb_core::version::ModelVersions;
use bb_core::{Error, Result};
use serde_json::Value;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{Conn, DbResultExt};

/// A claim produced by the chain, ready to insert.
#[derive(Debug, Clone, PartialEq)]
pub struct NewClaim {
    /// ID chosen by the caller.
    pub id: ClaimId,
    /// The run that produced it.
    pub run_id: RunId,
    /// The entity the claim is about (the survivor at commit time).
    pub subject_entity_id: EntityId,
    /// Claim type (S3).
    pub claim_type: ClaimType,
    /// Polarity (S3, normalised).
    pub polarity: ClaimPolarity,
    /// The quote: exactly `chunk.text[quote_start..quote_end]`.
    pub quote: String,
    /// Language of the quote (`chunk.lang`).
    pub quote_lang: String,
    /// Machine translation for display (S6), when faithful.
    pub translation: Option<String>,
    /// Event date from the `DATE` span.
    pub event_date: Option<Date>,
    /// Precision of `event_date`.
    pub event_precision: DatePrecision,
    /// Effective date (event, published or first seen).
    pub effective_date: Option<Date>,
    /// Precision of `effective_date`.
    pub effective_precision: DatePrecision,
    /// Which date `effective_date` is.
    pub effective_source: EffectiveSource,
    /// Source document.
    pub doc_id: DocId,
    /// Source chunk.
    pub chunk_id: ChunkId,
    /// Start byte of the quote in the chunk text.
    pub quote_start: i32,
    /// End byte (exclusive).
    pub quote_end: i32,
    /// `SPEAKER` span text.
    pub attributed_to: Option<String>,
    /// Resolved `REL_ENTITY`.
    pub related_entity_id: Option<EntityId>,
    /// Calibrated probability of the chosen claim type.
    pub extract_confidence: f32,
    /// Gate 2 verdict.
    pub verdict: Verdict,
    /// `{p_entail, p_neutral, p_contra, s4: {yes, no, cannot_tell}, hypothesis}`.
    pub verify_scores: Value,
    /// `sha256(subject, claim_type, doc_id, normalised quote)`.
    pub dedup_key: String,
    /// Stage versions plus `hyp`.
    pub model_versions: Value,
    /// Row time (from the injected clock).
    pub created_at: OffsetDateTime,
}

/// What [`insert`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertOutcome {
    /// A new row was written.
    Inserted,
    /// A row with the same `dedup_key` exists; nothing was written.
    Duplicate,
    /// The quote is not the byte slice of the stored chunk (or the chunk does
    /// not belong to the document); nothing was written.
    QuoteMismatch,
}

/// Whether `quote` equals the bytes `[start, end)` of the stored chunk text
/// and the chunk belongs to `doc_id`.
pub async fn quote_matches_chunk(
    conn: &mut Conn,
    chunk_id: ChunkId,
    doc_id: DocId,
    start: i32,
    end: i32,
    quote: &str,
) -> Result<bool> {
    if start < 0 || end <= start {
        return Ok(false);
    }
    let ok: Option<bool> = sqlx::query_scalar(
        "SELECT (c.doc_id = $2
                 AND substring(convert_to(c.text, 'UTF8') FROM $3::int + 1 FOR $4::int - $3::int) = convert_to($5::text, 'UTF8'))
         FROM chunk c WHERE c.id = $1",
    )
    .bind(chunk_id.0)
    .bind(doc_id.0)
    .bind(start)
    .bind(end)
    .bind(quote)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(ok.unwrap_or(false))
}

/// Inserts a claim with `quote_verified = true` after re-checking the quote
/// against the stored chunk. `ON CONFLICT (dedup_key) DO NOTHING`: an
/// existing row (and its review decision) is never overwritten here.
pub async fn insert(conn: &mut Conn, c: &NewClaim) -> Result<InsertOutcome> {
    if !quote_matches_chunk(
        conn,
        c.chunk_id,
        c.doc_id,
        c.quote_start,
        c.quote_end,
        &c.quote,
    )
    .await?
    {
        return Ok(InsertOutcome::QuoteMismatch);
    }
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO claim (id, run_id, subject_entity_id, claim_type, polarity, quote, quote_lang, translation,
                            event_date, event_precision, effective_date, effective_precision, effective_source,
                            doc_id, chunk_id, quote_start, quote_end, attributed_to, related_entity_id,
                            extract_confidence, quote_verified, verdict, verify_scores, dedup_key, model_versions,
                            created_at, updated_at)
         VALUES ($1, $2, $3, $4::claim_type, $5::claim_polarity, $6, $7, $8,
                 $9, $10::date_precision, $11, $12::date_precision, $13,
                 $14, $15, $16, $17, $18, $19,
                 $20, true, $21::verdict, $22, $23, $24,
                 $25, $25)
         ON CONFLICT (dedup_key) DO NOTHING
         RETURNING id",
    )
    .bind(c.id.0)
    .bind(c.run_id.0)
    .bind(c.subject_entity_id.0)
    .bind(c.claim_type.as_str())
    .bind(c.polarity.as_str())
    .bind(&c.quote)
    .bind(&c.quote_lang)
    .bind(&c.translation)
    .bind(c.event_date)
    .bind(c.event_precision.as_str())
    .bind(c.effective_date)
    .bind(c.effective_precision.as_str())
    .bind(c.effective_source.as_str())
    .bind(c.doc_id.0)
    .bind(c.chunk_id.0)
    .bind(c.quote_start)
    .bind(c.quote_end)
    .bind(&c.attributed_to)
    .bind(c.related_entity_id.map(|e| e.0))
    .bind(c.extract_confidence)
    .bind(c.verdict.as_str())
    .bind(&c.verify_scores)
    .bind(&c.dedup_key)
    .bind(&c.model_versions)
    .bind(c.created_at)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(if inserted.is_some() {
        InsertOutcome::Inserted
    } else {
        InsertOutcome::Duplicate
    })
}

#[derive(Debug, sqlx::FromRow)]
struct ExistingDbRow {
    id: Uuid,
    dedup_key: String,
    review_status: String,
    verdict: Option<String>,
    model_versions: Value,
    chunk_id: Uuid,
    claim_type: String,
    quote_start: i32,
    quote_end: i32,
}

/// The parts of a stored claim the de-duplication rules look at.
#[derive(Debug, Clone, PartialEq)]
pub struct ExistingClaim {
    /// Primary key.
    pub id: ClaimId,
    /// Dedup key.
    pub dedup_key: String,
    /// Review status; `approved` and `rejected` rows are never touched.
    pub review_status: ReviewStatus,
    /// Current verdict (`None` for a reviewer-authored claim).
    pub verdict: Option<Verdict>,
    /// Version stamps the row was verified with.
    pub model_versions: ModelVersions,
    /// Source chunk.
    pub chunk_id: ChunkId,
    /// Claim type.
    pub claim_type: ClaimType,
    /// Start byte of the quote.
    pub quote_start: i32,
    /// End byte of the quote.
    pub quote_end: i32,
}

impl TryFrom<ExistingDbRow> for ExistingClaim {
    type Error = Error;

    fn try_from(r: ExistingDbRow) -> Result<Self> {
        let verdict = match r.verdict {
            Some(v) => Some(v.parse::<Verdict>()?),
            None => None,
        };
        Ok(Self {
            id: ClaimId(r.id),
            dedup_key: r.dedup_key,
            review_status: r.review_status.parse()?,
            verdict,
            model_versions: ModelVersions::from_json(&r.model_versions),
            chunk_id: ChunkId(r.chunk_id),
            claim_type: r.claim_type.parse()?,
            quote_start: r.quote_start,
            quote_end: r.quote_end,
        })
    }
}

const EXISTING_COLS: &str = "id, dedup_key, review_status::text AS review_status, verdict::text AS verdict, \
                             model_versions, chunk_id, claim_type::text AS claim_type, quote_start, quote_end";

/// Stored claims with one of the given dedup keys.
pub async fn find_by_dedup_keys(conn: &mut Conn, keys: &[String]) -> Result<Vec<ExistingClaim>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<ExistingDbRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {EXISTING_COLS} FROM claim WHERE dedup_key = ANY($1)"
    )))
    .bind(keys)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(ExistingClaim::try_from).collect()
}

/// Every stored claim of a subject in the given chunks (span containment
/// check at insert).
pub async fn for_subject_chunks(
    conn: &mut Conn,
    subject: EntityId,
    chunk_ids: &[Uuid],
) -> Result<Vec<ExistingClaim>> {
    if chunk_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<ExistingDbRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {EXISTING_COLS} FROM claim WHERE subject_entity_id = $1 AND chunk_id = ANY($2)"
    )))
    .bind(subject.0)
    .bind(chunk_ids)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(ExistingClaim::try_from).collect()
}

/// Re-verification of a **pending**, machine-written claim: replaces the
/// verdict and scores and merges `stamps` (the `s4`, `s5` and `hyp` keys)
/// into `model_versions`. Reviewed rows and reviewer-authored rows are left
/// alone. Returns whether a row changed.
pub async fn update_verification(
    conn: &mut Conn,
    id: ClaimId,
    verdict: Verdict,
    verify_scores: &Value,
    stamps: &Value,
    at: OffsetDateTime,
) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE claim
         SET verdict = $2::verdict, verify_scores = $3, model_versions = model_versions || $4, updated_at = $5
         WHERE id = $1 AND review_status = 'pending'
           AND model_versions->>'author' IS DISTINCT FROM 'human'",
    )
    .bind(id.0)
    .bind(verdict.as_str())
    .bind(verify_scores)
    .bind(stamps)
    .bind(at)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// Pins documents that are now evidence, so their snapshots are never
/// evicted. Idempotent. Returns the number of newly pinned documents.
pub async fn pin_docs(conn: &mut Conn, doc_ids: &[Uuid]) -> Result<u64> {
    if doc_ids.is_empty() {
        return Ok(0);
    }
    let n = sqlx::query("UPDATE source_doc SET pinned = true WHERE id = ANY($1) AND NOT pinned")
        .bind(doc_ids)
        .execute(conn)
        .await
        .db()?
        .rows_affected();
    Ok(n)
}

/// One claim checked by the quote audit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuoteAuditRow {
    /// The claim.
    pub claim_id: ClaimId,
    /// Its chunk.
    pub chunk_id: ChunkId,
    /// Its subject.
    pub subject_entity_id: EntityId,
    /// Whether `claim.quote` equals `chunk.text[quote_start..quote_end]`
    /// byte for byte.
    pub ok: bool,
}

/// One page of the quote audit, in claim-ID order after `after`. The
/// comparison is done in the database on the stored bytes.
pub async fn quote_audit_page(
    conn: &mut Conn,
    after: Option<ClaimId>,
    limit: i64,
) -> Result<Vec<QuoteAuditRow>> {
    let rows: Vec<(Uuid, Uuid, Uuid, Option<bool>)> = sqlx::query_as(
        "SELECT cl.id, cl.chunk_id, cl.subject_entity_id,
                (substring(convert_to(c.text, 'UTF8') FROM cl.quote_start + 1 FOR cl.quote_end - cl.quote_start)
                   = convert_to(cl.quote, 'UTF8')
                 AND c.doc_id = cl.doc_id) AS ok
         FROM claim cl JOIN chunk c ON c.id = cl.chunk_id
         WHERE ($1::uuid IS NULL OR cl.id > $1)
         ORDER BY cl.id
         LIMIT $2",
    )
    .bind(after.map(|a| a.0))
    .bind(limit.clamp(1, 10_000))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|(claim_id, chunk_id, subject, ok)| QuoteAuditRow {
            claim_id: ClaimId(claim_id),
            chunk_id: ChunkId(chunk_id),
            subject_entity_id: EntityId(subject),
            ok: ok.unwrap_or(false),
        })
        .collect())
}

/// Number of claims a run inserted with each verdict (`stats.claims`,
/// monitoring of the `wrong_subject` and `unclear` shares).
pub async fn verdict_counts_for_run(conn: &mut Conn, run_id: RunId) -> Result<Vec<(Verdict, i64)>> {
    let rows: Vec<(Option<String>, i64)> = sqlx::query_as(
        "SELECT verdict::text, count(*) FROM claim WHERE run_id = $1 GROUP BY verdict",
    )
    .bind(run_id.0)
    .fetch_all(conn)
    .await
    .db()?;
    let mut out = Vec::new();
    for (verdict, n) in rows {
        if let Some(v) = verdict {
            out.push((v.parse::<Verdict>()?, n));
        }
    }
    Ok(out)
}
