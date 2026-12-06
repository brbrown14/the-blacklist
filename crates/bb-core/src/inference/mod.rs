//! The one module through which models are used
//! (`docs/00-system-architecture/model-serving.md`, "Client abstraction").
//!
//! | Trait | Implementation |
//! |---|---|
//! | [`SeqClassifier`] | `ort` session ([`classify::OnnxSeqClassifier`]) — S1, S3 |
//! | [`TokenTagger`] | `ort` + tokenizer offsets ([`tag::OnnxTokenTagger`]) — S2 |
//! | [`PairClassifier`] | `ort` ([`pair::OnnxPairClassifier`]) — S4, S5 |
//! | [`Translator`] | `ort` encoder-decoder, greedy ([`translate::OnnxTranslator`]) — S6 |
//! | [`TabularModel`] | `ort` ([`scorer::OnnxTabularModel`]) — the scorer |
//! | [`Embedder`], [`Reranker`] | HTTP to the CPU llama.cpp servers |
//! | [`TeacherModel`] | HTTP to the teacher (used only by `teacher.*` jobs) |
//!
//! `ort` is named only inside this module; other crates use the traits.
//! Every model handle carries its `model_version` stamp ([`ModelInfo`]), and
//! handlers write those stamps on every row they produce.
//!
//! **Precision on Pascal**: FP32 on the GPU, INT8 on the CPU, never FP16.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::enums::{Provider, StageRole};
use crate::error::{Error, Result};
use crate::version::ModelVersions;

pub mod classify;
pub mod embed;
pub mod encode;
pub mod fake;
pub mod load;
pub mod onnx;
pub mod pair;
pub mod rerank;
pub mod scorer;
pub mod tag;
pub mod teacher;
pub mod translate;

/// Probabilities over a head's labels, in label order.
pub type Probs = Vec<f32>;

/// Label sets shared by the training export (`train/`) and the run-time
/// chain. The order here is the logit order unless a model's
/// `calibration.json` says otherwise.
pub mod labels {
    /// S1 relevance gate.
    pub const S1: &[&str] = &["not_relevant", "relevant"];
    /// S2 span types (each has a `B-` and an `I-` tag; `O` is index 0).
    pub const S2_SPANS: &[&str] = &["EVIDENCE", "SPEAKER", "REL_ENTITY", "DATE"];
    /// S3 extra class meaning "this span states no claim".
    pub const S3_NONE: &str = "none";
    /// S3 polarity head.
    pub const S3_POLARITY: &[&str] = &["supports", "refutes", "neutral"];
    /// S4 subject attribution.
    pub const S4: &[&str] = &["yes", "no", "cannot_tell"];
    /// S5 NLI.
    pub const S5: &[&str] = &["entailment", "neutral", "contradiction"];
    /// Names of the calibrated thresholds.
    pub mod theta {
        /// S1 relevance gate (recall ≥ 0.98).
        pub const S1: &str = "theta_1";
        /// S3 minimum claim-type probability.
        pub const S3_TYPE: &str = "theta_type";
        /// S4 minimum `yes` probability.
        pub const S4_YES: &str = "theta_subject";
        /// S5 `supported` threshold on entailment.
        pub const S5_SUPPORTED: &str = "theta_sup";
        /// S5 `unsupported` threshold.
        pub const S5_UNSUPPORTED: &str = "theta_uns";
        /// S5 contradiction threshold.
        pub const S5_CONTRADICTION: &str = "theta_con";
        /// S6 translation faithfulness (bge-m3 cosine).
        pub const S6_FAITHFUL: &str = "theta_tr";
    }
}

/// One classification head of a model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeadSpec {
    /// Head name (`relevance`, `claim_type`, `polarity`, `tags`, …).
    pub name: String,
    /// ONNX output that holds this head's logits.
    #[serde(default = "default_output")]
    pub output: String,
    /// Class labels in logit order.
    pub labels: Vec<String>,
    /// Temperature for calibrated softmax (1.0 = none).
    #[serde(default = "one")]
    pub temperature: f32,
}

fn default_output() -> String {
    "logits".to_owned()
}

fn one() -> f32 {
    1.0
}

fn default_inputs() -> Vec<String> {
    vec!["input_ids".to_owned(), "attention_mask".to_owned()]
}

fn default_max_length() -> usize {
    512
}

fn default_pad() -> i64 {
    1
}

/// `calibration.json`, written next to every exported model by `train/` and
/// part of the model's version hash. This is the contract between the Python
/// export and the Rust run time.
///
/// ```json
/// {
///   "format": 1,
///   "stage": "s3",
///   "inputs": ["input_ids", "attention_mask"],
///   "heads": [
///     {"name": "claim_type", "output": "logits_type", "labels": ["self_identification", "…", "none"], "temperature": 1.3},
///     {"name": "polarity", "output": "logits_polarity", "labels": ["supports", "refutes", "neutral"], "temperature": 1.0}
///   ],
///   "thresholds": {"theta_type": 0.5},
///   "max_length": 512,
///   "pad_token_id": 1
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Calibration {
    /// File format version, currently 1.
    #[serde(default = "format_one")]
    pub format: u32,
    /// Stage the calibration belongs to (`s1` … `s6`, `scorer`).
    pub stage: String,
    /// ONNX input names, in the order `input_ids`, `attention_mask`
    /// [, `token_type_ids`].
    #[serde(default = "default_inputs")]
    pub inputs: Vec<String>,
    /// Heads in output order.
    #[serde(default)]
    pub heads: Vec<HeadSpec>,
    /// Calibrated thresholds by name (see [`labels::theta`]).
    #[serde(default)]
    pub thresholds: BTreeMap<String, f32>,
    /// Encoder window in tokens.
    #[serde(default = "default_max_length")]
    pub max_length: usize,
    /// Padding token ID (1 for XLM-R, 0 for mDeBERTa).
    #[serde(default = "default_pad")]
    pub pad_token_id: i64,
    /// Anything else the trainer recorded (isotonic tables, feature specs).
    #[serde(default)]
    pub extra: serde_json::Value,
}

fn format_one() -> u32 {
    1
}

impl Calibration {
    /// Parses `calibration.json`.
    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        let c: Self = serde_json::from_slice(bytes)
            .map_err(|e| Error::Invalid(format!("calibration.json: {e}")))?;
        if c.format != 1 {
            return Err(Error::Invalid(format!(
                "calibration.json: unsupported format {}",
                c.format
            )));
        }
        Ok(c)
    }

    /// A threshold, with an override map consulted first
    /// (`[chain.thresholds]`).
    #[must_use]
    pub fn threshold(&self, name: &str, overrides: &BTreeMap<String, f32>, default: f32) -> f32 {
        overrides
            .get(name)
            .or_else(|| self.thresholds.get(name))
            .copied()
            .unwrap_or(default)
    }

    /// Index of a label in a head.
    #[must_use]
    pub fn label_index(&self, head: usize, label: &str) -> Option<usize> {
        self.heads.get(head)?.labels.iter().position(|l| l == label)
    }
}

/// Identity of a loaded model.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelInfo {
    /// Stage.
    pub role: StageRole,
    /// `model_version.version`, e.g. `s3@1a2b3c4d5e6f`.
    pub version: String,
    /// Execution provider the session runs on.
    pub provider: Provider,
    /// Calibration and label metadata.
    pub calibration: Calibration,
}

impl ModelInfo {
    /// Labels of a head (empty when the head does not exist).
    #[must_use]
    pub fn head_labels(&self, head: usize) -> &[String] {
        self.calibration
            .heads
            .get(head)
            .map_or(&[], |h| h.labels.as_slice())
    }
}

/// Input of a sequence classifier: one text, or a pair encoded as
/// `<s> a </s></s> b </s>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeqInput {
    /// First segment (for S1: the target card).
    pub a: String,
    /// Optional second segment (for S1: the chunk text). When the pair does
    /// not fit the window, the second segment is split into overlapping
    /// windows and the window with the highest positive probability wins.
    pub b: Option<String>,
}

impl SeqInput {
    /// A single-segment input.
    pub fn single(a: impl Into<String>) -> Self {
        Self {
            a: a.into(),
            b: None,
        }
    }

    /// A pair input.
    pub fn pair(a: impl Into<String>, b: impl Into<String>) -> Self {
        Self {
            a: a.into(),
            b: Some(b.into()),
        }
    }
}

/// Output of a sequence classifier: one probability vector per head.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SeqOutput {
    /// Probabilities per head, in the order of `Calibration::heads`.
    pub heads: Vec<Probs>,
}

impl SeqOutput {
    /// Probability of class `idx` in head `head` (0.0 when absent).
    #[must_use]
    pub fn p(&self, head: usize, idx: usize) -> f32 {
        self.heads
            .get(head)
            .and_then(|h| h.get(idx))
            .copied()
            .unwrap_or(0.0)
    }

    /// Index and probability of the most likely class of a head.
    #[must_use]
    pub fn argmax(&self, head: usize) -> Option<(usize, f32)> {
        argmax(self.heads.get(head)?)
    }
}

/// Index and value of the largest element.
#[must_use]
pub fn argmax(v: &[f32]) -> Option<(usize, f32)> {
    v.iter()
        .copied()
        .enumerate()
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
}

/// Softmax with temperature.
#[must_use]
pub fn softmax(logits: &[f32], temperature: f32) -> Probs {
    let t = if temperature > 0.0 { temperature } else { 1.0 };
    let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let exps: Vec<f32> = logits.iter().map(|l| ((l - max) / t).exp()).collect();
    let sum: f32 = exps.iter().sum();
    if sum > 0.0 && sum.is_finite() {
        exps.into_iter().map(|e| e / sum).collect()
    } else {
        vec![1.0 / logits.len().max(1) as f32; logits.len()]
    }
}

/// Sequence / cross-encoder classifier (S1, S3).
#[async_trait]
pub trait SeqClassifier: Send + Sync {
    /// Identity and calibration.
    fn info(&self) -> &ModelInfo;
    /// One output per input.
    async fn classify(&self, batch: &[SeqInput]) -> Result<Vec<SeqOutput>>;
}

/// Pair classifier (S4 subject attribution, S5 NLI): one head.
#[async_trait]
pub trait PairClassifier: Send + Sync {
    /// Identity and calibration.
    fn info(&self) -> &ModelInfo;
    /// Probabilities over `info().head_labels(0)` for each `(a, b)` pair.
    async fn classify_pairs(&self, batch: &[(String, String)]) -> Result<Vec<Probs>>;
}

/// A span found by the tagger. Offsets are **byte offsets into the tagged
/// text** and always fall on character boundaries.
#[derive(Debug, Clone, PartialEq)]
pub struct TagSpan {
    /// Span type without the BIO prefix (`EVIDENCE`, `SPEAKER`, …).
    pub label: String,
    /// Start byte (inclusive).
    pub start: usize,
    /// End byte (exclusive).
    pub end: usize,
    /// Mean token probability of the span.
    pub score: f32,
}

/// Token classifier (S2).
#[async_trait]
pub trait TokenTagger: Send + Sync {
    /// Identity and calibration.
    fn info(&self) -> &ModelInfo;
    /// Spans per input text, sorted by start offset. Long texts are tagged
    /// in overlapping windows and merged.
    async fn tag(&self, batch: &[String]) -> Result<Vec<Vec<TagSpan>>>;
}

/// Machine translation into English, for display only (S6).
#[async_trait]
pub trait Translator: Send + Sync {
    /// `model_version.version` of the S6 bundle.
    fn version(&self) -> &str;
    /// Execution provider.
    fn provider(&self) -> Provider;
    /// Name of the model that handles `src_lang` (e.g. `opus-mt-pl-en`), or
    /// `None` when the language is not covered.
    fn model_for(&self, src_lang: &str) -> Option<String>;
    /// Translates `text` from `src_lang` to English.
    async fn translate(&self, text: &str, src_lang: &str, max_tokens: usize) -> Result<String>;
}

/// A tabular model: the gradient-boosted scorer exported to ONNX.
#[async_trait]
pub trait TabularModel: Send + Sync {
    /// `scorer_version`, e.g. `gbm@a1b2c3d4e5f6`.
    fn version(&self) -> &str;
    /// Raw outputs (one value per head) for one feature vector.
    async fn predict(&self, features: &[f32]) -> Result<Vec<f32>>;
}

/// bge-m3 embeddings from the CPU `embed` server.
#[async_trait]
pub trait Embedder: Send + Sync {
    /// The `embed_model` stamp: `bge-m3@<sha256[:12]>#i1`.
    fn model_stamp(&self) -> &str;
    /// Vector dimension (1024).
    fn dim(&self) -> usize;
    /// One raw (not yet normalised) vector per input.
    async fn embed(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>>;
}

/// bge-reranker-v2-m3 from the CPU `rerank` server.
#[async_trait]
pub trait Reranker: Send + Sync {
    /// Model name for run stats.
    fn model(&self) -> &str;
    /// One relevance score per document, in input order.
    async fn rerank(&self, query: &str, documents: &[String]) -> Result<Vec<f32>>;
}

/// One chat message for the teacher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// `system`, `user` or `assistant`.
    pub role: String,
    /// Message text.
    pub content: String,
}

impl ChatMessage {
    /// A system message.
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".into(),
            content: content.into(),
        }
    }

    /// A user message.
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            content: content.into(),
        }
    }
}

/// Sampling options of one teacher call.
#[derive(Debug, Clone, PartialEq)]
pub struct TeacherOptions {
    /// Temperature (0 for extraction and verification).
    pub temperature: f32,
    /// Seed.
    pub seed: u64,
    /// Completion token cap.
    pub max_tokens: u32,
    /// Qwen3 thinking switch.
    pub thinking: bool,
    /// Schema name sent with the `json_schema` response format.
    pub schema_name: String,
}

/// The offline teacher LLM (Qwen3-8B through llama.cpp). Used only by
/// `teacher.*` jobs; it writes training labels, never claims (G-16).
#[async_trait]
pub trait TeacherModel: Send + Sync {
    /// Model name and file hash part of the `teacher_version` stamp:
    /// `qwen3-8b-q5_k_m@<sha256[:12]>`.
    fn model_stamp(&self) -> &str;
    /// A schema-constrained completion, returned as parsed JSON. The caller
    /// validates it against the schema again and runs the verbatim locator.
    async fn complete_json(
        &self,
        messages: &[ChatMessage],
        schema: &serde_json::Value,
        opts: &TeacherOptions,
    ) -> Result<serde_json::Value>;
}

/// Typed convenience over [`TeacherModel::complete_json`].
pub async fn teacher_complete<T: serde::de::DeserializeOwned>(
    teacher: &dyn TeacherModel,
    messages: &[ChatMessage],
    schema: &serde_json::Value,
    opts: &TeacherOptions,
) -> Result<T> {
    let v = teacher.complete_json(messages, schema, opts).await?;
    serde_json::from_value(v)
        .map_err(|e| Error::Invalid(format!("teacher output does not match its type: {e}")))
}

// ---------------------------------------------------------------------------
// The chain handle
// ---------------------------------------------------------------------------

/// The stage models currently loaded. A stage is `None` until its first
/// model has been trained and promoted (Phase 3); callers then fall back as
/// their doc says (e.g. the lexicon rule instead of S1 at embed time).
#[derive(Clone, Default)]
pub struct ChainModels {
    /// S1 relevance gate.
    pub s1: Option<Arc<dyn SeqClassifier>>,
    /// S2 span tagger.
    pub s2: Option<Arc<dyn TokenTagger>>,
    /// S3 claim type + polarity.
    pub s3: Option<Arc<dyn SeqClassifier>>,
    /// S4 subject attribution.
    pub s4: Option<Arc<dyn PairClassifier>>,
    /// S5 NLI verifier.
    pub s5: Option<Arc<dyn PairClassifier>>,
    /// S6 translation.
    pub s6: Option<Arc<dyn Translator>>,
    /// Provider the set was loaded for.
    pub provider: Option<Provider>,
}

impl std::fmt::Debug for ChainModels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChainModels")
            .field("versions", &self.versions().0)
            .field("provider", &self.provider)
            .finish()
    }
}

impl ChainModels {
    /// The version stamp of every loaded stage.
    #[must_use]
    pub fn versions(&self) -> ModelVersions {
        let mut v = ModelVersions::new();
        if let Some(m) = &self.s1 {
            v.set(StageRole::S1, m.info().version.clone());
        }
        if let Some(m) = &self.s2 {
            v.set(StageRole::S2, m.info().version.clone());
        }
        if let Some(m) = &self.s3 {
            v.set(StageRole::S3, m.info().version.clone());
        }
        if let Some(m) = &self.s4 {
            v.set(StageRole::S4, m.info().version.clone());
        }
        if let Some(m) = &self.s5 {
            v.set(StageRole::S5, m.info().version.clone());
        }
        if let Some(m) = &self.s6 {
            v.set(StageRole::S6, m.version().to_owned());
        }
        v
    }

    /// Whether S1–S5 are all loaded, i.e. `analysis.run` can extract claims.
    #[must_use]
    pub fn extraction_ready(&self) -> bool {
        self.s1.is_some()
            && self.s2.is_some()
            && self.s3.is_some()
            && self.s4.is_some()
            && self.s5.is_some()
    }
}

/// Shared, atomically swappable chain (`AppState.chain`). Swapped on
/// `NOTIFY model_promoted` and on a GPU-mode change.
#[derive(Clone)]
pub struct ChainHandle(Arc<ArcSwap<ChainModels>>);

impl Default for ChainHandle {
    fn default() -> Self {
        Self::new(ChainModels::default())
    }
}

impl std::fmt::Debug for ChainHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.load().fmt(f)
    }
}

impl ChainHandle {
    /// A handle holding `models`.
    #[must_use]
    pub fn new(models: ChainModels) -> Self {
        Self(Arc::new(ArcSwap::from_pointee(models)))
    }

    /// The current set. Hold the returned `Arc` for the length of one job so
    /// a swap mid-run does not mix versions.
    #[must_use]
    pub fn current(&self) -> Arc<ChainModels> {
        self.0.load_full()
    }

    /// Replaces the set.
    pub fn swap(&self, models: ChainModels) {
        self.0.store(Arc::new(models));
    }
}

/// Shared, swappable scorer model. Empty while `[scorer] mode = "rules-only"`
/// or before the first scorer has been promoted.
#[derive(Clone)]
pub struct ScorerHandle(Arc<ArcSwap<Option<Arc<dyn TabularModel>>>>);

impl Default for ScorerHandle {
    fn default() -> Self {
        Self(Arc::new(ArcSwap::from_pointee(None)))
    }
}

impl std::fmt::Debug for ScorerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let v = self.current().map(|m| m.version().to_owned());
        f.debug_tuple("ScorerHandle").field(&v).finish()
    }
}

impl ScorerHandle {
    /// The current scorer, if one is loaded.
    #[must_use]
    pub fn current(&self) -> Option<Arc<dyn TabularModel>> {
        self.0.load().as_ref().clone()
    }

    /// Replaces (or clears) the scorer.
    pub fn swap(&self, model: Option<Arc<dyn TabularModel>>) {
        self.0.store(Arc::new(model));
    }
}

// ---------------------------------------------------------------------------
// CPU model gate
// ---------------------------------------------------------------------------

/// Keeps the two CPU model servers from running flat out at the same time:
/// embedding backfill yields while a rerank is running
/// (`docs/03-processing-rag-prep/embedding-pipeline.md`, "Yielding to
/// reranks").
#[derive(Debug)]
pub struct CpuModelGate {
    active: watch::Sender<u32>,
}

impl Default for CpuModelGate {
    fn default() -> Self {
        Self::new()
    }
}

/// Held by section 04 around each `/v1/rerank` call.
#[derive(Debug)]
pub struct RerankGuard<'a> {
    gate: &'a CpuModelGate,
}

impl Drop for RerankGuard<'_> {
    fn drop(&mut self) {
        self.gate.active.send_modify(|n| *n = n.saturating_sub(1));
    }
}

impl CpuModelGate {
    /// A gate with no active reranks.
    #[must_use]
    pub fn new() -> Self {
        let (active, _rx) = watch::channel(0);
        Self { active }
    }

    /// Marks a rerank as running until the guard is dropped.
    #[must_use]
    pub fn rerank_guard(&self) -> RerankGuard<'_> {
        self.active.send_modify(|n| *n += 1);
        RerankGuard { gate: self }
    }

    /// Number of reranks running now.
    #[must_use]
    pub fn active_reranks(&self) -> u32 {
        *self.active.borrow()
    }

    /// Waits until no rerank is running, or `max` has passed (the bound
    /// prevents starvation by back-to-back reranks). Returns the time waited.
    pub async fn wait_clear(&self, max: Duration) -> Duration {
        let started = std::time::Instant::now();
        let mut rx = self.active.subscribe();
        let wait = async {
            loop {
                if *rx.borrow_and_update() == 0 {
                    break;
                }
                if rx.changed().await.is_err() {
                    break;
                }
            }
        };
        let _ = tokio::time::timeout(max, wait).await;
        started.elapsed()
    }
}

// ---------------------------------------------------------------------------
// HTTP plumbing for the model servers
// ---------------------------------------------------------------------------

/// Builds the HTTP client for the internal model servers. It refuses any
/// URL whose origin is not one of `allowed_bases` (the `[inference.*]` and
/// `[teacher]` base URLs), so this client can never reach a third party.
#[derive(Debug, Clone)]
pub struct ModelHttp {
    client: reqwest::Client,
    allowed: Vec<url::Url>,
}

impl ModelHttp {
    /// A client restricted to `allowed_bases`.
    pub fn new(allowed_bases: &[&str], timeout: Duration) -> Result<Self> {
        let mut allowed = Vec::new();
        for b in allowed_bases {
            let u = url::Url::parse(b)
                .map_err(|e| Error::Invalid(format!("model server URL {b}: {e}")))?;
            allowed.push(u);
        }
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(Duration::from_secs(5))
            .no_proxy()
            .build()
            .map_err(|e| Error::Internal(format!("http client: {e}")))?;
        Ok(Self { client, allowed })
    }

    fn check(&self, url: &url::Url) -> Result<()> {
        let ok = self.allowed.iter().any(|a| {
            a.scheme() == url.scheme()
                && a.host_str() == url.host_str()
                && a.port_or_known_default() == url.port_or_known_default()
        });
        if ok {
            Ok(())
        } else {
            Err(Error::Forbidden(format!(
                "model HTTP client may not call {}",
                url.host_str().unwrap_or("?")
            )))
        }
    }

    /// POSTs JSON and parses a JSON reply. Maps transport errors and 5xx to
    /// retryable upstream errors, 4xx to fatal ones.
    pub async fn post_json<B: Serialize + Sync, R: serde::de::DeserializeOwned>(
        &self,
        service: &str,
        base: &str,
        path: &str,
        body: &B,
    ) -> Result<R> {
        let url = url::Url::parse(&format!("{}{}", base.trim_end_matches('/'), path))
            .map_err(|e| Error::Invalid(format!("{service} URL: {e}")))?;
        self.check(&url)?;
        let resp = self
            .client
            .post(url)
            .json(body)
            .send()
            .await
            .map_err(|e| Error::upstream(service, e))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            let snippet: String = text.chars().take(300).collect();
            return Err(if status.is_server_error() || status.as_u16() == 429 {
                Error::upstream(service, format!("HTTP {status}: {snippet}"))
            } else {
                Error::upstream_fatal(service, format!("HTTP {status}: {snippet}"))
            });
        }
        resp.json::<R>()
            .await
            .map_err(|e| Error::upstream(service, format!("bad JSON: {e}")))
    }

    /// `GET <base>/health` succeeds.
    pub async fn healthy(&self, base: &str) -> bool {
        let Ok(url) = url::Url::parse(&format!("{}/health", base.trim_end_matches('/'))) else {
            return false;
        };
        if self.check(&url).is_err() {
            return false;
        }
        matches!(self.client.get(url).send().await, Ok(r) if r.status().is_success())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn softmax_sums_to_one() {
        let p = softmax(&[1.0, 2.0, 3.0], 1.0);
        assert!((p.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        assert_eq!(argmax(&p).map(|x| x.0), Some(2));
    }

    #[tokio::test]
    async fn gate_waits_for_rerank_and_is_bounded() {
        let gate = Arc::new(CpuModelGate::new());
        assert!(gate.wait_clear(Duration::from_millis(50)).await < Duration::from_millis(40));
        let g2 = gate.clone();
        let guard = gate.rerank_guard();
        assert_eq!(gate.active_reranks(), 1);
        let waiter = tokio::spawn(async move { g2.wait_clear(Duration::from_secs(5)).await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        drop(guard);
        let waited = waiter.await.unwrap();
        assert!(waited >= Duration::from_millis(20) && waited < Duration::from_secs(4));
        let _held = gate.rerank_guard();
        let bounded = gate.wait_clear(Duration::from_millis(40)).await;
        assert!(bounded >= Duration::from_millis(35));
    }

    #[test]
    fn model_http_refuses_other_hosts() {
        let http = ModelHttp::new(&["http://embed:8081"], Duration::from_secs(1)).unwrap();
        assert!(http
            .check(&url::Url::parse("http://embed:8081/v1/embeddings").unwrap())
            .is_ok());
        assert!(http
            .check(&url::Url::parse("http://example.org/").unwrap())
            .is_err());
        assert!(http
            .check(&url::Url::parse("http://embed:9999/").unwrap())
            .is_err());
    }

    #[test]
    fn calibration_defaults() {
        let c = Calibration::from_json(br#"{"stage":"s1","heads":[{"name":"relevance","labels":["not_relevant","relevant"]}]}"#).unwrap();
        assert_eq!(c.inputs, vec!["input_ids", "attention_mask"]);
        assert_eq!(c.max_length, 512);
        assert_eq!(c.label_index(0, "relevant"), Some(1));
        assert!((c.threshold("theta_1", &BTreeMap::new(), 0.1) - 0.1).abs() < 1e-6);
    }
}
