//! Consumer loops, the `LISTEN` dispatcher and the sweeper
//! (`docs/01-foundation-data-model/job-queue.md`, "Worker runtime").

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bb_core::enums::GpuMode;
use bb_core::ids::JobId;
use bb_core::jobs::{gpu_kinds_for_mode, kind, queue, JobOutcome};
use bb_core::telemetry::Telemetry;
use bb_db::queue::{HandlerRegistry, Job, JobCtx, Listener};
use bb_db::{channels, Env};
use tokio::sync::{watch, Notify, Semaphore};

/// What the GPU scheduler tells the rest of the process.
#[derive(Debug)]
pub struct GpuState {
    /// Whether this process holds `bb_gpu_exclusive`.
    pub holds_lock: AtomicBool,
    /// The confirmed mode (`gpu_mode.actual`).
    pub mode: Mutex<GpuMode>,
    /// Whether `desired == actual`.
    pub settled: AtomicBool,
}

impl GpuState {
    /// The confirmed mode.
    pub fn mode(&self) -> GpuMode {
        self.mode.lock().map_or(GpuMode::Inference, |m| *m)
    }

    /// Records the confirmed mode.
    pub fn set_mode(&self, mode: GpuMode) {
        if let Ok(mut m) = self.mode.lock() {
            *m = mode;
        }
    }
}

/// State shared by every task of the worker.
pub struct Shared {
    /// Config, pool, buckets, clock, model handles.
    pub env: Env,
    /// `job.locked_by`.
    pub worker: String,
    /// Handlers by kind.
    pub registry: HandlerRegistry,
    /// Becomes `true` on SIGTERM.
    pub shutdown: watch::Receiver<bool>,
    /// Metrics handle.
    pub telemetry: Telemetry,
    /// One wake-up per queue, signalled by `NOTIFY bb_job`.
    pub wake: BTreeMap<String, Arc<Notify>>,
    /// Signalled on `model_promoted` and on GPU-mode changes.
    pub models_changed: Notify,
    /// GPU scheduler state.
    pub gpu: GpuState,
    /// What the model watcher loaded last (provider and versions), so that
    /// an unrelated notification does not reload anything.
    pub loaded: Mutex<crate::models::Loaded>,
    /// Serialises model (re)loads.
    pub load_lock: tokio::sync::Mutex<()>,
}

impl Shared {
    /// Builds the shared state.
    pub fn new(
        env: Env,
        worker: String,
        registry: HandlerRegistry,
        shutdown: watch::Receiver<bool>,
        telemetry: Telemetry,
    ) -> Self {
        let wake = queue::ALL
            .iter()
            .map(|q| ((*q).to_owned(), Arc::new(Notify::new())))
            .collect();
        Self {
            env,
            worker,
            registry,
            shutdown,
            telemetry,
            wake,
            models_changed: Notify::new(),
            gpu: GpuState {
                holds_lock: AtomicBool::new(false),
                mode: Mutex::new(GpuMode::Inference),
                settled: AtomicBool::new(true),
            },
            loaded: Mutex::new(crate::models::Loaded::default()),
            load_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// Whether shutdown was requested.
    pub fn stopping(&self) -> bool {
        *self.shutdown.borrow()
    }

    /// Resolves when shutdown is requested.
    pub async fn stopped(&self) {
        let mut rx = self.shutdown.clone();
        while !*rx.borrow_and_update() {
            if rx.changed().await.is_err() {
                return;
            }
        }
    }

    /// Sleeps for `d`, or returns early (`true`) when shutdown is requested.
    pub async fn sleep_or_stop(&self, d: Duration) -> bool {
        tokio::select! {
            () = tokio::time::sleep(d) => false,
            () = self.stopped() => true,
        }
    }
}

/// `LISTEN bb_job, model_promoted, bb_gpu_mode` and fan the notifications
/// out. Reconnects for ever; every consumer also polls, so a lost
/// notification only costs latency.
pub async fn listen(shared: Arc<Shared>) {
    let names = [channels::JOB, channels::MODEL_PROMOTED, channels::GPU_MODE];
    loop {
        if shared.stopping() {
            return;
        }
        let mut listener = match Listener::connect(&shared.env.pool, &names).await {
            Ok(l) => l,
            Err(e) => {
                tracing::warn!(error = %e, "LISTEN connection failed; retrying");
                if shared.sleep_or_stop(Duration::from_secs(5)).await {
                    return;
                }
                continue;
            }
        };
        loop {
            let note = tokio::select! {
                n = listener.recv() => n,
                () = shared.stopped() => return,
            };
            match note {
                Ok(n) if n.channel == channels::JOB => {
                    if let Some(w) = shared.wake.get(&n.payload) {
                        w.notify_one();
                    }
                }
                Ok(n)
                    if n.channel == channels::MODEL_PROMOTED || n.channel == channels::GPU_MODE =>
                {
                    shared.models_changed.notify_one();
                    if let Some(w) = shared.wake.get(queue::GPU) {
                        w.notify_one();
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "LISTEN connection lost; reconnecting");
                    break;
                }
            }
        }
    }
}

/// Which kinds the `gpu` consumer may lease right now. `Some(vec![])` means
/// "nothing".
#[allow(clippy::unnecessary_wraps)] // the lease API takes an optional filter
fn gpu_kind_filter(shared: &Shared) -> Option<Vec<String>> {
    let cfg = &shared.env.cfg;
    if !cfg.gpu.enabled {
        // No card to share and no `bb-gpu-agent`: evaluation always runs (on
        // the CPU), the teacher only as the stub, training never.
        let mut kinds = vec![kind::MODEL_EVALUATE.to_owned()];
        if cfg.teacher.stub {
            kinds.push(kind::TEACHER_LABEL.to_owned());
        }
        return Some(kinds);
    }
    if !shared.gpu.holds_lock.load(Ordering::Relaxed) || !shared.gpu.settled.load(Ordering::Relaxed)
    {
        // Someone else (eval harness, `bb-cli gpu mode`) decides the mode, or
        // a switch is in flight.
        return Some(Vec::new());
    }
    Some(
        gpu_kinds_for_mode(shared.gpu.mode())
            .iter()
            .map(|k| (*k).to_owned())
            .collect(),
    )
}

/// One consumer loop: lease up to the free capacity, run handlers, wait for
/// a `NOTIFY` or the poll interval when idle. Returns when shutdown is
/// requested and all of its handlers have finished.
pub async fn consume(shared: Arc<Shared>, queue_name: String) {
    let Some(settings) = shared.env.cfg.queue.settings(&queue_name) else {
        tracing::error!(queue = %queue_name, "unknown queue in worker.queues; not consuming");
        return;
    };
    let capacity = usize::try_from(settings.concurrency.max(1)).unwrap_or(1);
    let lease_for = Duration::from_secs(settings.lease_secs.max(30));
    let poll = Duration::from_secs(shared.env.cfg.queue.poll_interval_secs.max(1));
    let permits = Arc::new(Semaphore::new(capacity));
    let wake = shared
        .wake
        .get(&queue_name)
        .cloned()
        .unwrap_or_else(|| Arc::new(Notify::new()));
    let mut handlers = tokio::task::JoinSet::new();
    tracing::info!(queue = %queue_name, concurrency = capacity, lease_secs = lease_for.as_secs(), "consumer started");

    while !shared.stopping() {
        // Reap finished handler tasks so the set does not grow.
        while handlers.try_join_next().is_some() {}

        let free = permits.available_permits();
        if free == 0 {
            tokio::select! {
                _ = handlers.join_next() => {}
                () = shared.stopped() => break,
            }
            continue;
        }

        let kinds = if queue_name == queue::GPU {
            gpu_kind_filter(&shared)
        } else {
            None
        };
        let leased = if kinds.as_ref().is_some_and(Vec::is_empty) {
            Ok(Vec::new())
        } else {
            lease_batch(&shared, &queue_name, free, lease_for, kinds.as_deref()).await
        };
        let jobs = match leased {
            Ok(j) => j,
            Err(e) => {
                tracing::warn!(queue = %queue_name, error = %e, "lease failed");
                if shared.sleep_or_stop(poll).await {
                    break;
                }
                continue;
            }
        };

        if jobs.is_empty() {
            tokio::select! {
                () = wake.notified() => {}
                () = tokio::time::sleep(poll) => {}
                () = shared.stopped() => break,
            }
            continue;
        }

        for job in jobs {
            let Ok(permit) = permits.clone().acquire_owned().await else {
                break;
            };
            let shared = shared.clone();
            handlers.spawn(async move {
                run_job(&shared, job, lease_for).await;
                drop(permit);
            });
        }
    }

    // Shutdown: let running handlers finish (main bounds the wait and then
    // releases what is left without consuming the attempt).
    while handlers.join_next().await.is_some() {}
    tracing::info!(queue = %queue_name, "consumer stopped");
}

async fn lease_batch(
    shared: &Shared,
    queue_name: &str,
    free: usize,
    lease_for: Duration,
    kinds: Option<&[String]>,
) -> bb_core::Result<Vec<Job>> {
    let mut conn = bb_db::acquire(&shared.env.pool).await?;
    if bb_db::queue::paused_reason(&mut conn, queue_name)
        .await?
        .is_some()
    {
        return Ok(Vec::new());
    }
    let limit = i64::try_from(free).unwrap_or(1);
    bb_db::queue::lease(
        &mut conn,
        queue_name,
        limit,
        &shared.worker,
        lease_for,
        kinds,
    )
    .await
}

/// Runs one leased job: heartbeat, handler, outcome.
async fn run_job(shared: &Arc<Shared>, job: Job, lease_for: Duration) {
    let started = Instant::now();
    let ctx = JobCtx {
        job_id: JobId(job.id),
        kind: job.kind.clone(),
        queue: job.queue.clone(),
        attempt: job.attempts,
        max_attempts: job.max_attempts,
        priority: job.priority,
        trace_parent: job.trace_parent.clone(),
        worker: shared.worker.clone(),
        pool: shared.env.pool.clone(),
        clock: shared.env.clock.clone(),
        shutdown: shared.shutdown.clone(),
    };
    let span = tracing::info_span!("job", job_id = %job.id, kind = %job.kind, attempt = job.attempts,
        trace_id = job.trace_parent.as_deref().and_then(bb_core::telemetry::trace_id).unwrap_or(""));

    let outcome = match shared.registry.get(&job.kind) {
        None => JobOutcome::dead(format!("no handler registered for kind {}", job.kind)),
        Some(handler) => {
            // Heartbeat every third of the lease; tells us when the lease was
            // taken away (sweeper after a stall, or an operator cancel).
            let lost = Arc::new(AtomicBool::new(false));
            let beat = {
                let (shared, lost, id) = (shared.clone(), lost.clone(), JobId(job.id));
                tokio::spawn(async move {
                    let every = (lease_for / 3).max(Duration::from_secs(5));
                    loop {
                        tokio::time::sleep(every).await;
                        let alive = match bb_db::acquire(&shared.env.pool).await {
                            Ok(mut conn) => {
                                bb_db::queue::heartbeat(&mut conn, id, &shared.worker, lease_for)
                                    .await
                            }
                            Err(e) => Err(e),
                        };
                        match alive {
                            Ok(true) => {}
                            Ok(false) => {
                                lost.store(true, Ordering::Relaxed);
                                return;
                            }
                            Err(e) => tracing::warn!(job_id = %id, error = %e, "heartbeat failed"),
                        }
                    }
                })
            };

            // The handler runs in its own task so that a panic is contained
            // (debug builds; release builds abort and the lease expires).
            let payload = job.payload.clone();
            let ctx2 = ctx.clone();
            let task = tokio::spawn(tracing::Instrument::instrument(
                async move { handler.run(&ctx2, payload).await },
                span,
            ));
            let outcome = match task.await {
                Ok(o) => o,
                Err(e) if e.is_panic() => JobOutcome::retry(format!("handler panicked: {e}")),
                Err(e) => JobOutcome::retry(format!("handler task ended: {e}")),
            };
            beat.abort();
            if lost.load(Ordering::Relaxed) {
                tracing::warn!(job_id = %job.id, kind = %job.kind, "lease was lost while the handler ran; outcome discarded");
                return;
            }
            outcome
        }
    };

    let label = bb_db::queue::outcome_label(&outcome);
    metrics::histogram!("bb_job_duration_seconds", "kind" => job.kind.clone(), "outcome" => label)
        .record(started.elapsed().as_secs_f64());
    match &outcome {
        JobOutcome::Done => tracing::debug!(job_id = %job.id, kind = %job.kind, "job done"),
        JobOutcome::Retry { reason, .. } => {
            tracing::warn!(job_id = %job.id, kind = %job.kind, reason = %reason, "job will retry");
        }
        JobOutcome::Dead { .. } => {}
    }

    // Writing the outcome must not be lost to a brief database hiccup.
    for attempt in 0..5u32 {
        let written = match bb_db::acquire(&shared.env.pool).await {
            Ok(mut conn) => bb_db::queue::finish(&mut conn, &job, &shared.worker, &outcome).await,
            Err(e) => Err(e),
        };
        match written {
            Ok(()) => return,
            Err(e) => {
                tracing::warn!(job_id = %job.id, error = %e, attempt, "could not record the job outcome");
                tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
            }
        }
    }
    tracing::error!(job_id = %job.id, "job outcome not recorded; the sweeper will re-queue it after the lease expires");
}

/// The sweeper: expired leases, old `done` rows, and the queue gauges.
pub async fn sweeper(shared: Arc<Shared>) {
    let every = Duration::from_secs(shared.env.cfg.queue.sweep_interval_secs.max(5));
    loop {
        if shared.sleep_or_stop(every).await {
            return;
        }
        let result: bb_core::Result<()> = async {
            let mut conn = bb_db::acquire(&shared.env.pool).await?;
            let report =
                bb_db::queue::sweep(&mut conn, shared.env.cfg.queue.done_retention_days).await?;
            if report.requeued > 0 || report.dead > 0 {
                tracing::warn!(
                    requeued = report.requeued,
                    dead = report.dead,
                    "expired leases swept"
                );
            }
            for s in bb_db::queue::stats(&mut conn).await? {
                metrics::gauge!("bb_job_ready", "queue" => s.queue.clone()).set(s.ready as f64);
                metrics::gauge!("bb_job_scheduled", "queue" => s.queue.clone())
                    .set(s.scheduled as f64);
                metrics::gauge!("bb_job_running", "queue" => s.queue.clone()).set(s.running as f64);
                metrics::gauge!("bb_job_dead", "queue" => s.queue.clone()).set(s.dead as f64);
                metrics::gauge!("bb_job_oldest_ready_seconds", "queue" => s.queue.clone())
                    .set(s.oldest_ready_secs);
            }
            Ok(())
        }
        .await;
        if let Err(e) = result {
            tracing::warn!(error = %e, "sweep failed");
        }
    }
}
