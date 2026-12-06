//! `chunk`, `chunk_mention`, `chunk_relevance` (writes at embed time),
//! `domain_boilerplate`, and the document / alias reads that the processing
//! pipeline (section 03) needs for chunking, mention tagging and embedding.
//!
//! The pipeline cannot call the ingestion repositories (they belong to
//! another section), so the few `source_doc` / `doc_entity` statements it
//! needs live here.

use bb_core::enums::ReputationTier;
use bb_core::ids::{ChunkId, DocId, EntityId};
use bb_core::Result;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{Conn, DbResultExt, HalfVector};

const NIL: &str = "'00000000-0000-0000-0000-000000000000'::uuid";

fn raw_chunk_ids(ids: &[ChunkId]) -> Vec<Uuid> {
    ids.iter().map(|i| i.0).collect()
}

// ---------------------------------------------------------------------------
// Documents
// ---------------------------------------------------------------------------

#[derive(Debug, sqlx::FromRow)]
struct DocInfoRow {
    id: Uuid,
    url: String,
    domain: String,
    connector: String,
    title: Option<String>,
    language: Option<String>,
    parse_status: String,
    chunk_version: Option<i16>,
    pinned: bool,
    is_latest: bool,
    reputation: String,
}

/// What the pipeline needs to know about a stored document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocInfo {
    /// Primary key.
    pub id: DocId,
    /// URL as fetched (base for relative links).
    pub url: String,
    /// Source domain.
    pub domain: String,
    /// Connector that fetched it.
    pub connector: String,
    /// Title recorded by `doc.parse`.
    pub title: Option<String>,
    /// Language recorded by `doc.parse`, when known.
    pub language: Option<String>,
    /// `pending`, `parsed`, `failed` or `skipped`.
    pub parse_status: String,
    /// Chunker version that chunked it (`None` = not chunked).
    pub chunk_version: Option<i16>,
    /// Cited by a claim: never re-chunked.
    pub pinned: bool,
    /// Latest version of its URL.
    pub is_latest: bool,
    /// Reputation of the source domain.
    pub reputation: ReputationTier,
}

/// One document with its domain's reputation.
pub async fn doc_info(conn: &mut Conn, doc_id: DocId) -> Result<Option<DocInfo>> {
    let row: Option<DocInfoRow> = sqlx::query_as(
        "SELECT d.id, d.url, d.domain, d.connector, d.title, d.language, d.parse_status, d.chunk_version,
                d.pinned, d.is_latest, sd.reputation::text AS reputation
         FROM source_doc d JOIN source_domain sd ON sd.domain = d.domain
         WHERE d.id = $1",
    )
    .bind(doc_id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    match row {
        None => Ok(None),
        Some(r) => Ok(Some(DocInfo {
            id: DocId(r.id),
            url: r.url,
            domain: r.domain,
            connector: r.connector,
            title: r.title,
            language: r.language,
            parse_status: r.parse_status,
            chunk_version: r.chunk_version,
            pinned: r.pinned,
            is_latest: r.is_latest,
            reputation: r.reputation.parse()?,
        })),
    }
}

/// Locks the document row and returns its `chunk_version` (the first
/// statement of the `doc.chunk` transaction). Outer `None` = no such document.
pub async fn lock_doc_for_chunking(conn: &mut Conn, doc_id: DocId) -> Result<Option<Option<i16>>> {
    sqlx::query_scalar::<_, Option<i16>>(
        "SELECT chunk_version FROM source_doc WHERE id = $1 FOR UPDATE",
    )
    .bind(doc_id.0)
    .fetch_optional(conn)
    .await
    .db()
}

/// Marks a document as chunked by `version` and fills its language when
/// `doc.parse` left it NULL.
pub async fn mark_doc_chunked(
    conn: &mut Conn,
    doc_id: DocId,
    version: i16,
    language: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE source_doc SET chunk_version = $2, language = COALESCE(language, $3) WHERE id = $1",
    )
    .bind(doc_id.0)
    .bind(version)
    .bind(language)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Entities the document is `about`, resolved to their survivors.
pub async fn doc_about(conn: &mut Conn, doc_id: DocId) -> Result<Vec<EntityId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT COALESCE(e.merged_into, e.id)
         FROM doc_entity d JOIN entity e ON e.id = d.entity_id
         WHERE d.doc_id = $1 AND d.relation = 'about'",
    )
    .bind(doc_id.0)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(ids.into_iter().map(EntityId).collect())
}

/// Adds `doc_entity (relation = 'mentions')` rows; an existing row (`about`
/// or `mentions`) is left as it is.
pub async fn add_doc_mentions(
    conn: &mut Conn,
    doc_id: DocId,
    entity_ids: &[EntityId],
) -> Result<u64> {
    if entity_ids.is_empty() {
        return Ok(0);
    }
    let raw: Vec<Uuid> = entity_ids.iter().map(|i| i.0).collect();
    let n = sqlx::query(
        "INSERT INTO doc_entity (doc_id, entity_id, relation)
         SELECT $1, e.id, 'mentions' FROM entity e WHERE e.id = ANY($2) AND e.status = 'active'
         ON CONFLICT (doc_id, entity_id) DO NOTHING",
    )
    .bind(doc_id.0)
    .bind(&raw)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n)
}

/// Chunked documents after `after` in ID order (the `retag --all` walk).
pub async fn chunked_docs_after(
    conn: &mut Conn,
    after: Option<DocId>,
    limit: i64,
) -> Result<Vec<DocId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM source_doc
         WHERE chunk_version IS NOT NULL AND ($1::uuid IS NULL OR id > $1)
         ORDER BY id LIMIT $2",
    )
    .bind(after.map(|d| d.0))
    .bind(limit.clamp(1, 10_000))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(ids.into_iter().map(DocId).collect())
}

/// Unpinned latest documents chunked by exactly `version`, in ID order
/// (`bb-cli pipeline rechunk --from-version N`).
pub async fn docs_for_rechunk(
    conn: &mut Conn,
    version: i16,
    after: Option<DocId>,
    limit: i64,
) -> Result<Vec<DocId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM source_doc
         WHERE chunk_version = $1 AND NOT pinned AND is_latest AND ($2::uuid IS NULL OR id > $2)
         ORDER BY id LIMIT $3",
    )
    .bind(version)
    .bind(after.map(|d| d.0))
    .bind(limit.clamp(1, 10_000))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(ids.into_iter().map(DocId).collect())
}

/// Parsed documents that were never chunked, oldest first
/// (`bb-cli pipeline reparse` without a document ID).
pub async fn parsed_unchunked_docs(conn: &mut Conn, limit: i64) -> Result<Vec<DocId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM source_doc WHERE parse_status = 'parsed' AND chunk_version IS NULL ORDER BY id LIMIT $1",
    )
    .bind(limit.clamp(1, 100_000))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(ids.into_iter().map(DocId).collect())
}

/// Deletes the chunks of an unpinned document (mentions cascade) and clears
/// its `chunk_version`. Returns the number of chunks deleted, or `None` when
/// the document is pinned or missing and was left alone.
pub async fn reset_doc_chunks(conn: &mut Conn, doc_id: DocId) -> Result<Option<u64>> {
    let unpinned: Option<bool> =
        sqlx::query_scalar("SELECT NOT pinned FROM source_doc WHERE id = $1 FOR UPDATE")
            .bind(doc_id.0)
            .fetch_optional(&mut *conn)
            .await
            .db()?;
    if unpinned != Some(true) {
        return Ok(None);
    }
    let n = sqlx::query("DELETE FROM chunk WHERE doc_id = $1")
        .bind(doc_id.0)
        .execute(&mut *conn)
        .await
        .db()?
        .rows_affected();
    sqlx::query("DELETE FROM doc_entity WHERE doc_id = $1 AND relation = 'mentions'")
        .bind(doc_id.0)
        .execute(&mut *conn)
        .await
        .db()?;
    sqlx::query("UPDATE source_doc SET chunk_version = NULL WHERE id = $1")
        .bind(doc_id.0)
        .execute(conn)
        .await
        .db()?;
    Ok(Some(n))
}

// ---------------------------------------------------------------------------
// Chunks
// ---------------------------------------------------------------------------

/// A chunk to insert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewChunk {
    /// ID chosen by the caller (`UUIDv7`).
    pub id: ChunkId,
    /// Position in the document, from 0.
    pub seq: i32,
    /// `History > 1994–1999 > Controversy`.
    pub heading_path: Option<String>,
    /// Cleaned source text (NFC).
    pub text: String,
    /// BCP 47 primary subtag or `und`.
    pub lang: String,
    /// bge-m3 token count of `text`.
    pub token_count: i16,
    /// Lexicon hits.
    pub lexicon_hits: i16,
    /// `pending` or `deferred`.
    pub embed_status: String,
}

/// Inserts the chunks of one document (`ON CONFLICT (doc_id, seq) DO
/// NOTHING`) and returns the IDs that were actually inserted.
pub async fn insert_chunks(
    conn: &mut Conn,
    doc_id: DocId,
    chunks: &[NewChunk],
) -> Result<Vec<ChunkId>> {
    if chunks.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = chunks.iter().map(|c| c.id.0).collect();
    let seqs: Vec<i32> = chunks.iter().map(|c| c.seq).collect();
    let headings: Vec<String> = chunks
        .iter()
        .map(|c| c.heading_path.clone().unwrap_or_default())
        .collect();
    let texts: Vec<String> = chunks.iter().map(|c| c.text.clone()).collect();
    let langs: Vec<String> = chunks.iter().map(|c| c.lang.clone()).collect();
    let tokens: Vec<i16> = chunks.iter().map(|c| c.token_count).collect();
    let hits: Vec<i16> = chunks.iter().map(|c| c.lexicon_hits).collect();
    let statuses: Vec<String> = chunks.iter().map(|c| c.embed_status.clone()).collect();
    let inserted: Vec<Uuid> = sqlx::query_scalar(
        "INSERT INTO chunk (id, doc_id, seq, heading_path, text, lang, token_count, lexicon_hits, embed_status)
         SELECT t.id, $1, t.seq, NULLIF(t.heading_path, ''), t.text, t.lang, t.token_count, t.lexicon_hits, t.embed_status
         FROM UNNEST($2::uuid[], $3::int4[], $4::text[], $5::text[], $6::text[], $7::int2[], $8::int2[], $9::text[])
              AS t(id, seq, heading_path, text, lang, token_count, lexicon_hits, embed_status)
         ON CONFLICT (doc_id, seq) DO NOTHING
         RETURNING id",
    )
    .bind(doc_id.0)
    .bind(&ids)
    .bind(&seqs)
    .bind(&headings)
    .bind(&texts)
    .bind(&langs)
    .bind(&tokens)
    .bind(&hits)
    .bind(&statuses)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(inserted.into_iter().map(ChunkId).collect())
}

/// A stored chunk, as the re-tagger and the lexicon recount read it.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct DocChunkRow {
    /// Primary key.
    pub id: Uuid,
    /// Position in the document.
    pub seq: i32,
    /// Chunk text.
    pub text: String,
    /// Stored lexicon hits.
    pub lexicon_hits: i16,
}

/// All chunks of a document in order.
pub async fn chunks_of_doc(conn: &mut Conn, doc_id: DocId) -> Result<Vec<DocChunkRow>> {
    sqlx::query_as("SELECT id, seq, text, lexicon_hits FROM chunk WHERE doc_id = $1 ORDER BY seq")
        .bind(doc_id.0)
        .fetch_all(conn)
        .await
        .db()
}

/// Planner estimate of the number of chunks (cheap; exact counts on a
/// multi-million-row table are not). 0 before the first `ANALYZE`.
pub async fn chunk_count_estimate(conn: &mut Conn) -> Result<i64> {
    let n: Option<i64> = sqlx::query_scalar(
        "SELECT reltuples::bigint FROM pg_class WHERE oid = 'public.chunk'::regclass",
    )
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(n.unwrap_or(0).max(0))
}

/// Writes absolute `lexicon_hits` values; rows that already hold the value
/// are not touched. Returns the number of rows changed.
pub async fn set_lexicon_hits(conn: &mut Conn, values: &[(ChunkId, i16)]) -> Result<u64> {
    if values.is_empty() {
        return Ok(0);
    }
    let ids: Vec<Uuid> = values.iter().map(|v| v.0 .0).collect();
    let hits: Vec<i16> = values.iter().map(|v| v.1).collect();
    let n = sqlx::query(
        "UPDATE chunk c SET lexicon_hits = t.hits
         FROM UNNEST($1::uuid[], $2::int2[]) AS t(id, hits)
         WHERE c.id = t.id AND c.lexicon_hits IS DISTINCT FROM t.hits",
    )
    .bind(&ids)
    .bind(&hits)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n)
}

/// Chunks whose text contains `phrase` as a phrase under the `simple` +
/// `unaccent` configuration (the `tsv` index), with their documents.
pub async fn chunks_matching_phrase(
    conn: &mut Conn,
    phrase: &str,
    limit: i64,
) -> Result<Vec<(ChunkId, DocId)>> {
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT id, doc_id FROM chunk
         WHERE tsv @@ phraseto_tsquery('simple', unaccent_immutable($1))
         LIMIT $2",
    )
    .bind(phrase)
    .bind(limit.clamp(1, 100_000))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|(c, d)| (ChunkId(c), DocId(d)))
        .collect())
}

// ---------------------------------------------------------------------------
// Mentions
// ---------------------------------------------------------------------------

/// A mention to insert. Offsets are byte offsets into `chunk.text`.
#[derive(Debug, Clone, PartialEq)]
pub struct NewMention {
    /// Chunk.
    pub chunk_id: ChunkId,
    /// Entity (resolved again through `entity_resolved` at write time).
    pub entity_id: EntityId,
    /// Alias that matched; `None` for link mentions.
    pub alias_id: Option<Uuid>,
    /// Start byte (inclusive).
    pub start_byte: i32,
    /// End byte (exclusive).
    pub end_byte: i32,
    /// 0.50–1.00.
    pub confidence: f32,
}

/// Inserts mentions with `ON CONFLICT DO NOTHING`. Each entity is resolved to
/// its live survivor; a mention whose entity is not active, whose chunk is
/// gone, or whose alias row no longer exists is dropped. Returns the number
/// of rows inserted.
pub async fn insert_mentions(conn: &mut Conn, mentions: &[NewMention]) -> Result<u64> {
    if mentions.is_empty() {
        return Ok(0);
    }
    let chunk_ids: Vec<Uuid> = mentions.iter().map(|m| m.chunk_id.0).collect();
    let entity_ids: Vec<Uuid> = mentions.iter().map(|m| m.entity_id.0).collect();
    let alias_ids: Vec<Uuid> = mentions
        .iter()
        .map(|m| m.alias_id.unwrap_or(Uuid::nil()))
        .collect();
    let starts: Vec<i32> = mentions.iter().map(|m| m.start_byte).collect();
    let ends: Vec<i32> = mentions.iter().map(|m| m.end_byte).collect();
    let confs: Vec<f32> = mentions.iter().map(|m| m.confidence).collect();
    let n = sqlx::query(crate::dynsql(&format!(
        "INSERT INTO chunk_mention (chunk_id, entity_id, alias_id, start_byte, end_byte, confidence)
         SELECT t.chunk_id, r.survivor_id, a.id, t.start_byte, t.end_byte, t.confidence
         FROM UNNEST($1::uuid[], $2::uuid[], $3::uuid[], $4::int4[], $5::int4[], $6::float4[])
              AS t(chunk_id, entity_id, alias_id, start_byte, end_byte, confidence)
         JOIN entity_resolved r ON r.entity_id = t.entity_id
         JOIN entity s ON s.id = r.survivor_id AND s.status = 'active'
         JOIN chunk c ON c.id = t.chunk_id
         LEFT JOIN entity_alias a ON a.id = t.alias_id
         WHERE t.alias_id = {NIL} OR a.id IS NOT NULL
         ON CONFLICT (chunk_id, entity_id, start_byte) DO NOTHING"
    )))
    .bind(&chunk_ids)
    .bind(&entity_ids)
    .bind(&alias_ids)
    .bind(&starts)
    .bind(&ends)
    .bind(&confs)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n)
}

/// A stored mention.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct MentionRow {
    /// Chunk.
    pub chunk_id: Uuid,
    /// Entity.
    pub entity_id: Uuid,
    /// Alias (`None` for link mentions).
    pub alias_id: Option<Uuid>,
    /// Start byte.
    pub start_byte: i32,
    /// End byte.
    pub end_byte: i32,
    /// Confidence.
    pub confidence: f32,
}

/// Every mention in the chunks of a document.
pub async fn mentions_of_doc(conn: &mut Conn, doc_id: DocId) -> Result<Vec<MentionRow>> {
    sqlx::query_as(
        "SELECT m.chunk_id, m.entity_id, m.alias_id, m.start_byte, m.end_byte, m.confidence
         FROM chunk_mention m JOIN chunk c ON c.id = m.chunk_id
         WHERE c.doc_id = $1",
    )
    .bind(doc_id.0)
    .fetch_all(conn)
    .await
    .db()
}

/// Entities of a document with at least one mention at or above
/// `min_confidence`.
pub async fn mentioned_entities_of_doc(
    conn: &mut Conn,
    doc_id: DocId,
    min_confidence: f32,
) -> Result<Vec<EntityId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT m.entity_id FROM chunk_mention m JOIN chunk c ON c.id = m.chunk_id
         WHERE c.doc_id = $1 AND m.confidence >= $2",
    )
    .bind(doc_id.0)
    .bind(min_confidence)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(ids.into_iter().map(EntityId).collect())
}

/// For each given entity ID that exists: `(id, survivor id, survivor is active)`.
pub async fn resolve_entities(conn: &mut Conn, ids: &[Uuid]) -> Result<Vec<(Uuid, Uuid, bool)>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT e.id, s.id, s.status = 'active'
         FROM entity e JOIN entity s ON s.id = COALESCE(e.merged_into, e.id)
         WHERE e.id = ANY($1)",
    )
    .bind(ids)
    .fetch_all(conn)
    .await
    .db()
}

/// The subset of `ids` that still exist in `entity_alias`.
pub async fn existing_alias_ids(conn: &mut Conn, ids: &[Uuid]) -> Result<Vec<Uuid>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar("SELECT id FROM entity_alias WHERE id = ANY($1)")
        .bind(ids)
        .fetch_all(conn)
        .await
        .db()
}

/// Looks up `(source, external_id)` pairs; returns `(source, external_id,
/// survivor entity)` for those that are known.
pub async fn lookup_external_ids(
    conn: &mut Conn,
    keys: &[(String, String)],
) -> Result<Vec<(String, String, Uuid)>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let sources: Vec<String> = keys.iter().map(|k| k.0.clone()).collect();
    let ids: Vec<String> = keys.iter().map(|k| k.1.clone()).collect();
    sqlx::query_as(
        "SELECT x.source, x.external_id, COALESCE(e.merged_into, e.id)
         FROM UNNEST($1::text[], $2::text[]) AS k(source, external_id)
         JOIN entity_external_id x ON x.source = k.source AND x.external_id = k.external_id
         JOIN entity e ON e.id = x.entity_id",
    )
    .bind(&sources)
    .bind(&ids)
    .fetch_all(conn)
    .await
    .db()
}

/// Looks up external-ID page URLs (Wikipedia sitelinks); returns `(url,
/// survivor entity)` for those that are known.
pub async fn lookup_external_urls(conn: &mut Conn, urls: &[String]) -> Result<Vec<(String, Uuid)>> {
    if urls.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT x.url, COALESCE(e.merged_into, e.id)
         FROM entity_external_id x JOIN entity e ON e.id = x.entity_id
         WHERE x.url = ANY($1)",
    )
    .bind(urls)
    .fetch_all(conn)
    .await
    .db()
}

/// Pairs `(candidate, anchor)` joined by an edge in either direction, for
/// candidates in `candidates` and anchors in `anchors` (context rule R3).
pub async fn neighbour_pairs(
    conn: &mut Conn,
    candidates: &[Uuid],
    anchors: &[Uuid],
) -> Result<Vec<(Uuid, Uuid)>> {
    if candidates.is_empty() || anchors.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT src_id, dst_id FROM edge WHERE src_id = ANY($1) AND dst_id = ANY($2)
         UNION
         SELECT dst_id, src_id FROM edge WHERE dst_id = ANY($1) AND src_id = ANY($2)",
    )
    .bind(candidates)
    .bind(anchors)
    .fetch_all(conn)
    .await
    .db()
}

/// `(band, release title in match form)` for the `released` / `appears_on`
/// edges of the given entities (context rule R3: release titles count as
/// neighbours when matched exactly in the text).
pub async fn release_titles(
    conn: &mut Conn,
    candidates: &[Uuid],
    limit: i64,
) -> Result<Vec<(Uuid, String)>> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT DISTINCT e.src_id, r.name_norm
         FROM edge e JOIN entity r ON r.id = e.dst_id
         WHERE e.src_id = ANY($1) AND e.kind IN ('released', 'appears_on') AND r.status = 'active'
         LIMIT $2",
    )
    .bind(candidates)
    .bind(limit.clamp(1, 50_000))
    .fetch_all(conn)
    .await
    .db()
}

/// What decides the embedding priority of a chunk that mentions an entity
/// (`embedding-pipeline.md`, "Backlog ordering").
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
pub struct EntityEmbedFlags {
    /// The entity.
    pub entity_id: Uuid,
    /// In the seed universe.
    pub in_scope: bool,
    /// Has a published assessment of tier 2, 3 or 4.
    pub assessed: bool,
    /// One hop from an entity with a published tier 3 or 4.
    pub near_serious: bool,
    /// Has a public analysis request newer than its last analysis.
    pub requested: bool,
}

/// Embedding-priority flags of some entities.
pub async fn entity_embed_flags(conn: &mut Conn, ids: &[Uuid]) -> Result<Vec<EntityEmbedFlags>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT e.id AS entity_id, e.in_scope,
                EXISTS (SELECT 1 FROM assessment a
                        WHERE a.entity_id = e.id AND a.status = 'published'
                          AND COALESCE(a.override_tier, a.tier) IN (2, 3, 4)) AS assessed,
                EXISTS (SELECT 1 FROM edge g
                        JOIN assessment a ON a.status = 'published'
                                         AND COALESCE(a.override_tier, a.tier) IN (3, 4)
                                         AND a.entity_id = CASE WHEN g.src_id = e.id THEN g.dst_id ELSE g.src_id END
                        WHERE g.src_id = e.id OR g.dst_id = e.id) AS near_serious,
                EXISTS (SELECT 1 FROM analysis_request r
                        WHERE r.entity_id = e.id
                          AND (e.last_analysed_at IS NULL OR r.requested_at > e.last_analysed_at)) AS requested
         FROM entity e WHERE e.id = ANY($1)",
    )
    .bind(ids)
    .fetch_all(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// Alias gazetteer
// ---------------------------------------------------------------------------

/// One alias as the gazetteer build reads it.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct GazetteerRow {
    /// `entity_alias.id`.
    pub id: Uuid,
    /// Owning entity.
    pub entity_id: Uuid,
    /// Matching form.
    pub alias_norm: String,
    /// Stored ambiguity flag.
    pub ambiguous: bool,
    /// Alias kind (`primary`, `transliteration`, …).
    pub kind: String,
    /// Kind of the owning entity.
    pub entity_kind: String,
}

/// Aliases of active non-release entities with `id > after`, in ID order
/// (keyset pagination; release titles are not in the gazetteer, ADR P-09).
pub async fn gazetteer_page(conn: &mut Conn, after: Uuid, limit: i64) -> Result<Vec<GazetteerRow>> {
    sqlx::query_as(
        "SELECT a.id, a.entity_id, a.alias_norm, a.ambiguous, a.kind, e.kind::text AS entity_kind
         FROM entity_alias a JOIN entity e ON e.id = a.entity_id
         WHERE a.id > $1 AND e.status = 'active' AND e.kind <> 'release'
         ORDER BY a.id LIMIT $2",
    )
    .bind(after)
    .bind(limit.clamp(1, 100_000))
    .fetch_all(conn)
    .await
    .db()
}

/// Aliases of the given (active, non-release) entities.
pub async fn aliases_of_entities(
    conn: &mut Conn,
    entity_ids: &[Uuid],
) -> Result<Vec<GazetteerRow>> {
    if entity_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT a.id, a.entity_id, a.alias_norm, a.ambiguous, a.kind, e.kind::text AS entity_kind
         FROM entity_alias a JOIN entity e ON e.id = a.entity_id
         WHERE a.entity_id = ANY($1) AND e.status = 'active' AND e.kind <> 'release'
         ORDER BY a.id",
    )
    .bind(entity_ids)
    .fetch_all(conn)
    .await
    .db()
}

/// The highest alias ID (`UUIDv7`, so the newest alias), if any.
pub async fn max_alias_id(conn: &mut Conn) -> Result<Option<Uuid>> {
    sqlx::query_scalar("SELECT id FROM entity_alias ORDER BY id DESC LIMIT 1")
        .fetch_optional(conn)
        .await
        .db()
}

/// Sets `entity_alias.ambiguous` for many aliases. Returns rows changed.
pub async fn set_aliases_ambiguous(conn: &mut Conn, ids: &[Uuid], ambiguous: bool) -> Result<u64> {
    if ids.is_empty() {
        return Ok(0);
    }
    let n = sqlx::query(
        "UPDATE entity_alias SET ambiguous = $2 WHERE id = ANY($1) AND ambiguous <> $2",
    )
    .bind(ids)
    .bind(ambiguous)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n)
}

// ---------------------------------------------------------------------------
// Embedding
// ---------------------------------------------------------------------------

/// A chunk as the embedding handler reads it.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct EmbedRow {
    /// Chunk ID.
    pub id: Uuid,
    /// Document ID.
    pub doc_id: Uuid,
    /// Chunk text.
    pub text: String,
    /// Heading path.
    pub heading_path: Option<String>,
    /// Token count of the text.
    pub token_count: i16,
    /// Lexicon hits.
    pub lexicon_hits: i16,
    /// `pending`, `done` or `deferred`.
    pub embed_status: String,
    /// Stamp of the stored vector.
    pub embed_model: Option<String>,
    /// Stamp of the vector in `embedding_next`.
    pub embed_model_next: Option<String>,
    /// Document title.
    pub title: Option<String>,
}

/// The chunks of an embed job with their document titles.
pub async fn embed_rows(conn: &mut Conn, chunk_ids: &[ChunkId]) -> Result<Vec<EmbedRow>> {
    if chunk_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT c.id, c.doc_id, c.text, c.heading_path, c.token_count, c.lexicon_hits, c.embed_status,
                c.embed_model, c.embed_model_next, d.title
         FROM chunk c JOIN source_doc d ON d.id = c.doc_id
         WHERE c.id = ANY($1)",
    )
    .bind(raw_chunk_ids(chunk_ids))
    .fetch_all(conn)
    .await
    .db()
}

/// Stores a vector in `chunk.embedding`. Guarded so a second run is
/// harmless: only a pending chunk, or one stamped by another model, is
/// written. Returns whether the row changed.
pub async fn store_embedding(
    conn: &mut Conn,
    chunk_id: ChunkId,
    vector: HalfVector,
    stamp: &str,
) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE chunk SET embedding = $2, embed_model = $3, embed_status = 'done', embed_note = NULL
         WHERE id = $1 AND (embed_status = 'pending' OR embed_model IS DISTINCT FROM $3)",
    )
    .bind(chunk_id.0)
    .bind(vector)
    .bind(stamp)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// Stores a vector in `chunk.embedding_next` (re-embed, `target = "next"`).
/// A chunk that was still pending leaves the backlog: it has no vector in the
/// current column until the swap, and stays reachable by full text and
/// mentions meanwhile.
pub async fn store_embedding_next(
    conn: &mut Conn,
    chunk_id: ChunkId,
    vector: HalfVector,
    stamp: &str,
) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE chunk SET embedding_next = $2, embed_model_next = $3,
                          embed_status = CASE WHEN embed_status = 'pending' THEN 'done' ELSE embed_status END
         WHERE id = $1 AND (embedding_next IS NULL OR embed_model_next IS DISTINCT FROM $3)",
    )
    .bind(chunk_id.0)
    .bind(vector)
    .bind(stamp)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// Counts a failed vector for a chunk. At the third failure the chunk is set
/// to `deferred` with the reason. Returns whether it is now deferred.
pub async fn record_embed_failure(conn: &mut Conn, chunk_id: ChunkId, note: &str) -> Result<bool> {
    let deferred: Option<bool> = sqlx::query_scalar(
        "UPDATE chunk SET embed_failures = embed_failures + 1,
                          embed_note = $2,
                          embed_status = CASE WHEN embed_failures + 1 >= 3 AND embed_status = 'pending'
                                              THEN 'deferred' ELSE embed_status END
         WHERE id = $1
         RETURNING embed_status = 'deferred'",
    )
    .bind(chunk_id.0)
    .bind(note)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(deferred.unwrap_or(false))
}

/// `(chunk, entity, best confidence)` for mentions of active entities at or
/// above `min_confidence` in the given chunks (the pairs S1 scores).
pub async fn mentions_for_s1(
    conn: &mut Conn,
    chunk_ids: &[ChunkId],
    min_confidence: f32,
) -> Result<Vec<(Uuid, Uuid, f32)>> {
    if chunk_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT m.chunk_id, m.entity_id, max(m.confidence)
         FROM chunk_mention m JOIN entity e ON e.id = m.entity_id AND e.status = 'active'
         WHERE m.chunk_id = ANY($1) AND m.confidence >= $2
         GROUP BY m.chunk_id, m.entity_id
         ORDER BY m.chunk_id, max(m.confidence) DESC, m.entity_id",
    )
    .bind(raw_chunk_ids(chunk_ids))
    .bind(min_confidence)
    .fetch_all(conn)
    .await
    .db()
}

/// `(chunk, entity)` for the active entities the chunks' documents are
/// `about` (the pre-chain trigger rule).
pub async fn about_entities_for_chunks(
    conn: &mut Conn,
    chunk_ids: &[ChunkId],
) -> Result<Vec<(Uuid, Uuid)>> {
    if chunk_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT DISTINCT c.id, s.id
         FROM chunk c
         JOIN doc_entity de ON de.doc_id = c.doc_id AND de.relation = 'about'
         JOIN entity e ON e.id = de.entity_id
         JOIN entity s ON s.id = COALESCE(e.merged_into, e.id) AND s.status = 'active'
         WHERE c.id = ANY($1)",
    )
    .bind(raw_chunk_ids(chunk_ids))
    .fetch_all(conn)
    .await
    .db()
}

/// One S1 score to store.
#[derive(Debug, Clone, PartialEq)]
pub struct NewRelevance {
    /// Chunk.
    pub chunk_id: ChunkId,
    /// Entity whose target card was used.
    pub entity_id: EntityId,
    /// S1 `model_version`.
    pub s1_version: String,
    /// Probability of `relevant`.
    pub p_relevant: f32,
    /// `cuda` or `cpu`.
    pub provider: String,
}

/// Inserts S1 scores (`ON CONFLICT DO NOTHING` on the primary key).
pub async fn insert_relevance(
    conn: &mut Conn,
    rows: &[NewRelevance],
    scored_at: OffsetDateTime,
) -> Result<u64> {
    if rows.is_empty() {
        return Ok(0);
    }
    let chunk_ids: Vec<Uuid> = rows.iter().map(|r| r.chunk_id.0).collect();
    let entity_ids: Vec<Uuid> = rows.iter().map(|r| r.entity_id.0).collect();
    let versions: Vec<String> = rows.iter().map(|r| r.s1_version.clone()).collect();
    let ps: Vec<f32> = rows.iter().map(|r| r.p_relevant).collect();
    let providers: Vec<String> = rows.iter().map(|r| r.provider.clone()).collect();
    let n = sqlx::query(
        "INSERT INTO chunk_relevance (chunk_id, entity_id, s1_version, p_relevant, provider, scored_at)
         SELECT t.chunk_id, t.entity_id, t.s1_version, t.p_relevant, t.provider, $6
         FROM UNNEST($1::uuid[], $2::uuid[], $3::text[], $4::float4[], $5::text[])
              AS t(chunk_id, entity_id, s1_version, p_relevant, provider)
         JOIN chunk c ON c.id = t.chunk_id
         JOIN entity e ON e.id = t.entity_id
         ON CONFLICT (chunk_id, entity_id, s1_version) DO NOTHING",
    )
    .bind(&chunk_ids)
    .bind(&entity_ids)
    .bind(&versions)
    .bind(&ps)
    .bind(&providers)
    .bind(scored_at)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n)
}

/// A pending chunk that no live `chunk.embed` job covers.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct BacklogRow {
    /// Chunk ID.
    pub id: Uuid,
    /// Lexicon hits.
    pub lexicon_hits: i16,
    /// Reputation of the chunk's domain.
    pub reputation: String,
    /// Whether the chunk mentions an in-scope entity.
    pub in_scope_mention: bool,
}

/// Pending chunks without a live (`ready` or `running`) embed job, ordered by
/// `lexicon_hits DESC, id`.
pub async fn pending_without_job(conn: &mut Conn, limit: i64) -> Result<Vec<BacklogRow>> {
    if limit <= 0 {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "WITH live AS (
           SELECT (jsonb_array_elements_text(j.payload -> 'chunk_ids'))::uuid AS id
           FROM job j WHERE j.kind = 'chunk.embed' AND j.status IN ('ready', 'running')
         )
         SELECT c.id, c.lexicon_hits, sd.reputation::text AS reputation,
                EXISTS (SELECT 1 FROM chunk_mention m JOIN entity e ON e.id = m.entity_id
                        WHERE m.chunk_id = c.id AND e.in_scope) AS in_scope_mention
         FROM chunk c
         JOIN source_doc d ON d.id = c.doc_id
         JOIN source_domain sd ON sd.domain = d.domain
         WHERE c.embed_status = 'pending' AND NOT EXISTS (SELECT 1 FROM live l WHERE l.id = c.id)
         ORDER BY c.lexicon_hits DESC, c.id
         LIMIT $1",
    )
    .bind(limit)
    .fetch_all(conn)
    .await
    .db()
}

/// Re-evaluates up to `limit` deferred chunks after `after` (ID order) and
/// promotes the eligible ones to `pending`. With `filter_on = false` every
/// deferred chunk that has not failed validation three times is eligible.
/// Returns `(promoted, last ID looked at, rows looked at)`.
pub async fn promote_deferred(
    conn: &mut Conn,
    filter_on: bool,
    after: Uuid,
    limit: i64,
) -> Result<(i64, Option<Uuid>, i64)> {
    sqlx::query_as(
        "WITH batch AS (
           SELECT c.id, c.doc_id, c.lexicon_hits FROM chunk c
           WHERE c.embed_status = 'deferred' AND c.embed_failures < 3 AND c.id > $2
           ORDER BY c.id LIMIT $3
         ), upd AS (
           UPDATE chunk SET embed_status = 'pending'
           WHERE id IN (
             SELECT b.id FROM batch b
             WHERE NOT $1
                OR b.lexicon_hits > 0
                OR EXISTS (SELECT 1 FROM chunk_mention m WHERE m.chunk_id = b.id AND m.confidence >= 0.5)
                OR EXISTS (SELECT 1 FROM doc_entity de WHERE de.doc_id = b.doc_id AND de.relation = 'about')
                OR EXISTS (SELECT 1 FROM source_doc d JOIN source_domain sd ON sd.domain = d.domain
                           WHERE d.id = b.doc_id AND sd.reputation IN ('research', 'journalism')))
           RETURNING id
         )
         SELECT (SELECT count(*) FROM upd),
                (SELECT id FROM batch ORDER BY id DESC LIMIT 1),
                (SELECT count(*) FROM batch)",
    )
    .bind(filter_on)
    .bind(after)
    .bind(limit.clamp(1, 1_000_000))
    .fetch_one(conn)
    .await
    .db()
}

/// `(pending, deferred)` chunk counts, read from the partial indexes.
pub async fn backlog_counts(conn: &mut Conn) -> Result<(i64, i64)> {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM chunk WHERE embed_status = 'pending'),
                (SELECT count(*) FROM chunk WHERE embed_status = 'deferred')",
    )
    .fetch_one(conn)
    .await
    .db()
}

/// Exact counts by `embed_status` (a full scan; CLI only).
pub async fn embed_status_counts(conn: &mut Conn) -> Result<Vec<(String, i64)>> {
    sqlx::query_as(
        "SELECT embed_status, count(*) FROM chunk GROUP BY embed_status ORDER BY embed_status",
    )
    .fetch_all(conn)
    .await
    .db()
}

/// Pending chunks split into `(with lexicon hits, without)`.
pub async fn pending_by_band(conn: &mut Conn) -> Result<(i64, i64)> {
    sqlx::query_as(
        "SELECT count(*) FILTER (WHERE lexicon_hits > 0), count(*) FILTER (WHERE lexicon_hits = 0)
         FROM chunk WHERE embed_status = 'pending'",
    )
    .fetch_one(conn)
    .await
    .db()
}

/// Chunks covered by `chunk.embed` jobs that finished in the last hour.
pub async fn embedded_last_hour(conn: &mut Conn) -> Result<i64> {
    let n: Option<i64> = sqlx::query_scalar(
        "SELECT sum(jsonb_array_length(payload -> 'chunk_ids'))::bigint FROM job
         WHERE kind = 'chunk.embed' AND status = 'done' AND finished_at > now() - interval '1 hour'",
    )
    .fetch_one(conn)
    .await
    .db()?;
    Ok(n.unwrap_or(0))
}

/// Embedded chunks that still lack a vector stamped `stamp` in
/// `embedding_next` and have no live `target = "next"` job, in ID order.
pub async fn reembed_candidates(conn: &mut Conn, stamp: &str, limit: i64) -> Result<Vec<ChunkId>> {
    if limit <= 0 {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "WITH live AS (
           SELECT (jsonb_array_elements_text(j.payload -> 'chunk_ids'))::uuid AS id
           FROM job j
           WHERE j.kind = 'chunk.embed' AND j.status IN ('ready', 'running') AND j.payload ->> 'target' = 'next'
         )
         SELECT c.id FROM chunk c
         WHERE c.embed_status = 'done' AND c.embedding IS NOT NULL
           AND (c.embedding_next IS NULL OR c.embed_model_next IS DISTINCT FROM $1)
           AND NOT EXISTS (SELECT 1 FROM live l WHERE l.id = c.id)
         ORDER BY c.id LIMIT $2",
    )
    .bind(stamp)
    .bind(limit)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(ids.into_iter().map(ChunkId).collect())
}

/// Clears `embedding_next` everywhere (start of a fresh re-embed, or an
/// abandoned one). Returns rows changed.
pub async fn clear_embedding_next(conn: &mut Conn) -> Result<u64> {
    let n = sqlx::query("UPDATE chunk SET embedding_next = NULL, embed_model_next = NULL WHERE embedding_next IS NOT NULL")
        .execute(conn)
        .await
        .db()?
        .rows_affected();
    Ok(n)
}

/// After an abandoned re-embed: chunks that were embedded only into
/// `embedding_next` go back to `pending`. Returns rows changed.
pub async fn requeue_unembedded_done(conn: &mut Conn) -> Result<u64> {
    let n = sqlx::query("UPDATE chunk SET embed_status = 'pending' WHERE embed_status = 'done' AND embedding IS NULL")
        .execute(conn)
        .await
        .db()?
        .rows_affected();
    Ok(n)
}

/// A random sample of embedded chunks stamped `stamp` (`embed-check`).
/// `percent` is the Bernoulli sampling rate, 0–100.
pub async fn sample_embedded(
    conn: &mut Conn,
    stamp: &str,
    percent: f32,
    limit: i64,
) -> Result<Vec<EmbedRow>> {
    sqlx::query_as(
        "SELECT c.id, c.doc_id, c.text, c.heading_path, c.token_count, c.lexicon_hits, c.embed_status,
                c.embed_model, c.embed_model_next, d.title
         FROM chunk c TABLESAMPLE BERNOULLI ($2)
         JOIN source_doc d ON d.id = c.doc_id
         WHERE c.embed_status = 'done' AND c.embedding IS NOT NULL AND c.embed_model = $1
         LIMIT $3",
    )
    .bind(stamp)
    .bind(percent.clamp(0.0001, 100.0))
    .bind(limit.clamp(1, 100_000))
    .fetch_all(conn)
    .await
    .db()
}

/// Cosine similarity between a chunk's stored vector and `vector`, computed
/// by pgvector. `None` when the chunk has no stored vector.
pub async fn cosine_to_stored(
    conn: &mut Conn,
    chunk_id: ChunkId,
    vector: HalfVector,
) -> Result<Option<f64>> {
    let v: Option<Option<f64>> =
        sqlx::query_scalar("SELECT (1 - (embedding <=> $2))::float8 FROM chunk WHERE id = $1 AND embedding IS NOT NULL")
            .bind(chunk_id.0)
            .bind(vector)
            .fetch_optional(conn)
            .await
            .db()?;
    Ok(v.flatten())
}

// ---------------------------------------------------------------------------
// Per-domain boilerplate
// ---------------------------------------------------------------------------

/// Domains after `after` (name order) with at least `min_docs` chunked
/// documents.
pub async fn boilerplate_domains(
    conn: &mut Conn,
    min_docs: i64,
    after: &str,
    limit: i64,
) -> Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT domain FROM source_doc
         WHERE chunk_version IS NOT NULL AND domain > $2
         GROUP BY domain HAVING count(*) >= $1
         ORDER BY domain LIMIT $3",
    )
    .bind(min_docs)
    .bind(after)
    .bind(limit.clamp(1, 100_000))
    .fetch_all(conn)
    .await
    .db()
}

/// The newest chunked documents of a domain: `(id, url)`.
pub async fn recent_docs_of_domain(
    conn: &mut Conn,
    domain: &str,
    limit: i64,
) -> Result<Vec<(DocId, String)>> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, url FROM source_doc
         WHERE domain = $1 AND chunk_version IS NOT NULL
         ORDER BY fetched_at DESC LIMIT $2",
    )
    .bind(domain)
    .bind(limit.clamp(1, 10_000))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows.into_iter().map(|(id, url)| (DocId(id), url)).collect())
}

/// Replaces the boilerplate hash set of a domain.
pub async fn replace_domain_boilerplate(
    conn: &mut Conn,
    domain: &str,
    hashes: &[(Vec<u8>, f32)],
) -> Result<()> {
    sqlx::query("DELETE FROM domain_boilerplate WHERE domain = $1")
        .bind(domain)
        .execute(&mut *conn)
        .await
        .db()?;
    if hashes.is_empty() {
        return Ok(());
    }
    let hs: Vec<Vec<u8>> = hashes.iter().map(|h| h.0.clone()).collect();
    let shares: Vec<f32> = hashes.iter().map(|h| h.1).collect();
    sqlx::query(
        "INSERT INTO domain_boilerplate (domain, block_hash, share)
         SELECT $1, t.h, t.s FROM UNNEST($2::bytea[], $3::float4[]) AS t(h, s)
         ON CONFLICT (domain, block_hash) DO NOTHING",
    )
    .bind(domain)
    .bind(&hs)
    .bind(&shares)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Every stored `(domain, block hash)`.
pub async fn load_boilerplate(conn: &mut Conn) -> Result<Vec<(String, Vec<u8>)>> {
    sqlx::query_as("SELECT domain, block_hash FROM domain_boilerplate")
        .fetch_all(conn)
        .await
        .db()
}
