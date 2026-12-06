//! `eval run`, `eval rescore` and `eval export-features`.
//!
//! A run calls `bb-analysis` exactly as the worker does: `run::run_once`
//! (retrieval, S1–S6, one transaction) and `lifecycle::score_once` (features,
//! scorer, rules, summary), band by band in `ref_id` order. The rows of the
//! run directory are then read back from what those calls stored
//! (`run_chunk.stage_outputs`, `claim`, `assessment`), so the files describe
//! the pipeline's own output and nothing is recomputed here.
//!
//! Known limits, stamped in `run.json` (`limits`):
//! - neighbour tiers for graph features come from the assessments in the
//!   connected database (the ones this run wrote, in `ref_id` order), not
//!   from `neighbour_tiers.json` and the same-split rule of harness.md;
//! - `per_claim.jsonl` lists every stored claim about the band (what scoring
//!   sees), not only the candidates of this run; spans S4 rejected without
//!   an alias in the sentence are not stored and so not listed;
//! - `weak_expected` is always null and `per_item.jsonl` /
//!   `per_band_oof.jsonl` are not written.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::Context as _;
use bb_analysis::chain::card::load_target;
use bb_analysis::chain::s4_subject::{self, Subject};
use bb_analysis::chain::{dropped, S4Out, SpanOut, StageOutputs};
use bb_analysis::learning::gate;
use bb_analysis::{lifecycle, retrieve, summary};
use bb_core::ids::{ChunkId, EntityId};
use bb_core::jobs::AnalysisTrigger;
use bb_db::repo::assessment::{self, Assessment};
use bb_db::repo::eval::{self as eval_repo, EvalClaim, RunChunkRow};
use bb_db::repo::{analysis, entity};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::reference::{self, Snapshot};
use super::setup::{self, ModelSet, Pinned, Plan, CHAIN_STAGES};
use super::{
    absolute, append_jsonl, config_hash, emit, eval_root, git_commit, millis, num, opt_num,
    read_json, read_jsonl, read_jsonl_optional, run_dir_of, wall_now, write_json, write_jsonl,
    RunArgs,
};
use crate::cmd::{parse_ts, Ctx};

const RUN_FILE: &str = "run.json";
const PER_BAND: &str = "per_band.jsonl";
const PER_CLAIM: &str = "per_claim.jsonl";
const PER_SPAN: &str = "per_span.jsonl";
const PER_CHUNK: &str = "per_chunk.jsonl";
const ER_FILE: &str = "er.jsonl";
/// One row per finished band: the resume marker, also for stage selections
/// that write no `per_band.jsonl`.
const PROGRESS: &str = "progress.jsonl";

/// Which part of the pipeline a run executes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stages {
    All,
    Retrieve,
    Chain,
    Score,
}

impl Stages {
    fn parse(s: &str) -> anyhow::Result<Self> {
        match s {
            "all" => Ok(Self::All),
            "retrieve" => Ok(Self::Retrieve),
            "chain" => Ok(Self::Chain),
            "score" => Ok(Self::Score),
            other => anyhow::bail!("--stages must be all, retrieve, chain or score, not {other:?}"),
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Retrieve => "retrieve",
            Self::Chain => "chain",
            Self::Score => "score",
        }
    }

    /// The chain models are needed.
    const fn extracts(self) -> bool {
        matches!(self, Self::All | Self::Chain)
    }

    /// The scorer and rules run.
    const fn scores(self) -> bool {
        matches!(self, Self::All | Self::Score)
    }

    /// Files (besides `run.json` and the progress file) this selection writes.
    fn files(self) -> &'static [&'static str] {
        match self {
            Self::All => &[PER_CHUNK, PER_SPAN, PER_CLAIM, PER_BAND],
            Self::Retrieve => &[PER_CHUNK],
            Self::Chain => &[PER_CHUNK, PER_SPAN, PER_CLAIM],
            Self::Score => &[PER_CLAIM, PER_BAND],
        }
    }
}

/// One band to process.
#[derive(Debug, Clone)]
struct BandTask {
    ref_id: String,
    split: Option<String>,
    reviewed_tier: Option<i64>,
    /// External IDs, preferred source first (empty when `entity` is known).
    ids: Vec<(String, String)>,
    /// The entity, when a stored run already resolved it.
    entity: Option<EntityId>,
    /// Chunk keys of the band's claim-level reference items.
    reference_chunks: Vec<(String, Option<String>)>,
}

/// What one band contributed to the run directory.
#[derive(Debug, Default)]
struct BandOutput {
    entity_id: Option<EntityId>,
    band: Option<Value>,
    claims: Vec<Value>,
    spans: Vec<Value>,
    chunks: Vec<Value>,
    quote_invariant_failed: u64,
    stage_ms: Map<String, Value>,
}

/// A fused candidate, in candidate order.
#[derive(Debug, Clone)]
struct ChunkCand {
    chunk_id: ChunkId,
    key: String,
    lang: String,
    retrieval_score: Option<f32>,
    rerank_score: Option<f32>,
    sources: Vec<String>,
    p_relevant: Option<f32>,
}

fn chunk_key(content_hash: &str, seq: i32) -> String {
    format!("{content_hash}:{seq}")
}

/// `per_chunk.jsonl` rows: the candidates with both ranks, then the chunks
/// of claim-level reference items that were not retrieved.
fn chunk_rows(task: &BandTask, cands: &[ChunkCand]) -> Vec<Value> {
    let mut reranked: Vec<(usize, f32)> = cands
        .iter()
        .enumerate()
        .filter_map(|(i, c)| c.rerank_score.map(|s| (i, s)))
        .collect();
    reranked.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| cands[a.0].chunk_id.cmp(&cands[b.0].chunk_id))
    });
    let rank: HashMap<usize, usize> = reranked
        .iter()
        .enumerate()
        .map(|(pos, (i, _))| (*i, pos + 1))
        .collect();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut rows = Vec::with_capacity(cands.len());
    for (i, c) in cands.iter().enumerate() {
        seen.insert(c.key.as_str());
        rows.push(json!({
            "ref_id": task.ref_id,
            "chunk_key": c.key,
            "lang": c.lang,
            "retrieval_score": opt_num(c.retrieval_score),
            "rerank_score": opt_num(c.rerank_score),
            "sources": c.sources,
            "candidate_rank": i + 1,
            "rank": rank.get(&i),
            "p_relevant": opt_num(c.p_relevant),
        }));
    }
    for (key, lang) in &task.reference_chunks {
        if seen.insert(key.as_str()) {
            rows.push(json!({
                "ref_id": task.ref_id,
                "chunk_key": key,
                "lang": lang,
                "retrieval_score": null,
                "rerank_score": null,
                "sources": [],
                "candidate_rank": null,
                "rank": null,
                "p_relevant": null,
            }));
        }
    }
    rows
}

/// The spans S2 predicted in one chunk, as `{tag, start, end}`: EVIDENCE
/// spans that survived S2's own limits, and the auxiliary spans.
fn predicted_spans(out: &StageOutputs) -> Vec<Value> {
    let mut seen: BTreeSet<(String, usize, usize)> = BTreeSet::new();
    let mut spans = Vec::new();
    let mut push = |tag: &str, start: usize, end: usize| {
        if end > start && seen.insert((tag.to_owned(), start, end)) {
            spans.push(json!({"tag": tag, "start": start, "end": end}));
        }
    };
    for s in &out.spans {
        if s.dropped.as_deref().is_some_and(|r| dropped::stage(r) == 2) {
            continue;
        }
        push(&s.label, s.start, s.end);
        for aux in [&s.speaker, &s.rel_entity, &s.date].into_iter().flatten() {
            push(&aux.label, aux.start, aux.end);
        }
    }
    for aux in &out.aux_spans {
        push(&aux.label, aux.start, aux.end);
    }
    spans
}

type SpanIndex = HashMap<(ChunkId, usize, usize), SpanOut>;

/// Candidates, span rows and the span index of one run's `run_chunk` rows.
fn read_run_chunks(ref_id: &str, rows: &[RunChunkRow]) -> (Vec<ChunkCand>, Vec<Value>, SpanIndex) {
    let mut cands = Vec::with_capacity(rows.len());
    let mut span_rows = Vec::new();
    let mut index: SpanIndex = HashMap::new();
    for row in rows {
        let key = chunk_key(&row.content_hash, row.seq);
        let parsed: Option<StageOutputs> = row
            .stage_outputs
            .as_ref()
            .and_then(|v| serde_json::from_value(v.clone()).ok());
        if let Some(out) = &parsed {
            if row.extracted && out.s2_done {
                span_rows.push(json!({"ref_id": ref_id, "chunk_key": key, "lang": row.lang, "spans": predicted_spans(out)}));
            }
            for s in &out.spans {
                index.insert((row.chunk_id, s.start, s.end), s.clone());
            }
        }
        cands.push(ChunkCand {
            chunk_id: row.chunk_id,
            key,
            lang: row.lang.clone(),
            retrieval_score: row.retrieval_score,
            rerank_score: row.rerank_score,
            sources: row.sources.clone(),
            p_relevant: parsed.as_ref().and_then(|o| o.s1.as_ref()).map(|s| s.p),
        });
    }
    (cands, span_rows, index)
}

fn cosine(a: &[f32], b: &[f32]) -> Option<f32> {
    if a.len() != b.len() || a.is_empty() {
        return None;
    }
    let dot: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum();
    let na: f64 = a
        .iter()
        .map(|x| f64::from(*x) * f64::from(*x))
        .sum::<f64>()
        .sqrt();
    let nb: f64 = b
        .iter()
        .map(|x| f64::from(*x) * f64::from(*x))
        .sum::<f64>()
        .sqrt();
    if na == 0.0 || nb == 0.0 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    Some((dot / (na * nb)) as f32)
}

fn subject_label(s4: &S4Out, theta_subject: f32) -> &'static str {
    match s4_subject::decide(s4, theta_subject) {
        Subject::Yes => "yes",
        Subject::No => "no",
        Subject::CannotTell => "cannot_tell",
    }
}

/// `per_claim.jsonl` rows for the stored claims of one band.
async fn claim_rows(
    pinned: &Pinned,
    ref_id: &str,
    claims: &[EvalClaim],
    spans: &SpanIndex,
    cited: &BTreeMap<Uuid, String>,
) -> Vec<Value> {
    let env = &pinned.env;
    let mut snapshot_ok: HashMap<String, Value> = HashMap::new();
    let mut rows = Vec::with_capacity(claims.len());
    for c in claims {
        let start = usize::try_from(c.quote_start).unwrap_or(0);
        let end = usize::try_from(c.quote_end).unwrap_or(0);
        let span = spans.get(&(c.chunk_id, start, end));
        let scores = c.verify_scores.as_ref();
        let stored = |name: &str| scores.and_then(|v| v.get(name)).and_then(Value::as_f64);
        let s4: Option<S4Out> = span.and_then(|s| s.s4).or_else(|| {
            scores
                .and_then(|v| v.get("s4"))
                .and_then(|v| serde_json::from_value(v.clone()).ok())
        });
        let s3 = span.and_then(|s| s.s3.as_ref());
        let s5 = span.and_then(|s| s.s5.as_ref());
        let s4_probs = match &s4 {
            Some(o) => {
                json!({"yes": num(o.yes), "no": num(o.no), "cannot_tell": num(o.cannot_tell)})
            }
            None => Value::Null,
        };
        let s5_probs = match (s5, stored("p_entail")) {
            (Some(o), _) => {
                json!({"entailment": num(o.entail), "neutral": num(o.neutral), "contradiction": num(o.contra)})
            }
            (None, Some(entail)) => {
                json!({"entailment": entail, "neutral": stored("p_neutral"), "contradiction": stored("p_contra")})
            }
            (None, None) => Value::Null,
        };
        let s3_type = s3
            .map(|o| o.p_type)
            .or(c.extract_confidence)
            .map_or(Value::Null, num);
        let s3_polarity = s3.map_or(Value::Null, |o| num(o.p_polarity));
        let probs =
            json!({"s3_type": s3_type, "s3_polarity": s3_polarity, "s4": s4_probs, "s5": s5_probs});
        let subject = match (&s4, c.verdict.as_deref()) {
            (Some(o), _) => Some(subject_label(o, pinned.theta_subject)),
            (None, Some("wrong_subject")) => Some("no"),
            _ => None,
        };
        let snapshot = if let Some(v) = snapshot_ok.get(&c.snapshot_key) {
            v.clone()
        } else {
            let v = match env.buckets.snapshots.head(&c.snapshot_key).await {
                Ok(meta) => Value::Bool(meta.is_some()),
                Err(e) => {
                    eprintln!(
                        "warning: {ref_id}: snapshot {} could not be checked: {e}",
                        c.snapshot_key
                    );
                    Value::Null
                }
            };
            snapshot_ok.insert(c.snapshot_key.clone(), v.clone());
            v
        };
        // The S6 faithfulness measure: cosine of the embeddings of the quote
        // and its stored translation.
        let translation_cosine = match &c.translation {
            Some(t) if !t.is_empty() => {
                match env.embedder.embed(&[c.quote.clone(), t.clone()]).await {
                    Ok(v) => v
                        .first()
                        .zip(v.get(1))
                        .and_then(|(a, b)| cosine(a, b))
                        .map_or(Value::Null, num),
                    Err(e) => {
                        eprintln!(
                            "warning: {ref_id}: translation of claim {} could not be embedded: {e}",
                            c.id
                        );
                        Value::Null
                    }
                }
            }
            _ => Value::Null,
        };
        let role = cited.get(&c.id.0);
        rows.push(json!({
            "ref_id": ref_id,
            "claim_id": c.id,
            "dedup_key": c.dedup_key,
            "claim_type": c.claim_type,
            "polarity": c.polarity,
            "content_hash": c.content_hash,
            "chunk_key": chunk_key(&c.content_hash, c.seq),
            "quote_start": c.quote_start,
            "quote_end": c.quote_end,
            "quote": c.quote,
            "lang": c.quote_lang,
            "source_url": c.url,
            "probs": probs,
            "subject": subject,
            "verdict": c.verdict,
            "usable": c.usable,
            "used_in_assessment": role.is_some(),
            "role": role,
            "model_versions": c.model_versions,
            "quote_ok": c.quote_ok,
            "snapshot_ok": snapshot,
            "translation_cosine": translation_cosine,
            "review_status": c.review_status,
            "run_id": c.run_id,
        }));
    }
    rows
}

/// The checks of the template summary: validator problems recorded at
/// scoring time, forbidden phrases of the wording contract, and whether
/// every `[c:<id>]` marker names a claim the assessment cites.
fn summary_check(a: &Assessment, cited: &BTreeMap<Uuid, String>, pinned: &Pinned) -> Value {
    let problems: Vec<Value> = a
        .rule_trace
        .get("summary_problems")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let Some(text) = a.summary.as_deref() else {
        return json!({"passed": false, "failed": problems, "forbidden_phrases": 0, "markers": 0, "markers_resolved": 0});
    };
    let plain = summary::strip_markers(text);
    let forbidden = pinned
        .env
        .wording
        .forbidden_all
        .patterns
        .iter()
        .filter(|p| summary::contains_phrase(&plain, p))
        .count();
    let markers = summary::markers(text);
    let resolved = markers
        .iter()
        .filter(|m| m.parse::<Uuid>().is_ok_and(|id| cited.contains_key(&id)))
        .count();
    json!({
        "passed": problems.is_empty() && forbidden == 0 && resolved == markers.len(),
        "failed": problems,
        "forbidden_phrases": forbidden,
        "markers": markers.len(),
        "markers_resolved": resolved,
    })
}

async fn resolve_task(pinned: &Pinned, task: &BandTask) -> anyhow::Result<EntityId> {
    let mut conn = bb_db::acquire(&pinned.env.pool).await?;
    if let Some(id) = task.entity {
        return Ok(entity::resolve(&mut conn, id).await?);
    }
    let mut found: Vec<EntityId> = Vec::new();
    for (source, id) in &task.ids {
        if let Some(e) = reference::resolve_external(&mut conn, source, id).await? {
            if !found.contains(&e) {
                found.push(e);
            }
        }
    }
    match found.as_slice() {
        [one] => Ok(*one),
        [] => anyhow::bail!("no entity in this database has any of the band's external IDs"),
        many => anyhow::bail!(
            "the band's external IDs resolve to {} different entities",
            many.len()
        ),
    }
}

/// Runs the selected stages for one band and builds its rows.
#[allow(clippy::too_many_lines)]
async fn process_band(
    pinned: &Pinned,
    task: &BandTask,
    stages: Stages,
    out: &mut BandOutput,
) -> anyhow::Result<()> {
    let env = &pinned.env;
    let started = Instant::now();
    let mut entity_id = resolve_task(pinned, task).await?;
    out.entity_id = Some(entity_id);
    let mut spans: SpanIndex = HashMap::new();

    if stages == Stages::Retrieve {
        let t = Instant::now();
        let target = {
            let mut conn = bb_db::acquire(&env.pool).await?;
            load_target(&mut conn, entity_id).await?
        };
        let found = retrieve::retrieve(env, &target.entity).await?;
        out.stage_ms.insert("retrieve".to_owned(), json!(millis(t)));
        let ids: Vec<Uuid> = found
            .candidates
            .iter()
            .map(|c| c.chunk.chunk_id.0)
            .collect();
        let keys: HashMap<ChunkId, (String, i32, String)> = {
            let mut conn = bb_db::acquire(&env.pool).await?;
            eval_repo::chunk_keys(&mut conn, &ids)
                .await?
                .into_iter()
                .map(|(id, hash, seq, lang)| (id, (hash, seq, lang)))
                .collect()
        };
        let mut cands = Vec::with_capacity(found.candidates.len());
        for c in &found.candidates {
            let (hash, seq, lang) = keys
                .get(&c.chunk.chunk_id)
                .with_context(|| format!("chunk {} has no document", c.chunk.chunk_id))?;
            cands.push(ChunkCand {
                chunk_id: c.chunk.chunk_id,
                key: chunk_key(hash, *seq),
                lang: lang.clone(),
                retrieval_score: Some(c.retrieval_score),
                rerank_score: c.rerank_score,
                sources: c.sources.clone(),
                p_relevant: None,
            });
        }
        out.chunks = chunk_rows(task, &cands);
        return Ok(());
    }

    if stages.extracts() {
        let ran = bb_analysis::run::run_once(env, entity_id, AnalysisTrigger::Staff).await?;
        entity_id = ran.entity_id;
        out.entity_id = Some(entity_id);
        let (run, rows) = {
            let mut conn = bb_db::acquire(&env.pool).await?;
            (
                analysis::get_run(&mut conn, ran.run_id).await?,
                eval_repo::run_chunks(&mut conn, ran.run_id).await?,
            )
        };
        let run = run.with_context(|| {
            format!(
                "analysis_run {} was not written (outcome {})",
                ran.run_id, ran.outcome
            )
        })?;
        for stage in ["retrieve", "chain"] {
            if let Some(ms) = run
                .stats
                .pointer(&format!("/timings_ms/{stage}"))
                .and_then(Value::as_u64)
            {
                out.stage_ms.insert(stage.to_owned(), json!(ms));
            }
        }
        out.quote_invariant_failed = run
            .stats
            .pointer("/claims/quote_invariant_failed")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let (cands, span_rows, index) = read_run_chunks(&task.ref_id, &rows);
        out.chunks = chunk_rows(task, &cands);
        out.spans = span_rows;
        spans = index;
    } else {
        // Score only: the probabilities of the stored claims come from the
        // newest finished run of the band, if there is one.
        let mut conn = bb_db::acquire(&env.pool).await?;
        if let Some(run) = analysis::last_done_run(&mut conn, entity_id).await? {
            let rows = eval_repo::run_chunks(&mut conn, run.id).await?;
            spans = read_run_chunks(&task.ref_id, &rows).2;
        }
    }

    let mut cited: BTreeMap<Uuid, String> = BTreeMap::new();
    if stages.scores() {
        let t = Instant::now();
        let scored = lifecycle::score_once(env, entity_id).await?;
        out.stage_ms.insert("score".to_owned(), json!(millis(t)));
        anyhow::ensure!(
            scored.scorer_version == pinned.scorer_version,
            "scored with {} instead of the pinned {} (scorer fallback)",
            scored.scorer_version,
            pinned.scorer_version
        );
        let assessment_id = scored
            .assessment_id
            .context("scoring returned no assessment")?;
        let (a, cited_claims) = {
            let mut conn = bb_db::acquire(&env.pool).await?;
            (
                assessment::get(&mut conn, assessment_id).await?,
                assessment::cited_claims(&mut conn, assessment_id).await?,
            )
        };
        let a = a.with_context(|| format!("assessment {assessment_id} not found"))?;
        cited = cited_claims
            .iter()
            .map(|c| (c.claim_id.0, c.role.as_str().to_owned()))
            .collect();

        let mut rule_trace = a.rule_trace.clone();
        if let Some(map) = rule_trace.as_object_mut() {
            if !map.contains_key("fired") {
                let fired: Vec<Value> = map
                    .get("rules")
                    .and_then(Value::as_array)
                    .map(|rules| {
                        rules
                            .iter()
                            .filter(|r| r.get("fired").and_then(Value::as_bool).unwrap_or(false))
                            .filter_map(|r| r.get("id").cloned())
                            .collect()
                    })
                    .unwrap_or_default();
                map.insert("fired".to_owned(), Value::Array(fired));
            }
        }
        let mut coverage = a.coverage.clone();
        if let Some(map) = coverage.as_object_mut() {
            if !map.contains_key("n_docs_checked") {
                if let Some(total) = map.get("documents_total").cloned() {
                    map.insert("n_docs_checked".to_owned(), total);
                }
            }
        }
        out.band = Some(json!({
            "ref_id": task.ref_id,
            "entity_id": entity_id,
            "split": task.split,
            "reviewed_tier": task.reviewed_tier,
            "predicted_tier": a.tier.value(),
            "model_tier": a.model_tier.as_ref().map(bb_core::Tier::value),
            "score": opt_num(a.score),
            "confidence": num(a.confidence),
            "features": a.features,
            "rule_trace": rule_trace,
            "coverage": coverage,
            "stats": Value::Null,
            "summary": a.summary,
            "summary_check": summary_check(&a, &cited, pinned),
            "weak_expected": Value::Null,
            "error": Value::Null,
            "assessment_id": a.id,
            "assessment_outcome": scored.outcome,
            "scorer_version": scored.scorer_version,
        }));
    }

    let claims = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        eval_repo::claims_of_entity(&mut conn, entity_id).await?
    };
    out.claims = claim_rows(pinned, &task.ref_id, &claims, &spans, &cited).await;
    if let Some(band) = out.band.as_mut() {
        band["stats"] = json!({"wall_ms": millis(started), "stage_ms": out.stage_ms});
    }
    Ok(())
}

fn error_band_row(
    task: &BandTask,
    entity_id: Option<EntityId>,
    error: &str,
    wall_ms: u64,
) -> Value {
    json!({
        "ref_id": task.ref_id,
        "entity_id": entity_id,
        "split": task.split,
        "reviewed_tier": task.reviewed_tier,
        "predicted_tier": null,
        "model_tier": null,
        "score": null,
        "confidence": null,
        "features": {},
        "rule_trace": {},
        "coverage": {},
        "stats": {"wall_ms": wall_ms, "stage_ms": {}},
        "summary": null,
        "summary_check": null,
        "weak_expected": null,
        "error": error,
    })
}

/// Keeps only the rows of finished bands in the files of a resumed run.
fn drop_unfinished(dir: &Path, stages: Stages, done: &BTreeSet<String>) -> anyhow::Result<()> {
    for name in stages.files() {
        let path = dir.join(name);
        if !path.is_file() {
            continue;
        }
        let rows = read_jsonl(&path)?;
        let kept: Vec<Value> = rows
            .iter()
            .filter(|r| {
                r.get("ref_id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| done.contains(id))
            })
            .cloned()
            .collect();
        if kept.len() != rows.len() {
            write_jsonl(&path, &kept)?;
        }
    }
    Ok(())
}

fn finished_bands(dir: &Path) -> anyhow::Result<(BTreeSet<String>, u64, u64)> {
    let mut done = BTreeSet::new();
    let mut errored = 0u64;
    let mut quote_invariant_failed = 0u64;
    for row in read_jsonl_optional(&dir.join(PROGRESS))? {
        if let Some(id) = row.get("ref_id").and_then(Value::as_str) {
            if done.insert(id.to_owned()) {
                if row.get("error").is_some_and(|e| !e.is_null()) {
                    errored += 1;
                }
                quote_invariant_failed += row
                    .get("quote_invariant_failed")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
            }
        }
    }
    Ok((done, errored, quote_invariant_failed))
}

/// Processes the tasks in order, appending to the run directory after every
/// band. Returns `(bands in the directory, errored bands, quote invariant
/// failures)`.
async fn process_all(
    pinned: &Pinned,
    dir: &Path,
    tasks: &[BandTask],
    stages: Stages,
) -> anyhow::Result<(usize, u64, u64)> {
    let (done, _, _) = finished_bands(dir)?;
    drop_unfinished(dir, stages, &done)?;
    for name in stages.files() {
        append_jsonl(&dir.join(name), &[])?;
    }
    let todo: Vec<&BandTask> = tasks.iter().filter(|t| !done.contains(&t.ref_id)).collect();
    eprintln!(
        "eval: {} band(s) to process, {} already finished",
        todo.len(),
        tasks.len() - todo.len()
    );
    for (i, task) in todo.iter().enumerate() {
        let started = Instant::now();
        let mut out = BandOutput::default();
        let result = process_band(pinned, task, stages, &mut out).await;
        let error = result.err().map(|e| format!("{e:#}"));
        match &error {
            None => {
                append_jsonl(&dir.join(PER_CHUNK), &out.chunks)?;
                append_jsonl(&dir.join(PER_SPAN), &out.spans)?;
                append_jsonl(&dir.join(PER_CLAIM), &out.claims)?;
                if let Some(band) = &out.band {
                    append_jsonl(&dir.join(PER_BAND), std::slice::from_ref(band))?;
                }
            }
            Some(message) => {
                eprintln!("eval: {} failed: {message}", task.ref_id);
                if stages.scores() {
                    append_jsonl(
                        &dir.join(PER_BAND),
                        &[error_band_row(
                            task,
                            out.entity_id,
                            message,
                            millis(started),
                        )],
                    )?;
                }
            }
        }
        append_jsonl(
            &dir.join(PROGRESS),
            &[json!({
                "ref_id": task.ref_id,
                "entity_id": out.entity_id,
                "error": error,
                "wall_ms": millis(started),
                "stage_ms": out.stage_ms,
                "quote_invariant_failed": out.quote_invariant_failed,
            })],
        )?;
        if (i + 1) % 25 == 0 {
            eprintln!("eval: {}/{} bands", i + 1, todo.len());
        }
    }
    // Files this stage selection does not write may have been created empty
    // by the appends above; an absent file means "not measured".
    for name in [PER_CHUNK, PER_SPAN, PER_CLAIM, PER_BAND] {
        let path = dir.join(name);
        if !stages.files().contains(&name)
            && path.is_file()
            && std::fs::metadata(&path).is_ok_and(|m| m.len() == 0)
        {
            std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        }
    }
    let (done, errored, quote_invariant_failed) = finished_bands(dir)?;
    Ok((done.len(), errored, quote_invariant_failed))
}

const LIMITS: [&str; 3] = [
    "neighbour tiers for graph features come from the assessments in the connected database, not from neighbour_tiers.json and the same-split rule",
    "per_claim.jsonl lists every stored claim about the band, not only the candidates of this run",
    "weak_expected is not derived; per_item.jsonl and per_band_oof.jsonl are not written",
];

fn default_clock(snapshot: &Snapshot) -> anyhow::Result<time::OffsetDateTime> {
    if let Some(clock) = snapshot.manifest.get("clock").and_then(Value::as_str) {
        return parse_ts(clock).context("manifest.json: clock");
    }
    let date = snapshot.name.strip_prefix('r').unwrap_or(&snapshot.name);
    parse_ts(date).with_context(|| {
        format!("no fixed clock: give --clock (or BB_EVAL_CLOCK); the snapshot name {:?} carries no date and its manifest no clock", snapshot.name)
    })
}

/// `eval run`.
#[allow(clippy::too_many_lines)]
pub async fn run(args: RunArgs, ctx: &Ctx) -> anyhow::Result<()> {
    let stages = Stages::parse(&args.stages)?;
    setup::parse_provider(&args.provider)?;
    let snapshot = Snapshot::load(&args.reference)?;
    let bands = snapshot.bands_for(&args.split)?;
    anyhow::ensure!(
        !bands.is_empty(),
        "snapshot {} has no gated band in split {:?}",
        snapshot.name,
        args.split
    );
    let tasks: Vec<BandTask> = bands
        .iter()
        .map(|b| BandTask {
            ref_id: b.ref_id.clone(),
            split: b.split.clone(),
            reviewed_tier: b.tier,
            ids: b.ids.clone(),
            entity: None,
            reference_chunks: if stages == Stages::Score {
                Vec::new()
            } else {
                snapshot
                    .claims_of(&b.ref_id)
                    .map(|c| (c.chunk_key.clone(), c.lang.clone()))
                    .collect()
            },
        })
        .collect();
    let clock = match &args.clock {
        Some(c) => parse_ts(c)?,
        None => default_clock(&snapshot)?,
    };

    // --- Run directory --------------------------------------------------------
    let (run_id, dir, previous) = if let Some(id) = &args.resume {
        let dir = run_dir_of(id)?;
        let previous = read_json(&dir.join(RUN_FILE))?;
        let run_id = previous
            .get("run_id")
            .and_then(Value::as_str)
            .unwrap_or(id)
            .to_owned();
        (run_id, dir, Some(previous))
    } else {
        let run_id = Uuid::now_v7().to_string();
        let dir = eval_root().join("runs").join(&run_id);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        (run_id, dir, None)
    };

    let pinned = setup::build(
        ctx,
        &Plan {
            models: ModelSet::parse(&args.models)?,
            provider: &args.provider,
            candidate: args.candidate.as_deref(),
            clock,
            chain: stages.extracts(),
            scorer: stages.scores(),
        },
    )
    .await?;

    let (test_serious, test_other) = snapshot.test_counts();
    let cfg = &pinned.env.cfg;
    let gate_mode = gate::gate_mode(
        test_serious,
        test_other,
        cfg.train.min_reference_serious,
        cfg.train.min_reference_other,
    );
    let mut meta = json!({
        "run_id": run_id,
        "started_at": wall_now(),
        "finished_at": null,
        "reference": snapshot.name,
        "gate_mode": gate_mode.as_str(),
        "split": args.split,
        "corpus_id": args.corpus_id,
        "provider": args.provider,
        "stages": stages.as_str(),
        "models": pinned.models,
        "candidate": pinned.candidate,
        "baseline_run_id": args.baseline,
        "git_commit": git_commit(),
        "config_hash": config_hash(cfg)?,
        "seeds": {"run": snapshot.seed().unwrap_or(0), "split": snapshot.seed(), "train": cfg.train.seed},
        "clock": bb_core::time::rfc3339(clock),
        "thresholds": pinned.thresholds,
        "counters": {"quote_invariant_failed": 0},
        "profile": cfg.profile.as_str(),
        "limits": LIMITS,
    });
    if let Some(previous) = &previous {
        for key in [
            "reference",
            "split",
            "provider",
            "stages",
            "models",
            "candidate",
            "clock",
        ] {
            anyhow::ensure!(
                previous.get(key) == meta.get(key),
                "--resume {run_id}: {key} differs from the stored run ({} then, {} now)",
                previous.get(key).unwrap_or(&Value::Null),
                meta.get(key).unwrap_or(&Value::Null)
            );
        }
        if let Some(started) = previous.get("started_at") {
            meta["started_at"] = started.clone();
        }
    }
    write_json(&dir.join(RUN_FILE), &meta)?;

    let (n_bands, errored, quote_invariant_failed) =
        process_all(&pinned, &dir, &tasks, stages).await?;

    // Entity-resolution pairs ride along with a full run (`eval er` writes
    // the same file on its own).
    if stages == Stages::All && !snapshot.pairs.is_empty() {
        let (rows, unresolved) = super::misc::er_rows(&pinned.env, &snapshot).await?;
        write_jsonl(&dir.join(ER_FILE), &rows)?;
        if unresolved > 0 {
            eprintln!("eval: {unresolved} reference pair(s) have an entity that is not in this database; they are left out of er.jsonl");
        }
    }

    meta["finished_at"] = json!(wall_now());
    meta["counters"] = json!({"quote_invariant_failed": quote_invariant_failed, "bands": n_bands, "errored_bands": errored});
    write_json(&dir.join(RUN_FILE), &meta)?;
    pinned.release().await?;
    emit(&json!({"run_id": run_id, "run_dir": absolute(&dir)}))
}

/// `eval rescore`: rules and scorer again on the stored claims of a run's
/// bands, into a new run directory.
pub async fn rescore(run: &str, scorer: Option<&str>, ctx: &Ctx) -> anyhow::Result<()> {
    let source = run_dir_of(run)?;
    let old = read_json(&source.join(RUN_FILE))?;
    let old_id = old
        .get("run_id")
        .and_then(Value::as_str)
        .unwrap_or(run)
        .to_owned();
    let band_rows = read_jsonl_optional(&source.join(PER_BAND))?;
    anyhow::ensure!(
        !band_rows.is_empty(),
        "{}: no per_band.jsonl rows to rescore (the run had no score stage)",
        source.display()
    );
    let mut tasks = Vec::with_capacity(band_rows.len());
    for row in &band_rows {
        let ref_id = row
            .get("ref_id")
            .and_then(Value::as_str)
            .context("per_band.jsonl: row without ref_id")?;
        let entity = row
            .get("entity_id")
            .and_then(Value::as_str)
            .map(str::parse::<EntityId>)
            .transpose()?
            .with_context(|| {
                format!("{ref_id}: the stored run resolved no entity; it cannot be rescored")
            })?;
        tasks.push(BandTask {
            ref_id: ref_id.to_owned(),
            split: row.get("split").and_then(Value::as_str).map(str::to_owned),
            reviewed_tier: row.get("reviewed_tier").and_then(Value::as_i64),
            ids: Vec::new(),
            entity: Some(entity),
            reference_chunks: Vec::new(),
        });
    }
    tasks.sort_by(|a, b| a.ref_id.cmp(&b.ref_id));
    let clock = old
        .get("clock")
        .and_then(Value::as_str)
        .context("run.json records no clock")?;
    let clock = parse_ts(clock)?;
    let provider = old
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or("cpu-int8")
        .to_owned();
    let mut models: Map<String, Value> = old
        .get("models")
        .and_then(Value::as_object)
        .cloned()
        .context("run.json records no models")?;
    // The chain is not loaded; only the stage stamps and the scorer matter.
    models
        .retain(|key, _| key == "scorer_version" || CHAIN_STAGES.iter().any(|r| r.as_str() == key));
    let stored_fake = models
        .values()
        .filter_map(Value::as_str)
        .any(|v| v.ends_with(bb_core::inference::fake::FAKE_SUFFIX));
    let model_set = if stored_fake {
        ModelSet::Active
    } else {
        ModelSet::Pinned(models)
    };

    let pinned = setup::build(
        ctx,
        &Plan {
            models: model_set,
            provider: &provider,
            candidate: scorer,
            clock,
            chain: false,
            scorer: true,
        },
    )
    .await?;

    let run_id = Uuid::now_v7().to_string();
    let dir = eval_root().join("runs").join(&run_id);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut meta = old.clone();
    let mut stamped = pinned.models.clone();
    if stored_fake {
        // Keep the stored stage stamps: they say which models wrote the claims.
        if let (Some(new), Some(stored)) = (
            stamped.as_object_mut(),
            old.get("models").and_then(Value::as_object),
        ) {
            for role in CHAIN_STAGES {
                if let Some(v) = stored.get(role.as_str()) {
                    new.insert(role.as_str().to_owned(), v.clone());
                }
            }
        }
    }
    meta["run_id"] = json!(run_id);
    meta["started_at"] = json!(wall_now());
    meta["finished_at"] = Value::Null;
    meta["stages"] = json!(Stages::Score.as_str());
    meta["models"] = stamped;
    meta["candidate"] = json!(pinned.candidate);
    meta["rescored_from"] = json!(old_id);
    meta["git_commit"] = json!(git_commit());
    meta["config_hash"] = json!(config_hash(&pinned.env.cfg)?);
    meta["limits"] = json!(LIMITS);
    write_json(&dir.join(RUN_FILE), &meta)?;

    // Retrieval and span output do not change when only the scorer does.
    for name in [PER_CHUNK, PER_SPAN, ER_FILE] {
        if source.join(name).is_file() {
            std::fs::copy(source.join(name), dir.join(name))
                .with_context(|| format!("copying {name}"))?;
        }
    }
    let (n_bands, errored, quote_invariant_failed) =
        process_all(&pinned, &dir, &tasks, Stages::Score).await?;
    let stored_failures = old
        .pointer("/counters/quote_invariant_failed")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    meta["finished_at"] = json!(wall_now());
    meta["counters"] = json!({"quote_invariant_failed": stored_failures + quote_invariant_failed, "bands": n_bands, "errored_bands": errored});
    write_json(&dir.join(RUN_FILE), &meta)?;
    pinned.release().await?;
    emit(&json!({"run_id": run_id, "run_dir": absolute(&dir), "rescored_from": old_id}))
}

/// `eval export-features`: the feature vectors of a stored run, one row per
/// scored band, without any reference label.
pub fn export_features(run: &str) -> anyhow::Result<()> {
    let dir = run_dir_of(run)?;
    let meta = read_json(&dir.join(RUN_FILE))?;
    let band_rows = read_jsonl_optional(&dir.join(PER_BAND))?;
    anyhow::ensure!(
        !band_rows.is_empty(),
        "{}: no per_band.jsonl rows (the run had no score stage)",
        dir.display()
    );
    let mut rows = Vec::with_capacity(band_rows.len());
    let mut skipped = 0usize;
    for row in &band_rows {
        let errored = row.get("error").is_some_and(|e| !e.is_null());
        let features = row
            .get("features")
            .filter(|f| f.as_object().is_some_and(|m| !m.is_empty()));
        match (errored, features) {
            (false, Some(features)) => rows.push(json!({
                "ref_id": row.get("ref_id"),
                "entity_id": row.get("entity_id"),
                "split": row.get("split"),
                "features": features,
            })),
            _ => skipped += 1,
        }
    }
    let path: PathBuf = dir.join("features.jsonl");
    write_jsonl(&path, &rows)?;
    emit(&json!({
        "run_id": meta.get("run_id"),
        "path": absolute(&path),
        "rows": rows.len(),
        "skipped": skipped,
        "feature_schema_version": bb_analysis::features::FEATURE_SCHEMA_VERSION,
    }))
}
