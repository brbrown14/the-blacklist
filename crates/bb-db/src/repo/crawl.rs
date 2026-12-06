//! `crawl_state`, `crawl_feed`, `fetch_budget` and the crawl-priority queries
//! (owner: 02 ingestion; `docs/02-ingestion-connectors/crawl-scheduler.md`).

use bb_core::ids::{EntityId, JobId};
use bb_core::Result;
use serde_json::Value;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{Conn, DbResultExt, PgPool, PoolConn};

// ---------------------------------------------------------------------------
// crawl_state
// ---------------------------------------------------------------------------

/// One row of `crawl_state`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct CrawlState {
    /// Entity.
    pub entity_id: Uuid,
    /// Connector.
    pub connector: String,
    /// Last completed fetch.
    pub last_fetched_at: Option<OffsetDateTime>,
    /// Next re-crawl; `None` = retired or queued for the first time.
    pub next_due_at: Option<OffsetDateTime>,
    /// Outcome of the last attempt.
    pub last_status: Option<String>,
    /// Failures since the last success.
    pub consecutive_failures: i16,
    /// The target no longer exists upstream.
    pub gone: bool,
}

/// One `(entity, connector)` state row.
pub async fn get_state(
    conn: &mut Conn,
    entity_id: EntityId,
    connector: &str,
) -> Result<Option<CrawlState>> {
    sqlx::query_as(
        "SELECT entity_id, connector, last_fetched_at, next_due_at, last_status, consecutive_failures, gone
         FROM crawl_state WHERE entity_id = $1 AND connector = $2",
    )
    .bind(entity_id.0)
    .bind(connector)
    .fetch_optional(conn)
    .await
    .db()
}

/// Every state row of an entity.
pub async fn states_for_entity(conn: &mut Conn, entity_id: EntityId) -> Result<Vec<CrawlState>> {
    sqlx::query_as(
        "SELECT entity_id, connector, last_fetched_at, next_due_at, last_status, consecutive_failures, gone
         FROM crawl_state WHERE entity_id = $1 ORDER BY connector",
    )
    .bind(entity_id.0)
    .fetch_all(conn)
    .await
    .db()
}

/// State rows of several entities (tier-change tightening).
pub async fn states_for_entities(conn: &mut Conn, ids: &[Uuid]) -> Result<Vec<CrawlState>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT entity_id, connector, last_fetched_at, next_due_at, last_status, consecutive_failures, gone
         FROM crawl_state WHERE entity_id = ANY($1) AND NOT gone",
    )
    .bind(ids)
    .fetch_all(conn)
    .await
    .db()
}

/// Writes a state row in full.
pub async fn upsert_state(conn: &mut Conn, s: &CrawlState) -> Result<()> {
    sqlx::query(
        "INSERT INTO crawl_state (entity_id, connector, last_fetched_at, next_due_at, last_status, consecutive_failures, gone)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (entity_id, connector) DO UPDATE SET
           last_fetched_at = COALESCE(EXCLUDED.last_fetched_at, crawl_state.last_fetched_at),
           next_due_at = EXCLUDED.next_due_at, last_status = EXCLUDED.last_status,
           consecutive_failures = EXCLUDED.consecutive_failures, gone = EXCLUDED.gone",
    )
    .bind(s.entity_id)
    .bind(&s.connector)
    .bind(s.last_fetched_at)
    .bind(s.next_due_at)
    .bind(&s.last_status)
    .bind(s.consecutive_failures)
    .bind(s.gone)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Marks a pair as queued: creates the row when missing, and pushes
/// `next_due_at` to `hold_until` so the next ticks do not pick it again while
/// its job waits.
pub async fn mark_queued(
    conn: &mut Conn,
    entity_id: EntityId,
    connector: &str,
    hold_until: OffsetDateTime,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO crawl_state (entity_id, connector, next_due_at, last_status) VALUES ($1, $2, $3, 'queued')
         ON CONFLICT (entity_id, connector) DO UPDATE SET next_due_at = EXCLUDED.next_due_at",
    )
    .bind(entity_id.0)
    .bind(connector)
    .bind(hold_until)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Moves `next_due_at` earlier (never later).
pub async fn pull_due_forward(
    conn: &mut Conn,
    entity_id: Uuid,
    connector: &str,
    due: OffsetDateTime,
) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE crawl_state SET next_due_at = $3
         WHERE entity_id = $1 AND connector = $2 AND NOT gone AND next_due_at IS NOT NULL AND next_due_at > $3",
    )
    .bind(entity_id)
    .bind(connector)
    .bind(due)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// A due re-crawl.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct DueFetch {
    /// Entity.
    pub entity_id: Uuid,
    /// Connector.
    pub connector: String,
    /// `entity_kind` as text.
    pub kind: String,
    /// The entity's crawl score.
    pub crawl_priority: f32,
    /// Effective published tier, if any.
    pub tier: Option<i16>,
}

const TIER_SUBQUERY: &str = "(SELECT COALESCE(a.override_tier, a.tier) FROM assessment a
                              WHERE a.entity_id = e.id AND a.status = 'published' AND NOT a.publish_hold)";

/// Due `(entity, connector)` pairs of active entities, most overdue first.
pub async fn due_states(conn: &mut Conn, now: OffsetDateTime, limit: i64) -> Result<Vec<DueFetch>> {
    sqlx::query_as(crate::dynsql(&format!(
        "SELECT cs.entity_id, cs.connector, e.kind::text AS kind, e.crawl_priority, {TIER_SUBQUERY} AS tier
         FROM crawl_state cs JOIN entity e ON e.id = cs.entity_id
         WHERE cs.next_due_at <= $1 AND NOT cs.gone AND e.status = 'active'
         ORDER BY cs.next_due_at LIMIT $2"
    )))
    .bind(now)
    .bind(limit.clamp(1, 5000))
    .fetch_all(conn)
    .await
    .db()
}

/// Postpones due re-crawls of entities with no published assessment whose
/// score is below `min_score` ("180 days, and only when score ≥ 0.15").
pub async fn postpone_low_priority(
    conn: &mut Conn,
    now: OffsetDateTime,
    min_score: f32,
    days: i32,
) -> Result<u64> {
    let n = sqlx::query(
        "UPDATE crawl_state cs SET next_due_at = $1 + make_interval(days => $3)
         FROM entity e
         WHERE e.id = cs.entity_id AND cs.next_due_at <= $1 AND e.crawl_priority < $2
           AND NOT EXISTS (SELECT 1 FROM assessment a WHERE a.entity_id = e.id AND a.status = 'published')",
    )
    .bind(now)
    .bind(min_score)
    .bind(days)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n)
}

/// Due pairs per connector (`bb_crawl_due{connector}`, `crawl status`).
pub async fn count_due(conn: &mut Conn, now: OffsetDateTime) -> Result<Vec<(String, i64)>> {
    sqlx::query_as("SELECT connector, count(*) FROM crawl_state WHERE next_due_at <= $1 AND NOT gone GROUP BY connector")
        .bind(now)
        .fetch_all(conn)
        .await
        .db()
}

/// A backfill candidate.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct BackfillCandidate {
    /// Entity.
    pub entity_id: Uuid,
    /// `entity_kind` as text.
    pub kind: String,
    /// Crawl score.
    pub crawl_priority: f32,
}

/// The highest-priority active entities of the given kinds that have no
/// `crawl_state` row for `connector`. In-scope entities always qualify;
/// out-of-scope ones only at or above `out_of_scope_min`. With `id_source`,
/// only entities that have an external ID of that source.
pub async fn backfill_candidates(
    conn: &mut Conn,
    connector: &str,
    kinds: &[String],
    id_source: Option<&str>,
    out_of_scope_min: f32,
    limit: i64,
) -> Result<Vec<BackfillCandidate>> {
    if kinds.is_empty() || limit <= 0 {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT e.id AS entity_id, e.kind::text AS kind, e.crawl_priority
         FROM entity e
         WHERE e.status = 'active' AND e.kind::text = ANY($2) AND (e.in_scope OR e.crawl_priority >= $4)
           AND NOT EXISTS (SELECT 1 FROM crawl_state cs WHERE cs.entity_id = e.id AND cs.connector = $1)
           AND ($3::text IS NULL OR EXISTS (SELECT 1 FROM entity_external_id x WHERE x.entity_id = e.id AND x.source = $3))
         ORDER BY e.crawl_priority DESC LIMIT $5",
    )
    .bind(connector)
    .bind(kinds)
    .bind(id_source)
    .bind(out_of_scope_min)
    .bind(limit.min(5000))
    .fetch_all(conn)
    .await
    .db()
}

/// `ready` `crawl.fetch` jobs of a connector at or below `max_priority`
/// (the backfill band).
pub async fn count_ready_fetch(conn: &mut Conn, connector: &str, max_priority: i16) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM job
         WHERE kind = 'crawl.fetch' AND status = 'ready' AND priority <= $2 AND payload ->> 'connector' = $1",
    )
    .bind(connector)
    .bind(max_priority)
    .fetch_one(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// crawl_feed
// ---------------------------------------------------------------------------

/// One row of `crawl_feed`.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct CrawlFeed {
    /// Primary key.
    pub id: Uuid,
    /// Connector.
    pub connector: String,
    /// The `Seed` as JSON.
    pub seed: Value,
    /// Period in seconds.
    pub interval_secs: f64,
    /// Next run; `None` = run at the next tick.
    pub next_due_at: Option<OffsetDateTime>,
    /// Last enqueue.
    pub last_run_at: Option<OffsetDateTime>,
    /// Last outcome.
    pub last_status: Option<String>,
    /// Switch.
    pub enabled: bool,
}

const FEED_COLS: &str =
    "id, connector, seed, extract(epoch FROM \"interval\")::float8 AS interval_secs, next_due_at, \
                         last_run_at, last_status, enabled";

/// Enabled feeds that are due (a feed that never ran is due).
pub async fn due_feeds(conn: &mut Conn, now: OffsetDateTime, limit: i64) -> Result<Vec<CrawlFeed>> {
    sqlx::query_as(crate::dynsql(&format!(
        "SELECT {FEED_COLS} FROM crawl_feed
         WHERE enabled AND (next_due_at IS NULL OR next_due_at <= $1)
         ORDER BY next_due_at NULLS FIRST LIMIT $2"
    )))
    .bind(now)
    .bind(limit.clamp(1, 5000))
    .fetch_all(conn)
    .await
    .db()
}

/// Feeds, optionally of one connector.
pub async fn list_feeds(conn: &mut Conn, connector: Option<&str>) -> Result<Vec<CrawlFeed>> {
    sqlx::query_as(crate::dynsql(&format!(
        "SELECT {FEED_COLS} FROM crawl_feed WHERE ($1::text IS NULL OR connector = $1) ORDER BY connector, id"
    )))
    .bind(connector)
    .fetch_all(conn)
    .await
    .db()
}

/// Records that a feed's job was enqueued and schedules the next run.
pub async fn feed_enqueued(conn: &mut Conn, id: Uuid, now: OffsetDateTime) -> Result<()> {
    sqlx::query(
        "UPDATE crawl_feed SET last_run_at = $2, last_status = 'enqueued', next_due_at = $2 + \"interval\" WHERE id = $1",
    )
    .bind(id)
    .bind(now)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Records the outcome of a feed's discovery job, found by connector + seed.
pub async fn feed_result(
    conn: &mut Conn,
    connector: &str,
    seed: &Value,
    status: &str,
) -> Result<()> {
    sqlx::query("UPDATE crawl_feed SET last_status = $3 WHERE connector = $1 AND seed = $2")
        .bind(connector)
        .bind(seed)
        .bind(status)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// Inserts a feed or updates the interval of the existing one with the same
/// connector and seed. `enabled` is applied only on insert. Returns `true`
/// when the row was created.
pub async fn upsert_feed(
    conn: &mut Conn,
    connector: &str,
    seed: &Value,
    interval_secs: f64,
    enabled: bool,
) -> Result<bool> {
    let updated = sqlx::query(
        "UPDATE crawl_feed SET \"interval\" = make_interval(secs => $3) WHERE connector = $1 AND seed = $2",
    )
    .bind(connector)
    .bind(seed)
    .bind(interval_secs.max(60.0))
    .execute(&mut *conn)
    .await
    .db()?
    .rows_affected();
    if updated > 0 {
        return Ok(false);
    }
    let n = sqlx::query(
        "INSERT INTO crawl_feed (id, connector, seed, \"interval\", enabled) VALUES ($1, $2, $3, make_interval(secs => $4), $5)
         ON CONFLICT DO NOTHING",
    )
    .bind(Uuid::now_v7())
    .bind(connector)
    .bind(seed)
    .bind(interval_secs.max(60.0))
    .bind(enabled)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

// ---------------------------------------------------------------------------
// fetch_budget
// ---------------------------------------------------------------------------

/// Counts one request against a daily budget. Returns `false` (and counts
/// nothing) when `cap` is already used up. `cap = None` only counts.
pub async fn budget_try_consume(
    conn: &mut Conn,
    scope: &str,
    day: Date,
    cap: Option<i32>,
) -> Result<bool> {
    if cap.is_some_and(|c| c <= 0) {
        return Ok(false);
    }
    let used: Option<i32> = sqlx::query_scalar(
        "INSERT INTO fetch_budget (scope, day, used) VALUES ($1, $2, 1)
         ON CONFLICT (scope, day) DO UPDATE SET used = fetch_budget.used + 1
         WHERE $3::int IS NULL OR fetch_budget.used < $3
         RETURNING used",
    )
    .bind(scope)
    .bind(day)
    .bind(cap)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(used.is_some())
}

/// Requests counted against every scope on one day.
pub async fn budget_used_all(conn: &mut Conn, day: Date) -> Result<Vec<(String, i32)>> {
    sqlx::query_as("SELECT scope, used FROM fetch_budget WHERE day = $1 ORDER BY scope")
        .bind(day)
        .fetch_all(conn)
        .await
        .db()
}

/// Deletes budget rows older than `before`.
pub async fn budget_vacuum(conn: &mut Conn, before: Date) -> Result<u64> {
    let n = sqlx::query("DELETE FROM fetch_budget WHERE day < $1")
        .bind(before)
        .execute(conn)
        .await
        .db()?
        .rows_affected();
    Ok(n)
}

// ---------------------------------------------------------------------------
// Crawl priority
// ---------------------------------------------------------------------------

/// The effective published tier of an entity.
pub async fn published_tier(conn: &mut Conn, entity_id: EntityId) -> Result<Option<i16>> {
    let tier: Option<Option<i16>> = sqlx::query_scalar(
        "SELECT COALESCE(a.override_tier, a.tier) FROM assessment a
         WHERE a.entity_id = $1 AND a.status = 'published' AND NOT a.publish_hold",
    )
    .bind(entity_id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(tier.flatten())
}

/// Active entities with a published tier of at least `min_tier`:
/// `(id, tier)`.
pub async fn flagged_entities(conn: &mut Conn, min_tier: i16) -> Result<Vec<(Uuid, i16)>> {
    sqlx::query_as(
        "SELECT a.entity_id, COALESCE(a.override_tier, a.tier)::smallint
         FROM assessment a JOIN entity e ON e.id = a.entity_id
         WHERE a.status = 'published' AND NOT a.publish_hold AND e.status = 'active'
           AND COALESCE(a.override_tier, a.tier) >= $1",
    )
    .bind(min_tier)
    .fetch_all(conn)
    .await
    .db()
}

/// Names of flagged entities for the recurring news queries:
/// `(id, kind, canonical_name, tier)`.
pub async fn flagged_names(
    conn: &mut Conn,
    min_tier: i16,
    kinds: &[String],
) -> Result<Vec<(Uuid, String, String, i16)>> {
    sqlx::query_as(
        "SELECT e.id, e.kind::text, e.canonical_name, COALESCE(a.override_tier, a.tier)::smallint
         FROM assessment a JOIN entity e ON e.id = a.entity_id
         WHERE a.status = 'published' AND NOT a.publish_hold AND e.status = 'active'
           AND COALESCE(a.override_tier, a.tier) >= $1 AND e.kind::text = ANY($2)
         ORDER BY e.id",
    )
    .bind(min_tier)
    .bind(kinds)
    .fetch_all(conn)
    .await
    .db()
}

/// Entities one hop from any of `ids` in the proximity graph: direct
/// `member_of`, `split_with`, `released_on` and `played_at` neighbours,
/// bands sharing a member, label-mates (labels with at most `label_cap`
/// bands) and festival-mates (at most `festival_cap` acts).
pub async fn one_hop(
    conn: &mut Conn,
    ids: &[Uuid],
    label_cap: i64,
    festival_cap: i64,
) -> Result<Vec<Uuid>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        "WITH src AS (SELECT unnest($1::uuid[]) AS id)
         SELECT DISTINCT t.to_id FROM (
           SELECT e.dst_id AS to_id FROM src s JOIN edge e ON e.src_id = s.id
            WHERE e.kind IN ('member_of', 'split_with', 'released_on', 'played_at')
           UNION ALL
           SELECT e.src_id FROM src s JOIN edge e ON e.dst_id = s.id
            WHERE e.kind IN ('member_of', 'split_with')
               OR (e.kind = 'released_on' AND
                   (SELECT count(DISTINCT r.src_id) FROM edge r WHERE r.dst_id = s.id AND r.kind = 'released_on') <= $2)
               OR (e.kind = 'played_at' AND
                   (SELECT count(DISTINCT r.src_id) FROM edge r WHERE r.dst_id = s.id AND r.kind = 'played_at') <= $3)
           UNION ALL
           SELECT m2.dst_id FROM src s
             JOIN edge m1 ON m1.dst_id = s.id AND m1.kind = 'member_of'
             JOIN edge m2 ON m2.src_id = m1.src_id AND m2.kind = 'member_of' AND m2.dst_id <> s.id
           UNION ALL
           SELECT r2.src_id FROM src s
             JOIN edge r1 ON r1.src_id = s.id AND r1.kind = 'released_on'
             JOIN edge r2 ON r2.dst_id = r1.dst_id AND r2.kind = 'released_on' AND r2.src_id <> s.id
            WHERE (SELECT count(DISTINCT r3.src_id) FROM edge r3 WHERE r3.dst_id = r1.dst_id AND r3.kind = 'released_on') <= $2
           UNION ALL
           SELECT p2.src_id FROM src s
             JOIN edge p1 ON p1.src_id = s.id AND p1.kind = 'played_at'
             JOIN edge p2 ON p2.dst_id = p1.dst_id AND p2.kind = 'played_at' AND p2.src_id <> s.id
            WHERE (SELECT count(DISTINCT p3.src_id) FROM edge p3 WHERE p3.dst_id = p1.dst_id AND p3.kind = 'played_at') <= $3
         ) t",
    )
    .bind(ids)
    .bind(label_cap)
    .bind(festival_cap)
    .fetch_all(conn)
    .await
    .db()
}

/// Per-entity inputs of the crawl score.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct PriorityInput {
    /// Entity.
    pub id: Uuid,
    /// `entity_kind` as text.
    pub kind: String,
    /// Decayed demand counter.
    pub search_demand: i32,
    /// Stored score.
    pub crawl_priority: f32,
    /// Effective published tier.
    pub tier: Option<i16>,
    /// Oldest completed fetch over the entity's connectors.
    pub oldest_fetch: Option<OffsetDateTime>,
    /// Connectors that have fetched the entity at least once.
    pub fetched_connectors: i64,
}

fn priority_select() -> String {
    format!(
        "SELECT e.id, e.kind::text AS kind, e.search_demand, e.crawl_priority, {TIER_SUBQUERY} AS tier,
                (SELECT min(cs.last_fetched_at) FROM crawl_state cs
                  WHERE cs.entity_id = e.id AND cs.last_fetched_at IS NOT NULL) AS oldest_fetch,
                (SELECT count(*) FROM crawl_state cs
                  WHERE cs.entity_id = e.id AND cs.last_fetched_at IS NOT NULL) AS fetched_connectors
         FROM entity e"
    )
}

/// A page of score inputs in ID order. With `full = false`, only entities
/// whose inputs may have changed since `since` (edited, crawled, in demand)
/// or that are listed in `extra_ids` (the proximity neighbourhood).
pub async fn priority_inputs_page(
    conn: &mut Conn,
    after: Option<Uuid>,
    limit: i64,
    full: bool,
    since: OffsetDateTime,
    extra_ids: &[Uuid],
) -> Result<Vec<PriorityInput>> {
    sqlx::query_as(crate::dynsql(&format!(
        "{} WHERE e.status = 'active' AND ($1::uuid IS NULL OR e.id > $1)
           AND ($3 OR e.updated_at >= $4 OR e.last_crawled_at >= $4 OR e.search_demand > 0 OR e.id = ANY($5))
         ORDER BY e.id LIMIT $2",
        priority_select()
    )))
    .bind(after)
    .bind(limit.clamp(1, 50_000))
    .bind(full)
    .bind(since)
    .bind(extra_ids)
    .fetch_all(conn)
    .await
    .db()
}

/// Score inputs of one entity.
pub async fn priority_input(conn: &mut Conn, entity_id: EntityId) -> Result<Option<PriorityInput>> {
    sqlx::query_as(crate::dynsql(&format!(
        "{} WHERE e.id = $1",
        priority_select()
    )))
    .bind(entity_id.0)
    .fetch_optional(conn)
    .await
    .db()
}

/// Writes scores; `ids[i]` gets `scores[i]`. Rows whose score would move by
/// less than 0.001 are left alone.
pub async fn set_priorities(conn: &mut Conn, ids: &[Uuid], scores: &[f32]) -> Result<u64> {
    if ids.is_empty() || ids.len() != scores.len() {
        return Ok(0);
    }
    let n = sqlx::query(
        "UPDATE entity e SET crawl_priority = u.p
         FROM unnest($1::uuid[], $2::real[]) AS u(id, p)
         WHERE e.id = u.id AND abs(e.crawl_priority - u.p) > 0.001",
    )
    .bind(ids)
    .bind(scores)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n)
}

/// Multiplies every positive `search_demand` by `factor` (rounding down).
pub async fn decay_demand(conn: &mut Conn, factor: f64) -> Result<u64> {
    let n = sqlx::query(
        "UPDATE entity SET search_demand = floor(search_demand * $1)::int WHERE search_demand > 0",
    )
    .bind(factor.clamp(0.0, 1.0))
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n)
}

// ---------------------------------------------------------------------------
// Job checkpoint and advisory locks
// ---------------------------------------------------------------------------

/// Replaces the payload of a running job. Dump imports checkpoint into their
/// own payload so that a retry resumes (F-10).
pub async fn set_job_payload(conn: &mut Conn, job_id: JobId, payload: &Value) -> Result<()> {
    sqlx::query("UPDATE job SET payload = $2 WHERE id = $1 AND status = 'running'")
        .bind(job_id.0)
        .bind(payload)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// Puts a running job back to `ready` at `run_at` without counting the
/// attempt. Used when a fetch is deferred by the rate limiter, a daily budget
/// or an open circuit breaker: waiting is not a failure. Returns `false` when
/// the job is no longer held by `worker`. The handler must then return
/// `JobOutcome::Done`; the queue's `finish` only touches rows it still holds.
pub async fn defer_job(
    conn: &mut Conn,
    job_id: JobId,
    worker: &str,
    run_at: OffsetDateTime,
) -> Result<bool> {
    let done = sqlx::query(
        "UPDATE job
            SET status = 'ready', attempts = GREATEST(attempts - 1, 0), run_at = $3,
                locked_by = NULL, lease_until = NULL
          WHERE id = $1 AND locked_by = $2 AND status = 'running'",
    )
    .bind(job_id.0)
    .bind(worker)
    .bind(run_at)
    .execute(conn)
    .await
    .db()?;
    Ok(done.rows_affected() > 0)
}

/// Name of the lock held by the one process that consumes the `fetch` queue
/// (ADR I-06).
pub const FETCH_LEADER_LOCK: &str = "bb_fetch_leader";
/// Name of the lock held by the one running dump import.
pub const DUMP_IMPORT_LOCK: &str = "bb_dump_import";

/// A session-level Postgres advisory lock. It lives and dies with the
/// connection held here.
pub struct AdvisoryLock {
    conn: PoolConn,
    name: String,
}

impl std::fmt::Debug for AdvisoryLock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdvisoryLock")
            .field("name", &self.name)
            .finish()
    }
}

impl AdvisoryLock {
    /// Tries to take the lock called `name`; `None` when another session
    /// holds it.
    pub async fn try_acquire(pool: &PgPool, name: &str) -> Result<Option<Self>> {
        let mut conn = pool.acquire().await.db()?;
        let got: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1, 0))")
            .bind(name)
            .fetch_one(&mut *conn)
            .await
            .db()?;
        Ok(got.then(|| Self {
            conn,
            name: name.to_owned(),
        }))
    }

    /// Whether the connection (and so the lock) is still alive.
    pub async fn is_alive(&mut self) -> bool {
        sqlx::query("SELECT 1")
            .execute(&mut *self.conn)
            .await
            .is_ok()
    }

    /// Releases the lock and returns the connection to the pool.
    pub async fn release(mut self) -> Result<()> {
        sqlx::query("SELECT pg_advisory_unlock(hashtextextended($1, 0))")
            .bind(&self.name)
            .execute(&mut *self.conn)
            .await
            .db()?;
        Ok(())
    }
}
