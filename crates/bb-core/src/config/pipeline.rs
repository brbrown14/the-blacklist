//! `[pipeline]` (owner: 03 processing).
//!
//! Defaults are the values in
//! `docs/03-processing-rag-prep/architecture.md`, "Configuration".

use serde::{Deserialize, Serialize};

use super::{check, Config};

/// `[pipeline.chunk]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChunkConfig {
    /// Target chunk size in bge-m3 tokens.
    pub target_tokens: usize,
    /// Hard maximum.
    pub max_tokens: usize,
    /// Chunks below this are merged into a neighbour.
    pub min_tokens: usize,
    /// Overlap between consecutive chunks.
    pub overlap_tokens: usize,
    /// Larger documents are truncated and flagged.
    pub max_doc_bytes: usize,
    /// Cap on chunks per document.
    pub max_chunks_per_doc: usize,
    /// Path of the bge-m3 `tokenizer.json` used for token counting.
    pub tokenizer_path: String,
}

impl Default for ChunkConfig {
    fn default() -> Self {
        Self {
            target_tokens: 480,
            max_tokens: 512,
            min_tokens: 64,
            overlap_tokens: 64,
            max_doc_bytes: 2 * 1024 * 1024,
            max_chunks_per_doc: 400,
            tokenizer_path: "models/bge-m3/tokenizer.json".into(),
        }
    }
}

/// `[pipeline.lang]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LangConfig {
    /// Detector candidate set (BCP 47 primary subtags).
    pub allow: Vec<String>,
    /// Below this many letters a chunk inherits the document language.
    pub min_chars: usize,
    /// Minimum detector confidence.
    pub min_confidence: f64,
    /// Minimum margin over the second-best language.
    pub min_margin: f64,
}

impl Default for LangConfig {
    fn default() -> Self {
        Self {
            allow: "en de pl ru uk fi sv no da fr es pt it el cs hu nl ja"
                .split(' ')
                .map(str::to_owned)
                .collect(),
            min_chars: 40,
            min_confidence: 0.70,
            min_margin: 0.15,
        }
    }
}

/// `[pipeline.er]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ErConfig {
    /// Score at or above which a pair is merged automatically (guards
    /// permitting).
    pub auto_merge_p: f64,
    /// Score at or above which a pair goes to the human merge queue.
    pub queue_p: f64,
    /// `pg_trgm` similarity threshold for blocking.
    pub trgm_threshold: f64,
    /// Candidates per entity from blocking.
    pub max_candidates: usize,
}

impl Default for ErConfig {
    fn default() -> Self {
        Self {
            auto_merge_p: 0.90,
            queue_p: 0.10,
            trgm_threshold: 0.55,
            max_candidates: 50,
        }
    }
}

/// `[pipeline.mention]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MentionConfig {
    /// Matches below this confidence are discarded.
    pub min_store_confidence: f32,
    /// Full automaton rebuild interval.
    pub rebuild_interval_secs: u64,
    /// Delta automaton refresh interval.
    pub delta_interval_secs: u64,
}

impl Default for MentionConfig {
    fn default() -> Self {
        Self {
            min_store_confidence: 0.50,
            rebuild_interval_secs: 6 * 3600,
            delta_interval_secs: 300,
        }
    }
}

/// Volume filter setting (`embed.filter`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmbedFilter {
    /// Embed everything.
    Off,
    /// Off while the chunk count is at or below the threshold; on above.
    #[default]
    Auto,
    /// Always filter.
    On,
}

/// `[pipeline.embed]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EmbedConfig {
    /// Inputs per HTTP request.
    pub http_batch: usize,
    /// Chunk IDs per job (≤ 64).
    pub job_batch: usize,
    /// Volume filter.
    pub filter: EmbedFilter,
    /// Chunk count above which `auto` turns the filter on.
    pub filter_threshold: u64,
    /// Backfill keeps at most this many `chunk.embed` jobs ready.
    pub max_ready_jobs: u32,
    /// Longest a sub-batch waits for reranks to clear.
    pub gate_wait_secs: u64,
    /// Mention confidence at or above which S1 scores (chunk, entity).
    pub s1_min_mention_confidence: f32,
}

impl Default for EmbedConfig {
    fn default() -> Self {
        Self {
            http_batch: 16,
            job_batch: 64,
            filter: EmbedFilter::Auto,
            filter_threshold: 5_000_000,
            max_ready_jobs: 200,
            gate_wait_secs: 120,
            s1_min_mention_confidence: 0.60,
        }
    }
}

/// `[pipeline.trigger]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TriggerConfig {
    /// Delay before `analysis.run` after new evidence (debounce).
    pub debounce_secs: u64,
}

impl Default for TriggerConfig {
    fn default() -> Self {
        Self {
            debounce_secs: 30 * 60,
        }
    }
}

/// `[pipeline]`
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PipelineConfig {
    /// Chunking.
    pub chunk: ChunkConfig,
    /// Language detection.
    pub lang: LangConfig,
    /// Entity resolution.
    pub er: ErConfig,
    /// Mention tagging.
    pub mention: MentionConfig,
    /// Embedding.
    pub embed: EmbedConfig,
    /// The `new_evidence` trigger.
    pub trigger: TriggerConfig,
}

impl PipelineConfig {
    pub(crate) fn validate(&self, _cfg: &Config, problems: &mut Vec<String>) {
        let c = &self.chunk;
        check(
            problems,
            c.min_tokens < c.target_tokens
                && c.target_tokens <= c.max_tokens
                && c.max_tokens <= 512,
            "pipeline.chunk: need min_tokens < target_tokens <= max_tokens <= 512",
        );
        check(
            problems,
            c.overlap_tokens < c.target_tokens,
            "pipeline.chunk.overlap_tokens must be < target_tokens",
        );
        check(
            problems,
            !self.lang.allow.is_empty(),
            "pipeline.lang.allow must not be empty",
        );
        check(
            problems,
            self.er.queue_p < self.er.auto_merge_p && self.er.auto_merge_p <= 1.0,
            "pipeline.er: need queue_p < auto_merge_p <= 1",
        );
        check(
            problems,
            self.embed.job_batch > 0 && self.embed.job_batch <= 64,
            "pipeline.embed.job_batch must be within 1..=64",
        );
        check(
            problems,
            self.embed.http_batch > 0,
            "pipeline.embed.http_batch must be > 0",
        );
    }
}
