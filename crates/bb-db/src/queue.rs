//! The Postgres job queue (`docs/01-foundation-data-model/job-queue.md`).
//!
//! At-least-once delivery, `FOR UPDATE SKIP LOCKED` leasing, de-duplicating
//! enqueue, leases with heartbeats, retry with backoff, and the GPU-mode row.
//! The consumer loops themselves live in `bb-worker`; this module is the SQL
//! and the handler registry.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bb_core::enums::{GpuMode, JobStatus};
use bb_core::ids::JobId;
use bb_core::jobs::{default_backoff, JobOutcome, JobPayload};
use bb_core::time::Clock;
use bb_core::{Error, Result};
use serde::de::DeserializeOwned;
use serde_json::Value;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{channels, Conn, DbResultExt, PgPool};

const JOB_COLS: &str = "id, queue, kind, payload, priority, status::text AS status, run_at, attempts, max_attempts, \
                        dedup_key, locked_by, lease_until, last_error, trace_parent, created_at, finished_at";

/// One row of `job`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Job {
    /// Primary key.
    pub id: Uuid,
    /// Queue name.
    pub queue: String,
    /// Job kind.
    pub kind: String,
    /// Payload (`{"v": …, …}`).
    pub payload: Value,
    /// 0–100, higher first.
    pub priority: i16,
    /// `job_status` as text.
    pub status: String,
    /// Not leased before this time.
    pub run_at: OffsetDateTime,
    /// Attempts started so far.
    pub attempts: i16,
    /// Attempts allowed.
    pub max_attempts: i16,
    /// Dedup key.
    pub dedup_key: Option<String>,
    /// Worker that holds the lease.
    pub locked_by: Option<String>,
    /// Lease expiry.
    pub lease_until: Option<OffsetDateTime>,
    /// Last retry or death reason.
    pub last_error: Option<String>,
    /// W3C trace parent.
    pub trace_parent: Option<String>,
    /// Enqueue time.
    pub created_at: OffsetDateTime,
    /// Completion time.
    pub finished_at: Option<OffsetDateTime>,
}

impl Job {
    /// Typed ID.
    #[must_use]
    pub fn job_id(&self) -> JobId {
        JobId(self.id)
    }

    /// Parsed status.
    pub fn job_status(&self) -> Result<JobStatus> {
        self.status.parse()
    }
}

/// Optional settings of one enqueue.
#[derive(Debug, Clone, Default)]
pub struct EnqueueOpts {
    /// Priority; default is the payload type's `DEFAULT_PRIORITY`.
    pub priority: Option<i16>,
    /// Earliest run time; default now.
    pub run_at: Option<OffsetDateTime>,
    /// Trace parent to continue; default: none.
    pub trace_parent: Option<String>,
    /// Attempts allowed; default is the payload type's `MAX_ATTEMPTS`.
    pub max_attempts: Option<i16>,
}

impl EnqueueOpts {
    /// Options with a priority.
    #[must_use]
    pub fn priority(priority: i16) -> Self {
        Self {
            priority: Some(priority),
            ..Self::default()
        }
    }

    /// Sets the earliest run time.
    #[must_use]
    pub fn at(mut self, run_at: OffsetDateTime) -> Self {
        self.run_at = Some(run_at);
        self
    }

    /// Delays the job by `delay` from the database's `now()`.
    #[must_use]
    pub fn after(mut self, delay: Duration) -> Self {
        self.run_at = Some(OffsetDateTime::now_utc() + delay);
        self
    }

    /// Continues a trace.
    #[must_use]
    pub fn trace(mut self, trace_parent: Option<String>) -> Self {
        self.trace_parent = trace_parent;
        self
    }
}

/// A fully specified job, for [`enqueue_raw`].
#[derive(Debug, Clone)]
pub struct NewJob {
    /// Queue name.
    pub queue: String,
    /// Job kind.
    pub kind: String,
    /// Payload.
    pub payload: Value,
    /// Priority 0–100.
    pub priority: i16,
    /// Earliest run time (`None` = now).
    pub run_at: Option<OffsetDateTime>,
    /// Dedup key.
    pub dedup_key: Option<String>,
    /// Attempts allowed.
    pub max_attempts: i16,
    /// Trace parent.
    pub trace_parent: Option<String>,
}

/// Enqueues a typed payload. Pass `&mut *tx` so that a stage writes its rows
/// and its follow-up job atomically. Returns the job ID, or `None` when an
/// identical job (same dedup key) is already **running** and the duplicate
/// was dropped; a duplicate of a `ready` job raises its priority and returns
/// that job's ID.
pub async fn enqueue<P: JobPayload>(
    conn: &mut Conn,
    payload: &P,
    opts: EnqueueOpts,
) -> Result<Option<JobId>> {
    let job = NewJob {
        queue: P::QUEUE.to_owned(),
        kind: P::KIND.to_owned(),
        payload: serde_json::to_value(payload)?,
        priority: opts.priority.unwrap_or(P::DEFAULT_PRIORITY),
        run_at: opts.run_at,
        dedup_key: payload.dedup_key(),
        max_attempts: opts.max_attempts.unwrap_or(P::MAX_ATTEMPTS),
        trace_parent: opts.trace_parent,
    };
    enqueue_raw(conn, job).await
}

/// Enqueues a job given as plain values (`maint.*` jobs, the CLI).
pub async fn enqueue_raw(conn: &mut Conn, job: NewJob) -> Result<Option<JobId>> {
    let id = Uuid::now_v7();
    let got: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO job (id, queue, kind, payload, priority, run_at, dedup_key, max_attempts, trace_parent)
         VALUES ($1, $2, $3, $4, $5, COALESCE($6, now()), $7, $8, $9)
         ON CONFLICT (dedup_key) WHERE dedup_key IS NOT NULL AND status IN ('ready', 'running')
         DO UPDATE SET priority = GREATEST(job.priority, EXCLUDED.priority),
                       run_at   = LEAST(job.run_at, EXCLUDED.run_at)
         WHERE job.status = 'ready'
         RETURNING id",
    )
    .bind(id)
    .bind(&job.queue)
    .bind(&job.kind)
    .bind(&job.payload)
    .bind(job.priority.clamp(0, 100))
    .bind(job.run_at)
    .bind(&job.dedup_key)
    .bind(job.max_attempts.max(1))
    .bind(&job.trace_parent)
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    crate::notify(conn, channels::JOB, &job.queue).await?;
    metrics::counter!("bb_job_enqueued_total", "kind" => job.kind.clone()).increment(1);
    Ok(got.map(JobId))
}

/// Enqueues a `maint.*` (or any untyped) job with a dedup key equal to its
/// kind, so that at most one instance is live.
pub async fn enqueue_singleton(
    conn: &mut Conn,
    queue: &str,
    kind: &str,
    payload: Value,
    priority: i16,
) -> Result<Option<JobId>> {
    enqueue_raw(
        conn,
        NewJob {
            queue: queue.to_owned(),
            kind: kind.to_owned(),
            payload,
            priority,
            run_at: None,
            dedup_key: Some(kind.to_owned()),
            max_attempts: 3,
            trace_parent: None,
        },
    )
    .await
}

/// Leases up to `limit` ready jobs of a queue. `kinds`, when given, limits
/// the lease to those kinds (the `gpu` consumer passes the kinds its current
/// GPU mode allows).
pub async fn lease(
    conn: &mut Conn,
    queue: &str,
    limit: i64,
    worker: &str,
    lease_for: Duration,
    kinds: Option<&[String]>,
) -> Result<Vec<Job>> {
    if limit <= 0 {
        return Ok(Vec::new());
    }
    let sql = format!(
        "WITH next AS (
           SELECT id FROM job
           WHERE queue = $1 AND status = 'ready' AND run_at <= now()
             AND ($5::text[] IS NULL OR kind = ANY($5))
           ORDER BY priority DESC, run_at
           FOR UPDATE SKIP LOCKED
           LIMIT $2
         )
         UPDATE job SET status = 'running', locked_by = $3,
                        lease_until = now() + make_interval(secs => $4), attempts = attempts + 1
         FROM next WHERE job.id = next.id
         RETURNING {}",
        JOB_COLS.replace("id, queue", "job.id, queue")
    );
    let mut jobs: Vec<Job> = sqlx::query_as(crate::dynsql(&sql))
        .bind(queue)
        .bind(limit)
        .bind(worker)
        .bind(lease_for.as_secs_f64())
        .bind(kinds)
        .fetch_all(conn)
        .await
        .db()?;
    jobs.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.run_at.cmp(&b.run_at)));
    Ok(jobs)
}

/// Extends a lease. Returns `false` when the job is no longer ours (the
/// sweeper took it back, or an operator cancelled it): the handler should
/// stop.
pub async fn heartbeat(
    conn: &mut Conn,
    id: JobId,
    worker: &str,
    lease_for: Duration,
) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE job SET lease_until = now() + make_interval(secs => $3)
         WHERE id = $1 AND locked_by = $2 AND status = 'running'",
    )
    .bind(id.0)
    .bind(worker)
    .bind(lease_for.as_secs_f64())
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// Writes a handler's outcome. Only the lease holder's write takes effect.
pub async fn finish(conn: &mut Conn, job: &Job, worker: &str, outcome: &JobOutcome) -> Result<()> {
    match outcome {
        JobOutcome::Done => {
            sqlx::query(
                "UPDATE job SET status = 'done', finished_at = now(), locked_by = NULL, lease_until = NULL
                 WHERE id = $1 AND locked_by = $2 AND status = 'running'",
            )
            .bind(job.id)
            .bind(worker)
            .execute(conn)
            .await
            .db()?;
        }
        JobOutcome::Retry { after, reason } => {
            if job.attempts >= job.max_attempts {
                mark_dead(conn, job, worker, &format!("out of attempts: {reason}")).await?;
            } else {
                let delay = after.unwrap_or_else(|| default_backoff(job.attempts));
                sqlx::query(
                    "UPDATE job SET status = 'ready', run_at = now() + make_interval(secs => $3),
                                    last_error = $4, locked_by = NULL, lease_until = NULL
                     WHERE id = $1 AND locked_by = $2 AND status = 'running'",
                )
                .bind(job.id)
                .bind(worker)
                .bind(delay.as_secs_f64())
                .bind(truncate(reason, 4000))
                .execute(conn)
                .await
                .db()?;
                metrics::counter!("bb_job_retries_total", "kind" => job.kind.clone()).increment(1);
            }
        }
        JobOutcome::Dead { reason } => mark_dead(conn, job, worker, reason).await?,
    }
    Ok(())
}

async fn mark_dead(conn: &mut Conn, job: &Job, worker: &str, reason: &str) -> Result<()> {
    sqlx::query(
        "UPDATE job SET status = 'dead', finished_at = now(), last_error = $3, locked_by = NULL, lease_until = NULL
         WHERE id = $1 AND locked_by = $2 AND status = 'running'",
    )
    .bind(job.id)
    .bind(worker)
    .bind(truncate(reason, 4000))
    .execute(conn)
    .await
    .db()?;
    metrics::counter!("bb_job_dead_total", "kind" => job.kind.clone()).increment(1);
    tracing::error!(job_id = %job.id, kind = %job.kind, reason, "job is dead");
    Ok(())
}

fn truncate(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// Graceful shutdown: returns this worker's unfinished jobs to `ready`
/// without consuming the attempt.
pub async fn release_all(conn: &mut Conn, worker: &str) -> Result<u64> {
    let n = sqlx::query(
        "UPDATE job SET status = 'ready', attempts = GREATEST(attempts - 1, 0), locked_by = NULL, lease_until = NULL
         WHERE locked_by = $1 AND status = 'running'",
    )
    .bind(worker)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n)
}

/// Result of one sweep.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// Expired leases returned to `ready`.
    pub requeued: u64,
    /// Expired leases with no attempts left, now `dead`.
    pub dead: u64,
    /// Old `done` rows deleted.
    pub vacuumed: u64,
}

/// The sweeper: expired leases go back to `ready` (or `dead` when out of
/// attempts), and `done` rows older than `done_retention_days` are deleted in
/// one batch of at most 10,000.
pub async fn sweep(conn: &mut Conn, done_retention_days: u32) -> Result<SweepReport> {
    let dead = sqlx::query(
        "UPDATE job SET status = 'dead', finished_at = now(), locked_by = NULL, lease_until = NULL,
                        last_error = COALESCE(last_error || E'\\n', '') || 'lease expired on the last attempt'
         WHERE status = 'running' AND lease_until < now() AND attempts >= max_attempts",
    )
    .execute(&mut *conn)
    .await
    .db()?
    .rows_affected();
    let requeued = sqlx::query(
        "UPDATE job SET status = 'ready', locked_by = NULL, lease_until = NULL,
                        last_error = COALESCE(last_error || E'\\n', '') || 'lease expired'
         WHERE status = 'running' AND lease_until < now() AND attempts < max_attempts",
    )
    .execute(&mut *conn)
    .await
    .db()?
    .rows_affected();
    let vacuumed = sqlx::query(
        "DELETE FROM job WHERE id IN (
           SELECT id FROM job WHERE status = 'done' AND finished_at < now() - make_interval(days => $1)
           LIMIT 10000)",
    )
    .bind(i32::try_from(done_retention_days).unwrap_or(7))
    .execute(&mut *conn)
    .await
    .db()?
    .rows_affected();
    if dead > 0 {
        metrics::counter!("bb_job_dead_total", "kind" => "lease_expired").increment(dead);
    }
    Ok(SweepReport {
        requeued,
        dead,
        vacuumed,
    })
}

/// Age promotion: `ready` jobs that have waited longer than
/// `older_than_hours` gain 5 priority points, up to `cap` (69), so backfill
/// cannot overtake fresh public demand but does eventually run. The worker
/// calls this once per `older_than_hours` period, not on every tick.
pub async fn promote_aged(conn: &mut Conn, older_than_hours: u32, cap: i16) -> Result<u64> {
    let n = sqlx::query(
        "UPDATE job SET priority = LEAST(priority + 5, $2)
         WHERE status = 'ready' AND priority < $2 AND run_at <= now()
           AND created_at < now() - make_interval(hours => $1)",
    )
    .bind(i32::try_from(older_than_hours.max(1)).unwrap_or(24))
    .bind(cap)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n)
}

/// Queue depth per queue, for metrics and `bb-cli jobs stats`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct QueueStat {
    /// Queue name.
    pub queue: String,
    /// `ready` jobs due now.
    pub ready: i64,
    /// `ready` jobs scheduled for later.
    pub scheduled: i64,
    /// `running` jobs.
    pub running: i64,
    /// `dead` jobs.
    pub dead: i64,
    /// Age of the oldest due `ready` job, seconds.
    pub oldest_ready_secs: f64,
}

/// Per-queue counts.
pub async fn stats(conn: &mut Conn) -> Result<Vec<QueueStat>> {
    sqlx::query_as(
        "SELECT queue,
                count(*) FILTER (WHERE status = 'ready' AND run_at <= now())  AS ready,
                count(*) FILTER (WHERE status = 'ready' AND run_at >  now())  AS scheduled,
                count(*) FILTER (WHERE status = 'running')                    AS running,
                count(*) FILTER (WHERE status = 'dead')                       AS dead,
                COALESCE(extract(epoch FROM now() - min(run_at) FILTER (WHERE status = 'ready' AND run_at <= now())), 0)::float8
                  AS oldest_ready_secs
         FROM job WHERE status IN ('ready', 'running', 'dead')
         GROUP BY queue ORDER BY queue",
    )
    .fetch_all(conn)
    .await
    .db()
}

/// Number of `ready` jobs of one kind (back-pressure checks).
pub async fn count_ready(conn: &mut Conn, kind: &str) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM job WHERE kind = $1 AND status = 'ready'")
        .bind(kind)
        .fetch_one(conn)
        .await
        .db()
}

/// Whether a live (`ready` or `running`) job with this dedup key exists.
pub async fn is_live(conn: &mut Conn, dedup_key: &str) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM job WHERE dedup_key = $1 AND status IN ('ready', 'running'))",
    )
    .bind(dedup_key)
    .fetch_one(conn)
    .await
    .db()
}

/// One job by ID.
pub async fn get(conn: &mut Conn, id: JobId) -> Result<Option<Job>> {
    sqlx::query_as(crate::dynsql(&format!(
        "SELECT {JOB_COLS} FROM job WHERE id = $1"
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()
}

/// Jobs in a status, newest first (`bb-cli jobs dead`, the console's jobs page).
pub async fn list_by_status(
    conn: &mut Conn,
    status: JobStatus,
    kind: Option<&str>,
    limit: i64,
) -> Result<Vec<Job>> {
    sqlx::query_as(crate::dynsql(&format!(
        "SELECT {JOB_COLS} FROM job
         WHERE status = $1::job_status AND ($2::text IS NULL OR kind = $2)
         ORDER BY COALESCE(finished_at, created_at) DESC LIMIT $3"
    )))
    .bind(status.as_str())
    .bind(kind)
    .bind(limit.clamp(1, 1000))
    .fetch_all(conn)
    .await
    .db()
}

/// `bb-cli jobs retry`: a `dead` or `failed` job goes back to `ready` with a
/// fresh attempt budget. Fails with `Conflict` when a live job has taken its
/// dedup key in the meantime.
pub async fn retry_dead(conn: &mut Conn, id: JobId) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE job SET status = 'ready', attempts = 0, run_at = now(), finished_at = NULL
         WHERE id = $1 AND status IN ('dead', 'failed')",
    )
    .bind(id.0)
    .execute(&mut *conn)
    .await
    .db()?
    .rows_affected();
    if n == 1 {
        let queue: String = sqlx::query_scalar("SELECT queue FROM job WHERE id = $1")
            .bind(id.0)
            .fetch_one(&mut *conn)
            .await
            .db()?;
        crate::notify(conn, channels::JOB, &queue).await?;
    }
    Ok(n == 1)
}

/// Operator cancel: a `ready` or `running` job becomes `failed`. A running
/// handler notices at its next heartbeat.
pub async fn cancel(conn: &mut Conn, id: JobId, reason: &str) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE job SET status = 'failed', finished_at = now(), last_error = $2, locked_by = NULL, lease_until = NULL
         WHERE id = $1 AND status IN ('ready', 'running')",
    )
    .bind(id.0)
    .bind(reason)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

// ---------------------------------------------------------------------------
// LISTEN
// ---------------------------------------------------------------------------

/// A received notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    /// Channel name.
    pub channel: String,
    /// Payload text.
    pub payload: String,
}

/// A dedicated connection that `LISTEN`s on some channels. It reconnects by
/// itself; notifications sent while it was disconnected are lost, which is
/// why every consumer also polls.
pub struct Listener(sqlx::postgres::PgListener);

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Listener")
    }
}

impl Listener {
    /// Connects and subscribes.
    pub async fn connect(pool: &PgPool, channel_names: &[&str]) -> Result<Self> {
        let mut l = sqlx::postgres::PgListener::connect_with(pool).await.db()?;
        l.listen_all(channel_names.iter().copied()).await.db()?;
        Ok(Self(l))
    }

    /// Waits for the next notification.
    pub async fn recv(&mut self) -> Result<Notification> {
        let n = self.0.recv().await.db()?;
        Ok(Notification {
            channel: n.channel().to_owned(),
            payload: n.payload().to_owned(),
        })
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// What a handler is told about the job it runs.
#[derive(Debug, Clone)]
pub struct JobCtx {
    /// Job ID.
    pub job_id: JobId,
    /// Job kind.
    pub kind: String,
    /// Queue it was leased from.
    pub queue: String,
    /// This attempt's number, starting at 1.
    pub attempt: i16,
    /// Attempts allowed.
    pub max_attempts: i16,
    /// Priority it was leased at.
    pub priority: i16,
    /// Trace parent to continue in follow-up jobs.
    pub trace_parent: Option<String>,
    /// Name of the leasing worker.
    pub worker: String,
    /// The worker's pool.
    pub pool: PgPool,
    /// The clock (fixed in the `eval` profile).
    pub clock: Arc<dyn Clock>,
    /// Becomes `true` when the worker is shutting down; long handlers should
    /// return `JobOutcome::retry_after(0s, …)` at the next safe point.
    pub shutdown: tokio::sync::watch::Receiver<bool>,
}

impl JobCtx {
    /// Whether this is the last allowed attempt.
    #[must_use]
    pub const fn is_last_attempt(&self) -> bool {
        self.attempt >= self.max_attempts
    }

    /// Whether the worker has been asked to stop.
    #[must_use]
    pub fn shutting_down(&self) -> bool {
        *self.shutdown.borrow()
    }

    /// Enqueue options that continue this job's trace at the same priority.
    #[must_use]
    pub fn follow_up(&self) -> EnqueueOpts {
        EnqueueOpts {
            priority: Some(self.priority),
            trace_parent: self.trace_parent.clone(),
            ..EnqueueOpts::default()
        }
    }

    /// A context for tests and one-off CLI runs of a handler.
    #[must_use]
    pub fn detached(kind: &str, pool: PgPool, clock: Arc<dyn Clock>) -> Self {
        let (_tx, rx) = tokio::sync::watch::channel(false);
        Self {
            job_id: JobId::new(),
            kind: kind.to_owned(),
            queue: String::new(),
            attempt: 1,
            max_attempts: 1,
            priority: bb_core::jobs::priority::DEFAULT,
            trace_parent: None,
            worker: "detached".to_owned(),
            pool,
            clock,
            shutdown: rx,
        }
    }
}

/// A job handler. Handlers must be idempotent (at-least-once delivery).
#[async_trait]
pub trait JobHandler: Send + Sync + 'static {
    /// The payload type; deserialised from `job.payload`.
    type Payload: DeserializeOwned + Send + 'static;

    /// Runs the job.
    async fn handle(&self, ctx: &JobCtx, payload: Self::Payload) -> JobOutcome;
}

/// Type-erased handler stored in the registry.
#[async_trait]
pub trait ErasedHandler: Send + Sync {
    /// Deserialises the payload and runs the handler. A payload that does
    /// not parse is `Dead` (retrying cannot fix it).
    async fn run(&self, ctx: &JobCtx, payload: Value) -> JobOutcome;
}

#[async_trait]
impl<H: JobHandler> ErasedHandler for H {
    async fn run(&self, ctx: &JobCtx, payload: Value) -> JobOutcome {
        match serde_json::from_value::<H::Payload>(payload) {
            Ok(p) => self.handle(ctx, p).await,
            Err(e) => JobOutcome::dead(format!("payload of {} does not parse: {e}", ctx.kind)),
        }
    }
}

/// Handlers by job kind.
#[derive(Default, Clone)]
pub struct HandlerRegistry {
    handlers: BTreeMap<String, Arc<dyn ErasedHandler>>,
}

impl std::fmt::Debug for HandlerRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HandlerRegistry")
            .field("kinds", &self.kinds())
            .finish()
    }
}

impl HandlerRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a handler for a kind. A second registration for the same
    /// kind replaces the first and is logged.
    pub fn register<H: JobHandler>(&mut self, kind: &str, handler: H) {
        if self
            .handlers
            .insert(kind.to_owned(), Arc::new(handler))
            .is_some()
        {
            tracing::warn!(kind, "job handler registered twice; the later one wins");
        }
    }

    /// The handler for a kind.
    #[must_use]
    pub fn get(&self, kind: &str) -> Option<Arc<dyn ErasedHandler>> {
        self.handlers.get(kind).cloned()
    }

    /// Registered kinds.
    #[must_use]
    pub fn kinds(&self) -> Vec<String> {
        self.handlers.keys().cloned().collect()
    }
}

// ---------------------------------------------------------------------------
// GPU mode
// ---------------------------------------------------------------------------

/// The `gpu_mode` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuModeRow {
    /// Mode the scheduler wants.
    pub desired: GpuMode,
    /// Mode the host agent has confirmed.
    pub actual: GpuMode,
    /// Last change.
    pub changed_at: OffsetDateTime,
    /// Free text (who asked, why).
    pub note: Option<String>,
}

impl GpuModeRow {
    /// Whether the card is in the mode the scheduler asked for.
    #[must_use]
    pub fn settled(&self) -> bool {
        self.desired == self.actual
    }
}

/// Reads the GPU mode.
pub async fn gpu_mode(conn: &mut Conn) -> Result<GpuModeRow> {
    let (desired, actual, changed_at, note): (String, String, OffsetDateTime, Option<String>) =
        sqlx::query_as("SELECT desired, actual, changed_at, note FROM gpu_mode")
            .fetch_one(conn)
            .await
            .db()?;
    Ok(GpuModeRow {
        desired: desired.parse()?,
        actual: actual.parse()?,
        changed_at,
        note,
    })
}

/// Asks for a mode (`NOTIFY bb_gpu_mode, 'desired'`). The host agent
/// `bb-gpu-agent` starts or stops containers and then calls
/// [`set_gpu_actual`].
pub async fn set_gpu_desired(conn: &mut Conn, mode: GpuMode, note: &str) -> Result<()> {
    sqlx::query("UPDATE gpu_mode SET desired = $1, changed_at = now(), note = $2")
        .bind(mode.as_str())
        .bind(note)
        .execute(&mut *conn)
        .await
        .db()?;
    crate::notify(conn, channels::GPU_MODE, "desired").await
}

/// Confirms the mode the card is really in (`NOTIFY bb_gpu_mode, 'actual'`).
pub async fn set_gpu_actual(conn: &mut Conn, mode: GpuMode) -> Result<()> {
    sqlx::query("UPDATE gpu_mode SET actual = $1, changed_at = now()")
        .bind(mode.as_str())
        .execute(&mut *conn)
        .await
        .db()?;
    crate::notify(conn, channels::GPU_MODE, "actual").await
}

/// The session-level advisory lock `bb_gpu_exclusive`. Whoever holds it
/// decides the GPU mode: the worker's GPU scheduler normally, the eval
/// harness or `bb-cli gpu mode` while they run. The lock lives and dies with
/// the connection held here.
pub struct GpuLock {
    conn: crate::PoolConn,
}

impl std::fmt::Debug for GpuLock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GpuLock")
    }
}

const GPU_LOCK_SQL_KEY: &str = "hashtextextended('bb_gpu_exclusive', 0)";

impl GpuLock {
    /// Tries to take the lock; `None` when someone else holds it.
    pub async fn try_acquire(pool: &PgPool) -> Result<Option<Self>> {
        let mut conn = pool.acquire().await.db()?;
        let got: bool = sqlx::query_scalar(crate::dynsql(&format!(
            "SELECT pg_try_advisory_lock({GPU_LOCK_SQL_KEY})"
        )))
        .fetch_one(&mut *conn)
        .await
        .db()?;
        Ok(got.then_some(Self { conn }))
    }

    /// Whether the connection (and so the lock) is still alive.
    pub async fn is_alive(&mut self) -> bool {
        sqlx::query("SELECT 1")
            .execute(&mut *self.conn)
            .await
            .is_ok()
    }

    /// The connection holding the lock, for `gpu_mode` writes.
    pub fn conn(&mut self) -> &mut Conn {
        &mut self.conn
    }

    /// Releases the lock and returns the connection to the pool.
    pub async fn release(mut self) -> Result<()> {
        sqlx::query(crate::dynsql(&format!(
            "SELECT pg_advisory_unlock({GPU_LOCK_SQL_KEY})"
        )))
        .execute(&mut *self.conn)
        .await
        .db()?;
        Ok(())
    }
}

/// Maps a job outcome to a label for `bb_job_duration_seconds`.
#[must_use]
pub fn outcome_label(outcome: &JobOutcome) -> &'static str {
    match outcome {
        JobOutcome::Done => "done",
        JobOutcome::Retry { .. } => "retry",
        JobOutcome::Dead { .. } => "dead",
    }
}

/// Convenience for handlers: run `f`, map its error to an outcome.
pub async fn run_to_outcome<F>(f: F) -> JobOutcome
where
    F: std::future::Future<Output = Result<()>> + Send,
{
    match f.await {
        Ok(()) => JobOutcome::Done,
        Err(e) => {
            if matches!(e, Error::Internal(_)) {
                tracing::error!(error = %e, "handler failed");
            }
            JobOutcome::from_error(&e)
        }
    }
}

// ---------------------------------------------------------------------------
// Periodic jobs
// ---------------------------------------------------------------------------

/// A job the worker's scheduler tick enqueues on a fixed period. Each library
/// crate lists its own in `periodic_jobs(&Config)`; the worker merges them.
/// The job is enqueued as a singleton (dedup key = kind) with payload
/// `{"v": 1}` merged with `payload`.
#[derive(Debug, Clone, PartialEq)]
pub struct Periodic {
    /// Job kind (`maint.*`, `teacher.sample`).
    pub kind: &'static str,
    /// Queue.
    pub queue: &'static str,
    /// Period.
    pub every: Duration,
    /// Priority.
    pub priority: i16,
    /// Extra payload fields.
    pub payload: Value,
}

impl Periodic {
    /// A periodic job on the `maint` queue at housekeeping priority.
    #[must_use]
    pub fn maint(kind: &'static str, every: Duration) -> Self {
        Self {
            kind,
            queue: bb_core::jobs::queue::MAINT,
            every,
            priority: bb_core::jobs::priority::HOUSEKEEPING,
            payload: Value::Object(serde_json::Map::new()),
        }
    }

    /// Sets the priority.
    #[must_use]
    pub fn with_priority(mut self, priority: i16) -> Self {
        self.priority = priority;
        self
    }
}

/// Enqueues every periodic job whose period has elapsed since it was last
/// enqueued (`periodic_job.last_enqueued_at`). Safe to call from several
/// workers: the row is claimed with an atomic update. Returns the kinds
/// enqueued.
pub async fn enqueue_due_periodic(conn: &mut Conn, jobs: &[Periodic]) -> Result<Vec<&'static str>> {
    let mut fired = Vec::new();
    for p in jobs {
        let claimed: Option<String> = sqlx::query_scalar(
            "INSERT INTO periodic_job (kind, last_enqueued_at) VALUES ($1, now())
             ON CONFLICT (kind) DO UPDATE SET last_enqueued_at = now()
             WHERE periodic_job.last_enqueued_at <= now() - make_interval(secs => $2)
             RETURNING kind",
        )
        .bind(p.kind)
        .bind(p.every.as_secs_f64())
        .fetch_optional(&mut *conn)
        .await
        .db()?;
        if claimed.is_none() {
            continue;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("v".to_owned(), Value::from(1));
        if let Value::Object(extra) = &p.payload {
            for (k, v) in extra {
                payload.insert(k.clone(), v.clone());
            }
        }
        enqueue_singleton(conn, p.queue, p.kind, Value::Object(payload), p.priority).await?;
        fired.push(p.kind);
    }
    Ok(fired)
}

// ---------------------------------------------------------------------------
// Running counts and pauses
// ---------------------------------------------------------------------------

/// Number of `running` jobs in a queue.
pub async fn count_running(conn: &mut Conn, queue: &str) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM job WHERE queue = $1 AND status = 'running'")
        .bind(queue)
        .fetch_one(conn)
        .await
        .db()
}

/// Number of due `ready` jobs of one kind.
pub async fn count_due(conn: &mut Conn, kind: &str) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM job WHERE kind = $1 AND status = 'ready' AND run_at <= now()",
    )
    .bind(kind)
    .fetch_one(conn)
    .await
    .db()
}

/// Why a queue is paused, if it is.
pub async fn paused_reason(conn: &mut Conn, queue: &str) -> Result<Option<String>> {
    sqlx::query_scalar("SELECT reason FROM queue_pause WHERE queue = $1")
        .bind(queue)
        .fetch_optional(conn)
        .await
        .db()
}

/// Pauses a queue (consumers stop leasing from it; running jobs finish).
pub async fn pause(conn: &mut Conn, queue: &str, reason: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO queue_pause (queue, reason) VALUES ($1, $2)
         ON CONFLICT (queue) DO UPDATE SET reason = EXCLUDED.reason",
    )
    .bind(queue)
    .bind(reason)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Resumes a queue. With `only_reason`, the pause is lifted only when it was
/// set with that reason (so the disk guard does not lift an operator's pause).
pub async fn resume(conn: &mut Conn, queue: &str, only_reason: Option<&str>) -> Result<bool> {
    let n = sqlx::query(
        "DELETE FROM queue_pause WHERE queue = $1 AND ($2::text IS NULL OR reason = $2)",
    )
    .bind(queue)
    .bind(only_reason)
    .execute(&mut *conn)
    .await
    .db()?
    .rows_affected();
    if n > 0 {
        crate::notify(conn, channels::JOB, queue).await?;
    }
    Ok(n > 0)
}

// ---------------------------------------------------------------------------
// Operator tools
// ---------------------------------------------------------------------------

const GPU_HOLD_KEY: &str = "gpu.hold";

/// The GPU mode an operator pinned with `bb-cli gpu mode` / `gpu hold`, if
/// any. The worker's GPU scheduler keeps the card in that mode until the
/// hold is released, whatever the window and the queue say.
pub async fn gpu_hold(conn: &mut Conn) -> Result<Option<GpuMode>> {
    let v: Option<Value> = sqlx::query_scalar("SELECT value FROM kv_state WHERE key = $1")
        .bind(GPU_HOLD_KEY)
        .fetch_optional(conn)
        .await
        .db()?;
    Ok(v.as_ref()
        .and_then(|v| v.get("mode"))
        .and_then(Value::as_str)
        .and_then(|m| m.parse::<GpuMode>().ok()))
}

/// Sets (`Some`) or releases (`None`) the operator's GPU hold.
pub async fn set_gpu_hold(conn: &mut Conn, mode: Option<GpuMode>, note: &str) -> Result<()> {
    match mode {
        Some(m) => {
            sqlx::query(
                "INSERT INTO kv_state (key, value) VALUES ($1, $2)
                 ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
            )
            .bind(GPU_HOLD_KEY)
            .bind(serde_json::json!({ "mode": m.as_str(), "note": note }))
            .execute(&mut *conn)
            .await
            .db()?;
        }
        None => {
            sqlx::query("DELETE FROM kv_state WHERE key = $1")
                .bind(GPU_HOLD_KEY)
                .execute(&mut *conn)
                .await
                .db()?;
        }
    }
    // Wake the scheduler's listeners; the payload is informational.
    crate::notify(conn, channels::GPU_MODE, "hold").await
}

/// Deletes `dead` jobs of one kind, optionally only those whose last error
/// matches a `LIKE` pattern. Returns the number deleted.
pub async fn purge_dead(conn: &mut Conn, kind: &str, error_like: Option<&str>) -> Result<u64> {
    Ok(sqlx::query(
        "DELETE FROM job WHERE status = 'dead' AND kind = $1 AND ($2::text IS NULL OR last_error LIKE $2)",
    )
    .bind(kind)
    .bind(error_like)
    .execute(conn)
    .await
    .db()?
    .rows_affected())
}
