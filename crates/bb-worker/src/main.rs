//! The Blacklist queue worker: consumers, handler registry and supervisor.
//!
//! One process runs, depending on `[worker]`:
//!
//! - a consumer per queue in `worker.queues` (`fetch`, `cpu`, `embed`,
//!   `analysis`, `gpu`, `maint`),
//! - the sweeper (expired leases, old `done` rows, queue gauges),
//! - when `worker.leader`: the scheduler tick (due crawls, periodic `maint.*`
//!   jobs, age promotion) and the GPU scheduler (advisory lock
//!   `bb_gpu_exclusive`, the `gpu_mode` row),
//! - the model watcher (loads promoted chain models; moves the chain between
//!   the CUDA and CPU providers when the GPU mode changes),
//! - a small HTTP server for `/healthz`, `/readyz` and `/metrics`.

#![forbid(unsafe_code)]

mod gpu;
mod health;
mod maint;
mod models;
mod registry;
mod scheduler;
mod supervisor;

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use bb_core::config::Config;
use bb_db::Env;

use crate::supervisor::Shared;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cfg = Config::load().context("loading configuration")?;
    let telemetry =
        bb_core::telemetry::init("bb-worker", &cfg.telemetry).context("initialising telemetry")?;
    telemetry.spawn_upkeep();

    let worker_name = cfg.worker.name.clone().unwrap_or_else(default_worker_name);
    tracing::info!(worker = %worker_name, profile = %cfg.profile.as_str(), queues = ?cfg.worker.queues, "bb-worker starting");

    let env = Env::connect(cfg, "bb-worker").await.context("connecting")?;
    if !env.cfg.database.skip_migration_check {
        bb_db::pool::check_migrations(&env.pool)
            .await
            .context("checking the schema version")?;
    }
    if let Err(e) = env.buckets.check().await {
        // The object store may come up after us; handlers retry on their own.
        tracing::warn!(error = %e, "object store is not reachable yet");
    }
    if let Err(e) = tokio::fs::create_dir_all(&env.cfg.worker.tmp_dir).await {
        tracing::warn!(dir = %env.cfg.worker.tmp_dir, error = %e, "cannot create the scratch directory");
    }

    let registry = registry::build(&env).context("registering job handlers")?;
    let periodic = registry::periodic(&env.cfg);
    tracing::info!(kinds = ?registry.kinds(), "handlers registered");

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let shared = Arc::new(Shared::new(
        env.clone(),
        worker_name,
        registry,
        shutdown_rx,
        telemetry,
    ));

    // Models first, so the first leased job already sees the chain.
    models::reload(&shared).await;

    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn(health::serve(shared.clone()));
    tasks.spawn(supervisor::listen(shared.clone()));
    tasks.spawn(supervisor::sweeper(shared.clone()));
    tasks.spawn(models::watch(shared.clone()));
    if env.cfg.worker.leader {
        tasks.spawn(scheduler::run(shared.clone(), periodic));
        tasks.spawn(gpu::run(shared.clone()));
    }
    let mut consumers = tokio::task::JoinSet::new();
    for queue in &env.cfg.worker.queues {
        consumers.spawn(supervisor::consume(shared.clone(), queue.clone()));
    }

    wait_for_signal().await;
    tracing::info!("shutdown requested: no more leases; waiting for running handlers");
    let _ = shutdown_tx.send(true);

    // Consumers stop leasing at once and wait for their handlers, bounded by
    // the longest lease among the queues we consume.
    let grace = env
        .cfg
        .worker
        .queues
        .iter()
        .filter_map(|q| env.cfg.queue.settings(q))
        .map(|s| s.lease_secs)
        .max()
        .unwrap_or(60);
    let drained = tokio::time::timeout(Duration::from_secs(grace), async {
        while consumers.join_next().await.is_some() {}
    })
    .await;
    if drained.is_err() {
        tracing::warn!("handlers still running after the grace period; releasing their jobs");
        consumers.abort_all();
    }
    match bb_db::acquire(&env.pool).await {
        Ok(mut conn) => match bb_db::queue::release_all(&mut conn, &shared.worker).await {
            Ok(n) if n > 0 => tracing::info!(released = n, "unfinished jobs returned to ready"),
            Ok(_) => {}
            Err(e) => tracing::error!(error = %e, "could not release unfinished jobs"),
        },
        Err(e) => tracing::error!(error = %e, "could not release unfinished jobs"),
    }
    tasks.abort_all();
    tracing::info!("bb-worker stopped");
    Ok(())
}

fn default_worker_name() -> String {
    let host = std::env::var("HOSTNAME").unwrap_or_else(|_| "worker".to_owned());
    format!("{host}-{}", std::process::id())
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = term.recv() => {}
                    _ = tokio::signal::ctrl_c() => {}
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "cannot listen for SIGTERM; waiting for ctrl-c only");
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
