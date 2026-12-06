//! Queries of the evaluation harness (`bb-cli eval …`,
//! `docs/07-evaluation-gold-set/harness.md`).
//!
//! Everything here reads, except [`requeue_train_label`], which the
//! `eval teacher` command uses in the `eval` database to label a fixed chunk
//! set again. Run output goes to files, never to tables.

use bb_core::ids::EntityId;
use bb_core::ids::{ChunkId, ClaimId, DocId, RunId, TrainLabelId};
use bb_core::Result;
use serde_json::Value;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{Conn, DbResultExt};

/// One `run_chunk` row with the content key of its chunk.
#[derive(Debug, Clone, PartialEq)]
pub struct RunChunkRow {
    /// The chunk.
    pub chunk_id: ChunkId,
    /// Hex SHA-256 of the document version the chunk belongs to.
    pub content_hash: String,
    /// Position of the chunk in its document.
    pub seq: i32,
    /// Chunk language.
    pub lang: String,
    /// RRF score.
    pub retrieval_score: Option<f32>,
    /// Reranker score.
    pub rerank_score: Option<f32>,
    /// Rankers that listed the chunk.
    pub sources: Vec<String>,
    /// The chunk passed S1 and went through extraction.
    pub extracted: bool,
    /// The chunk was kept after rerank and stopped at S1.
    pub gated_out: bool,
    /// `run_chunk.stage_outputs` (kept chunks only).
    pub stage_outputs: Option<Value>,
}

/// The `run_chunk` rows of one run, best retrieval score first (ties by
/// chunk ID).
pub async fn run_chunks(conn: &mut Conn, run_id: RunId) -> Result<Vec<RunChunkRow>> {
    type Row = (
        Uuid,
        String,
        i32,
        String,
        Option<f32>,
        Option<f32>,
        Vec<String>,
        bool,
        bool,
        Option<Value>,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT rc.chunk_id, encode(d.content_hash, 'hex'), c.seq, c.lang, rc.retrieval_score, rc.rerank_score,
                rc.sources, rc.extracted, rc.gated_out, rc.stage_outputs
         FROM run_chunk rc
         JOIN chunk c ON c.id = rc.chunk_id
         JOIN source_doc d ON d.id = c.doc_id
         WHERE rc.run_id = $1
         ORDER BY rc.retrieval_score DESC NULLS LAST, rc.chunk_id",
    )
    .bind(run_id.0)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|r| RunChunkRow {
            chunk_id: ChunkId(r.0),
            content_hash: r.1,
            seq: r.2,
            lang: r.3,
            retrieval_score: r.4,
            rerank_score: r.5,
            sources: r.6,
            extracted: r.7,
            gated_out: r.8,
            stage_outputs: r.9,
        })
        .collect())
}

/// The content key parts of some chunks: `(chunk, content hash hex, seq, lang)`.
pub async fn chunk_keys(
    conn: &mut Conn,
    chunk_ids: &[Uuid],
) -> Result<Vec<(ChunkId, String, i32, String)>> {
    if chunk_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<(Uuid, String, i32, String)> = sqlx::query_as(
        "SELECT c.id, encode(d.content_hash, 'hex'), c.seq, c.lang
         FROM chunk c JOIN source_doc d ON d.id = c.doc_id
         WHERE c.id = ANY($1)",
    )
    .bind(chunk_ids)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|r| (ChunkId(r.0), r.1, r.2, r.3))
        .collect())
}

/// A chunk found by its content key.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyedChunk {
    /// The chunk.
    pub chunk_id: ChunkId,
    /// Its document.
    pub doc_id: DocId,
    /// Chunk language.
    pub lang: String,
    /// Stored chunk text.
    pub text: String,
    /// Text of the preceding chunk of the same document.
    pub prev_text: Option<String>,
}

/// The chunk with content key `<content_hash hex>:<seq>`. When several
/// documents share the content hash, the latest version with the lowest ID
/// is taken. `None` for an unknown key or a hash that is not hex.
pub async fn chunk_by_key(
    conn: &mut Conn,
    content_hash_hex: &str,
    seq: i32,
) -> Result<Option<KeyedChunk>> {
    let is_hex = !content_hash_hex.is_empty()
        && content_hash_hex.len().is_multiple_of(2)
        && content_hash_hex.bytes().all(|b| b.is_ascii_hexdigit());
    if !is_hex {
        return Ok(None);
    }
    let row: Option<(Uuid, Uuid, String, String, Option<String>)> = sqlx::query_as(
        "SELECT c.id, c.doc_id, c.lang, c.text, p.text
         FROM chunk c
         JOIN source_doc d ON d.id = c.doc_id
         LEFT JOIN chunk p ON p.doc_id = c.doc_id AND p.seq = c.seq - 1
         WHERE d.content_hash = decode($1, 'hex') AND c.seq = $2
         ORDER BY d.is_latest DESC, d.id
         LIMIT 1",
    )
    .bind(content_hash_hex)
    .bind(seq)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(row.map(|r| KeyedChunk {
        chunk_id: ChunkId(r.0),
        doc_id: DocId(r.1),
        lang: r.2,
        text: r.3,
        prev_text: r.4,
    }))
}

#[derive(Debug, sqlx::FromRow)]
struct EvalClaimRow {
    id: Uuid,
    run_id: Option<Uuid>,
    dedup_key: String,
    claim_type: String,
    polarity: String,
    quote: String,
    quote_lang: String,
    translation: Option<String>,
    quote_start: i32,
    quote_end: i32,
    chunk_id: Uuid,
    content_hash: String,
    seq: i32,
    url: String,
    snapshot_key: String,
    verdict: Option<String>,
    verify_scores: Option<Value>,
    extract_confidence: Option<f32>,
    model_versions: Value,
    review_status: String,
    usable: bool,
    quote_ok: bool,
}

/// A stored claim as `per_claim.jsonl` reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct EvalClaim {
    /// The claim.
    pub id: ClaimId,
    /// Run that wrote it (`None` for a reviewer-authored claim).
    pub run_id: Option<RunId>,
    /// De-duplication key.
    pub dedup_key: String,
    /// Claim type (string form).
    pub claim_type: String,
    /// Polarity (string form).
    pub polarity: String,
    /// The quote.
    pub quote: String,
    /// Its language.
    pub quote_lang: String,
    /// S6 translation, if any.
    pub translation: Option<String>,
    /// Quote start (byte offset into the chunk text).
    pub quote_start: i32,
    /// Quote end (exclusive).
    pub quote_end: i32,
    /// The chunk.
    pub chunk_id: ChunkId,
    /// Hex SHA-256 of the document version.
    pub content_hash: String,
    /// Position of the chunk in its document.
    pub seq: i32,
    /// Document URL.
    pub url: String,
    /// Key of the raw body in the `snapshots` bucket.
    pub snapshot_key: String,
    /// S5 verdict (string form).
    pub verdict: Option<String>,
    /// `claim.verify_scores`.
    pub verify_scores: Option<Value>,
    /// S3 probability of the chosen type.
    pub extract_confidence: Option<f32>,
    /// Stage versions stamped on the claim.
    pub model_versions: Value,
    /// Review status (string form).
    pub review_status: String,
    /// Whether the claim is in `usable_claim`.
    pub usable: bool,
    /// Whether `quote` equals the byte slice of the stored chunk.
    pub quote_ok: bool,
}

/// Every claim about an entity, in claim-ID order.
pub async fn claims_of_entity(conn: &mut Conn, entity_id: EntityId) -> Result<Vec<EvalClaim>> {
    let rows: Vec<EvalClaimRow> = sqlx::query_as(
        "SELECT cl.id, cl.run_id, cl.dedup_key, cl.claim_type::text AS claim_type, cl.polarity::text AS polarity,
                cl.quote, cl.quote_lang, cl.translation, cl.quote_start, cl.quote_end, cl.chunk_id,
                encode(d.content_hash, 'hex') AS content_hash, c.seq, d.url, d.snapshot_key,
                cl.verdict::text AS verdict, cl.verify_scores, cl.extract_confidence, cl.model_versions,
                cl.review_status::text AS review_status,
                EXISTS (SELECT 1 FROM usable_claim uc WHERE uc.id = cl.id) AS usable,
                COALESCE(substring(convert_to(c.text, 'UTF8') FROM cl.quote_start + 1 FOR cl.quote_end - cl.quote_start)
                           = convert_to(cl.quote, 'UTF8')
                         AND c.doc_id = cl.doc_id, false) AS quote_ok
         FROM claim cl
         JOIN chunk c ON c.id = cl.chunk_id
         JOIN source_doc d ON d.id = cl.doc_id
         WHERE cl.subject_entity_id = $1
         ORDER BY cl.id",
    )
    .bind(entity_id.0)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|r| EvalClaim {
            id: ClaimId(r.id),
            run_id: r.run_id.map(RunId),
            dedup_key: r.dedup_key,
            claim_type: r.claim_type,
            polarity: r.polarity,
            quote: r.quote,
            quote_lang: r.quote_lang,
            translation: r.translation,
            quote_start: r.quote_start,
            quote_end: r.quote_end,
            chunk_id: ChunkId(r.chunk_id),
            content_hash: r.content_hash,
            seq: r.seq,
            url: r.url,
            snapshot_key: r.snapshot_key,
            verdict: r.verdict,
            verify_scores: r.verify_scores,
            extract_confidence: r.extract_confidence,
            model_versions: r.model_versions,
            review_status: r.review_status,
            usable: r.usable,
            quote_ok: r.quote_ok,
        })
        .collect())
}

/// Puts an existing `train_label` row for `(chunk, card_hash,
/// teacher_version)` back to `queued` and clears its result, so that
/// `eval teacher` can label the fixed set again. Returns the row's ID, or
/// `None` when there is no such row. Only for the `eval` database.
pub async fn requeue_train_label(
    conn: &mut Conn,
    chunk_id: ChunkId,
    card_hash: &[u8],
    teacher_version: &str,
    stream: &str,
    sampled_at: OffsetDateTime,
) -> Result<Option<TrainLabelId>> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "UPDATE train_label
         SET status = 'queued', payload = NULL, located = NULL, labelled_at = NULL, superseded_by = NULL,
             stream = $4, sampled_at = $5
         WHERE chunk_id = $1 AND card_hash = $2 AND teacher_version = $3
         RETURNING id",
    )
    .bind(chunk_id.0)
    .bind(card_hash)
    .bind(teacher_version)
    .bind(stream)
    .bind(sampled_at)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(id.map(TrainLabelId))
}

/// Status, payload and `located` document of one `train_label` row.
pub async fn train_label_result(
    conn: &mut Conn,
    id: TrainLabelId,
) -> Result<Option<(String, Option<Value>, Option<Value>)>> {
    sqlx::query_as("SELECT status::text, payload, located FROM train_label WHERE id = $1")
        .bind(id.0)
        .fetch_optional(conn)
        .await
        .db()
}
