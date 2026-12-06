//! `bb-cli db …`: migrations and schema checks.

use anyhow::Context as _;
use clap::Subcommand;
use serde_json::json;

use super::{print_json, Ctx};

/// `db` sub-commands.
#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Apply pending migrations as `bb_owner` and copy `[review] mode` into
    /// `deployment_setting`. The Compose `migrate` service runs this.
    Migrate,
    /// Check that the database answers and is at this binary's migration.
    Verify,
}

/// Runs a `db` command.
pub async fn run(cmd: Cmd, ctx: &Ctx) -> anyhow::Result<()> {
    match cmd {
        Cmd::Migrate => {
            let owner = ctx.owner_pool().await?;
            let before = bb_db::pool::applied_version(&owner).await?;
            bb_db::pool::migrate(&owner)
                .await
                .context("applying migrations")?;
            let after = bb_db::pool::applied_version(&owner).await?;
            bb_db::pool::set_review_mode(&owner, ctx.cfg.review.mode)
                .await
                .context("writing deployment_setting.review_mode")?;
            if ctx.json {
                print_json(
                    &json!({ "before": before, "after": after, "review_mode": ctx.cfg.review.mode.as_str() }),
                )?;
            } else if before == after {
                println!(
                    "schema already at migration {after}; review mode = {}",
                    ctx.cfg.review.mode
                );
            } else {
                println!(
                    "migrated {before} -> {after}; review mode = {}",
                    ctx.cfg.review.mode
                );
            }
        }
        Cmd::Verify => {
            let env = ctx.env().await?;
            bb_db::pool::ping(&env.pool)
                .await
                .context("database ping")?;
            let have = bb_db::pool::applied_version(&env.pool).await?;
            let want = bb_db::pool::embedded_version();
            let mut conn = bb_db::acquire(&env.pool).await?;
            let mode = bb_db::repo::settings::review_mode(&mut conn).await?;
            if ctx.json {
                print_json(
                    &json!({ "applied": have, "expected": want, "ok": have == want, "review_mode": mode.as_str() }),
                )?;
            } else {
                println!("applied migration: {have}\nexpected by this binary: {want}\nreview mode in database: {mode}");
            }
            anyhow::ensure!(
                have == want,
                "schema version mismatch; run `bb-cli db migrate`"
            );
            anyhow::ensure!(
                mode == ctx.cfg.review.mode,
                "deployment_setting.review_mode ({mode}) differs from [review] mode ({}); run `bb-cli db migrate`",
                ctx.cfg.review.mode
            );
        }
    }
    Ok(())
}
