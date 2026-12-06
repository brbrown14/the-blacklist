//! Connection pools and migrations.

use std::str::FromStr;
use std::time::Duration;

use bb_core::config::DatabaseConfig;
use bb_core::enums::ReviewMode;
use bb_core::{Error, Result};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::{DbResultExt, PgPool};

/// All migrations, embedded at compile time.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Which database role a pool is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbRole {
    /// `bb_worker`: worker and CLI.
    Worker,
    /// `bb_api_public`: the public router.
    ApiPublic,
    /// `bb_api_admin`: the admin router.
    ApiAdmin,
    /// `bb_owner`: migrations only.
    Owner,
}

/// Opens a pool for `role` using the URLs and limits in `[database]`.
pub async fn connect(cfg: &DatabaseConfig, role: DbRole, app_name: &str) -> Result<PgPool> {
    let (url, max, statement_ms) = match role {
        DbRole::Worker => (&cfg.url, cfg.max_connections, cfg.statement_timeout_ms),
        DbRole::ApiPublic => (
            &cfg.public_url,
            cfg.public_max_connections,
            cfg.api_statement_timeout_ms,
        ),
        DbRole::ApiAdmin => (
            &cfg.admin_url,
            cfg.admin_max_connections,
            cfg.api_statement_timeout_ms.max(15_000),
        ),
        DbRole::Owner => (&cfg.owner_url, 2, 0),
    };
    if url.is_empty() {
        return Err(Error::Invalid(format!(
            "[database] has no URL for role {role:?}"
        )));
    }
    connect_url(
        url.expose(),
        max,
        statement_ms,
        cfg.idle_in_tx_timeout_ms,
        cfg.acquire_timeout_secs,
        app_name,
    )
    .await
}

/// Opens a pool from explicit settings (tests, tools).
pub async fn connect_url(
    url: &str,
    max_connections: u32,
    statement_timeout_ms: u64,
    idle_in_tx_timeout_ms: u64,
    acquire_timeout_secs: u64,
    app_name: &str,
) -> Result<PgPool> {
    let mut options = PgConnectOptions::from_str(url)
        .map_err(|e| Error::Invalid(format!("database URL: {e}")))?
        .application_name(app_name);
    let mut settings: Vec<(String, String)> = vec![("TimeZone".into(), "UTC".into())];
    if statement_timeout_ms > 0 {
        settings.push(("statement_timeout".into(), statement_timeout_ms.to_string()));
    }
    if idle_in_tx_timeout_ms > 0 {
        settings.push((
            "idle_in_transaction_session_timeout".into(),
            idle_in_tx_timeout_ms.to_string(),
        ));
    }
    options = options.options(settings);
    PgPoolOptions::new()
        .max_connections(max_connections.max(1))
        .acquire_timeout(Duration::from_secs(acquire_timeout_secs.max(1)))
        .idle_timeout(Some(Duration::from_secs(600)))
        .connect_with(options)
        .await
        .db()
}

/// Applies every pending migration. Must run as `bb_owner`.
pub async fn migrate(owner_pool: &PgPool) -> Result<()> {
    MIGRATOR
        .run(owner_pool)
        .await
        .map_err(|e| Error::Internal(format!("migration failed: {e}")))
}

/// Latest migration version embedded in this binary.
#[must_use]
pub fn embedded_version() -> i64 {
    MIGRATOR.iter().map(|m| m.version).max().unwrap_or(0)
}

/// Latest migration version applied to the database (0 when none).
pub async fn applied_version(pool: &PgPool) -> Result<i64> {
    let exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public._sqlx_migrations') IS NOT NULL")
            .fetch_one(pool)
            .await
            .db()?;
    if !exists {
        return Ok(0);
    }
    let v: Option<i64> =
        sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations WHERE success")
            .fetch_one(pool)
            .await
            .db()?;
    Ok(v.unwrap_or(0))
}

/// Start-up check of `api` and `worker`: the schema must be at exactly the
/// version this binary was built with.
pub async fn check_migrations(pool: &PgPool) -> Result<()> {
    let (have, want) = (applied_version(pool).await?, embedded_version());
    if have == want {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "database schema is at migration {have}, this binary expects {want}; run `bb-cli db migrate`"
        )))
    }
}

/// Copies `[review] mode` into `deployment_setting` (only `bb_owner` may
/// write it). The table's trigger refuses `after → before` while unreviewed
/// serious assessments are public.
pub async fn set_review_mode(owner_pool: &PgPool, mode: ReviewMode) -> Result<()> {
    sqlx::query(
        "INSERT INTO deployment_setting (id, review_mode) VALUES (true, $1)
         ON CONFLICT (id) DO UPDATE SET review_mode = EXCLUDED.review_mode
         WHERE deployment_setting.review_mode IS DISTINCT FROM EXCLUDED.review_mode",
    )
    .bind(mode.as_str())
    .execute(owner_pool)
    .await
    .db()?;
    Ok(())
}

/// `SELECT 1`, for health checks.
pub async fn ping(pool: &PgPool) -> Result<()> {
    sqlx::query("SELECT 1").execute(pool).await.db()?;
    Ok(())
}
