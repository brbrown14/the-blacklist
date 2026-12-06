//! Shared application state.
//!
//! The API holds **two pools, one per database role**. The public router gets
//! [`AppState::public_pool`] (`bb_api_public`: the `public_*` views and three
//! insert-only tables), the admin router [`AppState::admin_pool`]
//! (`bb_api_admin`). A bug in a public handler therefore cannot read
//! unpublished assessments or write review tables.
//!
//! Each router wraps this core state in its own state type for the extras it
//! needs (`public::PublicState`: response cache, rate limiters;
//! `admin::AdminState`: OIDC client, session store).

use std::sync::Arc;

use bb_core::config::Config;
use bb_core::objects::Buckets;
use bb_core::taxonomy::Wording;
use bb_core::telemetry::Telemetry;
use bb_core::time::{Clock, SystemClock};
use bb_core::Result;
use bb_db::pool::{self, DbRole};
use bb_db::PgPool;

/// State shared by both routers. Cheap to clone.
#[derive(Clone)]
pub struct AppState {
    /// Validated configuration.
    pub cfg: Arc<Config>,
    /// Pool of role `bb_api_public`.
    pub public_pool: PgPool,
    /// Pool of role `bb_api_admin`.
    pub admin_pool: PgPool,
    /// Object-store buckets (the admin router reads snapshots and stores
    /// manual uploads; the public router does not touch them).
    pub buckets: Buckets,
    /// Source of "now".
    pub clock: Arc<dyn Clock>,
    /// The public wording contract.
    pub wording: Arc<Wording>,
    /// Metrics handle for `GET /metrics`.
    pub telemetry: Telemetry,
}

impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("profile", &self.cfg.profile)
            .finish_non_exhaustive()
    }
}

impl AppState {
    /// Connects both pools, opens the buckets and checks that the schema is
    /// at the migration version this binary expects.
    pub async fn connect(cfg: Config, telemetry: Telemetry) -> Result<Self> {
        let public_pool = pool::connect(&cfg.database, DbRole::ApiPublic, "bb-api-public").await?;
        let admin_pool = pool::connect(&cfg.database, DbRole::ApiAdmin, "bb-api-admin").await?;
        if !cfg.database.skip_migration_check {
            pool::check_migrations(&admin_pool).await?;
        }
        let buckets = Buckets::from_config(&cfg.object_store, &cfg.secrets)?;
        let wording = Wording::load(&bb_db::Env::config_dir())?;
        Ok(Self {
            cfg: Arc::new(cfg),
            public_pool,
            admin_pool,
            buckets,
            clock: Arc::new(SystemClock),
            wording: Arc::new(wording),
            telemetry,
        })
    }
}
