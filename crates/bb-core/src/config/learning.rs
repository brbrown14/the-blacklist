//! `[teacher]` and `[train]` (owner: 07 continuous learning).
//!
//! Defaults are the values in `docs/00-system-architecture/model-serving.md`
//! and `docs/07-evaluation-gold-set/continuous-learning.md`.

use serde::{Deserialize, Serialize};

use super::{check, is_http_url, Config, Profile};

/// Settings of one teacher pass (`[teacher.extract]`, `[teacher.verify]`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TeacherPassConfig {
    /// Prompt file number under `crates/bb-analysis/prompts/<family>/<n>.md`.
    pub prompt_version: u32,
    /// Sampling temperature.
    pub temperature: f32,
    /// Sampling seed.
    pub seed: u64,
    /// Completion token cap.
    pub max_tokens: u32,
    /// Qwen3 thinking switch.
    pub thinking: bool,
}

impl Default for TeacherPassConfig {
    fn default() -> Self {
        Self {
            prompt_version: 1,
            temperature: 0.0,
            seed: 7,
            max_tokens: 1536,
            thinking: false,
        }
    }
}

/// `[teacher.sampling]`: stream shares in percent, summing to 100.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TeacherSamplingConfig {
    /// Chunks where the student is uncertain.
    pub uncertainty: u32,
    /// Chunks where stages or providers disagree.
    pub disagreement: u32,
    /// Under-covered languages, claim types and sources.
    pub coverage: u32,
    /// Chunks created since the last night.
    pub fresh: u32,
    /// Uniform random chunks (also the drift sample).
    pub random: u32,
    /// Cap on labels per entity per night.
    pub per_entity_cap: u32,
}

impl Default for TeacherSamplingConfig {
    fn default() -> Self {
        Self {
            uncertainty: 35,
            disagreement: 20,
            coverage: 15,
            fresh: 10,
            random: 20,
            per_entity_cap: 50,
        }
    }
}

/// `[teacher]`: the offline Qwen3-8B teacher (G-16). Never on the run-time
/// path.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TeacherConfig {
    /// llama.cpp server URL (`TEACHER_BASE_URL`).
    pub base_url: String,
    /// Model name used in the version stamp.
    pub model: String,
    /// SHA-256 of the GGUF file (from `deploy/models.lock`).
    pub sha256: String,
    /// Context length.
    pub context: u32,
    /// Server slots.
    pub slots: u32,
    /// Request timeout.
    pub timeout_secs: u64,
    /// Replay recorded responses instead of calling a model (`teacher-stub`;
    /// dev and tests only).
    pub stub: bool,
    /// Chunk IDs per `teacher.label` job.
    pub job_batch: usize,
    /// Extraction pass.
    pub extract: TeacherPassConfig,
    /// Verification pass.
    pub verify: TeacherPassConfig,
    /// Sampling streams.
    pub sampling: TeacherSamplingConfig,
}

impl Default for TeacherConfig {
    fn default() -> Self {
        Self {
            base_url: "http://localhost:8080".into(),
            model: "qwen3-8b-q5_k_m".into(),
            sha256: String::new(),
            context: 8192,
            slots: 1,
            timeout_secs: 180,
            stub: false,
            job_batch: 32,
            extract: TeacherPassConfig::default(),
            verify: TeacherPassConfig {
                max_tokens: 512,
                ..TeacherPassConfig::default()
            },
            sampling: TeacherSamplingConfig::default(),
        }
    }
}

impl TeacherConfig {
    pub(crate) fn validate(&self, cfg: &Config, problems: &mut Vec<String>) {
        check(
            problems,
            is_http_url(&self.base_url),
            "teacher.base_url must be an http(s) URL",
        );
        let s = &self.sampling;
        check(
            problems,
            s.uncertainty + s.disagreement + s.coverage + s.fresh + s.random == 100,
            "teacher.sampling shares must sum to 100",
        );
        check(
            problems,
            self.job_batch > 0,
            "teacher.job_batch must be > 0",
        );
        if cfg.profile == Profile::Prod || cfg.profile == Profile::Personal {
            check(
                problems,
                !self.stub,
                "teacher.stub is refused in personal/prod",
            );
        }
    }
}

/// `[train]`: the weekly retrain (G-17).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TrainConfig {
    /// New teacher labels per stage needed before a retrain is scheduled.
    pub min_new_teacher_labels: u32,
    /// New review clicks per stage needed before a retrain is scheduled.
    pub min_new_clicks: u32,
    /// Weight of a click relative to a teacher label.
    pub click_weight: f32,
    /// Training seed.
    pub seed: u64,
    /// Day of week the retrain is planned (0 = Sunday).
    pub weekday: u8,
    /// Reference-set size below which gate results are provisional:
    /// T3/T4 bands.
    pub min_reference_serious: u32,
    /// Reference-set size below which gate results are provisional: other
    /// bands.
    pub min_reference_other: u32,
    /// Churn budget on public tiers for a promotion (fraction, P4).
    pub max_churn: f64,
}

impl Default for TrainConfig {
    fn default() -> Self {
        Self {
            min_new_teacher_labels: 500,
            min_new_clicks: 30,
            click_weight: 5.0,
            seed: 20_261_124,
            weekday: 0,
            min_reference_serious: 30,
            min_reference_other: 100,
            max_churn: 0.02,
        }
    }
}

impl TrainConfig {
    pub(crate) fn validate(&self, _cfg: &Config, problems: &mut Vec<String>) {
        check(
            problems,
            self.weekday < 7,
            "train.weekday must be within 0..=6",
        );
        check(
            problems,
            self.click_weight > 0.0,
            "train.click_weight must be > 0",
        );
        check(
            problems,
            (0.0..=1.0).contains(&self.max_churn),
            "train.max_churn must be within 0..=1",
        );
    }
}
