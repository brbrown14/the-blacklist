//! The `analysis.run` and `maint.quote_audit` job handlers
//! (`docs/04-analysis-engine/architecture.md`, "One run in time").
//!
//! One run: retrieval → S1 gate → S2 spans → S3 type → S4 subject → Gate 1 →
//! S5 verdict → S6 translation → one final transaction (claims, pins,
//! `chunk_relevance`, `run_chunk`, run row, follow-up jobs).
//!
//! - No database transaction is open while a model runs. Results are held in
//!   memory and written in one transaction at the end, together with the
//!   `assessment.score` job.
//! - Runs are incremental: stage results stored in `run_chunk.stage_outputs`
//!   by earlier runs are reused per stage when the stage version and the
//!   target card are unchanged.
//! - The handler is idempotent: claims are de-duplicated by content key, the
//!   run row of a failed attempt is marked `failed` and a retry writes a new
//!   one.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

use bb_core::config::Config;
use bb_core::enums::{
    ClaimPolarity, ClaimType, DatePrecision, Provider, ReviewStatus, RunStatus, StageRole, Verdict,
};
use bb_core::ids::{ChunkId, ClaimId, EntityId, RunId};
use bb_core::jobs::{
    self, AnalysisRun, AnalysisTrigger, AssessmentScore, JobOutcome, JobPayload, MaintPayload,
};
use bb_core::text::{match_form, squash_whitespace};
use bb_core::time::PartialDate;
use bb_core::version::ModelVersions;
use bb_core::{Error, Result};
use bb_db::queue::{self, EnqueueOpts, HandlerRegistry, JobCtx, JobHandler, NewJob, Periodic};
use bb_db::repo::analysis::{self, MentionSpan, NewRun, NewRunChunk, Relevance, UniverseProbe};
use bb_db::repo::claim::{self, InsertOutcome, NewClaim};
use bb_db::repo::{alias, audit, entity, settings};
use bb_db::{Conn, Env};
use serde::Serialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::chain::card::load_target;
use crate::chain::s2_spans::SpanLimits;
use crate::chain::s4_subject::Subject;
use crate::chain::{
    apply_reuse, clean_field, dates, dropped, note_margin, reuse_level, s1_relevance, s2_spans,
    s3_claim, s4_subject, s5_verify, s6_translate, ChunkState, Reuse, S1Out, S5Out, StageOutputs,
    Thresholds,
};
use crate::retrieve::{self, Retrieval};
use crate::verify;

/// Delay before a retry when the embedding or rerank server is down.
const MODEL_SERVER_RETRY: Duration = Duration::from_secs(120);
/// Delay before a retry when the stage models are not loaded.
const CHAIN_RETRY: Duration = Duration::from_mins(15);
/// Period of the nightly quote audit.
const QUOTE_AUDIT_EVERY: Duration = Duration::from_hours(24);
/// Claims per page of the quote audit.
const QUOTE_AUDIT_PAGE: i64 = 1000;
/// Most audit-log entries one quote audit writes.
const QUOTE_AUDIT_MAX_ENTRIES: u64 = 100;
/// Longest `attributed_to` / related-entity text.
const MAX_FIELD_CHARS: usize = 120;
/// `wrong_subject` claims in one run from which the entity is flagged in the
/// log for merge/split review.
const WRONG_SUBJECT_ALERT: u64 = 3;

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// What one `analysis.run` did.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunSummary {
    /// The `analysis_run` row (not written when `outcome = "skipped"`).
    pub run_id: RunId,
    /// The entity analysed (the survivor of merges).
    pub entity_id: EntityId,
    /// Trigger string.
    pub trigger: String,
    /// `done`, `short_circuit` or `skipped` (nothing new since the last run).
    pub outcome: String,
    /// Size of the candidate universe.
    pub universe: i64,
    /// Fused candidates sent to the reranker.
    pub fused: usize,
    /// Chunks kept after rerank.
    pub kept: usize,
    /// Kept chunks that passed S1.
    pub gated_in: usize,
    /// Kept chunks created after the previous run's watermark.
    pub new_chunks: usize,
    /// Claims inserted.
    pub claims_inserted: u64,
    /// Pending claims re-verified.
    pub claims_updated: u64,
    /// Candidates dropped as duplicates of stored claims.
    pub claims_deduplicated: u64,
    /// No kept chunk passed S1.
    pub short_circuit: bool,
    /// New chunks arrived during the run and another run was enqueued.
    pub requeued: bool,
    /// Wall-clock time.
    pub duration_ms: u64,
}

/// Result of a quote audit.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct QuoteAuditReport {
    /// Claims checked.
    pub checked: u64,
    /// Claims whose quote is not the byte slice of their chunk.
    pub mismatched: u64,
    /// The first mismatching claims.
    pub examples: Vec<ClaimId>,
}

/// Registers the `analysis.run` and `maint.quote_audit` handlers.
pub fn register(reg: &mut HandlerRegistry, env: &Env) -> Result<()> {
    reg.register(
        jobs::kind::ANALYSIS_RUN,
        AnalysisRunHandler { env: env.clone() },
    );
    reg.register(
        jobs::kind::MAINT_QUOTE_AUDIT,
        QuoteAuditHandler { env: env.clone() },
    );
    Ok(())
}

/// Periodic jobs of the extraction half: the nightly quote audit.
#[must_use]
pub fn periodic(_cfg: &Config) -> Vec<Periodic> {
    vec![Periodic::maint(
        jobs::kind::MAINT_QUOTE_AUDIT,
        QUOTE_AUDIT_EVERY,
    )]
}

/// Runs one analysis in the calling task (for `bb-cli analyze` and the eval
/// harness). Follow-up jobs are enqueued exactly as the handler does.
pub async fn run_once(
    env: &Env,
    entity_id: EntityId,
    trigger: AnalysisTrigger,
) -> Result<RunSummary> {
    execute(
        env,
        &AnalysisRun::new(entity_id, trigger),
        trigger.priority(),
        None,
    )
    .await
}

/// Re-slices every claim and compares it with the stored quote
/// (`bb-cli audit quotes`, `maint.quote_audit`). A mismatch is logged,
/// counted and written to the audit log; rows are not changed.
pub async fn audit_quotes(env: &Env) -> Result<QuoteAuditReport> {
    let mut report = QuoteAuditReport::default();
    let mut after: Option<ClaimId> = None;
    loop {
        let mut conn = bb_db::acquire(&env.pool).await?;
        let page = claim::quote_audit_page(&mut conn, after, QUOTE_AUDIT_PAGE).await?;
        let Some(last) = page.last() else {
            break;
        };
        after = Some(last.claim_id);
        for row in &page {
            report.checked += 1;
            if row.ok {
                continue;
            }
            report.mismatched += 1;
            metrics::counter!("bb_analysis_quote_audit_mismatch_total").increment(1);
            tracing::error!(claim_id = %row.claim_id, chunk_id = %row.chunk_id, entity_id = %row.subject_entity_id,
                "quote audit: claim.quote is not the byte slice of its chunk");
            if report.mismatched <= QUOTE_AUDIT_MAX_ENTRIES {
                report.examples.push(row.claim_id);
                let entry = audit::AuditEntry::new(
                    audit::actor::system("analysis"),
                    "quote_audit.mismatch",
                )
                .target("claim", row.claim_id)
                .payload(json!({ "chunk_id": row.chunk_id, "entity_id": row.subject_entity_id }));
                audit::append(&mut conn, &entry).await?;
            }
        }
        if i64::try_from(page.len()).unwrap_or(i64::MAX) < QUOTE_AUDIT_PAGE {
            break;
        }
    }
    tracing::info!(
        checked = report.checked,
        mismatched = report.mismatched,
        "quote audit finished"
    );
    Ok(report)
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

struct AnalysisRunHandler {
    env: Env,
}

/// Maps a run error to a job outcome (architecture.md, "Failure behaviour").
fn outcome_for(e: &Error) -> JobOutcome {
    match e {
        Error::Upstream {
            service,
            retryable: true,
            ..
        } if service.contains("embed") || service.contains("rerank") => {
            JobOutcome::retry_after(MODEL_SERVER_RETRY, e.to_string())
        }
        Error::Upstream { service, .. } if service == "chain" => {
            JobOutcome::retry_after(CHAIN_RETRY, e.to_string())
        }
        _ => JobOutcome::from_error(e),
    }
}

#[async_trait::async_trait]
impl JobHandler for AnalysisRunHandler {
    type Payload = AnalysisRun;

    async fn handle(&self, ctx: &JobCtx, payload: AnalysisRun) -> JobOutcome {
        match execute(&self.env, &payload, ctx.priority, ctx.trace_parent.clone()).await {
            Ok(summary) => {
                tracing::info!(
                    entity_id = %summary.entity_id, run_id = %summary.run_id, outcome = %summary.outcome,
                    kept = summary.kept, gated_in = summary.gated_in, inserted = summary.claims_inserted,
                    updated = summary.claims_updated, duration_ms = summary.duration_ms, "analysis.run finished"
                );
                JobOutcome::Done
            }
            Err(e) => {
                tracing::warn!(entity_id = %payload.entity_id, error = %e, "analysis.run failed");
                outcome_for(&e)
            }
        }
    }
}

struct QuoteAuditHandler {
    env: Env,
}

#[async_trait::async_trait]
impl JobHandler for QuoteAuditHandler {
    type Payload = MaintPayload;

    async fn handle(&self, _ctx: &JobCtx, _payload: MaintPayload) -> JobOutcome {
        match audit_quotes(&self.env).await {
            Ok(_) => JobOutcome::Done,
            Err(e) => JobOutcome::from_error(&e),
        }
    }
}

// ---------------------------------------------------------------------------
// Run-needed decision
// ---------------------------------------------------------------------------

/// What the previous `done` run of the entity covered.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PriorRun {
    /// Newest chunk ID it saw (`stats.watermark`).
    pub watermark: Option<ChunkId>,
    /// Universe size it saw (`stats.retrieval.universe`).
    pub universe: Option<i64>,
    /// Lexicon version it used.
    pub lexicon_version: Option<i32>,
    /// Stage versions (and `hyp`) it used.
    pub versions: ModelVersions,
}

impl PriorRun {
    fn from_run(run: &analysis::Run) -> Self {
        Self {
            watermark: run
                .stats
                .get("watermark")
                .and_then(Value::as_str)
                .and_then(|s| s.parse().ok()),
            universe: run
                .stats
                .get("retrieval")
                .and_then(|r| r.get("universe"))
                .and_then(Value::as_i64),
            lexicon_version: run.lexicon_version,
            versions: run.model_versions.clone(),
        }
    }
}

/// Whether S1–S5 or the hypothesis templates differ between two stamps (a
/// new S6 alone does not change claims).
fn extraction_versions_differ(a: &ModelVersions, b: &ModelVersions) -> bool {
    let stage_changed = a.first_changed_stage(b).is_some_and(|s| s != StageRole::S6);
    stage_changed || a.0.get("hyp") != b.0.get("hyp")
}

/// Whether a run has anything to do. Staff, version-change and new-evidence
/// runs always run; so does the first run of an entity. Otherwise a run is
/// needed when the universe, the lexicon or a stage version changed since
/// the last `done` run.
#[must_use]
pub fn run_needed(
    trigger: AnalysisTrigger,
    prior: Option<&PriorRun>,
    probe: &UniverseProbe,
    versions: &ModelVersions,
    lexicon_version: i32,
) -> bool {
    if matches!(
        trigger,
        AnalysisTrigger::Staff | AnalysisTrigger::VersionChange | AnalysisTrigger::NewEvidence
    ) {
        return true;
    }
    let Some(prior) = prior else {
        return true;
    };
    let watermark_moved = match (probe.newest_chunk_id, prior.watermark) {
        (Some(now), Some(then)) => now > then,
        (Some(_), None) => true,
        (None, _) => false,
    };
    watermark_moved
        || prior.universe != Some(probe.count)
        || prior.lexicon_version != Some(lexicon_version)
        || extraction_versions_differ(&prior.versions, versions)
}

/// De-duplication rule for a pending machine-written row: it is current when
/// it was verified with the same S4, S5 and hypothesis-template versions.
fn verified_with_current(existing: &ModelVersions, current: &ModelVersions) -> bool {
    existing.get(StageRole::S4) == current.get(StageRole::S4)
        && existing.get(StageRole::S5) == current.get(StageRole::S5)
        && existing.0.get("hyp") == current.0.get("hyp")
}

// ---------------------------------------------------------------------------
// The run
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize)]
struct Counters {
    spans: u64,
    type_none: u64,
    subject_no: u64,
    supported: u64,
    unsupported: u64,
    wrong_subject: u64,
    unclear: u64,
    inserted: u64,
    updated: u64,
    deduplicated: u64,
    quote_invariant_failed: u64,
    translated: u64,
}

/// A candidate claim held in memory until the final transaction.
#[derive(Debug, Clone)]
struct Candidate {
    ci: usize,
    si: usize,
    claim_type: ClaimType,
    polarity: ClaimPolarity,
    quote: String,
    start: usize,
    end: usize,
    verdict: Verdict,
    verify_scores: Value,
    extract_confidence: f32,
    event: Option<PartialDate>,
    attributed_to: Option<String>,
    related_text: Option<String>,
    related_entity_id: Option<EntityId>,
    fresh: bool,
    translation: Option<String>,
}

fn record_batch(stage: &'static str, provider: Option<Provider>, started: Instant) {
    let secs = started.elapsed().as_secs_f64();
    let provider = provider.map_or("cpu", |p| p.as_str());
    metrics::histogram!("bb_analysis_chain_batch_seconds", "stage" => stage, "provider" => provider).record(secs);
    metrics::histogram!("bb_analysis_run_duration_seconds", "stage" => stage).record(secs);
}

fn millis(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Chooses the run ID, bounds the run by the wall-clock budget and marks the
/// run row `failed` when it does not finish.
async fn execute(
    env: &Env,
    job: &AnalysisRun,
    priority: i16,
    trace: Option<String>,
) -> Result<RunSummary> {
    let started = Instant::now();
    let run_id = match job.run_id {
        Some(id) => {
            let mut conn = bb_db::acquire(&env.pool).await?;
            if analysis::run_exists(&mut conn, id).await? {
                RunId::new()
            } else {
                id
            }
        }
        None => RunId::new(),
    };
    let budget = Duration::from_secs(env.cfg.analysis.run_timeout_secs.max(1));
    let result = match tokio::time::timeout(
        budget,
        execute_inner(env, job, run_id, priority, trace),
    )
    .await
    {
        Ok(r) => r,
        Err(_) => Err(Error::upstream(
            "analysis",
            format!("run exceeded its budget of {} s", budget.as_secs()),
        )),
    };
    let trigger = job.trigger.as_str();
    match result {
        Ok(mut summary) => {
            summary.duration_ms = millis(started);
            metrics::counter!("bb_analysis_runs_total", "outcome" => summary.outcome.clone(), "trigger" => trigger).increment(1);
            Ok(summary)
        }
        Err(e) => {
            metrics::counter!("bb_analysis_runs_total", "outcome" => "failed", "trigger" => trigger).increment(1);
            // Best effort: the row may not exist yet, or the database may be
            // the thing that failed.
            if let Ok(mut conn) = bb_db::acquire(&env.pool).await {
                if let Err(mark) =
                    analysis::fail_run(&mut conn, run_id, &e.to_string(), env.clock.now()).await
                {
                    tracing::warn!(error = %mark, run_id = %run_id, "could not mark the run failed");
                }
            }
            Err(e)
        }
    }
}

/// Resolves a `REL_ENTITY` text: unique within two hops of the target first,
/// then unique globally by exact `alias_norm`; otherwise `None`.
async fn resolve_related(
    conn: &mut Conn,
    target: EntityId,
    text: &str,
) -> Result<Option<EntityId>> {
    let norm = squash_whitespace(&match_form(text));
    if norm.is_empty() {
        return Ok(None);
    }
    let mut ids: BTreeSet<EntityId> = BTreeSet::new();
    for a in alias::find_by_norm(conn, &norm, 20).await? {
        let id = entity::resolve(conn, a.entity()).await?;
        if id != target {
            ids.insert(id);
        }
    }
    if ids.is_empty() {
        return Ok(None);
    }
    let raw: Vec<Uuid> = ids.iter().map(|e| e.0).collect();
    let near = analysis::within_two_hops(conn, target, &raw).await?;
    Ok(match (near.len(), ids.len()) {
        (1, _) => near.first().copied(),
        (0, 1) => ids.first().copied(),
        _ => None,
    })
}

#[allow(clippy::too_many_lines)]
async fn execute_inner(
    env: &Env,
    job: &AnalysisRun,
    run_id: RunId,
    priority: i16,
    trace: Option<String>,
) -> Result<RunSummary> {
    let cfg = &env.cfg.analysis;
    let trigger = job.trigger;

    // The chain is held for the whole run so a swap cannot mix versions.
    // There is no rules-only path for extraction: without S1–S5 the job
    // retries and no claim is written.
    let chain = env.chain.current();
    let not_ready = || Error::upstream("chain", "the stage models S1-S5 are not all loaded");
    let s1 = chain.s1.as_deref().ok_or_else(not_ready)?;
    let s2 = chain.s2.as_deref().ok_or_else(not_ready)?;
    let s3 = chain.s3.as_deref().ok_or_else(not_ready)?;
    let s4 = chain.s4.as_deref().ok_or_else(not_ready)?;
    let s5 = chain.s5.as_deref().ok_or_else(not_ready)?;
    let provider = chain.provider;
    let th = Thresholds::from_chain(&chain, &env.cfg.chain.thresholds);
    let hyp = s5_verify::hypotheses_stamp();
    let mut versions = chain.versions();
    versions.set_hypotheses(hyp.clone());
    let s1_version = s1.info().version.clone();

    // --- What is there to do? ------------------------------------------------
    let (entity_id, last, probe, lexicon_version) = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        let entity_id = entity::resolve(&mut conn, job.entity_id).await?;
        let last = analysis::last_done_run(&mut conn, entity_id).await?;
        let probe =
            analysis::universe_probe(&mut conn, entity_id, cfg.retrieve.min_mention_confidence)
                .await?;
        let lexicon_version = settings::lexicon_version(&mut conn).await?;
        (entity_id, last, probe, lexicon_version)
    };
    let prior = last.as_ref().map(PriorRun::from_run);

    let mut summary = RunSummary {
        run_id,
        entity_id,
        trigger: trigger.as_str().to_owned(),
        outcome: "done".to_owned(),
        universe: probe.count,
        fused: 0,
        kept: 0,
        gated_in: 0,
        new_chunks: 0,
        claims_inserted: 0,
        claims_updated: 0,
        claims_deduplicated: 0,
        short_circuit: false,
        requeued: false,
        duration_ms: 0,
    };

    if !run_needed(trigger, prior.as_ref(), &probe, &versions, lexicon_version) {
        let mut tx = bb_db::begin(&env.pool).await?;
        entity::touch_analysed(&mut tx, entity_id, env.clock.now()).await?;
        if trigger == AnalysisTrigger::Schedule {
            // The scheduled refresh is also the backstop for scoring.
            let mut score = AssessmentScore::new(entity_id);
            score.reason = Some(trigger.as_str().to_owned());
            queue::enqueue(
                &mut tx,
                &score,
                EnqueueOpts::priority(priority).trace(trace),
            )
            .await?;
        }
        bb_db::commit(tx).await?;
        "skipped".clone_into(&mut summary.outcome);
        return Ok(summary);
    }

    // --- Run row -------------------------------------------------------------
    let now = env.clock.now();
    let target = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        let stale_before = now - Duration::from_secs(cfg.run_timeout_secs.max(1).saturating_mul(2));
        analysis::fail_stale_runs(&mut conn, entity_id, stale_before, now).await?;
        analysis::insert_run(
            &mut conn,
            &NewRun {
                id: run_id,
                entity_id,
                trigger: trigger.as_str().to_owned(),
                model_versions: versions.to_json(),
                hypotheses_version: Some(hyp.clone()),
                lexicon_version,
                pipeline_version: bb_core::PIPELINE_VERSION.to_owned(),
                embed_model: env.embedder.model_stamp().to_owned(),
                started_at: now,
            },
        )
        .await?;
        load_target(&mut conn, entity_id).await?
    };
    let card_hash = target.card.hash_hex();

    // --- Retrieval -----------------------------------------------------------
    let t_retrieve = Instant::now();
    let Retrieval {
        candidates: fused,
        kept,
        stats: mut rstats,
        ambiguous_terms,
        ..
    } = retrieve::retrieve(env, &target.entity).await?;
    let retrieve_ms = millis(t_retrieve);

    // --- Per-chunk state: cache, mentions, stored S1 -------------------------
    let t_chain = Instant::now();
    let kept_ids: Vec<Uuid> = kept.iter().map(|d| d.chunk_id.0).collect();
    let (mentions, cached, stored_s1) = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        analysis::set_run_status(&mut conn, run_id, RunStatus::Extracting).await?;
        let mentions = analysis::mentions_in_chunks(&mut conn, &kept_ids).await?;
        let cached = analysis::cached_stage_outputs(&mut conn, entity_id, &kept_ids).await?;
        let stored_s1 =
            analysis::relevance_for(&mut conn, entity_id, &s1_version, &kept_ids).await?;
        (mentions, cached, stored_s1)
    };
    let mut mentions_by_chunk: HashMap<ChunkId, Vec<MentionSpan>> = HashMap::new();
    for m in mentions {
        mentions_by_chunk.entry(m.chunk_id).or_default().push(m);
    }
    let mut cached_by_chunk: HashMap<ChunkId, StageOutputs> = HashMap::new();
    for c in cached {
        if let Ok(out) = serde_json::from_value::<StageOutputs>(c.stage_outputs) {
            cached_by_chunk.insert(c.chunk_id, out);
        }
    }
    let stored_s1: HashMap<ChunkId, f32> = stored_s1
        .into_iter()
        .map(|r| (r.chunk_id, r.p_relevant))
        .collect();
    let prior_watermark = last.as_ref().and_then(|r| r.chunk_watermark);

    let mut states: Vec<ChunkState> = Vec::with_capacity(kept.len());
    for doc in kept {
        let (reuse, mut out) = match cached_by_chunk.remove(&doc.chunk_id) {
            Some(c) => {
                let reuse = reuse_level(&c, &versions, &card_hash);
                (reuse, apply_reuse(c, reuse))
            }
            None => (Reuse::None, StageOutputs::default()),
        };
        out.ambiguous_hits = retrieve::ambiguous_hits(&doc.text, &ambiguous_terms);
        let injection_suspect = verify::injection_suspect(&doc.text);
        if injection_suspect {
            metrics::counter!("bb_analysis_injection_suspect_total").increment(1);
        }
        let is_new = prior_watermark.is_none_or(|w| doc.created_at > w);
        states.push(ChunkState {
            doc,
            out,
            reuse,
            gated_in: false,
            s1_fresh: false,
            provider,
            injection_suspect,
            is_new,
        });
    }
    let empty_mentions: Vec<MentionSpan> = Vec::new();
    let mut counters = Counters::default();

    // --- S1: relevance gate --------------------------------------------------
    let mut to_score: Vec<usize> = Vec::new();
    for (i, st) in states.iter_mut().enumerate() {
        let from_cache = st
            .out
            .s1
            .as_ref()
            .filter(|x| x.version == s1_version)
            .map(|x| x.p);
        if let Some(p) = from_cache.or_else(|| stored_s1.get(&st.doc.chunk_id).copied()) {
            st.out.s1 = Some(S1Out {
                p,
                version: s1_version.clone(),
            });
        } else {
            st.out.s1 = None;
            to_score.push(i);
        }
    }
    if !to_score.is_empty() {
        let t = Instant::now();
        let texts: Vec<&str> = to_score
            .iter()
            .map(|i| states[*i].doc.text.as_str())
            .collect();
        let ps = s1_relevance::score(s1, &target.card, &texts).await?;
        record_batch("s1", provider, t);
        for (i, p) in to_score.iter().zip(ps) {
            states[*i].out.s1 = Some(S1Out {
                p,
                version: s1_version.clone(),
            });
            states[*i].s1_fresh = true;
        }
    }
    for st in &mut states {
        let p = st.out.s1.as_ref().map_or(0.0, |x| x.p);
        st.gated_in = s1_relevance::passes(p, th.theta_1);
        st.note_margin(p - th.theta_1);
    }
    rstats.gated_in = states.iter().filter(|s| s.gated_in).count();
    rstats.new_chunks = states.iter().filter(|s| s.is_new).count();
    rstats.short_circuit = rstats.gated_in == 0;

    let mut cands: Vec<Candidate> = Vec::new();
    let mut cross_candidates: BTreeSet<EntityId> = BTreeSet::new();
    let mut unresolved_related: BTreeSet<String> = BTreeSet::new();

    if !rstats.short_circuit {
        // --- S2: spans -------------------------------------------------------
        let limits = SpanLimits {
            min_chars: cfg.chain.min_span_chars,
            max_chars: cfg.chain.max_span_chars,
            max_spans: cfg.chain.max_spans,
        };
        let todo: Vec<usize> = (0..states.len())
            .filter(|i| states[*i].gated_in && !states[*i].out.s2_done)
            .collect();
        if !todo.is_empty() {
            let t = Instant::now();
            let texts: Vec<String> = todo.iter().map(|i| states[*i].doc.text.clone()).collect();
            let tagged = s2_spans::tag(s2, &texts).await?;
            record_batch("s2", provider, t);
            for (i, raw) in todo.iter().zip(tagged) {
                let (spans, aux) = s2_spans::decode(&states[*i].doc.text, &raw, &limits);
                counters.spans += spans.iter().filter(|s| s.live()).count() as u64;
                let st = &mut states[*i];
                st.out.spans = spans;
                st.out.aux_spans = aux;
                st.out.s2_done = true;
            }
        }

        // --- S3: type and polarity -------------------------------------------
        let mut todo: Vec<(usize, usize)> = Vec::new();
        for (ci, st) in states.iter().enumerate() {
            if st.gated_in {
                todo.extend(
                    st.out
                        .spans
                        .iter()
                        .enumerate()
                        .filter(|(_, s)| s.live() && s.s3.is_none())
                        .map(|(si, _)| (ci, si)),
                );
            }
        }
        if !todo.is_empty() {
            let t = Instant::now();
            let inputs: Vec<_> = todo
                .iter()
                .map(|(ci, si)| {
                    let span = &states[*ci].out.spans[*si];
                    s3_claim::s3_input(&target.card, &states[*ci].doc, span.start, span.end)
                })
                .collect();
            let outs = s3_claim::classify(s3, &inputs).await?;
            record_batch("s3", provider, t);
            for ((ci, si), o) in todo.iter().zip(&outs) {
                let d = s3_claim::interpret(s3.info(), o, th.theta_type);
                let st = &mut states[*ci];
                note_margin(&mut st.out.min_margin, d.decision_margin);
                let span = &mut st.out.spans[*si];
                span.s3 = Some(d.out);
                if let Some(reason) = d.dropped {
                    span.dropped = Some(reason.to_owned());
                    if reason == dropped::TYPE_NONE {
                        counters.type_none += 1;
                    }
                }
            }
        }

        // --- S4: subject -----------------------------------------------------
        let mut todo: Vec<(usize, usize)> = Vec::new();
        for (ci, st) in states.iter().enumerate() {
            if st.gated_in {
                todo.extend(
                    st.out
                        .spans
                        .iter()
                        .enumerate()
                        .filter(|(_, s)| s.live() && s.s4.is_none())
                        .map(|(si, _)| (ci, si)),
                );
            }
        }
        if !todo.is_empty() {
            let t = Instant::now();
            let mut pairs: Vec<(String, String)> = Vec::with_capacity(todo.len());
            let mut marks: Vec<s4_subject::SubjectMarkers> = Vec::with_capacity(todo.len());
            for (ci, si) in &todo {
                let st = &states[*ci];
                let span = &st.out.spans[*si];
                let chunk_mentions = mentions_by_chunk
                    .get(&st.doc.chunk_id)
                    .unwrap_or(&empty_mentions);
                marks.push(s4_subject::markers(
                    &target,
                    &st.doc,
                    chunk_mentions,
                    span.start,
                    span.end,
                ));
                pairs.push(s4_subject::s4_input(
                    &target.card,
                    &st.doc,
                    span.start,
                    span.end,
                ));
            }
            let probs = s4_subject::classify(s4, &pairs).await?;
            record_batch("s4", provider, t);
            for (((ci, si), p), m) in todo.iter().zip(&probs).zip(&marks) {
                let alias_in_sentence = m.target_alias == s4_subject::AliasWhere::Sentence;
                let (out, subject, margin) =
                    s4_subject::interpret(s4.info(), p, th.theta_subject, alias_in_sentence);
                let st = &mut states[*ci];
                note_margin(&mut st.out.min_margin, margin);
                let span = &mut st.out.spans[*si];
                span.s4 = Some(out);
                if subject == Subject::No && !alias_in_sentence {
                    // About another entity: not stored for the target; the
                    // cross-reference rule applies.
                    span.dropped = Some(dropped::SUBJECT_NO.to_owned());
                    counters.subject_no += 1;
                    cross_candidates.extend(m.others_in_sentence.iter().copied());
                }
            }
        }

        // --- Gate 1 and S5 ---------------------------------------------------
        {
            let mut conn = bb_db::acquire(&env.pool).await?;
            analysis::set_run_status(&mut conn, run_id, RunStatus::Verifying).await?;
        }
        let mut todo: Vec<(usize, usize, ClaimType, ClaimPolarity)> = Vec::new();
        for (ci, st) in states.iter_mut().enumerate() {
            if !st.gated_in {
                continue;
            }
            let text = &st.doc.text;
            for (si, span) in st.out.spans.iter_mut().enumerate() {
                if !span.live() || span.s4.is_none() {
                    continue;
                }
                if let Err(v) = verify::gate1(
                    text,
                    span.start,
                    span.end,
                    cfg.chain.min_span_chars,
                    cfg.chain.max_span_chars,
                ) {
                    if v.is_invariant_failure() {
                        counters.quote_invariant_failed += 1;
                        metrics::counter!("bb_analysis_quote_invariant_failed_total").increment(1);
                        tracing::error!(chunk_id = %st.doc.chunk_id, start = span.start, end = span.end, violation = v.as_str(),
                            "quote invariant failed: a bug in span decoding; the candidate is not stored");
                        span.dropped = Some(dropped::QUOTE_INVARIANT.to_owned());
                    } else {
                        span.dropped = Some(v.as_str().to_owned());
                    }
                    continue;
                }
                let Some((claim_type, polarity)) = span.s3.as_ref().and_then(s3_claim::from_stored)
                else {
                    span.dropped = Some(dropped::TYPE_NONE.to_owned());
                    continue;
                };
                if span.s5.is_none() {
                    todo.push((ci, si, claim_type, polarity));
                }
            }
        }
        let mut fresh: HashSet<(usize, usize)> = HashSet::new();
        if !todo.is_empty() {
            let t = Instant::now();
            let pairs: Vec<(String, String)> = todo
                .iter()
                .map(|(ci, si, claim_type, polarity)| {
                    let span = &states[*ci].out.spans[*si];
                    s5_verify::s5_input(
                        &states[*ci].doc,
                        span.start,
                        span.end,
                        *claim_type,
                        *polarity,
                        &target.card.name,
                    )
                })
                .collect();
            let probs = s5_verify::classify(s5, &pairs).await?;
            record_batch("s5", provider, t);
            for ((ci, si, claim_type, polarity), p) in todo.iter().zip(&probs) {
                let (entail, neutral, contra) = s5_verify::probabilities(s5.info(), p);
                let st = &mut states[*ci];
                let subject = st.out.spans[*si]
                    .s4
                    .as_ref()
                    .map_or(Subject::CannotTell, |o| {
                        s4_subject::decide(o, th.theta_subject)
                    });
                let (v, margin) = s5_verify::verdict(subject, entail, contra, &th);
                note_margin(&mut st.out.min_margin, margin);
                st.out.spans[*si].s5 = Some(S5Out {
                    entail,
                    neutral,
                    contra,
                    hypothesis: s5_verify::hypothesis_id(*claim_type, *polarity),
                    verdict: v.as_str().to_owned(),
                });
                fresh.insert((*ci, *si));
            }
        }

        // --- Candidates ------------------------------------------------------
        for (ci, st) in states.iter().enumerate() {
            if !st.gated_in {
                continue;
            }
            let text = &st.doc.text;
            for (si, span) in st.out.spans.iter().enumerate() {
                let (Some(s3o), Some(s4o), Some(s5o)) = (&span.s3, &span.s4, &span.s5) else {
                    continue;
                };
                if !span.live() {
                    continue;
                }
                let Some((claim_type, polarity)) = s3_claim::from_stored(s3o) else {
                    continue;
                };
                let (Some(quote), Ok(verdict)) = (
                    text.get(span.start..span.end),
                    s5o.verdict.parse::<Verdict>(),
                ) else {
                    continue;
                };
                let field = |aux: &Option<crate::chain::AuxSpan>| {
                    aux.as_ref()
                        .and_then(|a| text.get(a.start..a.end))
                        .map(|s| clean_field(s, MAX_FIELD_CHARS))
                        .filter(|s| !s.is_empty())
                };
                cands.push(Candidate {
                    ci,
                    si,
                    claim_type,
                    polarity,
                    quote: quote.to_owned(),
                    start: span.start,
                    end: span.end,
                    verdict,
                    verify_scores: s5_verify::verify_scores(s5o, s4o),
                    extract_confidence: s3o.p_type.clamp(0.0, 1.0),
                    event: span
                        .date
                        .as_ref()
                        .and_then(|a| text.get(a.start..a.end))
                        .and_then(dates::parse_date),
                    attributed_to: field(&span.speaker),
                    related_text: field(&span.rel_entity),
                    related_entity_id: None,
                    fresh: fresh.contains(&(ci, si)),
                    translation: None,
                });
            }
        }
    }

    // --- Related entities, cross-references, existing claims -----------------
    let mut cross_refs: Vec<EntityId> = Vec::new();
    let mut already_stored: HashSet<String> = HashSet::new();
    if !cands.is_empty() || !cross_candidates.is_empty() {
        let mut conn = bb_db::acquire(&env.pool).await?;
        let mut resolved: BTreeMap<String, Option<EntityId>> = BTreeMap::new();
        for c in &mut cands {
            let Some(text) = c.related_text.clone() else {
                continue;
            };
            let id = if let Some(id) = resolved.get(&text) {
                *id
            } else {
                let id = resolve_related(&mut conn, entity_id, &text).await?;
                resolved.insert(text.clone(), id);
                id
            };
            c.related_entity_id = id;
            if id.is_none() {
                unresolved_related.insert(text);
            }
        }
        if !cross_candidates.is_empty() {
            let raw: Vec<Uuid> = cross_candidates.iter().map(|e| e.0).collect();
            let near = analysis::within_two_hops(&mut conn, entity_id, &raw).await?;
            // The rule asks for a unique resolution within two hops.
            if near.len() == 1 {
                cross_refs = near;
            }
        }
        let keys: Vec<String> = cands
            .iter()
            .map(|c| verify::dedup_key(entity_id, c.claim_type, states[c.ci].doc.doc_id, &c.quote))
            .collect();
        for e in claim::find_by_dedup_keys(&mut conn, &keys).await? {
            already_stored.insert(e.dedup_key);
        }
    }

    // --- S6: translation of new non-English claims ---------------------------
    if let Some(s6) = chain.s6.as_deref() {
        let t = Instant::now();
        let mut any = false;
        for c in &mut cands {
            let lang = states[c.ci].doc.lang.clone();
            let key = verify::dedup_key(entity_id, c.claim_type, states[c.ci].doc.doc_id, &c.quote);
            if already_stored.contains(&key) || !s6_translate::needs_translation(&lang) {
                continue;
            }
            any = true;
            c.translation = s6_translate::translate_faithful(
                s6,
                env.embedder.as_ref(),
                &c.quote,
                &lang,
                cfg.chain.translate_max_tokens,
                th.theta_tr,
            )
            .await?;
            if c.translation.is_some() {
                counters.translated += 1;
            }
        }
        if any {
            record_batch("s6", Some(s6.provider()), t);
        }
    }
    let chain_ms = millis(t_chain);

    // --- Final transaction ---------------------------------------------------
    let now = env.clock.now();
    let mut tx = bb_db::begin(&env.pool).await?;
    // The entity may have been merged while the run was working: claims are
    // written against the survivor and scoring is enqueued for it.
    let survivor = entity::resolve(&mut tx, entity_id).await?;
    let keys: Vec<String> = cands
        .iter()
        .map(|c| verify::dedup_key(survivor, c.claim_type, states[c.ci].doc.doc_id, &c.quote))
        .collect();
    let mut existing_by_key: HashMap<String, claim::ExistingClaim> = HashMap::new();
    for e in claim::find_by_dedup_keys(&mut tx, &keys).await? {
        existing_by_key.insert(e.dedup_key.clone(), e);
    }
    let chunk_ids: Vec<Uuid> = cands
        .iter()
        .map(|c| states[c.ci].doc.chunk_id.0)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut spans_by_chunk_type: HashMap<(ChunkId, ClaimType), Vec<(usize, usize)>> =
        HashMap::new();
    for e in claim::for_subject_chunks(&mut tx, survivor, &chunk_ids).await? {
        let span = (
            usize::try_from(e.quote_start).unwrap_or(0),
            usize::try_from(e.quote_end).unwrap_or(0),
        );
        spans_by_chunk_type
            .entry((e.chunk_id, e.claim_type))
            .or_default()
            .push(span);
    }
    let stamps = {
        let mut m = serde_json::Map::new();
        for role in [StageRole::S4, StageRole::S5] {
            if let Some(v) = versions.get(role) {
                m.insert(role.as_str().to_owned(), Value::String(v.to_owned()));
            }
        }
        m.insert("hyp".to_owned(), Value::String(hyp.clone()));
        Value::Object(m)
    };

    let mut pinned: BTreeSet<Uuid> = BTreeSet::new();
    for (c, key) in cands.iter().zip(&keys) {
        let doc = &states[c.ci].doc;
        let (chunk_id, doc_id) = (doc.chunk_id, doc.doc_id);
        let mut drop_reason: Option<&'static str> = None;

        if let Some(e) = existing_by_key.get(key) {
            let reviewed = e.review_status != ReviewStatus::Pending || e.model_versions.is_human();
            if reviewed || verified_with_current(&e.model_versions, &versions) {
                // Human decisions and current rows are never overwritten.
                if c.fresh {
                    counters.deduplicated += 1;
                    drop_reason = Some(dropped::DUPLICATE);
                }
            } else if claim::update_verification(
                &mut tx,
                e.id,
                c.verdict,
                &c.verify_scores,
                &stamps,
                now,
            )
            .await?
            {
                counters.updated += 1;
            }
        } else if verify::contained_by_existing(
            (c.start, c.end),
            spans_by_chunk_type
                .get(&(chunk_id, c.claim_type))
                .map_or(&[][..], Vec::as_slice),
        ) {
            counters.deduplicated += 1;
            drop_reason = Some(dropped::CONTAINED);
        } else {
            let (effective_date, effective_precision, effective_source) =
                dates::effective_date(c.event, doc.published_at, doc.first_seen_at);
            let new = NewClaim {
                id: ClaimId::new(),
                run_id,
                subject_entity_id: survivor,
                claim_type: c.claim_type,
                polarity: c.polarity,
                quote: c.quote.clone(),
                quote_lang: doc.lang.clone(),
                translation: c.translation.clone(),
                event_date: c.event.map(|e| e.date),
                event_precision: c.event.map_or(DatePrecision::Unknown, |e| e.precision),
                effective_date: Some(effective_date),
                effective_precision,
                effective_source,
                doc_id,
                chunk_id,
                quote_start: i32::try_from(c.start).unwrap_or(i32::MAX),
                quote_end: i32::try_from(c.end).unwrap_or(i32::MAX),
                attributed_to: c.attributed_to.clone(),
                related_entity_id: c.related_entity_id,
                extract_confidence: c.extract_confidence,
                verdict: c.verdict,
                verify_scores: c.verify_scores.clone(),
                dedup_key: key.clone(),
                model_versions: versions.to_json(),
                created_at: now,
            };
            match claim::insert(&mut tx, &new).await? {
                InsertOutcome::Inserted => {
                    counters.inserted += 1;
                    match c.verdict {
                        Verdict::Supported => counters.supported += 1,
                        Verdict::Unsupported => counters.unsupported += 1,
                        Verdict::WrongSubject => counters.wrong_subject += 1,
                        Verdict::Unclear => counters.unclear += 1,
                    }
                    pinned.insert(doc_id.0);
                    spans_by_chunk_type
                        .entry((chunk_id, c.claim_type))
                        .or_default()
                        .push((c.start, c.end));
                }
                InsertOutcome::Duplicate => {
                    counters.deduplicated += 1;
                    drop_reason = Some(dropped::DUPLICATE);
                }
                InsertOutcome::QuoteMismatch => {
                    counters.quote_invariant_failed += 1;
                    metrics::counter!("bb_analysis_quote_invariant_failed_total").increment(1);
                    tracing::error!(chunk_id = %chunk_id, start = c.start, end = c.end,
                        "quote invariant failed against the stored chunk; the claim is not stored");
                    drop_reason = Some(dropped::QUOTE_INVARIANT);
                }
            }
        }
        if let Some(reason) = drop_reason {
            if let Some(span) = states[c.ci].out.spans.get_mut(c.si) {
                span.dropped = Some(reason.to_owned());
            }
        }
    }
    let pinned: Vec<Uuid> = pinned.into_iter().collect();
    claim::pin_docs(&mut tx, &pinned).await?;

    // S1 results computed in this run.
    let fresh_s1: Vec<Relevance> = states
        .iter()
        .filter(|s| s.s1_fresh)
        .filter_map(|s| {
            s.out.s1.as_ref().map(|x| Relevance {
                chunk_id: s.doc.chunk_id,
                p_relevant: x.p,
                provider: provider.unwrap_or(Provider::Cpu),
            })
        })
        .collect();
    analysis::upsert_relevance(&mut tx, survivor, &s1_version, &fresh_s1, now).await?;

    // run_chunk: one row per fused candidate.
    let state_by_chunk: HashMap<ChunkId, usize> = states
        .iter()
        .enumerate()
        .map(|(i, s)| (s.doc.chunk_id, i))
        .collect();
    let mut rows: Vec<NewRunChunk> = Vec::with_capacity(fused.len());
    for f in &fused {
        let mut row = NewRunChunk {
            chunk_id: f.chunk.chunk_id,
            retrieval_score: Some(f.retrieval_score),
            rerank_score: f.rerank_score,
            sources: f.sources.clone(),
            extracted: false,
            gated_out: false,
            stage_outputs: None,
            provider: None,
            injection_suspect: false,
        };
        if let Some(i) = state_by_chunk.get(&f.chunk.chunk_id) {
            let st = &mut states[*i];
            st.out.versions = versions.0.clone();
            st.out.card_hash.clone_from(&card_hash);
            row.extracted = st.gated_in;
            row.gated_out = !st.gated_in;
            row.stage_outputs = Some(serde_json::to_value(&st.out)?);
            row.provider = st.provider;
            row.injection_suspect = st.injection_suspect;
        }
        rows.push(row);
    }
    analysis::insert_run_chunks(&mut tx, run_id, &rows).await?;

    // Watermark re-check: chunks that arrived during the run get their own run.
    let probe_now =
        analysis::universe_probe(&mut tx, survivor, cfg.retrieve.min_mention_confidence).await?;
    let moved =
        probe_now.newest_chunk_id != probe.newest_chunk_id || probe_now.count != probe.count;
    if moved {
        let again = AnalysisRun::new(survivor, AnalysisTrigger::NewEvidence);
        let opts =
            EnqueueOpts::priority(AnalysisTrigger::NewEvidence.priority()).trace(trace.clone());
        if queue::enqueue(&mut tx, &again, opts).await?.is_none() {
            // The typed enqueue is dropped while this very job is running
            // under the same dedup key; a second key carries the re-run.
            queue::enqueue_raw(
                &mut tx,
                NewJob {
                    queue: AnalysisRun::QUEUE.to_owned(),
                    kind: AnalysisRun::KIND.to_owned(),
                    payload: serde_json::to_value(&again)?,
                    priority: AnalysisTrigger::NewEvidence.priority(),
                    run_at: None,
                    dedup_key: Some(format!("{}:{survivor}:rerun", AnalysisRun::KIND)),
                    max_attempts: AnalysisRun::MAX_ATTEMPTS,
                    trace_parent: trace.clone(),
                },
            )
            .await?;
        }
        summary.requeued = true;
    }

    let stats = json!({
        "retrieval": serde_json::to_value(&rstats)?,
        "claims": serde_json::to_value(&counters)?,
        "watermark": probe.newest_chunk_id.map(|c| c.to_string()),
        "short_circuit": rstats.short_circuit,
        "trigger": trigger.as_str(),
        "unresolved_related": unresolved_related.iter().collect::<Vec<_>>(),
        "cross_references": cross_refs.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "watermark_moved": moved,
        "timings_ms": { "retrieve": retrieve_ms, "chain": chain_ms },
    });
    analysis::finish_run(
        &mut tx,
        run_id,
        &analysis::FinishRun {
            entity_id: survivor,
            stats,
            chunk_watermark: probe.newest_created_at,
            finished_at: now,
        },
    )
    .await?;
    entity::touch_analysed(&mut tx, survivor, now).await?;

    let score = AssessmentScore {
        v: 1,
        entity_id: survivor,
        run_id: Some(run_id),
        reason: Some(trigger.as_str().to_owned()),
    };
    queue::enqueue(
        &mut tx,
        &score,
        EnqueueOpts::priority(priority).trace(trace.clone()),
    )
    .await?;
    for other in &cross_refs {
        if *other != survivor {
            let job = AnalysisRun::new(*other, AnalysisTrigger::CrossReference);
            queue::enqueue(
                &mut tx,
                &job,
                EnqueueOpts::priority(jobs::priority::CROSS_REFERENCE).trace(trace.clone()),
            )
            .await?;
        }
    }
    bb_db::commit(tx).await?;

    // --- Metrics and summary -------------------------------------------------
    #[allow(clippy::cast_precision_loss)]
    {
        metrics::histogram!("bb_analysis_candidates", "stage" => "gated_in")
            .record(rstats.gated_in as f64);
        metrics::histogram!("bb_analysis_candidates", "stage" => "new_chunks")
            .record(rstats.new_chunks as f64);
    }
    for (stage, n) in [
        ("spans", counters.spans),
        ("type_none", counters.type_none),
        ("subject_no", counters.subject_no),
        ("supported", counters.supported),
        ("unsupported", counters.unsupported),
        ("wrong_subject", counters.wrong_subject),
        ("unclear", counters.unclear),
        ("deduplicated", counters.deduplicated),
    ] {
        if n > 0 {
            metrics::counter!("bb_analysis_claims_total", "stage" => stage).increment(n);
        }
    }
    if counters.wrong_subject >= WRONG_SUBJECT_ALERT {
        tracing::warn!(entity_id = %survivor, wrong_subject = counters.wrong_subject,
            "several wrong_subject claims in one run: the entity may need merge/split review");
    }

    summary.entity_id = survivor;
    summary.fused = rstats.fused;
    summary.kept = rstats.kept;
    summary.gated_in = rstats.gated_in;
    summary.new_chunks = rstats.new_chunks;
    summary.claims_inserted = counters.inserted;
    summary.claims_updated = counters.updated;
    summary.claims_deduplicated = counters.deduplicated;
    summary.short_circuit = rstats.short_circuit;
    summary.universe = rstats.universe;
    if rstats.short_circuit {
        "short_circuit".clone_into(&mut summary.outcome);
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn versions(s3: &str, s6: &str, hyp: &str) -> ModelVersions {
        let mut v = ModelVersions::new();
        v.set(StageRole::S1, "s1@a");
        v.set(StageRole::S2, "s2@a");
        v.set(StageRole::S3, s3);
        v.set(StageRole::S4, "s4@a");
        v.set(StageRole::S5, "s5@a");
        v.set(StageRole::S6, s6);
        v.set_hypotheses(hyp);
        v
    }

    #[test]
    fn run_needed_rules() {
        let old = ChunkId::new();
        let v = versions("s3@a", "s6@a", "hyp.in1");
        let prior = PriorRun {
            watermark: Some(old),
            universe: Some(10),
            lexicon_version: Some(3),
            versions: v.clone(),
        };
        let same = UniverseProbe {
            count: 10,
            newest_chunk_id: Some(old),
            newest_created_at: None,
        };

        // Nothing changed: a scheduled run has nothing to do.
        assert!(!run_needed(
            AnalysisTrigger::Schedule,
            Some(&prior),
            &same,
            &v,
            3
        ));
        assert!(!run_needed(
            AnalysisTrigger::PublicRequest,
            Some(&prior),
            &same,
            &v,
            3
        ));
        // Staff, version-change and new-evidence runs always run.
        assert!(run_needed(
            AnalysisTrigger::Staff,
            Some(&prior),
            &same,
            &v,
            3
        ));
        assert!(run_needed(
            AnalysisTrigger::VersionChange,
            Some(&prior),
            &same,
            &v,
            3
        ));
        assert!(run_needed(
            AnalysisTrigger::NewEvidence,
            Some(&prior),
            &same,
            &v,
            3
        ));
        // The first run always runs.
        assert!(run_needed(AnalysisTrigger::Schedule, None, &same, &v, 3));
        // A newer chunk, a changed universe size, lexicon or stage version.
        let newer = UniverseProbe {
            count: 10,
            newest_chunk_id: Some(ChunkId::new()),
            newest_created_at: None,
        };
        assert!(run_needed(
            AnalysisTrigger::Schedule,
            Some(&prior),
            &newer,
            &v,
            3
        ));
        let smaller = UniverseProbe {
            count: 9,
            newest_chunk_id: Some(old),
            newest_created_at: None,
        };
        assert!(run_needed(
            AnalysisTrigger::Schedule,
            Some(&prior),
            &smaller,
            &v,
            3
        ));
        assert!(run_needed(
            AnalysisTrigger::Schedule,
            Some(&prior),
            &same,
            &v,
            4
        ));
        assert!(run_needed(
            AnalysisTrigger::Schedule,
            Some(&prior),
            &same,
            &versions("s3@b", "s6@a", "hyp.in1"),
            3
        ));
        assert!(run_needed(
            AnalysisTrigger::Schedule,
            Some(&prior),
            &same,
            &versions("s3@a", "s6@a", "hyp.in2"),
            3
        ));
        // A new S6 alone changes no claim.
        assert!(!run_needed(
            AnalysisTrigger::Schedule,
            Some(&prior),
            &same,
            &versions("s3@a", "s6@b", "hyp.in1"),
            3
        ));
    }

    #[test]
    fn dedup_stamp_rule() {
        let current = versions("s3@a", "s6@a", "hyp.in1");
        assert!(verified_with_current(&current, &current));
        assert!(verified_with_current(
            &versions("s3@old", "s6@old", "hyp.in1"),
            &current
        ));
        assert!(!verified_with_current(
            &versions("s3@a", "s6@a", "hyp.in0"),
            &current
        ));
        let mut older_s5 = current.clone();
        older_s5.set(StageRole::S5, "s5@old");
        assert!(!verified_with_current(&older_s5, &current));
    }

    #[test]
    fn error_mapping() {
        assert!(matches!(
            outcome_for(&Error::upstream("embed", "down")),
            JobOutcome::Retry { after: Some(d), .. } if d == MODEL_SERVER_RETRY
        ));
        assert!(matches!(
            outcome_for(&Error::upstream("chain", "not loaded")),
            JobOutcome::Retry { after: Some(d), .. } if d == CHAIN_RETRY
        ));
        assert!(matches!(
            outcome_for(&Error::invalid("bad")),
            JobOutcome::Dead { .. }
        ));
    }

    #[test]
    fn periodic_lists_the_quote_audit() {
        let listed = periodic(&Config::default());
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].kind, jobs::kind::MAINT_QUOTE_AUDIT);
    }
}
