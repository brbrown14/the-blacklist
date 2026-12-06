//! `analysis_run`, `run_chunk`, `chunk_relevance` and the retrieval queries of
//! `analysis.run` (`docs/04-analysis-engine/retrieval.md` §8).
//!
//! Retrieval is bounded to the chunks connected to one entity (ADR A-01):
//! [`universe`] builds that set, [`rank_dense`] and [`rank_lexical`] rank
//! inside it. Dynamic SQL is allowed here (ADR F-09); every value is bound,
//! only the number of weight bands shapes the statement text.

use bb_core::enums::{Provider, ReputationTier, RunStatus};
use bb_core::ids::{ChunkId, DocId, EntityId, RunId};
use bb_core::version::ModelVersions;
use bb_core::{Error, Result};
use serde_json::Value;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{Conn, DbResultExt, HalfVector};

// ---------------------------------------------------------------------------
// analysis_run
// ---------------------------------------------------------------------------

const RUN_COLS: &str = "id, entity_id, trigger, status::text AS status, model_versions, hypotheses_version, \
                        lexicon_version, embed_model, chunk_watermark, stats, created_at, finished_at";

#[derive(Debug, sqlx::FromRow)]
struct RunDbRow {
    id: Uuid,
    entity_id: Uuid,
    trigger: String,
    status: String,
    model_versions: Value,
    hypotheses_version: Option<String>,
    lexicon_version: Option<i32>,
    embed_model: Option<String>,
    chunk_watermark: Option<OffsetDateTime>,
    stats: Value,
    created_at: OffsetDateTime,
    finished_at: Option<OffsetDateTime>,
}

/// One row of `analysis_run`.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    /// Primary key.
    pub id: RunId,
    /// Entity analysed.
    pub entity_id: EntityId,
    /// Why the run happened (`AnalysisTrigger` string form).
    pub trigger: String,
    /// Run status.
    pub status: RunStatus,
    /// Stage versions (and `hyp`) the run used.
    pub model_versions: ModelVersions,
    /// S5 hypothesis-template version.
    pub hypotheses_version: Option<String>,
    /// Published lexicon version at retrieval time.
    pub lexicon_version: Option<i32>,
    /// `embed_model` stamp of the dense ranker.
    pub embed_model: Option<String>,
    /// Newest `chunk.created_at` the run covered.
    pub chunk_watermark: Option<OffsetDateTime>,
    /// Run statistics (`stats.retrieval`, `stats.claims`, `stats.watermark`, …).
    pub stats: Value,
    /// Row creation time.
    pub created_at: OffsetDateTime,
    /// Completion time.
    pub finished_at: Option<OffsetDateTime>,
}

impl TryFrom<RunDbRow> for Run {
    type Error = Error;

    fn try_from(r: RunDbRow) -> Result<Self> {
        Ok(Self {
            id: RunId(r.id),
            entity_id: EntityId(r.entity_id),
            trigger: r.trigger,
            status: r.status.parse()?,
            model_versions: ModelVersions::from_json(&r.model_versions),
            hypotheses_version: r.hypotheses_version,
            lexicon_version: r.lexicon_version,
            embed_model: r.embed_model,
            chunk_watermark: r.chunk_watermark,
            stats: r.stats,
            created_at: r.created_at,
            finished_at: r.finished_at,
        })
    }
}

/// A run about to start.
#[derive(Debug, Clone, PartialEq)]
pub struct NewRun {
    /// ID chosen by the caller.
    pub id: RunId,
    /// Entity analysed (the survivor).
    pub entity_id: EntityId,
    /// Trigger string.
    pub trigger: String,
    /// Stage versions plus `hyp`.
    pub model_versions: Value,
    /// S5 hypothesis-template version.
    pub hypotheses_version: Option<String>,
    /// Published lexicon version.
    pub lexicon_version: i32,
    /// Workspace semver.
    pub pipeline_version: String,
    /// `embed_model` stamp.
    pub embed_model: String,
    /// Start time (from the injected clock).
    pub started_at: OffsetDateTime,
}

/// Whether a run row with this ID exists (a retried job with a pre-allocated
/// run ID gets a fresh one).
pub async fn run_exists(conn: &mut Conn, id: RunId) -> Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM analysis_run WHERE id = $1)")
        .bind(id.0)
        .fetch_one(conn)
        .await
        .db()
}

/// Inserts a run in status `retrieving`.
pub async fn insert_run(conn: &mut Conn, r: &NewRun) -> Result<()> {
    sqlx::query(
        "INSERT INTO analysis_run (id, entity_id, trigger, status, model_versions, hypotheses_version,
                                   lexicon_version, pipeline_version, embed_model, created_at, started_at)
         VALUES ($1, $2, $3, 'retrieving', $4, $5, $6, $7, $8, $9, $9)",
    )
    .bind(r.id.0)
    .bind(r.entity_id.0)
    .bind(&r.trigger)
    .bind(&r.model_versions)
    .bind(&r.hypotheses_version)
    .bind(r.lexicon_version)
    .bind(&r.pipeline_version)
    .bind(&r.embed_model)
    .bind(r.started_at)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Moves an unfinished run to another status.
pub async fn set_run_status(conn: &mut Conn, id: RunId, status: RunStatus) -> Result<()> {
    sqlx::query("UPDATE analysis_run SET status = $2::run_status WHERE id = $1 AND status NOT IN ('done', 'failed')")
        .bind(id.0)
        .bind(status.as_str())
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// Marks an unfinished run `failed`. A no-op when the row does not exist or
/// is already terminal. Returns whether a row changed.
pub async fn fail_run(conn: &mut Conn, id: RunId, error: &str, at: OffsetDateTime) -> Result<bool> {
    let short: String = error.chars().take(4000).collect();
    let n = sqlx::query(
        "UPDATE analysis_run SET status = 'failed', error = $2, finished_at = $3
         WHERE id = $1 AND status NOT IN ('done', 'failed')",
    )
    .bind(id.0)
    .bind(short)
    .bind(at)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// Marks runs of an entity that were abandoned by a killed worker (still
/// open and created before `created_before`) as `failed`.
pub async fn fail_stale_runs(
    conn: &mut Conn,
    entity_id: EntityId,
    created_before: OffsetDateTime,
    at: OffsetDateTime,
) -> Result<u64> {
    let n = sqlx::query(
        "UPDATE analysis_run SET status = 'failed', error = COALESCE(error, 'abandoned: the worker lease expired'),
                                 finished_at = $3
         WHERE entity_id = $1 AND status NOT IN ('done', 'failed') AND created_at < $2",
    )
    .bind(entity_id.0)
    .bind(created_before)
    .bind(at)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n)
}

/// Final state of a successful run.
#[derive(Debug, Clone, PartialEq)]
pub struct FinishRun {
    /// The entity the claims were written against (the survivor at commit).
    pub entity_id: EntityId,
    /// `analysis_run.stats`.
    pub stats: Value,
    /// Newest `chunk.created_at` in the universe the run covered.
    pub chunk_watermark: Option<OffsetDateTime>,
    /// Completion time.
    pub finished_at: OffsetDateTime,
}

/// Marks a run `done` with its stats and watermark.
pub async fn finish_run(conn: &mut Conn, id: RunId, f: &FinishRun) -> Result<()> {
    let n = sqlx::query(
        "UPDATE analysis_run
         SET status = 'done', entity_id = $2, stats = $3, chunk_watermark = $4, finished_at = $5, error = NULL
         WHERE id = $1",
    )
    .bind(id.0)
    .bind(f.entity_id.0)
    .bind(&f.stats)
    .bind(f.chunk_watermark)
    .bind(f.finished_at)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    if n == 1 {
        Ok(())
    } else {
        Err(Error::NotFound(format!("analysis_run {id}")))
    }
}

/// One run by ID.
pub async fn get_run(conn: &mut Conn, id: RunId) -> Result<Option<Run>> {
    let row: Option<RunDbRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {RUN_COLS} FROM analysis_run WHERE id = $1"
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(Run::try_from).transpose()
}

/// The newest `done` run of an entity.
pub async fn last_done_run(conn: &mut Conn, entity_id: EntityId) -> Result<Option<Run>> {
    let row: Option<RunDbRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {RUN_COLS} FROM analysis_run WHERE entity_id = $1 AND status = 'done' ORDER BY created_at DESC LIMIT 1"
    )))
    .bind(entity_id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(Run::try_from).transpose()
}

// ---------------------------------------------------------------------------
// Candidate universe
// ---------------------------------------------------------------------------

/// The universe `U(E)`: mention chunks (confidence ≥ `$2`), all chunks of
/// documents `about` E, and the `seq ± 1` neighbours of mention chunks,
/// filtered by `is_latest OR pinned` and an enabled domain. `$1` is the
/// survivor; rows still pointing at an entity merged into it are included.
const UNIVERSE_CTE: &str = "
WITH ent AS (
  SELECT $1::uuid AS id
  UNION
  SELECT e.id FROM entity e WHERE e.merged_into = $1
), mention_chunks AS (
  SELECT c.id, c.doc_id, c.seq, m.mention_count
  FROM (SELECT cm.chunk_id, count(*)::int AS mention_count
        FROM chunk_mention cm
        WHERE cm.entity_id IN (SELECT id FROM ent) AND cm.confidence >= $2
        GROUP BY cm.chunk_id) m
  JOIN chunk c ON c.id = m.chunk_id
), profile_chunks AS (
  SELECT c.id
  FROM doc_entity de JOIN chunk c ON c.doc_id = de.doc_id
  WHERE de.entity_id IN (SELECT id FROM ent) AND de.relation = 'about'
), neighbour_chunks AS (
  SELECT n.id
  FROM mention_chunks mc
  JOIN chunk n ON n.doc_id = mc.doc_id AND n.seq IN (mc.seq - 1, mc.seq + 1)
), parts AS (
  SELECT x.id, min(x.part_rank) AS part_rank, max(x.mention_count) AS mention_count
  FROM (SELECT id, 0 AS part_rank, mention_count FROM mention_chunks
        UNION ALL
        SELECT id, 1 AS part_rank, 0 AS mention_count FROM profile_chunks
        UNION ALL
        SELECT id, 2 AS part_rank, 0 AS mention_count FROM neighbour_chunks) x
  GROUP BY x.id
), u AS (
  SELECT c.id, c.doc_id, c.seq, c.lang, c.lexicon_hits, c.created_at,
         (c.embedding IS NOT NULL) AS embedded,
         p.part_rank, p.mention_count,
         d.domain, d.connector, d.fetched_at,
         sd.weight AS domain_weight, sd.reputation::text AS reputation, sd.independence_group
  FROM parts p
  JOIN chunk c ON c.id = p.id
  JOIN source_doc d ON d.id = c.doc_id
  JOIN source_domain sd ON sd.domain = d.domain
  WHERE (d.is_latest OR d.pinned) AND sd.enabled
)";

/// Which part of the universe a chunk belongs to (strongest part wins).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UniversePart {
    /// The chunk mentions the entity.
    Mention,
    /// The chunk belongs to a document about the entity.
    Profile,
    /// The chunk is next to a mention chunk in the same document.
    Neighbour,
}

impl UniversePart {
    /// Key used in `stats.retrieval.by_part`.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Mention => "mention",
            Self::Profile => "profile",
            Self::Neighbour => "neighbour",
        }
    }
}

#[derive(Debug, sqlx::FromRow)]
struct UniverseDbRow {
    chunk_id: Uuid,
    doc_id: Uuid,
    seq: i32,
    lang: String,
    lexicon_hits: i16,
    created_at: OffsetDateTime,
    embedded: bool,
    part_rank: i32,
    mention_count: i32,
    domain: String,
    connector: String,
    fetched_at: OffsetDateTime,
    domain_weight: f32,
    reputation: String,
    independence_group: String,
    total: i64,
}

/// One chunk of the candidate universe, without its text.
#[derive(Debug, Clone, PartialEq)]
pub struct UniverseChunk {
    /// The chunk.
    pub chunk_id: ChunkId,
    /// Its document.
    pub doc_id: DocId,
    /// Position in the document.
    pub seq: i32,
    /// Chunk language.
    pub lang: String,
    /// Non-ambiguous lexicon hits.
    pub lexicon_hits: i16,
    /// `chunk.created_at`, compared with the watermark.
    pub created_at: OffsetDateTime,
    /// Whether the chunk has an embedding (takes part in the dense ranker).
    pub embedded: bool,
    /// Universe part.
    pub part: UniversePart,
    /// Mentions of the entity in the chunk.
    pub mention_count: i32,
    /// Source domain.
    pub domain: String,
    /// Connector that fetched the document.
    pub connector: String,
    /// Fetch time of the document.
    pub fetched_at: OffsetDateTime,
    /// `source_domain.weight`.
    pub domain_weight: f32,
    /// `source_domain.reputation`.
    pub reputation: ReputationTier,
    /// `source_domain.independence_group`.
    pub independence_group: String,
}

/// The (possibly cut) universe.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Universe {
    /// Chunks, ordered by `(lexicon_hits, domain weight, fetched_at)` descending.
    pub chunks: Vec<UniverseChunk>,
    /// Size before the cap.
    pub total: i64,
    /// Whether the cap cut the universe.
    pub cut: bool,
}

/// Builds `U(E)`, cut to the `cap` chunks with the highest
/// `(lexicon_hits, source_domain.weight, fetched_at)`.
pub async fn universe(
    conn: &mut Conn,
    entity_id: EntityId,
    min_mention_confidence: f32,
    cap: i64,
) -> Result<Universe> {
    let sql = format!(
        "{UNIVERSE_CTE}
         SELECT u.id AS chunk_id, u.doc_id, u.seq, u.lang, u.lexicon_hits, u.created_at, u.embedded,
                u.part_rank, u.mention_count, u.domain, u.connector, u.fetched_at, u.domain_weight,
                u.reputation, u.independence_group, count(*) OVER () AS total
         FROM u
         ORDER BY u.lexicon_hits DESC, u.domain_weight DESC, u.fetched_at DESC, u.id
         LIMIT $3"
    );
    let rows: Vec<UniverseDbRow> = sqlx::query_as(crate::dynsql(&sql))
        .bind(entity_id.0)
        .bind(min_mention_confidence)
        .bind(cap.max(1))
        .fetch_all(conn)
        .await
        .db()?;
    let total = rows.first().map_or(0, |r| r.total);
    let mut chunks = Vec::with_capacity(rows.len());
    for r in rows {
        chunks.push(UniverseChunk {
            chunk_id: ChunkId(r.chunk_id),
            doc_id: DocId(r.doc_id),
            seq: r.seq,
            lang: r.lang,
            lexicon_hits: r.lexicon_hits,
            created_at: r.created_at,
            embedded: r.embedded,
            part: match r.part_rank {
                0 => UniversePart::Mention,
                1 => UniversePart::Profile,
                _ => UniversePart::Neighbour,
            },
            mention_count: r.mention_count,
            domain: r.domain,
            connector: r.connector,
            fetched_at: r.fetched_at,
            domain_weight: r.domain_weight,
            reputation: r.reputation.parse()?,
            independence_group: r.independence_group,
        });
    }
    let cut = i64::try_from(chunks.len()).unwrap_or(i64::MAX) < total;
    Ok(Universe { chunks, total, cut })
}

/// Size and newest chunk of the universe: the watermark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UniverseProbe {
    /// Chunks in the (uncut) universe.
    pub count: i64,
    /// Newest chunk ID (`UUIDv7`, so also the most recently created).
    pub newest_chunk_id: Option<ChunkId>,
    /// Newest `chunk.created_at`.
    pub newest_created_at: Option<OffsetDateTime>,
}

/// Reads the watermark of an entity's universe without loading it.
pub async fn universe_probe(
    conn: &mut Conn,
    entity_id: EntityId,
    min_mention_confidence: f32,
) -> Result<UniverseProbe> {
    let sql = format!(
        "{UNIVERSE_CTE}
         SELECT count(*) AS n, max(u.id::text) AS newest_id, max(u.created_at) AS newest_created_at FROM u"
    );
    let (count, newest_id, newest_created_at): (i64, Option<String>, Option<OffsetDateTime>) =
        sqlx::query_as(crate::dynsql(&sql))
            .bind(entity_id.0)
            .bind(min_mention_confidence)
            .fetch_one(conn)
            .await
            .db()?;
    let newest_chunk_id = match newest_id {
        Some(s) => Some(s.parse::<ChunkId>()?),
        None => None,
    };
    Ok(UniverseProbe {
        count,
        newest_chunk_id,
        newest_created_at,
    })
}

// ---------------------------------------------------------------------------
// Rankers
// ---------------------------------------------------------------------------

/// Transaction-local settings for the retrieval queries: a 10 s statement
/// timeout, `hnsw.ef_search` and `hnsw.iterative_scan = relaxed_order`
/// (pgvector ≥ 0.8). The equivalent of `SET LOCAL`, so call it inside a
/// transaction; outside one it has no lasting effect.
pub async fn set_retrieval_settings(conn: &mut Conn, ef_search: u32) -> Result<()> {
    sqlx::query(
        "SELECT set_config('statement_timeout', '10s', true),
                set_config('hnsw.ef_search', $1, true),
                set_config('hnsw.iterative_scan', 'relaxed_order', true)",
    )
    .bind(ef_search.clamp(1, 1000).to_string())
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

fn to_halfvec(v: &[f32]) -> HalfVector {
    HalfVector::from(
        v.iter()
            .map(|x| half::f16::from_f32(*x))
            .collect::<Vec<half::f16>>(),
    )
}

/// Dense ranker: the `k` chunks of the universe nearest to `query` by cosine
/// distance on `chunk.embedding`, with their cosine similarity. Chunks
/// without an embedding do not take part.
pub async fn rank_dense(
    conn: &mut Conn,
    universe_ids: &[Uuid],
    query: &[f32],
    k: i64,
) -> Result<Vec<(ChunkId, f32)>> {
    if universe_ids.is_empty() || query.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<(Uuid, f32)> = sqlx::query_as(
        "SELECT c.id, (1 - (c.embedding <=> $2))::float4 AS sim
         FROM chunk c
         WHERE c.id = ANY($1) AND c.embedding IS NOT NULL
         ORDER BY c.embedding <=> $2
         LIMIT $3",
    )
    .bind(universe_ids)
    .bind(to_halfvec(query))
    .bind(k.max(1))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|(id, sim)| (ChunkId(id), sim))
        .collect())
}

/// One weight band of the lexical ranker: a `tsquery` (in `to_tsquery`
/// syntax for the `simple` configuration) and the factor its rank is
/// multiplied with.
#[derive(Debug, Clone, PartialEq)]
pub struct LexicalBand {
    /// `'white' <-> 'power' | 'nazist':* | …`
    pub tsquery: String,
    /// 1.0, 0.6, 0.3 or 0.15.
    pub factor: f32,
}

/// Lexical ranker: `Σ factor × ts_rank_cd(tsv, band, 32)` over the bands,
/// for chunks of the universe matching at least one band.
pub async fn rank_lexical(
    conn: &mut Conn,
    universe_ids: &[Uuid],
    bands: &[LexicalBand],
    k: i64,
) -> Result<Vec<(ChunkId, f32)>> {
    let bands: Vec<&LexicalBand> = bands
        .iter()
        .filter(|b| !b.tsquery.trim().is_empty())
        .collect();
    if universe_ids.is_empty() || bands.is_empty() {
        return Ok(Vec::new());
    }
    let mut score_terms: Vec<String> = Vec::with_capacity(bands.len());
    let mut match_terms: Vec<String> = Vec::with_capacity(bands.len());
    for i in 0..bands.len() {
        let q = 2 + 2 * i;
        let f = q + 1;
        score_terms.push(format!(
            "${f}::float4 * ts_rank_cd(c.tsv, to_tsquery('simple', ${q}::text), 32)"
        ));
        match_terms.push(format!("c.tsv @@ to_tsquery('simple', ${q}::text)"));
    }
    let limit_param = 2 + 2 * bands.len();
    let sql = format!(
        "SELECT c.id, ({})::float4 AS score
         FROM chunk c
         WHERE c.id = ANY($1) AND ({})
         ORDER BY score DESC, c.id
         LIMIT ${limit_param}",
        score_terms.join(" + "),
        match_terms.join(" OR ")
    );
    let mut q = sqlx::query_as::<_, (Uuid, f32)>(crate::dynsql(&sql)).bind(universe_ids);
    for b in &bands {
        q = q.bind(b.tsquery.as_str());
        q = q.bind(b.factor);
    }
    let rows = q.bind(k.max(1)).fetch_all(conn).await.db()?;
    Ok(rows
        .into_iter()
        .map(|(id, score)| (ChunkId(id), score))
        .collect())
}

/// A published, active lexicon term, as the lexical ranker needs it.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct LexiconTerm {
    /// Matching form of the term.
    pub term_norm: String,
    /// Language (`und` when it applies to all).
    pub lang: String,
    /// Category.
    pub category: String,
    /// Weight 0–1.
    pub weight: f32,
    /// Innocent in many contexts (`88`, `Wotan`, `pagan`).
    pub ambiguous: bool,
    /// Inflecting stem: match as a prefix.
    pub is_prefix: bool,
}

/// The published, active lexicon.
pub async fn active_lexicon_terms(conn: &mut Conn) -> Result<Vec<LexiconTerm>> {
    sqlx::query_as(
        "SELECT term_norm, lang, category, weight, ambiguous, is_prefix
         FROM lexicon_term
         WHERE active AND published_version IS NOT NULL
         ORDER BY term_norm, lang",
    )
    .fetch_all(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// Chunk text and context
// ---------------------------------------------------------------------------

#[derive(Debug, sqlx::FromRow)]
struct ChunkDocDbRow {
    chunk_id: Uuid,
    doc_id: Uuid,
    seq: i32,
    text: String,
    lang: String,
    heading_path: Option<String>,
    token_count: i16,
    created_at: OffsetDateTime,
    doc_title: Option<String>,
    published_at: Option<OffsetDateTime>,
    first_seen_at: OffsetDateTime,
    prev_text: Option<String>,
}

/// A chunk with its text and the document facts extraction needs.
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkDoc {
    /// The chunk.
    pub chunk_id: ChunkId,
    /// Its document.
    pub doc_id: DocId,
    /// Position in the document.
    pub seq: i32,
    /// Stored chunk text (NFC); quote offsets are byte offsets into it.
    pub text: String,
    /// Chunk language.
    pub lang: String,
    /// Heading path of the chunk.
    pub heading_path: Option<String>,
    /// bge-m3 token count.
    pub token_count: i16,
    /// `chunk.created_at`.
    pub created_at: OffsetDateTime,
    /// Document title.
    pub doc_title: Option<String>,
    /// Publication time from the page.
    pub published_at: Option<OffsetDateTime>,
    /// When the document was first fetched.
    pub first_seen_at: OffsetDateTime,
    /// Text of the preceding chunk of the same document (S4 context only).
    pub prev_text: Option<String>,
}

/// Loads chunks with text, document dates and the preceding chunk's text.
pub async fn load_chunks(conn: &mut Conn, chunk_ids: &[Uuid]) -> Result<Vec<ChunkDoc>> {
    if chunk_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<ChunkDocDbRow> = sqlx::query_as(
        "SELECT c.id AS chunk_id, c.doc_id, c.seq, c.text, c.lang, c.heading_path, c.token_count, c.created_at,
                d.title AS doc_title, d.published_at, d.first_seen_at, p.text AS prev_text
         FROM chunk c
         JOIN source_doc d ON d.id = c.doc_id
         LEFT JOIN chunk p ON p.doc_id = c.doc_id AND p.seq = c.seq - 1
         WHERE c.id = ANY($1)",
    )
    .bind(chunk_ids)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|r| ChunkDoc {
            chunk_id: ChunkId(r.chunk_id),
            doc_id: DocId(r.doc_id),
            seq: r.seq,
            text: r.text,
            lang: r.lang,
            heading_path: r.heading_path,
            token_count: r.token_count,
            created_at: r.created_at,
            doc_title: r.doc_title,
            published_at: r.published_at,
            first_seen_at: r.first_seen_at,
            prev_text: r.prev_text,
        })
        .collect())
}

/// One gazetteer mention inside a chunk, with the entity resolved to its
/// survivor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MentionSpan {
    /// The chunk.
    pub chunk_id: ChunkId,
    /// The mentioned entity (survivor).
    pub entity_id: EntityId,
    /// Start byte in the chunk text.
    pub start: i32,
    /// End byte (exclusive).
    pub end: i32,
    /// Tagger confidence.
    pub confidence: f32,
}

/// Every mention (of any entity) in the given chunks.
pub async fn mentions_in_chunks(conn: &mut Conn, chunk_ids: &[Uuid]) -> Result<Vec<MentionSpan>> {
    if chunk_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<(Uuid, Uuid, i32, i32, f32)> = sqlx::query_as(
        "SELECT cm.chunk_id, COALESCE(e.merged_into, e.id) AS entity_id, cm.start_byte, cm.end_byte, cm.confidence
         FROM chunk_mention cm JOIN entity e ON e.id = cm.entity_id
         WHERE cm.chunk_id = ANY($1)
         ORDER BY cm.chunk_id, cm.start_byte",
    )
    .bind(chunk_ids)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(
            |(chunk_id, entity_id, start, end, confidence)| MentionSpan {
                chunk_id: ChunkId(chunk_id),
                entity_id: EntityId(entity_id),
                start,
                end,
                confidence,
            },
        )
        .collect())
}

/// Active entities of the same kind with the same normalised name as
/// `entity_id` (the "NOT THE TARGET" set).
pub async fn namesake_ids(conn: &mut Conn, entity_id: EntityId) -> Result<Vec<EntityId>> {
    let rows: Vec<Uuid> = sqlx::query_scalar(
        "SELECT n.id FROM entity e
         JOIN entity n ON n.name_norm = e.name_norm AND n.kind = e.kind AND n.id <> e.id AND n.status = 'active'
         WHERE e.id = $1
         LIMIT 50",
    )
    .bind(entity_id.0)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(EntityId).collect())
}

/// Which of `candidates` lie within two hops of `entity_id` in the graph.
pub async fn within_two_hops(
    conn: &mut Conn,
    entity_id: EntityId,
    candidates: &[Uuid],
) -> Result<Vec<EntityId>> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<Uuid> = sqlx::query_scalar(
        "WITH hop1 AS (
           SELECT DISTINCT CASE WHEN e.src_id = $1 THEN e.dst_id ELSE e.src_id END AS id
           FROM edge e WHERE e.src_id = $1 OR e.dst_id = $1
         )
         SELECT DISTINCT c.id
         FROM unnest($2::uuid[]) AS c(id)
         WHERE c.id <> $1
           AND (c.id IN (SELECT id FROM hop1)
                OR EXISTS (SELECT 1 FROM edge e2 WHERE e2.src_id = c.id AND e2.dst_id IN (SELECT id FROM hop1))
                OR EXISTS (SELECT 1 FROM edge e2 WHERE e2.dst_id = c.id AND e2.src_id IN (SELECT id FROM hop1)))",
    )
    .bind(entity_id.0)
    .bind(candidates)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(EntityId).collect())
}

// ---------------------------------------------------------------------------
// chunk_relevance (S1 cache)
// ---------------------------------------------------------------------------

/// One S1 result for (chunk, entity) under one S1 version.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Relevance {
    /// The chunk.
    pub chunk_id: ChunkId,
    /// `p_relevant`.
    pub p_relevant: f32,
    /// Execution provider that produced it.
    pub provider: Provider,
}

/// Stored S1 results of an entity for the given chunks and S1 version.
pub async fn relevance_for(
    conn: &mut Conn,
    entity_id: EntityId,
    s1_version: &str,
    chunk_ids: &[Uuid],
) -> Result<Vec<Relevance>> {
    if chunk_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<(Uuid, f32, String)> = sqlx::query_as(
        "SELECT r.chunk_id, r.p_relevant, r.provider
         FROM chunk_relevance r
         WHERE r.s1_version = $2 AND r.chunk_id = ANY($3)
           AND r.entity_id IN (SELECT $1::uuid UNION SELECT e.id FROM entity e WHERE e.merged_into = $1)",
    )
    .bind(entity_id.0)
    .bind(s1_version)
    .bind(chunk_ids)
    .fetch_all(conn)
    .await
    .db()?;
    let mut out = Vec::with_capacity(rows.len());
    for (chunk_id, p_relevant, provider) in rows {
        out.push(Relevance {
            chunk_id: ChunkId(chunk_id),
            p_relevant,
            provider: provider.parse()?,
        });
    }
    Ok(out)
}

/// Stores S1 results computed during a run. Existing rows are kept.
pub async fn upsert_relevance(
    conn: &mut Conn,
    entity_id: EntityId,
    s1_version: &str,
    rows: &[Relevance],
    at: OffsetDateTime,
) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let ids: Vec<Uuid> = rows.iter().map(|r| r.chunk_id.0).collect();
    let ps: Vec<f32> = rows.iter().map(|r| r.p_relevant).collect();
    let providers: Vec<String> = rows
        .iter()
        .map(|r| r.provider.as_str().to_owned())
        .collect();
    sqlx::query(
        "INSERT INTO chunk_relevance (chunk_id, entity_id, s1_version, p_relevant, provider, scored_at)
         SELECT u.chunk_id, $1, $2, u.p, u.provider, $6
         FROM unnest($3::uuid[], $4::real[], $5::text[]) AS u(chunk_id, p, provider)
         ON CONFLICT (chunk_id, entity_id, s1_version) DO NOTHING",
    )
    .bind(entity_id.0)
    .bind(s1_version)
    .bind(&ids)
    .bind(&ps)
    .bind(&providers)
    .bind(at)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// run_chunk
// ---------------------------------------------------------------------------

/// One `run_chunk` row: a fused candidate and what the stages returned.
#[derive(Debug, Clone, PartialEq)]
pub struct NewRunChunk {
    /// The chunk.
    pub chunk_id: ChunkId,
    /// RRF score.
    pub retrieval_score: Option<f32>,
    /// Reranker score.
    pub rerank_score: Option<f32>,
    /// Rankers that listed the chunk: `knn`, `fts`, `mention`.
    pub sources: Vec<String>,
    /// Whether the chunk went on to S2–S5.
    pub extracted: bool,
    /// S1 below θ₁.
    pub gated_out: bool,
    /// Per-stage outputs (kept chunks only).
    pub stage_outputs: Option<Value>,
    /// Execution provider that ran the chain for the chunk.
    pub provider: Option<Provider>,
    /// The injection-pattern regex matched the chunk.
    pub injection_suspect: bool,
}

/// Writes the `run_chunk` rows of a run (idempotent per `(run_id, chunk_id)`).
pub async fn insert_run_chunks(conn: &mut Conn, run_id: RunId, rows: &[NewRunChunk]) -> Result<()> {
    for r in rows {
        sqlx::query(
            "INSERT INTO run_chunk (run_id, chunk_id, retrieval_score, rerank_score, sources, extracted, gated_out,
                                    stage_outputs, provider, injection_suspect)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
             ON CONFLICT (run_id, chunk_id) DO UPDATE
               SET retrieval_score = EXCLUDED.retrieval_score, rerank_score = EXCLUDED.rerank_score,
                   sources = EXCLUDED.sources, extracted = EXCLUDED.extracted, gated_out = EXCLUDED.gated_out,
                   stage_outputs = EXCLUDED.stage_outputs, provider = EXCLUDED.provider,
                   injection_suspect = EXCLUDED.injection_suspect",
        )
        .bind(run_id.0)
        .bind(r.chunk_id.0)
        .bind(r.retrieval_score)
        .bind(r.rerank_score)
        .bind(&r.sources)
        .bind(r.extracted)
        .bind(r.gated_out)
        .bind(&r.stage_outputs)
        .bind(r.provider.map(|p| p.as_str()))
        .bind(r.injection_suspect)
        .execute(&mut *conn)
        .await
        .db()?;
    }
    Ok(())
}

/// The newest stored stage outputs of a chunk for an entity: the per-stage
/// result cache of incremental runs.
#[derive(Debug, Clone, PartialEq)]
pub struct CachedStageOutputs {
    /// The chunk.
    pub chunk_id: ChunkId,
    /// `run_chunk.stage_outputs` of the newest `done` run that has them.
    pub stage_outputs: Value,
    /// Provider recorded with them.
    pub provider: Option<Provider>,
}

/// Stage outputs from earlier `done` runs of the entity, newest per chunk.
pub async fn cached_stage_outputs(
    conn: &mut Conn,
    entity_id: EntityId,
    chunk_ids: &[Uuid],
) -> Result<Vec<CachedStageOutputs>> {
    if chunk_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<(Uuid, Value, Option<String>)> = sqlx::query_as(
        "SELECT DISTINCT ON (rc.chunk_id) rc.chunk_id, rc.stage_outputs, rc.provider
         FROM run_chunk rc JOIN analysis_run r ON r.id = rc.run_id
         WHERE r.entity_id = $1 AND r.status = 'done' AND rc.chunk_id = ANY($2) AND rc.stage_outputs IS NOT NULL
         ORDER BY rc.chunk_id, r.created_at DESC",
    )
    .bind(entity_id.0)
    .bind(chunk_ids)
    .fetch_all(conn)
    .await
    .db()?;
    let mut out = Vec::with_capacity(rows.len());
    for (chunk_id, stage_outputs, provider) in rows {
        let provider = match provider {
            Some(p) => Some(p.parse::<Provider>()?),
            None => None,
        };
        out.push(CachedStageOutputs {
            chunk_id: ChunkId(chunk_id),
            stage_outputs,
            provider,
        });
    }
    Ok(out)
}
