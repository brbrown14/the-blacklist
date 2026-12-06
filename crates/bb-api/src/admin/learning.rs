//! Spot checks (R-15) and model-update approvals (R-16).
//!
//! The API does not depend on the analysis crate: activation goes through
//! `bb_db::repo::models`, and the re-extraction that follows a promotion is
//! a job the worker runs.

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::{Extension, Json};
use bb_core::enums::ModelStatus;
use bb_core::ids::{ClaimId, SpotCheckId};
use bb_core::jobs::{kind, priority, queue as queues};
use bb_db::queue;
use bb_db::repo::models::{self, ModelVersion};
use bb_db::repo::review;
use serde::Deserialize;
use serde_json::{json, Value};

use super::ctx::{
    check_etag, clean, conflict, invalid, json_with_etag, page_body, parse_id, read_json, record,
    required_text, Params, Rec,
};
use super::AdminState;
use crate::auth::{Actor, Permission};
use crate::error::{ApiError, ApiResult};

/// The answers a spot-check stream accepts.
#[must_use]
pub fn answers_for(stream: &str) -> &'static [&'static str] {
    match stream {
        "random_t0" => &["agree", "higher"],
        "random_t2" => &["agree", "too_high", "too_low"],
        "hard_negative" | "consistency_recheck" => &["agree", "disagree"],
        "teacher_disagreement" => &["a", "b", "neither"],
        _ => &[],
    }
}

/// `GET /spot-checks?pending=true`
pub async fn spot_checks(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let p = Params(q);
    let (limit, offset) = p.page()?;
    let pending = p.bool("pending")?;
    let expire_days = i32::try_from(st.app.cfg.review.spot_checks.expire_days).unwrap_or(14);
    let mut conn = st.conn().await?;
    let mut items =
        review::spot_checks_json(&mut conn, pending, expire_days, limit + 1, offset).await?;
    for item in &mut items {
        let options = item
            .get("stream")
            .and_then(Value::as_str)
            .map(answers_for)
            .unwrap_or_default();
        if let Some(obj) = item.as_object_mut() {
            obj.insert("answers".into(), json!(options));
        }
    }
    Ok(Json(page_body(items, limit, offset)))
}

#[derive(Debug, Default, Deserialize)]
struct AnswerBody {
    answer: Option<String>,
    claim_id: Option<String>,
    note: Option<String>,
}

/// `POST /spot-checks/{id}/answer`
// DEVIATION: an optional `claim_id` is validated and stored with the answer
// but does not change the claim; the reviewer approves it through
// `POST /claims/{id}/review`, which keeps one `review_action` per call.
pub async fn answer(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::ReviewClaim)?;
    let id: SpotCheckId = parse_id(&id, "spot check")?;
    let input: AnswerBody = read_json(&body)?;
    let note = clean(input.note.as_deref());
    let claim_id: Option<ClaimId> = match clean(input.claim_id.as_deref()) {
        None => None,
        Some(c) => Some(
            c.parse()
                .map_err(|_| invalid("claim_id", "invalid", "This is not a claim ID."))?,
        ),
    };
    let now = st.now();
    let mut tx = st.begin().await?;
    let row = review::spot_check_lock(&mut tx, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No spot check has this ID."))?;
    check_etag(&headers, &row.etag)?;
    if row.answered {
        return Err(conflict(
            "already_answered",
            "This spot check has already been answered.",
        ));
    }
    if row.expired {
        return Err(conflict("expired", "This spot check has expired."));
    }
    let allowed = answers_for(&row.stream);
    let answer = input
        .answer
        .as_deref()
        .map(str::trim)
        .and_then(|a| allowed.iter().copied().find(|x| *x == a))
        .ok_or_else(|| {
            invalid(
                "answer",
                "invalid",
                &format!("Use one of: {}.", allowed.join(", ")),
            )
        })?;
    if let Some(c) = claim_id {
        if review::claim_json(&mut tx, c).await?.is_none() {
            return Err(invalid("claim_id", "unknown", "No claim has this ID."));
        }
    }
    let stored = json!({ "answer": answer, "claim_id": claim_id, "note": note });
    let mut rec = Rec::new("spot_check.answer", "spot_check")
        .id(id.0)
        .reason(note)
        .after(json!({ "stream": row.stream, "answer": answer, "claim_id": claim_id }));
    if let Some(e) = row.entity_id {
        rec = rec.entity(e);
    }
    let action = record(&mut tx, &actor, now, rec).await?;
    review::answer_spot_check(&mut tx, id, &stored, action, now).await?;
    bb_db::commit(tx).await?;
    Ok(Json(
        json!({ "id": id, "answer": answer, "answered_at": bb_core::time::rfc3339(now) }),
    ))
}

fn model_summary(m: &ModelVersion) -> Value {
    json!({
        "id": m.id,
        "version": m.version,
        "stage": m.role.as_str(),
        "status": m.status.as_str(),
        // The promotion gate stores its report under `metrics.gate`.
        "gate_mode": m.metrics.get("gate").and_then(|g| g.get("gate_mode")),
        "provisional": m.metrics.get("gate").and_then(|g| g.get("gate_mode")).and_then(|v| v.as_str()).map(|s| s == "provisional"),
        "teacher_version": m.teacher_version,
        "created_at": bb_core::time::rfc3339(m.created_at),
        "promoted_at": m.promoted_at.map(bb_core::time::rfc3339),
        "retired_at": m.retired_at.map(bb_core::time::rfc3339),
        "approved_by": m.approved_by,
    })
}

/// `GET /models?status=`
pub async fn models(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let status = Params(q).parse::<ModelStatus>("status")?;
    let mut conn = st.conn().await?;
    let rows = models::list(&mut conn, None, status, 200).await?;
    Ok(Json(
        json!({ "items": rows.iter().map(model_summary).collect::<Vec<_>>(), "next_cursor": null }),
    ))
}

/// `GET /models/{version}`: the gate report as the evaluator stored it in
/// `model_version.metrics`.
pub async fn model(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(version): Path<String>,
) -> ApiResult<Response> {
    actor.require(Permission::View)?;
    model_response(&st, &version).await
}

async fn model_response(st: &AdminState, version: &str) -> ApiResult<Response> {
    let mut conn = st.conn().await?;
    let m = models::get_by_version(&mut conn, version)
        .await?
        .ok_or_else(|| ApiError::not_found("No model has this version."))?;
    let etag = review::model_etag(&mut conn, version).await?;
    let active = models::active_for(&mut conn, m.role).await?;
    let mut body = model_summary(&m);
    if let Some(obj) = body.as_object_mut() {
        obj.insert("metrics".into(), m.metrics.clone());
        obj.insert(
            "gate".into(),
            m.metrics.get("gate").cloned().unwrap_or(Value::Null),
        );
        obj.insert(
            "tier_changes".into(),
            m.metrics
                .get("tier_changes")
                .cloned()
                .unwrap_or_else(|| json!([])),
        );
        obj.insert(
            "reviewed_disagreements".into(),
            m.metrics
                .get("reviewed_disagreements")
                .cloned()
                .unwrap_or_else(|| json!({ "count": 0, "examples": [] })),
        );
        obj.insert("data_manifest".into(), m.data_manifest.clone());
        obj.insert(
            "active".into(),
            active.as_ref().map_or(
                Value::Null,
                |a| json!({ "version": a.version, "metrics": a.metrics }),
            ),
        );
        obj.insert("etag".into(), json!(etag));
    }
    Ok(json_with_etag(StatusCode::OK, body))
}

#[derive(Debug, Default, Deserialize)]
struct NoteBody {
    note: Option<String>,
}

/// `POST /models/{version}/approve` (admin, step-up)
pub async fn approve_model(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(version): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::ApproveModel)?;
    let input: NoteBody = read_json(&body)?;
    let now = st.now();
    actor.require_step_up(now)?;
    let mut tx = st.begin().await?;
    let (id, status, etag) = review::model_lock(&mut tx, &version)
        .await?
        .ok_or_else(|| ApiError::not_found("No model has this version."))?;
    check_etag(&headers, &etag)?;
    if status != ModelStatus::AwaitingApproval.as_str() {
        return Err(conflict(
            "not_awaiting_approval",
            "Only a model that is awaiting approval can be approved.",
        ));
    }
    let previous = models::activate(&mut tx, &version, Some(actor.id())).await?;
    let job = queue::enqueue_singleton(
        &mut tx,
        queues::MAINT,
        kind::MAINT_REEXTRACT_PLAN,
        json!({ "v": 1, "args": { "model_version": version } }),
        priority::VERSION_CHANGE,
    )
    .await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("model.approve", "model_version")
            .id(id)
            .reason(clean(input.note.as_deref()))
            .before(json!({ "status": status }))
            .after(json!({ "status": "active", "version": version, "retired": previous, "reextract_job_id": job })),
    )
    .await?;
    bb_db::commit(tx).await?;
    model_response(&st, &version).await
}

/// `POST /models/{version}/reject` (admin, step-up)
pub async fn reject_model(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(version): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::ApproveModel)?;
    let input: NoteBody = read_json(&body)?;
    let note = required_text("note", input.note.as_deref(), 1)?;
    let now = st.now();
    actor.require_step_up(now)?;
    let mut tx = st.begin().await?;
    let (id, status, etag) = review::model_lock(&mut tx, &version)
        .await?
        .ok_or_else(|| ApiError::not_found("No model has this version."))?;
    check_etag(&headers, &etag)?;
    if status != ModelStatus::AwaitingApproval.as_str() {
        return Err(conflict(
            "not_awaiting_approval",
            "Only a model that is awaiting approval can be rejected.",
        ));
    }
    if !models::set_status(&mut tx, &version, ModelStatus::Rejected, Some(actor.id())).await? {
        return Err(conflict(
            "not_awaiting_approval",
            "The model changed state; reload.",
        ));
    }
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("model.reject", "model_version")
            .id(id)
            .reason(Some(note))
            .before(json!({ "status": status }))
            .after(json!({ "status": "rejected", "version": version })),
    )
    .await?;
    bb_db::commit(tx).await?;
    model_response(&st, &version).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_per_stream() {
        assert_eq!(answers_for("random_t0"), &["agree", "higher"]);
        assert!(answers_for("teacher_disagreement").contains(&"neither"));
        assert!(answers_for("hard_negative").contains(&"disagree"));
        assert!(answers_for("made_up").is_empty());
    }
}
