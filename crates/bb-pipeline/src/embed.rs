//! `chunk.embed`: vectors for a batch of chunks, S1 relevance for the
//! entities they mention, and the `analysis.run` triggers that follow
//! (`docs/03-processing-rag-prep/embedding-pipeline.md`).

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use bb_core::ids::{ChunkId, EntityId};
use bb_core::inference::embed::l2_normalise;
use bb_core::inference::{labels, SeqInput};
use bb_core::jobs::{priority, AnalysisRun, AnalysisTrigger, ChunkEmbed, EmbedTarget};
use bb_core::{Error, Result};
use bb_db::queue::{self, EnqueueOpts, JobCtx};
use bb_db::repo::chunk::{self as repo, EmbedRow, NewRelevance};
use bb_db::{Env, HalfVector};
use half::f16;
use uuid::Uuid;

use crate::doc::DOC_ENTITY_MIN_CONFIDENCE;
use crate::state;

/// Entities scored by S1 per chunk (the most confident mentions first).
const MAX_S1_ENTITIES_PER_CHUNK: usize = 8;

/// θ₁ when neither the calibration file nor the configuration sets it.
const DEFAULT_THETA_1: f32 = 0.5;

/// What one `chunk.embed` job did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub struct EmbedStats {
    /// Vectors stored.
    pub embedded: usize,
    /// Chunks skipped because they were already done or are gone.
    pub skipped: usize,
    /// Vectors rejected by validation.
    pub invalid: usize,
    /// `chunk_relevance` rows written.
    pub relevance: u64,
    /// `analysis.run` jobs enqueued.
    pub triggers: usize,
    /// The job stopped early because the worker is shutting down.
    pub interrupted: bool,
}

/// The text sent to the embedding model for a chunk (input format `i1`):
/// title, heading path, blank line, text. Stored chunk text never includes
/// the title or the path.
#[must_use]
pub fn embed_input(title: Option<&str>, heading_path: Option<&str>, text: &str) -> String {
    format!(
        "{}\n{}\n\n{}",
        title.unwrap_or("").trim(),
        heading_path.unwrap_or("").trim(),
        text
    )
}

/// Validates and converts a vector: right dimension, finite, non-zero;
/// L2-normalised; stored as `f16`.
pub fn to_half(mut v: Vec<f32>, dim: usize) -> std::result::Result<Vec<f16>, &'static str> {
    if v.len() != dim {
        return Err("wrong dimension");
    }
    if v.iter().any(|x| !x.is_finite()) {
        return Err("not finite");
    }
    if !l2_normalise(&mut v) {
        return Err("zero norm");
    }
    Ok(v.into_iter().map(f16::from_f32).collect())
}

fn needs_embedding(row: &EmbedRow, target: EmbedTarget, stamp: &str) -> bool {
    match target {
        EmbedTarget::Current => {
            row.embed_status == "pending"
                || (row.embed_status == "done" && row.embed_model.as_deref() != Some(stamp))
        }
        EmbedTarget::Next => {
            row.embed_status != "deferred" && row.embed_model_next.as_deref() != Some(stamp)
        }
    }
}

struct S1Result {
    rows: Vec<NewRelevance>,
    triggers: BTreeSet<EntityId>,
}

/// S1 for the newly embedded chunks, or the pre-chain rule when no S1 model
/// is active.
async fn relevance(env: &Env, embedded: &[&EmbedRow]) -> Result<S1Result> {
    let mut out = S1Result {
        rows: Vec::new(),
        triggers: BTreeSet::new(),
    };
    if embedded.is_empty() {
        return Ok(out);
    }
    let ids: Vec<ChunkId> = embedded.iter().map(|r| ChunkId(r.id)).collect();
    let mut conn = bb_db::acquire(&env.pool).await?;
    let min_conf = env
        .cfg
        .pipeline
        .embed
        .s1_min_mention_confidence
        .max(DOC_ENTITY_MIN_CONFIDENCE);
    let mentions = repo::mentions_for_s1(&mut conn, &ids, min_conf).await?;
    let chain = env.chain.current();

    let Some(s1) = chain.s1.as_ref() else {
        // Pre-chain rule: lexicon hits or an `about` document trigger analysis.
        let hits: HashMap<Uuid, i16> = embedded.iter().map(|r| (r.id, r.lexicon_hits)).collect();
        for (chunk, entity, _) in &mentions {
            if hits.get(chunk).copied().unwrap_or(0) > 0 {
                out.triggers.insert(EntityId(*entity));
            }
        }
        for (_, entity) in repo::about_entities_for_chunks(&mut conn, &ids).await? {
            out.triggers.insert(EntityId(entity));
        }
        return Ok(out);
    };

    // Rows come ordered by chunk, most confident mention first.
    let mut pairs: Vec<(Uuid, Uuid)> = Vec::new();
    let mut per_chunk: HashMap<Uuid, usize> = HashMap::new();
    for (chunk, entity, _) in &mentions {
        let n = per_chunk.entry(*chunk).or_insert(0);
        if *n < MAX_S1_ENTITIES_PER_CHUNK {
            *n += 1;
            pairs.push((*chunk, *entity));
        }
    }
    if pairs.is_empty() {
        return Ok(out);
    }
    let texts: HashMap<Uuid, &str> = embedded.iter().map(|r| (r.id, r.text.as_str())).collect();
    let mut cards: HashMap<Uuid, String> = HashMap::new();
    for (_, entity) in &pairs {
        if !cards.contains_key(entity) {
            let card = bb_db::repo::card::load_card(&mut conn, EntityId(*entity)).await?;
            cards.insert(*entity, card.text);
        }
    }
    drop(conn);

    let info = s1.info();
    let relevant = info.calibration.label_index(0, "relevant").unwrap_or(1);
    let theta = info.calibration.threshold(
        labels::theta::S1,
        &env.cfg.chain.thresholds,
        DEFAULT_THETA_1,
    );
    let version = info.version.clone();
    let provider = info.provider.as_str().to_owned();
    for part in pairs.chunks(env.cfg.chain.batch_size.max(1)) {
        let inputs: Vec<SeqInput> = part
            .iter()
            .map(|(chunk, entity)| {
                SeqInput::pair(
                    cards.get(entity).cloned().unwrap_or_default(),
                    texts.get(chunk).copied().unwrap_or_default(),
                )
            })
            .collect();
        let outputs = s1.classify(&inputs).await?;
        if outputs.len() != inputs.len() {
            return Err(Error::internal(
                "S1 returned a different number of outputs than inputs",
            ));
        }
        for ((chunk, entity), o) in part.iter().zip(outputs.iter()) {
            let p = o.p(0, relevant);
            out.rows.push(NewRelevance {
                chunk_id: ChunkId(*chunk),
                entity_id: EntityId(*entity),
                s1_version: version.clone(),
                p_relevant: p,
                provider: provider.clone(),
            });
            if p >= theta {
                out.triggers.insert(EntityId(*entity));
            }
        }
    }
    Ok(out)
}

/// Runs one `chunk.embed` job.
#[allow(clippy::too_many_lines)]
pub async fn run(env: &Env, ctx: &JobCtx, job: &ChunkEmbed) -> Result<EmbedStats> {
    let cfg = &env.cfg.pipeline.embed;
    let stamp = env.embedder.model_stamp().to_owned();
    let dim = env.embedder.dim();
    if dim != env.cfg.inference.embed_dim {
        return Err(Error::upstream_fatal(
            "embed",
            format!(
                "embedder dimension {dim} does not match inference.embed_dim {}",
                env.cfg.inference.embed_dim
            ),
        ));
    }
    let mut stats = EmbedStats::default();
    let mut rows = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        repo::embed_rows(&mut conn, &job.chunk_ids).await?
    };
    let total = rows.len();
    rows.retain(|r| needs_embedding(r, job.target, &stamp));
    stats.skipped = job.chunk_ids.len().saturating_sub(total) + (total - rows.len());
    // Similar lengths in one request waste the least padding.
    rows.sort_by_key(|r| r.token_count);

    let mut vectors: Vec<(usize, Vec<f16>)> = Vec::with_capacity(rows.len());
    let mut failures: Vec<(usize, &'static str)> = Vec::new();
    let yields = ctx.priority < priority::NO_YIELD_FLOOR;
    let started = std::time::Instant::now();
    let mut offset = 0usize;
    for part in rows.chunks(cfg.http_batch.max(1)) {
        if ctx.shutting_down() {
            stats.interrupted = true;
            break;
        }
        if yields {
            let waited = env
                .cpu_gate
                .wait_clear(Duration::from_secs(cfg.gate_wait_secs))
                .await;
            metrics::histogram!("bb_embed_gate_wait_seconds").record(waited.as_secs_f64());
        }
        state::heartbeat(env, ctx).await;
        let inputs: Vec<String> = part
            .iter()
            .map(|r| embed_input(r.title.as_deref(), r.heading_path.as_deref(), &r.text))
            .collect();
        let result = env.embedder.embed(&inputs).await?;
        if result.len() != inputs.len() {
            return Err(Error::upstream(
                "embed",
                format!("{} vectors for {} inputs", result.len(), inputs.len()),
            ));
        }
        for (k, v) in result.into_iter().enumerate() {
            match to_half(v, dim) {
                Ok(h) => vectors.push((offset + k, h)),
                Err(reason) => failures.push((offset + k, reason)),
            }
        }
        offset += part.len();
    }

    // S1 only for chunks that enter the index now.
    let s1 = if job.target == EmbedTarget::Current {
        let embedded: Vec<&EmbedRow> = vectors
            .iter()
            .filter_map(|(i, _)| rows.get(*i))
            .filter(|r| r.embed_status == "pending")
            .collect();
        relevance(env, &embedded).await?
    } else {
        S1Result {
            rows: Vec::new(),
            triggers: BTreeSet::new(),
        }
    };

    let now = ctx.clock.now();
    let mut tx = bb_db::begin(&env.pool).await?;
    for (i, v) in vectors {
        let Some(row) = rows.get(i) else { continue };
        let id = ChunkId(row.id);
        let hv = HalfVector::from(v);
        let stored = match job.target {
            EmbedTarget::Current => repo::store_embedding(&mut tx, id, hv, &stamp).await?,
            EmbedTarget::Next => repo::store_embedding_next(&mut tx, id, hv, &stamp).await?,
        };
        if stored {
            stats.embedded += 1;
        } else {
            stats.skipped += 1;
        }
    }
    for (i, reason) in &failures {
        if let Some(row) = rows.get(*i) {
            let deferred = repo::record_embed_failure(&mut tx, ChunkId(row.id), reason).await?;
            tracing::warn!(chunk = %row.id, reason, deferred, "embedding rejected by validation");
            stats.invalid += 1;
        }
    }
    stats.relevance = repo::insert_relevance(&mut tx, &s1.rows, now).await?;
    let debounce = Duration::from_secs(env.cfg.pipeline.trigger.debounce_secs);
    for entity in &s1.triggers {
        let opts = EnqueueOpts::priority(priority::NEW_EVIDENCE)
            .at(now + debounce)
            .trace(ctx.trace_parent.clone());
        if queue::enqueue(
            &mut tx,
            &AnalysisRun::new(*entity, AnalysisTrigger::NewEvidence),
            opts,
        )
        .await?
        .is_some()
        {
            stats.triggers += 1;
        }
    }
    bb_db::commit(tx).await?;

    metrics::counter!("bb_embed_chunks_total").increment(stats.embedded as u64);
    let secs = started.elapsed().as_secs_f64();
    if stats.embedded > 0 && secs > 0.0 {
        metrics::gauge!("bb_embed_chunks_per_second").set(stats.embedded as f64 / secs);
    }
    if stats.invalid > 0 {
        metrics::counter!("bb_embed_invalid_total").increment(stats.invalid as u64);
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_format_i1() {
        assert_eq!(
            embed_input(Some("Band"), Some("History > 1994"), "Text."),
            "Band\nHistory > 1994\n\nText."
        );
        assert_eq!(embed_input(None, None, "Text."), "\n\n\nText.");
    }

    #[test]
    fn vectors_are_validated_and_normalised() {
        let v = to_half(vec![3.0, 4.0], 2).unwrap_or_default();
        assert!((v[0].to_f32() - 0.6).abs() < 1e-3);
        assert!((v[1].to_f32() - 0.8).abs() < 1e-3);
        assert_eq!(to_half(vec![1.0], 2), Err("wrong dimension"));
        assert_eq!(to_half(vec![f32::NAN, 1.0], 2), Err("not finite"));
        assert_eq!(to_half(vec![0.0, 0.0], 2), Err("zero norm"));
    }

    #[test]
    fn skip_rules() {
        let row = |status: &str, model: Option<&str>, next: Option<&str>| EmbedRow {
            id: Uuid::nil(),
            doc_id: Uuid::nil(),
            text: String::new(),
            heading_path: None,
            token_count: 1,
            lexicon_hits: 0,
            embed_status: status.to_owned(),
            embed_model: model.map(str::to_owned),
            embed_model_next: next.map(str::to_owned),
            title: None,
        };
        assert!(needs_embedding(
            &row("pending", None, None),
            EmbedTarget::Current,
            "m"
        ));
        assert!(!needs_embedding(
            &row("done", Some("m"), None),
            EmbedTarget::Current,
            "m"
        ));
        assert!(needs_embedding(
            &row("done", Some("old"), None),
            EmbedTarget::Current,
            "m"
        ));
        assert!(!needs_embedding(
            &row("deferred", None, None),
            EmbedTarget::Current,
            "m"
        ));
        assert!(needs_embedding(
            &row("done", Some("old"), None),
            EmbedTarget::Next,
            "m"
        ));
        assert!(!needs_embedding(
            &row("done", Some("old"), Some("m")),
            EmbedTarget::Next,
            "m"
        ));
    }
}
