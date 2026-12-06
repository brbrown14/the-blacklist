//! Dashboard, review load, the assessment queue and its soft locks, the
//! results map, entity reads and edits, re-analysis, and merge decisions.

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use bb_core::enums::{EntityStatus, MergeStatus};
use bb_core::ids::{EntityId, MergeCandidateId};
use bb_core::jobs::{priority, AnalysisRun, AnalysisTrigger, AssessmentScore};
use bb_db::queue::{self, EnqueueOpts};
use bb_db::repo::entity::{self, EntityPatch};
use bb_db::repo::review::{self, Backlog, LockOutcome, QueueFilter, ResultsFilter, Versioned};
use bb_db::repo::{assessment, er};
use bb_db::{channels, Conn};
use serde::Deserialize;
use serde_json::{json, Value};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use super::ctx::{
    check_etag, clean, conflict, invalid, json_with_etag, page_body, parse_id, read_json, record,
    required_text, Params, Rec,
};
use super::AdminState;
use crate::auth::{Actor, Permission};
use crate::error::{ApiError, ApiResult};

/// Days within which a reviewer (not only an admin) may undo a merge.
pub const UNDO_DAYS_REVIEWER: i64 = 7;

/// How many weeks in a row the review backlog has been over its limits
/// (G-16), as far as the current rows can tell: 0 = within limits, 1 = over
/// now, 2 = over now and already a week ago.
#[must_use]
pub fn over_limit_weeks(b: &Backlog, limit_items: u32, limit_days: u32) -> u8 {
    let (items, days) = (i64::from(limit_items), f64::from(limit_days));
    if b.items <= items && b.oldest_days <= days {
        0
    } else if b.items_week_ago > items || b.oldest_days >= days + 7.0 {
        2
    } else {
        1
    }
}

async fn banner_state(
    st: &AdminState,
    conn: &mut Conn,
    now: OffsetDateTime,
) -> ApiResult<(Backlog, u8, bool)> {
    let b = review::backlog(conn, now).await?;
    let weeks = over_limit_weeks(
        &b,
        st.app.cfg.admin.backlog_revisit_items,
        st.app.cfg.admin.backlog_revisit_days,
    );
    let banner = weeks >= 2 && !review::banner_dismissed(conn, now).await?;
    Ok((b, weeks, banner))
}

/// `GET /dashboard`
pub async fn dashboard(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let now = st.now();
    let mut conn = st.conn().await?;
    let mut body = review::dashboard_json(&mut conn, now).await?;
    let (backlog, weeks, banner) = banner_state(&st, &mut conn, now).await?;
    if let Some(obj) = body.as_object_mut() {
        obj.insert("revisit_banner".into(), json!(banner));
        obj.insert(
            "review_backlog".into(),
            json!({ "items": backlog.items, "oldest_days": backlog.oldest_days, "over_limit_weeks": weeks }),
        );
    }
    Ok(Json(body))
}

/// `GET /review-load?weeks=12`
pub async fn review_load(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let weeks = Params(q).parse::<i32>("weeks")?.unwrap_or(12).clamp(1, 104);
    let now = st.now();
    let mut conn = st.conn().await?;
    let mut rows = review::review_load_weeks(&mut conn, weeks, now).await?;
    let (backlog, over, banner) = banner_state(&st, &mut conn, now).await?;
    // The backlog is not recorded per week; only the current week has one.
    if let Some(obj) = rows.last_mut().and_then(Value::as_object_mut) {
        obj.insert("backlog".into(), json!(backlog.items));
        obj.insert("oldest_backlog_days".into(), json!(backlog.oldest_days));
    }
    Ok(Json(json!({
        "weeks": rows,
        "trigger": { "over_limit_weeks": over, "banner": banner },
        "limits": { "items": st.app.cfg.admin.backlog_revisit_items, "days": st.app.cfg.admin.backlog_revisit_days },
    })))
}

/// `POST /review-load/banner/dismiss`
pub async fn dismiss_banner(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
) -> ApiResult<StatusCode> {
    actor.require(Permission::DismissBanner)?;
    let now = st.now();
    let mut tx = st.begin().await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("review_load.banner_dismiss", "review_load"),
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /queue/assessments`
pub async fn assessment_queue(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let p = Params(q);
    let (limit, offset) = p.page()?;
    let filter = QueueFilter {
        tier: p.parse::<i32>("tier")?,
        has_dispute: p.bool("has_dispute")?,
        locked: p.bool("locked")?,
        awaiting_second: p.bool("awaiting_second")?,
    };
    let mut conn = st.conn().await?;
    let items = review::queue_assessments(&mut conn, &filter, st.now(), limit + 1, offset).await?;
    Ok(Json(page_body(items, limit, offset)))
}

/// `POST /queue/assessments/{entity_id}/lock`
// DEVIATION: soft locks write no `review_action` or audit row. They are
// taken every time a reviewer opens an item and expire by themselves;
// recording them would drown the review-load figures in non-decisions.
pub async fn lock(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    actor.require(Permission::ClaimItem)?;
    let id: EntityId = parse_id(&id, "entity")?;
    let now = st.now();
    let until = now + Duration::minutes(i64::from(st.app.cfg.admin.claim_lock_minutes));
    let mut conn = st.conn().await?;
    if entity::get(&mut conn, id).await?.is_none() {
        return Err(ApiError::not_found("No entity has this ID."));
    }
    match review::lock_entity(&mut conn, id, actor.id(), until, now).await? {
        LockOutcome::Held(until) => Ok(Json(json!({ "locked_until": bb_core::time::rfc3339(until) })).into_response()),
        LockOutcome::Taken { by, until } => Err(ApiError::conflict("Somebody else is working on this item.")
            .with_extra(json!({ "code": "locked", "locked_by": by, "locked_until": bb_core::time::rfc3339(until) }))),
    }
}

/// `DELETE /queue/assessments/{entity_id}/lock` (`?force=true`: admins may
/// release somebody else's lock).
pub async fn unlock(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<StatusCode> {
    actor.require(Permission::ClaimItem)?;
    let id: EntityId = parse_id(&id, "entity")?;
    let force = Params(q).bool("force")?.unwrap_or(false) && actor.is_admin();
    let mut conn = st.conn().await?;
    review::unlock_entity(&mut conn, id, actor.id(), force).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /results`
pub async fn results(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let p = Params(q);
    let (limit, offset) = p.page()?;
    let filter = ResultsFilter {
        tier: p.parse::<i32>("tier")?,
        reviewed: p.bool("reviewed")?,
        reason: p.get("reason").map(str::to_owned),
        kind: p.get("kind").map(str::to_owned),
        country: p.get("country").map(str::to_owned),
        trajectory: p.get("trajectory").map(str::to_owned),
        change_cause: p.get("change_cause").map(str::to_owned),
        changed_since: p.time("changed_since")?,
        from_unreviewed: p.bool("from_unreviewed")?,
    };
    let mut conn = st.conn().await?;
    let items = review::results(&mut conn, &filter, limit + 1, offset).await?;
    let mut body = page_body(items, limit, offset);
    if offset == 0 {
        let summary = review::results_summary(&mut conn).await?;
        if let Some(obj) = body.as_object_mut() {
            obj.insert("summary".into(), summary);
        }
    }
    Ok(Json(body))
}

/// `GET /results/next-unreviewed?after=`
pub async fn next_unreviewed(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let after = Params(q).parse::<EntityId>("after")?;
    let mut conn = st.conn().await?;
    let next = review::next_unreviewed(&mut conn, after).await?;
    Ok(Json(json!({ "next": next })))
}

/// `GET /entities/{id}`
pub async fn detail(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    actor.require(Permission::View)?;
    let id: EntityId = parse_id(&id, "entity")?;
    let mut conn = st.conn().await?;
    let body = review::entity_detail_json(&mut conn, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No entity has this ID."))?;
    Ok(json_with_etag(StatusCode::OK, body))
}

/// `GET /entities/{id}/review`
pub async fn review_bundle(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let id: EntityId = parse_id(&id, "entity")?;
    let mut conn = st.conn().await?;
    let body = review::review_bundle_json(&mut conn, id, st.now())
        .await?
        .ok_or_else(|| ApiError::not_found("No entity has this ID."))?;
    Ok(Json(body))
}

/// `GET /entities/{id}/history`
pub async fn history(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let id: EntityId = parse_id(&id, "entity")?;
    let mut conn = st.conn().await?;
    if entity::get(&mut conn, id).await?.is_none() {
        return Err(ApiError::not_found("No entity has this ID."));
    }
    Ok(Json(
        json!({ "items": review::entity_history_json(&mut conn, id).await? }),
    ))
}

#[derive(Debug, Default, Deserialize)]
struct PatchBody {
    disambiguation: Option<String>,
    in_scope: Option<bool>,
    status: Option<String>,
    note: Option<String>,
}

/// `PATCH /entities/{id}`
pub async fn patch_entity(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::DecideMerge)?;
    let id: EntityId = parse_id(&id, "entity")?;
    let input: PatchBody = read_json(&body)?;
    let hide = match input.status.as_deref() {
        None => None,
        Some("active") => Some(false),
        Some("hidden") => Some(true),
        Some(_) => return Err(invalid("status", "invalid", "Use active or hidden.")),
    };
    let disambiguation = input
        .disambiguation
        .as_deref()
        .map(str::trim)
        .map(str::to_owned);
    if disambiguation
        .as_deref()
        .is_some_and(|d| d.chars().count() > 200)
    {
        return Err(invalid(
            "disambiguation",
            "length",
            "At most 200 characters.",
        ));
    }
    if disambiguation.is_none() && input.in_scope.is_none() && hide.is_none() {
        return Err(invalid("body", "empty", "Nothing to change."));
    }
    let now = st.now();
    let mut tx = st.begin().await?;
    let etag = review::lock_etag(&mut tx, Versioned::Entity, id.0)
        .await?
        .ok_or_else(|| ApiError::not_found("No entity has this ID."))?;
    check_etag(&headers, &etag)?;
    let before = entity::require(&mut tx, id).await?;
    if before.status == EntityStatus::Merged {
        return Err(conflict(
            "merged",
            "This entity was merged into another one.",
        ));
    }
    if disambiguation.is_some() || input.in_scope.is_some() {
        let p = EntityPatch {
            canonical_name: None,
            disambiguation: disambiguation.clone(),
            country: None,
            begin_year: None,
            end_year: None,
            in_scope: input.in_scope,
        };
        entity::patch(&mut tx, id, &p, false).await?;
    }
    if let Some(hidden) = hide {
        if hidden != (before.status == EntityStatus::Hidden)
            && !entity::set_hidden(&mut tx, id, hidden).await?
        {
            return Err(conflict("merged", "This entity can no longer be changed."));
        }
    }
    let action = match hide {
        Some(true) => "entity.hide",
        Some(false) if before.status == EntityStatus::Hidden => "entity.unhide",
        _ => "entity.edit",
    };
    record(
        &mut tx,
        &actor,
        now,
        Rec::new(action, "entity")
            .id(id.0)
            .entity(id)
            .reason(clean(input.note.as_deref()))
            .before(json!({ "disambiguation": before.disambiguation, "in_scope": before.in_scope, "status": before.status.as_str() }))
            .after(json!({ "disambiguation": disambiguation, "in_scope": input.in_scope, "status": input.status })),
    )
    .await?;
    bb_db::notify(&mut tx, channels::PUBLIC_INVALIDATE, &id.to_string()).await?;
    bb_db::commit(tx).await?;
    let mut conn = st.conn().await?;
    let body = review::entity_detail_json(&mut conn, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No entity has this ID."))?;
    Ok(json_with_etag(StatusCode::OK, body))
}

#[derive(Debug, Default, Deserialize)]
struct ReasonBody {
    reason: Option<String>,
}

fn accepted(job_id: Option<bb_core::ids::JobId>) -> Response {
    (
        StatusCode::ACCEPTED,
        Json(json!({ "job_id": job_id, "already_queued": job_id.is_none() })),
    )
        .into_response()
}

/// `POST /entities/{id}/reanalyse`
pub async fn reanalyse(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::Reanalyse)?;
    let id: EntityId = parse_id(&id, "entity")?;
    let input: ReasonBody = read_json(&body)?;
    let reason = required_text("reason", input.reason.as_deref(), 3)?;
    let now = st.now();
    let mut tx = st.begin().await?;
    if entity::get(&mut tx, id).await?.is_none() {
        return Err(ApiError::not_found("No entity has this ID."));
    }
    let job = queue::enqueue(
        &mut tx,
        &AnalysisRun::new(id, AnalysisTrigger::Staff),
        EnqueueOpts::priority(priority::STAFF),
    )
    .await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("entity.reanalyse", "entity")
            .id(id.0)
            .entity(id)
            .reason(Some(reason))
            .after(json!({ "job_id": job })),
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(accepted(job))
}

/// `POST /entities/{id}/rescore`
pub async fn rescore(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    actor.require(Permission::Reanalyse)?;
    let id: EntityId = parse_id(&id, "entity")?;
    let now = st.now();
    let mut tx = st.begin().await?;
    if entity::get(&mut tx, id).await?.is_none() {
        return Err(ApiError::not_found("No entity has this ID."));
    }
    let mut payload = AssessmentScore::new(id);
    payload.reason = Some("rescore".to_owned());
    let job = queue::enqueue(&mut tx, &payload, EnqueueOpts::priority(priority::STAFF)).await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("entity.rescore", "entity")
            .id(id.0)
            .entity(id)
            .after(json!({ "job_id": job })),
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(accepted(job))
}

/// `GET /merge-candidates?status=pending`
pub async fn merge_candidates(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let p = Params(q);
    let (limit, offset) = p.page()?;
    let status = match p.get("status") {
        None => Some(MergeStatus::Pending),
        Some("all") => None,
        Some(_) => p.parse::<MergeStatus>("status")?,
    };
    let mut conn = st.conn().await?;
    let items = review::merge_candidates_json(&mut conn, status, limit + 1, offset).await?;
    Ok(Json(page_body(items, limit, offset)))
}

#[derive(Debug, Default, Deserialize)]
struct DecideBody {
    decision: Option<String>,
    survivor_id: Option<String>,
    note: Option<String>,
}

async fn enqueue_analysis(conn: &mut Conn, id: EntityId) -> ApiResult<()> {
    queue::enqueue(
        conn,
        &AnalysisRun::new(id, AnalysisTrigger::Staff),
        EnqueueOpts::priority(priority::STAFF),
    )
    .await?;
    Ok(())
}

/// `POST /merge-candidates/{id}/decide`
pub async fn decide_merge(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::DecideMerge)?;
    let id: MergeCandidateId = parse_id(&id, "merge candidate")?;
    let input: DecideBody = read_json(&body)?;
    let note = clean(input.note.as_deref());
    let now = st.now();
    let mut tx = st.begin().await?;
    let row = review::merge_candidate_lock(&mut tx, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No merge candidate has this ID."))?;
    check_etag(&headers, &row.etag)?;
    if !matches!(row.status, MergeStatus::Pending | MergeStatus::Deferred) {
        return Err(conflict(
            "already_decided",
            "This pair has already been decided.",
        ));
    }
    let pair = json!({ "a_id": row.a_id, "b_id": row.b_id, "status": row.status.as_str() });
    let out = match input.decision.as_deref() {
        Some("merged") => {
            let survivor = match clean(input.survivor_id.as_deref()) {
                None => review::default_survivor(&mut tx, row.a_id, row.b_id).await?,
                Some(s) => {
                    let s: EntityId = s.parse().map_err(|_| {
                        invalid("survivor_id", "invalid", "This is not an entity ID.")
                    })?;
                    if s != row.a_id && s != row.b_id {
                        return Err(invalid(
                            "survivor_id",
                            "not_in_pair",
                            "The survivor must be one of the two entities.",
                        ));
                    }
                    s
                }
            };
            let merged = if survivor == row.a_id {
                row.b_id
            } else {
                row.a_id
            };
            let published_survivor = review::published_assessment(&mut tx, survivor).await?;
            let published_merged = review::published_assessment(&mut tx, merged).await?;
            // The merged entity leaves the site; its published result must
            // not survive as an orphan. The survivor is analysed afresh.
            if let Some((assessment_id, _)) = published_merged {
                assessment::withdraw(
                    &mut tx,
                    assessment_id,
                    &actor.audit_actor(),
                    &format!("entity merged into {survivor}"),
                    now,
                )
                .await?;
            }
            let merge_log_id =
                er::merge_entities(&mut tx, survivor, merged, &actor.audit_actor()).await?;
            review::set_merge_status(&mut tx, id, MergeStatus::Merged, Some(actor.id()), now)
                .await?;
            let flagged = [published_survivor, published_merged]
                .iter()
                .flatten()
                .any(|(_, tier)| *tier >= 1);
            if flagged {
                enqueue_analysis(&mut tx, survivor).await?;
            }
            record(
                &mut tx,
                &actor,
                now,
                Rec::new("entity.merge", "merge_candidate")
                    .id(id.0)
                    .entity(survivor)
                    .reason(note)
                    .before(pair)
                    .after(json!({ "decision": "merged", "merge_log_id": merge_log_id, "survivor_id": survivor, "merged_id": merged }))
                    .audited_by_callee(),
            )
            .await?;
            bb_db::notify(&mut tx, channels::PUBLIC_INVALIDATE, &survivor.to_string()).await?;
            bb_db::notify(&mut tx, channels::PUBLIC_INVALIDATE, &merged.to_string()).await?;
            json!({ "status": "merged", "merge_log_id": merge_log_id, "survivor_id": survivor, "reanalysis_queued": flagged })
        }
        Some("distinct") => {
            er::mark_distinct(&mut tx, id, Some(actor.id())).await?;
            record(
                &mut tx,
                &actor,
                now,
                Rec::new("merge_candidate.distinct", "merge_candidate")
                    .id(id.0)
                    .reason(note)
                    .before(pair)
                    .after(json!({ "decision": "distinct" }))
                    .audited_by_callee(),
            )
            .await?;
            json!({ "status": "distinct" })
        }
        Some("deferred") => {
            review::set_merge_status(&mut tx, id, MergeStatus::Deferred, Some(actor.id()), now)
                .await?;
            record(
                &mut tx,
                &actor,
                now,
                Rec::new("merge_candidate.defer", "merge_candidate")
                    .id(id.0)
                    .reason(note)
                    .before(pair)
                    .after(json!({ "decision": "deferred" })),
            )
            .await?;
            json!({ "status": "deferred" })
        }
        _ => {
            return Err(invalid(
                "decision",
                "invalid",
                "Use merged, distinct or deferred.",
            ))
        }
    };
    bb_db::commit(tx).await?;
    Ok(Json(out))
}

/// Whether `role_is_admin` or the merge is recent enough for a reviewer.
#[must_use]
pub fn may_undo(is_admin: bool, merged_at: OffsetDateTime, now: OffsetDateTime) -> bool {
    is_admin || now - merged_at <= Duration::days(UNDO_DAYS_REVIEWER)
}

/// `POST /merges/{merge_log_id}/undo`
pub async fn undo_merge(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::UndoMerge)?;
    let id: Uuid = parse_id(&id, "merge")?;
    let input: ReasonBody = read_json(&body)?;
    let reason = required_text("reason", input.reason.as_deref(), 5)?;
    let now = st.now();
    let mut tx = st.begin().await?;
    let row = review::merge_log_lock(&mut tx, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No merge has this ID."))?;
    if row.undone_at.is_some() {
        return Err(conflict(
            "already_undone",
            "This merge has already been undone.",
        ));
    }
    if !may_undo(actor.is_admin(), row.at, now) {
        return Err(ApiError::forbidden(
            "Reviewers can undo a merge for seven days; ask an admin.",
        )
        .with_extra(json!({ "code": "undo_window_passed" })));
    }
    er::undo_merge(&mut tx, id, &actor.audit_actor()).await?;
    review::reopen_merge_candidate(&mut tx, row.survivor_id, row.merged_id).await?;
    enqueue_analysis(&mut tx, row.survivor_id).await?;
    enqueue_analysis(&mut tx, row.merged_id).await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("entity.merge_undo", "entity_merge_log")
            .id(id)
            .entity(row.survivor_id)
            .reason(Some(reason))
            .after(json!({ "survivor_id": row.survivor_id, "restored_id": row.merged_id }))
            .audited_by_callee(),
    )
    .await?;
    bb_db::notify(
        &mut tx,
        channels::PUBLIC_INVALIDATE,
        &row.survivor_id.to_string(),
    )
    .await?;
    bb_db::notify(
        &mut tx,
        channels::PUBLIC_INVALIDATE,
        &row.merged_id.to_string(),
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(Json(
        json!({ "status": "undone", "survivor_id": row.survivor_id, "restored_id": row.merged_id }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banner_needs_two_weeks_over_the_limit() {
        let within = Backlog {
            items: 100,
            items_week_ago: 50,
            oldest_days: 3.0,
        };
        let fresh = Backlog {
            items: 250,
            items_week_ago: 100,
            oldest_days: 10.0,
        };
        let stuck = Backlog {
            items: 250,
            items_week_ago: 230,
            oldest_days: 10.0,
        };
        let old = Backlog {
            items: 10,
            items_week_ago: 5,
            oldest_days: 40.0,
        };
        assert_eq!(over_limit_weeks(&within, 200, 30), 0);
        assert_eq!(over_limit_weeks(&fresh, 200, 30), 1);
        assert_eq!(over_limit_weeks(&stuck, 200, 30), 2);
        assert_eq!(over_limit_weeks(&old, 200, 30), 2);
    }

    #[test]
    fn reviewers_undo_within_a_week() {
        let t = OffsetDateTime::UNIX_EPOCH;
        assert!(may_undo(false, t, t + Duration::days(7)));
        assert!(!may_undo(false, t, t + Duration::days(8)));
        assert!(may_undo(true, t, t + Duration::days(400)));
    }
}
