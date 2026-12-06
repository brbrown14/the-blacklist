//! The staff console's SQL (`docs/05-review-moderation/`): `review_action`,
//! soft locks, the review queues and the results map, and the review-side
//! reads and writes on assessments, claims, spot checks, merge candidates,
//! the lexicon, source domains and documents.
//!
//! Conventions of this module:
//!
//! - **Read models are built as JSON in SQL** (`jsonb_build_object`) and
//!   returned as `serde_json::Value`; the admin API passes them through.
//!   Timestamps in them are ISO 8601 as Postgres prints them.
//! - **`ETags` are computed in SQL** by [`etag_sql`] from `updated_at`, in the
//!   read models and in the `…_lock` functions alike, so that the value a
//!   client read and the value a mutation compares can never drift apart.
//!   Every mutation here sets `updated_at = clock_timestamp()`.
//! - Mutations take the row lock first (`…_lock`, `FOR UPDATE`), the caller
//!   checks `If-Match` and the state machine, then calls the write.
//! - Publishing, withdrawing and merging are **not** here: they belong to
//!   `repo::assessment` and `repo::er`.

use bb_core::enums::{
    AssessmentStatus, ClaimPolarity, ClaimType, DatePrecision, EffectiveSource, MergeStatus,
    ReputationTier, ReviewStatus, Verdict,
};
use bb_core::ids::{
    AssessmentId, ChunkId, ClaimId, DisputeId, DocId, EntityId, LexiconTermId, MergeCandidateId,
    ReviewActionId, SpotCheckId, StaffId,
};
use bb_core::text::{match_form, squash_whitespace};
use bb_core::{Error, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{Conn, DbResultExt};

// ---------------------------------------------------------------------------
// ETags and generic row locks
// ---------------------------------------------------------------------------

/// SQL expression for the `ETag` of a row, from its `updated_at` column:
/// the quoted hex of the timestamp in microseconds.
#[must_use]
pub fn etag_sql(col: &str) -> String {
    format!("('\"' || to_hex((extract(epoch FROM {col}) * 1000000)::bigint) || '\"')")
}

/// Tables whose rows carry an `ETag` and can be locked by primary key with
/// [`lock_etag`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Versioned {
    /// `entity`
    Entity,
    /// `lexicon_term`
    LexiconTerm,
    /// `spot_check` (no `updated_at`; the `ETag` covers the answer state)
    SpotCheck,
}

impl Versioned {
    const fn table(self) -> &'static str {
        match self {
            Self::Entity => "entity",
            Self::LexiconTerm => "lexicon_term",
            Self::SpotCheck => "spot_check",
        }
    }

    fn etag(self) -> String {
        match self {
            Self::Entity | Self::LexiconTerm => etag_sql("updated_at"),
            Self::SpotCheck => SPOT_CHECK_ETAG.to_owned(),
        }
    }
}

const SPOT_CHECK_ETAG: &str =
    "('\"' || md5(issued_at::text || COALESCE(answered_at::text, '') || expired::text) || '\"')";

const MODEL_ETAG: &str = "('\"' || md5(status::text || COALESCE(promoted_at::text, '') || COALESCE(retired_at::text, '') \
                          || COALESCE(approved_by::text, '')) || '\"')";

/// Locks one row `FOR UPDATE` and returns its current `ETag`, or `None` when
/// the row does not exist.
pub async fn lock_etag(conn: &mut Conn, table: Versioned, id: Uuid) -> Result<Option<String>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT {} FROM {} WHERE id = $1 FOR UPDATE",
        table.etag(),
        table.table()
    )))
    .bind(id)
    .fetch_optional(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// review_action
// ---------------------------------------------------------------------------

/// One human action to record (`review_action`; also a reference-set label,
/// R-14).
#[derive(Debug, Clone, PartialEq)]
pub struct NewReviewAction {
    /// Primary key (`UUIDv7`).
    pub id: ReviewActionId,
    /// Who acted.
    pub actor_id: StaffId,
    /// Action name, e.g. `claim.reject` (the names in `audit-log.md`, plus
    /// `marked_reviewed`).
    pub action: String,
    /// Target type, e.g. `claim`.
    pub target_type: String,
    /// Target row, when it has a UUID key.
    pub target_id: Option<Uuid>,
    /// Free-text reason or note.
    pub reason: Option<String>,
    /// Changed fields before.
    pub before: Option<Value>,
    /// Changed fields after (reason codes, corrections).
    pub after: Option<Value>,
    /// Dispute the action was taken for.
    pub dispute_id: Option<DisputeId>,
    /// Time of the action.
    pub at: OffsetDateTime,
}

/// Inserts a `review_action` row.
pub async fn insert_action(conn: &mut Conn, a: &NewReviewAction) -> Result<()> {
    sqlx::query(
        "INSERT INTO review_action (id, actor_id, action, target_type, target_id, reason, before, after, dispute_id, at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(a.id.0)
    .bind(a.actor_id.0)
    .bind(&a.action)
    .bind(&a.target_type)
    .bind(a.target_id)
    .bind(&a.reason)
    .bind(&a.before)
    .bind(&a.after)
    .bind(a.dispute_id.map(|d| d.0))
    .bind(a.at)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Review actions on one target, newest first (history panels).
pub async fn actions_for_target(
    conn: &mut Conn,
    target_type: &str,
    target_id: Uuid,
    limit: i64,
) -> Result<Vec<Value>> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('id', ra.id, 'actor_id', ra.actor_id,
                                   'actor_name', (SELECT s.display_name FROM staff_user s WHERE s.id = ra.actor_id),
                                   'action', ra.action, 'target_type', ra.target_type, 'target_id', ra.target_id,
                                   'reason', ra.reason, 'before', ra.before, 'after', ra.after,
                                   'dispute_id', ra.dispute_id, 'at', ra.at)
         FROM review_action ra WHERE ra.target_type = $1 AND ra.target_id = $2
         ORDER BY ra.at DESC LIMIT $3",
    )
    .bind(target_type)
    .bind(target_id)
    .bind(limit.clamp(1, 1000))
    .fetch_all(conn)
    .await
    .db()
}

/// Who set the override that is currently on an assessment (the actor of
/// the newest `assessment.override_set` action on it).
pub async fn override_setter(
    conn: &mut Conn,
    assessment_id: AssessmentId,
) -> Result<Option<StaffId>> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "SELECT actor_id FROM review_action
         WHERE target_type = 'assessment' AND target_id = $1 AND action = 'assessment.override_set'
         ORDER BY at DESC LIMIT 1",
    )
    .bind(assessment_id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(id.map(StaffId))
}

// ---------------------------------------------------------------------------
// Soft locks (review_claim_lock)
// ---------------------------------------------------------------------------

/// Result of trying to claim an entity's review workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockOutcome {
    /// The caller holds the lock until this time.
    Held(OffsetDateTime),
    /// Somebody else holds it.
    Taken {
        /// The holder.
        by: StaffId,
        /// Until when.
        until: OffsetDateTime,
    },
}

/// Claims (or extends) the soft lock on an entity. An expired lock of
/// another user is taken over.
pub async fn lock_entity(
    conn: &mut Conn,
    entity_id: EntityId,
    staff: StaffId,
    until: OffsetDateTime,
    now: OffsetDateTime,
) -> Result<LockOutcome> {
    let got: Option<OffsetDateTime> = sqlx::query_scalar(
        "INSERT INTO review_claim_lock (entity_id, staff_user_id, locked_until) VALUES ($1, $2, $3)
         ON CONFLICT (entity_id) DO UPDATE
           SET staff_user_id = EXCLUDED.staff_user_id, locked_until = EXCLUDED.locked_until
           WHERE review_claim_lock.staff_user_id = EXCLUDED.staff_user_id OR review_claim_lock.locked_until < $4
         RETURNING locked_until",
    )
    .bind(entity_id.0)
    .bind(staff.0)
    .bind(until)
    .bind(now)
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    if let Some(until) = got {
        return Ok(LockOutcome::Held(until));
    }
    let holder: Option<(Uuid, OffsetDateTime)> = sqlx::query_as(
        "SELECT staff_user_id, locked_until FROM review_claim_lock WHERE entity_id = $1",
    )
    .bind(entity_id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    match holder {
        Some((by, until)) => Ok(LockOutcome::Taken {
            by: StaffId(by),
            until,
        }),
        None => Err(Error::Conflict("the lock changed hands; try again".into())),
    }
}

/// Releases the caller's soft lock (or anybody's, with `force`). Returns
/// whether a lock was removed.
pub async fn unlock_entity(
    conn: &mut Conn,
    entity_id: EntityId,
    staff: StaffId,
    force: bool,
) -> Result<bool> {
    let n = sqlx::query(
        "DELETE FROM review_claim_lock WHERE entity_id = $1 AND ($3 OR staff_user_id = $2)",
    )
    .bind(entity_id.0)
    .bind(staff.0)
    .bind(force)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n > 0)
}

// ---------------------------------------------------------------------------
// Dashboard and review load
// ---------------------------------------------------------------------------

/// Counts and oldest item per queue, review progress per tier, overdue
/// disputes, dead jobs, backlogs, the GPU mode and the review mode.
pub async fn dashboard_json(conn: &mut Conn, now: OffsetDateTime) -> Result<Value> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object(
           'queues', jsonb_build_object(
             'assessments', (SELECT jsonb_build_object('count', count(*), 'oldest_at', min(created_at))
                             FROM assessment WHERE status = 'in_review'),
             'awaiting_second', (SELECT count(*) FROM assessment
                                 WHERE status = 'in_review' AND reviewed_by IS NOT NULL AND second_reviewed_by IS NULL),
             'unreviewed_results', (SELECT jsonb_build_object('count', count(*), 'oldest_at', min(published_at))
                                    FROM assessment WHERE status = 'published' AND reviewed_by IS NULL),
             'merge_candidates', (SELECT jsonb_build_object('count', count(*), 'oldest_at', min(created_at))
                                  FROM merge_candidate WHERE status = 'pending'),
             'disputes', (SELECT jsonb_build_object('count', count(*), 'oldest_at', min(created_at))
                          FROM dispute WHERE status IN ('open', 'investigating')),
             'tips', (SELECT jsonb_build_object('count', count(*), 'oldest_at', min(created_at))
                      FROM tip WHERE status = 'new'),
             'spot_checks', (SELECT jsonb_build_object('count', count(*), 'oldest_at', min(issued_at))
                             FROM spot_check WHERE answered_at IS NULL AND NOT expired),
             'model_updates', (SELECT jsonb_build_object('count', count(*), 'oldest_at', min(created_at))
                               FROM model_version WHERE status = 'awaiting_approval'),
             'dormant_ties', (SELECT count(*) FROM assessment
                              WHERE status = 'published' AND reviewed_by IS NULL
                                AND rule_trace -> 'review_reasons' @> '[\"dormant_ties\"]'::jsonb)),
           'review_progress', (SELECT COALESCE(jsonb_object_agg(t.tier::text,
                                        jsonb_build_object('total', t.total, 'reviewed', t.reviewed)), '{}'::jsonb)
                               FROM (SELECT COALESCE(override_tier, tier) AS tier, count(*) AS total,
                                            count(*) FILTER (WHERE reviewed_by IS NOT NULL) AS reviewed
                                     FROM assessment WHERE status = 'published' GROUP BY 1) t),
           'overdue_disputes', (SELECT count(*) FROM dispute
                                WHERE status IN ('open', 'investigating') AND sla_due_at < $1::timestamptz),
           'dead_jobs', (SELECT count(*) FROM job WHERE status = 'dead'),
           'rescore_backlog', (SELECT count(*) FROM job WHERE kind = 'assessment.score' AND status IN ('ready', 'running')),
           'analysis_backlog', (SELECT count(*) FROM job WHERE kind = 'analysis.run' AND status IN ('ready', 'running')),
           'gpu_mode', (SELECT jsonb_build_object('desired', desired, 'actual', actual, 'changed_at', changed_at) FROM gpu_mode),
           'review_mode', (SELECT review_mode FROM deployment_setting),
           'active_reviewers', (SELECT count(*) FROM staff_user WHERE active AND role IN ('admin', 'reviewer')))",
    )
    .bind(now)
    .fetch_one(conn)
    .await
    .db()
}

/// The review backlog of G-16: unreviewed T3/T4 results, pending spot checks
/// and pending model approvals.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Backlog {
    /// Items waiting now.
    pub items: i64,
    /// Items waiting now that were already waiting a week ago (a lower bound
    /// of last week's backlog).
    pub items_week_ago: i64,
    /// Age of the oldest waiting item, in days.
    pub oldest_days: f64,
}

/// Measures the review backlog.
pub async fn backlog(conn: &mut Conn, now: OffsetDateTime) -> Result<Backlog> {
    let (items, items_week_ago, oldest_days): (i64, i64, f64) = sqlx::query_as(
        "WITH items AS (
           SELECT COALESCE(published_at, created_at) AS since FROM assessment
            WHERE status IN ('published', 'in_review') AND reviewed_by IS NULL AND COALESCE(override_tier, tier) IN (3, 4)
           UNION ALL
           SELECT issued_at FROM spot_check WHERE answered_at IS NULL AND NOT expired
           UNION ALL
           SELECT created_at FROM model_version WHERE status = 'awaiting_approval'
         )
         SELECT count(*),
                count(*) FILTER (WHERE since < $1::timestamptz - interval '7 days'),
                COALESCE(extract(epoch FROM $1::timestamptz - min(since)) / 86400.0, 0)::float8
         FROM items",
    )
    .bind(now)
    .fetch_one(conn)
    .await
    .db()?;
    Ok(Backlog {
        items,
        items_week_ago,
        oldest_days,
    })
}

/// Per week for the last `weeks` weeks: review clicks, estimated minutes
/// (gaps of at most five minutes between consecutive actions of one user),
/// and spot checks answered and offered. Oldest week first.
pub async fn review_load_weeks(
    conn: &mut Conn,
    weeks: i32,
    now: OffsetDateTime,
) -> Result<Vec<Value>> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'week', to_char(g.week, 'IYYY-\"W\"IW'),
            'week_start', g.week,
            'clicks', (SELECT count(*) FROM review_action ra
                       WHERE ra.at >= g.week AND ra.at < g.week + interval '7 days'),
            'minutes_est', (SELECT round((COALESCE(sum(x.gap), 0) / 60.0)::numeric, 1)
                            FROM (SELECT extract(epoch FROM ra.at - lag(ra.at) OVER (PARTITION BY ra.actor_id ORDER BY ra.at)) AS gap
                                  FROM review_action ra
                                  WHERE ra.at >= g.week AND ra.at < g.week + interval '7 days') x
                            WHERE x.gap <= 300),
            'spot_checks_answered', (SELECT count(*) FROM spot_check s
                                     WHERE s.answered_at >= g.week AND s.answered_at < g.week + interval '7 days'),
            'spot_checks_offered', (SELECT count(*) FROM spot_check s
                                    WHERE s.issued_at >= g.week AND s.issued_at < g.week + interval '7 days'),
            'backlog', NULL, 'oldest_backlog_days', NULL)
         FROM generate_series(date_trunc('week', $1::timestamptz) - make_interval(weeks => $2::int - 1),
                              date_trunc('week', $1::timestamptz), interval '7 days') AS g(week)
         ORDER BY g.week",
    )
    .bind(now)
    .bind(weeks.clamp(1, 104))
    .fetch_all(conn)
    .await
    .db()
}

/// Whether the revisit banner was dismissed in the current ISO week.
pub async fn banner_dismissed(conn: &mut Conn, now: OffsetDateTime) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM review_action
                        WHERE action = 'review_load.banner_dismiss' AND at >= date_trunc('week', $1::timestamptz))",
    )
    .bind(now)
    .fetch_one(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// Assessment queue
// ---------------------------------------------------------------------------

/// Filters of the assessment queue.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QueueFilter {
    /// Proposed (effective) tier.
    pub tier: Option<i32>,
    /// Only bands with (or without) an open dispute.
    pub has_dispute: Option<bool>,
    /// Only locked (or unlocked) items.
    pub locked: Option<bool>,
    /// Only items waiting for (or not waiting for) a second approval.
    pub awaiting_second: Option<bool>,
}

/// The assessment queue: the newest `in_review` assessment per entity,
/// ordered by `review_priority` (queues-and-workflows.md), ties oldest first.
pub async fn queue_assessments(
    conn: &mut Conn,
    f: &QueueFilter,
    now: OffsetDateTime,
    limit: i64,
    offset: i64,
) -> Result<Vec<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT to_jsonb(x) FROM (
           SELECT l.id AS assessment_id,
                  jsonb_build_object('id', e.id, 'name', e.canonical_name, 'kind', e.kind::text,
                                     'disambiguation', e.disambiguation, 'country', e.country::text) AS entity,
                  COALESCE(l.override_tier, l.tier) AS proposed_tier,
                  p.tier AS published_tier,
                  l.created_at,
                  (l.reviewed_by IS NOT NULL AND l.second_reviewed_by IS NULL) AS awaiting_second,
                  l.reviewed_by AS first_approved_by,
                  CASE WHEN lk.locked_until > $1::timestamptz THEN lk.staff_user_id END AS locked_by,
                  CASE WHEN lk.locked_until > $1::timestamptz THEN lk.locked_until END AS locked_until,
                  dsp.has AS has_open_dispute,
                  (40 * dsp.has::int
                   + 25 * LEAST(1.0, e.search_demand / 50.0)
                   + 15 * (p.tier IS NOT NULL AND p.tier <> COALESCE(l.override_tier, l.tier))::int
                   + 10 * (COALESCE(l.override_tier, l.tier) = 4)::int
                   +  5 * (COALESCE(l.override_tier, l.tier) = 1)::int
                   +  5 * LEAST(1.0, extract(epoch FROM $1::timestamptz - l.created_at) / 1209600.0))::float8 AS review_priority,
                  {etag} AS etag
           FROM (SELECT DISTINCT ON (a.entity_id) a.* FROM assessment a
                 WHERE a.status = 'in_review' ORDER BY a.entity_id, a.created_at DESC) l
           JOIN entity e ON e.id = l.entity_id
           LEFT JOIN LATERAL (SELECT COALESCE(pa.override_tier, pa.tier) AS tier FROM assessment pa
                              WHERE pa.entity_id = l.entity_id AND pa.status = 'published' LIMIT 1) p ON true
           LEFT JOIN review_claim_lock lk ON lk.entity_id = l.entity_id
           CROSS JOIN LATERAL (SELECT EXISTS (SELECT 1 FROM dispute d
                                              WHERE d.entity_id = l.entity_id
                                                AND d.status IN ('open', 'investigating')) AS has) dsp
         ) x
         WHERE ($2::int IS NULL OR x.proposed_tier = $2::int)
           AND ($3::boolean IS NULL OR x.has_open_dispute = $3::boolean)
           AND ($4::boolean IS NULL OR (x.locked_by IS NOT NULL) = $4::boolean)
           AND ($5::boolean IS NULL OR x.awaiting_second = $5::boolean)
         ORDER BY x.review_priority DESC, x.created_at ASC
         LIMIT $6 OFFSET $7",
        etag = etag_sql("l.updated_at")
    )))
    .bind(now)
    .bind(f.tier)
    .bind(f.has_dispute)
    .bind(f.locked)
    .bind(f.awaiting_second)
    .bind(limit.clamp(1, 1000))
    .bind(offset.max(0))
    .fetch_all(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// Results map
// ---------------------------------------------------------------------------

/// Filters of the results map (console screen 15).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResultsFilter {
    /// Effective tier.
    pub tier: Option<i32>,
    /// Reviewed / unreviewed.
    pub reviewed: Option<bool>,
    /// A review reason the result must carry.
    pub reason: Option<String>,
    /// Entity kind.
    pub kind: Option<String>,
    /// ISO country code.
    pub country: Option<String>,
    /// `rule_trace.temporal.trajectory`.
    pub trajectory: Option<String>,
    /// `change_cause` of the current assessment.
    pub change_cause: Option<String>,
    /// Only results scored at or after this time.
    pub changed_since: Option<OffsetDateTime>,
    /// Only results with (or without) an association from an unreviewed
    /// neighbour.
    pub from_unreviewed: Option<bool>,
}

/// One row per entity with a current result: the published assessment, or
/// the newest one in review when nothing is published.
const RESULTS_BASE: &str = "
  SELECT cur.entity_id, e.canonical_name AS name, e.kind::text AS kind, e.country::text AS country,
         COALESCE(cur.override_tier, cur.tier) AS tier, cur.confidence, cur.score AS p,
         (cur.reviewed_by IS NOT NULL) AS reviewed, (cur.override_tier IS NOT NULL) AS overridden,
         rr.reasons AS review_reasons,
         EXISTS (SELECT 1 FROM jsonb_array_elements_text(rr.reasons) r WHERE r <> 'tier_requires_review') AS blocking,
         EXISTS (SELECT 1 FROM jsonb_array_elements(
                   CASE WHEN jsonb_typeof(cur.rule_trace -> 'association') = 'array'
                        THEN cur.rule_trace -> 'association' ELSE '[]'::jsonb END) x
                 WHERE x ->> 'from_unreviewed' = 'true') AS from_unreviewed,
         cur.rule_trace -> 'temporal' ->> 'trajectory' AS trajectory,
         cur.change_cause AS last_change_cause, cur.id AS assessment_id, cur.created_at AS scored_at,
         cur.status::text AS status, e.search_demand
  FROM (SELECT DISTINCT ON (a.entity_id) a.* FROM assessment a
        WHERE a.status IN ('published', 'in_review')
        ORDER BY a.entity_id, (a.status = 'published') DESC, a.created_at DESC) cur
  JOIN entity e ON e.id = cur.entity_id
  CROSS JOIN LATERAL (SELECT CASE WHEN jsonb_typeof(cur.rule_trace -> 'review_reasons') = 'array'
                                  THEN cur.rule_trace -> 'review_reasons' ELSE '[]'::jsonb END AS reasons) rr";

const RESULTS_WHERE: &str = "
  ($1::int IS NULL OR r.tier = $1::int)
  AND ($2::boolean IS NULL OR r.reviewed = $2::boolean)
  AND ($3::text IS NULL OR r.review_reasons @> jsonb_build_array($3::text))
  AND ($4::text IS NULL OR r.kind = $4::text)
  AND ($5::text IS NULL OR r.country = upper($5::text))
  AND ($6::text IS NULL OR r.trajectory = $6::text)
  AND ($7::text IS NULL OR r.last_change_cause = $7::text)
  AND ($8::timestamptz IS NULL OR r.scored_at >= $8::timestamptz)
  AND ($9::boolean IS NULL OR r.from_unreviewed = $9::boolean)";

/// Results-map rows, in entity-ID order (a stable order for paging through
/// tens of thousands of rows).
pub async fn results(
    conn: &mut Conn,
    f: &ResultsFilter,
    limit: i64,
    offset: i64,
) -> Result<Vec<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT to_jsonb(r) - 'search_demand' FROM ({RESULTS_BASE}) r
         WHERE {RESULTS_WHERE}
         ORDER BY r.entity_id LIMIT $10 OFFSET $11"
    )))
    .bind(f.tier)
    .bind(f.reviewed)
    .bind(&f.reason)
    .bind(&f.kind)
    .bind(&f.country)
    .bind(&f.trajectory)
    .bind(&f.change_cause)
    .bind(f.changed_since)
    .bind(f.from_unreviewed)
    .bind(limit.clamp(1, 10_000))
    .bind(offset.max(0))
    .fetch_all(conn)
    .await
    .db()
}

/// Reviewed and total results per effective tier: `{"3": {"total": 12,
/// "reviewed": 4}, …}`.
pub async fn results_summary(conn: &mut Conn) -> Result<Value> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT COALESCE(jsonb_object_agg(t.tier::text, jsonb_build_object('total', t.total, 'reviewed', t.reviewed)),
                         '{{}}'::jsonb)
         FROM (SELECT r.tier, count(*) AS total, count(*) FILTER (WHERE r.reviewed) AS reviewed
               FROM ({RESULTS_BASE}) r GROUP BY r.tier) t"
    )))
    .fetch_one(conn)
    .await
    .db()
}

/// The next unreviewed result in results-map review order: T4, T3, T1, T2
/// by association from an unreviewed neighbour, then everything else; within
/// each, blocking review reasons first, then lowest confidence, then demand.
/// `after` is the entity the reviewer is on (skipped when still unreviewed).
pub async fn next_unreviewed(conn: &mut Conn, after: Option<EntityId>) -> Result<Option<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "WITH ordered AS (
           SELECT r.*, row_number() OVER (
                    ORDER BY CASE WHEN r.tier = 4 THEN 0 WHEN r.tier = 3 THEN 1 WHEN r.tier = 1 THEN 2
                                  WHEN r.tier = 2 AND r.from_unreviewed THEN 3 ELSE 4 END,
                             r.blocking DESC, r.confidence ASC, r.search_demand DESC, r.entity_id) AS rn
           FROM ({RESULTS_BASE}) r
           WHERE NOT r.reviewed AND r.status = 'published'
         )
         SELECT to_jsonb(o) - 'rn' - 'search_demand' FROM ordered o
         WHERE o.rn > COALESCE((SELECT o2.rn FROM ordered o2 WHERE o2.entity_id = $1), 0)
         ORDER BY o.rn LIMIT 1"
    )))
    .bind(after.map(|e| e.0))
    .fetch_optional(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// Entities
// ---------------------------------------------------------------------------

/// JSON of one claim (alias `c`), with its source and `ETag`.
fn claim_json_sql() -> String {
    format!(
        "(jsonb_build_object(
            'id', c.id, 'run_id', c.run_id, 'subject_entity_id', c.subject_entity_id,
            'claim_type', c.claim_type::text, 'polarity', c.polarity::text,
            'quote', c.quote, 'quote_lang', c.quote_lang, 'translation', c.translation,
            'event_date', c.event_date, 'event_precision', c.event_precision::text,
            'effective_date', c.effective_date, 'effective_precision', c.effective_precision::text,
            'effective_source', c.effective_source,
            'doc_id', c.doc_id, 'chunk_id', c.chunk_id, 'quote_start', c.quote_start, 'quote_end', c.quote_end,
            'attributed_to', c.attributed_to, 'related_entity_id', c.related_entity_id,
            'extract_confidence', c.extract_confidence, 'verdict', c.verdict::text, 'verify_scores', c.verify_scores,
            'review_status', c.review_status::text, 'reviewed_by', c.reviewed_by, 'reviewed_at', c.reviewed_at,
            'review_note', c.review_note, 'public_hidden', c.public_hidden, 'model_versions', c.model_versions,
            'human_authored', COALESCE(c.model_versions ->> 'author' = 'human', false),
            'created_at', c.created_at, 'etag', {etag})
          || jsonb_build_object(
            'related_entity', (SELECT jsonb_build_object('id', re.id, 'name', re.canonical_name, 'kind', re.kind::text)
                               FROM entity re WHERE re.id = c.related_entity_id),
            'source', (SELECT jsonb_build_object('url', s.url, 'domain', s.domain, 'title', s.title,
                                                 'language', s.language, 'published_at', s.published_at,
                                                 'fetched_at', s.fetched_at, 'first_seen_at', s.first_seen_at,
                                                 'reputation', sd.reputation::text, 'weight', sd.weight,
                                                 'independence_group', sd.independence_group, 'enabled', sd.enabled)
                       FROM source_doc s JOIN source_domain sd ON sd.domain = s.domain WHERE s.id = c.doc_id)))",
        etag = etag_sql("c.updated_at")
    )
}

/// JSON of one assessment (alias `a`), with reviewer names and `ETag`.
fn assessment_json_sql() -> String {
    format!(
        "(jsonb_build_object(
            'id', a.id, 'entity_id', a.entity_id, 'run_id', a.run_id, 'status', a.status::text,
            'tier', a.tier, 'model_tier', a.model_tier, 'override_tier', a.override_tier,
            'override_reason', a.override_reason, 'effective_tier', COALESCE(a.override_tier, a.tier),
            'score', a.score, 'confidence', a.confidence, 'features', a.features, 'rule_trace', a.rule_trace,
            'summary', a.summary, 'coverage', a.coverage, 'ruleset_version', a.ruleset_version,
            'scorer_version', a.scorer_version, 'summary_version', a.summary_version,
            'model_versions', a.model_versions, 'change_cause', a.change_cause, 'change_note', a.change_note,
            'publish_hold', a.publish_hold, 'withdrawn_reason', a.withdrawn_reason)
          || jsonb_build_object(
            'reviewed_by', (SELECT jsonb_build_object('id', s.id, 'display_name', s.display_name)
                            FROM staff_user s WHERE s.id = a.reviewed_by),
            'second_reviewed_by', (SELECT jsonb_build_object('id', s.id, 'display_name', s.display_name)
                                   FROM staff_user s WHERE s.id = a.second_reviewed_by),
            'awaiting_second', (a.status = 'in_review' AND a.reviewed_by IS NOT NULL AND a.second_reviewed_by IS NULL),
            'published_at', a.published_at, 'superseded_at', a.superseded_at,
            'created_at', a.created_at, 'updated_at', a.updated_at, 'etag', {etag}))",
        etag = etag_sql("a.updated_at")
    )
}

/// Entity with aliases, external IDs, edges, merge history, all assessments
/// (any status), open disputes and tips.
pub async fn entity_detail_json(conn: &mut Conn, id: EntityId) -> Result<Option<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT jsonb_build_object(
            'id', e.id, 'kind', e.kind::text, 'name', e.canonical_name, 'disambiguation', e.disambiguation,
            'country', e.country::text, 'begin_year', e.begin_year, 'end_year', e.end_year,
            'status', e.status::text, 'merged_into', e.merged_into, 'in_scope', e.in_scope,
            'search_demand', e.search_demand, 'last_crawled_at', e.last_crawled_at,
            'last_analysed_at', e.last_analysed_at, 'created_at', e.created_at, 'updated_at', e.updated_at,
            'etag', {etag})
          || jsonb_build_object(
            'aliases', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                                    'id', al.id, 'alias', al.alias, 'kind', al.kind, 'lang', al.lang,
                                    'script', al.script, 'source', al.source, 'ambiguous', al.ambiguous) ORDER BY al.alias)
                                 FROM entity_alias al WHERE al.entity_id = e.id), '[]'::jsonb),
            'external_ids', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                                        'source', xi.source, 'external_id', xi.external_id, 'url', xi.url,
                                        'asserted_by', xi.asserted_by) ORDER BY xi.source, xi.external_id)
                                      FROM entity_external_id xi WHERE xi.entity_id = e.id), '[]'::jsonb),
            'edges', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                                  'id', ed.id, 'kind', ed.kind::text, 'outgoing', (ed.src_id = e.id),
                                  'start_date', ed.start_date, 'end_date', ed.end_date, 'source', ed.source,
                                  'other', jsonb_build_object('id', o.id, 'name', o.canonical_name, 'kind', o.kind::text)))
                               FROM (SELECT * FROM edge ex WHERE ex.src_id = e.id OR ex.dst_id = e.id LIMIT 500) ed
                               JOIN entity o ON o.id = CASE WHEN ed.src_id = e.id THEN ed.dst_id ELSE ed.src_id END),
                              '[]'::jsonb),
            'merge_history', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                                         'id', m.id, 'op', m.op, 'survivor_id', m.survivor_id, 'merged_id', m.merged_id,
                                         'actor', m.actor, 'at', m.at, 'undone_at', m.undone_at) ORDER BY m.at DESC)
                                       FROM entity_merge_log m WHERE m.survivor_id = e.id OR m.merged_id = e.id),
                                      '[]'::jsonb),
            'assessments', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                                       'id', a.id, 'status', a.status::text, 'tier', a.tier,
                                       'override_tier', a.override_tier,
                                       'effective_tier', COALESCE(a.override_tier, a.tier),
                                       'confidence', a.confidence, 'reviewed_by', a.reviewed_by,
                                       'second_reviewed_by', a.second_reviewed_by, 'change_cause', a.change_cause,
                                       'publish_hold', a.publish_hold, 'created_at', a.created_at,
                                       'published_at', a.published_at, 'superseded_at', a.superseded_at)
                                       ORDER BY a.created_at DESC)
                                     FROM assessment a WHERE a.entity_id = e.id), '[]'::jsonb),
            'open_disputes', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                                         'id', d.id, 'public_ref', d.public_ref, 'status', d.status::text,
                                         'sla_due_at', d.sla_due_at, 'created_at', d.created_at) ORDER BY d.created_at)
                                       FROM dispute d
                                       WHERE d.entity_id = e.id AND d.status NOT IN ('closed')), '[]'::jsonb),
            'tips', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                                'id', t.id, 'url', t.url, 'status', t.status::text, 'created_at', t.created_at)
                                ORDER BY t.created_at DESC)
                              FROM tip t WHERE t.entity_id = e.id AND t.status IN ('new', 'triaged')), '[]'::jsonb))
         FROM entity e WHERE e.id = $1",
        etag = etag_sql("e.updated_at")
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()
}

/// The review bundle of an entity: the newest draft or in-review assessment
/// (else the published one) in full, the published row, every claim about
/// the entity grouped by type with its source and its role in the
/// assessment, the association neighbours with their tiers, the soft lock
/// and whether a re-score is pending.
pub async fn review_bundle_json(
    conn: &mut Conn,
    id: EntityId,
    now: OffsetDateTime,
) -> Result<Option<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "WITH a AS (
           SELECT * FROM assessment
           WHERE entity_id = $1 AND status IN ('draft', 'in_review', 'published')
           ORDER BY (status IN ('draft', 'in_review')) DESC, created_at DESC LIMIT 1
         ), pub AS (
           SELECT * FROM assessment WHERE entity_id = $1 AND status = 'published' LIMIT 1
         )
         SELECT jsonb_build_object(
           'entity', jsonb_build_object(
              'id', e.id, 'kind', e.kind::text, 'name', e.canonical_name, 'disambiguation', e.disambiguation,
              'country', e.country::text, 'begin_year', e.begin_year, 'end_year', e.end_year,
              'status', e.status::text, 'in_scope', e.in_scope, 'search_demand', e.search_demand,
              'etag', {entity_etag},
              'external_ids', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                                          'source', xi.source, 'external_id', xi.external_id, 'url', xi.url))
                                        FROM entity_external_id xi WHERE xi.entity_id = e.id), '[]'::jsonb),
              'members', COALESCE((SELECT jsonb_agg(jsonb_build_object('id', m.id, 'name', m.canonical_name))
                                   FROM edge me JOIN entity m ON m.id = me.src_id
                                   WHERE me.dst_id = e.id AND me.kind = 'member_of'), '[]'::jsonb),
              'labels', COALESCE((SELECT jsonb_agg(DISTINCT jsonb_build_object('id', l.id, 'name', l.canonical_name))
                                  FROM edge le JOIN entity l ON l.id = le.dst_id
                                  WHERE le.src_id = e.id AND le.kind = 'released_on'), '[]'::jsonb),
              'same_name_entities', (SELECT count(*) FROM entity o
                                     WHERE o.name_norm = e.name_norm AND o.kind = e.kind AND o.id <> e.id
                                       AND o.status = 'active')),
           'assessment', (SELECT {assessment} FROM a),
           'published', (SELECT jsonb_build_object(
                           'id', pub.id, 'effective_tier', COALESCE(pub.override_tier, pub.tier),
                           'reviewed', (pub.reviewed_by IS NOT NULL), 'published_at', pub.published_at,
                           'publish_hold', pub.publish_hold)
                         FROM pub),
           'claims', (SELECT COALESCE(jsonb_object_agg(t.claim_type, t.items), '{{}}'::jsonb)
                      FROM (SELECT c.claim_type::text AS claim_type,
                                   jsonb_agg({claim} || jsonb_build_object('role', ac.role)
                                             ORDER BY c.effective_date NULLS LAST, c.created_at) AS items
                            FROM claim c
                            LEFT JOIN assessment_claim ac
                                   ON ac.claim_id = c.id AND ac.assessment_id = (SELECT a.id FROM a)
                            WHERE c.subject_entity_id = $1
                            GROUP BY c.claim_type) t),
           'neighbours', (SELECT COALESCE(jsonb_agg(jsonb_build_object(
                             'contribution', x.elem,
                             'entity', (SELECT jsonb_build_object('id', n.id, 'name', n.canonical_name, 'kind', n.kind::text)
                                        FROM entity n WHERE n.id::text = x.elem ->> 'neighbour'),
                             'tier', (SELECT COALESCE(na.override_tier, na.tier) FROM assessment na
                                      WHERE na.entity_id::text = x.elem ->> 'neighbour' AND na.status = 'published'
                                      LIMIT 1),
                             'reviewed', (SELECT na.reviewed_by IS NOT NULL FROM assessment na
                                          WHERE na.entity_id::text = x.elem ->> 'neighbour' AND na.status = 'published'
                                          LIMIT 1))), '[]'::jsonb)
                          FROM a, jsonb_array_elements(
                                    CASE WHEN jsonb_typeof(a.rule_trace -> 'association') = 'array'
                                         THEN a.rule_trace -> 'association' ELSE '[]'::jsonb END) AS x(elem)),
           'rescore_pending', EXISTS (SELECT 1 FROM job j
                                      WHERE j.dedup_key = 'assessment.score:' || $1::text
                                        AND j.status IN ('ready', 'running')),
           'analysis_pending', EXISTS (SELECT 1 FROM job j
                                       WHERE j.dedup_key = 'analysis.run:' || $1::text
                                         AND j.status IN ('ready', 'running')),
           'lock', (SELECT jsonb_build_object('staff_user_id', lk.staff_user_id, 'locked_until', lk.locked_until)
                    FROM review_claim_lock lk WHERE lk.entity_id = $1 AND lk.locked_until > $2::timestamptz),
           'open_disputes', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                                        'id', d.id, 'public_ref', d.public_ref, 'status', d.status::text,
                                        'sla_due_at', d.sla_due_at))
                                      FROM dispute d
                                      WHERE d.entity_id = $1 AND d.status IN ('open', 'investigating')), '[]'::jsonb))
         FROM entity e WHERE e.id = $1",
        entity_etag = etag_sql("e.updated_at"),
        assessment = assessment_json_sql(),
        claim = claim_json_sql(),
    )))
    .bind(id.0)
    .bind(now)
    .fetch_optional(conn)
    .await
    .db()
}

/// Tier history of an entity: every assessment that was ever published,
/// plus unpublished and withdrawn rows, newest first.
pub async fn entity_history_json(conn: &mut Conn, id: EntityId) -> Result<Vec<Value>> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'from', a.published_at,
            'to', COALESCE(a.superseded_at, CASE WHEN a.status = 'withdrawn' THEN a.updated_at END),
            'tier', COALESCE(a.override_tier, a.tier), 'overridden', (a.override_tier IS NOT NULL),
            'change_cause', a.change_cause, 'note', a.change_note,
            'assessment_id', a.id, 'status', a.status::text, 'created_at', a.created_at,
            'withdrawn_reason', a.withdrawn_reason,
            'reviewed_by', (SELECT jsonb_build_object('id', s.id, 'display_name', s.display_name)
                            FROM staff_user s WHERE s.id = a.reviewed_by))
         FROM assessment a WHERE a.entity_id = $1
         ORDER BY COALESCE(a.published_at, a.created_at) DESC",
    )
    .bind(id.0)
    .fetch_all(conn)
    .await
    .db()
}

/// Hop-1 neighbours of an entity that have a published assessment (they are
/// re-scored when the entity's review state changes, so that
/// `from_unreviewed` flags clear).
pub async fn published_neighbours(
    conn: &mut Conn,
    id: EntityId,
    limit: i64,
) -> Result<Vec<EntityId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT n.other FROM (
           SELECT CASE WHEN ed.src_id = $1 THEN ed.dst_id ELSE ed.src_id END AS other
           FROM edge ed WHERE ed.src_id = $1 OR ed.dst_id = $1) n
         WHERE EXISTS (SELECT 1 FROM assessment a WHERE a.entity_id = n.other AND a.status = 'published')
         LIMIT $2",
    )
    .bind(id.0)
    .bind(limit.clamp(1, 5000))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(ids.into_iter().map(EntityId).collect())
}

/// The published assessment of an entity and its effective tier.
pub async fn published_assessment(
    conn: &mut Conn,
    entity_id: EntityId,
) -> Result<Option<(AssessmentId, i16)>> {
    let row: Option<(Uuid, i16)> = sqlx::query_as(
        "SELECT id, COALESCE(override_tier, tier) FROM assessment WHERE entity_id = $1 AND status = 'published' LIMIT 1",
    )
    .bind(entity_id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(row.map(|(id, tier)| (AssessmentId(id), tier)))
}

// ---------------------------------------------------------------------------
// Assessments
// ---------------------------------------------------------------------------

/// The columns of an assessment that review decisions depend on.
#[derive(Debug, Clone, PartialEq)]
pub struct AssessmentRow {
    /// Primary key.
    pub id: AssessmentId,
    /// Entity.
    pub entity_id: EntityId,
    /// Status.
    pub status: AssessmentStatus,
    /// Tier from rules and scorer.
    pub tier: i16,
    /// Reviewer override.
    pub override_tier: Option<i16>,
    /// Rule trace (hard rules, review reasons).
    pub rule_trace: Value,
    /// First (or only) approver.
    pub reviewed_by: Option<StaffId>,
    /// Second approver (T4).
    pub second_reviewed_by: Option<StaffId>,
    /// Hidden from the public while set.
    pub publish_hold: bool,
    /// First publication.
    pub published_at: Option<OffsetDateTime>,
    /// Creation (scoring) time.
    pub created_at: OffsetDateTime,
    /// `ETag` for `If-Match`.
    pub etag: String,
}

impl AssessmentRow {
    /// `COALESCE(override_tier, tier)`.
    #[must_use]
    pub fn effective_tier(&self) -> i16 {
        self.override_tier.unwrap_or(self.tier)
    }
}

#[derive(Debug, sqlx::FromRow)]
struct ARow {
    id: Uuid,
    entity_id: Uuid,
    status: String,
    tier: i16,
    override_tier: Option<i16>,
    rule_trace: Value,
    reviewed_by: Option<Uuid>,
    second_reviewed_by: Option<Uuid>,
    publish_hold: bool,
    published_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    etag: String,
}

/// Locks an assessment `FOR UPDATE`.
pub async fn assessment_lock(conn: &mut Conn, id: AssessmentId) -> Result<Option<AssessmentRow>> {
    let row: Option<ARow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT id, entity_id, status::text AS status, tier, override_tier, rule_trace, reviewed_by,
                second_reviewed_by, publish_hold, published_at, created_at, {etag} AS etag
         FROM assessment WHERE id = $1 FOR UPDATE",
        etag = etag_sql("updated_at")
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(|r| {
        Ok(AssessmentRow {
            id: AssessmentId(r.id),
            entity_id: EntityId(r.entity_id),
            status: r.status.parse()?,
            tier: r.tier,
            override_tier: r.override_tier,
            rule_trace: r.rule_trace,
            reviewed_by: r.reviewed_by.map(StaffId),
            second_reviewed_by: r.second_reviewed_by.map(StaffId),
            publish_hold: r.publish_hold,
            published_at: r.published_at,
            created_at: r.created_at,
            etag: r.etag,
        })
    })
    .transpose()
}

/// One assessment in full, with its cited claims.
pub async fn assessment_json(conn: &mut Conn, id: AssessmentId) -> Result<Option<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT {assessment} || jsonb_build_object(
            'entity', (SELECT jsonb_build_object('id', e.id, 'name', e.canonical_name, 'kind', e.kind::text,
                                                 'disambiguation', e.disambiguation, 'country', e.country::text)
                       FROM entity e WHERE e.id = a.entity_id),
            'claims', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                                   'claim_id', ac.claim_id, 'role', ac.role,
                                   'claim_type', c.claim_type::text, 'polarity', c.polarity::text,
                                   'review_status', c.review_status::text, 'quote', c.quote))
                                FROM assessment_claim ac JOIN claim c ON c.id = ac.claim_id
                                WHERE ac.assessment_id = a.id), '[]'::jsonb))
         FROM assessment a WHERE a.id = $1",
        assessment = assessment_json_sql()
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()
}

/// Whether no newer live (`draft`, `in_review`, `published`) assessment
/// exists for the entity.
pub async fn assessment_is_newest(
    conn: &mut Conn,
    id: AssessmentId,
    entity_id: EntityId,
) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT NOT EXISTS (
           SELECT 1 FROM assessment n
           WHERE n.entity_id = $2 AND n.id <> $1 AND n.status IN ('draft', 'in_review', 'published')
             AND n.created_at > (SELECT created_at FROM assessment WHERE id = $1))",
    )
    .bind(id.0)
    .bind(entity_id.0)
    .fetch_one(conn)
    .await
    .db()
}

/// Number of `decisive` claims of an assessment that are not approved.
pub async fn decisive_claims_unapproved(conn: &mut Conn, id: AssessmentId) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM assessment_claim ac JOIN claim c ON c.id = ac.claim_id
         WHERE ac.assessment_id = $1 AND ac.role = 'decisive' AND c.review_status <> 'approved'",
    )
    .bind(id.0)
    .fetch_one(conn)
    .await
    .db()
}

/// Sets or clears the override on an assessment that is not public yet.
/// The table's CHECK requires a reason of at least 20 characters.
pub async fn set_override(
    conn: &mut Conn,
    id: AssessmentId,
    tier: Option<i16>,
    reason: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE assessment SET override_tier = $2, override_reason = $3, updated_at = clock_timestamp() WHERE id = $1",
    )
    .bind(id.0)
    .bind(tier)
    .bind(reason)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Copies an assessment (with its cited claims) into a new `in_review` row
/// carrying the given override. Used when a reviewer overrides a result that
/// is already public: the public row stays as it is, and the copy goes
/// through the normal approval and publish path, which gives the change its
/// own dated entry in the tier history.
pub async fn clone_for_review(
    conn: &mut Conn,
    source: AssessmentId,
    new_id: AssessmentId,
    override_tier: Option<i16>,
    override_reason: Option<&str>,
) -> Result<()> {
    let n = sqlx::query(
        "INSERT INTO assessment (id, entity_id, run_id, tier, model_tier, score, confidence, features, rule_trace,
                                 summary, coverage, status, override_tier, override_reason, ruleset_version,
                                 scorer_version, summary_version, model_versions, change_cause, created_at, updated_at)
         SELECT $2, entity_id, run_id, tier, model_tier, score, confidence, features, rule_trace,
                summary, coverage, 'in_review', $3, $4, ruleset_version,
                scorer_version, summary_version, model_versions, 'review_decision', clock_timestamp(), clock_timestamp()
         FROM assessment WHERE id = $1",
    )
    .bind(source.0)
    .bind(new_id.0)
    .bind(override_tier)
    .bind(override_reason)
    .execute(&mut *conn)
    .await
    .db()?
    .rows_affected();
    if n != 1 {
        return Err(Error::NotFound(format!("assessment {source}")));
    }
    sqlx::query(
        "INSERT INTO assessment_claim (assessment_id, claim_id, role)
         SELECT $2, claim_id, role FROM assessment_claim WHERE assessment_id = $1",
    )
    .bind(source.0)
    .bind(new_id.0)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// The override reason stored on an assessment.
pub async fn override_reason(conn: &mut Conn, id: AssessmentId) -> Result<Option<String>> {
    let row: Option<Option<String>> =
        sqlx::query_scalar("SELECT override_reason FROM assessment WHERE id = $1")
            .bind(id.0)
            .fetch_optional(conn)
            .await
            .db()?;
    Ok(row.flatten())
}

/// Records the first approval of a two-step (T4) review.
pub async fn set_first_approval(conn: &mut Conn, id: AssessmentId, staff: StaffId) -> Result<()> {
    sqlx::query(
        "UPDATE assessment SET reviewed_by = $2, second_reviewed_by = NULL, updated_at = clock_timestamp() WHERE id = $1",
    )
    .bind(id.0)
    .bind(staff.0)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Clears the approvals of an assessment in review ("send back").
pub async fn clear_approvals(conn: &mut Conn, id: AssessmentId) -> Result<()> {
    sqlx::query(
        "UPDATE assessment SET reviewed_by = NULL, second_reviewed_by = NULL, updated_at = clock_timestamp()
         WHERE id = $1 AND status = 'in_review'",
    )
    .bind(id.0)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// "Mark reviewed" (G-14): sets `reviewed_by` on a published, unreviewed
/// row. Returns whether a row changed.
pub async fn mark_reviewed(conn: &mut Conn, id: AssessmentId, staff: StaffId) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE assessment SET reviewed_by = $2, updated_at = clock_timestamp()
         WHERE id = $1 AND status = 'published' AND reviewed_by IS NULL",
    )
    .bind(id.0)
    .bind(staff.0)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// Sets or clears `publish_hold` (the row stays `published` but disappears
/// from the public views).
pub async fn set_publish_hold(conn: &mut Conn, id: AssessmentId, hold: bool) -> Result<()> {
    sqlx::query(
        "UPDATE assessment SET publish_hold = $2, updated_at = clock_timestamp() WHERE id = $1",
    )
    .bind(id.0)
    .bind(hold)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Claims
// ---------------------------------------------------------------------------

/// The columns of a claim that review decisions depend on.
#[derive(Debug, Clone, PartialEq)]
pub struct ClaimRow {
    /// Primary key.
    pub id: ClaimId,
    /// Subject entity.
    pub subject_entity_id: EntityId,
    /// Claim type.
    pub claim_type: ClaimType,
    /// Polarity.
    pub polarity: ClaimPolarity,
    /// Verbatim quote.
    pub quote: String,
    /// Machine translation, when one is shown.
    pub translation: Option<String>,
    /// Source document.
    pub doc_id: DocId,
    /// Chunk the quote was matched in.
    pub chunk_id: ChunkId,
    /// Byte offset of the quote in the chunk text.
    pub quote_start: i32,
    /// Byte offset one past the quote.
    pub quote_end: i32,
    /// Gate 2 verdict; `None` for reviewer-authored claims.
    pub verdict: Option<Verdict>,
    /// Review status.
    pub review_status: ReviewStatus,
    /// Whether a reviewer wrote the claim.
    pub human_authored: bool,
    /// `ETag` for `If-Match`.
    pub etag: String,
}

impl ClaimRow {
    /// Whether an approval makes (or keeps) the claim usable for scoring
    /// (`usable_claim`: verdict `supported`, or human-authored).
    #[must_use]
    pub fn usable_when_approved(&self) -> bool {
        self.human_authored || self.verdict == Some(Verdict::Supported)
    }
}

#[derive(Debug, sqlx::FromRow)]
struct CRow {
    id: Uuid,
    subject_entity_id: Uuid,
    claim_type: String,
    polarity: String,
    quote: String,
    translation: Option<String>,
    doc_id: Uuid,
    chunk_id: Uuid,
    quote_start: i32,
    quote_end: i32,
    verdict: Option<String>,
    review_status: String,
    human_authored: bool,
    etag: String,
}

/// Locks a claim `FOR UPDATE`.
pub async fn claim_lock(conn: &mut Conn, id: ClaimId) -> Result<Option<ClaimRow>> {
    let row: Option<CRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT id, subject_entity_id, claim_type::text AS claim_type, polarity::text AS polarity, quote, translation,
                doc_id, chunk_id, quote_start, quote_end, verdict::text AS verdict,
                review_status::text AS review_status,
                COALESCE(model_versions ->> 'author' = 'human', false) AS human_authored, {etag} AS etag
         FROM claim WHERE id = $1 FOR UPDATE",
        etag = etag_sql("updated_at")
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(|r| {
        Ok(ClaimRow {
            id: ClaimId(r.id),
            subject_entity_id: EntityId(r.subject_entity_id),
            claim_type: r.claim_type.parse()?,
            polarity: r.polarity.parse()?,
            quote: r.quote,
            translation: r.translation,
            doc_id: DocId(r.doc_id),
            chunk_id: ChunkId(r.chunk_id),
            quote_start: r.quote_start,
            quote_end: r.quote_end,
            verdict: r.verdict.as_deref().map(str::parse).transpose()?,
            review_status: r.review_status.parse()?,
            human_authored: r.human_authored,
            etag: r.etag,
        })
    })
    .transpose()
}

/// One claim with its source, as shown in the review workspace.
pub async fn claim_json(conn: &mut Conn, id: ClaimId) -> Result<Option<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT {} FROM claim c WHERE c.id = $1",
        claim_json_sql()
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()
}

/// Claims rejected as `wrong_subject` in the last `days` days, newest first
/// (feeds 03's audit of entity resolution).
pub async fn rejected_subject_claims(
    conn: &mut Conn,
    days: i32,
    now: OffsetDateTime,
    limit: i64,
    offset: i64,
) -> Result<Vec<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT {claim} || jsonb_build_object('rejected_at', ra.at, 'rejected_by', ra.actor_id)
         FROM review_action ra JOIN claim c ON c.id = ra.target_id
         WHERE ra.target_type = 'claim' AND ra.action = 'claim.reject'
           AND ra.after ->> 'reason_code' = 'wrong_subject'
           AND ra.at >= $1::timestamptz - make_interval(days => $2::int)
           AND c.review_status = 'rejected'
         ORDER BY ra.at DESC LIMIT $3 OFFSET $4",
        claim = claim_json_sql()
    )))
    .bind(now)
    .bind(days.max(1))
    .bind(limit.clamp(1, 1000))
    .bind(offset.max(0))
    .fetch_all(conn)
    .await
    .db()
}

/// Writes a review decision on a claim.
pub async fn set_claim_review(
    conn: &mut Conn,
    id: ClaimId,
    status: ReviewStatus,
    staff: StaffId,
    note: Option<&str>,
    at: OffsetDateTime,
) -> Result<()> {
    sqlx::query(
        "UPDATE claim SET review_status = $2::review_status, reviewed_by = $3, reviewed_at = $4,
                          review_note = COALESCE($5, review_note), updated_at = clock_timestamp()
         WHERE id = $1",
    )
    .bind(id.0)
    .bind(status.as_str())
    .bind(staff.0)
    .bind(at)
    .bind(note)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Rejects every pending claim of one document. Returns the claims that
/// changed with their subject entities.
pub async fn reject_pending_claims_of_doc(
    conn: &mut Conn,
    doc_id: DocId,
    staff: StaffId,
    note: &str,
    at: OffsetDateTime,
) -> Result<Vec<(ClaimId, EntityId)>> {
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "UPDATE claim SET review_status = 'rejected', reviewed_by = $2, reviewed_at = $3, review_note = $4,
                          updated_at = clock_timestamp()
         WHERE doc_id = $1 AND review_status = 'pending'
         RETURNING id, subject_entity_id",
    )
    .bind(doc_id.0)
    .bind(staff.0)
    .bind(at)
    .bind(note)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|(c, e)| (ClaimId(c), EntityId(e)))
        .collect())
}

/// Sets or clears the machine translation shown with a claim.
pub async fn set_claim_translation(
    conn: &mut Conn,
    id: ClaimId,
    translation: Option<&str>,
) -> Result<()> {
    sqlx::query("UPDATE claim SET translation = $2, updated_at = clock_timestamp() WHERE id = $1")
        .bind(id.0)
        .bind(translation)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// The translation that the newest "translation wrong" flag on a claim took
/// away (kept in `review_action.before.translation`), for restoring it.
pub async fn last_flagged_translation(conn: &mut Conn, id: ClaimId) -> Result<Option<String>> {
    let row: Option<Option<String>> = sqlx::query_scalar(
        "SELECT before ->> 'translation' FROM review_action
         WHERE target_type = 'claim' AND target_id = $1 AND action = 'claim.translation_flag'
           AND before ->> 'translation' IS NOT NULL
         ORDER BY at DESC LIMIT 1",
    )
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(row.flatten())
}

/// `dedup_key` of a reviewer-authored claim. Model claims use
/// `sha256(subject ‖ type ‖ doc ‖ match_form(quote))` (04); a human claim on
/// the same span must not collide with the model claim it corrects, so its
/// key also covers the author marker, the polarity and the offset.
#[must_use]
pub fn human_dedup_key(
    subject: EntityId,
    claim_type: ClaimType,
    polarity: ClaimPolarity,
    doc_id: DocId,
    quote: &str,
    quote_start: i32,
) -> String {
    let mut h = Sha256::new();
    h.update(b"human\x1f");
    h.update(subject.0.as_bytes());
    h.update(b"\x1f");
    h.update(claim_type.as_str().as_bytes());
    h.update(b"\x1f");
    h.update(polarity.as_str().as_bytes());
    h.update(b"\x1f");
    h.update(doc_id.0.as_bytes());
    h.update(b"\x1f");
    h.update(squash_whitespace(&match_form(quote)).as_bytes());
    h.update(b"\x1f");
    h.update(quote_start.to_be_bytes());
    hex::encode(h.finalize())
}

/// Creates a reviewer-authored, approved copy of a claim with the given
/// type and polarity (reclassification, or adoption of a span the chain did
/// not verify). Quote, offsets, dates and source are copied; `verdict` is
/// NULL and `model_versions = {"author": "human"}`. `Conflict` when the same
/// human claim already exists.
#[allow(clippy::too_many_arguments)]
pub async fn clone_claim_as_human(
    conn: &mut Conn,
    source: ClaimId,
    new_id: ClaimId,
    claim_type: ClaimType,
    polarity: ClaimPolarity,
    staff: StaffId,
    at: OffsetDateTime,
    note: Option<&str>,
    dedup_key: &str,
) -> Result<()> {
    let n = sqlx::query(
        "INSERT INTO claim (id, run_id, subject_entity_id, claim_type, polarity, quote, quote_lang, translation,
                            event_date, event_precision, effective_date, effective_precision, effective_source,
                            doc_id, chunk_id, quote_start, quote_end, attributed_to, related_entity_id,
                            extract_confidence, quote_verified, verdict, verify_scores, review_status, reviewed_by,
                            reviewed_at, review_note, dedup_key, model_versions, updated_at)
         SELECT $2, NULL, subject_entity_id, $3::claim_type, $4::claim_polarity, quote, quote_lang, translation,
                event_date, event_precision, effective_date, effective_precision, effective_source,
                doc_id, chunk_id, quote_start, quote_end, attributed_to, related_entity_id,
                NULL, true, NULL, NULL, 'approved', $5,
                $6, $7, $8, '{\"author\": \"human\"}'::jsonb, clock_timestamp()
         FROM claim WHERE id = $1",
    )
    .bind(source.0)
    .bind(new_id.0)
    .bind(claim_type.as_str())
    .bind(polarity.as_str())
    .bind(staff.0)
    .bind(at)
    .bind(note)
    .bind(dedup_key)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    if n == 1 {
        Ok(())
    } else {
        Err(Error::NotFound(format!("claim {source}")))
    }
}

/// A claim a reviewer adds by selecting text in a chunk.
#[derive(Debug, Clone, PartialEq)]
pub struct NewHumanClaim {
    /// Primary key (`UUIDv7`).
    pub id: ClaimId,
    /// Subject entity.
    pub subject_entity_id: EntityId,
    /// Claim type.
    pub claim_type: ClaimType,
    /// Polarity.
    pub polarity: ClaimPolarity,
    /// The selected text, verbatim from the chunk.
    pub quote: String,
    /// Language of the chunk.
    pub quote_lang: String,
    /// Date of the event the quote describes.
    pub event_date: Option<Date>,
    /// Precision of `event_date`.
    pub event_precision: DatePrecision,
    /// Date used on the timeline.
    pub effective_date: Option<Date>,
    /// Precision of `effective_date`.
    pub effective_precision: DatePrecision,
    /// Where `effective_date` came from.
    pub effective_source: EffectiveSource,
    /// Document.
    pub doc_id: DocId,
    /// Chunk.
    pub chunk_id: ChunkId,
    /// Byte offset of the quote.
    pub quote_start: i32,
    /// Byte offset one past the quote.
    pub quote_end: i32,
    /// Who the source attributes the statement to.
    pub attributed_to: Option<String>,
    /// Other entity the claim involves.
    pub related_entity_id: Option<EntityId>,
    /// Author.
    pub staff: StaffId,
    /// Time of creation.
    pub at: OffsetDateTime,
    /// Reviewer's note.
    pub note: Option<String>,
    /// From [`human_dedup_key`].
    pub dedup_key: String,
}

/// Inserts a reviewer-authored claim (approved, `verdict` NULL) and pins its
/// source document so the snapshot is never evicted.
pub async fn insert_human_claim(conn: &mut Conn, c: &NewHumanClaim) -> Result<()> {
    sqlx::query(
        "INSERT INTO claim (id, run_id, subject_entity_id, claim_type, polarity, quote, quote_lang, translation,
                            event_date, event_precision, effective_date, effective_precision, effective_source,
                            doc_id, chunk_id, quote_start, quote_end, attributed_to, related_entity_id,
                            extract_confidence, quote_verified, verdict, verify_scores, review_status, reviewed_by,
                            reviewed_at, review_note, dedup_key, model_versions, updated_at)
         VALUES ($1, NULL, $2, $3::claim_type, $4::claim_polarity, $5, $6, NULL,
                 $7, $8::date_precision, $9, $10::date_precision, $11,
                 $12, $13, $14, $15, $16, $17,
                 NULL, true, NULL, NULL, 'approved', $18,
                 $19, $20, $21, '{\"author\": \"human\"}'::jsonb, clock_timestamp())",
    )
    .bind(c.id.0)
    .bind(c.subject_entity_id.0)
    .bind(c.claim_type.as_str())
    .bind(c.polarity.as_str())
    .bind(&c.quote)
    .bind(&c.quote_lang)
    .bind(c.event_date)
    .bind(c.event_precision.as_str())
    .bind(c.effective_date)
    .bind(c.effective_precision.as_str())
    .bind(c.effective_source.as_str())
    .bind(c.doc_id.0)
    .bind(c.chunk_id.0)
    .bind(c.quote_start)
    .bind(c.quote_end)
    .bind(&c.attributed_to)
    .bind(c.related_entity_id.map(|e| e.0))
    .bind(c.staff.0)
    .bind(c.at)
    .bind(&c.note)
    .bind(&c.dedup_key)
    .execute(&mut *conn)
    .await
    .db()?;
    pin_doc(conn, c.doc_id).await
}

/// Pins a document (a claim cites it).
pub async fn pin_doc(conn: &mut Conn, doc_id: DocId) -> Result<()> {
    sqlx::query("UPDATE source_doc SET pinned = true WHERE id = $1 AND NOT pinned")
        .bind(doc_id.0)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Chunks and documents
// ---------------------------------------------------------------------------

/// A chunk's text and where it belongs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkText {
    /// Document.
    pub doc_id: DocId,
    /// Position in the document.
    pub seq: i32,
    /// Heading path, when the chunker found one.
    pub heading_path: Option<String>,
    /// The stored UTF-8 text all quote offsets refer to.
    pub text: String,
    /// Language.
    pub lang: String,
    /// Publication time of the document.
    pub published_at: Option<OffsetDateTime>,
    /// First time the document was seen.
    pub first_seen_at: OffsetDateTime,
}

/// One chunk with the document dates a manual claim needs.
pub async fn chunk_text(conn: &mut Conn, id: ChunkId) -> Result<Option<ChunkText>> {
    let row: Option<(Uuid, i32, Option<String>, String, String, Option<OffsetDateTime>, OffsetDateTime)> = sqlx::query_as(
        "SELECT ch.doc_id, ch.seq, ch.heading_path, ch.text, ch.lang, s.published_at, s.first_seen_at
         FROM chunk ch JOIN source_doc s ON s.id = ch.doc_id WHERE ch.id = $1",
    )
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(row.map(
        |(doc_id, seq, heading_path, text, lang, published_at, first_seen_at)| ChunkText {
            doc_id: DocId(doc_id),
            seq,
            heading_path,
            text,
            lang,
            published_at,
            first_seen_at,
        },
    ))
}

/// Quote spans of the claims on a chunk: `(claim, start, end)` in byte
/// offsets, ordered by start. `only` limits the result to one claim.
pub async fn claim_spans_on_chunk(
    conn: &mut Conn,
    chunk_id: ChunkId,
    only: Option<ClaimId>,
) -> Result<Vec<(ClaimId, i32, i32)>> {
    let rows: Vec<(Uuid, i32, i32)> = sqlx::query_as(
        "SELECT id, quote_start, quote_end FROM claim
         WHERE chunk_id = $1 AND ($2::uuid IS NULL OR id = $2::uuid)
         ORDER BY quote_start, quote_end DESC, id",
    )
    .bind(chunk_id.0)
    .bind(only.map(|c| c.0))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|(id, s, e)| (ClaimId(id), s, e))
        .collect())
}

/// Document metadata, its versions (same canonical URL), its chunks and the
/// reputation of its domain.
pub async fn document_json(conn: &mut Conn, id: DocId) -> Result<Option<Value>> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'id', s.id, 'url', s.url, 'url_canonical', s.url_canonical, 'domain', s.domain,
            'connector', s.connector, 'fetched_at', s.fetched_at, 'http_status', s.http_status,
            'content_type', s.content_type, 'content_hash', encode(s.content_hash, 'hex'),
            'snapshot_bytes', s.snapshot_bytes, 'language', s.language, 'title', s.title,
            'published_at', s.published_at, 'first_seen_at', s.first_seen_at, 'robots_ok', s.robots_ok,
            'access_basis', s.access_basis, 'uploaded_by', s.uploaded_by, 'parse_status', s.parse_status,
            'pinned', s.pinned, 'supersedes', s.supersedes, 'is_latest', s.is_latest)
          || jsonb_build_object(
            'domain_info', (SELECT jsonb_build_object('reputation', sd.reputation::text, 'weight', sd.weight,
                                                      'independence_group', sd.independence_group, 'enabled', sd.enabled)
                            FROM source_domain sd WHERE sd.domain = s.domain),
            'versions', (SELECT COALESCE(jsonb_agg(jsonb_build_object(
                                   'id', v.id, 'fetched_at', v.fetched_at, 'content_hash', encode(v.content_hash, 'hex'),
                                   'is_latest', v.is_latest, 'supersedes', v.supersedes) ORDER BY v.fetched_at DESC),
                                 '[]'::jsonb)
                         FROM source_doc v WHERE v.url_canonical = s.url_canonical),
            'chunks', (SELECT COALESCE(jsonb_agg(jsonb_build_object(
                                 'id', ch.id, 'seq', ch.seq, 'heading_path', ch.heading_path, 'lang', ch.lang,
                                 'token_count', ch.token_count,
                                 'claims', (SELECT count(*) FROM claim c WHERE c.chunk_id = ch.id)) ORDER BY ch.seq),
                               '[]'::jsonb)
                       FROM chunk ch WHERE ch.doc_id = s.id),
            'entities', (SELECT COALESCE(jsonb_agg(jsonb_build_object(
                                   'id', e.id, 'name', e.canonical_name, 'kind', e.kind::text, 'relation', de.relation)),
                                 '[]'::jsonb)
                         FROM doc_entity de JOIN entity e ON e.id = de.entity_id WHERE de.doc_id = s.id),
            'pending_claims', (SELECT count(*) FROM claim c WHERE c.doc_id = s.id AND c.review_status = 'pending'))
         FROM source_doc s WHERE s.id = $1",
    )
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()
}

/// Where a document's snapshot is and what it should hash to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInfo {
    /// Object key in the `snapshots` bucket.
    pub snapshot_key: String,
    /// SHA-256 of the uncompressed body.
    pub content_hash: Vec<u8>,
    /// Content type as fetched.
    pub content_type: Option<String>,
    /// Original URL.
    pub url: String,
}

/// Snapshot location of a document.
pub async fn snapshot_info(conn: &mut Conn, id: DocId) -> Result<Option<SnapshotInfo>> {
    let row: Option<(String, Vec<u8>, Option<String>, String)> = sqlx::query_as(
        "SELECT snapshot_key, content_hash, content_type, url FROM source_doc WHERE id = $1",
    )
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(row.map(
        |(snapshot_key, content_hash, content_type, url)| SnapshotInfo {
            snapshot_key,
            content_hash,
            content_type,
            url,
        },
    ))
}

/// A document a reviewer uploaded by hand (access basis `manual_upload`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewManualDoc {
    /// Primary key (`UUIDv7`).
    pub id: DocId,
    /// Original URL or reference as given.
    pub url: String,
    /// Canonical URL.
    pub url_canonical: String,
    /// Host the document belongs to (a `source_domain` row is created with
    /// reputation `unknown` when it is new).
    pub domain: String,
    /// Connector name recorded on the row (decides the parser).
    pub connector: String,
    /// Upload time.
    pub at: OffsetDateTime,
    /// Content type of the file.
    pub content_type: Option<String>,
    /// SHA-256 of the uncompressed body.
    pub content_hash: Vec<u8>,
    /// Object key of the compressed body.
    pub snapshot_key: String,
    /// Compressed size.
    pub snapshot_bytes: i64,
    /// Language, when the uploader knows it.
    pub language: Option<String>,
    /// Title.
    pub title: Option<String>,
    /// Publication date.
    pub published_at: Option<OffsetDateTime>,
    /// Uploader.
    pub uploaded_by: StaffId,
    /// Entity the document is about.
    pub entity_id: Option<EntityId>,
}

/// Stores a manually uploaded document: creates the domain row when needed,
/// retires the previous latest version of the same canonical URL and links
/// the document to its entity. `Conflict` when the same body was already
/// stored for the URL.
pub async fn insert_manual_doc(conn: &mut Conn, d: &NewManualDoc) -> Result<()> {
    sqlx::query("INSERT INTO source_domain (domain, independence_group) VALUES ($1, $1) ON CONFLICT (domain) DO NOTHING")
        .bind(&d.domain)
        .execute(&mut *conn)
        .await
        .db()?;
    let duplicate: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM source_doc WHERE url_canonical = $1 AND content_hash = $2)",
    )
    .bind(&d.url_canonical)
    .bind(&d.content_hash)
    .fetch_one(&mut *conn)
    .await
    .db()?;
    if duplicate {
        return Err(Error::Conflict(
            "this exact document is already stored for the URL".into(),
        ));
    }
    let previous: Option<Uuid> = sqlx::query_scalar(
        "UPDATE source_doc SET is_latest = false WHERE url_canonical = $1 AND is_latest RETURNING id",
    )
    .bind(&d.url_canonical)
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    sqlx::query(
        "INSERT INTO source_doc (id, url, url_canonical, domain, connector, fetched_at, http_status, content_type,
                                 content_hash, snapshot_key, snapshot_bytes, language, title, published_at,
                                 first_seen_at, robots_ok, access_basis, uploaded_by, supersedes, is_latest)
         VALUES ($1, $2, $3, $4, $5, $6, 200, $7, $8, $9, $10, $11, $12, $13, $6, false, 'manual_upload', $14, $15, true)",
    )
    .bind(d.id.0)
    .bind(&d.url)
    .bind(&d.url_canonical)
    .bind(&d.domain)
    .bind(&d.connector)
    .bind(d.at)
    .bind(&d.content_type)
    .bind(&d.content_hash)
    .bind(&d.snapshot_key)
    .bind(d.snapshot_bytes)
    .bind(&d.language)
    .bind(&d.title)
    .bind(d.published_at)
    .bind(d.uploaded_by.0)
    .bind(previous)
    .execute(&mut *conn)
    .await
    .db()?;
    if let Some(entity_id) = d.entity_id {
        sqlx::query(
            "INSERT INTO doc_entity (doc_id, entity_id, relation) VALUES ($1, $2, 'about')
             ON CONFLICT (doc_id, entity_id) DO UPDATE SET relation = 'about'",
        )
        .bind(d.id.0)
        .bind(entity_id.0)
        .execute(conn)
        .await
        .db()?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Spot checks
// ---------------------------------------------------------------------------

/// The columns of a spot check that answering depends on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotCheckRow {
    /// Primary key.
    pub id: SpotCheckId,
    /// Sampling stream.
    pub stream: String,
    /// Band the item is about.
    pub entity_id: Option<EntityId>,
    /// Claim the item is about.
    pub claim_id: Option<ClaimId>,
    /// Whether it has been answered.
    pub answered: bool,
    /// Whether it has expired.
    pub expired: bool,
    /// Issue time.
    pub issued_at: OffsetDateTime,
    /// `ETag` for `If-Match`.
    pub etag: String,
}

/// Spot checks with what the question needs: the band, the claim, and for a
/// teacher-vs-student item the teacher label row. `pending = Some(true)`
/// lists unanswered, unexpired items in stream order.
pub async fn spot_checks_json(
    conn: &mut Conn,
    pending: Option<bool>,
    expire_days: i32,
    limit: i64,
    offset: i64,
) -> Result<Vec<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT jsonb_build_object(
            'id', s.id, 'stream', s.stream, 'issued_at', s.issued_at,
            'expires_at', s.issued_at + make_interval(days => $1::int),
            'expired', s.expired, 'answered_at', s.answered_at, 'answer', s.answer,
            'entity', (SELECT jsonb_build_object(
                                'id', e.id, 'name', e.canonical_name, 'kind', e.kind::text,
                                'disambiguation', e.disambiguation, 'country', e.country::text,
                                'begin_year', e.begin_year, 'end_year', e.end_year,
                                'tier', (SELECT COALESCE(a.override_tier, a.tier) FROM assessment a
                                         WHERE a.entity_id = e.id AND a.status = 'published' LIMIT 1),
                                'coverage', (SELECT a.coverage FROM assessment a
                                             WHERE a.entity_id = e.id AND a.status = 'published' LIMIT 1))
                       FROM entity e
                       WHERE e.id = COALESCE(s.entity_id, tl.entity_id,
                                             (SELECT c0.subject_entity_id FROM claim c0 WHERE c0.id = s.claim_id))),
            'claim', (SELECT {claim} FROM claim c WHERE c.id = s.claim_id),
            'payload', CASE WHEN tl.id IS NULL THEN NULL
                            ELSE jsonb_build_object('train_label_id', tl.id, 'chunk_id', tl.chunk_id,
                                                    'teacher_version', tl.teacher_version, 'label', tl.payload,
                                                    'located', tl.located, 'lang', tl.lang) END,
            'etag', {etag})
         FROM spot_check s LEFT JOIN train_label tl ON tl.id = s.train_label_id
         WHERE ($2::boolean IS NULL OR $2::boolean = (s.answered_at IS NULL AND NOT s.expired))
         ORDER BY array_position(ARRAY['random_t0', 'random_t2', 'hard_negative', 'teacher_disagreement',
                                       'consistency_recheck'], s.stream),
                  s.issued_at
         LIMIT $3 OFFSET $4",
        claim = claim_json_sql(),
        etag = SPOT_CHECK_ETAG.replace("issued_at", "s.issued_at").replace("answered_at", "s.answered_at").replace("expired", "s.expired"),
    )))
    .bind(expire_days.max(1))
    .bind(pending)
    .bind(limit.clamp(1, 1000))
    .bind(offset.max(0))
    .fetch_all(conn)
    .await
    .db()
}

/// Locks a spot check `FOR UPDATE`.
pub async fn spot_check_lock(conn: &mut Conn, id: SpotCheckId) -> Result<Option<SpotCheckRow>> {
    let row: Option<(Uuid, String, Option<Uuid>, Option<Uuid>, bool, bool, OffsetDateTime, String)> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT id, stream, entity_id, claim_id, (answered_at IS NOT NULL), expired, issued_at, {SPOT_CHECK_ETAG}
         FROM spot_check WHERE id = $1 FOR UPDATE"
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(row.map(
        |(id, stream, entity_id, claim_id, answered, expired, issued_at, etag)| SpotCheckRow {
            id: SpotCheckId(id),
            stream,
            entity_id: entity_id.map(EntityId),
            claim_id: claim_id.map(ClaimId),
            answered,
            expired,
            issued_at,
            etag,
        },
    ))
}

/// Stores the answer to a spot check and links the `review_action` that
/// recorded it (which must already exist).
pub async fn answer_spot_check(
    conn: &mut Conn,
    id: SpotCheckId,
    answer: &Value,
    action: ReviewActionId,
    at: OffsetDateTime,
) -> Result<()> {
    sqlx::query(
        "UPDATE spot_check SET answered_at = $2, answer = $3, review_action_id = $4 WHERE id = $1",
    )
    .bind(id.0)
    .bind(at)
    .bind(answer)
    .bind(action.0)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Merge candidates
// ---------------------------------------------------------------------------

/// The columns of a merge candidate that a decision depends on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeCandidateRow {
    /// Primary key.
    pub id: MergeCandidateId,
    /// First entity (`a_id < b_id`).
    pub a_id: EntityId,
    /// Second entity.
    pub b_id: EntityId,
    /// Status.
    pub status: MergeStatus,
    /// `ETag` for `If-Match`.
    pub etag: String,
}

fn entity_side_sql(col: &str) -> String {
    format!(
        "(SELECT jsonb_build_object(
             'id', e.id, 'name', e.canonical_name, 'kind', e.kind::text, 'disambiguation', e.disambiguation,
             'country', e.country::text, 'begin_year', e.begin_year, 'end_year', e.end_year,
             'status', e.status::text, 'created_at', e.created_at,
             'external_ids', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                                         'source', xi.source, 'external_id', xi.external_id, 'url', xi.url))
                                       FROM entity_external_id xi WHERE xi.entity_id = e.id), '[]'::jsonb),
             'aliases', COALESCE((SELECT jsonb_agg(al.alias ORDER BY al.alias)
                                  FROM entity_alias al WHERE al.entity_id = e.id), '[]'::jsonb),
             'published_tier', (SELECT COALESCE(pa.override_tier, pa.tier) FROM assessment pa
                                WHERE pa.entity_id = e.id AND pa.status = 'published' LIMIT 1),
             'edges', (SELECT COALESCE(jsonb_agg(jsonb_build_object(
                                 'kind', ed.kind::text, 'outgoing', (ed.src_id = e.id), 'start_date', ed.start_date,
                                 'other_id', o.id, 'other', o.canonical_name, 'other_kind', o.kind::text)), '[]'::jsonb)
                       FROM (SELECT * FROM edge ex WHERE ex.src_id = e.id OR ex.dst_id = e.id LIMIT 200) ed
                       JOIN entity o ON o.id = CASE WHEN ed.src_id = e.id THEN ed.dst_id ELSE ed.src_id END))
          FROM entity e WHERE e.id = {col})"
    )
}

/// Merge candidates with both entities side by side: highest score first,
/// then pairs that involve a non-T0 assessment.
pub async fn merge_candidates_json(
    conn: &mut Conn,
    status: Option<MergeStatus>,
    limit: i64,
    offset: i64,
) -> Result<Vec<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT jsonb_build_object(
            'id', m.id, 'score', m.score, 'features', m.features, 'status', m.status::text,
            'decided_by', m.decided_by, 'decided_at', m.decided_at, 'created_at', m.created_at,
            'a', {a}, 'b', {b}, 'etag', {etag})
         FROM merge_candidate m
         WHERE ($1::text IS NULL OR m.status = $1::merge_status)
         ORDER BY m.score DESC,
                  (EXISTS (SELECT 1 FROM assessment qa
                           WHERE qa.entity_id IN (m.a_id, m.b_id) AND qa.status = 'published'
                             AND COALESCE(qa.override_tier, qa.tier) <> 0)) DESC,
                  m.created_at
         LIMIT $2 OFFSET $3",
        a = entity_side_sql("m.a_id"),
        b = entity_side_sql("m.b_id"),
        etag = etag_sql("m.updated_at"),
    )))
    .bind(status.map(|s| s.as_str()))
    .bind(limit.clamp(1, 1000))
    .bind(offset.max(0))
    .fetch_all(conn)
    .await
    .db()
}

/// One merge candidate with both entities side by side.
pub async fn merge_candidate_json(conn: &mut Conn, id: MergeCandidateId) -> Result<Option<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT jsonb_build_object(
            'id', m.id, 'score', m.score, 'features', m.features, 'status', m.status::text,
            'decided_by', m.decided_by, 'decided_at', m.decided_at, 'created_at', m.created_at,
            'a', {a}, 'b', {b}, 'etag', {etag})
         FROM merge_candidate m WHERE m.id = $1",
        a = entity_side_sql("m.a_id"),
        b = entity_side_sql("m.b_id"),
        etag = etag_sql("m.updated_at"),
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()
}

/// Locks a merge candidate `FOR UPDATE`.
pub async fn merge_candidate_lock(
    conn: &mut Conn,
    id: MergeCandidateId,
) -> Result<Option<MergeCandidateRow>> {
    let row: Option<(Uuid, Uuid, Uuid, String, String)> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT id, a_id, b_id, status::text, {etag} FROM merge_candidate WHERE id = $1 FOR UPDATE",
        etag = etag_sql("updated_at")
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(|(id, a, b, status, etag)| {
        Ok(MergeCandidateRow {
            id: MergeCandidateId(id),
            a_id: EntityId(a),
            b_id: EntityId(b),
            status: status.parse()?,
            etag,
        })
    })
    .transpose()
}

/// Records a decision on a merge candidate. A no-op when the row is gone
/// (a merge may have re-pointed it).
pub async fn set_merge_status(
    conn: &mut Conn,
    id: MergeCandidateId,
    status: MergeStatus,
    staff: Option<StaffId>,
    at: OffsetDateTime,
) -> Result<()> {
    sqlx::query(
        "UPDATE merge_candidate
         SET status = $2::merge_status, decided_by = $3, decided_at = CASE WHEN $3::uuid IS NULL THEN NULL ELSE $4 END,
             updated_at = clock_timestamp()
         WHERE id = $1",
    )
    .bind(id.0)
    .bind(status.as_str())
    .bind(staff.map(|s| s.0))
    .bind(at)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// After an undone merge: the pair's candidate goes back to `pending`.
pub async fn reopen_merge_candidate(conn: &mut Conn, x: EntityId, y: EntityId) -> Result<()> {
    sqlx::query(
        "UPDATE merge_candidate
         SET status = 'pending', decided_by = NULL, decided_at = NULL, updated_at = clock_timestamp()
         WHERE status = 'merged' AND ((a_id = $1 AND b_id = $2) OR (a_id = $2 AND b_id = $1))",
    )
    .bind(x.0)
    .bind(y.0)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Default survivor of a merge: the entity with a `MusicBrainz` ID, then the
/// older one.
pub async fn default_survivor(conn: &mut Conn, a: EntityId, b: EntityId) -> Result<EntityId> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "SELECT e.id FROM entity e WHERE e.id IN ($1, $2)
         ORDER BY (EXISTS (SELECT 1 FROM entity_external_id xi WHERE xi.entity_id = e.id AND xi.source = 'mb')) DESC,
                  e.created_at ASC, e.id
         LIMIT 1",
    )
    .bind(a.0)
    .bind(b.0)
    .fetch_optional(conn)
    .await
    .db()?;
    id.map(EntityId)
        .ok_or_else(|| Error::NotFound(format!("entities {a} / {b}")))
}

/// One row of `entity_merge_log`, as far as "undo" needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeLogRow {
    /// Entity that survived.
    pub survivor_id: EntityId,
    /// Entity that was merged into it.
    pub merged_id: EntityId,
    /// When the merge happened.
    pub at: OffsetDateTime,
    /// When it was undone, if it was.
    pub undone_at: Option<OffsetDateTime>,
}

/// A merge-log entry, locked `FOR UPDATE`.
pub async fn merge_log_lock(conn: &mut Conn, id: Uuid) -> Result<Option<MergeLogRow>> {
    let row: Option<(Uuid, Uuid, OffsetDateTime, Option<OffsetDateTime>)> =
        sqlx::query_as("SELECT survivor_id, merged_id, at, undone_at FROM entity_merge_log WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(conn)
            .await
            .db()?;
    Ok(row.map(|(s, m, at, undone_at)| MergeLogRow {
        survivor_id: EntityId(s),
        merged_id: EntityId(m),
        at,
        undone_at,
    }))
}

// ---------------------------------------------------------------------------
// Lexicon
// ---------------------------------------------------------------------------

/// Lexicon categories (the CHECK on `lexicon_term.category`).
pub const LEXICON_CATEGORIES: &[&str] = &[
    "ideology",
    "symbol",
    "number_code",
    "org",
    "scene_label",
    "slur",
    "disavowal_marker",
];

fn lexicon_json_sql() -> String {
    format!(
        "jsonb_build_object(
            'id', t.id, 'term', t.term, 'term_norm', t.term_norm, 'lang', t.lang, 'category', t.category,
            'weight', t.weight, 'ambiguous', t.ambiguous, 'is_prefix', t.is_prefix, 'notes', t.notes,
            'active', t.active, 'lexicon_version', t.lexicon_version, 'published_version', t.published_version,
            'draft', (t.published_version IS NULL OR t.lexicon_version > t.published_version),
            'proposal', (t.published_version IS NULL AND NOT t.active),
            'proposed_by', t.proposed_by, 'updated_by', t.updated_by,
            'updated_by_name', (SELECT s.display_name FROM staff_user s WHERE s.id = t.updated_by),
            'updated_at', t.updated_at, 'etag', {etag})",
        etag = etag_sql("t.updated_at")
    )
}

/// Lexicon terms by language and category, with draft and proposal flags.
pub async fn lexicon_json(
    conn: &mut Conn,
    lang: Option<&str>,
    category: Option<&str>,
    active: Option<bool>,
    limit: i64,
    offset: i64,
) -> Result<Vec<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT {json} FROM lexicon_term t
         WHERE ($1::text IS NULL OR t.lang = $1::text)
           AND ($2::text IS NULL OR t.category = $2::text)
           AND ($3::boolean IS NULL OR t.active = $3::boolean)
         ORDER BY t.lang, t.category, t.term_norm
         LIMIT $4 OFFSET $5",
        json = lexicon_json_sql()
    )))
    .bind(lang)
    .bind(category)
    .bind(active)
    .bind(limit.clamp(1, 1000))
    .bind(offset.max(0))
    .fetch_all(conn)
    .await
    .db()
}

/// One lexicon term.
pub async fn lexicon_term_json(conn: &mut Conn, id: LexiconTermId) -> Result<Option<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT {} FROM lexicon_term t WHERE t.id = $1",
        lexicon_json_sql()
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()
}

/// A lexicon term to create.
#[derive(Debug, Clone, PartialEq)]
pub struct NewLexiconTerm {
    /// Primary key (`UUIDv7`).
    pub id: LexiconTermId,
    /// Term as written.
    pub term: String,
    /// BCP 47 language or `und`.
    pub lang: String,
    /// One of [`LEXICON_CATEGORIES`].
    pub category: String,
    /// Weight.
    pub weight: f32,
    /// Innocent in many contexts.
    pub ambiguous: bool,
    /// Match as a prefix (inflecting stem).
    pub is_prefix: bool,
    /// Notes.
    pub notes: Option<String>,
    /// Active at once (admins) or a proposal (reviewers).
    pub active: bool,
    /// Author.
    pub staff: StaffId,
}

/// Creates a lexicon term as a draft of the next lexicon version
/// (`published_version` stays NULL until the next publish). `Conflict` when
/// the term already exists for the language.
pub async fn insert_lexicon_term(conn: &mut Conn, t: &NewLexiconTerm) -> Result<()> {
    let term = bb_core::text::nfc(t.term.trim());
    sqlx::query(
        "INSERT INTO lexicon_term (id, term, term_norm, lang, category, weight, ambiguous, is_prefix, notes, active,
                                   lexicon_version, published_version, proposed_by, updated_by, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10,
                 (SELECT published_version + 1 FROM lexicon_state), NULL, $11, $11, clock_timestamp())",
    )
    .bind(t.id.0)
    .bind(&term)
    .bind(match_form(&term))
    .bind(&t.lang)
    .bind(&t.category)
    .bind(t.weight)
    .bind(t.ambiguous)
    .bind(t.is_prefix)
    .bind(&t.notes)
    .bind(t.active)
    .bind(t.staff.0)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Changes to a lexicon term. `None` leaves a column as it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LexiconPatch {
    /// New spelling.
    pub term: Option<String>,
    /// New language.
    pub lang: Option<String>,
    /// New category.
    pub category: Option<String>,
    /// New weight.
    pub weight: Option<f32>,
    /// New ambiguity flag.
    pub ambiguous: Option<bool>,
    /// New prefix flag.
    pub is_prefix: Option<bool>,
    /// New notes.
    pub notes: Option<String>,
    /// Activate or deactivate.
    pub active: Option<bool>,
}

/// Applies a patch and marks the term as changed in the next lexicon
/// version.
pub async fn update_lexicon_term(
    conn: &mut Conn,
    id: LexiconTermId,
    p: &LexiconPatch,
    staff: StaffId,
) -> Result<()> {
    let term = p
        .term
        .as_deref()
        .map(|t| bb_core::text::nfc(t.trim()))
        .filter(|t| !t.is_empty());
    let term_norm = term.as_deref().map(match_form);
    sqlx::query(
        "UPDATE lexicon_term SET
           term = COALESCE($2, term), term_norm = COALESCE($3, term_norm), lang = COALESCE($4, lang),
           category = COALESCE($5, category), weight = COALESCE($6, weight), ambiguous = COALESCE($7, ambiguous),
           is_prefix = COALESCE($8, is_prefix), notes = COALESCE($9, notes), active = COALESCE($10, active),
           lexicon_version = (SELECT published_version + 1 FROM lexicon_state),
           updated_by = $11, updated_at = clock_timestamp()
         WHERE id = $1",
    )
    .bind(id.0)
    .bind(term)
    .bind(term_norm)
    .bind(&p.lang)
    .bind(&p.category)
    .bind(p.weight)
    .bind(p.ambiguous)
    .bind(p.is_prefix)
    .bind(&p.notes)
    .bind(p.active)
    .bind(staff.0)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Stamps every draft term with the version that was just published.
/// Returns the number of terms published. Call after
/// `settings::bump_lexicon_version`.
pub async fn publish_lexicon_drafts(conn: &mut Conn, version: i32) -> Result<u64> {
    Ok(sqlx::query(
        "UPDATE lexicon_term SET published_version = $1, lexicon_version = $1
         WHERE published_version IS NULL OR lexicon_version > published_version",
    )
    .bind(version)
    .execute(conn)
    .await
    .db()?
    .rows_affected())
}

/// Number of unpublished lexicon changes.
pub async fn lexicon_draft_count(conn: &mut Conn) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM lexicon_term WHERE published_version IS NULL OR lexicon_version > published_version",
    )
    .fetch_one(conn)
    .await
    .db()
}

/// Dry run of a term before publishing: how many chunks it matches (capped
/// at 10,000) and ten sample contexts, so that an over-broad term is seen
/// before it floods retrieval. Matching uses the chunk's lexical index
/// (whole words, accent-insensitive).
pub async fn lexicon_dry_run(conn: &mut Conn, term: &str) -> Result<Value> {
    sqlx::query_scalar(
        "WITH q AS (SELECT phraseto_tsquery('simple', unaccent_immutable($1)) AS query)
         SELECT jsonb_build_object(
           'chunks', (SELECT count(*) FROM (SELECT 1 FROM chunk ch, q WHERE ch.tsv @@ q.query LIMIT 10000) m),
           'capped_at', 10000,
           'samples', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                                   'chunk_id', smp.id, 'doc_id', smp.doc_id,
                                   'context', ts_headline('simple', smp.text, smp.query,
                                                          'MaxWords=30, MinWords=10, StartSel=[[, StopSel=]]')))
                                FROM (SELECT ch.id, ch.doc_id, ch.text, q.query FROM chunk ch, q
                                      WHERE ch.tsv @@ q.query LIMIT 10) smp), '[]'::jsonb))",
    )
    .bind(term)
    .fetch_one(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// Source domains
// ---------------------------------------------------------------------------

fn source_domain_json_sql() -> String {
    format!(
        "jsonb_build_object(
            'domain', sd.domain, 'reputation', sd.reputation::text, 'weight', sd.weight,
            'independence_group', sd.independence_group, 'min_delay_ms', sd.min_delay_ms, 'strict', sd.strict,
            'breaker_trips', sd.breaker_trips, 'daily_cap', sd.daily_cap, 'blocked_until', sd.blocked_until,
            'enabled', sd.enabled, 'notes', sd.notes, 'updated_at', sd.updated_at, 'etag', {etag},
            'documents', (SELECT count(*) FROM source_doc s WHERE s.domain = sd.domain),
            'claims_approved', k.approved, 'claims_rejected', k.rejected,
            'review_reputation', (k.approved + k.rejected >= 10 AND k.rejected >= 0.3 * (k.approved + k.rejected)))",
        etag = etag_sql("sd.updated_at")
    )
}

const SOURCE_DOMAIN_COUNTS: &str = "CROSS JOIN LATERAL (
    SELECT count(*) FILTER (WHERE c.review_status = 'approved') AS approved,
           count(*) FILTER (WHERE c.review_status = 'rejected') AS rejected
    FROM claim c JOIN source_doc s ON s.id = c.doc_id WHERE s.domain = sd.domain) k";

/// Source domains with document and claim counts. `q` matches a substring
/// of the domain.
pub async fn source_domains_json(
    conn: &mut Conn,
    reputation: Option<ReputationTier>,
    q: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<Vec<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT {json}
         FROM (SELECT * FROM source_domain d
               WHERE ($1::text IS NULL OR d.reputation = $1::reputation_tier)
                 AND ($2::text IS NULL OR position(lower($2::text) IN d.domain) > 0)
               ORDER BY d.domain LIMIT $3 OFFSET $4) sd
         {SOURCE_DOMAIN_COUNTS}
         ORDER BY sd.domain",
        json = source_domain_json_sql()
    )))
    .bind(reputation.map(|r| r.as_str()))
    .bind(q)
    .bind(limit.clamp(1, 1000))
    .bind(offset.max(0))
    .fetch_all(conn)
    .await
    .db()
}

/// One source domain.
pub async fn source_domain_json(conn: &mut Conn, domain: &str) -> Result<Option<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT {json} FROM source_domain sd {SOURCE_DOMAIN_COUNTS} WHERE sd.domain = $1",
        json = source_domain_json_sql()
    )))
    .bind(domain)
    .fetch_optional(conn)
    .await
    .db()
}

/// Locks a source domain `FOR UPDATE` and returns its `ETag`.
pub async fn source_domain_lock(conn: &mut Conn, domain: &str) -> Result<Option<String>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT {} FROM source_domain WHERE domain = $1 FOR UPDATE",
        etag_sql("updated_at")
    )))
    .bind(domain)
    .fetch_optional(conn)
    .await
    .db()
}

/// Changes to a source domain. `None` leaves a column as it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SourceDomainPatch {
    /// Reputation tier.
    pub reputation: Option<ReputationTier>,
    /// Weight 0–1.
    pub weight: Option<f32>,
    /// Independence group.
    pub independence_group: Option<String>,
    /// Whether the domain is fetched and counted.
    pub enabled: Option<bool>,
    /// Politeness delay.
    pub min_delay_ms: Option<i32>,
    /// Notes.
    pub notes: Option<String>,
}

/// Applies a patch to a source domain.
pub async fn update_source_domain(
    conn: &mut Conn,
    domain: &str,
    p: &SourceDomainPatch,
) -> Result<()> {
    sqlx::query(
        "UPDATE source_domain SET
           reputation = COALESCE($2::reputation_tier, reputation), weight = COALESCE($3, weight),
           independence_group = COALESCE($4, independence_group), enabled = COALESCE($5, enabled),
           min_delay_ms = COALESCE($6, min_delay_ms), notes = COALESCE($7, notes),
           updated_at = clock_timestamp()
         WHERE domain = $1",
    )
    .bind(domain)
    .bind(p.reputation.map(|r| r.as_str()))
    .bind(p.weight)
    .bind(&p.independence_group)
    .bind(p.enabled)
    .bind(p.min_delay_ms)
    .bind(&p.notes)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// How many entities have non-rejected claims from a domain, and how many
/// of those have a published assessment: `(affected, published)`.
pub async fn source_domain_impact(conn: &mut Conn, domain: &str) -> Result<(i64, i64)> {
    sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE EXISTS (
                   SELECT 1 FROM assessment a WHERE a.entity_id = x.entity_id AND a.status = 'published'))
         FROM (SELECT DISTINCT c.subject_entity_id AS entity_id
               FROM claim c JOIN source_doc s ON s.id = c.doc_id
               WHERE s.domain = $1 AND c.review_status <> 'rejected') x",
    )
    .bind(domain)
    .fetch_one(conn)
    .await
    .db()
}

/// Entities with non-rejected claims from a domain (to re-score), in ID
/// order after `after`.
pub async fn source_domain_entities(
    conn: &mut Conn,
    domain: &str,
    after: Option<EntityId>,
    limit: i64,
) -> Result<Vec<EntityId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT c.subject_entity_id
         FROM claim c JOIN source_doc s ON s.id = c.doc_id
         WHERE s.domain = $1 AND c.review_status <> 'rejected' AND ($2::uuid IS NULL OR c.subject_entity_id > $2::uuid)
         ORDER BY c.subject_entity_id LIMIT $3",
    )
    .bind(domain)
    .bind(after.map(|e| e.0))
    .bind(limit.clamp(1, 10_000))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(ids.into_iter().map(EntityId).collect())
}

// ---------------------------------------------------------------------------
// Models (review side of the registry)
// ---------------------------------------------------------------------------

/// Locks a model version `FOR UPDATE`: `(id, status as text, etag)`.
pub async fn model_lock(conn: &mut Conn, version: &str) -> Result<Option<(Uuid, String, String)>> {
    sqlx::query_as(crate::dynsql(&format!(
        "SELECT id, status::text, {MODEL_ETAG} FROM model_version WHERE version = $1 FOR UPDATE"
    )))
    .bind(version)
    .fetch_optional(conn)
    .await
    .db()
}

/// `ETag` of a model version.
pub async fn model_etag(conn: &mut Conn, version: &str) -> Result<Option<String>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT {MODEL_ETAG} FROM model_version WHERE version = $1"
    )))
    .bind(version)
    .fetch_optional(conn)
    .await
    .db()
}

// ---------------------------------------------------------------------------
// Audit list
// ---------------------------------------------------------------------------

/// Filters of the audit screen.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AuditFilter {
    /// Exact actor (`staff:<id>`, `system:<component>`, `public`).
    pub actor: Option<String>,
    /// Exact action, or an area prefix (`claim` matches `claim.*`).
    pub action: Option<String>,
    /// Target type.
    pub target_type: Option<String>,
    /// Target ID.
    pub target_id: Option<String>,
    /// Entity the event concerns (`payload.entity_id`, or the target itself).
    pub entity_id: Option<String>,
    /// Earliest time.
    pub from: Option<OffsetDateTime>,
    /// Latest time (exclusive).
    pub to: Option<OffsetDateTime>,
    /// Only rows with a smaller ID (the cursor).
    pub before_id: Option<i64>,
}

/// Audit rows, newest first.
pub async fn audit_list(conn: &mut Conn, f: &AuditFilter, limit: i64) -> Result<Vec<Value>> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('id', id, 'at', at, 'actor', actor, 'action', action,
                                   'target_type', target_type, 'target_id', target_id, 'payload', payload,
                                   'hash', encode(hash, 'hex'))
         FROM audit_log
         WHERE ($1::text IS NULL OR actor = $1::text)
           AND ($2::text IS NULL OR action = $2::text OR action LIKE $2::text || '.%')
           AND ($3::text IS NULL OR target_type = $3::text)
           AND ($4::text IS NULL OR target_id = $4::text)
           AND ($5::text IS NULL OR payload ->> 'entity_id' = $5::text
                OR (target_type = 'entity' AND target_id = $5::text))
           AND ($6::timestamptz IS NULL OR at >= $6::timestamptz)
           AND ($7::timestamptz IS NULL OR at < $7::timestamptz)
           AND ($8::bigint IS NULL OR id < $8::bigint)
         ORDER BY id DESC LIMIT $9",
    )
    .bind(&f.actor)
    .bind(&f.action)
    .bind(&f.target_type)
    .bind(&f.target_id)
    .bind(&f.entity_id)
    .bind(f.from)
    .bind(f.to)
    .bind(f.before_id)
    .bind(limit.clamp(1, 1000))
    .fetch_all(conn)
    .await
    .db()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn etag_expression_names_the_column() {
        let sql = etag_sql("a.updated_at");
        assert!(sql.contains("extract(epoch FROM a.updated_at)"));
        assert!(sql.starts_with("('\"'"));
    }

    #[test]
    fn human_dedup_key_separates_polarity_and_offset() {
        let (e, d) = (EntityId::new(), DocId::new());
        let a = human_dedup_key(
            e,
            ClaimType::Statement,
            ClaimPolarity::Supports,
            d,
            "Some  Quote",
            10,
        );
        let same = human_dedup_key(
            e,
            ClaimType::Statement,
            ClaimPolarity::Supports,
            d,
            "some quote",
            10,
        );
        let other_polarity = human_dedup_key(
            e,
            ClaimType::Statement,
            ClaimPolarity::Refutes,
            d,
            "Some  Quote",
            10,
        );
        let other_offset = human_dedup_key(
            e,
            ClaimType::Statement,
            ClaimPolarity::Supports,
            d,
            "Some  Quote",
            11,
        );
        assert_eq!(a.len(), 64);
        assert_eq!(a, same);
        assert_ne!(a, other_polarity);
        assert_ne!(a, other_offset);
    }

    #[test]
    fn spot_check_etag_can_be_qualified() {
        let q = SPOT_CHECK_ETAG.replace("issued_at", "s.issued_at");
        assert!(q.contains("s.issued_at::text"));
    }
}
