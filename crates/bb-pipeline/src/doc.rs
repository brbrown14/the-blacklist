//! `doc.chunk`: parsed text in, chunks with mentions and lexicon hits out,
//! `chunk.embed` jobs enqueued (`docs/03-processing-rag-prep/architecture.md`).
//!
//! All CPU work happens before the transaction. One transaction then writes
//! the chunks, the mentions, `doc_entity`, the document's `chunk_version`
//! and the embed jobs, so a crash leaves either everything or nothing.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bb_core::enums::ReputationTier;
use bb_core::ids::{ChunkId, DocId, EntityId};
use bb_core::jobs::{ChunkEmbed, EmbedTarget};
use bb_core::text::ParsedText;
use bb_core::version::CHUNKER_VERSION;
use bb_core::{Error, Result};
use bb_db::queue::{self, EnqueueOpts, JobCtx};
use bb_db::repo::chunk::{self as repo, DocInfo, EntityEmbedFlags, NewChunk, NewMention};
use bb_db::{Conn, Env};
use uuid::Uuid;

use crate::chunk::{chunk_document, Chunk, ChunkLink};
use crate::html::MIN_EXTRACT_CHARS;
use crate::links::LinkKey;
use crate::mention::{self, DocContext, Gazetteer, LexiconMatcher, Mention, RawDoc};
use crate::normalize::normalize;
use crate::{data, state};

/// Mentions at or above this confidence create a `doc_entity` row.
pub const DOC_ENTITY_MIN_CONFIDENCE: f32 = 0.60;

/// Characters of a document used to detect its language.
const LANG_SAMPLE_CHARS: usize = 4000;

/// Release titles loaded per document for rule R3.
const MAX_RELEASE_TITLES: i64 = 2000;

/// What `doc.chunk` did with a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub struct DocStats {
    /// Chunks written.
    pub chunks: usize,
    /// Mentions written.
    pub mentions: u64,
    /// `chunk.embed` jobs enqueued.
    pub embed_jobs: usize,
    /// Chunks stored as `deferred` by the volume filter.
    pub deferred: usize,
    /// The document was cut at a size limit.
    pub truncated: bool,
}

/// Outcome of processing one document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocOutcome {
    /// Chunked now.
    Done(DocStats),
    /// Nothing to do (already chunked at this version, or the row is gone).
    Skipped(&'static str),
    /// A prerequisite is not there yet; retry in 30 s.
    NotReady(&'static str),
    /// The parsed-text artefact does not exist.
    Missing,
}

struct Prepared {
    chunks: Vec<Chunk>,
    langs: Vec<String>,
    doc_lang: Option<String>,
    raw: RawDoc,
    lexicon_hits: Vec<i16>,
    truncated: bool,
    inherited: usize,
}

/// Priority of the embed job of a chunk (`embedding-pipeline.md`).
#[must_use]
pub fn embed_priority(
    requested: bool,
    lexicon_hits: i16,
    reputation: ReputationTier,
    assessed_or_near: bool,
    in_scope: bool,
) -> i16 {
    let quality = matches!(
        reputation,
        ReputationTier::Research | ReputationTier::Journalism
    );
    if requested {
        75
    } else if lexicon_hits > 0 && quality {
        65
    } else if lexicon_hits > 0 {
        60
    } else if assessed_or_near {
        55
    } else if in_scope {
        40
    } else {
        15
    }
}

/// Whether a new chunk is embedded while the volume filter is on.
#[must_use]
pub fn passes_volume_filter(
    has_mention: bool,
    lexicon_hits: i16,
    doc_is_about: bool,
    reputation: ReputationTier,
) -> bool {
    has_mention
        || lexicon_hits > 0
        || doc_is_about
        || matches!(
            reputation,
            ReputationTier::Research | ReputationTier::Journalism
        )
}

fn is_music_source(info: &DocInfo) -> bool {
    matches!(
        info.reputation,
        ReputationTier::Reference | ReputationTier::Primary
    ) || data::is_music_press(&info.domain)
}

/// Loads what pass 2 needs from the database and scores the matches.
pub async fn resolve_and_score(
    conn: &mut Conn,
    env: &Env,
    info: &DocInfo,
    about: &[EntityId],
    raw: &RawDoc,
    lexicon: &LexiconMatcher,
) -> Result<Vec<Mention>> {
    // Links to known sources.
    let mut ext_keys: Vec<(String, String)> = Vec::new();
    let mut url_keys: Vec<String> = Vec::new();
    for l in &raw.link_hits {
        match &l.key {
            LinkKey::External(s, id) => ext_keys.push((s.clone(), id.clone())),
            LinkKey::Url(u) => url_keys.push(u.clone()),
        }
    }
    ext_keys.sort();
    ext_keys.dedup();
    url_keys.sort();
    url_keys.dedup();
    let mut link_entities: HashMap<LinkKey, Uuid> = HashMap::new();
    for (source, id, entity) in repo::lookup_external_ids(conn, &ext_keys).await? {
        link_entities.insert(LinkKey::External(source, id), entity);
    }
    for (url, entity) in repo::lookup_external_urls(conn, &url_keys).await? {
        link_entities.insert(LinkKey::Url(url), entity);
    }

    let about_set: HashSet<Uuid> = about.iter().map(|e| e.0).collect();
    let mut candidates = mention::candidate_entities(raw, &link_entities);
    candidates.extend(about_set.iter().copied());
    candidates.sort_unstable();
    candidates.dedup();
    let resolved: HashMap<Uuid, Uuid> = repo::resolve_entities(conn, &candidates)
        .await?
        .into_iter()
        .filter(|(_, _, active)| *active)
        .map(|(id, survivor, _)| (id, survivor))
        .collect();
    let mut alias_ids: Vec<Uuid> = raw
        .matches
        .iter()
        .flat_map(|m| m.entries.iter().map(|e| e.alias_id))
        .collect();
    alias_ids.sort_unstable();
    alias_ids.dedup();
    let live_aliases: HashSet<Uuid> = repo::existing_alias_ids(conn, &alias_ids)
        .await?
        .into_iter()
        .collect();

    let mut ctx = DocContext {
        about: about_set,
        link_entities,
        resolved,
        live_aliases,
        neighbours: HashSet::new(),
        release_titles: Vec::new(),
        music_source: is_music_source(info),
        min_store_confidence: env.cfg.pipeline.mention.min_store_confidence,
    };

    // Graph context only for what is ambiguous (or a transliteration).
    let mut uncertain: HashSet<Uuid> = HashSet::new();
    for m in &raw.matches {
        if m.is_unambiguous() && !m.entries[0].translit {
            continue;
        }
        for e in &m.entries {
            if let Some(s) = ctx.resolved.get(&e.entity_id) {
                uncertain.insert(*s);
            }
        }
    }
    if !uncertain.is_empty() {
        let mut anchor_ids: Vec<Uuid> = mention::anchors(raw, &ctx)
            .into_iter()
            .chain(ctx.about.iter().copied())
            .collect();
        anchor_ids.sort_unstable();
        anchor_ids.dedup();
        let mut cand_ids: Vec<Uuid> = uncertain.into_iter().collect();
        cand_ids.sort_unstable();
        ctx.neighbours = repo::neighbour_pairs(conn, &cand_ids, &anchor_ids)
            .await?
            .into_iter()
            .collect();
        ctx.release_titles = repo::release_titles(conn, &cand_ids, MAX_RELEASE_TITLES).await?;
    }
    Ok(mention::score(raw, &ctx, Some(lexicon)))
}

fn count_mention_kinds(mentions: &[Mention]) {
    let mut link = 0u64;
    let mut unambiguous = 0u64;
    let mut context = 0u64;
    for m in mentions {
        if m.confidence >= mention::CONF_LINK {
            link += 1;
        } else if (m.confidence - mention::CONF_UNAMBIGUOUS).abs() < 1e-6
            || (m.confidence - mention::CONF_TRANSLIT).abs() < 1e-6
        {
            unambiguous += 1;
        } else {
            context += 1;
        }
    }
    metrics::counter!("bb_pipeline_mentions_total", "kind" => "link").increment(link);
    metrics::counter!("bb_pipeline_mentions_total", "kind" => "unambiguous").increment(unambiguous);
    metrics::counter!("bb_pipeline_mentions_total", "kind" => "context").increment(context);
}

fn offset(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

fn to_new_mentions(mentions: &[Mention], ids: &[ChunkId]) -> Vec<NewMention> {
    mentions
        .iter()
        .filter_map(|m| {
            ids.get(m.chunk).map(|id| NewMention {
                chunk_id: *id,
                entity_id: EntityId(m.entity_id),
                alias_id: m.alias_id,
                start_byte: offset(m.start),
                end_byte: offset(m.end),
                confidence: m.confidence,
            })
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn prepare(
    parsed: &ParsedText,
    info: &DocInfo,
    env: &Env,
    gaz: &Gazetteer,
    lexicon: &LexiconMatcher,
    tokens: &dyn crate::tokens::TokenCounter,
    boilerplate: &state::Boilerplate,
) -> Prepared {
    let cfg = &env.cfg.pipeline;
    let normalized = normalize(parsed, &info.url, boilerplate.get(&info.domain));
    if normalized.dropped > 0 {
        metrics::counter!("bb_pipeline_blocks_dropped_total").increment(normalized.dropped as u64);
    }
    let had_html = parsed
        .blocks
        .iter()
        .any(|b| b.kind == bb_core::text::BlockKind::RawHtml);
    let mut out = if normalized.chars < MIN_EXTRACT_CHARS && had_html {
        // Extraction found no usable text: the document is kept with zero chunks.
        metrics::counter!("bb_pipeline_extract_fallback_total", "reason" => "empty").increment(1);
        crate::chunk::ChunkOutput::default()
    } else {
        chunk_document(&normalized, &cfg.chunk, tokens)
    };
    // Sizes are measured without the title; the title travels in the embedding input.
    for c in &mut out.chunks {
        c.token_count = c.token_count.min(cfg.chunk.max_tokens);
    }

    let detector = state::lang_detector(env);
    let hint = parsed.lang_hint.as_deref().or(info.language.as_deref());
    let mut sample = String::new();
    for c in &out.chunks {
        if sample.len() >= LANG_SAMPLE_CHARS {
            break;
        }
        sample.push_str(&c.text);
        sample.push('\n');
    }
    let doc_lang = if out.chunks.is_empty() {
        None
    } else {
        Some(detector.detect(&sample, hint, &cfg.lang))
    };
    let mut inherited = 0usize;
    let langs: Vec<String> = out
        .chunks
        .iter()
        .map(|c| {
            let own = detector.detect(&c.text, None, &cfg.lang);
            if own == crate::langdetect::UNDETERMINED {
                inherited += 1;
                doc_lang.clone().unwrap_or(own)
            } else {
                own
            }
        })
        .collect();

    let inputs: Vec<(&str, &[ChunkLink])> = out
        .chunks
        .iter()
        .map(|c| (c.text.as_str(), c.links.as_slice()))
        .collect();
    let raw = mention::collect(gaz, &inputs, &info.url);
    let counts: Vec<(u32, u32)> = raw.forms.iter().map(|f| lexicon.count(f)).collect();
    let lexicon_hits = mention::doc_lexicon_hits(&counts);
    Prepared {
        chunks: out.chunks,
        langs,
        doc_lang,
        raw,
        lexicon_hits,
        truncated: out.truncated,
        inherited,
    }
}

/// Runs `doc.chunk` for one document. `ctx` is the running job, when there
/// is one (its lease is extended during a first gazetteer build and its
/// trace is passed on to the embed jobs).
#[allow(clippy::too_many_lines)]
pub async fn process_doc(env: &Env, ctx: Option<&JobCtx>, doc_id: DocId) -> Result<DocOutcome> {
    let (info, about) = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        let Some(info) = repo::doc_info(&mut conn, doc_id).await? else {
            return Ok(DocOutcome::Skipped("document row is gone"));
        };
        if info.chunk_version == Some(CHUNKER_VERSION) {
            return Ok(DocOutcome::Skipped("already chunked at this version"));
        }
        let about = repo::doc_about(&mut conn, doc_id).await?;
        (info, about)
    };
    let Some(tokens) = state::token_counter(env).await? else {
        return Ok(DocOutcome::NotReady("tokenizer file is missing"));
    };
    let bytes = match env
        .buckets
        .derived
        .get(&ParsedText::object_key(doc_id))
        .await
    {
        Ok(b) => b,
        Err(Error::NotFound(_)) => return Ok(DocOutcome::Missing),
        Err(e) => return Err(e),
    };
    let parsed = ParsedText::decode(&bytes)?;
    let gaz = match ctx {
        Some(c) => state::gazetteer_for_job(env, c).await?,
        None => state::gazetteer(env).await?,
    };
    let lexicon = state::lexicon(env).await?;
    let boilerplate = state::boilerplate(env).await?;

    let prepared = {
        let (env2, info2, gaz2, lex2) = (
            env.clone(),
            info.clone(),
            Arc::clone(&gaz),
            Arc::clone(&lexicon),
        );
        state::cpu(move || {
            Ok(prepare(
                &parsed,
                &info2,
                &env2,
                &gaz2,
                &lex2,
                tokens.as_ref(),
                &boilerplate,
            ))
        })
        .await?
    };
    metrics::counter!("bb_pipeline_lang_inherited_total").increment(prepared.inherited as u64);

    let mut conn = bb_db::acquire(&env.pool).await?;
    let mentions =
        resolve_and_score(&mut conn, env, &info, &about, &prepared.raw, &lexicon).await?;
    let mentioned: Vec<Uuid> = {
        let mut v: Vec<Uuid> = mentions
            .iter()
            .map(|m| m.entity_id)
            .chain(about.iter().map(|e| e.0))
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    };
    let flags: HashMap<Uuid, EntityEmbedFlags> = repo::entity_embed_flags(&mut conn, &mentioned)
        .await?
        .into_iter()
        .map(|f| (f.entity_id, f))
        .collect();
    drop(conn);
    let filter = state::filter_on(env).await?;

    // Per-chunk embed status and priority.
    let about_requested = about
        .iter()
        .any(|e| flags.get(&e.0).is_some_and(|f| f.requested));
    let ids: Vec<ChunkId> = prepared.chunks.iter().map(|_| ChunkId::new()).collect();
    let mut new_chunks: Vec<NewChunk> = Vec::with_capacity(prepared.chunks.len());
    let mut priorities: Vec<Option<i16>> = Vec::with_capacity(prepared.chunks.len());
    let mut stats = DocStats {
        truncated: prepared.truncated,
        ..DocStats::default()
    };
    for (i, c) in prepared.chunks.iter().enumerate() {
        let hits = prepared.lexicon_hits.get(i).copied().unwrap_or(0);
        let here: Vec<&EntityEmbedFlags> = mentions
            .iter()
            .filter(|m| m.chunk == i)
            .filter_map(|m| flags.get(&m.entity_id))
            .collect();
        let has_mention = mentions.iter().any(|m| m.chunk == i);
        let embed =
            !filter || passes_volume_filter(has_mention, hits, !about.is_empty(), info.reputation);
        let priority = embed_priority(
            about_requested || here.iter().any(|f| f.requested),
            hits,
            info.reputation,
            here.iter().any(|f| f.assessed || f.near_serious),
            here.iter().any(|f| f.in_scope),
        );
        priorities.push(embed.then_some(priority));
        if !embed {
            stats.deferred += 1;
        }
        let lang = prepared
            .langs
            .get(i)
            .cloned()
            .unwrap_or_else(|| crate::langdetect::UNDETERMINED.to_owned());
        metrics::counter!("bb_pipeline_chunks_created_total", "lang" => lang.clone()).increment(1);
        metrics::histogram!("bb_pipeline_chunk_tokens").record(c.token_count as f64);
        new_chunks.push(NewChunk {
            id: ids[i],
            seq: i32::try_from(i).unwrap_or(i32::MAX),
            heading_path: c.heading_path.clone(),
            text: c.text.clone(),
            lang,
            token_count: i16::try_from(c.token_count).unwrap_or(i16::MAX),
            lexicon_hits: hits,
            embed_status: if embed {
                "pending".to_owned()
            } else {
                "deferred".to_owned()
            },
        });
    }

    let mut tx = bb_db::begin(&env.pool).await?;
    match repo::lock_doc_for_chunking(&mut tx, doc_id).await? {
        None => {
            bb_db::rollback(tx).await?;
            return Ok(DocOutcome::Skipped("document row is gone"));
        }
        Some(Some(v)) if v == CHUNKER_VERSION => {
            bb_db::rollback(tx).await?;
            return Ok(DocOutcome::Skipped("already chunked at this version"));
        }
        Some(_) => {}
    }
    let inserted: HashSet<ChunkId> = repo::insert_chunks(&mut tx, doc_id, &new_chunks)
        .await?
        .into_iter()
        .collect();
    stats.chunks = inserted.len();
    let new_mentions: Vec<NewMention> = to_new_mentions(&mentions, &ids)
        .into_iter()
        .filter(|m| inserted.contains(&m.chunk_id))
        .collect();
    stats.mentions = repo::insert_mentions(&mut tx, &new_mentions).await?;
    let mut doc_entities: Vec<EntityId> = mentions
        .iter()
        .filter(|m| m.confidence >= DOC_ENTITY_MIN_CONFIDENCE)
        .map(|m| EntityId(m.entity_id))
        .collect();
    doc_entities.sort_unstable();
    doc_entities.dedup();
    repo::add_doc_mentions(&mut tx, doc_id, &doc_entities).await?;
    repo::mark_doc_chunked(
        &mut tx,
        doc_id,
        CHUNKER_VERSION,
        prepared.doc_lang.as_deref(),
    )
    .await?;

    // Embed jobs: chunks of the same priority share jobs.
    let batch = env
        .cfg
        .pipeline
        .embed
        .job_batch
        .clamp(1, ChunkEmbed::MAX_IDS);
    let mut by_priority: Vec<(i16, Vec<ChunkId>)> = Vec::new();
    for (i, p) in priorities.iter().enumerate() {
        let Some(p) = p else { continue };
        if !inserted.contains(&ids[i]) {
            continue;
        }
        match by_priority.iter_mut().find(|(q, _)| q == p) {
            Some((_, v)) => v.push(ids[i]),
            None => by_priority.push((*p, vec![ids[i]])),
        }
    }
    for (priority, chunk_ids) in by_priority {
        for part in chunk_ids.chunks(batch) {
            let job = ChunkEmbed {
                v: 1,
                chunk_ids: part.to_vec(),
                target: EmbedTarget::Current,
            };
            let opts =
                EnqueueOpts::priority(priority).trace(ctx.and_then(|c| c.trace_parent.clone()));
            if queue::enqueue(&mut tx, &job, opts).await?.is_some() {
                stats.embed_jobs += 1;
            }
        }
    }
    bb_db::commit(tx).await?;

    count_mention_kinds(&mentions);
    metrics::counter!("bb_pipeline_docs_chunked_total", "connector" => info.connector.clone())
        .increment(1);
    tracing::debug!(doc = %doc_id, chunks = stats.chunks, mentions = stats.mentions, jobs = stats.embed_jobs, "document chunked");
    Ok(DocOutcome::Done(stats))
}

/// What re-tagging a document did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub struct RetagStats {
    /// Mentions added.
    pub mentions: u64,
    /// `chunk.lexicon_hits` values changed.
    pub lexicon_changed: u64,
}

/// Re-runs mention tagging and lexicon counting over the stored chunks of a
/// document (mention backfill, lexicon recount). Only adds mentions; link
/// mentions are not recomputed because chunk rows do not keep link ranges.
pub async fn retag_doc(env: &Env, doc_id: DocId, tag_mentions: bool) -> Result<RetagStats> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    let Some(info) = repo::doc_info(&mut conn, doc_id).await? else {
        return Ok(RetagStats::default());
    };
    let rows = repo::chunks_of_doc(&mut conn, doc_id).await?;
    if rows.is_empty() {
        return Ok(RetagStats::default());
    }
    let about = repo::doc_about(&mut conn, doc_id).await?;
    drop(conn);
    let gaz = state::gazetteer(env).await?;
    let lexicon = state::lexicon(env).await?;

    let ids: Vec<ChunkId> = rows.iter().map(|r| ChunkId(r.id)).collect();
    let old_hits: Vec<i16> = rows.iter().map(|r| r.lexicon_hits).collect();
    let (raw, hits) = {
        let (gaz2, lex2, url) = (Arc::clone(&gaz), Arc::clone(&lexicon), info.url.clone());
        state::cpu(move || {
            const NO_LINKS: &[ChunkLink] = &[];
            let inputs: Vec<(&str, &[ChunkLink])> =
                rows.iter().map(|r| (r.text.as_str(), NO_LINKS)).collect();
            let raw = if tag_mentions {
                mention::collect(&gaz2, &inputs, &url)
            } else {
                forms_only(&inputs)
            };
            let counts: Vec<(u32, u32)> = raw.forms.iter().map(|f| lex2.count(f)).collect();
            Ok((raw, mention::doc_lexicon_hits(&counts)))
        })
        .await?
    };

    let mut conn = bb_db::acquire(&env.pool).await?;
    let mentions = if tag_mentions {
        resolve_and_score(&mut conn, env, &info, &about, &raw, &lexicon).await?
    } else {
        Vec::new()
    };
    let changed: Vec<(ChunkId, i16)> = ids
        .iter()
        .zip(hits.iter())
        .zip(old_hits.iter())
        .filter(|((_, new), old)| new != old)
        .map(|((id, new), _)| (*id, *new))
        .collect();

    let mut tx = bb_db::begin(&env.pool).await?;
    let mut stats = RetagStats::default();
    if !mentions.is_empty() {
        stats.mentions = repo::insert_mentions(&mut tx, &to_new_mentions(&mentions, &ids)).await?;
        let mut doc_entities: Vec<EntityId> = mentions
            .iter()
            .filter(|m| m.confidence >= DOC_ENTITY_MIN_CONFIDENCE)
            .map(|m| EntityId(m.entity_id))
            .collect();
        doc_entities.sort_unstable();
        doc_entities.dedup();
        repo::add_doc_mentions(&mut tx, doc_id, &doc_entities).await?;
    }
    stats.lexicon_changed = repo::set_lexicon_hits(&mut tx, &changed).await?;
    bb_db::commit(tx).await?;
    drop(conn);
    Ok(stats)
}

/// Matching forms without alias matching (lexicon recount only).
fn forms_only(inputs: &[(&str, &[ChunkLink])]) -> RawDoc {
    RawDoc {
        matches: Vec::new(),
        link_hits: Vec::new(),
        forms: inputs
            .iter()
            .map(|(t, _)| bb_core::text::match_form_with_offsets(t).text)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priorities_follow_the_table() {
        let j = ReputationTier::Journalism;
        let u = ReputationTier::Unknown;
        assert_eq!(embed_priority(true, 0, u, false, false), 75);
        assert_eq!(embed_priority(false, 2, j, true, true), 65);
        assert_eq!(embed_priority(false, 2, u, true, true), 60);
        assert_eq!(embed_priority(false, 0, j, true, true), 55);
        assert_eq!(embed_priority(false, 0, u, false, true), 40);
        assert_eq!(embed_priority(false, 0, u, false, false), 15);
    }

    #[test]
    fn volume_filter_rules() {
        let u = ReputationTier::Unknown;
        assert!(!passes_volume_filter(false, 0, false, u));
        assert!(passes_volume_filter(true, 0, false, u));
        assert!(passes_volume_filter(false, 1, false, u));
        assert!(passes_volume_filter(false, 0, true, u));
        assert!(passes_volume_filter(
            false,
            0,
            false,
            ReputationTier::Research
        ));
    }
}
