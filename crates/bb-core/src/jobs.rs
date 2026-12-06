//! Job envelope vocabulary: queues, kinds, payloads, priorities and outcomes
//! (`cross-cutting-contracts.md`, "Job envelope"; `01/job-queue.md`).
//!
//! Stages communicate only through tables and jobs (G-01), and the crates
//! that own the stages may not depend on each other, so every payload that
//! crosses a crate boundary is defined here. The queue itself is
//! `bb_db::queue`.

use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::enums::{EntityKind, GpuMode, StageRole};
use crate::error::Error;
use crate::ids::{AssessmentId, ChunkId, DocId, EntityId, RunId, TrainLabelId};

/// Queue names.
pub mod queue {
    /// Outbound fetches; concurrency 8, bounded per domain by the limiter.
    pub const FETCH: &str = "fetch";
    /// Parse, chunk, entity resolution, scoring; concurrency 2.
    pub const CPU: &str = "cpu";
    /// Embedding (and S1 on new chunks); concurrency 1.
    pub const EMBED: &str = "embed";
    /// The run-time chain; concurrency 1; never waits for the GPU.
    pub const ANALYSIS: &str = "analysis";
    /// Teacher labelling, training, evaluation; one GPU mode at a time.
    pub const GPU: &str = "gpu";
    /// Housekeeping.
    pub const MAINT: &str = "maint";

    /// Every queue.
    pub const ALL: &[&str] = &[FETCH, CPU, EMBED, ANALYSIS, GPU, MAINT];
}

/// Job kind strings (`area.verb`).
pub mod kind {
    #![allow(missing_docs)]
    pub const CRAWL_DISCOVER: &str = "crawl.discover";
    pub const CRAWL_FETCH: &str = "crawl.fetch";
    pub const DOC_PARSE: &str = "doc.parse";
    pub const ER_RESOLVE: &str = "er.resolve";
    pub const DOC_CHUNK: &str = "doc.chunk";
    pub const CHUNK_EMBED: &str = "chunk.embed";
    pub const ANALYSIS_RUN: &str = "analysis.run";
    pub const ASSESSMENT_SCORE: &str = "assessment.score";
    pub const ASSESSMENT_PUBLISH_OR_QUEUE: &str = "assessment.publish_or_queue";
    pub const TEACHER_SAMPLE: &str = "teacher.sample";
    pub const TEACHER_LABEL: &str = "teacher.label";
    pub const MODEL_TRAIN: &str = "model.train";
    pub const MODEL_EVALUATE: &str = "model.evaluate";

    // Maintenance (all on the `maint` queue).
    pub const MAINT_CRAWL_PRIORITY: &str = "maint.crawl_priority";
    pub const MAINT_DEMAND_DECAY: &str = "maint.demand_decay";
    pub const MAINT_ROBOTS_REFRESH: &str = "maint.robots_refresh";
    pub const MAINT_DRIFT_CANARY: &str = "maint.drift_canary";
    pub const MAINT_SNAPSHOT_EVICT: &str = "maint.snapshot_evict";
    pub const MAINT_SNAPSHOT_GC: &str = "maint.snapshot_gc";
    pub const MAINT_MENTION_BACKFILL: &str = "maint.mention_backfill";
    pub const MAINT_EMBED_BACKFILL: &str = "maint.embed_backfill";
    pub const MAINT_LEXICON_RECOUNT: &str = "maint.lexicon_recount";
    pub const MAINT_ALIAS_AUTOMATON: &str = "maint.alias_automaton";
    pub const MAINT_BOILERPLATE: &str = "maint.boilerplate";
    pub const MAINT_ENTITY_DEGREE: &str = "maint.entity_degree";
    pub const MAINT_QUOTE_AUDIT: &str = "maint.quote_audit";
    pub const MAINT_ASSESSMENT_AUDIT: &str = "maint.assessment_audit";
    pub const MAINT_REFRESH_PLAN: &str = "maint.refresh_plan";
    pub const MAINT_RETRAIN_PLAN: &str = "maint.retrain_plan";
    pub const MAINT_REEXTRACT_PLAN: &str = "maint.reextract_plan";
    pub const MAINT_DRIFT_REPORT: &str = "maint.drift_report";
    pub const MAINT_SPOT_CHECK_PLAN: &str = "maint.spot_check_plan";
    pub const MAINT_SESSION_GC: &str = "maint.session_gc";
    pub const MAINT_SITE_STATS: &str = "maint.site_stats";
    pub const MAINT_JOURNAL_EXPORT: &str = "maint.journal_export";
    pub const MAINT_DISK_GUARD: &str = "maint.disk_guard";
    pub const MAINT_QUEUE_VACUUM: &str = "maint.queue_vacuum";
    pub const MAINT_AUDIT_VERIFY: &str = "maint.audit_verify";
}

/// Priority bands (0–100, higher first; `01/job-queue.md`, "Priorities").
pub mod priority {
    /// Reviewer "re-run" and other staff actions.
    pub const STAFF: i16 = 90;
    /// Public `request-analysis`.
    pub const PUBLIC_REQUEST: i16 = 80;
    /// Embedding jobs at or above this priority do not yield to reranks.
    pub const NO_YIELD_FLOOR: i16 = 70;
    /// Age promotion never lifts a job above this.
    pub const AGE_PROMOTION_CAP: i16 = 69;
    /// A claim about another entity found during a run.
    pub const CROSS_REFERENCE: i16 = 50;
    /// Default.
    pub const DEFAULT: i16 = 50;
    /// New relevant evidence about an entity.
    pub const NEW_EVIDENCE: i16 = 45;
    /// Scheduled refresh.
    pub const SCHEDULED: i16 = 30;
    /// Upper end of the backfill band (10–40).
    pub const BACKFILL_MAX: i16 = 40;
    /// Re-extraction after a model promotion.
    pub const VERSION_CHANGE: i16 = 15;
    /// Lower end of the backfill band.
    pub const BACKFILL_MIN: i16 = 10;
    /// Housekeeping.
    pub const HOUSEKEEPING: i16 = 5;
}

/// What a handler returns (`cross-cutting-contracts.md`, "Errors"). A panic
/// in a handler is caught by the worker and treated as `Retry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobOutcome {
    /// Finished; the job row becomes `done`.
    Done,
    /// Try again. `after = None` uses the default backoff
    /// `min(30 s × 2^attempts, 6 h)` ±20%.
    Retry {
        /// Delay before the next attempt.
        after: Option<Duration>,
        /// Stored in `job.last_error`.
        reason: String,
    },
    /// Give up; the job row becomes `dead` and raises an alert.
    Dead {
        /// Stored in `job.last_error`.
        reason: String,
    },
}

impl JobOutcome {
    /// Retry with the default backoff.
    pub fn retry(reason: impl Into<String>) -> Self {
        Self::Retry {
            after: None,
            reason: reason.into(),
        }
    }

    /// Retry after a fixed delay.
    pub fn retry_after(after: Duration, reason: impl Into<String>) -> Self {
        Self::Retry {
            after: Some(after),
            reason: reason.into(),
        }
    }

    /// Give up.
    pub fn dead(reason: impl Into<String>) -> Self {
        Self::Dead {
            reason: reason.into(),
        }
    }

    /// Maps a library error to an outcome: retryable errors retry (honouring
    /// a rate-limit hint), everything else is dead.
    #[must_use]
    pub fn from_error(e: &Error) -> Self {
        match e {
            Error::RateLimited {
                retry_after_secs, ..
            } => Self::Retry {
                after: retry_after_secs.map(Duration::from_secs),
                reason: e.to_string(),
            },
            _ if e.is_retryable() => Self::retry(e.to_string()),
            _ => Self::dead(e.to_string()),
        }
    }
}

impl<T> From<Result<T, Error>> for JobOutcome {
    fn from(r: Result<T, Error>) -> Self {
        match r {
            Ok(_) => Self::Done,
            Err(e) => Self::from_error(&e),
        }
    }
}

/// A typed job payload. `payload.v` is the schema version; a handler must
/// accept the current and the previous version.
pub trait JobPayload: Serialize + DeserializeOwned + Send + Sync {
    /// Job kind.
    const KIND: &'static str;
    /// Queue the kind runs on.
    const QUEUE: &'static str;
    /// Default priority when the enqueuer does not choose one.
    const DEFAULT_PRIORITY: i16 = priority::DEFAULT;
    /// Default `max_attempts`.
    const MAX_ATTEMPTS: i16 = 5;

    /// Dedup key; unique among `ready` and `running` jobs.
    fn dedup_key(&self) -> Option<String> {
        None
    }
}

const fn v1() -> u8 {
    1
}

const fn v2() -> u8 {
    2
}

// ---------------------------------------------------------------------------
// 02 ingestion
// ---------------------------------------------------------------------------

/// What a `crawl.discover` job expands
/// (`docs/02-ingestion-connectors/connector-trait.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Seed {
    /// A bulk dump file. `checkpoint` lets a retried import resume (F-10).
    Dump {
        /// Dump file name or URL understood by the connector.
        file: String,
        /// Opaque resume state written by the import.
        #[serde(default)]
        checkpoint: Option<serde_json::Value>,
    },
    /// A listing page or roster, identified by a connector-specific key.
    Listing {
        /// Listing key (genre letter, label ID, page cursor, …).
        key: String,
    },
    /// A search query.
    Query {
        /// Query text.
        text: String,
        /// Language of the query, when it matters.
        #[serde(default)]
        lang: Option<String>,
    },
    /// A feed URL.
    Feed {
        /// Feed URL.
        url: String,
    },
    /// Everything this connector can find for one known entity.
    Entity {
        /// The entity.
        entity_id: EntityId,
    },
}

/// What a `crawl.fetch` job fetches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FetchRef {
    /// Kind of entity the reference is a profile of.
    pub kind: EntityKind,
    /// External ID in the connector's own ID space.
    #[serde(default)]
    pub external_id: Option<String>,
    /// Explicit URL (page crawlers, tips, reviewer-submitted URLs).
    #[serde(default)]
    pub url: Option<Url>,
    /// Connector-specific hint (e.g. Wikipedia language edition).
    #[serde(default)]
    pub hint: Option<String>,
}

impl FetchRef {
    /// Stable string for dedup keys.
    #[must_use]
    pub fn key(&self) -> String {
        match (&self.external_id, &self.url) {
            (Some(id), _) => format!("{}:{id}:{}", self.kind, self.hint.as_deref().unwrap_or("")),
            (None, Some(u)) => u.as_str().to_owned(),
            (None, None) => format!("{}:?", self.kind),
        }
    }
}

/// `crawl.discover`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrawlDiscover {
    /// Payload schema version.
    #[serde(default = "v1")]
    pub v: u8,
    /// Connector name.
    pub connector: String,
    /// Seed to expand.
    pub seed: Seed,
}

impl JobPayload for CrawlDiscover {
    const KIND: &'static str = kind::CRAWL_DISCOVER;
    const QUEUE: &'static str = queue::FETCH;
    const DEFAULT_PRIORITY: i16 = priority::SCHEDULED;
}

/// `crawl.fetch`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrawlFetch {
    /// Payload schema version.
    #[serde(default = "v1")]
    pub v: u8,
    /// Connector name.
    pub connector: String,
    /// What to fetch.
    #[serde(rename = "ref")]
    pub fetch_ref: FetchRef,
    /// The entity this fetch is for, when known.
    #[serde(default)]
    pub entity_id: Option<EntityId>,
}

impl JobPayload for CrawlFetch {
    const KIND: &'static str = kind::CRAWL_FETCH;
    const QUEUE: &'static str = queue::FETCH;
    const DEFAULT_PRIORITY: i16 = priority::SCHEDULED;

    fn dedup_key(&self) -> Option<String> {
        Some(format!(
            "{}:{}:{}",
            Self::KIND,
            self.connector,
            self.fetch_ref.key()
        ))
    }
}

/// `doc.parse`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocParse {
    /// Payload schema version.
    #[serde(default = "v1")]
    pub v: u8,
    /// The stored document.
    pub doc_id: DocId,
}

impl JobPayload for DocParse {
    const KIND: &'static str = kind::DOC_PARSE;
    const QUEUE: &'static str = queue::CPU;

    fn dedup_key(&self) -> Option<String> {
        Some(format!("{}:{}", Self::KIND, self.doc_id))
    }
}

// ---------------------------------------------------------------------------
// 03 processing
// ---------------------------------------------------------------------------

/// A bulk-import batch for `er.resolve` (F-10: no job per record).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErBatch {
    /// Connector that ran the import.
    pub connector: String,
    /// Import identifier chosen by the connector.
    pub import_id: String,
    /// Resume state.
    #[serde(default)]
    pub checkpoint: Option<serde_json::Value>,
}

/// `er.resolve`: `{entity_id}` or `{batch: {connector, import_id}}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErResolve {
    /// Payload schema version.
    #[serde(default = "v1")]
    pub v: u8,
    /// One entity to resolve.
    #[serde(default)]
    pub entity_id: Option<EntityId>,
    /// Or a whole import batch.
    #[serde(default)]
    pub batch: Option<ErBatch>,
}

impl ErResolve {
    /// Resolve one entity.
    #[must_use]
    pub fn entity(entity_id: EntityId) -> Self {
        Self {
            v: 1,
            entity_id: Some(entity_id),
            batch: None,
        }
    }

    /// Resolve an import batch.
    #[must_use]
    pub fn batch(connector: impl Into<String>, import_id: impl Into<String>) -> Self {
        Self {
            v: 1,
            entity_id: None,
            batch: Some(ErBatch {
                connector: connector.into(),
                import_id: import_id.into(),
                checkpoint: None,
            }),
        }
    }
}

impl JobPayload for ErResolve {
    const KIND: &'static str = kind::ER_RESOLVE;
    const QUEUE: &'static str = queue::CPU;
    const DEFAULT_PRIORITY: i16 = priority::BACKFILL_MAX;

    fn dedup_key(&self) -> Option<String> {
        match (&self.entity_id, &self.batch) {
            (Some(id), _) => Some(format!("{}:{id}", Self::KIND)),
            (None, Some(b)) => Some(format!(
                "{}:batch:{}:{}",
                Self::KIND,
                b.connector,
                b.import_id
            )),
            (None, None) => None,
        }
    }
}

/// `doc.chunk`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocChunk {
    /// Payload schema version.
    #[serde(default = "v1")]
    pub v: u8,
    /// The parsed document.
    pub doc_id: DocId,
}

impl JobPayload for DocChunk {
    const KIND: &'static str = kind::DOC_CHUNK;
    const QUEUE: &'static str = queue::CPU;

    fn dedup_key(&self) -> Option<String> {
        Some(format!("{}:{}", Self::KIND, self.doc_id))
    }
}

/// Which embedding column a `chunk.embed` job writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmbedTarget {
    /// `chunk.embedding`
    #[default]
    Current,
    /// `chunk.embedding_next`, during a re-embed.
    Next,
}

/// `chunk.embed` (payload v2 added `target`). At most 64 chunk IDs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkEmbed {
    /// Payload schema version.
    #[serde(default = "v2")]
    pub v: u8,
    /// Chunks to embed, in ID order.
    pub chunk_ids: Vec<ChunkId>,
    /// Column to write.
    #[serde(default)]
    pub target: EmbedTarget,
}

impl ChunkEmbed {
    /// Maximum chunk IDs per job.
    pub const MAX_IDS: usize = 64;
}

impl JobPayload for ChunkEmbed {
    const KIND: &'static str = kind::CHUNK_EMBED;
    const QUEUE: &'static str = queue::EMBED;
    const DEFAULT_PRIORITY: i16 = priority::SCHEDULED;

    fn dedup_key(&self) -> Option<String> {
        let first = self.chunk_ids.first()?;
        let suffix = match self.target {
            EmbedTarget::Current => "",
            EmbedTarget::Next => ":next",
        };
        Some(format!(
            "{}:{first}:{}{suffix}",
            Self::KIND,
            self.chunk_ids.len()
        ))
    }
}

// ---------------------------------------------------------------------------
// 04 analysis
// ---------------------------------------------------------------------------

crate::enums::string_enum!(
    /// Why an `analysis.run` was enqueued (`00/data-flow.md`).
    AnalysisTrigger("text") {
        PublicRequest => "public_request",
        Staff => "staff",
        CrossReference => "cross_reference",
        NewEvidence => "new_evidence",
        Schedule => "schedule",
        Backfill => "backfill",
        VersionChange => "version_change",
    }
);

impl AnalysisTrigger {
    /// Default priority for the trigger.
    #[must_use]
    pub const fn priority(&self) -> i16 {
        match self {
            Self::Staff => priority::STAFF,
            Self::PublicRequest => priority::PUBLIC_REQUEST,
            Self::CrossReference => priority::CROSS_REFERENCE,
            Self::NewEvidence => priority::NEW_EVIDENCE,
            Self::Schedule => priority::SCHEDULED,
            Self::Backfill => 20,
            Self::VersionChange => priority::VERSION_CHANGE,
        }
    }
}

/// `analysis.run`. Incremental: only chunks past the watermark or with a
/// changed stage-model version go through the chain.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalysisRun {
    /// Payload schema version.
    #[serde(default = "v1")]
    pub v: u8,
    /// Entity to analyse.
    pub entity_id: EntityId,
    /// Why.
    pub trigger: AnalysisTrigger,
    /// Pre-allocated run ID (eval harness, staff re-run).
    #[serde(default)]
    pub run_id: Option<RunId>,
}

impl AnalysisRun {
    /// A run for `entity_id`.
    #[must_use]
    pub fn new(entity_id: EntityId, trigger: AnalysisTrigger) -> Self {
        Self {
            v: 1,
            entity_id,
            trigger,
            run_id: None,
        }
    }
}

impl JobPayload for AnalysisRun {
    const KIND: &'static str = kind::ANALYSIS_RUN;
    const QUEUE: &'static str = queue::ANALYSIS;

    fn dedup_key(&self) -> Option<String> {
        Some(format!("{}:{}", Self::KIND, self.entity_id))
    }
}

/// `assessment.score`. Also computes the temporal block and builds the
/// template summary.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssessmentScore {
    /// Payload schema version.
    #[serde(default = "v1")]
    pub v: u8,
    /// Entity to score.
    pub entity_id: EntityId,
    /// The run that produced new claims; `None` for a pure re-score.
    #[serde(default)]
    pub run_id: Option<RunId>,
    /// Free-text reason carried into the rule trace (`rescore`,
    /// `claim_review`, `association_change`, `version_change`, …).
    #[serde(default)]
    pub reason: Option<String>,
}

impl AssessmentScore {
    /// A re-score of `entity_id`.
    #[must_use]
    pub fn new(entity_id: EntityId) -> Self {
        Self {
            v: 1,
            entity_id,
            run_id: None,
            reason: None,
        }
    }
}

impl JobPayload for AssessmentScore {
    const KIND: &'static str = kind::ASSESSMENT_SCORE;
    const QUEUE: &'static str = queue::CPU;

    fn dedup_key(&self) -> Option<String> {
        Some(format!("{}:{}", Self::KIND, self.entity_id))
    }
}

/// `assessment.publish_or_queue`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssessmentPublishOrQueue {
    /// Payload schema version.
    #[serde(default = "v1")]
    pub v: u8,
    /// The draft assessment.
    pub assessment_id: AssessmentId,
}

impl JobPayload for AssessmentPublishOrQueue {
    const KIND: &'static str = kind::ASSESSMENT_PUBLISH_OR_QUEUE;
    const QUEUE: &'static str = queue::CPU;

    fn dedup_key(&self) -> Option<String> {
        Some(format!("{}:{}", Self::KIND, self.assessment_id))
    }
}

// ---------------------------------------------------------------------------
// 07 learning loop
// ---------------------------------------------------------------------------

/// `teacher.sample`: picks chunks by sampling stream and writes `train_label`
/// rows with `status = queued`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeacherSample {
    /// Payload schema version.
    #[serde(default = "v1")]
    pub v: u8,
    /// The night being sampled for, `YYYY-MM-DD`.
    pub night: String,
}

impl JobPayload for TeacherSample {
    const KIND: &'static str = kind::TEACHER_SAMPLE;
    const QUEUE: &'static str = queue::MAINT;
    const DEFAULT_PRIORITY: i16 = priority::HOUSEKEEPING;

    fn dedup_key(&self) -> Option<String> {
        Some(format!("{}:{}", Self::KIND, self.night))
    }
}

/// `teacher.label`. Needs GPU mode `teacher`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeacherLabel {
    /// Payload schema version.
    #[serde(default = "v1")]
    pub v: u8,
    /// Queued labels to fill.
    pub train_label_ids: Vec<TrainLabelId>,
}

impl JobPayload for TeacherLabel {
    const KIND: &'static str = kind::TEACHER_LABEL;
    const QUEUE: &'static str = queue::GPU;
    const DEFAULT_PRIORITY: i16 = priority::SCHEDULED;

    fn dedup_key(&self) -> Option<String> {
        let first = self.train_label_ids.first()?;
        Some(format!(
            "{}:{first}:{}",
            Self::KIND,
            self.train_label_ids.len()
        ))
    }
}

/// `model.train`. Needs GPU mode `training`; runs the `trainer` container.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelTrain {
    /// Payload schema version.
    #[serde(default = "v1")]
    pub v: u8,
    /// Stage to train.
    pub stage: StageRole,
}

impl JobPayload for ModelTrain {
    const KIND: &'static str = kind::MODEL_TRAIN;
    const QUEUE: &'static str = queue::GPU;
    const DEFAULT_PRIORITY: i16 = priority::SCHEDULED;
    const MAX_ATTEMPTS: i16 = 2;

    fn dedup_key(&self) -> Option<String> {
        Some(format!("{}:{}", Self::KIND, self.stage))
    }
}

/// `model.evaluate`: the promotion gate P1–P6. Needs GPU mode `inference`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEvaluate {
    /// Payload schema version.
    #[serde(default = "v1")]
    pub v: u8,
    /// `model_version.version` of the candidate.
    pub model_version: String,
}

impl JobPayload for ModelEvaluate {
    const KIND: &'static str = kind::MODEL_EVALUATE;
    const QUEUE: &'static str = queue::GPU;
    const DEFAULT_PRIORITY: i16 = priority::SCHEDULED;
    const MAX_ATTEMPTS: i16 = 3;

    fn dedup_key(&self) -> Option<String> {
        Some(format!("{}:{}", Self::KIND, self.model_version))
    }
}

/// GPU mode a `gpu`-queue kind needs. The `gpu` consumer leases only kinds
/// whose mode matches the current one.
#[must_use]
pub fn gpu_mode_for_kind(kind: &str) -> Option<GpuMode> {
    match kind {
        kind::TEACHER_LABEL => Some(GpuMode::Teacher),
        kind::MODEL_TRAIN => Some(GpuMode::Training),
        kind::MODEL_EVALUATE => Some(GpuMode::Inference),
        _ => None,
    }
}

/// The `gpu`-queue kinds that may be leased in `mode`.
#[must_use]
pub fn gpu_kinds_for_mode(mode: GpuMode) -> &'static [&'static str] {
    match mode {
        GpuMode::Inference => &[kind::MODEL_EVALUATE],
        GpuMode::Teacher => &[kind::TEACHER_LABEL],
        GpuMode::Training => &[kind::MODEL_TRAIN],
    }
}

// ---------------------------------------------------------------------------
// Maintenance
// ---------------------------------------------------------------------------

/// Payload of every `maint.*` job: a version and free-form arguments. Each
/// handler documents the arguments it reads; all of them work with `{}`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MaintPayload {
    /// Payload schema version.
    #[serde(default = "v1")]
    pub v: u8,
    /// Handler-specific arguments.
    #[serde(flatten)]
    pub args: serde_json::Map<String, serde_json::Value>,
}

impl MaintPayload {
    /// An empty payload.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            v: 1,
            args: serde_json::Map::new(),
        }
    }

    /// A string argument.
    #[must_use]
    pub fn str_arg(&self, key: &str) -> Option<&str> {
        self.args.get(key).and_then(serde_json::Value::as_str)
    }

    /// An integer argument.
    #[must_use]
    pub fn i64_arg(&self, key: &str) -> Option<i64> {
        self.args.get(key).and_then(serde_json::Value::as_i64)
    }

    /// Adds an argument.
    #[must_use]
    pub fn with(mut self, key: &str, value: impl Into<serde_json::Value>) -> Self {
        self.args.insert(key.to_owned(), value.into());
        self
    }
}

/// Default backoff for a retry: `min(30 s × 2^attempts, 6 h)` with ±20%
/// jitter. `attempts` is the number of attempts already made (≥ 1).
#[must_use]
pub fn default_backoff(attempts: i16) -> Duration {
    let exp = u32::try_from(attempts.clamp(0, 20)).unwrap_or(0);
    let base = 30f64 * 2f64.powi(i32::try_from(exp).unwrap_or(0));
    let capped = base.min(6.0 * 3600.0);
    let jitter = 0.8 + fastrand::f64() * 0.4;
    Duration::from_secs_f64(capped * jitter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_is_bounded() {
        for attempts in 0..30 {
            let d = default_backoff(attempts).as_secs_f64();
            assert!(d >= 30.0 * 0.8 - 1e-6);
            assert!(d <= 6.0 * 3600.0 * 1.2 + 1e-6);
        }
        assert!(default_backoff(1).as_secs_f64() <= 60.0 * 1.2 + 1e-6);
    }

    #[test]
    fn dedup_keys() {
        let e = EntityId::new();
        assert_eq!(
            AnalysisRun::new(e, AnalysisTrigger::NewEvidence)
                .dedup_key()
                .unwrap(),
            format!("analysis.run:{e}")
        );
        assert!(ErResolve {
            v: 1,
            entity_id: None,
            batch: None
        }
        .dedup_key()
        .is_none());
    }

    #[test]
    fn crawl_fetch_uses_ref_key() {
        let p = CrawlFetch {
            v: 1,
            connector: "musicbrainz".into(),
            fetch_ref: FetchRef {
                kind: EntityKind::Band,
                external_id: Some("abc".into()),
                url: None,
                hint: None,
            },
            entity_id: None,
        };
        let json = serde_json::to_value(&p).unwrap();
        assert!(json.get("ref").is_some());
        assert_eq!(p.dedup_key().unwrap(), "crawl.fetch:musicbrainz:band:abc:");
    }

    #[test]
    fn gpu_kinds_match_modes() {
        for mode in GpuMode::ALL {
            for k in gpu_kinds_for_mode(*mode) {
                assert_eq!(gpu_mode_for_kind(k), Some(*mode));
            }
        }
    }

    #[test]
    fn maint_payload_accepts_empty_object() {
        let p: MaintPayload = serde_json::from_str("{}").unwrap();
        assert_eq!(p.v, 1);
        assert!(p.args.is_empty());
    }
}
