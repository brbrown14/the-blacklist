//! Disputes (state machine, contact reveal) and tips (triage).
//!
//! Contact addresses never appear in lists, details, logs or audit
//! payloads. The one way to see one is `reveal-contact`, which needs a
//! fresh login and leaves an audit row.

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::{Extension, Json};
use bb_core::enums::{DisputeStatus, TipStatus};
use bb_core::ids::{DisputeId, EntityId, TipId};
use bb_core::jobs::{CrawlFetch, FetchRef};
use bb_db::channels;
use bb_db::queue::{self, EnqueueOpts};
use bb_db::repo::dispute::{self, Transition};
use bb_db::repo::entity;
use serde::Deserialize;
use serde_json::{json, Value};
use url::Url;

use super::ctx::{
    check_etag, clean, conflict, invalid, json_with_etag, page_body, parse_id, read_json, record,
    required_text, Params, Rec,
};
use super::AdminState;
use crate::auth::{Actor, Permission};
use crate::contact::ContactKey;
use crate::error::{ApiError, ApiResult};

/// Priority of a fetch a reviewer accepted from a tip.
const TIP_FETCH_PRIORITY: i16 = 70;
/// Connector that fetches an arbitrary URL.
const TIP_CONNECTOR: &str = "generic_html";
/// Hosts that are never fetched (terms of service; `02` source policy).
const BLOCKED_HOSTS: &[&str] = &[
    "x.com",
    "twitter.com",
    "instagram.com",
    "facebook.com",
    "fb.com",
    "rateyourmusic.com",
];

/// Whether the dispute state machine has the edge `from → to`.
#[must_use]
pub fn transition_allowed(from: DisputeStatus, to: DisputeStatus) -> bool {
    use DisputeStatus as S;
    matches!(
        (from, to),
        (S::Open, S::Investigating | S::Rejected)
            | (
                S::Investigating,
                S::Upheld | S::PartiallyUpheld | S::Rejected
            )
            | (S::Upheld | S::PartiallyUpheld | S::Rejected, S::Closed)
    )
}

/// Whether a status is a resolution (needs a written resolution).
#[must_use]
pub fn is_resolution(s: DisputeStatus) -> bool {
    matches!(
        s,
        DisputeStatus::Upheld | DisputeStatus::PartiallyUpheld | DisputeStatus::Rejected
    )
}

/// The host of a tip URL when it may be fetched: http(s), and not one of
/// the blocked platforms or their subdomains.
#[must_use]
pub fn fetchable(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    !BLOCKED_HOSTS
        .iter()
        .any(|b| host == *b || host.ends_with(&format!(".{b}")))
}

/// `GET /disputes?status=&overdue=`
pub async fn list(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let p = Params(q);
    let (limit, offset) = p.page()?;
    let mut statuses: Vec<DisputeStatus> = Vec::new();
    for part in p
        .get("status")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        statuses.push(
            part.parse()
                .map_err(|_| invalid("status", "invalid", "Unknown dispute status."))?,
        );
    }
    let mut conn = st.conn().await?;
    let items = dispute::list_json(
        &mut conn,
        &statuses,
        p.bool("overdue")?,
        st.now(),
        limit + 1,
        offset,
    )
    .await?;
    Ok(Json(page_body(items, limit, offset)))
}

/// `GET /disputes/{id}`
pub async fn detail(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    actor.require(Permission::View)?;
    let id: DisputeId = parse_id(&id, "dispute")?;
    let mut conn = st.conn().await?;
    let body = dispute::detail_json(&mut conn, id, st.now())
        .await?
        .ok_or_else(|| ApiError::not_found("No dispute has this ID."))?;
    Ok(json_with_etag(StatusCode::OK, body))
}

#[derive(Debug, Default, Deserialize)]
struct ReasonBody {
    reason: Option<String>,
}

/// `POST /disputes/{id}/reveal-contact`
pub async fn reveal_contact(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::RevealContact)?;
    let id: DisputeId = parse_id(&id, "dispute")?;
    let input: ReasonBody = read_json(&body)?;
    let reason = required_text("reason", input.reason.as_deref(), 5)?;
    let now = st.now();
    actor.require_step_up(now)?;
    let mut tx = st.begin().await?;
    let row = dispute::lock(&mut tx, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No dispute has this ID."))?;
    if !actor.is_admin() && row.handled_by != Some(actor.id()) {
        return Err(ApiError::forbidden(
            "Reviewers can reveal the contact only of disputes they are handling.",
        )
        .with_extra(json!({ "code": "not_handler" })));
    }
    let Some(blob) = dispute::contact_ciphertext(&mut tx, id).await? else {
        return Err(conflict(
            "no_contact",
            "This dispute has no contact address (none given, or already purged).",
        ));
    };
    let email = ContactKey::from_secret(&st.app.cfg.secrets.contact_enc_key)
        .decrypt(&blob)
        .map_err(|e| {
            tracing::error!(dispute = %id, error = %e, "contact decryption failed");
            ApiError::internal("the contact address could not be decrypted")
        })?;
    // The audit row says who looked and why, never the address.
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("dispute.reveal_contact", "dispute")
            .id(id.0)
            .entity(row.entity_id)
            .reason(Some(reason)),
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(Json(json!({ "email": email })))
}

#[derive(Debug, Default, Deserialize)]
struct TransitionBody {
    to: Option<String>,
    resolution: Option<String>,
    resolution_public: Option<String>,
    reply_sent: Option<bool>,
}

/// `POST /disputes/{id}/transition`
pub async fn transition(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::ResolveDispute)?;
    let id: DisputeId = parse_id(&id, "dispute")?;
    let input: TransitionBody = read_json(&body)?;
    let to: DisputeStatus = input
        .to
        .as_deref()
        .and_then(|t| t.parse().ok())
        .ok_or_else(|| invalid("to", "invalid", "Unknown dispute status."))?;
    let reply_sent = input.reply_sent.unwrap_or(false);
    let now = st.now();
    let mut tx = st.begin().await?;
    let row = dispute::lock(&mut tx, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No dispute has this ID."))?;
    check_etag(&headers, &row.etag)?;
    if !transition_allowed(row.status, to) {
        return Err(invalid(
            "to",
            "not_allowed",
            &format!(
                "A dispute cannot go from {} to {}.",
                row.status.as_str(),
                to.as_str()
            ),
        ));
    }
    let resolution = if is_resolution(to) {
        Some(required_text(
            "resolution",
            input.resolution.as_deref(),
            10,
        )?)
    } else {
        None
    };
    if matches!(to, DisputeStatus::Upheld | DisputeStatus::PartiallyUpheld)
        && dispute::linked_action_count(&mut tx, id, row.entity_id, row.created_at).await? == 0
    {
        return Err(invalid(
            "to",
            "no_linked_action",
            "An upheld dispute needs the correcting action first (reject or reclassify a claim, override or withdraw the assessment, undo a merge).",
        ));
    }
    if to == DisputeStatus::Closed && row.has_contact && !reply_sent {
        return Err(invalid(
            "reply_sent",
            "required",
            "Confirm that the reply was sent before closing.",
        ));
    }
    let t = Transition {
        to,
        resolution: resolution.clone(),
        resolution_public: clean(input.resolution_public.as_deref()),
        handled_by: (to == DisputeStatus::Investigating || row.handled_by.is_none())
            .then(|| actor.id()),
        resolved_by: is_resolution(to).then(|| actor.id()),
        reply_sent,
        now,
    };
    dispute::apply_transition(&mut tx, id, &t).await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("dispute.transition", "dispute")
            .id(id.0)
            .entity(row.entity_id)
            .reason(resolution)
            .before(json!({ "status": row.status.as_str() }))
            .after(json!({ "status": to.as_str(), "reply_sent": reply_sent })),
    )
    .await?;
    bb_db::notify(
        &mut tx,
        channels::PUBLIC_INVALIDATE,
        &row.entity_id.to_string(),
    )
    .await?;
    bb_db::commit(tx).await?;
    let mut conn = st.conn().await?;
    let body = dispute::detail_json(&mut conn, id, now)
        .await?
        .ok_or_else(|| ApiError::not_found("No dispute has this ID."))?;
    Ok(json_with_etag(StatusCode::OK, body))
}

/// `GET /tips?status=new`
pub async fn tips(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let p = Params(q);
    let (limit, offset) = p.page()?;
    let status = match p.get("status") {
        None => Some(TipStatus::New),
        Some("all") => None,
        Some(_) => p.parse::<TipStatus>("status")?,
    };
    let mut conn = st.conn().await?;
    let items = dispute::tips_json(&mut conn, status, limit + 1, offset).await?;
    Ok(Json(page_body(items, limit, offset)))
}

#[derive(Debug, Default, Deserialize)]
struct TriageBody {
    decision: Option<String>,
    entity_id: Option<String>,
    note: Option<String>,
}

/// `POST /tips/{id}/triage`
pub async fn triage(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::TriageTip)?;
    let id: TipId = parse_id(&id, "tip")?;
    let input: TriageBody = read_json(&body)?;
    let note = clean(input.note.as_deref());
    let now = st.now();
    let mut tx = st.begin().await?;
    let row = dispute::tip_lock(&mut tx, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No tip has this ID."))?;
    check_etag(&headers, &row.etag)?;
    if row.status != TipStatus::New {
        return Err(conflict(
            "already_triaged",
            "This tip has already been triaged.",
        ));
    }
    let out = match input.decision.as_deref() {
        Some("accept") => {
            let entity_id: EntityId = match clean(input.entity_id.as_deref()) {
                Some(e) => e
                    .parse()
                    .map_err(|_| invalid("entity_id", "invalid", "This is not an entity ID."))?,
                None => row.entity_id.ok_or_else(|| {
                    invalid(
                        "entity_id",
                        "required",
                        "Say which entity the tip is about.",
                    )
                })?,
            };
            let ent = entity::get(&mut tx, entity_id)
                .await?
                .ok_or_else(|| invalid("entity_id", "unknown", "No entity has this ID."))?;
            let url = row
                .url
                .as_deref()
                .and_then(|u| Url::parse(u.trim()).ok())
                .ok_or_else(|| conflict("no_url", "This tip has no usable URL to fetch."))?;
            if !fetchable(&url) {
                return Err(conflict(
                    "blocked_source",
                    "This site is not fetched. Upload a document by hand if the evidence matters.",
                ));
            }
            let payload = CrawlFetch {
                v: 1,
                connector: TIP_CONNECTOR.to_owned(),
                fetch_ref: FetchRef {
                    kind: ent.kind,
                    external_id: None,
                    url: Some(url),
                    hint: None,
                },
                entity_id: Some(entity_id),
            };
            let job = queue::enqueue(&mut tx, &payload, EnqueueOpts::priority(TIP_FETCH_PRIORITY))
                .await?;
            dispute::tip_set_triaged(&mut tx, id, entity_id, actor.id()).await?;
            record(
                &mut tx,
                &actor,
                now,
                Rec::new("tip.accept", "tip")
                    .id(id.0)
                    .entity(entity_id)
                    .reason(note)
                    .after(json!({ "decision": "accept", "job_id": job })),
            )
            .await?;
            json!({ "status": "triaged", "job_id": job })
        }
        Some("discard") => {
            dispute::tips_discard(&mut tx, &[id], actor.id()).await?;
            record(
                &mut tx,
                &actor,
                now,
                Rec::new("tip.discard", "tip")
                    .id(id.0)
                    .reason(note)
                    .after(json!({ "decision": "discard" })),
            )
            .await?;
            json!({ "status": "discarded" })
        }
        _ => return Err(invalid("decision", "invalid", "Use accept or discard.")),
    };
    bb_db::commit(tx).await?;
    Ok(Json(out))
}

#[derive(Debug, Default, Deserialize)]
struct BulkBody {
    ids: Option<Vec<String>>,
    note: Option<String>,
}

/// `POST /tips/bulk-discard`
pub async fn bulk_discard(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::TriageTip)?;
    let input: BulkBody = read_json(&body)?;
    let note = required_text("note", input.note.as_deref(), 1)?;
    let raw = input.ids.unwrap_or_default();
    if raw.is_empty() || raw.len() > 200 {
        return Err(invalid("ids", "length", "Send between 1 and 200 tip IDs."));
    }
    let mut ids: Vec<TipId> = Vec::with_capacity(raw.len());
    for r in &raw {
        ids.push(
            r.parse()
                .map_err(|_| invalid("ids", "invalid", "One of the IDs is not a tip ID."))?,
        );
    }
    let now = st.now();
    let mut tx = st.begin().await?;
    let discarded = dispute::tips_discard(&mut tx, &ids, actor.id()).await?;
    if discarded.is_empty() {
        return Err(conflict(
            "nothing_to_discard",
            "None of these tips is waiting for triage.",
        ));
    }
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("tip.bulk_discard", "tip")
            .reason(Some(note))
            .after(json!({ "decision": "discard", "tip_ids": discarded })),
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(Json(json!({ "discarded": discarded.len() })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use DisputeStatus as S;

    #[test]
    fn state_machine_edges() {
        assert!(transition_allowed(S::Open, S::Investigating));
        assert!(transition_allowed(S::Open, S::Rejected));
        assert!(transition_allowed(S::Investigating, S::PartiallyUpheld));
        assert!(transition_allowed(S::Upheld, S::Closed));
        assert!(!transition_allowed(S::Open, S::Upheld));
        assert!(!transition_allowed(S::Open, S::Closed));
        assert!(!transition_allowed(S::Closed, S::Open));
        assert!(!transition_allowed(S::Rejected, S::Investigating));
        for s in DisputeStatus::ALL {
            assert!(!transition_allowed(*s, *s));
        }
    }

    #[test]
    fn blocked_platforms_are_not_fetched() {
        let ok = |u: &str| Url::parse(u).is_ok_and(|u| fetchable(&u));
        assert!(ok("https://example.org/interview"));
        assert!(!ok("https://x.com/someone/status/1"));
        assert!(!ok("https://www.facebook.com/page"));
        assert!(!ok("ftp://example.org/file"));
        assert!(ok("https://notx.com/"));
    }
}
