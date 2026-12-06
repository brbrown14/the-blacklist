//! `[analysis]` and `[rules]` (owner: 04 analysis).
//!
//! Defaults are the budgets in `docs/04-analysis-engine/architecture.md`.

use serde::{Deserialize, Serialize};

use super::{check, Config};

/// `[analysis.retrieve]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RetrieveConfig {
    /// Candidate universe cap (chunks connected to the entity).
    pub universe_cap: usize,
    /// Fused candidates sent to the reranker.
    pub rerank_k: usize,
    /// Chunks kept after rerank and sent to S1.
    pub top_n: usize,
    /// RRF constant `k`.
    pub rrf_k: f64,
    /// Minimum mention confidence for the mention ranker.
    pub min_mention_confidence: f32,
    /// `hnsw.ef_search` for kNN queries.
    pub ef_search: u32,
}

impl Default for RetrieveConfig {
    fn default() -> Self {
        Self {
            universe_cap: 5000,
            rerank_k: 100,
            top_n: 20,
            rrf_k: 60.0,
            min_mention_confidence: 0.5,
            ef_search: 100,
        }
    }
}

/// `[analysis.chain]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AnalysisChainConfig {
    /// `EVIDENCE` spans kept per chunk.
    pub max_spans: usize,
    /// Minimum span length in characters.
    pub min_span_chars: usize,
    /// Maximum span length in characters.
    pub max_span_chars: usize,
    /// S6 output token cap.
    pub translate_max_tokens: usize,
}

impl Default for AnalysisChainConfig {
    fn default() -> Self {
        Self {
            max_spans: 6,
            min_span_chars: 12,
            max_span_chars: 600,
            translate_max_tokens: 256,
        }
    }
}

/// `[analysis.graph]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GraphConfig {
    /// Damping applied per hop.
    pub hop_damping: f64,
    /// Cap on the total association contribution.
    pub cap: f64,
    /// Degree above which a hub's contribution is damped.
    pub hub_degree: u32,
}

impl Default for GraphConfig {
    fn default() -> Self {
        Self {
            hop_damping: 0.5,
            cap: 1.0,
            hub_degree: 200,
        }
    }
}

/// `[analysis]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AnalysisConfig {
    /// Retrieval limits.
    pub retrieve: RetrieveConfig,
    /// Chain decoding limits.
    pub chain: AnalysisChainConfig,
    /// Graph propagation.
    pub graph: GraphConfig,
    /// Wall-clock budget per run; then `Retry`.
    pub run_timeout_secs: u64,
    /// S5 hypothesis templates file, relative to the config directory.
    pub hypotheses_file: String,
    /// Summary templates file, relative to the config directory.
    pub summary_templates_file: String,
    /// Rule thresholds file, relative to the config directory.
    pub rules_file: String,
}

impl Default for AnalysisConfig {
    fn default() -> Self {
        Self {
            retrieve: RetrieveConfig::default(),
            chain: AnalysisChainConfig::default(),
            graph: GraphConfig::default(),
            run_timeout_secs: 600,
            hypotheses_file: "hypotheses.v1.toml".into(),
            summary_templates_file: "summary_templates.v1.toml".into(),
            rules_file: "rules.v1.toml".into(),
        }
    }
}

impl AnalysisConfig {
    pub(crate) fn validate(&self, _cfg: &Config, problems: &mut Vec<String>) {
        let r = &self.retrieve;
        check(
            problems,
            r.top_n > 0 && r.top_n <= r.rerank_k && r.rerank_k <= r.universe_cap,
            "analysis.retrieve: need 0 < top_n <= rerank_k <= universe_cap",
        );
        check(
            problems,
            self.chain.min_span_chars < self.chain.max_span_chars,
            "analysis.chain: min_span_chars must be < max_span_chars",
        );
        check(
            problems,
            (0.0..=1.0).contains(&self.graph.hop_damping),
            "analysis.graph.hop_damping must be within 0..=1",
        );
        check(
            problems,
            self.run_timeout_secs >= 60,
            "analysis.run_timeout_secs must be >= 60",
        );
    }
}

/// `[rules.temporal]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TemporalRulesConfig {
    /// Years without supporting evidence after which ties are "dormant".
    /// Dormancy is shown and sent to review; it never lowers a tier (OD-10).
    pub dormancy_years: u32,
}

impl Default for TemporalRulesConfig {
    fn default() -> Self {
        Self { dormancy_years: 8 }
    }
}

/// `[rules]`
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RulesConfig {
    /// Temporal rules.
    pub temporal: TemporalRulesConfig,
}

impl RulesConfig {
    pub(crate) fn validate(&self, _cfg: &Config, problems: &mut Vec<String>) {
        check(
            problems,
            self.temporal.dormancy_years > 0,
            "rules.temporal.dormancy_years must be > 0",
        );
    }
}
