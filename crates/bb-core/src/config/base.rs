//! Foundation config sections (owner: 01).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{check, is_http_url, string_or_seq, Config, Profile, Secret};
use crate::enums::ReviewMode;
use crate::jobs::queue;
use crate::time::parse_window;

// ---------------------------------------------------------------------------
// [database]
// ---------------------------------------------------------------------------

/// `[database]`. URLs carry passwords, so they are secrets and normally come
/// from the secrets file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DatabaseConfig {
    /// Main connection URL of this process (role `bb_worker` for the worker
    /// and CLI).
    pub url: Secret,
    /// Role `bb_api_public` (API only).
    pub public_url: Secret,
    /// Role `bb_api_admin` (API only).
    pub admin_url: Secret,
    /// Role `bb_owner`, used only by `bb-cli db migrate`.
    pub owner_url: Secret,
    /// Pool size of the main pool (worker 20, cli 5).
    pub max_connections: u32,
    /// Pool size of the API's public pool.
    pub public_max_connections: u32,
    /// Pool size of the API's admin pool.
    pub admin_max_connections: u32,
    /// `statement_timeout` for worker connections.
    pub statement_timeout_ms: u64,
    /// `statement_timeout` for API connections.
    pub api_statement_timeout_ms: u64,
    /// `idle_in_transaction_session_timeout`.
    pub idle_in_tx_timeout_ms: u64,
    /// How long to wait for a pooled connection.
    pub acquire_timeout_secs: u64,
    /// Skip the start-up check that the migration version matches the binary.
    pub skip_migration_check: bool,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            url: Secret::default(),
            public_url: Secret::default(),
            admin_url: Secret::default(),
            owner_url: Secret::default(),
            max_connections: 20,
            public_max_connections: 10,
            admin_max_connections: 5,
            statement_timeout_ms: 30_000,
            api_statement_timeout_ms: 5_000,
            idle_in_tx_timeout_ms: 60_000,
            acquire_timeout_secs: 10,
            skip_migration_check: false,
        }
    }
}

impl DatabaseConfig {
    pub(crate) fn validate(&self, cfg: &Config, problems: &mut Vec<String>) {
        check(
            problems,
            self.max_connections > 0,
            "database.max_connections must be > 0",
        );
        check(
            problems,
            self.statement_timeout_ms > 0,
            "database.statement_timeout_ms must be > 0",
        );
        if cfg.profile.is_live() {
            check(
                problems,
                !self.url.is_placeholder(),
                "database.url is unset or still a placeholder",
            );
            check(
                problems,
                !self.skip_migration_check,
                "database.skip_migration_check is not allowed in personal/prod",
            );
        }
    }
}

// ---------------------------------------------------------------------------
// [object_store]
// ---------------------------------------------------------------------------

/// Bucket names.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BucketNames {
    /// Raw snapshots (content-addressed).
    pub snapshots: String,
    /// Rebuildable hand-overs.
    pub derived: String,
    /// Eval runs and reports.
    pub exports: String,
    /// Trained model artefacts.
    pub models: String,
}

impl Default for BucketNames {
    fn default() -> Self {
        Self {
            snapshots: "snapshots".into(),
            derived: "derived".into(),
            exports: "exports".into(),
            models: "models".into(),
        }
    }
}

/// `[object_store]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ObjectStoreConfig {
    /// `s3://` (Garage), `file:///dir` or `memory://`.
    pub url: String,
    /// S3 endpoint, e.g. `http://objstore:3900`. Required for `s3://`.
    pub endpoint: Option<String>,
    /// S3 region (`garage`).
    pub region: String,
    /// Path-style addressing (Garage needs it).
    pub path_style: bool,
    /// Bucket names.
    pub buckets: BucketNames,
    /// Cap on the `snapshots` bucket in bytes, enforced by
    /// `maint.snapshot_evict` (default 1 TB).
    pub snapshot_cap_bytes: u64,
}

impl Default for ObjectStoreConfig {
    fn default() -> Self {
        Self {
            url: "memory://".into(),
            endpoint: None,
            region: "garage".into(),
            path_style: true,
            buckets: BucketNames::default(),
            snapshot_cap_bytes: 1_000_000_000_000,
        }
    }
}

impl ObjectStoreConfig {
    pub(crate) fn validate(&self, cfg: &Config, problems: &mut Vec<String>) {
        let known = ["s3://", "file://", "memory://"]
            .iter()
            .any(|p| self.url.starts_with(p));
        check(
            problems,
            known,
            "object_store.url must start with s3://, file:// or memory://",
        );
        if self.url.starts_with("s3://") {
            check(
                problems,
                self.endpoint.as_deref().is_some_and(is_http_url),
                "object_store.endpoint must be an http(s) URL for s3://",
            );
            if cfg.profile.is_live() {
                check(
                    problems,
                    !cfg.secrets.s3_access_key.is_placeholder()
                        && !cfg.secrets.s3_secret_key.is_placeholder(),
                    "secrets.s3_access_key / s3_secret_key are unset or placeholders",
                );
            }
        }
        if cfg.profile.is_live() {
            check(
                problems,
                !self.url.starts_with("memory://"),
                "object_store.url = memory:// is not allowed in personal/prod",
            );
        }
    }
}

// ---------------------------------------------------------------------------
// [queue]
// ---------------------------------------------------------------------------

/// Settings of one queue.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueSettings {
    /// Concurrent handlers.
    pub concurrency: u32,
    /// Lease length in seconds; handlers heartbeat every third of it.
    pub lease_secs: u64,
}

/// `[queue]` (`docs/01-foundation-data-model/job-queue.md`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QueueConfig {
    /// `fetch`: 8 concurrent, 2 min lease.
    pub fetch: QueueSettings,
    /// `cpu`: 2 concurrent, 5 min lease.
    pub cpu: QueueSettings,
    /// `embed`: 1 concurrent, 10 min lease.
    pub embed: QueueSettings,
    /// `analysis`: 1 concurrent, 10 min lease.
    pub analysis: QueueSettings,
    /// `gpu`: 1 concurrent, 15 min lease.
    pub gpu: QueueSettings,
    /// `maint`: 1 concurrent, 30 min lease.
    pub maint: QueueSettings,
    /// Idle poll interval when no `NOTIFY` arrives.
    pub poll_interval_secs: u64,
    /// Sweeper interval (expired leases, vacuum).
    pub sweep_interval_secs: u64,
    /// Scheduler tick interval (age promotion, due crawls, maint plans).
    pub scheduler_tick_secs: u64,
    /// `done` jobs older than this are deleted.
    pub done_retention_days: u32,
    /// Age-promotion threshold: `ready` jobs older than this gain priority.
    pub age_promotion_hours: u32,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            fetch: QueueSettings {
                concurrency: 8,
                lease_secs: 120,
            },
            cpu: QueueSettings {
                concurrency: 2,
                lease_secs: 300,
            },
            embed: QueueSettings {
                concurrency: 1,
                lease_secs: 600,
            },
            analysis: QueueSettings {
                concurrency: 1,
                lease_secs: 600,
            },
            gpu: QueueSettings {
                concurrency: 1,
                lease_secs: 900,
            },
            maint: QueueSettings {
                concurrency: 1,
                lease_secs: 1800,
            },
            poll_interval_secs: 5,
            sweep_interval_secs: 30,
            scheduler_tick_secs: 60,
            done_retention_days: 7,
            age_promotion_hours: 24,
        }
    }
}

impl QueueConfig {
    /// Settings for a queue by name.
    #[must_use]
    pub fn settings(&self, name: &str) -> Option<QueueSettings> {
        Some(match name {
            queue::FETCH => self.fetch,
            queue::CPU => self.cpu,
            queue::EMBED => self.embed,
            queue::ANALYSIS => self.analysis,
            queue::GPU => self.gpu,
            queue::MAINT => self.maint,
            _ => return None,
        })
    }

    pub(crate) fn validate(&self, _cfg: &Config, problems: &mut Vec<String>) {
        for name in queue::ALL {
            if let Some(s) = self.settings(name) {
                check(
                    problems,
                    s.concurrency > 0,
                    format!("queue.{name}.concurrency must be > 0"),
                );
                check(
                    problems,
                    s.lease_secs >= 30,
                    format!("queue.{name}.lease_secs must be >= 30"),
                );
            }
        }
        check(
            problems,
            self.gpu.concurrency == 1,
            "queue.gpu.concurrency must be 1 (one GPU mode at a time)",
        );
        check(
            problems,
            self.poll_interval_secs > 0,
            "queue.poll_interval_secs must be > 0",
        );
    }
}

// ---------------------------------------------------------------------------
// [worker]
// ---------------------------------------------------------------------------

/// `[worker]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkerConfig {
    /// Queues this process consumes (`BB_WORKER__QUEUES=fetch,cpu,…`).
    #[serde(deserialize_with = "string_or_seq")]
    pub queues: Vec<String>,
    /// Whether this process runs the GPU scheduler and the scheduler tick.
    /// Exactly one worker process may.
    pub leader: bool,
    /// Bind address of `/healthz`, `/readyz`, `/metrics`.
    pub health_bind: String,
    /// Scratch directory for dump downloads (`worker-tmp`).
    pub tmp_dir: String,
    /// Stable worker name for `job.locked_by`; defaults to host name + pid.
    pub name: Option<String>,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            queues: queue::ALL.iter().map(|s| (*s).to_owned()).collect(),
            leader: true,
            health_bind: "0.0.0.0:9100".into(),
            tmp_dir: "/var/tmp/blacklist".into(),
            name: None,
        }
    }
}

impl WorkerConfig {
    pub(crate) fn validate(&self, _cfg: &Config, problems: &mut Vec<String>) {
        for q in &self.queues {
            check(
                problems,
                queue::ALL.contains(&q.as_str()),
                format!("worker.queues: unknown queue {q}"),
            );
        }
        if self.queues.iter().any(|q| q == queue::GPU) {
            check(
                problems,
                self.leader,
                "worker.queues contains gpu, which requires worker.leader = true",
            );
        }
    }
}

// ---------------------------------------------------------------------------
// [inference.*]
// ---------------------------------------------------------------------------

/// One llama.cpp model server (`embed` or `rerank`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelServerConfig {
    /// Base URL, e.g. `http://embed:8081`.
    pub base_url: String,
    /// Model name as sent in requests and used in version stamps.
    pub model: String,
    /// SHA-256 of the GGUF file (from `deploy/models.lock`), for the stamp.
    pub sha256: String,
    /// Inputs per HTTP request.
    pub batch: usize,
    /// Request timeout.
    pub timeout_secs: u64,
}

/// `[inference]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InferenceConfig {
    /// bge-m3 embeddings (CPU).
    pub embed: ModelServerConfig,
    /// bge-reranker-v2-m3 (CPU).
    pub rerank: ModelServerConfig,
    /// Expected embedding dimension.
    pub embed_dim: usize,
    /// Use deterministic in-process fakes instead of the model servers
    /// (dev and tests only).
    pub fake: bool,
}

impl Default for ModelServerConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            model: String::new(),
            sha256: String::new(),
            batch: 16,
            timeout_secs: 120,
        }
    }
}

impl Default for InferenceConfig {
    fn default() -> Self {
        Self {
            embed: ModelServerConfig {
                base_url: "http://localhost:8081".into(),
                model: "bge-m3".into(),
                ..ModelServerConfig::default()
            },
            rerank: ModelServerConfig {
                base_url: "http://localhost:8082".into(),
                model: "bge-reranker-v2-m3".into(),
                batch: 100,
                ..ModelServerConfig::default()
            },
            embed_dim: 1024,
            fake: false,
        }
    }
}

impl InferenceConfig {
    pub(crate) fn validate(&self, cfg: &Config, problems: &mut Vec<String>) {
        check(
            problems,
            is_http_url(&self.embed.base_url),
            "inference.embed.base_url must be an http(s) URL",
        );
        check(
            problems,
            is_http_url(&self.rerank.base_url),
            "inference.rerank.base_url must be an http(s) URL",
        );
        check(
            problems,
            self.embed.batch > 0,
            "inference.embed.batch must be > 0",
        );
        check(
            problems,
            self.embed_dim == 1024,
            "inference.embed_dim must be 1024 (halfvec(1024))",
        );
        if cfg.profile.is_live() {
            check(
                problems,
                !self.fake,
                "inference.fake is not allowed in personal/prod",
            );
        }
    }
}

// ---------------------------------------------------------------------------
// [chain]
// ---------------------------------------------------------------------------

/// Which execution provider the run-time chain uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChainProvider {
    /// CUDA in `inference` GPU mode when available, CPU otherwise.
    #[default]
    Auto,
    /// Always CUDA (fails to load without it).
    Cuda,
    /// Always the CPU provider (INT8 models).
    Cpu,
}

/// `[chain]`: the run-time S1–S6 models. The active version per stage comes
/// from the `model_version` registry, not from config.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChainConfig {
    /// Execution provider policy.
    pub provider: ChainProvider,
    /// Intra-op threads for the CPU provider.
    pub cpu_threads: usize,
    /// Batch size for the sequence and pair classifiers.
    pub batch_size: usize,
    /// Batch size for the span tagger.
    pub tag_batch_size: usize,
    /// Encoder window in tokens (fixed by the models).
    pub max_tokens: usize,
    /// Local directory where artefacts from the `models` bucket are cached.
    pub cache_dir: String,
    /// Path of `deploy/models.lock` (hashes of third-party model files).
    pub models_lock: String,
    /// Threshold overrides by name (`theta_1`, `theta_sup`, `theta_tr`, …).
    /// Defaults come from each model's `calibration.json`.
    pub thresholds: BTreeMap<String, f32>,
    /// Use deterministic fake stage models (dev and tests only).
    pub fake: bool,
}

impl Default for ChainConfig {
    fn default() -> Self {
        Self {
            provider: ChainProvider::Auto,
            cpu_threads: 4,
            batch_size: 16,
            tag_batch_size: 8,
            max_tokens: 512,
            cache_dir: "/var/cache/blacklist/models".into(),
            models_lock: "deploy/models.lock".into(),
            thresholds: BTreeMap::new(),
            fake: false,
        }
    }
}

impl ChainConfig {
    pub(crate) fn validate(&self, cfg: &Config, problems: &mut Vec<String>) {
        check(
            problems,
            self.cpu_threads > 0,
            "chain.cpu_threads must be > 0",
        );
        check(
            problems,
            self.batch_size > 0 && self.tag_batch_size > 0,
            "chain batch sizes must be > 0",
        );
        check(
            problems,
            self.max_tokens == 512,
            "chain.max_tokens is fixed at 512 by the models",
        );
        for (k, v) in &self.thresholds {
            check(
                problems,
                (0.0..=1.0).contains(v),
                format!("chain.thresholds.{k} must be within 0..=1"),
            );
        }
        if cfg.profile.is_live() {
            check(
                problems,
                !self.fake,
                "chain.fake is not allowed in personal/prod",
            );
        }
    }
}

// ---------------------------------------------------------------------------
// [gpu]
// ---------------------------------------------------------------------------

/// `[gpu.schedule]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GpuSchedule {
    /// Overnight teacher window, `HH:MM-HH:MM` in local time.
    pub teacher_window: String,
    /// Offset of local time from UTC in minutes (the window is local).
    pub utc_offset_minutes: i32,
    /// Chunks the teacher labels per night.
    pub teacher_quota_chunks: u32,
    /// Longest a training job may hold the GPU.
    pub training_max_minutes: u32,
}

impl Default for GpuSchedule {
    fn default() -> Self {
        Self {
            teacher_window: "01:00-07:00".into(),
            utc_offset_minutes: 0,
            teacher_quota_chunks: 4000,
            training_max_minutes: 240,
        }
    }
}

/// `[gpu]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GpuConfig {
    /// Whether a GPU is expected at all. `false` means there is no card to
    /// share: the GPU scheduler does not run, the chain stays on the CPU,
    /// `model.evaluate` is always leased, `teacher.label` only with
    /// `[teacher] stub = true`, and `model.train` is left unleased (the
    /// trainer container is only ever started by `bb-gpu-agent`).
    pub enabled: bool,
    /// Windows and quotas.
    pub schedule: GpuSchedule,
    /// How long to wait for `bb-gpu-agent` to confirm a mode switch.
    pub agent_timeout_secs: u64,
}

impl Default for GpuConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            schedule: GpuSchedule::default(),
            agent_timeout_secs: 180,
        }
    }
}

impl GpuConfig {
    pub(crate) fn validate(&self, _cfg: &Config, problems: &mut Vec<String>) {
        check(
            problems,
            parse_window(&self.schedule.teacher_window).is_ok(),
            "gpu.schedule.teacher_window must be HH:MM-HH:MM",
        );
        check(
            problems,
            (-14 * 60..=14 * 60).contains(&self.schedule.utc_offset_minutes),
            "gpu.schedule.utc_offset_minutes out of range",
        );
    }
}

// ---------------------------------------------------------------------------
// [scorer]
// ---------------------------------------------------------------------------

/// How the tier is proposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ScorerMode {
    /// Hard rules only (until a scorer has passed the gate).
    #[default]
    #[serde(rename = "rules-only")]
    RulesOnly,
    /// Rules wrap the ONNX scorer.
    #[serde(rename = "model")]
    Model,
}

/// `[scorer]`. In `model` mode the active registry row with role `scorer`
/// is used; `path` overrides it with a local directory holding `scorer.onnx`,
/// `calibration.json` and `feature_spec.json` (eval, tests).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScorerConfig {
    /// Mode.
    pub mode: ScorerMode,
    /// Local artefact directory override.
    pub path: Option<String>,
}

impl ScorerConfig {
    #[allow(clippy::unused_self)] // same signature as every other section
    pub(crate) fn validate(&self, _cfg: &Config, _problems: &mut Vec<String>) {}
}

// ---------------------------------------------------------------------------
// [review]
// ---------------------------------------------------------------------------

/// `[review.spot_checks]`: items issued per week.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpotCheckConfig {
    /// Random T0 bands.
    pub t0: u32,
    /// Random T2 bands.
    pub t2: u32,
    /// Hard negatives (pagan, war, satanic themes; namesakes).
    pub hard_negative: u32,
    /// Teacher-vs-student disagreements.
    pub disagreement: u32,
    /// Days after which an unanswered item expires.
    pub expire_days: u32,
}

impl Default for SpotCheckConfig {
    fn default() -> Self {
        Self {
            t0: 5,
            t2: 3,
            hard_negative: 4,
            disagreement: 8,
            expire_days: 14,
        }
    }
}

/// `[review]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReviewConfig {
    /// `before`: T1/T3/T4 wait for review. `after`: published unreviewed and
    /// reviewed on the results map (G-14; personal profile only).
    pub mode: ReviewMode,
    /// Whether a second reviewer must approve T4 (public deployments).
    pub t4_second_approval: bool,
    /// Weekly spot checks.
    pub spot_checks: SpotCheckConfig,
}

impl Default for ReviewConfig {
    fn default() -> Self {
        Self {
            mode: ReviewMode::Before,
            t4_second_approval: false,
            spot_checks: SpotCheckConfig::default(),
        }
    }
}

impl ReviewConfig {
    pub(crate) fn validate(&self, cfg: &Config, problems: &mut Vec<String>) {
        if cfg.profile == Profile::Prod {
            check(
                problems,
                self.mode == ReviewMode::Before,
                "review.mode = \"after\" is refused in prod (G-14)",
            );
        }
    }
}

// ---------------------------------------------------------------------------
// [telemetry]
// ---------------------------------------------------------------------------

/// Log output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    /// JSON lines to stdout (containers).
    #[default]
    Json,
    /// Human-readable (local development).
    Pretty,
}

/// `[telemetry]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TelemetryConfig {
    /// `tracing` filter directive, e.g. `info,bb=debug`.
    pub log_level: String,
    /// Log format.
    pub log_format: LogFormat,
    /// Optional OTLP endpoint for traces (not wired in v1; logged if set).
    pub otlp_endpoint: Option<String>,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self {
            log_level: "info".into(),
            log_format: LogFormat::Json,
            otlp_endpoint: None,
        }
    }
}

impl TelemetryConfig {
    pub(crate) fn validate(&self, _cfg: &Config, problems: &mut Vec<String>) {
        check(
            problems,
            !self.log_level.trim().is_empty(),
            "telemetry.log_level must not be empty",
        );
    }
}

// ---------------------------------------------------------------------------
// secrets
// ---------------------------------------------------------------------------

/// `secrets:` from `config/secrets.enc.yaml`, decrypted by sops into
/// `/run/secrets/bb.yaml` (tmpfs). Never in environment variables listed in
/// Compose files, never in images, never in logs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Secrets {
    /// Garage access key.
    pub s3_access_key: Secret,
    /// Garage secret key.
    pub s3_secret_key: Secret,
    /// Discogs personal access token.
    pub discogs_token: Secret,
    /// Last.fm API key.
    pub lastfm_key: Secret,
    /// Reddit OAuth client ID.
    pub reddit_client_id: Secret,
    /// Reddit OAuth client secret.
    pub reddit_client_secret: Secret,
    /// Bluesky handle of the service account.
    pub bluesky_handle: Secret,
    /// Bluesky app password.
    pub bluesky_app_password: Secret,
    /// OIDC client secret (`bb-api` ↔ Authelia).
    pub oidc_client_secret: Secret,
    /// Session signing key (hex, 64 bytes).
    pub session_key: Secret,
    /// Previous session signing key, accepted for 24 h after a rotation.
    pub session_key_previous: Secret,
    /// HMAC key for proof-of-work challenges.
    pub challenge_hmac_key: Secret,
    /// HMAC key for signed pagination cursors.
    pub cursor_key: Secret,
    /// Key for the keyed hash of staff IPs in the audit log.
    pub audit_ip_key: Secret,
    /// Data key for dispute contact emails (hex, 32 bytes; XChaCha20-Poly1305).
    pub contact_enc_key: Secret,
    /// Daily salt seed for `analysis_request.client_hash`.
    pub client_hash_key: Secret,
}
