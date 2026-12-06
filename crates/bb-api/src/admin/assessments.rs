//! Assessment review: override, approve (one- and two-step), mark reviewed,
//! send back, withdraw, republish, hold (`queues-and-workflows.md`).

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::Extension;
use bb_core::enums::{AssessmentStatus, ChangeCause, StaffRole};
use bb_core::ids::AssessmentId;
use bb_core::jobs::kind;
use bb_db::repo::review::{self, AssessmentRow};
use bb_db::repo::{assessment, staff};
use bb_db::{channels, Conn};
use serde::Deserialize;
use serde_json::{json, Value};

use super::ctx::{
    check_etag, clean, conflict, invalid, json_with_etag, parse_id, read_json, record,
    required_text, Rec,
};
use super::{enqueue_rescore, AdminState};
use crate::auth::{Actor, Permission};
use crate::error::{ApiError, ApiResult};

/// Priority of the neighbour re-scores that follow a review decision.
const NEIGHBOUR_PRIORITY: i16 = 20;
/// Most neighbours re-scored after one decision.
const NEIGHBOUR_LIMIT: i64 = 200;

#[derive(Debug, Default, Deserialize)]
struct NoteBody {
    note: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ReasonBody {
    reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct OverrideBody {
    tier: Option<i16>,
    reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct HoldBody {
    hold: Option<bool>,
    reason: Option<String>,
}

/// Whether hard rule `id` fired, in any of the shapes a rule trace may
/// carry it: a list of IDs, a list of `{id, fired}` objects, or a map from
/// ID to a flag or to `{fired}`.
#[must_use]
pub fn rule_fired(rule_trace: &Value, id: &str) -> bool {
    let check = |rules: &Value| -> bool {
        match rules {
            Value::Array(items) => items.iter().any(|r| match r {
                Value::String(s) => s == id,
                Value::Object(o) => {
                    let name = o
                        .get("id")
                        .or_else(|| o.get("rule"))
                        .and_then(Value::as_str);
                    name == Some(id) && o.get("fired").and_then(Value::as_bool).unwrap_or(true)
                }
                _ => false,
            }),
            Value::Object(map) => match map.get(id) {
                Some(Value::Bool(b)) => *b,
                Some(Value::Object(o)) => o.get("fired").and_then(Value::as_bool).unwrap_or(true),
                _ => false,
            },
            _ => false,
        }
    };
    ["rules", "hard_rules", "fired"]
        .iter()
        .any(|k| rule_trace.get(*k).is_some_and(check))
}

/// Whether an override from `model_tier` to `tier` is permitted by the hard
/// rules: downward always; upward to 4 only with HR-30, to 3 with HR-30 or
/// HR-40.
#[must_use]
pub fn override_allowed(rule_trace: &Value, model_tier: i16, tier: i16) -> bool {
    if tier <= model_tier {
        return true;
    }
    match tier {
        4 => rule_fired(rule_trace, "HR-30"),
        3 => rule_fired(rule_trace, "HR-30") || rule_fired(rule_trace, "HR-40"),
        _ => true,
    }
}

/// Review reasons that block "mark reviewed" (everything except the plain
/// tier gate).
#[must_use]
pub fn blocking_reasons(rule_trace: &Value) -> Vec<String> {
    rule_trace
        .get("review_reasons")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter(|r| *r != "tier_requires_review")
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

async fn locked(
    conn: &mut Conn,
    id: AssessmentId,
    headers: &HeaderMap,
) -> ApiResult<AssessmentRow> {
    let row = review::assessment_lock(conn, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No assessment has this ID."))?;
    check_etag(headers, &row.etag)?;
    Ok(row)
}

async fn respond(st: &AdminState, id: AssessmentId, status: StatusCode) -> ApiResult<Response> {
    let mut conn = st.conn().await?;
    let body = review::assessment_json(&mut conn, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No assessment has this ID."))?;
    Ok(json_with_etag(status, body))
}

async fn rescore_neighbours(conn: &mut Conn, row: &AssessmentRow) -> ApiResult<()> {
    for n in review::published_neighbours(conn, row.entity_id, NEIGHBOUR_LIMIT).await? {
        enqueue_rescore(conn, n, "association_change", NEIGHBOUR_PRIORITY).await?;
    }
    Ok(())
}

async fn ready_to_publish(conn: &mut Conn, row: &AssessmentRow) -> ApiResult<()> {
    if !review::assessment_is_newest(conn, row.id, row.entity_id).await? {
        return Err(conflict(
            "superseded",
            "A newer assessment exists for this entity.",
        ));
    }
    if bb_db::queue::is_live(
        conn,
        &format!("{}:{}", kind::ASSESSMENT_SCORE, row.entity_id),
    )
    .await?
    {
        return Err(conflict(
            "rescore_pending",
            "A re-score of this entity is pending. Wait for it and reload.",
        ));
    }
    if review::decisive_claims_unapproved(conn, row.id).await? > 0 {
        return Err(conflict(
            "decisive_claims_pending",
            "Every decisive claim must be approved first.",
        ));
    }
    Ok(())
}

fn second_reviewer_required(detail: &str) -> ApiError {
    ApiError::forbidden(detail).with_extra(json!({ "code": "second_reviewer_required" }))
}

/// `GET /assessments/{id}`
pub async fn detail(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    actor.require(Permission::View)?;
    respond(&st, parse_id(&id, "assessment")?, StatusCode::OK).await
}

/// `POST /assessments/{id}/override`
pub async fn set_override(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::Override)?;
    let id: AssessmentId = parse_id(&id, "assessment")?;
    let input: OverrideBody = read_json(&body)?;
    let tier = input
        .tier
        .filter(|t| (0..=4).contains(t))
        .ok_or_else(|| invalid("tier", "range", "Choose a tier from 0 to 4."))?;
    let reason = required_text("reason", input.reason.as_deref(), 20)?;
    let now = st.now();
    let mut tx = st.begin().await?;
    let row = locked(&mut tx, id, &headers).await?;
    if tier == row.tier {
        return Err(invalid(
            "tier",
            "same_as_model",
            "This is the tier the rules already give. Clear the override instead.",
        ));
    }
    if !override_allowed(&row.rule_trace, row.tier, tier) {
        return Err(invalid(
            "tier",
            "hard_rules",
            "The hard rules do not permit raising this assessment to that tier.",
        ));
    }
    let target = apply_override(&mut tx, &row, Some(tier), Some(&reason)).await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("assessment.override_set", "assessment")
            .id(target.0)
            .entity(row.entity_id)
            .reason(Some(reason))
            .before(json!({ "tier": row.tier, "override_tier": row.override_tier, "assessment_id": row.id }))
            .after(json!({ "override_tier": tier })),
    )
    .await?;
    bb_db::commit(tx).await?;
    respond(&st, target, StatusCode::OK).await
}

/// Applies an override change. A row still in review is changed in place
/// (and loses its approvals); a published row is copied into a new
/// `in_review` row that goes through approval.
// DEVIATION: the docs do not say how an override reaches a result that is
// already public. Editing the public row would change the site without a
// publish step or a history entry, so the change becomes a new assessment.
async fn apply_override(
    conn: &mut Conn,
    row: &AssessmentRow,
    tier: Option<i16>,
    reason: Option<&str>,
) -> ApiResult<AssessmentId> {
    match row.status {
        AssessmentStatus::Draft | AssessmentStatus::InReview => {
            review::set_override(conn, row.id, tier, reason).await?;
            review::clear_approvals(conn, row.id).await?;
            Ok(row.id)
        }
        AssessmentStatus::Published => {
            if !review::assessment_is_newest(conn, row.id, row.entity_id).await? {
                return Err(conflict(
                    "newer_assessment",
                    "A newer assessment is waiting for review. Decide that one.",
                ));
            }
            let new_id = AssessmentId::new();
            review::clone_for_review(conn, row.id, new_id, tier, reason).await?;
            Ok(new_id)
        }
        _ => Err(conflict(
            "not_open",
            "This assessment is no longer current.",
        )),
    }
}

/// `DELETE /assessments/{id}/override`
pub async fn clear_override(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    actor.require(Permission::Override)?;
    let id: AssessmentId = parse_id(&id, "assessment")?;
    let now = st.now();
    let mut tx = st.begin().await?;
    let row = locked(&mut tx, id, &headers).await?;
    if row.override_tier.is_none() {
        return Err(conflict("no_override", "This assessment has no override."));
    }
    let target = apply_override(&mut tx, &row, None, None).await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("assessment.override_clear", "assessment")
            .id(target.0)
            .entity(row.entity_id)
            .before(json!({ "override_tier": row.override_tier, "assessment_id": row.id }))
            .after(json!({ "override_tier": null })),
    )
    .await?;
    bb_db::commit(tx).await?;
    respond(&st, target, StatusCode::OK).await
}

/// `POST /assessments/{id}/approve`
pub async fn approve(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::Publish)?;
    let id: AssessmentId = parse_id(&id, "assessment")?;
    let input: NoteBody = read_json(&body)?;
    let note = clean(input.note.as_deref());
    let now = st.now();
    let mut tx = st.begin().await?;
    let row = locked(&mut tx, id, &headers).await?;
    if row.status != AssessmentStatus::InReview {
        return Err(conflict(
            "not_in_review",
            "Only an assessment in review can be approved.",
        ));
    }
    ready_to_publish(&mut tx, &row).await?;
    let tier = row.effective_tier();
    let reviewers = staff::count_active(&mut tx, &[StaffRole::Admin, StaffRole::Reviewer]).await?;
    // Foundation: `review.t4_second_approval` is a flag; two-step review
    // needs a second person to exist.
    let two_step = tier == 4 && st.app.cfg.review.t4_second_approval && reviewers >= 2;
    let base = json!({ "tier": tier, "status": "in_review" });
    let published = if two_step {
        match row.reviewed_by {
            None => {
                review::set_first_approval(&mut tx, id, actor.id()).await?;
                record(
                    &mut tx,
                    &actor,
                    now,
                    Rec::new("assessment.approve_first", "assessment")
                        .id(id.0)
                        .entity(row.entity_id)
                        .reason(note)
                        .before(base),
                )
                .await?;
                false
            }
            Some(first) => {
                if first == actor.id() {
                    return Err(second_reviewer_required(
                        "The second approval must come from a different reviewer.",
                    ));
                }
                actor.require_step_up(now)?;
                assessment::publish(
                    &mut tx,
                    id,
                    &actor.audit_actor(),
                    Some(first),
                    Some(actor.id()),
                    None,
                    note.as_deref(),
                    now,
                )
                .await?;
                record(
                    &mut tx,
                    &actor,
                    now,
                    Rec::new("assessment.approve_second", "assessment")
                        .id(id.0)
                        .entity(row.entity_id)
                        .reason(note)
                        .before(base)
                        .after(json!({ "status": "published", "first_approved_by": first }))
                        .audited_by_callee(),
                )
                .await?;
                true
            }
        }
    } else {
        if tier == 4 {
            actor.require_step_up(now)?;
        }
        if row.override_tier.is_some()
            && reviewers >= 2
            && review::override_setter(&mut tx, id).await? == Some(actor.id())
        {
            return Err(second_reviewer_required(
                "You set this override; another reviewer must approve it.",
            ));
        }
        assessment::publish(
            &mut tx,
            id,
            &actor.audit_actor(),
            Some(actor.id()),
            None,
            None,
            note.as_deref(),
            now,
        )
        .await?;
        record(
            &mut tx,
            &actor,
            now,
            Rec::new("assessment.approve", "assessment")
                .id(id.0)
                .entity(row.entity_id)
                .reason(note)
                .before(base)
                .after(json!({ "status": "published" }))
                .audited_by_callee(),
        )
        .await?;
        true
    };
    if published {
        rescore_neighbours(&mut tx, &row).await?;
    }
    bb_db::commit(tx).await?;
    respond(&st, id, StatusCode::OK).await
}

/// `POST /assessments/{id}/mark-reviewed`
pub async fn mark_reviewed(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::Publish)?;
    let id: AssessmentId = parse_id(&id, "assessment")?;
    let input: NoteBody = read_json(&body)?;
    let now = st.now();
    let mut tx = st.begin().await?;
    let row = locked(&mut tx, id, &headers).await?;
    if row.status != AssessmentStatus::Published || row.reviewed_by.is_some() {
        return Err(conflict(
            "not_unreviewed",
            "Only a published, unreviewed result can be marked reviewed.",
        ));
    }
    let blocking = blocking_reasons(&row.rule_trace);
    if !blocking.is_empty() {
        return Err(
            ApiError::conflict("This result has review reasons that need a full review.")
                .with_extra(json!({ "code": "blocking_review_reasons", "reasons": blocking })),
        );
    }
    if review::decisive_claims_unapproved(&mut tx, id).await? > 0 {
        return Err(conflict(
            "decisive_claims_pending",
            "Every decisive claim must be approved first.",
        ));
    }
    if row.effective_tier() == 4 {
        actor.require_step_up(now)?;
    }
    if !review::mark_reviewed(&mut tx, id, actor.id()).await? {
        return Err(conflict(
            "not_unreviewed",
            "Somebody else reviewed this result first.",
        ));
    }
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("assessment.mark_reviewed", "assessment")
            .review_action_name("marked_reviewed")
            .id(id.0)
            .entity(row.entity_id)
            .reason(clean(input.note.as_deref()))
            .after(json!({ "tier": row.effective_tier(), "reviewed": true })),
    )
    .await?;
    if row.effective_tier() >= 3 {
        rescore_neighbours(&mut tx, &row).await?;
    }
    bb_db::notify(
        &mut tx,
        channels::PUBLIC_INVALIDATE,
        &row.entity_id.to_string(),
    )
    .await?;
    bb_db::commit(tx).await?;
    respond(&st, id, StatusCode::OK).await
}

/// `POST /assessments/{id}/send-back`
pub async fn send_back(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::Publish)?;
    let id: AssessmentId = parse_id(&id, "assessment")?;
    let input: NoteBody = read_json(&body)?;
    let note = required_text("note", input.note.as_deref(), 1)?;
    let now = st.now();
    let mut tx = st.begin().await?;
    let row = locked(&mut tx, id, &headers).await?;
    if row.status != AssessmentStatus::InReview || row.reviewed_by.is_none() {
        return Err(conflict(
            "no_first_approval",
            "This assessment has no first approval to send back.",
        ));
    }
    review::clear_approvals(&mut tx, id).await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("assessment.send_back", "assessment")
            .id(id.0)
            .entity(row.entity_id)
            .reason(Some(note))
            .before(json!({ "first_approved_by": row.reviewed_by })),
    )
    .await?;
    bb_db::commit(tx).await?;
    respond(&st, id, StatusCode::OK).await
}

/// `POST /assessments/{id}/withdraw`
pub async fn withdraw(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::Unpublish)?;
    let id: AssessmentId = parse_id(&id, "assessment")?;
    let input: ReasonBody = read_json(&body)?;
    let reason = required_text("reason", input.reason.as_deref(), 5)?;
    let now = st.now();
    let mut tx = st.begin().await?;
    let row = locked(&mut tx, id, &headers).await?;
    if !matches!(
        row.status,
        AssessmentStatus::Draft
            | AssessmentStatus::InReview
            | AssessmentStatus::Published
            | AssessmentStatus::Disputed
    ) {
        return Err(conflict(
            "not_open",
            "This assessment is already superseded or withdrawn.",
        ));
    }
    assessment::withdraw(&mut tx, id, &actor.audit_actor(), &reason, now).await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("assessment.withdraw", "assessment")
            .id(id.0)
            .entity(row.entity_id)
            .reason(Some(reason))
            .before(json!({ "status": row.status.as_str(), "tier": row.effective_tier() }))
            .after(json!({ "status": "withdrawn" }))
            .audited_by_callee(),
    )
    .await?;
    bb_db::commit(tx).await?;
    respond(&st, id, StatusCode::OK).await
}

/// `POST /assessments/{id}/republish` (admin): a withdrawn assessment is
/// copied into a new row and published.
// DEVIATION: `assessment::publish` only accepts `draft` and `in_review`
// rows, so republishing creates a successor instead of reviving the
// withdrawn row; the history then shows withdrawal and republication.
pub async fn republish(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::Republish)?;
    let id: AssessmentId = parse_id(&id, "assessment")?;
    let input: ReasonBody = read_json(&body)?;
    let reason = required_text("reason", input.reason.as_deref(), 5)?;
    let now = st.now();
    let mut tx = st.begin().await?;
    let row = locked(&mut tx, id, &headers).await?;
    if row.status != AssessmentStatus::Withdrawn {
        return Err(conflict(
            "not_withdrawn",
            "Only a withdrawn assessment can be republished.",
        ));
    }
    if row.effective_tier() == 4 {
        actor.require_step_up(now)?;
    }
    if !review::assessment_is_newest(&mut tx, id, row.entity_id).await? {
        return Err(conflict(
            "newer_assessment",
            "A newer assessment exists for this entity.",
        ));
    }
    let override_reason = review::override_reason(&mut tx, id).await?;
    let new_id = AssessmentId::new();
    review::clone_for_review(
        &mut tx,
        id,
        new_id,
        row.override_tier,
        override_reason.as_deref(),
    )
    .await?;
    assessment::publish(
        &mut tx,
        new_id,
        &actor.audit_actor(),
        Some(actor.id()),
        None,
        Some(ChangeCause::ReviewDecision),
        Some(&reason),
        now,
    )
    .await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("assessment.republish", "assessment")
            .id(new_id.0)
            .entity(row.entity_id)
            .reason(Some(reason))
            .before(json!({ "withdrawn_assessment_id": id }))
            .after(json!({ "status": "published", "tier": row.effective_tier() }))
            .audited_by_callee(),
    )
    .await?;
    bb_db::commit(tx).await?;
    respond(&st, new_id, StatusCode::OK).await
}

/// `POST /assessments/{id}/hold`: sets or clears `publish_hold` on a
/// published row (it leaves the public site without a withdrawal).
pub async fn hold(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::Unpublish)?;
    let id: AssessmentId = parse_id(&id, "assessment")?;
    let input: HoldBody = read_json(&body)?;
    let hold = input
        .hold
        .ok_or_else(|| invalid("hold", "required", "Send hold: true or false."))?;
    let reason = required_text("reason", input.reason.as_deref(), 5)?;
    let now = st.now();
    let mut tx = st.begin().await?;
    let row = locked(&mut tx, id, &headers).await?;
    if row.status != AssessmentStatus::Published {
        return Err(conflict(
            "not_published",
            "Only a published assessment can be held.",
        ));
    }
    if row.publish_hold == hold {
        return Err(conflict("unchanged", "The hold is already in this state."));
    }
    assessment::set_publish_hold(&mut tx, id, &actor.audit_actor(), hold, now).await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("assessment.publish_hold", "assessment")
            .id(id.0)
            .entity(row.entity_id)
            .reason(Some(reason))
            .before(json!({ "hold": row.publish_hold }))
            .after(json!({ "hold": hold }))
            .audited_by_callee(),
    )
    .await?;
    bb_db::commit(tx).await?;
    respond(&st, id, StatusCode::OK).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_trace_shapes() {
        assert!(rule_fired(&json!({ "rules": ["HR-30"] }), "HR-30"));
        assert!(rule_fired(
            &json!({ "rules": [{ "id": "HR-40", "fired": true }] }),
            "HR-40"
        ));
        assert!(!rule_fired(
            &json!({ "rules": [{ "id": "HR-40", "fired": false }] }),
            "HR-40"
        ));
        assert!(rule_fired(
            &json!({ "hard_rules": { "HR-30": { "fired": true } } }),
            "HR-30"
        ));
        assert!(!rule_fired(&json!({}), "HR-30"));
    }

    #[test]
    fn upward_overrides_need_hard_rules() {
        let none = json!({ "rules": [] });
        let hr40 = json!({ "rules": [{ "id": "HR-40", "fired": true }] });
        let hr30 = json!({ "rules": ["HR-30"] });
        assert!(override_allowed(&none, 3, 1));
        assert!(!override_allowed(&none, 2, 3));
        assert!(override_allowed(&hr40, 2, 3));
        assert!(!override_allowed(&hr40, 2, 4));
        assert!(override_allowed(&hr30, 2, 4));
        assert!(override_allowed(&none, 0, 2));
    }

    #[test]
    fn tier_gate_is_not_blocking() {
        let t = json!({ "review_reasons": ["tier_requires_review", "low_confidence"] });
        assert_eq!(blocking_reasons(&t), vec!["low_confidence"]);
        assert!(blocking_reasons(&json!({})).is_empty());
    }
}
