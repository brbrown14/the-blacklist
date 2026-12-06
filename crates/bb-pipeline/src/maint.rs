//! The pipeline's maintenance jobs: `maint.alias_automaton`,
//! `maint.mention_backfill`, `maint.embed_backfill`,
//! `maint.lexicon_recount` and `maint.boilerplate`.
//!
//! Watermarks and cursors live in `kv_state` under `pipeline.*` keys. Long
//! jobs stop at a bound and either continue on the next period (they are
//! idempotent) or hand over to a continuation job with a distinct dedup key.

use std::collections::{BTreeSet, HashMap};

use bb_core::enums::ReputationTier;
use bb_core::ids::{ChunkId, DocId};
use bb_core::jobs::{kind, priority, queue as queues, ChunkEmbed, EmbedTarget, MaintPayload};
use bb_core::text::{BlockKind, ParsedText};
use bb_core::{Error, Result};
use bb_db::queue::{self, EnqueueOpts, JobCtx, NewJob};
use bb_db::repo::chunk::{self as repo, GazetteerRow};
use bb_db::repo::{lexicon as lexicon_repo, settings};
use bb_db::Env;
use serde_json::{json, Value};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::doc::{embed_priority, retag_doc};
use crate::normalize::html_block_hashes;
use crate::state::{self, BuildReport};

/// `kv_state`: highest alias ID the mention backfill has covered.
pub const KV_MENTION_WATERMARK: &str = "pipeline.mention_watermark";
/// `kv_state`: where the deferred-chunk re-evaluation continues.
pub const KV_DEFERRED_CURSOR: &str = "pipeline.deferred_cursor";
/// `kv_state`: `{active, stamp, started_at}` of a running re-embed.
pub const KV_REEMBED: &str = "pipeline.reembed";
/// `kv_state`: `{version, at}` of the last lexicon recount.
pub const KV_LEXICON_RECOUNT: &str = "pipeline.lexicon_recount";

/// Chunks looked up per alias or term through the `tsv` index.
const PHRASE_LIMIT: i64 = 5000;
/// New aliases covered by one backfill run.
const BACKFILL_ALIASES_PER_RUN: usize = 5000;
/// Documents re-tagged by one job before it hands over.
const RETAG_DOCS_PER_JOB: usize = 20_000;
/// Deferred chunks re-evaluated per sweeper run.
const DEFERRED_PER_RUN: i64 = 50_000;
/// Chunk estimate from which the volume-filter warning is logged.
const VOLUME_WARNING_CHUNKS: i64 = 4_000_000;
/// Minimum documents of a domain for boilerplate detection.
const BOILERPLATE_MIN_DOCS: i64 = 20;
/// Documents sampled per domain.
const BOILERPLATE_SAMPLE: i64 = 200;
/// Share of a domain's documents a block must appear in.
const BOILERPLATE_SHARE: f32 = 0.60;
/// Hashes kept per domain.
const BOILERPLATE_MAX_HASHES: usize = 500;

fn uuid_args(p: &MaintPayload, key: &str) -> Vec<Uuid> {
    p.args
        .get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| Uuid::parse_str(s).ok())
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// maint.alias_automaton
// ---------------------------------------------------------------------------

/// Rebuilds the gazetteer: bumps the shared generation (every process
/// rebuilds when it next looks), rebuilds this process's copy, writes the
/// ambiguity flags, and schedules the mention backfill.
pub async fn alias_automaton(env: &Env) -> Result<BuildReport> {
    state::bump_generation(env).await?;
    let report = state::rebuild_gazetteer(env).await?;
    let mut conn = bb_db::acquire(&env.pool).await?;
    queue::enqueue_singleton(
        &mut conn,
        queues::MAINT,
        kind::MAINT_MENTION_BACKFILL,
        json!({ "v": 1 }),
        priority::BACKFILL_MAX,
    )
    .await?;
    Ok(report)
}

// ---------------------------------------------------------------------------
// maint.mention_backfill
// ---------------------------------------------------------------------------

/// What a mention backfill did.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
pub struct BackfillReport {
    /// Aliases looked up.
    pub aliases: usize,
    /// Documents re-tagged.
    pub docs: usize,
    /// Mentions added.
    pub mentions: u64,
    /// A continuation job was enqueued.
    pub continued: bool,
}

/// An alias is searched for in old chunks unless it is an ambiguous single
/// word: those match too much text and are only accepted with context that
/// new documents bring anyway.
fn searchable(row: &GazetteerRow) -> bool {
    crate::mention::include_alias(&row.alias_norm)
        && (!row.ambiguous || row.alias_norm.contains(' '))
}

async fn docs_for_aliases(
    env: &Env,
    rows: &[GazetteerRow],
    docs: &mut BTreeSet<DocId>,
) -> Result<usize> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    let mut n = 0usize;
    for r in rows.iter().filter(|r| searchable(r)) {
        for (_, doc) in repo::chunks_matching_phrase(&mut conn, &r.alias_norm, PHRASE_LIMIT).await?
        {
            docs.insert(doc);
        }
        n += 1;
    }
    Ok(n)
}

async fn retag_docs(
    env: &Env,
    ctx: &JobCtx,
    docs: &BTreeSet<DocId>,
    report: &mut BackfillReport,
) -> Result<()> {
    for (i, doc) in docs.iter().enumerate() {
        if ctx.shutting_down() {
            return Err(Error::upstream("worker", "shutting down"));
        }
        let stats = retag_doc(env, *doc, true).await?;
        report.docs += 1;
        report.mentions += stats.mentions;
        if i % 20 == 19 {
            state::heartbeat(env, ctx).await;
        }
    }
    Ok(())
}

/// `maint.mention_backfill`. Arguments (all optional):
/// `entity_ids` / `doc_ids` — re-tag for exactly these (after a merge undo
/// or a split); `all: true` with an optional `cursor` — re-tag every chunked
/// document (`bb-cli pipeline retag --all`). Without arguments: find old
/// chunks that contain aliases added since the last run.
#[allow(clippy::too_many_lines)]
pub async fn mention_backfill(
    env: &Env,
    ctx: &JobCtx,
    payload: &MaintPayload,
) -> Result<BackfillReport> {
    let mut report = BackfillReport::default();
    let entity_ids = uuid_args(payload, "entity_ids");
    let doc_ids = uuid_args(payload, "doc_ids");
    let all = payload
        .args
        .get("all")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if all {
        let mut cursor: Option<DocId> = payload
            .str_arg("cursor")
            .and_then(|s| Uuid::parse_str(s).ok())
            .map(DocId);
        let mut exhausted = false;
        'walk: while report.docs < RETAG_DOCS_PER_JOB {
            let page = {
                let mut conn = bb_db::acquire(&env.pool).await?;
                repo::chunked_docs_after(&mut conn, cursor, 500).await?
            };
            if page.is_empty() {
                exhausted = true;
                break;
            }
            for doc in page {
                if ctx.shutting_down() {
                    break 'walk;
                }
                let stats = retag_doc(env, doc, true).await?;
                report.docs += 1;
                report.mentions += stats.mentions;
                cursor = Some(doc);
                if report.docs % 20 == 0 {
                    state::heartbeat(env, ctx).await;
                }
            }
        }
        if !exhausted {
            if let Some(c) = cursor {
                let mut conn = bb_db::acquire(&env.pool).await?;
                queue::enqueue_raw(
                    &mut conn,
                    NewJob {
                        queue: queues::MAINT.to_owned(),
                        kind: kind::MAINT_MENTION_BACKFILL.to_owned(),
                        payload: json!({ "v": 1, "all": true, "cursor": c }),
                        priority: ctx.priority,
                        run_at: None,
                        dedup_key: Some(format!("{}:all:{c}", kind::MAINT_MENTION_BACKFILL)),
                        max_attempts: 3,
                        trace_parent: ctx.trace_parent.clone(),
                    },
                )
                .await?;
                report.continued = true;
            }
        }
        return Ok(report);
    }

    if !entity_ids.is_empty() || !doc_ids.is_empty() {
        let mut docs: BTreeSet<DocId> = doc_ids.into_iter().map(DocId).collect();
        if !entity_ids.is_empty() {
            // The aliases may be newer than this process's gazetteer.
            state::rebuild_gazetteer(env).await?;
            let rows = {
                let mut conn = bb_db::acquire(&env.pool).await?;
                repo::aliases_of_entities(&mut conn, &entity_ids).await?
            };
            report.aliases = docs_for_aliases(env, &rows, &mut docs).await?;
        }
        retag_docs(env, ctx, &docs, &mut report).await?;
        return Ok(report);
    }

    // Watermark mode.
    let mut conn = bb_db::acquire(&env.pool).await?;
    let watermark = settings::get_state(&mut conn, KV_MENTION_WATERMARK)
        .await?
        .and_then(|v| v.as_str().and_then(|s| Uuid::parse_str(s).ok()));
    let Some(mut after) = watermark else {
        // First run: documents so far were tagged with the full gazetteer.
        let newest = repo::max_alias_id(&mut conn)
            .await?
            .unwrap_or_else(Uuid::nil);
        settings::set_state(&mut conn, KV_MENTION_WATERMARK, &json!(newest)).await?;
        return Ok(report);
    };
    drop(conn);
    // Make sure this process matches the aliases it is about to search for.
    state::gazetteer(env).await?;
    while report.aliases < BACKFILL_ALIASES_PER_RUN && !ctx.shutting_down() {
        let rows = {
            let mut conn = bb_db::acquire(&env.pool).await?;
            repo::gazetteer_page(&mut conn, after, 500).await?
        };
        let Some(last) = rows.last().map(|r| r.id) else {
            break;
        };
        let mut docs: BTreeSet<DocId> = BTreeSet::new();
        docs_for_aliases(env, &rows, &mut docs).await?;
        report.aliases += rows.len();
        retag_docs(env, ctx, &docs, &mut report).await?;
        after = last;
        let mut conn = bb_db::acquire(&env.pool).await?;
        settings::set_state(&mut conn, KV_MENTION_WATERMARK, &json!(after)).await?;
        state::heartbeat(env, ctx).await;
    }
    Ok(report)
}

// ---------------------------------------------------------------------------
// maint.embed_backfill
// ---------------------------------------------------------------------------

/// What one sweeper run did.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
pub struct SweepReport {
    /// `chunk.embed` jobs that were ready before the run.
    pub ready_jobs: i64,
    /// Jobs enqueued for pending chunks.
    pub enqueued_jobs: usize,
    /// Chunks in those jobs.
    pub enqueued_chunks: usize,
    /// Deferred chunks promoted to pending.
    pub promoted: i64,
    /// Re-embed jobs enqueued (`target = "next"`).
    pub reembed_jobs: usize,
    /// Pending chunks after the run.
    pub pending: i64,
    /// Deferred chunks after the run.
    pub deferred: i64,
}

/// The re-embed flag, when a re-embed is running: its model stamp.
pub async fn reembed_stamp(env: &Env) -> Result<Option<String>> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    let v = settings::get_state(&mut conn, KV_REEMBED).await?;
    Ok(
        v.filter(|v| v.get("active").and_then(Value::as_bool) == Some(true))
            .and_then(|v| v.get("stamp").and_then(Value::as_str).map(str::to_owned)),
    )
}

/// `maint.embed_backfill`: enqueue jobs for pending chunks without one (up
/// to `embed.max_ready_jobs` ready jobs), re-evaluate deferred chunks, top
/// up a running re-embed, and publish the backlog gauges.
#[allow(clippy::too_many_lines)]
pub async fn embed_backfill(env: &Env, ctx: &JobCtx) -> Result<SweepReport> {
    let cfg = &env.cfg.pipeline.embed;
    let batch = cfg.job_batch.clamp(1, ChunkEmbed::MAX_IDS);
    let mut report = SweepReport::default();
    let filter = state::filter_on(env).await?;
    let mut conn = bb_db::acquire(&env.pool).await?;

    // Deferred chunks first, so the ones promoted now get jobs in this run.
    let mut cursor = settings::get_state(&mut conn, KV_DEFERRED_CURSOR)
        .await?
        .and_then(|v| v.as_str().and_then(|s| Uuid::parse_str(s).ok()))
        .unwrap_or_else(Uuid::nil);
    let mut looked = 0i64;
    while looked < DEFERRED_PER_RUN && !ctx.shutting_down() {
        let page = 10_000i64;
        let (promoted, last, seen) =
            repo::promote_deferred(&mut conn, filter, cursor, page).await?;
        report.promoted += promoted;
        looked += seen;
        match last {
            Some(id) if seen >= page => cursor = id,
            _ => {
                // End of the table: start over next time.
                cursor = Uuid::nil();
                break;
            }
        }
    }
    settings::set_state(&mut conn, KV_DEFERRED_CURSOR, &json!(cursor)).await?;

    report.ready_jobs = queue::count_ready(&mut conn, kind::CHUNK_EMBED).await?;
    let mut room =
        usize::try_from((i64::from(cfg.max_ready_jobs) - report.ready_jobs).max(0)).unwrap_or(0);
    if room > 0 {
        let rows =
            repo::pending_without_job(&mut conn, i64::try_from(room * batch).unwrap_or(i64::MAX))
                .await?;
        for part in rows.chunks(batch) {
            let prio = part
                .iter()
                .map(|r| {
                    let rep = r
                        .reputation
                        .parse::<ReputationTier>()
                        .unwrap_or(ReputationTier::Unknown);
                    embed_priority(false, r.lexicon_hits, rep, false, r.in_scope_mention)
                })
                .max()
                .unwrap_or(priority::BACKFILL_MIN);
            let job = ChunkEmbed {
                v: 1,
                chunk_ids: part.iter().map(|r| ChunkId(r.id)).collect(),
                target: EmbedTarget::Current,
            };
            if queue::enqueue(&mut conn, &job, EnqueueOpts::priority(prio))
                .await?
                .is_some()
            {
                report.enqueued_jobs += 1;
                report.enqueued_chunks += part.len();
                room = room.saturating_sub(1);
            }
        }
    }

    // A running re-embed fills what room is left.
    let reembed = settings::get_state(&mut conn, KV_REEMBED).await?;
    let active = reembed
        .as_ref()
        .and_then(|v| v.get("active"))
        .and_then(Value::as_bool)
        == Some(true);
    if active {
        let stamp = env.embedder.model_stamp().to_owned();
        let wanted = reembed
            .as_ref()
            .and_then(|v| v.get("stamp"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if wanted != stamp {
            tracing::warn!(wanted, serving = %stamp, "re-embed is waiting: the embedding server does not serve the target model");
        } else if room > 0 {
            let ids = repo::reembed_candidates(
                &mut conn,
                &stamp,
                i64::try_from(room * batch).unwrap_or(i64::MAX),
            )
            .await?;
            if ids.is_empty() {
                let live = queue::count_ready(&mut conn, kind::CHUNK_EMBED).await?
                    + queue::count_running(&mut conn, queues::EMBED).await?;
                if live == 0 {
                    settings::set_state(
                        &mut conn,
                        KV_REEMBED,
                        &json!({ "active": false, "stamp": stamp, "completed": true }),
                    )
                    .await?;
                    tracing::info!(stamp = %stamp, "re-embed complete: every embedded chunk has a vector in embedding_next; swap the columns per the runbook");
                }
            }
            for part in ids.chunks(batch) {
                let job = ChunkEmbed {
                    v: 1,
                    chunk_ids: part.to_vec(),
                    target: EmbedTarget::Next,
                };
                if queue::enqueue(
                    &mut conn,
                    &job,
                    EnqueueOpts::priority(priority::VERSION_CHANGE),
                )
                .await?
                .is_some()
                {
                    report.reembed_jobs += 1;
                }
            }
        }
    }

    let (pending, deferred) = repo::backlog_counts(&mut conn).await?;
    report.pending = pending;
    report.deferred = deferred;
    metrics::gauge!("bb_embed_backlog", "status" => "pending").set(pending as f64);
    metrics::gauge!("bb_embed_backlog", "status" => "deferred").set(deferred as f64);
    if !filter && env.cfg.pipeline.embed.filter == bb_core::config::EmbedFilter::Auto {
        let estimate = repo::chunk_count_estimate(&mut conn).await?;
        if estimate >= VOLUME_WARNING_CHUNKS {
            tracing::warn!(
                chunks = estimate,
                threshold = cfg.filter_threshold,
                "chunk volume is close to the embed filter threshold"
            );
        }
    }
    Ok(report)
}

// ---------------------------------------------------------------------------
// maint.lexicon_recount
// ---------------------------------------------------------------------------

/// What a lexicon recount did.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
pub struct RecountReport {
    /// `lexicon_version` counted for.
    pub version: i32,
    /// Terms whose chunks were looked up.
    pub terms: usize,
    /// Documents recounted.
    pub docs: usize,
    /// `chunk.lexicon_hits` values changed.
    pub changed: u64,
}

/// `maint.lexicon_recount`: when `lexicon_version` changed since the last
/// run, recount the chunks that contain a changed term (found through the
/// `tsv` index). Argument `force: true` recounts for every term.
pub async fn lexicon_recount(
    env: &Env,
    ctx: &JobCtx,
    payload: &MaintPayload,
) -> Result<RecountReport> {
    let started = ctx.clock.now();
    let force = payload
        .args
        .get("force")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut conn = bb_db::acquire(&env.pool).await?;
    let version = settings::lexicon_version(&mut conn).await?;
    let mut report = RecountReport {
        version,
        ..RecountReport::default()
    };
    let last = settings::get_state(&mut conn, KV_LEXICON_RECOUNT).await?;
    let last_version = last
        .as_ref()
        .and_then(|v| v.get("version"))
        .and_then(Value::as_i64);
    if !force && last_version == Some(i64::from(version)) {
        return Ok(report);
    }
    let since: Option<OffsetDateTime> = if force {
        None
    } else {
        last.as_ref()
            .and_then(|v| v.get("at"))
            .and_then(Value::as_i64)
            .and_then(|t| OffsetDateTime::from_unix_timestamp(t).ok())
    };
    let terms = lexicon_repo::terms_changed_since(&mut conn, since).await?;
    report.terms = terms.len();
    state::invalidate_lexicon();

    let mut docs: BTreeSet<DocId> = BTreeSet::new();
    for term in &terms {
        for (_, doc) in repo::chunks_matching_phrase(&mut conn, term, PHRASE_LIMIT).await? {
            docs.insert(doc);
        }
    }
    drop(conn);
    for (i, doc) in docs.iter().enumerate() {
        if ctx.shutting_down() {
            // Nothing is recorded: the next run starts from the same point.
            return Err(Error::upstream("worker", "shutting down"));
        }
        let stats = retag_doc(env, *doc, false).await?;
        report.docs += 1;
        report.changed += stats.lexicon_changed;
        if i % 20 == 19 {
            state::heartbeat(env, ctx).await;
        }
    }
    let mut conn = bb_db::acquire(&env.pool).await?;
    settings::set_state(
        &mut conn,
        KV_LEXICON_RECOUNT,
        &json!({ "version": version, "at": started.unix_timestamp() }),
    )
    .await?;
    Ok(report)
}

// ---------------------------------------------------------------------------
// maint.boilerplate
// ---------------------------------------------------------------------------

/// What a boilerplate run did.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
pub struct BoilerplateReport {
    /// Domains examined.
    pub domains: usize,
    /// Domains with at least one boilerplate hash.
    pub domains_with_boilerplate: usize,
    /// Hashes stored.
    pub hashes: usize,
}

/// Block hashes that appear in more than [`BOILERPLATE_SHARE`] of the
/// sampled documents: `(hash, share)`, most common first, capped.
#[must_use]
pub fn boilerplate_hashes(counts: &HashMap<Vec<u8>, usize>, docs: usize) -> Vec<(Vec<u8>, f32)> {
    if docs == 0 {
        return Vec::new();
    }
    let mut out: Vec<(Vec<u8>, f32)> = counts
        .iter()
        .map(|(h, n)| (h.clone(), *n as f32 / docs as f32))
        .filter(|(_, share)| *share > BOILERPLATE_SHARE)
        .collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out.truncate(BOILERPLATE_MAX_HASHES);
    out
}

/// `maint.boilerplate`: for every domain with enough generic (HTML)
/// documents, find the blocks most of its pages share and store their
/// hashes; `doc.chunk` drops such blocks from then on.
pub async fn boilerplate(env: &Env, ctx: &JobCtx) -> Result<BoilerplateReport> {
    let mut report = BoilerplateReport::default();
    let mut after = String::new();
    loop {
        let domains = {
            let mut conn = bb_db::acquire(&env.pool).await?;
            repo::boilerplate_domains(&mut conn, BOILERPLATE_MIN_DOCS, &after, 100).await?
        };
        let Some(last) = domains.last().cloned() else {
            break;
        };
        for domain in domains {
            if ctx.shutting_down() {
                return Ok(report);
            }
            let docs = {
                let mut conn = bb_db::acquire(&env.pool).await?;
                repo::recent_docs_of_domain(&mut conn, &domain, BOILERPLATE_SAMPLE).await?
            };
            let mut counts: HashMap<Vec<u8>, usize> = HashMap::new();
            let mut html_docs = 0usize;
            for (doc_id, url) in docs {
                let bytes = match env
                    .buckets
                    .derived
                    .get(&ParsedText::object_key(doc_id))
                    .await
                {
                    Ok(b) => b,
                    Err(Error::NotFound(_)) => continue,
                    Err(e) => return Err(e),
                };
                let Ok(parsed) = ParsedText::decode(&bytes) else {
                    continue;
                };
                if !parsed.blocks.iter().any(|b| b.kind == BlockKind::RawHtml) {
                    continue;
                }
                let hashes = state::cpu(move || Ok(html_block_hashes(&parsed, &url))).await?;
                html_docs += 1;
                for h in hashes {
                    *counts.entry(h).or_insert(0) += 1;
                }
            }
            report.domains += 1;
            state::heartbeat(env, ctx).await;
            // Typed connector documents have no page furniture; only HTML domains get a set.
            let hashes = if html_docs >= usize::try_from(BOILERPLATE_MIN_DOCS).unwrap_or(20) {
                boilerplate_hashes(&counts, html_docs)
            } else {
                Vec::new()
            };
            if !hashes.is_empty() {
                report.domains_with_boilerplate += 1;
                report.hashes += hashes.len();
            }
            let mut tx = bb_db::begin(&env.pool).await?;
            repo::replace_domain_boilerplate(&mut tx, &domain, &hashes).await?;
            bb_db::commit(tx).await?;
        }
        after = last;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boilerplate_threshold() {
        let mut counts: HashMap<Vec<u8>, usize> = HashMap::new();
        counts.insert(vec![1], 19);
        counts.insert(vec![2], 12);
        counts.insert(vec![3], 13);
        let out = boilerplate_hashes(&counts, 20);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].0, vec![1]);
        assert_eq!(out[1].0, vec![3]);
        assert!(boilerplate_hashes(&counts, 0).is_empty());
    }

    #[test]
    fn searchable_aliases() {
        let row = |norm: &str, ambiguous: bool| GazetteerRow {
            id: Uuid::nil(),
            entity_id: Uuid::nil(),
            alias_norm: norm.to_owned(),
            ambiguous,
            kind: "primary".to_owned(),
            entity_kind: "band".to_owned(),
        };
        assert!(searchable(&row("darkthrone", false)));
        assert!(!searchable(&row("death", true)));
        assert!(searchable(&row("band x", true)));
        assert!(!searchable(&row("ab", false)));
    }

    #[test]
    fn uuid_arguments() {
        let id = Uuid::from_u128(5);
        let p = MaintPayload::empty().with("entity_ids", json!([id.to_string(), "x"]));
        assert_eq!(uuid_args(&p, "entity_ids"), vec![id]);
        assert!(uuid_args(&p, "doc_ids").is_empty());
    }
}
