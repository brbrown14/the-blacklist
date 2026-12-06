//! The GPU scheduler (leader only): holds the advisory lock
//! `bb_gpu_exclusive` and keeps the card in one mode
//! (`docs/01-foundation-data-model/job-queue.md`, "GPU modes").
//!
//! The scheduler never starts a container itself. It writes the mode it
//! wants to `gpu_mode.desired`; the host service `bb-gpu-agent` starts or
//! stops `teacher` / `trainer` and writes `gpu_mode.actual`.
//!
//! One deliberate difference from the doc's wording: when leaving
//! `inference` the chain is moved to the CPU provider *before* the request
//! is written, not after the agent confirms, so the teacher or trainer never
//! starts against a card that still holds the chain's memory.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bb_core::enums::GpuMode;
use bb_core::jobs::{kind, queue};
use bb_core::time::{in_window, parse_window};
use bb_db::queue::GpuLock;

use crate::models::{self, Target};
use crate::supervisor::Shared;

const TICK: Duration = Duration::from_secs(15);
/// After the agent failed to confirm a switch, wait this long before asking
/// for another one.
const BACKOFF_AFTER_TIMEOUT: Duration = Duration::from_mins(15);
const MODES: [GpuMode; 3] = [GpuMode::Inference, GpuMode::Teacher, GpuMode::Training];

fn publish_mode(mode: GpuMode) {
    for m in MODES {
        metrics::gauge!("bb_gpu_mode", "mode" => m.as_str()).set(if m == mode { 1.0 } else { 0.0 });
    }
}

/// Runs until shutdown.
pub async fn run(shared: Arc<Shared>) {
    let cfg = shared.env.cfg.clone();
    if !cfg.gpu.enabled {
        publish_mode(GpuMode::Inference);
        tracing::info!(
            "gpu.enabled = false: GPU scheduler not running; the chain stays on the CPU"
        );
        return;
    }
    // Validated at config load; the default is only a belt for a bad edit.
    let window = parse_window(&cfg.gpu.schedule.teacher_window).unwrap_or((60, 420));
    let offset = time::Duration::minutes(i64::from(cfg.gpu.schedule.utc_offset_minutes));

    let mut lock: Option<GpuLock> = None;
    let mut mode_since = Instant::now();
    let mut unsettled_since: Option<Instant> = None;
    let mut no_switch_before = Instant::now();
    let mut announced_foreign = false;

    loop {
        if shared.sleep_or_stop(TICK).await {
            if let Some(l) = lock.take() {
                let _ = l.release().await;
            }
            return;
        }

        // --- the lock ---------------------------------------------------
        if let Some(l) = lock.as_mut() {
            if !l.is_alive().await {
                tracing::warn!("the connection holding bb_gpu_exclusive died; re-acquiring");
                lock = None;
                shared.gpu.holds_lock.store(false, Ordering::Relaxed);
            }
        }
        if lock.is_none() {
            match GpuLock::try_acquire(&shared.env.pool).await {
                Ok(Some(l)) => {
                    tracing::info!("holding bb_gpu_exclusive");
                    lock = Some(l);
                    announced_foreign = false;
                    shared.gpu.holds_lock.store(true, Ordering::Relaxed);
                }
                Ok(None) => {
                    if !announced_foreign {
                        tracing::info!("bb_gpu_exclusive is held elsewhere (eval harness or bb-cli); the gpu queue is idle");
                        announced_foreign = true;
                    }
                    shared.gpu.holds_lock.store(false, Ordering::Relaxed);
                    continue;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "cannot try bb_gpu_exclusive");
                    continue;
                }
            }
        }
        let Some(l) = lock.as_mut() else { continue };

        // --- the row ----------------------------------------------------
        let row = match bb_db::queue::gpu_mode(l.conn()).await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, "cannot read gpu_mode");
                continue;
            }
        };
        let elapsed = mode_since.elapsed();
        metrics::counter!("bb_gpu_mode_seconds_total", "mode" => shared.gpu.mode().as_str())
            .increment(elapsed.as_secs());
        mode_since = Instant::now();
        if shared.gpu.mode() != row.actual {
            shared.gpu.set_mode(row.actual);
            shared.models_changed.notify_one();
        }
        publish_mode(row.actual);
        shared.gpu.settled.store(row.settled(), Ordering::Relaxed);

        if !row.settled() {
            // A switch is pending: ours from before a restart, or one the CLI
            // asked for and left. Give the agent its time, then take it back.
            let since = *unsettled_since.get_or_insert_with(Instant::now);
            if since.elapsed() > Duration::from_secs(cfg.gpu.agent_timeout_secs.max(30)) {
                tracing::error!(desired = %row.desired, actual = %row.actual,
                    "bb-gpu-agent did not confirm the GPU mode; withdrawing the request");
                metrics::counter!("bb_gpu_mode_switch_timeouts_total").increment(1);
                if let Err(e) = bb_db::queue::set_gpu_desired(
                    l.conn(),
                    row.actual,
                    "scheduler: agent timeout, request withdrawn",
                )
                .await
                {
                    tracing::warn!(error = %e, "cannot withdraw the GPU mode request");
                }
                unsettled_since = None;
                no_switch_before = Instant::now() + BACKOFF_AFTER_TIMEOUT;
                shared.models_changed.notify_one();
            }
            continue;
        }
        unsettled_since = None;

        // --- decide -----------------------------------------------------
        let current = row.actual;
        let want = match decide(&shared, l, window, offset).await {
            Ok(w) => w,
            Err(e) => {
                tracing::warn!(error = %e, "cannot decide the GPU mode");
                continue;
            }
        };
        if want == current || Instant::now() < no_switch_before {
            continue;
        }
        // Only between jobs, never during one.
        match bb_db::queue::count_running(l.conn(), queue::GPU).await {
            Ok(0) => {}
            Ok(_) => continue,
            Err(e) => {
                tracing::warn!(error = %e, "cannot count running gpu jobs");
                continue;
            }
        }

        // --- switch -----------------------------------------------------
        tracing::info!(from = %current, to = %want, "switching GPU mode");
        // Stop the gpu consumer leasing until the switch has settled.
        shared.gpu.settled.store(false, Ordering::Relaxed);
        if current == GpuMode::Inference {
            if let Err(e) = models::load(&shared, Target::ForceCpu).await {
                tracing::error!(error = %e, "cannot move the chain to the CPU; not switching");
                shared.gpu.settled.store(true, Ordering::Relaxed);
                no_switch_before = Instant::now() + BACKOFF_AFTER_TIMEOUT;
                continue;
            }
        }
        if let Err(e) = bb_db::queue::set_gpu_desired(l.conn(), want, "scheduler").await {
            tracing::warn!(error = %e, "cannot write gpu_mode.desired");
            shared.gpu.settled.store(true, Ordering::Relaxed);
            shared.models_changed.notify_one();
            continue;
        }
        metrics::counter!("bb_gpu_mode_switches_total").increment(1);
        unsettled_since = Some(Instant::now());
        // The next ticks see `actual` follow; the model watcher moves the
        // chain back to CUDA once `inference` is confirmed, and the gpu
        // consumer is woken by the `bb_gpu_mode` notification.
    }
}

/// Which mode the card should be in now.
async fn decide(
    shared: &Shared,
    lock: &mut GpuLock,
    window: (u16, u16),
    offset: time::Duration,
) -> bb_core::Result<GpuMode> {
    // An operator's hold (`bb-cli gpu mode` / `gpu hold`) overrides everything.
    if let Some(held) = bb_db::queue::gpu_hold(lock.conn()).await? {
        return Ok(held);
    }
    let local_now = shared.env.clock.now() + offset;
    let teacher_due = bb_db::queue::count_due(lock.conn(), kind::TEACHER_LABEL).await?;
    if in_window(window, local_now) && teacher_due > 0 {
        return Ok(GpuMode::Teacher);
    }
    // A teacher job that is already past the window waits for the next night.
    let train_due = bb_db::queue::count_due(lock.conn(), kind::MODEL_TRAIN).await?;
    if train_due > 0 {
        return Ok(GpuMode::Training);
    }
    Ok(GpuMode::Inference)
}
