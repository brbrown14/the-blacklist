//! Operator commands: one function per `bb-cli pipeline …` and
//! `bb-cli er …` subcommand. Each takes the environment and plain
//! arguments and returns something printable (`Debug + Serialize`).

use bb_core::ids::{ChunkId, DocId, EntityId};
use bb_core::jobs::{kind, priority, queue as queues, DocChunk, DocParse};
use bb_core::version::CHUNKER_VERSION;
use bb_core::{Error, Result};
use bb_db::queue::{self, EnqueueOpts, JobCtx, NewJob};
use bb_db::repo::chunk as repo;
use bb_db::repo::er::{
    self as er_repo, Candidate, MergeLogEntry, SplitAssignment, SplitResult, UndoReport,
};
use bb_db::repo::settings;
use bb_db::{Env, HalfVector};
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

use crate::embed::{embed_input, to_half};
use crate::er::score::{self, Decision};
use crate::maint::{self, SweepReport, KV_REEMBED};
use crate::state::BuildReport;

/// Cosine similarity expected between a stored `f16` vector and a fresh
/// embedding of the same input.
pub const EMBED_CHECK_MIN_COSINE: f64 = 0.995;

// ---------------------------------------------------------------------------
// bb-cli pipeline …
// ---------------------------------------------------------------------------

/// Result of `pipeline reparse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ReparseReport {
    /// The document.
    pub doc_id: DocId,
    /// A `doc.parse` job was enqueued (false: one is already live).
    pub enqueued: bool,
}

/// `bb-cli pipeline reparse <doc_id>`: re-enqueues `doc.parse` for a
/// document whose parsed-text artefact is missing or stale. Its chunks are
/// removed first unless the document is pinned.
pub async fn reparse(env: &Env, doc_id: DocId) -> Result<ReparseReport> {
    let mut tx = bb_db::begin(&env.pool).await?;
    if repo::doc_info(&mut tx, doc_id).await?.is_none() {
        return Err(Error::not_found(format!("document {doc_id}")));
    }
    repo::reset_doc_chunks(&mut tx, doc_id).await?;
    let job = queue::enqueue(
        &mut tx,
        &DocParse { v: 1, doc_id },
        EnqueueOpts::priority(priority::STAFF),
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(ReparseReport {
        doc_id,
        enqueued: job.is_some(),
    })
}

/// Result of `pipeline rechunk`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct RechunkReport {
    /// Documents whose chunks were deleted and that were re-enqueued.
    pub docs: u64,
    /// Chunks deleted.
    pub chunks_deleted: u64,
    /// Documents left alone because they are pinned.
    pub pinned: u64,
}

/// `bb-cli pipeline rechunk --from-version N [--limit M]`: for every
/// unpinned latest document chunked at version `from_version`, deletes its
/// chunks (mentions cascade) and enqueues `doc.chunk`.
pub async fn rechunk(env: &Env, from_version: i16, limit: Option<u64>) -> Result<RechunkReport> {
    if from_version == CHUNKER_VERSION {
        return Err(Error::invalid(format!(
            "documents at version {from_version} are already at the current chunker version"
        )));
    }
    let mut report = RechunkReport::default();
    let mut after: Option<DocId> = None;
    loop {
        let page = {
            let mut conn = bb_db::acquire(&env.pool).await?;
            repo::docs_for_rechunk(&mut conn, from_version, after, 500).await?
        };
        let Some(last) = page.last().copied() else {
            break;
        };
        for doc_id in page {
            if limit.is_some_and(|l| report.docs >= l) {
                return Ok(report);
            }
            let mut tx = bb_db::begin(&env.pool).await?;
            if let Some(n) = repo::reset_doc_chunks(&mut tx, doc_id).await? {
                queue::enqueue(
                    &mut tx,
                    &DocChunk { v: 1, doc_id },
                    EnqueueOpts::priority(priority::VERSION_CHANGE),
                )
                .await?;
                bb_db::commit(tx).await?;
                report.docs += 1;
                report.chunks_deleted += n;
            } else {
                bb_db::rollback(tx).await?;
                report.pinned += 1;
            }
        }
        after = Some(last);
    }
    Ok(report)
}

/// Result of a command that only enqueues a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct EnqueueReport {
    /// A job was enqueued (false: one is already live).
    pub enqueued: bool,
}

/// `bb-cli pipeline retag --all`: schedules a full re-tag of every chunked
/// document (after a bulk alias import).
pub async fn retag_all(env: &Env) -> Result<EnqueueReport> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    let job = queue::enqueue_raw(
        &mut conn,
        NewJob {
            queue: queues::MAINT.to_owned(),
            kind: kind::MAINT_MENTION_BACKFILL.to_owned(),
            payload: json!({ "v": 1, "all": true }),
            priority: priority::BACKFILL_MAX,
            run_at: None,
            dedup_key: Some(format!("{}:all", kind::MAINT_MENTION_BACKFILL)),
            max_attempts: 3,
            trace_parent: None,
        },
    )
    .await?;
    Ok(EnqueueReport {
        enqueued: job.is_some(),
    })
}

/// Result of `pipeline embed-status`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EmbedStatus {
    /// Chunk counts by `embed_status`.
    pub by_status: Vec<(String, i64)>,
    /// Pending chunks with lexicon hits (priority 60 and above).
    pub pending_with_lexicon_hits: i64,
    /// Other pending chunks.
    pub pending_other: i64,
    /// Ready `chunk.embed` jobs.
    pub ready_jobs: i64,
    /// Chunks embedded in the last hour.
    pub embedded_last_hour: i64,
    /// Current rate.
    pub chunks_per_second: f64,
    /// Hours until the pending backlog is empty at the current rate.
    pub eta_hours: Option<f64>,
    /// Stamp of the model being served.
    pub model_stamp: String,
    /// Stamp of a running re-embed.
    pub reembed_stamp: Option<String>,
}

/// `bb-cli pipeline embed-status`.
pub async fn embed_status(env: &Env) -> Result<EmbedStatus> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    let by_status = repo::embed_status_counts(&mut conn).await?;
    let (with_hits, other) = repo::pending_by_band(&mut conn).await?;
    let ready_jobs = queue::count_ready(&mut conn, kind::CHUNK_EMBED).await?;
    let embedded_last_hour = repo::embedded_last_hour(&mut conn).await?;
    drop(conn);
    let rate = embedded_last_hour as f64 / 3600.0;
    let pending = with_hits + other;
    Ok(EmbedStatus {
        by_status,
        pending_with_lexicon_hits: with_hits,
        pending_other: other,
        ready_jobs,
        embedded_last_hour,
        chunks_per_second: rate,
        eta_hours: (rate > 0.0).then(|| pending as f64 / rate / 3600.0),
        model_stamp: env.embedder.model_stamp().to_owned(),
        reembed_stamp: maint::reembed_stamp(env).await?,
    })
}

/// `bb-cli pipeline embed-backfill --now`: runs the sweeper in this process.
pub async fn embed_backfill_now(env: &Env) -> Result<SweepReport> {
    let ctx = JobCtx::detached(
        kind::MAINT_EMBED_BACKFILL,
        env.pool.clone(),
        env.clock.clone(),
    );
    maint::embed_backfill(env, &ctx).await
}

/// Result of `pipeline reembed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReembedReport {
    /// Stamp of the target model (the one the embedding server serves now).
    pub stamp: String,
    /// The re-embed is active after the command.
    pub active: bool,
    /// `embedding_next` values cleared.
    pub cleared: u64,
    /// Chunks sent back to `pending`.
    pub requeued: u64,
}

/// `bb-cli pipeline reembed --target next [--resume]`: starts (or resumes)
/// writing vectors of the model now being served into `embedding_next`. The
/// sweeper enqueues the `chunk.embed` jobs with `target = "next"`; the
/// column swap is a runbook step.
pub async fn reembed(env: &Env, resume: bool) -> Result<ReembedReport> {
    let stamp = env.embedder.model_stamp().to_owned();
    let mut tx = bb_db::begin(&env.pool).await?;
    let previous = settings::get_state(&mut tx, KV_REEMBED).await?;
    let same = previous
        .as_ref()
        .and_then(|v| v.get("stamp"))
        .and_then(serde_json::Value::as_str)
        == Some(stamp.as_str());
    let cleared = if resume && same {
        0
    } else {
        repo::clear_embedding_next(&mut tx).await?
    };
    settings::set_state(
        &mut tx,
        KV_REEMBED,
        &json!({ "active": true, "stamp": stamp, "started_at": env.clock.now().unix_timestamp() }),
    )
    .await?;
    queue::enqueue_singleton(
        &mut tx,
        queues::MAINT,
        kind::MAINT_EMBED_BACKFILL,
        json!({ "v": 1 }),
        priority::SCHEDULED,
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(ReembedReport {
        stamp,
        active: true,
        cleared,
        requeued: 0,
    })
}

/// `bb-cli pipeline reembed --abort`: stops a re-embed, clears
/// `embedding_next`, and sends chunks that only had a next vector back to
/// the backlog.
pub async fn reembed_abort(env: &Env) -> Result<ReembedReport> {
    let stamp = env.embedder.model_stamp().to_owned();
    let mut tx = bb_db::begin(&env.pool).await?;
    settings::set_state(
        &mut tx,
        KV_REEMBED,
        &json!({ "active": false, "stamp": stamp, "aborted": true }),
    )
    .await?;
    let cleared = repo::clear_embedding_next(&mut tx).await?;
    let requeued = repo::requeue_unembedded_done(&mut tx).await?;
    bb_db::commit(tx).await?;
    Ok(ReembedReport {
        stamp,
        active: false,
        cleared,
        requeued,
    })
}

/// Result of `pipeline embed-check`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EmbedCheckReport {
    /// Chunks sampled.
    pub sampled: usize,
    /// Chunks compared.
    pub compared: usize,
    /// Lowest cosine seen.
    pub min_cosine: Option<f64>,
    /// Mean cosine.
    pub mean_cosine: Option<f64>,
    /// Chunks below [`EMBED_CHECK_MIN_COSINE`].
    pub below_threshold: Vec<ChunkId>,
    /// No chunk was below the threshold and at least one was compared.
    pub ok: bool,
}

/// `bb-cli pipeline embed-check --sample N`: embeds a random sample again
/// and compares with the stored vectors; detects a model that changed
/// without a new stamp.
pub async fn embed_check(env: &Env, sample: usize) -> Result<EmbedCheckReport> {
    let sample = sample.clamp(1, 100_000);
    let stamp = env.embedder.model_stamp().to_owned();
    let dim = env.embedder.dim();
    let mut conn = bb_db::acquire(&env.pool).await?;
    let estimate = repo::chunk_count_estimate(&mut conn).await?.max(1);
    // Oversample three times: not every sampled row is embedded with this stamp.
    let percent = ((sample as f64 * 300.0) / estimate as f64).clamp(0.01, 100.0);
    let rows = repo::sample_embedded(
        &mut conn,
        &stamp,
        percent as f32,
        i64::try_from(sample).unwrap_or(1000),
    )
    .await?;
    let mut report = EmbedCheckReport {
        sampled: rows.len(),
        compared: 0,
        min_cosine: None,
        mean_cosine: None,
        below_threshold: Vec::new(),
        ok: false,
    };
    let mut sum = 0.0f64;
    for part in rows.chunks(env.cfg.pipeline.embed.http_batch.max(1)) {
        let inputs: Vec<String> = part
            .iter()
            .map(|r| embed_input(r.title.as_deref(), r.heading_path.as_deref(), &r.text))
            .collect();
        let vectors = env.embedder.embed(&inputs).await?;
        if vectors.len() != inputs.len() {
            return Err(Error::upstream("embed", "wrong number of vectors"));
        }
        for (row, v) in part.iter().zip(vectors) {
            let Ok(half) = to_half(v, dim) else {
                report.below_threshold.push(ChunkId(row.id));
                continue;
            };
            let Some(cos) =
                repo::cosine_to_stored(&mut conn, ChunkId(row.id), HalfVector::from(half)).await?
            else {
                continue;
            };
            report.compared += 1;
            sum += cos;
            report.min_cosine = Some(report.min_cosine.map_or(cos, |m| m.min(cos)));
            if cos < EMBED_CHECK_MIN_COSINE {
                report.below_threshold.push(ChunkId(row.id));
            }
        }
    }
    if report.compared > 0 {
        report.mean_cosine = Some(sum / report.compared as f64);
    }
    report.ok = report.compared > 0 && report.below_threshold.is_empty();
    Ok(report)
}

/// `bb-cli pipeline rebuild-automaton`: rebuilds the alias gazetteer now
/// and signals every worker to do the same.
pub async fn rebuild_automaton(env: &Env) -> Result<BuildReport> {
    maint::alias_automaton(env).await
}

// ---------------------------------------------------------------------------
// bb-cli er …
// ---------------------------------------------------------------------------

/// `bb-cli er candidates [--limit N]`: the review queue in its order.
pub async fn er_candidates(env: &Env, limit: i64) -> Result<Vec<Candidate>> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    er_repo::list_review_queue(&mut conn, limit).await
}

/// One entity of a pair, as `er show` prints it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EntityView {
    /// ID.
    pub id: EntityId,
    /// Name.
    pub name: String,
    /// Kind.
    pub kind: String,
    /// Status.
    pub status: String,
    /// Country.
    pub country: Option<String>,
    /// Active years.
    pub years: (Option<i16>, Option<i16>),
    /// Aliases.
    pub aliases: Vec<String>,
    /// `source:external_id`.
    pub external_ids: Vec<String>,
    /// Known members.
    pub members: usize,
    /// Known releases.
    pub releases: usize,
    /// Published tier 1/3/4 or an approved claim: never merged automatically.
    pub protected: bool,
}

/// Result of `er show`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PairView {
    /// First entity.
    pub a: EntityView,
    /// Second entity.
    pub b: EntityView,
    /// Point sum.
    pub s: f64,
    /// Match probability.
    pub p: f64,
    /// Features with values and points.
    pub features: serde_json::Value,
    /// `auto_merge`, `queue` or `distinct`.
    pub decision: String,
    /// Guards that would stop a merge without a person.
    pub failed_guards: Vec<String>,
    /// The stored candidate row, if any.
    pub candidate: Option<Candidate>,
    /// Merges and splits that involved either entity.
    pub history: Vec<MergeLogEntry>,
}

fn view(p: &er_repo::ErProfile) -> EntityView {
    EntityView {
        id: p.entity.id,
        name: p.entity.canonical_name.clone(),
        kind: p.entity.kind.as_str().to_owned(),
        status: p.entity.status.as_str().to_owned(),
        country: p.entity.country.clone(),
        years: (p.entity.begin_year, p.entity.end_year),
        aliases: p.aliases.iter().map(|a| a.alias.clone()).collect(),
        external_ids: p
            .external_ids
            .iter()
            .map(|x| format!("{}:{}", x.source, x.external_id))
            .collect(),
        members: p.members.len(),
        releases: p.releases.len(),
        protected: p.published_serious || p.approved_claim,
    }
}

/// `bb-cli er show <a> <b>`: both entities side by side with the score the
/// current ruleset gives the pair.
pub async fn er_show(env: &Env, a: EntityId, b: EntityId) -> Result<PairView> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    let pa = er_repo::load_profile(&mut conn, a)
        .await?
        .ok_or_else(|| Error::not_found(format!("entity {a}")))?;
    let pb = er_repo::load_profile(&mut conn, b)
        .await?
        .ok_or_else(|| Error::not_found(format!("entity {b}")))?;
    let (sa, sb) = (crate::er::side_of(&pa), crate::er::side_of(&pb));
    let name = score::name_match(&sa, &sb);
    let rarity = match name.norm() {
        Some(norm) => Some(er_repo::alias_rarity(&mut conn, pa.entity.kind, norm).await?),
        None => None,
    };
    let cross = er_repo::cross_link(&mut conn, a, b).await?;
    let scored = score::score(&sa, &sb, &name, rarity, cross);
    let decision = match score::decide(&scored, &sa, &sb, &env.cfg.pipeline.er) {
        Decision::AutoMerge => "auto_merge",
        Decision::Queue => "queue",
        Decision::Distinct => "distinct",
    };
    let candidate = er_repo::candidate_for_pair(&mut conn, a, b).await?;
    let mut history = er_repo::merge_log_for_entity(&mut conn, a, 20).await?;
    for h in er_repo::merge_log_for_entity(&mut conn, b, 20).await? {
        if !history.iter().any(|x| x.id == h.id) {
            history.push(h);
        }
    }
    Ok(PairView {
        a: view(&pa),
        b: view(&pb),
        s: scored.s,
        p: scored.p,
        features: scored.to_json(),
        decision: decision.to_owned(),
        failed_guards: score::failed_guards(&sa, &sb, None)
            .into_iter()
            .map(str::to_owned)
            .collect(),
        candidate,
        history,
    })
}

/// Result of `er merge`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MergeReport {
    /// `entity_merge_log.id`; pass it to `er undo`.
    pub merge_log_id: Uuid,
    /// The entity that survived.
    pub survivor: EntityId,
    /// The entity that was merged into it.
    pub merged: EntityId,
}

/// `bb-cli er merge <survivor> <merged> --actor staff:<id>`.
pub async fn er_merge(
    env: &Env,
    survivor: EntityId,
    merged: EntityId,
    actor: &str,
) -> Result<MergeReport> {
    let merge_log_id = crate::er::merge(env, survivor, merged, actor).await?;
    Ok(MergeReport {
        merge_log_id,
        survivor,
        merged,
    })
}

/// `bb-cli er undo <merge_log_id> --actor staff:<id>`.
pub async fn er_undo(env: &Env, merge_log_id: Uuid, actor: &str) -> Result<UndoReport> {
    crate::er::undo_merge(env, merge_log_id, actor).await
}

/// `bb-cli er split <entity> --assignment <file> --actor staff:<id>`: the
/// CLI reads the assignment (JSON) and passes it here.
pub async fn er_split(
    env: &Env,
    entity_id: EntityId,
    assignment: SplitAssignment,
    actor: &str,
) -> Result<SplitResult> {
    crate::er::split(env, entity_id, &assignment, actor).await
}

/// One line of the audit sheet.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AuditSampleRow {
    /// `auto:id` or `auto:fuzzy`, and the score band.
    pub stratum: String,
    /// The merge.
    pub merge: MergeLogEntry,
}

fn stratum(m: &MergeLogEntry) -> String {
    let reason = m.reason.as_deref().unwrap_or("auto:unknown");
    let band = match m.score {
        Some(s) if s >= 0.99 => "p>=0.99",
        Some(s) if s >= 0.95 => "0.95<=p<0.99",
        Some(_) => "p<0.95",
        None => "no score",
    };
    format!("{reason} {band}")
}

/// Deterministic pseudo-random numbers for the sample (splitmix64).
fn next_random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Draws `n` rows, stratum by stratum in turn, each stratum shuffled with
/// the seed.
#[must_use]
pub fn stratified_sample(merges: Vec<MergeLogEntry>, n: usize, seed: u64) -> Vec<AuditSampleRow> {
    let mut strata: Vec<(String, Vec<MergeLogEntry>)> = Vec::new();
    for m in merges {
        let key = stratum(&m);
        match strata.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => v.push(m),
            None => strata.push((key, vec![m])),
        }
    }
    strata.sort_by(|a, b| a.0.cmp(&b.0));
    let mut state = seed;
    for (_, v) in &mut strata {
        // Fisher-Yates.
        for i in (1..v.len()).rev() {
            let j = usize::try_from(next_random(&mut state) % (i as u64 + 1)).unwrap_or(0);
            v.swap(i, j);
        }
    }
    let mut out: Vec<AuditSampleRow> = Vec::new();
    let mut round = 0usize;
    while out.len() < n {
        let mut took = false;
        for (key, v) in &strata {
            if out.len() >= n {
                break;
            }
            if let Some(m) = v.get(round) {
                out.push(AuditSampleRow {
                    stratum: key.clone(),
                    merge: m.clone(),
                });
                took = true;
            }
        }
        if !took {
            break;
        }
        round += 1;
    }
    out
}

/// `bb-cli er audit-sample --n 200 --seed <n>`: a stratified sample of
/// automatic merges (by `auto:id` / `auto:fuzzy` and score band) for the
/// precision check. The CLI writes the rows as the review sheet.
pub async fn er_audit_sample(env: &Env, n: usize, seed: u64) -> Result<Vec<AuditSampleRow>> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    let merges = er_repo::auto_merges(&mut conn, 200_000).await?;
    Ok(stratified_sample(merges, n, seed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::OffsetDateTime;

    fn merge(n: u128, reason: &str, score: f32) -> MergeLogEntry {
        MergeLogEntry {
            id: Uuid::from_u128(n),
            op: "merge".to_owned(),
            survivor_id: Uuid::from_u128(n + 1000),
            merged_id: Uuid::from_u128(n + 2000),
            survivor_name: "a".to_owned(),
            merged_name: "b".to_owned(),
            actor: "system:er".to_owned(),
            reason: Some(reason.to_owned()),
            score: Some(score),
            at: OffsetDateTime::UNIX_EPOCH,
            undone_at: None,
        }
    }

    #[test]
    fn sample_is_stratified_and_deterministic() {
        let mut all: Vec<MergeLogEntry> = (0..50).map(|i| merge(i, "auto:id", 1.0)).collect();
        all.extend((50..60).map(|i| merge(i, "auto:fuzzy", 0.93)));
        let a = stratified_sample(all.clone(), 12, 7);
        let b = stratified_sample(all.clone(), 12, 7);
        assert_eq!(a, b);
        assert_eq!(a.len(), 12);
        assert_eq!(
            a.iter()
                .filter(|r| r.stratum.starts_with("auto:fuzzy"))
                .count(),
            6
        );
        let c = stratified_sample(all.clone(), 12, 8);
        assert_ne!(a, c);
        assert_eq!(stratified_sample(all, 500, 1).len(), 60);
    }
}
