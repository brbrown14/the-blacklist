//! Sub-commands. Each module has an `Args`/`Cmd` type and `run`.

pub mod analyze;
pub mod audit;
pub mod config;
pub mod crawl;
pub mod db;
pub mod eval;
pub mod gpu;
pub mod jobs;
pub mod journal;
pub mod model;
pub mod pipeline;
pub mod staff;

use anyhow::Context as _;
use bb_core::config::{Config, ConfigSource};
use bb_db::pool::DbRole;
use bb_db::{Env, PgPool};

/// What every command gets: the loaded config and the output mode.
#[derive(Debug, Clone)]
pub struct Ctx {
    /// Validated configuration.
    pub cfg: Config,
    /// Where it was read from.
    pub source: ConfigSource,
    /// `--json`: machine-readable output on stdout.
    pub json: bool,
}

impl Ctx {
    /// The worker-role environment (pool, buckets, model clients). The pool
    /// is kept small: the CLI is a guest next to the worker.
    pub async fn env(&self) -> anyhow::Result<Env> {
        let mut cfg = self.cfg.clone();
        cfg.database.max_connections = cfg.database.max_connections.clamp(1, 5);
        Env::connect(cfg, "bb-cli")
            .await
            .context("connecting (role bb_worker)")
    }

    /// A pool as `bb_owner`, for migrations and deployment settings.
    pub async fn owner_pool(&self) -> anyhow::Result<PgPool> {
        bb_db::pool::connect(&self.cfg.database, DbRole::Owner, "bb-cli-owner")
            .await
            .context("connecting as bb_owner (database.owner_url)")
    }
}

/// Prints a value as pretty JSON.
pub fn print_json<T: serde::Serialize>(value: &T) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

/// Parses an RFC 3339 timestamp or a plain `YYYY-MM-DD` date (midnight UTC).
pub fn parse_ts(s: &str) -> anyhow::Result<time::OffsetDateTime> {
    use time::format_description::well_known::Rfc3339;
    if let Ok(t) = time::OffsetDateTime::parse(s, &Rfc3339) {
        return Ok(t);
    }
    time::OffsetDateTime::parse(&format!("{s}T00:00:00Z"), &Rfc3339)
        .with_context(|| format!("not an RFC 3339 timestamp or YYYY-MM-DD date: {s}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps() {
        assert_eq!(
            parse_ts("2027-01-15").unwrap().unix_timestamp(),
            1_799_971_200
        );
        assert_eq!(
            parse_ts("2027-01-15T08:00:00Z").unwrap().unix_timestamp(),
            1_800_000_000
        );
        assert!(parse_ts("yesterday").is_err());
    }
}
