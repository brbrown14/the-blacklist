//! SQL of the continuous-learning loop (section 07): teacher sampling and
//! labels, the reference set built from review clicks, the trainer hand-off
//! (`train_run`), promotion-gate inputs, drift and spot checks.
//!
//! Tables: `train_label`, `weak_label`, `spot_check`, `ref_group`,
//! `ref_group_member`, and (migration 0017) `train_run`, `ref_band`,
//! `ref_example`. The model registry itself is in [`super::models`].

use bb_core::enums::{StageRole, TrainLabelStatus};
use bb_core::ids::{ChunkId, ClaimId, EntityId, ReviewActionId, SpotCheckId, TrainLabelId};
use bb_core::{Error, Result};
use serde_json::Value;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{channels, Conn, DbResultExt};

// ---------------------------------------------------------------------------
// Teacher sampling
// ---------------------------------------------------------------------------

/// A `(chunk, entity)` pair proposed by a sampling stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// The chunk.
    pub chunk_id: ChunkId,
    /// The target entity the chunk would be labelled for.
    pub entity_id: EntityId,
    /// `chunk.lang`.
    pub lang: String,
}

type CandidateRow = (Uuid, Uuid, String);

fn candidates(rows: Vec<CandidateRow>) -> Vec<Candidate> {
    rows.into_iter()
        .map(|(c, e, lang)| Candidate {
            chunk_id: ChunkId(c),
            entity_id: EntityId(e),
            lang,
        })
        .collect()
}

/// SQL condition: the pair `<alias>.chunk_id, <alias>.entity_id` has no label
/// from teacher version `$1` yet and the chunk was never flagged as a prompt
/// injection suspect.
fn fresh_pair(alias: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM train_label t
                     WHERE t.chunk_id = {alias}.chunk_id AND t.entity_id = {alias}.entity_id AND t.teacher_version = $1)
         AND NOT EXISTS (SELECT 1 FROM run_chunk ri WHERE ri.chunk_id = {alias}.chunk_id AND ri.injection_suspect)"
    )
}

/// Rows still waiting for the teacher.
pub async fn count_queued(conn: &mut Conn) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM train_label WHERE status = 'queued'")
        .fetch_one(conn)
        .await
        .db()
}

/// Uncertainty stream, part 1: chunks of recent runs ordered by the smallest
/// decision margin the chain recorded (`run_chunk.stage_outputs ->> 'min_margin'`).
pub async fn stream_uncertainty_margin(
    conn: &mut Conn,
    teacher_version: &str,
    since: OffsetDateTime,
    limit: i64,
) -> Result<Vec<Candidate>> {
    let sql = format!(
        "SELECT x.chunk_id, x.entity_id, c.lang
         FROM (SELECT DISTINCT ON (rc.chunk_id, r.entity_id) rc.chunk_id, r.entity_id,
                      (rc.stage_outputs ->> 'min_margin')::real AS margin
               FROM run_chunk rc
               JOIN analysis_run r ON r.id = rc.run_id
               WHERE r.created_at >= $2
                 AND jsonb_typeof(rc.stage_outputs -> 'min_margin') = 'number'
               ORDER BY rc.chunk_id, r.entity_id, r.created_at DESC) x
         JOIN chunk c ON c.id = x.chunk_id
         WHERE {}
         ORDER BY x.margin ASC, x.chunk_id
         LIMIT $3",
        fresh_pair("x")
    );
    let rows: Vec<CandidateRow> = sqlx::query_as(crate::dynsql(&sql))
        .bind(teacher_version)
        .bind(since)
        .bind(limit)
        .fetch_all(conn)
        .await
        .db()?;
    Ok(candidates(rows))
}

/// Uncertainty stream, part 2: chunks whose cached S1 probability lies within
/// `band` of the S1 threshold.
pub async fn stream_uncertainty_s1(
    conn: &mut Conn,
    teacher_version: &str,
    since: OffsetDateTime,
    theta1: f32,
    band: f32,
    limit: i64,
) -> Result<Vec<Candidate>> {
    let sql = format!(
        "SELECT x.chunk_id, x.entity_id, c.lang
         FROM chunk_relevance x
         JOIN chunk c ON c.id = x.chunk_id
         WHERE x.scored_at >= $2 AND abs(x.p_relevant - $3) <= $4 AND {}
         ORDER BY abs(x.p_relevant - $3), x.chunk_id
         LIMIT $5",
        fresh_pair("x")
    );
    let rows: Vec<CandidateRow> = sqlx::query_as(crate::dynsql(&sql))
        .bind(teacher_version)
        .bind(since)
        .bind(theta1)
        .bind(band)
        .bind(limit)
        .fetch_all(conn)
        .await
        .db()?;
    Ok(candidates(rows))
}

/// Disagreement stream: chunks of entities where a weak signal and the
/// system disagree (strong positive prior but no tier above 0; hard-negative
/// candidate at T3/T4) or where a spot-check answer disagreed since
/// `spot_since`.
pub async fn stream_disagreement(
    conn: &mut Conn,
    teacher_version: &str,
    spot_since: OffsetDateTime,
    limit: i64,
) -> Result<Vec<Candidate>> {
    let sql = format!(
        "WITH ents AS (
           SELECT w.entity_id FROM weak_label w
           WHERE w.entity_id IS NOT NULL AND w.signal IN ('positive_prior', 'association_prior') AND w.value >= 0.5
             AND NOT EXISTS (SELECT 1 FROM assessment a
                             WHERE a.entity_id = w.entity_id AND a.status IN ('draft', 'in_review', 'published')
                               AND COALESCE(a.override_tier, a.tier) > 0)
           UNION
           SELECT w.entity_id FROM weak_label w
           WHERE w.entity_id IS NOT NULL AND w.signal LIKE 'hn\\_%'
             AND EXISTS (SELECT 1 FROM assessment a
                         WHERE a.entity_id = w.entity_id AND a.status IN ('in_review', 'published')
                           AND COALESCE(a.override_tier, a.tier) >= 3)
           UNION
           SELECT s.entity_id FROM spot_check s
           WHERE s.entity_id IS NOT NULL AND s.answered_at >= $2
             AND COALESCE(s.answer ->> 'answer', s.answer #>> '{{}}') IN ('higher', 'too_low', 'too_high', 'disagree')
         )
         SELECT m.chunk_id, m.entity_id, c.lang
         FROM ents e
         JOIN LATERAL (SELECT DISTINCT cm.chunk_id, cm.entity_id FROM chunk_mention cm
                       WHERE cm.entity_id = e.entity_id LIMIT 200) m ON true
         JOIN chunk c ON c.id = m.chunk_id
         WHERE {}
         ORDER BY c.lexicon_hits DESC, c.id
         LIMIT $3",
        fresh_pair("m")
    );
    let rows: Vec<CandidateRow> = sqlx::query_as(crate::dynsql(&sql))
        .bind(teacher_version)
        .bind(spot_since)
        .bind(limit)
        .fetch_all(conn)
        .await
        .db()?;
    Ok(candidates(rows))
}

/// Coverage stream, part 1: chunks of hard-negative candidates
/// (`weak_label.signal LIKE 'hn_%'`), in a seeded pseudo-random order.
pub async fn stream_coverage_hard_negative(
    conn: &mut Conn,
    teacher_version: &str,
    seed: &str,
    limit: i64,
) -> Result<Vec<Candidate>> {
    let sql = format!(
        "SELECT m.chunk_id, m.entity_id, c.lang
         FROM (SELECT DISTINCT w.entity_id FROM weak_label w
               WHERE w.entity_id IS NOT NULL AND w.signal LIKE 'hn\\_%') e
         JOIN LATERAL (SELECT DISTINCT cm.chunk_id, cm.entity_id FROM chunk_mention cm
                       WHERE cm.entity_id = e.entity_id LIMIT 50) m ON true
         JOIN chunk c ON c.id = m.chunk_id
         WHERE {}
         ORDER BY md5(m.chunk_id::text || $2)
         LIMIT $3",
        fresh_pair("m")
    );
    let rows: Vec<CandidateRow> = sqlx::query_as(crate::dynsql(&sql))
        .bind(teacher_version)
        .bind(seed)
        .bind(limit)
        .fetch_all(conn)
        .await
        .db()?;
    Ok(candidates(rows))
}

/// Coverage stream, part 2: chunks in one under-represented language.
pub async fn stream_coverage_lang(
    conn: &mut Conn,
    teacher_version: &str,
    lang: &str,
    limit: i64,
) -> Result<Vec<Candidate>> {
    let sql = format!(
        "SELECT m.chunk_id, m.entity_id, c.lang
         FROM chunk c
         JOIN LATERAL (SELECT DISTINCT cm.chunk_id, cm.entity_id FROM chunk_mention cm WHERE cm.chunk_id = c.id) m ON true
         WHERE c.lang = $2 AND {}
         LIMIT $3",
        fresh_pair("m")
    );
    let rows: Vec<CandidateRow> = sqlx::query_as(crate::dynsql(&sql))
        .bind(teacher_version)
        .bind(lang)
        .bind(limit)
        .fetch_all(conn)
        .await
        .db()?;
    Ok(candidates(rows))
}

/// Finished teacher labels per language (`kept` + `negative`).
pub async fn label_counts_by_lang(conn: &mut Conn) -> Result<Vec<(String, i64)>> {
    sqlx::query_as("SELECT lang, count(*) FROM train_label WHERE status IN ('kept', 'negative') GROUP BY lang ORDER BY lang")
        .fetch_all(conn)
        .await
        .db()
}

/// Languages present among chunks created since `since`, most frequent first.
pub async fn recent_chunk_langs(
    conn: &mut Conn,
    since: OffsetDateTime,
) -> Result<Vec<(String, i64)>> {
    sqlx::query_as("SELECT lang, count(*) AS n FROM chunk WHERE created_at >= $1 GROUP BY lang ORDER BY n DESC, lang LIMIT 40")
        .bind(since)
        .fetch_all(conn)
        .await
        .db()
}

/// Fresh stream: chunks created since `since`, newest first.
pub async fn stream_fresh(
    conn: &mut Conn,
    teacher_version: &str,
    since: OffsetDateTime,
    limit: i64,
) -> Result<Vec<Candidate>> {
    let sql = format!(
        "SELECT m.chunk_id, m.entity_id, c.lang
         FROM chunk c
         JOIN LATERAL (SELECT DISTINCT cm.chunk_id, cm.entity_id FROM chunk_mention cm WHERE cm.chunk_id = c.id) m ON true
         WHERE c.created_at >= $2 AND {}
         ORDER BY c.created_at DESC, c.id
         LIMIT $3",
        fresh_pair("m")
    );
    let rows: Vec<CandidateRow> = sqlx::query_as(crate::dynsql(&sql))
        .bind(teacher_version)
        .bind(since)
        .bind(limit)
        .fetch_all(conn)
        .await
        .db()?;
    Ok(candidates(rows))
}

/// Planner estimate of the number of `chunk_mention` rows (for the random
/// stream's sampling percentage). 0 when the table was never analysed.
pub async fn mention_estimate(conn: &mut Conn) -> Result<f64> {
    let n: Option<f32> = sqlx::query_scalar(
        "SELECT reltuples FROM pg_class WHERE relname = 'chunk_mention' AND relkind = 'r'",
    )
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(f64::from(n.unwrap_or(0.0)).max(0.0))
}

/// Random stream: a Bernoulli sample of band mentions, in a seeded order.
/// `percent` is the sampling percentage (0 < percent ≤ 100).
pub async fn stream_random(
    conn: &mut Conn,
    teacher_version: &str,
    percent: f32,
    seed: &str,
    limit: i64,
) -> Result<Vec<Candidate>> {
    // UNVERIFIED: PostgreSQL accepts a bind parameter as the TABLESAMPLE
    // argument (the grammar takes an expression list); not run here.
    let sql = format!(
        "SELECT m.chunk_id, m.entity_id, c.lang
         FROM (SELECT DISTINCT s.chunk_id, s.entity_id
               FROM chunk_mention s TABLESAMPLE BERNOULLI ($2::real)) m
         JOIN chunk c ON c.id = m.chunk_id
         JOIN entity e ON e.id = m.entity_id AND e.kind = 'band' AND e.status = 'active'
         WHERE {}
         ORDER BY md5(m.chunk_id::text || $3)
         LIMIT $4",
        fresh_pair("m")
    );
    let rows: Vec<CandidateRow> = sqlx::query_as(crate::dynsql(&sql))
        .bind(teacher_version)
        .bind(percent.clamp(0.0001, 100.0))
        .bind(seed)
        .bind(limit)
        .fetch_all(conn)
        .await
        .db()?;
    Ok(candidates(rows))
}

/// A `train_label` row to queue.
#[derive(Debug, Clone)]
pub struct NewTrainLabel {
    /// Row ID.
    pub id: TrainLabelId,
    /// Chunk to label.
    pub chunk_id: ChunkId,
    /// Target entity.
    pub entity_id: EntityId,
    /// Hash of the target card the teacher will see.
    pub card_hash: [u8; 32],
    /// Teacher version stamp.
    pub teacher_version: String,
    /// Sampling stream.
    pub stream: &'static str,
    /// Chunk language.
    pub lang: String,
    /// Sampling time.
    pub sampled_at: OffsetDateTime,
}

/// Inserts a queued label. Returns `false` when `(chunk, card_hash,
/// teacher_version)` was already sampled (nothing is written).
pub async fn insert_queued(conn: &mut Conn, row: &NewTrainLabel) -> Result<bool> {
    let got: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO train_label (id, chunk_id, entity_id, card_hash, teacher_version, stream, status, lang, sampled_at)
         VALUES ($1, $2, $3, $4, $5, $6, 'queued', $7, $8)
         ON CONFLICT (chunk_id, card_hash, teacher_version) DO NOTHING
         RETURNING id",
    )
    .bind(row.id.0)
    .bind(row.chunk_id.0)
    .bind(row.entity_id.0)
    .bind(&row.card_hash[..])
    .bind(&row.teacher_version)
    .bind(row.stream)
    .bind(&row.lang)
    .bind(row.sampled_at)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(got.is_some())
}

// ---------------------------------------------------------------------------
// Teacher labelling
// ---------------------------------------------------------------------------

#[derive(Debug, sqlx::FromRow)]
struct LabelTaskRow {
    id: Uuid,
    chunk_id: Uuid,
    entity_id: Uuid,
    card_hash: Vec<u8>,
    teacher_version: String,
    stream: String,
    status: String,
    lang: String,
    text: String,
    heading_path: Option<String>,
    doc_title: Option<String>,
    domain: String,
    published_at: Option<OffsetDateTime>,
    prev_text: Option<String>,
    injection_suspect: bool,
}

/// Everything `teacher.label` needs for one queued row.
#[derive(Debug, Clone)]
pub struct LabelTask {
    /// Row ID.
    pub id: TrainLabelId,
    /// The chunk.
    pub chunk_id: ChunkId,
    /// Target entity.
    pub entity_id: EntityId,
    /// Card hash stored at sampling time.
    pub card_hash: Vec<u8>,
    /// Teacher version the row was sampled for.
    pub teacher_version: String,
    /// Sampling stream.
    pub stream: String,
    /// Current status.
    pub status: TrainLabelStatus,
    /// Chunk language.
    pub lang: String,
    /// Stored chunk text; all offsets are byte offsets into it.
    pub text: String,
    /// Heading path of the chunk.
    pub heading_path: Option<String>,
    /// Document title.
    pub doc_title: Option<String>,
    /// Source domain.
    pub domain: String,
    /// Publication time from the page.
    pub published_at: Option<OffsetDateTime>,
    /// Text of the preceding chunk of the same document.
    pub prev_text: Option<String>,
    /// Whether any run flagged the chunk as an injection suspect.
    pub injection_suspect: bool,
}

/// Loads one label task; `None` when the row is gone.
pub async fn load_label_task(conn: &mut Conn, id: TrainLabelId) -> Result<Option<LabelTask>> {
    let row: Option<LabelTaskRow> = sqlx::query_as(
        "SELECT t.id, t.chunk_id, t.entity_id, t.card_hash, t.teacher_version, t.stream, t.status::text AS status, t.lang,
                c.text, c.heading_path, d.title AS doc_title, d.domain, d.published_at, p.text AS prev_text,
                EXISTS (SELECT 1 FROM run_chunk rc WHERE rc.chunk_id = t.chunk_id AND rc.injection_suspect) AS injection_suspect
         FROM train_label t
         JOIN chunk c ON c.id = t.chunk_id
         JOIN source_doc d ON d.id = c.doc_id
         LEFT JOIN chunk p ON p.doc_id = c.doc_id AND p.seq = c.seq - 1
         WHERE t.id = $1",
    )
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    let Some(r) = row else { return Ok(None) };
    Ok(Some(LabelTask {
        id: TrainLabelId(r.id),
        chunk_id: ChunkId(r.chunk_id),
        entity_id: EntityId(r.entity_id),
        card_hash: r.card_hash,
        teacher_version: r.teacher_version,
        stream: r.stream,
        status: crate::parse_enum(&r.status)?,
        lang: r.lang,
        text: r.text,
        heading_path: r.heading_path,
        doc_title: r.doc_title,
        domain: r.domain,
        published_at: r.published_at,
        prev_text: r.prev_text,
        injection_suspect: r.injection_suspect,
    }))
}

/// Writes the teacher's result for a queued row. Returns `false` when the row
/// was not `queued` any more (a duplicate delivery; nothing is written).
pub async fn finish_label(
    conn: &mut Conn,
    id: TrainLabelId,
    status: TrainLabelStatus,
    payload: &Value,
    located: &Value,
    labelled_at: OffsetDateTime,
) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE train_label
         SET status = $2::train_label_status, payload = $3, located = $4, labelled_at = $5
         WHERE id = $1 AND status = 'queued'",
    )
    .bind(id.0)
    .bind(status.as_str())
    .bind(payload)
    .bind(located)
    .bind(labelled_at)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// Finished teacher rows for one `(chunk, entity)`: `(id, located)`.
pub async fn teacher_rows_for(
    conn: &mut Conn,
    chunk_id: ChunkId,
    entity_id: EntityId,
) -> Result<Vec<(TrainLabelId, Value)>> {
    let rows: Vec<(Uuid, Option<Value>)> = sqlx::query_as(
        "SELECT id, located FROM train_label
         WHERE chunk_id = $1 AND entity_id = $2 AND status IN ('kept', 'negative')",
    )
    .bind(chunk_id.0)
    .bind(entity_id.0)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|(id, located)| (TrainLabelId(id), located.unwrap_or(Value::Null)))
        .collect())
}

/// Marks a teacher row as superseded by a review click. `action` is the
/// `review_action` that carries the click, when one exists.
pub async fn supersede(
    conn: &mut Conn,
    id: TrainLabelId,
    action: Option<ReviewActionId>,
) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE train_label SET status = 'superseded_by_review', superseded_by = $2
         WHERE id = $1 AND status IN ('kept', 'negative')",
    )
    .bind(id.0)
    .bind(action.map(|a| a.0))
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// Teacher labels finished after `since` with one of `statuses`.
pub async fn count_labels_since(
    conn: &mut Conn,
    since: Option<OffsetDateTime>,
    statuses: &[&str],
) -> Result<i64> {
    let statuses: Vec<String> = statuses.iter().map(|s| (*s).to_owned()).collect();
    sqlx::query_scalar(
        "SELECT count(*) FROM train_label
         WHERE labelled_at > COALESCE($1, '-infinity'::timestamptz) AND status::text = ANY($2)",
    )
    .bind(since)
    .bind(&statuses)
    .fetch_one(conn)
    .await
    .db()
}

/// Label counts by status since `since` (for the nightly log line).
pub async fn label_status_counts(
    conn: &mut Conn,
    since: OffsetDateTime,
) -> Result<Vec<(String, i64)>> {
    sqlx::query_as(
        "SELECT status::text, count(*) FROM train_label
         WHERE COALESCE(labelled_at, sampled_at) >= $1 GROUP BY status ORDER BY status",
    )
    .bind(since)
    .fetch_all(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// Reference set: review clicks as labels
// ---------------------------------------------------------------------------

#[derive(Debug, sqlx::FromRow)]
struct ReviewedClaimRow {
    id: Uuid,
    entity_id: Uuid,
    chunk_id: Uuid,
    claim_type: String,
    polarity: String,
    quote_start: i32,
    quote_end: i32,
    review_status: String,
    manual: bool,
    as_of: OffsetDateTime,
    text: String,
    lang: String,
    prev_text: Option<String>,
    action_id: Option<Uuid>,
    action: Option<String>,
    action_before: Option<Value>,
    action_after: Option<Value>,
}

/// A claim that carries a reviewer decision, with the text needed to turn it
/// into per-stage labels.
#[derive(Debug, Clone)]
pub struct ReviewedClaim {
    /// The claim.
    pub claim_id: ClaimId,
    /// Subject entity.
    pub entity_id: EntityId,
    /// Chunk the quote is in.
    pub chunk_id: ChunkId,
    /// Current claim type (after any reclassification).
    pub claim_type: String,
    /// Current polarity.
    pub polarity: String,
    /// Quote start (byte offset into `text`).
    pub quote_start: i32,
    /// Quote end (exclusive).
    pub quote_end: i32,
    /// `approved` or `rejected` (or `pending` for a manual claim).
    pub review_status: String,
    /// Whether a reviewer wrote the claim by hand.
    pub manual: bool,
    /// Time of the decision.
    pub as_of: OffsetDateTime,
    /// Chunk text.
    pub text: String,
    /// Chunk language.
    pub lang: String,
    /// Preceding chunk text.
    pub prev_text: Option<String>,
    /// Latest `review_action` on the claim.
    pub action_id: Option<ReviewActionId>,
    /// Its action name.
    pub action: Option<String>,
    /// Its `before` document.
    pub action_before: Option<Value>,
    /// Its `after` document (`reason_code`, corrections).
    pub action_after: Option<Value>,
}

/// Claims with a reviewer decision newer than the keyset position
/// `(after_time, after_id)`, oldest first.
pub async fn reviewed_claims_after(
    conn: &mut Conn,
    after_time: OffsetDateTime,
    after_id: Uuid,
    limit: i64,
) -> Result<Vec<ReviewedClaim>> {
    let rows: Vec<ReviewedClaimRow> = sqlx::query_as(
        "SELECT x.id, x.entity_id, x.chunk_id, x.claim_type, x.polarity, x.quote_start, x.quote_end, x.review_status,
                x.manual, x.as_of, c.text, c.lang, p.text AS prev_text,
                ra.id AS action_id, ra.action, ra.before AS action_before, ra.after AS action_after
         FROM (SELECT cl.id, cl.subject_entity_id AS entity_id, cl.chunk_id, cl.claim_type::text AS claim_type,
                      cl.polarity::text AS polarity, cl.quote_start, cl.quote_end, cl.review_status::text AS review_status,
                      COALESCE(cl.model_versions ->> 'author' = 'human', false) AS manual,
                      GREATEST(cl.updated_at, COALESCE(cl.reviewed_at, cl.updated_at)) AS as_of
               FROM claim cl
               WHERE cl.review_status <> 'pending' OR cl.model_versions ->> 'author' = 'human') x
         JOIN chunk c ON c.id = x.chunk_id
         LEFT JOIN chunk p ON p.doc_id = c.doc_id AND p.seq = c.seq - 1
         LEFT JOIN LATERAL (SELECT r.id, r.action, r.before, r.after FROM review_action r
                            WHERE r.target_type = 'claim' AND r.target_id = x.id
                            ORDER BY r.at DESC LIMIT 1) ra ON true
         WHERE (x.as_of, x.id) > ($1, $2)
         ORDER BY x.as_of, x.id
         LIMIT $3",
    )
    .bind(after_time)
    .bind(after_id)
    .bind(limit)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|r| ReviewedClaim {
            claim_id: ClaimId(r.id),
            entity_id: EntityId(r.entity_id),
            chunk_id: ChunkId(r.chunk_id),
            claim_type: r.claim_type,
            polarity: r.polarity,
            quote_start: r.quote_start,
            quote_end: r.quote_end,
            review_status: r.review_status,
            manual: r.manual,
            as_of: r.as_of,
            text: r.text,
            lang: r.lang,
            prev_text: r.prev_text,
            action_id: r.action_id.map(ReviewActionId),
            action: r.action,
            action_before: r.action_before,
            action_after: r.action_after,
        })
        .collect())
}

/// One row of `ref_example` (claim-level reference label).
#[derive(Debug, Clone)]
pub struct RefExample {
    /// The reviewed claim.
    pub claim_id: ClaimId,
    /// Subject entity.
    pub entity_id: EntityId,
    /// Chunk.
    pub chunk_id: ChunkId,
    /// Chunk language.
    pub lang: String,
    /// `approved`, `rejected` or `manual`.
    pub decision: String,
    /// Reject reason code, when rejected.
    pub reason_code: Option<String>,
    /// Per-stage labels (`train/CONTRACT.md`, "Reference examples").
    pub labels: Value,
    /// Ready-made model inputs per stage.
    pub inputs: Value,
    /// The click.
    pub review_action_id: Option<ReviewActionId>,
    /// Decision time.
    pub as_of: OffsetDateTime,
}

/// Inserts or replaces a reference example (the later click wins).
pub async fn upsert_ref_example(conn: &mut Conn, e: &RefExample) -> Result<()> {
    sqlx::query(
        "INSERT INTO ref_example (claim_id, entity_id, chunk_id, lang, decision, reason_code, labels, inputs,
                                  review_action_id, as_of, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, now())
         ON CONFLICT (claim_id) DO UPDATE
           SET entity_id = EXCLUDED.entity_id, chunk_id = EXCLUDED.chunk_id, lang = EXCLUDED.lang,
               decision = EXCLUDED.decision, reason_code = EXCLUDED.reason_code, labels = EXCLUDED.labels,
               inputs = EXCLUDED.inputs, review_action_id = EXCLUDED.review_action_id, as_of = EXCLUDED.as_of,
               updated_at = now()
           WHERE ref_example.as_of <= EXCLUDED.as_of",
    )
    .bind(e.claim_id.0)
    .bind(e.entity_id.0)
    .bind(e.chunk_id.0)
    .bind(&e.lang)
    .bind(&e.decision)
    .bind(&e.reason_code)
    .bind(&e.labels)
    .bind(&e.inputs)
    .bind(e.review_action_id.map(|a| a.0))
    .bind(e.as_of)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// A reference example with its split and chunk text (gate input).
#[derive(Debug, Clone)]
pub struct RefExampleItem {
    /// The example.
    pub example: RefExample,
    /// `train`, `val` or `test`.
    pub split: String,
    /// Chunk text.
    pub text: String,
}

/// Reference examples of the given splits, newest first.
pub async fn ref_examples(
    conn: &mut Conn,
    splits: &[&str],
    limit: i64,
) -> Result<Vec<RefExampleItem>> {
    let splits: Vec<String> = splits.iter().map(|s| (*s).to_owned()).collect();
    type Row = (
        Uuid,
        Uuid,
        Uuid,
        String,
        String,
        Option<String>,
        Value,
        Value,
        Option<Uuid>,
        OffsetDateTime,
        String,
        String,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT e.claim_id, e.entity_id, e.chunk_id, e.lang, e.decision, e.reason_code, e.labels, e.inputs,
                e.review_action_id, e.as_of, e.split, c.text
         FROM ref_example_split e
         JOIN chunk c ON c.id = e.chunk_id
         WHERE e.split = ANY($1)
         ORDER BY e.as_of DESC, e.claim_id
         LIMIT $2",
    )
    .bind(&splits)
    .bind(limit)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|r| RefExampleItem {
            example: RefExample {
                claim_id: ClaimId(r.0),
                entity_id: EntityId(r.1),
                chunk_id: ChunkId(r.2),
                lang: r.3,
                decision: r.4,
                reason_code: r.5,
                labels: r.6,
                inputs: r.7,
                review_action_id: r.8.map(ReviewActionId),
                as_of: r.9,
            },
            split: r.10,
            text: r.11,
        })
        .collect())
}

/// Reference examples for one `(chunk, entity)` changed after `since`
/// (supersession of teacher rows).
pub async fn ref_examples_changed_since(
    conn: &mut Conn,
    since: OffsetDateTime,
    limit: i64,
) -> Result<Vec<RefExample>> {
    type Row = (
        Uuid,
        Uuid,
        Uuid,
        String,
        String,
        Option<String>,
        Value,
        Value,
        Option<Uuid>,
        OffsetDateTime,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT claim_id, entity_id, chunk_id, lang, decision, reason_code, labels, inputs, review_action_id, as_of
         FROM ref_example WHERE updated_at > $1 ORDER BY updated_at, claim_id LIMIT $2",
    )
    .bind(since)
    .bind(limit)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|r| RefExample {
            claim_id: ClaimId(r.0),
            entity_id: EntityId(r.1),
            chunk_id: ChunkId(r.2),
            lang: r.3,
            decision: r.4,
            reason_code: r.5,
            labels: r.6,
            inputs: r.7,
            review_action_id: r.8.map(ReviewActionId),
            as_of: r.9,
        })
        .collect())
}

/// A band-level reference label.
#[derive(Debug, Clone, PartialEq)]
pub struct RefBand {
    /// The band.
    pub entity_id: EntityId,
    /// Reviewer-confirmed tier.
    pub tier: i16,
    /// Tier the system proposed.
    pub system_tier: Option<i16>,
    /// `review` or `spot_check`.
    pub origin: String,
    /// Whether a `hn_*` weak label marks the band as a hard-negative candidate.
    pub hard_negative: bool,
    /// Assessment the label was read from.
    pub assessment_id: Option<Uuid>,
    /// Scorer features of that assessment.
    pub features: Value,
    /// Decision time.
    pub as_of: OffsetDateTime,
}

type RefBandRow = (Uuid, i16, Option<i16>, bool, Uuid, Value, OffsetDateTime);

fn ref_band(r: RefBandRow, origin: &str) -> RefBand {
    RefBand {
        entity_id: EntityId(r.0),
        tier: r.1,
        system_tier: r.2,
        origin: origin.to_owned(),
        hard_negative: r.3,
        assessment_id: Some(r.4),
        features: r.5,
        as_of: r.6,
    }
}

/// Published assessments a reviewer signed off, changed after `since`.
pub async fn reviewed_bands_since(
    conn: &mut Conn,
    since: OffsetDateTime,
    limit: i64,
) -> Result<Vec<RefBand>> {
    let rows: Vec<RefBandRow> = sqlx::query_as(
        "SELECT a.entity_id, COALESCE(a.override_tier, a.tier) AS tier, a.model_tier,
                EXISTS (SELECT 1 FROM weak_label w WHERE w.entity_id = a.entity_id AND w.signal LIKE 'hn\\_%') AS hn,
                a.id, a.features, a.updated_at
         FROM assessment a
         WHERE a.status = 'published' AND a.reviewed_by IS NOT NULL AND a.updated_at > $1
         ORDER BY a.updated_at, a.id
         LIMIT $2",
    )
    .bind(since)
    .bind(limit)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(|r| ref_band(r, "review")).collect())
}

/// Bands whose published tier a spot-check answer confirmed (`agree`) after
/// `since`.
pub async fn spot_check_bands_since(
    conn: &mut Conn,
    since: OffsetDateTime,
    limit: i64,
) -> Result<Vec<RefBand>> {
    let rows: Vec<RefBandRow> = sqlx::query_as(
        "SELECT a.entity_id, COALESCE(a.override_tier, a.tier) AS tier, a.model_tier,
                EXISTS (SELECT 1 FROM weak_label w WHERE w.entity_id = a.entity_id AND w.signal LIKE 'hn\\_%') AS hn,
                a.id, a.features, s.answered_at
         FROM spot_check s
         JOIN assessment a ON a.entity_id = s.entity_id AND a.status = 'published'
         WHERE s.entity_id IS NOT NULL AND s.answered_at > $1
           AND s.stream IN ('random_t0', 'random_t2', 'hard_negative', 'consistency_recheck')
           AND COALESCE(s.answer ->> 'answer', s.answer #>> '{}') = 'agree'
         ORDER BY s.answered_at, s.id
         LIMIT $2",
    )
    .bind(since)
    .bind(limit)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|r| ref_band(r, "spot_check"))
        .collect())
}

/// Inserts or replaces a band label (the later decision wins).
pub async fn upsert_ref_band(conn: &mut Conn, b: &RefBand) -> Result<()> {
    sqlx::query(
        "INSERT INTO ref_band (entity_id, tier, system_tier, origin, hard_negative, assessment_id, features, as_of, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now())
         ON CONFLICT (entity_id) DO UPDATE
           SET tier = EXCLUDED.tier, system_tier = EXCLUDED.system_tier, origin = EXCLUDED.origin,
               hard_negative = EXCLUDED.hard_negative, assessment_id = EXCLUDED.assessment_id,
               features = EXCLUDED.features, as_of = EXCLUDED.as_of, updated_at = now()
           WHERE ref_band.as_of <= EXCLUDED.as_of",
    )
    .bind(b.entity_id.0)
    .bind(b.tier)
    .bind(b.system_tier)
    .bind(&b.origin)
    .bind(b.hard_negative)
    .bind(b.assessment_id)
    .bind(&b.features)
    .bind(b.as_of)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Band labels of the given splits: `(band, split)`.
pub async fn ref_bands(conn: &mut Conn, splits: &[&str]) -> Result<Vec<(RefBand, String)>> {
    let splits: Vec<String> = splits.iter().map(|s| (*s).to_owned()).collect();
    type Row = (
        Uuid,
        i16,
        Option<i16>,
        String,
        bool,
        Option<Uuid>,
        Value,
        OffsetDateTime,
        String,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT entity_id, tier, system_tier, origin, hard_negative, assessment_id, features, as_of, split
         FROM ref_band_split WHERE split = ANY($1) ORDER BY entity_id",
    )
    .bind(&splits)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|r| {
            (
                RefBand {
                    entity_id: EntityId(r.0),
                    tier: r.1,
                    system_tier: r.2,
                    origin: r.3,
                    hard_negative: r.4,
                    assessment_id: r.5,
                    features: r.6,
                    as_of: r.7,
                },
                r.8,
            )
        })
        .collect())
}

/// Band labels per split: `(split, serious, count)`, where `serious` means
/// tier 3 or 4.
pub async fn ref_band_split_counts(conn: &mut Conn) -> Result<Vec<(String, bool, i64)>> {
    sqlx::query_as("SELECT split, tier IN (3, 4) AS serious, count(*) FROM ref_band_split GROUP BY 1, 2 ORDER BY 1, 2")
        .fetch_all(conn)
        .await
        .db()
}

/// Reference examples changed after `since`.
pub async fn count_ref_examples_since(
    conn: &mut Conn,
    since: Option<OffsetDateTime>,
) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM ref_example WHERE updated_at > COALESCE($1, '-infinity'::timestamptz)")
        .bind(since)
        .fetch_one(conn)
        .await
        .db()
}

/// Band labels changed after `since`.
pub async fn count_ref_bands_since(conn: &mut Conn, since: Option<OffsetDateTime>) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM ref_band WHERE updated_at > COALESCE($1, '-infinity'::timestamptz)",
    )
    .bind(since)
    .fetch_one(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// Reference groups (frozen splits)
// ---------------------------------------------------------------------------

/// The group and split of an entity, when it has one.
pub async fn ref_group_of(
    conn: &mut Conn,
    entity_id: EntityId,
) -> Result<Option<(String, String)>> {
    sqlx::query_as(
        "SELECT g.id, g.split FROM ref_group_member m JOIN ref_group g ON g.id = m.group_id WHERE m.entity_id = $1",
    )
    .bind(entity_id.0)
    .fetch_optional(conn)
    .await
    .db()
}

/// Groups of entities linked to `entity_id`: split or collaboration partners,
/// bands sharing a member, entities with the same matching name, and bands on
/// the same small label roster (≤ `max_roster` bands). Ordered by group ID.
pub async fn linked_ref_groups(
    conn: &mut Conn,
    entity_id: EntityId,
    max_roster: i64,
) -> Result<Vec<(String, String)>> {
    sqlx::query_as(
        "WITH linked AS (
           SELECT CASE WHEN e.src_id = $1 THEN e.dst_id ELSE e.src_id END AS other
           FROM edge e WHERE e.kind IN ('split_with', 'collab') AND (e.src_id = $1 OR e.dst_id = $1)
           UNION
           SELECT e2.dst_id FROM edge e1
           JOIN edge e2 ON e2.src_id = e1.src_id AND e2.kind = 'member_of'
           WHERE e1.kind = 'member_of' AND e1.dst_id = $1 AND e2.dst_id <> $1
           UNION
           SELECT o.id FROM entity me JOIN entity o ON o.name_norm = me.name_norm AND o.id <> me.id
           WHERE me.id = $1
           UNION
           SELECT e2.src_id FROM edge e1
           JOIN edge e2 ON e2.dst_id = e1.dst_id AND e2.kind = 'released_on'
           WHERE e1.kind = 'released_on' AND e1.src_id = $1 AND e2.src_id <> $1
             AND (SELECT count(*) FROM edge r WHERE r.dst_id = e1.dst_id AND r.kind = 'released_on') <= $2
         )
         SELECT DISTINCT g.id, g.split
         FROM linked l
         JOIN ref_group_member m ON m.entity_id = l.other
         JOIN ref_group g ON g.id = m.group_id
         ORDER BY g.id",
    )
    .bind(entity_id.0)
    .bind(max_roster)
    .fetch_all(conn)
    .await
    .db()
}

/// Creates a group with its (frozen) split. A group that already exists is
/// left as it is.
pub async fn insert_ref_group(
    conn: &mut Conn,
    id: &str,
    split: &str,
    seed: i64,
    assigned_at: OffsetDateTime,
) -> Result<()> {
    sqlx::query("INSERT INTO ref_group (id, split, assigned_at, seed) VALUES ($1, $2, $3, $4) ON CONFLICT (id) DO NOTHING")
        .bind(id)
        .bind(split)
        .bind(assigned_at)
        .bind(seed)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// Adds an entity to a group. An entity that already has a group keeps it.
pub async fn add_ref_group_member(
    conn: &mut Conn,
    group_id: &str,
    entity_id: EntityId,
) -> Result<bool> {
    let n = sqlx::query("INSERT INTO ref_group_member (group_id, entity_id) VALUES ($1, $2) ON CONFLICT (entity_id) DO NOTHING")
        .bind(group_id)
        .bind(entity_id.0)
        .execute(conn)
        .await
        .db()?
        .rows_affected();
    Ok(n == 1)
}

/// Groups per split.
pub async fn ref_group_counts(conn: &mut Conn) -> Result<Vec<(String, i64)>> {
    sqlx::query_as("SELECT split, count(*) FROM ref_group GROUP BY split ORDER BY split")
        .fetch_all(conn)
        .await
        .db()
}

// ---------------------------------------------------------------------------
// Trainer hand-off
// ---------------------------------------------------------------------------

/// One row of `train_run`.
#[derive(Debug, Clone, PartialEq)]
pub struct TrainRun {
    /// Run ID (the ID of the `model.train` job that opened it).
    pub id: Uuid,
    /// Stage being trained.
    pub stage: StageRole,
    /// `requested`, `running`, `succeeded`, `failed` or `skipped`.
    pub status: String,
    /// Resolved parameters the trainer reads.
    pub params: Value,
    /// When the worker asked for the run.
    pub requested_at: OffsetDateTime,
    /// When the trainer picked it up.
    pub started_at: Option<OffsetDateTime>,
    /// Last trainer heartbeat.
    pub heartbeat_at: Option<OffsetDateTime>,
    /// When the trainer (or the worker, on timeout) closed it.
    pub finished_at: Option<OffsetDateTime>,
    /// `model_version.version` of the candidate the run produced.
    pub model_version: Option<String>,
    /// Failure or skip reason.
    pub error: Option<String>,
}

const TRAIN_RUN_COLS: &str = "id, stage, status, params, requested_at, started_at, heartbeat_at, finished_at, model_version, error";

type TrainRunRow = (
    Uuid,
    String,
    String,
    Value,
    OffsetDateTime,
    Option<OffsetDateTime>,
    Option<OffsetDateTime>,
    Option<OffsetDateTime>,
    Option<String>,
    Option<String>,
);

fn train_run(r: TrainRunRow) -> Result<TrainRun> {
    Ok(TrainRun {
        id: r.0,
        stage: r.1.parse::<StageRole>()?,
        status: r.2,
        params: r.3,
        requested_at: r.4,
        started_at: r.5,
        heartbeat_at: r.6,
        finished_at: r.7,
        model_version: r.8,
        error: r.9,
    })
}

/// Opens a run for `stage`, or returns the one that is already open
/// (`requested` or `running`); at most one is open per stage.
pub async fn open_train_run(
    conn: &mut Conn,
    id: Uuid,
    stage: StageRole,
    params: &Value,
    now: OffsetDateTime,
) -> Result<TrainRun> {
    sqlx::query(
        "INSERT INTO train_run (id, stage, status, params, requested_at) VALUES ($1, $2, 'requested', $3, $4)
         ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(stage.as_str())
    .bind(params)
    .bind(now)
    .execute(&mut *conn)
    .await
    .db()?;
    let row: Option<TrainRunRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {TRAIN_RUN_COLS} FROM train_run WHERE stage = $1 AND status IN ('requested', 'running')
         ORDER BY requested_at DESC LIMIT 1"
    )))
    .bind(stage.as_str())
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    match row {
        Some(r) => train_run(r),
        // The run with this ID was opened and already closed (a re-delivered job).
        None => get_train_run(conn, id)
            .await?
            .ok_or_else(|| Error::Internal(format!("train_run {id} could not be opened"))),
    }
}

/// One run by ID.
pub async fn get_train_run(conn: &mut Conn, id: Uuid) -> Result<Option<TrainRun>> {
    let row: Option<TrainRunRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {TRAIN_RUN_COLS} FROM train_run WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(train_run).transpose()
}

/// The newest run of a stage with the given status.
pub async fn last_train_run(
    conn: &mut Conn,
    stage: StageRole,
    status: &str,
) -> Result<Option<TrainRun>> {
    let row: Option<TrainRunRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {TRAIN_RUN_COLS} FROM train_run WHERE stage = $1 AND status = $2 ORDER BY requested_at DESC LIMIT 1"
    )))
    .bind(stage.as_str())
    .bind(status)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(train_run).transpose()
}

/// Recent runs, newest first.
pub async fn list_train_runs(conn: &mut Conn, limit: i64) -> Result<Vec<TrainRun>> {
    let rows: Vec<TrainRunRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {TRAIN_RUN_COLS} FROM train_run ORDER BY requested_at DESC LIMIT $1"
    )))
    .bind(limit)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(train_run).collect()
}

/// Closes an open run from the worker side (timeout, missing candidate).
/// Returns `false` when the run was already closed.
pub async fn close_train_run(
    conn: &mut Conn,
    id: Uuid,
    status: &str,
    error: Option<&str>,
    now: OffsetDateTime,
) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE train_run SET status = $2, error = COALESCE($3, error), finished_at = $4
         WHERE id = $1 AND status IN ('requested', 'running')",
    )
    .bind(id)
    .bind(status)
    .bind(error)
    .bind(now)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// Writes `gpu_mode.note` while the GPU is confirmed in `training` mode and
/// wakes `bb-gpu-agent` (`NOTIFY bb_gpu_mode, 'train'`). The agent starts the
/// trainer for the stage named in a note of the form `train:<stage>`.
/// Returns `false` (and writes nothing) when the mode is not `training`.
pub async fn set_training_note(conn: &mut Conn, note: &str) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE gpu_mode SET note = $1 WHERE desired = 'training' AND actual = 'training'",
    )
    .bind(note)
    .execute(&mut *conn)
    .await
    .db()?
    .rows_affected();
    if n == 1 {
        crate::notify(conn, channels::GPU_MODE, "train").await?;
    }
    Ok(n == 1)
}

// ---------------------------------------------------------------------------
// Promotion-gate inputs
// ---------------------------------------------------------------------------

/// A finished teacher row with its chunk text (provisional gate, drift).
#[derive(Debug, Clone)]
pub struct TeacherEvalRow {
    /// Row ID.
    pub id: TrainLabelId,
    /// Chunk.
    pub chunk_id: ChunkId,
    /// Target entity.
    pub entity_id: EntityId,
    /// Chunk language.
    pub lang: String,
    /// Chunk text.
    pub text: String,
    /// The `located` document (per-stage targets and inputs).
    pub located: Value,
}

/// Finished teacher rows whose `located.split` equals `split`, newest first.
pub async fn teacher_eval_rows(
    conn: &mut Conn,
    split: &str,
    limit: i64,
) -> Result<Vec<TeacherEvalRow>> {
    let rows: Vec<(Uuid, Uuid, Uuid, String, String, Value)> = sqlx::query_as(
        "SELECT t.id, t.chunk_id, t.entity_id, t.lang, c.text, t.located
         FROM train_label t
         JOIN chunk c ON c.id = t.chunk_id
         WHERE t.status IN ('kept', 'negative') AND t.located IS NOT NULL AND t.located ->> 'split' = $1
         ORDER BY t.labelled_at DESC, t.id
         LIMIT $2",
    )
    .bind(split)
    .bind(limit)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|r| TeacherEvalRow {
            id: TrainLabelId(r.0),
            chunk_id: ChunkId(r.1),
            entity_id: EntityId(r.2),
            lang: r.3,
            text: r.4,
            located: r.5,
        })
        .collect())
}

/// A published band in the churn sample.
#[derive(Debug, Clone, PartialEq)]
pub struct ChurnBand {
    /// The band.
    pub entity_id: EntityId,
    /// Effective published tier.
    pub tier: i16,
    /// Scorer features of the published assessment.
    pub features: Value,
    /// Whether a reviewer signed the assessment off.
    pub reviewed: bool,
}

/// The churn sample of gate P5: every published T1/T3/T4 band plus
/// `random_n` other published bands in a seeded order.
pub async fn churn_sample(conn: &mut Conn, random_n: i64, seed: &str) -> Result<Vec<ChurnBand>> {
    let rows: Vec<(Uuid, i16, Value, bool)> = sqlx::query_as(
        "(SELECT a.entity_id, COALESCE(a.override_tier, a.tier) AS tier, a.features, a.reviewed_by IS NOT NULL AS reviewed
          FROM assessment a
          WHERE a.status = 'published' AND COALESCE(a.override_tier, a.tier) IN (1, 3, 4))
         UNION ALL
         (SELECT a.entity_id, COALESCE(a.override_tier, a.tier) AS tier, a.features, a.reviewed_by IS NOT NULL AS reviewed
          FROM assessment a
          WHERE a.status = 'published' AND COALESCE(a.override_tier, a.tier) NOT IN (1, 3, 4)
          ORDER BY md5(a.entity_id::text || $2)
          LIMIT $1)",
    )
    .bind(random_n)
    .bind(seed)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|r| ChurnBand {
            entity_id: EntityId(r.0),
            tier: r.1,
            features: r.2,
            reviewed: r.3,
        })
        .collect())
}

/// A stored model-extracted claim that currently counts for scoring.
#[derive(Debug, Clone)]
pub struct StoredClaim {
    /// The claim.
    pub claim_id: ClaimId,
    /// Subject entity.
    pub entity_id: EntityId,
    /// Chunk.
    pub chunk_id: ChunkId,
    /// Claim type.
    pub claim_type: String,
    /// Polarity.
    pub polarity: String,
    /// Quote start (byte offset into `text`).
    pub quote_start: i32,
    /// Quote end (exclusive).
    pub quote_end: i32,
    /// Chunk text.
    pub text: String,
    /// Preceding chunk text.
    pub prev_text: Option<String>,
}

/// Usable, model-extracted claims of the given entities.
pub async fn usable_claims(conn: &mut Conn, entity_ids: &[EntityId]) -> Result<Vec<StoredClaim>> {
    if entity_ids.is_empty() {
        return Ok(Vec::new());
    }
    let raw: Vec<Uuid> = entity_ids.iter().map(|e| e.0).collect();
    type Row = (
        Uuid,
        Uuid,
        Uuid,
        String,
        String,
        i32,
        i32,
        String,
        Option<String>,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT cl.id, cl.subject_entity_id, cl.chunk_id, cl.claim_type::text, cl.polarity::text,
                cl.quote_start, cl.quote_end, c.text, p.text
         FROM usable_claim cl
         JOIN chunk c ON c.id = cl.chunk_id
         LEFT JOIN chunk p ON p.doc_id = c.doc_id AND p.seq = c.seq - 1
         WHERE cl.subject_entity_id = ANY($1) AND COALESCE(cl.model_versions ->> 'author', '') <> 'human'
         ORDER BY cl.subject_entity_id, cl.id",
    )
    .bind(&raw)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|r| StoredClaim {
            claim_id: ClaimId(r.0),
            entity_id: EntityId(r.1),
            chunk_id: ChunkId(r.2),
            claim_type: r.3,
            polarity: r.4,
            quote_start: r.5,
            quote_end: r.6,
            text: r.7,
            prev_text: r.8,
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Re-extraction planning
// ---------------------------------------------------------------------------

/// Active entities with at least one S1-positive chunk (`p_relevant ≥ theta1`)
/// or at least one claim, after the keyset position `after`, in ID order.
pub async fn entities_for_reextract(
    conn: &mut Conn,
    after: Option<EntityId>,
    theta1: f32,
    limit: i64,
) -> Result<Vec<EntityId>> {
    let rows: Vec<Uuid> = sqlx::query_scalar(
        "SELECT e.id FROM entity e
         WHERE e.status = 'active' AND ($1::uuid IS NULL OR e.id > $1)
           AND (EXISTS (SELECT 1 FROM chunk_relevance cr WHERE cr.entity_id = e.id AND cr.p_relevant >= $2)
                OR EXISTS (SELECT 1 FROM claim cl WHERE cl.subject_entity_id = e.id))
         ORDER BY e.id
         LIMIT $3",
    )
    .bind(after.map(|e| e.0))
    .bind(theta1)
    .bind(limit)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(EntityId).collect())
}

/// Active entities with a live assessment, after `after`, in ID order (a new
/// scorer re-scores these).
pub async fn entities_for_rescore(
    conn: &mut Conn,
    after: Option<EntityId>,
    limit: i64,
) -> Result<Vec<EntityId>> {
    let rows: Vec<Uuid> = sqlx::query_scalar(
        "SELECT e.id FROM entity e
         WHERE e.status = 'active' AND ($1::uuid IS NULL OR e.id > $1)
           AND EXISTS (SELECT 1 FROM assessment a
                       WHERE a.entity_id = e.id AND a.status IN ('draft', 'in_review', 'published', 'disputed'))
         ORDER BY e.id
         LIMIT $2",
    )
    .bind(after.map(|e| e.0))
    .bind(limit)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(EntityId).collect())
}

// ---------------------------------------------------------------------------
// Drift
// ---------------------------------------------------------------------------

/// A random-stream teacher row next to what the student chain recorded for
/// the same `(chunk, entity)`.
#[derive(Debug, Clone)]
pub struct DriftRow {
    /// The teacher row.
    pub id: TrainLabelId,
    /// Chunk language.
    pub lang: String,
    /// Teacher targets.
    pub located: Value,
    /// Latest cached S1 probability.
    pub p_relevant: Option<f32>,
    /// Latest `run_chunk.stage_outputs`.
    pub stage_outputs: Option<Value>,
}

/// Random-stream teacher rows labelled since `since`, with the student's
/// stored outputs.
pub async fn drift_rows(
    conn: &mut Conn,
    since: OffsetDateTime,
    limit: i64,
) -> Result<Vec<DriftRow>> {
    let rows: Vec<(Uuid, String, Value, Option<f32>, Option<Value>)> = sqlx::query_as(
        "SELECT t.id, t.lang, t.located, s1.p_relevant, so.stage_outputs
         FROM train_label t
         LEFT JOIN LATERAL (SELECT cr.p_relevant FROM chunk_relevance cr
                            WHERE cr.chunk_id = t.chunk_id AND cr.entity_id = t.entity_id
                            ORDER BY cr.scored_at DESC LIMIT 1) s1 ON true
         LEFT JOIN LATERAL (SELECT rc.stage_outputs FROM run_chunk rc
                            JOIN analysis_run r ON r.id = rc.run_id
                            WHERE rc.chunk_id = t.chunk_id AND r.entity_id = t.entity_id AND rc.stage_outputs IS NOT NULL
                            ORDER BY r.created_at DESC LIMIT 1) so ON true
         WHERE t.stream = 'random' AND t.status IN ('kept', 'negative') AND t.located IS NOT NULL AND t.labelled_at >= $1
         ORDER BY t.labelled_at DESC, t.id
         LIMIT $2",
    )
    .bind(since)
    .bind(limit)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|r| DriftRow {
            id: TrainLabelId(r.0),
            lang: r.1,
            located: r.2,
            p_relevant: r.3,
            stage_outputs: r.4,
        })
        .collect())
}

/// `(positive, total)` S1 decisions cached since `since` at threshold `theta1`.
pub async fn s1_positive_rate(
    conn: &mut Conn,
    since: OffsetDateTime,
    theta1: f32,
) -> Result<(i64, i64)> {
    sqlx::query_as("SELECT count(*) FILTER (WHERE p_relevant >= $2), count(*) FROM chunk_relevance WHERE scored_at >= $1")
        .bind(since)
        .bind(theta1)
        .fetch_one(conn)
        .await
        .db()
}

/// Time of the most recent promotion of any stage.
pub async fn last_promotion(conn: &mut Conn) -> Result<Option<OffsetDateTime>> {
    let t: Option<Option<OffsetDateTime>> =
        sqlx::query_scalar("SELECT max(promoted_at) FROM model_version")
            .fetch_optional(conn)
            .await
            .db()?;
    Ok(t.flatten())
}

// ---------------------------------------------------------------------------
// Spot checks
// ---------------------------------------------------------------------------

/// Expires unanswered spot checks issued before `before`; returns their IDs.
pub async fn expire_spot_checks(
    conn: &mut Conn,
    before: OffsetDateTime,
) -> Result<Vec<SpotCheckId>> {
    let rows: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE spot_check SET expired = true
         WHERE answered_at IS NULL AND NOT expired AND issued_at < $1
         RETURNING id",
    )
    .bind(before)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(SpotCheckId).collect())
}

/// Spot checks issued since `since`, per stream.
pub async fn spot_checks_issued_since(
    conn: &mut Conn,
    since: OffsetDateTime,
) -> Result<Vec<(String, i64)>> {
    sqlx::query_as("SELECT stream, count(*) FROM spot_check WHERE issued_at >= $1 GROUP BY stream ORDER BY stream")
        .bind(since)
        .fetch_all(conn)
        .await
        .db()
}

/// Unreviewed published bands at `tier` with at least one linked document
/// and no spot check since `not_since`, in a seeded order.
pub async fn pick_spot_check_tier(
    conn: &mut Conn,
    tier: i16,
    seed: &str,
    not_since: OffsetDateTime,
    limit: i64,
) -> Result<Vec<EntityId>> {
    let rows: Vec<Uuid> = sqlx::query_scalar(
        "SELECT a.entity_id FROM assessment a
         WHERE a.status = 'published' AND COALESCE(a.override_tier, a.tier) = $1 AND a.reviewed_by IS NULL
           AND EXISTS (SELECT 1 FROM doc_entity de WHERE de.entity_id = a.entity_id)
           AND NOT EXISTS (SELECT 1 FROM spot_check s WHERE s.entity_id = a.entity_id AND s.issued_at > $3)
         ORDER BY md5(a.entity_id::text || $2)
         LIMIT $4",
    )
    .bind(tier)
    .bind(seed)
    .bind(not_since)
    .bind(limit)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(EntityId).collect())
}

/// Hard-negative candidates (`hn_*` weak label) with an unreviewed published
/// assessment and no spot check since `not_since`, in a seeded order.
pub async fn pick_spot_check_hard_negative(
    conn: &mut Conn,
    seed: &str,
    not_since: OffsetDateTime,
    limit: i64,
) -> Result<Vec<EntityId>> {
    let rows: Vec<Uuid> = sqlx::query_scalar(
        "SELECT a.entity_id FROM assessment a
         WHERE a.status = 'published' AND a.reviewed_by IS NULL
           AND EXISTS (SELECT 1 FROM weak_label w WHERE w.entity_id = a.entity_id AND w.signal LIKE 'hn\\_%')
           AND NOT EXISTS (SELECT 1 FROM spot_check s WHERE s.entity_id = a.entity_id AND s.issued_at > $2)
         ORDER BY md5(a.entity_id::text || $1)
         LIMIT $3",
    )
    .bind(seed)
    .bind(not_since)
    .bind(limit)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(EntityId).collect())
}

/// Of `ids`, the finished teacher rows that never had a spot check.
pub async fn teacher_rows_without_spot_check(
    conn: &mut Conn,
    ids: &[TrainLabelId],
    limit: i64,
) -> Result<Vec<TrainLabelId>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let raw: Vec<Uuid> = ids.iter().map(|i| i.0).collect();
    let rows: Vec<Uuid> = sqlx::query_scalar(
        "SELECT t.id FROM train_label t
         WHERE t.id = ANY($1) AND t.status IN ('kept', 'negative')
           AND NOT EXISTS (SELECT 1 FROM spot_check s WHERE s.train_label_id = t.id)
         ORDER BY t.labelled_at DESC, t.id
         LIMIT $2",
    )
    .bind(&raw)
    .bind(limit)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(TrainLabelId).collect())
}

/// Issues a spot check about an entity or about a teacher row (exactly one
/// of the two must be given).
pub async fn insert_spot_check(
    conn: &mut Conn,
    id: SpotCheckId,
    stream: &str,
    entity_id: Option<EntityId>,
    train_label_id: Option<TrainLabelId>,
    issued_at: OffsetDateTime,
) -> Result<()> {
    if entity_id.is_some() == train_label_id.is_some() {
        return Err(Error::Invalid(
            "a spot check targets exactly one of entity and train_label".into(),
        ));
    }
    sqlx::query("INSERT INTO spot_check (id, stream, entity_id, train_label_id, issued_at) VALUES ($1, $2, $3, $4, $5)")
        .bind(id.0)
        .bind(stream)
        .bind(entity_id.map(|e| e.0))
        .bind(train_label_id.map(|t| t.0))
        .bind(issued_at)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_pair_uses_the_alias() {
        let sql = fresh_pair("m");
        assert!(sql.contains("t.chunk_id = m.chunk_id"));
        assert!(sql.contains("t.entity_id = m.entity_id"));
        assert!(sql.contains("teacher_version = $1"));
    }

    #[test]
    fn candidates_keep_order() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let got = candidates(vec![(a, b, "en".into()), (b, a, "de".into())]);
        assert_eq!(got[0].chunk_id, ChunkId(a));
        assert_eq!(got[1].lang, "de");
    }
}
