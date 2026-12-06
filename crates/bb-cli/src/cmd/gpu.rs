//! `bb-cli gpu …`: the GPU mode.
//!
//! While the worker's GPU scheduler is running it holds the advisory lock
//! `bb_gpu_exclusive`, so the CLI does not fight it for the card: it records
//! an operator *hold* that the scheduler obeys at its next tick (between
//! jobs). When no scheduler is running the CLI takes the lock itself and
//! writes `gpu_mode.desired` directly. Either way `bb-gpu-agent` on the host
//! starts or stops the containers and confirms in `gpu_mode.actual`.

use std::time::{Duration, Instant};

use bb_core::enums::GpuMode;
use bb_db::queue::{self, GpuLock};
use bb_db::repo::audit;
use clap::Subcommand;
use serde_json::json;

use super::{print_json, Ctx};

/// `gpu` sub-commands.
#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Show desired and confirmed mode, the last change and any hold.
    Status,
    /// Put the card into a mode and keep it there until `gpu hold --release`.
    Mode {
        /// `inference`, `teacher` or `training`.
        mode: String,
        /// Accepted for compatibility with the runbooks; the request is
        /// always written at once and applied between jobs.
        #[arg(long)]
        now: bool,
        /// Seconds to wait for `bb-gpu-agent` to confirm (0 = do not wait).
        #[arg(long, default_value_t = 240)]
        wait_secs: u64,
    },
    /// Pin the mode (`gpu hold inference`) or release the pin (`--release`).
    Hold {
        /// Mode to pin.
        mode: Option<String>,
        /// Release the hold; the scheduler goes back to its own plan.
        #[arg(long, conflicts_with = "mode")]
        release: bool,
    },
}

async fn request(ctx: &Ctx, mode: GpuMode, wait_secs: u64) -> anyhow::Result<()> {
    let env = ctx.env().await?;
    let mut conn = bb_db::acquire(&env.pool).await?;
    queue::set_gpu_hold(&mut conn, Some(mode), "bb-cli").await?;
    audit::append(
        &mut conn,
        &audit::AuditEntry::new(audit::actor::system("cli"), "gpu.hold")
            .payload(json!({ "mode": mode.as_str() })),
    )
    .await?;

    // No scheduler alive (worker stopped, or gpu.enabled = false): act for it.
    let lock = GpuLock::try_acquire(&env.pool).await?;
    if let Some(mut lock) = lock {
        let running = queue::count_running(lock.conn(), bb_core::jobs::queue::GPU).await?;
        anyhow::ensure!(
            running == 0,
            "{running} gpu job(s) still marked running; wait for the sweeper or cancel them first"
        );
        queue::set_gpu_desired(lock.conn(), mode, "bb-cli (no scheduler running)").await?;
        println!("no GPU scheduler is running; wrote gpu_mode.desired = {mode} directly");
        wait_confirmed(&env.pool, mode, wait_secs).await?;
        lock.release().await?;
    } else {
        println!("hold recorded; the worker's GPU scheduler switches to {mode} between jobs");
        wait_confirmed(&env.pool, mode, wait_secs).await?;
    }
    println!("the hold stays until `bb-cli gpu hold --release`");
    Ok(())
}

async fn wait_confirmed(pool: &bb_db::PgPool, mode: GpuMode, wait_secs: u64) -> anyhow::Result<()> {
    if wait_secs == 0 {
        return Ok(());
    }
    let started = Instant::now();
    loop {
        let mut conn = bb_db::acquire(pool).await?;
        let row = queue::gpu_mode(&mut conn).await?;
        drop(conn);
        if row.desired == mode && row.actual == mode {
            println!("confirmed: gpu mode is {mode}");
            return Ok(());
        }
        if started.elapsed() > Duration::from_secs(wait_secs) {
            anyhow::bail!(
                "not confirmed after {wait_secs}s (desired {}, actual {}); is bb-gpu-agent running on the host? \
                 (`systemctl status bb-gpu-agent`)",
                row.desired,
                row.actual
            );
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

/// Runs a `gpu` command.
pub async fn run(cmd: Cmd, ctx: &Ctx) -> anyhow::Result<()> {
    match cmd {
        Cmd::Status => {
            let env = ctx.env().await?;
            let mut conn = bb_db::acquire(&env.pool).await?;
            let row = queue::gpu_mode(&mut conn).await?;
            let hold = queue::gpu_hold(&mut conn).await?;
            let running = queue::count_running(&mut conn, bb_core::jobs::queue::GPU).await?;
            let out = json!({
                "enabled": ctx.cfg.gpu.enabled,
                "desired": row.desired.as_str(),
                "actual": row.actual.as_str(),
                "settled": row.settled(),
                "changed_at": bb_core::time::rfc3339(row.changed_at),
                "note": row.note,
                "hold": hold.map(|m| m.as_str()),
                "gpu_jobs_running": running,
                "teacher_window": ctx.cfg.gpu.schedule.teacher_window,
            });
            if ctx.json {
                print_json(&out)?;
            } else {
                println!("gpu.enabled:   {}", ctx.cfg.gpu.enabled);
                println!("desired:       {}", row.desired);
                println!(
                    "actual:        {}{}",
                    row.actual,
                    if row.settled() {
                        ""
                    } else {
                        "   (switch pending: waiting for bb-gpu-agent)"
                    }
                );
                println!(
                    "last change:   {}  {}",
                    bb_core::time::rfc3339(row.changed_at),
                    row.note.as_deref().unwrap_or("")
                );
                println!("operator hold: {}", hold.map_or("-", |m| m.as_str()));
                println!("gpu jobs running: {running}");
            }
            Ok(())
        }
        Cmd::Mode {
            mode,
            now: _,
            wait_secs,
        } => request(ctx, mode.parse::<GpuMode>()?, wait_secs).await,
        Cmd::Hold {
            mode: Some(mode), ..
        } => request(ctx, mode.parse::<GpuMode>()?, 0).await,
        Cmd::Hold {
            mode: None,
            release,
        } => {
            anyhow::ensure!(release, "give a mode to hold, or --release");
            let env = ctx.env().await?;
            let mut conn = bb_db::acquire(&env.pool).await?;
            queue::set_gpu_hold(&mut conn, None, "bb-cli").await?;
            audit::append(
                &mut conn,
                &audit::AuditEntry::new(audit::actor::system("cli"), "gpu.hold_release"),
            )
            .await?;
            println!("hold released; the GPU scheduler follows its own plan again");
            Ok(())
        }
    }
}
