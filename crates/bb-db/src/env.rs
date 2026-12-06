//! The shared environment handed to every job handler and CLI command: the
//! config, the pool, the buckets, the clock and the model handles.

use std::sync::Arc;
use std::time::Duration;

use bb_core::config::{Config, Profile};
use bb_core::inference::embed::HttpEmbedder;
use bb_core::inference::fake::{fake_chain, FakeEmbedder, FakeReranker};
use bb_core::inference::rerank::HttpReranker;
use bb_core::inference::teacher::{HttpTeacher, RecordedTeacher};
use bb_core::inference::{
    ChainHandle, ChainModels, CpuModelGate, Embedder, ModelHttp, Reranker, ScorerHandle,
    TeacherModel,
};
use bb_core::objects::Buckets;
use bb_core::taxonomy::Wording;
use bb_core::time::{Clock, SystemClock};
use bb_core::Result;

use crate::pool::{self, DbRole};
use crate::PgPool;

/// Everything a handler needs. Cheap to clone.
#[derive(Clone)]
pub struct Env {
    /// Validated configuration.
    pub cfg: Arc<Config>,
    /// Database pool (role `bb_worker`).
    pub pool: PgPool,
    /// Object-store buckets.
    pub buckets: Buckets,
    /// Source of "now" (fixed in the `eval` profile and in tests).
    pub clock: Arc<dyn Clock>,
    /// The run-time chain S1–S6; swapped on promotion and GPU-mode changes.
    pub chain: ChainHandle,
    /// The scorer model, when `[scorer] mode = "model"` and one is active.
    pub scorer: ScorerHandle,
    /// bge-m3 embeddings (CPU server, or a fake).
    pub embedder: Arc<dyn Embedder>,
    /// bge-reranker (CPU server, or a fake).
    pub reranker: Arc<dyn Reranker>,
    /// The offline teacher; only `teacher.*` jobs use it.
    pub teacher: Arc<dyn TeacherModel>,
    /// Keeps embedding backfill out of the way of reranks.
    pub cpu_gate: Arc<CpuModelGate>,
    /// The public wording contract.
    pub wording: Arc<Wording>,
}

impl std::fmt::Debug for Env {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Env")
            .field("profile", &self.cfg.profile)
            .field("chain", &self.chain)
            .field("embed_model", &self.embedder.model_stamp())
            .finish_non_exhaustive()
    }
}

impl Env {
    /// Connects to the database as `bb_worker`, opens the buckets and builds
    /// the model clients from the config. The chain starts as the fake chain
    /// when `[chain] fake = true` and empty otherwise; `bb-worker` loads the
    /// promoted models into it.
    pub async fn connect(cfg: Config, app_name: &str) -> Result<Self> {
        let pool = pool::connect(&cfg.database, DbRole::Worker, app_name).await?;
        Self::with_pool(cfg, pool)
    }

    /// As [`Env::connect`] with an existing pool.
    pub fn with_pool(cfg: Config, pool: PgPool) -> Result<Self> {
        let buckets = Buckets::from_config(&cfg.object_store, &cfg.secrets)?;
        let wording = Wording::load(&Self::config_dir())?;

        let mut bases: Vec<&str> = vec![
            &cfg.inference.embed.base_url,
            &cfg.inference.rerank.base_url,
        ];
        if !cfg.teacher.base_url.is_empty() {
            bases.push(&cfg.teacher.base_url);
        }
        let (embedder, reranker): (Arc<dyn Embedder>, Arc<dyn Reranker>) = if cfg.inference.fake {
            (
                Arc::new(FakeEmbedder::new(cfg.inference.embed_dim)),
                Arc::new(FakeReranker),
            )
        } else {
            let embed_http = ModelHttp::new(
                &bases,
                Duration::from_secs(cfg.inference.embed.timeout_secs.max(1)),
            )?;
            let rerank_http = ModelHttp::new(
                &bases,
                Duration::from_secs(cfg.inference.rerank.timeout_secs.max(1)),
            )?;
            (
                Arc::new(HttpEmbedder::new(
                    embed_http,
                    &cfg.inference.embed,
                    cfg.inference.embed_dim,
                )),
                Arc::new(HttpReranker::new(rerank_http, &cfg.inference.rerank)),
            )
        };
        let teacher: Arc<dyn TeacherModel> = if cfg.teacher.stub || cfg.teacher.base_url.is_empty()
        {
            Arc::new(RecordedTeacher::new(
                format!("{}@stub", cfg.teacher.model),
                None,
            ))
        } else {
            let http =
                ModelHttp::new(&bases, Duration::from_secs(cfg.teacher.timeout_secs.max(1)))?;
            Arc::new(HttpTeacher::new(
                http,
                &cfg.teacher.base_url,
                &cfg.teacher.model,
                &cfg.teacher.sha256,
            ))
        };
        let chain = ChainHandle::new(if cfg.chain.fake {
            fake_chain()
        } else {
            ChainModels::default()
        });
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);

        Ok(Self {
            cfg: Arc::new(cfg),
            pool,
            buckets,
            clock,
            chain,
            scorer: ScorerHandle::default(),
            embedder,
            reranker,
            teacher,
            cpu_gate: Arc::new(CpuModelGate::new()),
            wording: Arc::new(wording),
        })
    }

    /// Replaces the clock (tests, the `eval` profile).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Replaces the teacher (tests and the eval harness inject recordings).
    #[must_use]
    pub fn with_teacher(mut self, teacher: Arc<dyn TeacherModel>) -> Self {
        self.teacher = teacher;
        self
    }

    /// Whether this deployment serves real users.
    #[must_use]
    pub fn is_live(&self) -> bool {
        matches!(self.cfg.profile, Profile::Prod | Profile::Personal)
    }

    /// Directory holding `config/*.toml` (`BB_CONFIG_DIR`, default `config`).
    #[must_use]
    pub fn config_dir() -> std::path::PathBuf {
        std::path::PathBuf::from(std::env::var("BB_CONFIG_DIR").unwrap_or_else(|_| "config".into()))
    }
}
