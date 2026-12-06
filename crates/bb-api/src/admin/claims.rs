//! Claim review: approve, reject, reclassify, add by hand, flag a
//! translation, bulk reject per document (`queues-and-workflows.md`,
//! "Claims").
//!
//! Every decision writes `reason_code` into `review_action.after` (the
//! learning loop reads it from there) and enqueues `assessment.score` for
//! the subject entity on the same transaction.

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::{Extension, Json};
use bb_core::enums::{ClaimPolarity, ClaimType, DatePrecision, EffectiveSource, ReviewStatus};
use bb_core::ids::{ChunkId, ClaimId, DocId, EntityId};
use bb_core::jobs::priority;
use bb_db::repo::review::{self, ClaimRow, NewHumanClaim};
use bb_db::Conn;
use serde::Deserialize;
use serde_json::{json, Value};
use time::OffsetDateTime;

use super::ctx::{
    check_etag, clean, conflict, invalid, json_with_etag, page_body, parse_date, parse_id,
    read_json, record, required_text, Params, Rec,
};
use super::{enqueue_rescore, AdminState};
use crate::auth::{Actor, Permission};
use crate::error::{ApiError, ApiResult};

/// Reject reasons (`queues-and-workflows.md`).
pub const REASON_CODES: &[&str] = &[
    "wrong_subject",
    "quote_out_of_context",
    "not_supported",
    "source_unreliable",
    "satire_or_fiction",
    "duplicate",
    "stale",
    "other",
];

/// Whether a reject reason needs a written note.
#[must_use]
pub fn note_required(reason_code: &str) -> bool {
    matches!(reason_code, "stale" | "other")
}

#[derive(Debug, Default, Deserialize)]
struct Corrected {
    claim_type: Option<String>,
    polarity: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ReviewBody {
    decision: Option<String>,
    reason_code: Option<String>,
    note: Option<String>,
    corrected: Option<Corrected>,
}

#[derive(Debug, Default, Deserialize)]
struct ReclassifyBody {
    claim_type: Option<String>,
    polarity: Option<String>,
    note: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct FlagBody {
    wrong: Option<bool>,
    note: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct BulkRejectBody {
    reason_code: Option<String>,
    note: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CreateBody {
    subject_entity_id: Option<String>,
    chunk_id: Option<String>,
    quote_start: Option<i64>,
    quote_end: Option<i64>,
    claim_type: Option<String>,
    polarity: Option<String>,
    event_date: Option<String>,
    event_precision: Option<String>,
    attributed_to: Option<String>,
    related_entity_id: Option<String>,
    note: Option<String>,
}

fn parse_type(field: &str, raw: Option<&str>) -> ApiResult<ClaimType> {
    raw.and_then(|r| r.parse::<ClaimType>().ok())
        .ok_or_else(|| invalid(field, "invalid", "Choose a claim type from the list."))
}

fn parse_polarity(field: &str, raw: Option<&str>) -> ApiResult<ClaimPolarity> {
    raw.and_then(|r| r.parse::<ClaimPolarity>().ok())
        .ok_or_else(|| invalid(field, "invalid", "Choose a polarity from the list."))
}

fn parse_reason_code(raw: Option<&str>) -> ApiResult<&'static str> {
    let raw = raw.map(str::trim).unwrap_or_default();
    REASON_CODES
        .iter()
        .copied()
        .find(|c| *c == raw)
        .ok_or_else(|| invalid("reason_code", "invalid", "Choose a reason from the list."))
}

/// Splits a chunk at a quote's byte offsets into `(before, quote, after)`.
/// `None` when the offsets are out of range or not on character boundaries.
#[must_use]
pub fn split_context(text: &str, start: usize, end: usize) -> Option<(&str, &str, &str)> {
    if start >= end {
        return None;
    }
    Some((text.get(..start)?, text.get(start..end)?, text.get(end..)?))
}

async fn locked(conn: &mut Conn, id: ClaimId, headers: &HeaderMap) -> ApiResult<ClaimRow> {
    let row = review::claim_lock(conn, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No claim has this ID."))?;
    check_etag(headers, &row.etag)?;
    Ok(row)
}

async fn claim_body(st: &AdminState, id: ClaimId) -> ApiResult<Value> {
    let mut conn = st.conn().await?;
    review::claim_json(&mut conn, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No claim has this ID."))
}

fn snapshot(row: &ClaimRow) -> Value {
    json!({ "claim_type": row.claim_type.as_str(), "polarity": row.polarity.as_str(), "review_status": row.review_status.as_str() })
}

/// `GET /claims/{id}`
pub async fn detail(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    actor.require(Permission::View)?;
    let id: ClaimId = parse_id(&id, "claim")?;
    let mut conn = st.conn().await?;
    let mut body = review::claim_json(&mut conn, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No claim has this ID."))?;
    let chunk_id = body
        .get("chunk_id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<ChunkId>().ok());
    let start = body
        .get("quote_start")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok());
    let end = body
        .get("quote_end")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok());
    let mut context = Value::Null;
    if let (Some(chunk_id), Some(start), Some(end)) = (chunk_id, start, end) {
        if let Some(chunk) = review::chunk_text(&mut conn, chunk_id).await? {
            if let Some((before, quote, after)) = split_context(&chunk.text, start, end) {
                context = json!({ "before": before, "quote": quote, "after": after, "heading_path": chunk.heading_path });
            }
        }
    }
    let history = review::actions_for_target(&mut conn, "claim", id.0, 50).await?;
    if let Some(obj) = body.as_object_mut() {
        obj.insert("context".into(), context);
        obj.insert("history".into(), Value::Array(history));
    }
    Ok(json_with_etag(StatusCode::OK, body))
}

/// `GET /claims/rejected-subject?days=30`: claims rejected as
/// `wrong_subject`, the input of the entity-resolution audit.
pub async fn rejected_subject(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let p = Params(q);
    let (limit, offset) = p.page()?;
    let days = p.parse::<i32>("days")?.unwrap_or(30).clamp(1, 365);
    let mut conn = st.conn().await?;
    let items =
        review::rejected_subject_claims(&mut conn, days, st.now(), limit + 1, offset).await?;
    Ok(Json(page_body(items, limit, offset)))
}

/// Rejects `row` and creates the reviewer-authored claim that replaces it.
async fn do_reclassify(
    conn: &mut Conn,
    actor: &Actor,
    row: &ClaimRow,
    claim_type: ClaimType,
    polarity: ClaimPolarity,
    note: Option<String>,
    now: OffsetDateTime,
) -> ApiResult<ClaimId> {
    if claim_type == row.claim_type && polarity == row.polarity {
        return Err(invalid(
            "claim_type",
            "unchanged",
            "The corrected type and polarity equal the current ones.",
        ));
    }
    let new_id = ClaimId::new();
    let key = review::human_dedup_key(
        row.subject_entity_id,
        claim_type,
        polarity,
        row.doc_id,
        &row.quote,
        row.quote_start,
    );
    review::set_claim_review(
        conn,
        row.id,
        ReviewStatus::Rejected,
        actor.id(),
        note.as_deref(),
        now,
    )
    .await?;
    review::clone_claim_as_human(
        conn,
        row.id,
        new_id,
        claim_type,
        polarity,
        actor.id(),
        now,
        note.as_deref(),
        &key,
    )
    .await?;
    review::pin_doc(conn, row.doc_id).await?;
    record(
        conn,
        actor,
        now,
        Rec::new("claim.reclassify", "claim")
            .id(row.id.0)
            .entity(row.subject_entity_id)
            .reason(note)
            .before(snapshot(row))
            .after(json!({
                "decision": "rejected",
                "reason_code": "reclassified",
                "new_claim_id": new_id,
                "claim_type": claim_type.as_str(),
                "polarity": polarity.as_str(),
            })),
    )
    .await?;
    enqueue_rescore(conn, row.subject_entity_id, "claim_review", priority::STAFF).await?;
    Ok(new_id)
}

/// `POST /claims/{id}/review`
pub async fn decide(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::ReviewClaim)?;
    let id: ClaimId = parse_id(&id, "claim")?;
    let input: ReviewBody = read_json(&body)?;
    let note = clean(input.note.as_deref());
    let now = st.now();
    let mut tx = st.begin().await?;
    let row = locked(&mut tx, id, &headers).await?;
    let changing = row.review_status != ReviewStatus::Pending;
    match input.decision.as_deref() {
        Some("approved") => {
            if let Some(c) = &input.corrected {
                let claim_type = parse_type("corrected.claim_type", c.claim_type.as_deref())?;
                let polarity = parse_polarity("corrected.polarity", c.polarity.as_deref())?;
                let new_id =
                    do_reclassify(&mut tx, &actor, &row, claim_type, polarity, note, now).await?;
                bb_db::commit(tx).await?;
                return Ok(json_with_etag(
                    StatusCode::CREATED,
                    claim_body(&st, new_id).await?,
                ));
            }
            if row.review_status == ReviewStatus::Approved {
                return Err(conflict("unchanged", "This claim is already approved."));
            }
            if changing && note.is_none() {
                return Err(invalid(
                    "note",
                    "required",
                    "Changing an earlier decision needs a note.",
                ));
            }
            review::set_claim_review(
                &mut tx,
                id,
                ReviewStatus::Approved,
                actor.id(),
                note.as_deref(),
                now,
            )
            .await?;
            // A claim the chain did not verify is not usable for scoring even
            // when approved; the reviewer's approval adopts it as their own.
            let mut adopted: Option<ClaimId> = None;
            if !row.usable_when_approved() {
                let new_id = ClaimId::new();
                let key = review::human_dedup_key(
                    row.subject_entity_id,
                    row.claim_type,
                    row.polarity,
                    row.doc_id,
                    &row.quote,
                    row.quote_start,
                );
                review::clone_claim_as_human(
                    &mut tx,
                    id,
                    new_id,
                    row.claim_type,
                    row.polarity,
                    actor.id(),
                    now,
                    note.as_deref(),
                    &key,
                )
                .await?;
                adopted = Some(new_id);
            }
            review::pin_doc(&mut tx, row.doc_id).await?;
            record(
                &mut tx,
                &actor,
                now,
                Rec::new("claim.approve", "claim")
                    .id(id.0)
                    .entity(row.subject_entity_id)
                    .reason(note)
                    .before(snapshot(&row))
                    .after(json!({ "decision": "approved", "reason_code": null, "adopted_claim_id": adopted })),
            )
            .await?;
        }
        Some("rejected") => {
            if input.corrected.is_some() {
                return Err(invalid(
                    "corrected",
                    "not_allowed",
                    "A correction goes with an approval.",
                ));
            }
            let code = parse_reason_code(input.reason_code.as_deref())?;
            if row.review_status == ReviewStatus::Rejected {
                return Err(conflict("unchanged", "This claim is already rejected."));
            }
            if note.is_none() && (changing || note_required(code)) {
                return Err(invalid("note", "required", "This decision needs a note."));
            }
            review::set_claim_review(
                &mut tx,
                id,
                ReviewStatus::Rejected,
                actor.id(),
                note.as_deref(),
                now,
            )
            .await?;
            record(
                &mut tx,
                &actor,
                now,
                Rec::new("claim.reject", "claim")
                    .id(id.0)
                    .entity(row.subject_entity_id)
                    .reason(note)
                    .before(snapshot(&row))
                    .after(json!({ "decision": "rejected", "reason_code": code })),
            )
            .await?;
        }
        _ => return Err(invalid("decision", "invalid", "Use approved or rejected.")),
    }
    enqueue_rescore(
        &mut tx,
        row.subject_entity_id,
        "claim_review",
        priority::STAFF,
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(json_with_etag(StatusCode::OK, claim_body(&st, id).await?))
}

/// `POST /claims/{id}/reclassify`
pub async fn reclassify(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::ReviewClaim)?;
    let id: ClaimId = parse_id(&id, "claim")?;
    let input: ReclassifyBody = read_json(&body)?;
    let claim_type = parse_type("claim_type", input.claim_type.as_deref())?;
    let polarity = parse_polarity("polarity", input.polarity.as_deref())?;
    let note = required_text("note", input.note.as_deref(), 1)?;
    let now = st.now();
    let mut tx = st.begin().await?;
    let row = locked(&mut tx, id, &headers).await?;
    let new_id =
        do_reclassify(&mut tx, &actor, &row, claim_type, polarity, Some(note), now).await?;
    bb_db::commit(tx).await?;
    Ok(json_with_etag(
        StatusCode::CREATED,
        claim_body(&st, new_id).await?,
    ))
}

/// `POST /claims/{id}/translation-flag`: `wrong: true` takes the machine
/// translation off the claim (the text is kept in the `review_action` row);
/// `wrong: false` puts it back.
pub async fn translation_flag(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::ReviewClaim)?;
    let id: ClaimId = parse_id(&id, "claim")?;
    let input: FlagBody = read_json(&body)?;
    let wrong = input
        .wrong
        .ok_or_else(|| invalid("wrong", "required", "Send wrong: true or false."))?;
    let now = st.now();
    let mut tx = st.begin().await?;
    let row = locked(&mut tx, id, &headers).await?;
    let (before, after) = if wrong {
        let Some(current) = row.translation.clone() else {
            return Err(conflict(
                "no_translation",
                "This claim shows no translation.",
            ));
        };
        review::set_claim_translation(&mut tx, id, None).await?;
        (json!({ "translation": current }), json!({ "wrong": true }))
    } else {
        if row.translation.is_some() {
            return Err(conflict(
                "not_flagged",
                "The translation of this claim is not flagged.",
            ));
        }
        let Some(previous) = review::last_flagged_translation(&mut tx, id).await? else {
            return Err(conflict(
                "not_flagged",
                "There is no flagged translation to restore.",
            ));
        };
        review::set_claim_translation(&mut tx, id, Some(&previous)).await?;
        (
            json!({ "translation": null }),
            json!({ "wrong": false, "restored": true }),
        )
    };
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("claim.translation_flag", "claim")
            .id(id.0)
            .entity(row.subject_entity_id)
            .reason(clean(input.note.as_deref()))
            .before(before)
            .after(after),
    )
    .await?;
    bb_db::notify(
        &mut tx,
        bb_db::channels::PUBLIC_INVALIDATE,
        &row.subject_entity_id.to_string(),
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(json_with_etag(StatusCode::OK, claim_body(&st, id).await?))
}

/// `POST /claims`: a claim the reviewer adds by selecting text in a chunk.
pub async fn create(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::ReviewClaim)?;
    let input: CreateBody = read_json(&body)?;
    let subject: EntityId = input
        .subject_entity_id
        .as_deref()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| {
            invalid(
                "subject_entity_id",
                "invalid",
                "Give the entity the claim is about.",
            )
        })?;
    let chunk_id: ChunkId = input
        .chunk_id
        .as_deref()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| invalid("chunk_id", "invalid", "Give the chunk."))?;
    let claim_type = parse_type("claim_type", input.claim_type.as_deref())?;
    let polarity = parse_polarity("polarity", input.polarity.as_deref())?;
    let note = required_text("note", input.note.as_deref(), 1)?;
    let related: Option<EntityId> =
        match clean(input.related_entity_id.as_deref()) {
            None => None,
            Some(r) => Some(r.parse().map_err(|_| {
                invalid("related_entity_id", "invalid", "This is not an entity ID.")
            })?),
        };
    let event_date = match clean(input.event_date.as_deref()) {
        None => None,
        Some(d) => Some(
            parse_date(&d).ok_or_else(|| invalid("event_date", "invalid", "Use YYYY-MM-DD."))?,
        ),
    };
    let event_precision = match (event_date, clean(input.event_precision.as_deref())) {
        (None, _) => DatePrecision::Unknown,
        (Some(_), None) => DatePrecision::Day,
        (Some(_), Some(p)) => p
            .parse::<DatePrecision>()
            .map_err(|_| invalid("event_precision", "invalid", "Use day, month or year."))?,
    };
    let now = st.now();
    let mut tx = st.begin().await?;
    bb_db::repo::entity::get(&mut tx, subject)
        .await?
        .ok_or_else(|| invalid("subject_entity_id", "unknown", "No entity has this ID."))?;
    let chunk = review::chunk_text(&mut tx, chunk_id)
        .await?
        .ok_or_else(|| invalid("chunk_id", "unknown", "No chunk has this ID."))?;
    let offsets = input
        .quote_start
        .zip(input.quote_end)
        .and_then(|(s, e)| Some((usize::try_from(s).ok()?, usize::try_from(e).ok()?)));
    let Some((start, end)) = offsets else {
        return Err(invalid(
            "quote_start",
            "invalid",
            "Give quote_start and quote_end as byte offsets.",
        ));
    };
    let Some((_, quote, _)) = split_context(&chunk.text, start, end) else {
        return Err(invalid(
            "quote_start",
            "boundary",
            "The offsets must lie inside the chunk, on character boundaries.",
        ));
    };
    if quote.trim().is_empty() {
        return Err(invalid("quote_start", "empty", "The selection is empty."));
    }
    let (effective_date, effective_precision, effective_source) = match event_date {
        Some(d) => (Some(d), event_precision, EffectiveSource::Event),
        None => match chunk.published_at {
            Some(p) => (
                Some(p.date()),
                DatePrecision::Day,
                EffectiveSource::Published,
            ),
            None => (
                Some(chunk.first_seen_at.date()),
                DatePrecision::Day,
                EffectiveSource::FirstSeen,
            ),
        },
    };
    let (Ok(quote_start), Ok(quote_end)) = (i32::try_from(start), i32::try_from(end)) else {
        return Err(invalid(
            "quote_start",
            "range",
            "The offsets are too large.",
        ));
    };
    let id = ClaimId::new();
    let new = NewHumanClaim {
        id,
        subject_entity_id: subject,
        claim_type,
        polarity,
        quote: quote.to_owned(),
        quote_lang: chunk.lang.clone(),
        event_date,
        event_precision,
        effective_date,
        effective_precision,
        effective_source,
        doc_id: chunk.doc_id,
        chunk_id,
        quote_start,
        quote_end,
        attributed_to: clean(input.attributed_to.as_deref()),
        related_entity_id: related,
        staff: actor.id(),
        at: now,
        note: Some(note.clone()),
        dedup_key: review::human_dedup_key(
            subject,
            claim_type,
            polarity,
            chunk.doc_id,
            quote,
            quote_start,
        ),
    };
    review::insert_human_claim(&mut tx, &new).await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("claim.create_manual", "claim")
            .id(id.0)
            .entity(subject)
            .reason(Some(note))
            .after(json!({
                "decision": "manual",
                "reason_code": null,
                "claim_type": claim_type.as_str(),
                "polarity": polarity.as_str(),
                "doc_id": chunk.doc_id,
                "chunk_id": chunk_id,
            })),
    )
    .await?;
    enqueue_rescore(&mut tx, subject, "claim_review", priority::STAFF).await?;
    bb_db::commit(tx).await?;
    Ok(json_with_etag(
        StatusCode::CREATED,
        claim_body(&st, id).await?,
    ))
}

/// `POST /documents/{doc_id}/claims/reject`: rejects every pending claim of
/// one document. One `review_action` per call; the claim IDs are in `after`.
pub async fn bulk_reject(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(doc_id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::ReviewClaim)?;
    let doc_id: DocId = parse_id(&doc_id, "document")?;
    let input: BulkRejectBody = read_json(&body)?;
    let code = parse_reason_code(input.reason_code.as_deref())?;
    let note = required_text("note", input.note.as_deref(), 1)?;
    let now = st.now();
    let mut tx = st.begin().await?;
    if review::snapshot_info(&mut tx, doc_id).await?.is_none() {
        return Err(ApiError::not_found("No document has this ID."));
    }
    let changed =
        review::reject_pending_claims_of_doc(&mut tx, doc_id, actor.id(), &note, now).await?;
    if changed.is_empty() {
        return Err(conflict(
            "nothing_pending",
            "This document has no pending claims.",
        ));
    }
    let claim_ids: Vec<ClaimId> = changed.iter().map(|(c, _)| *c).collect();
    let mut entities: Vec<EntityId> = changed.iter().map(|(_, e)| *e).collect();
    entities.sort_by_key(|e| e.0);
    entities.dedup();
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("claim.bulk_reject", "source_doc")
            .id(doc_id.0)
            .reason(Some(note))
            .after(json!({ "decision": "rejected", "reason_code": code, "claim_ids": claim_ids, "entity_ids": entities })),
    )
    .await?;
    for e in &entities {
        enqueue_rescore(&mut tx, *e, "claim_review", priority::STAFF).await?;
    }
    bb_db::commit(tx).await?;
    Ok(Json(
        json!({ "rejected": claim_ids.len(), "claim_ids": claim_ids, "entities": entities.len() }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_split_respects_boundaries() {
        let text = "Größe: the band said so.";
        assert_eq!(
            split_context(text, 9, 17),
            Some(("Größe: ", "the band", " said so."))
        );
        // Offset 3 is inside "ö" (two bytes).
        assert_eq!(split_context(text, 3, 8), None);
        assert_eq!(split_context(text, 5, 5), None);
        assert_eq!(split_context(text, 0, 999), None);
    }

    #[test]
    fn reason_codes() {
        assert_eq!(parse_reason_code(Some("stale")).ok(), Some("stale"));
        assert!(parse_reason_code(Some("because")).is_err());
        assert!(parse_reason_code(None).is_err());
        assert!(note_required("other"));
        assert!(!note_required("duplicate"));
    }
}
