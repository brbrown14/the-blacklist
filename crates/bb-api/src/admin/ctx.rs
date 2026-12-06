//! Helpers shared by the admin handlers: ID and query parsing, paging,
//! `If-Match`, JSON bodies, and the one place that writes the
//! `review_action` and `audit_log` rows of a mutation.

use std::collections::HashMap;
use std::str::FromStr;

use axum::body::Bytes;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use bb_core::ids::{EntityId, ReviewActionId};
use bb_db::repo::audit::{self, AuditEntry};
use bb_db::repo::review::{self, NewReviewAction};
use bb_db::Conn;
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::auth::Actor;
use crate::error::{ApiError, ApiResult, FieldError};

/// Default page size of lists.
pub const DEFAULT_LIMIT: i64 = 25;
/// Largest page size of lists.
pub const MAX_LIMIT: i64 = 100;

/// Parses a path ID; an unparsable ID is a 404, like a missing row.
pub fn parse_id<T: FromStr>(raw: &str, what: &str) -> ApiResult<T> {
    raw.trim()
        .parse::<T>()
        .map_err(|_| ApiError::not_found(format!("No {what} has this ID.")))
}

/// One invalid field (422).
#[must_use]
pub fn invalid(field: &str, code: &str, message: &str) -> ApiError {
    ApiError::validation(vec![FieldError::new(field, code, message)])
}

/// A 409 with a machine-readable `code`.
#[must_use]
pub fn conflict(code: &str, detail: &str) -> ApiError {
    ApiError::conflict(detail).with_extra(json!({ "code": code }))
}

/// The query string as a map, with typed getters that answer 422.
#[derive(Debug, Clone, Default)]
pub struct Params(pub HashMap<String, String>);

impl Params {
    /// A non-empty parameter.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(|s| s.trim()).filter(|s| !s.is_empty())
    }

    /// A parameter parsed with `FromStr`.
    pub fn parse<T: FromStr>(&self, key: &str) -> ApiResult<Option<T>> {
        match self.get(key) {
            None => Ok(None),
            Some(raw) => raw
                .parse::<T>()
                .map(Some)
                .map_err(|_| invalid(key, "invalid", "This value is not valid.")),
        }
    }

    /// A boolean parameter (`true`/`false`/`1`/`0`).
    pub fn bool(&self, key: &str) -> ApiResult<Option<bool>> {
        match self.get(key) {
            None => Ok(None),
            Some("true" | "1") => Ok(Some(true)),
            Some("false" | "0") => Ok(Some(false)),
            Some(_) => Err(invalid(key, "invalid", "Use true or false.")),
        }
    }

    /// A timestamp parameter: RFC 3339, or a plain date (start of day UTC).
    pub fn time(&self, key: &str) -> ApiResult<Option<OffsetDateTime>> {
        match self.get(key) {
            None => Ok(None),
            Some(raw) => parse_time(raw)
                .map(Some)
                .ok_or_else(|| invalid(key, "invalid", "Use an RFC 3339 time or YYYY-MM-DD.")),
        }
    }

    /// `(limit, offset)` from `limit` and the opaque `cursor`.
    pub fn page(&self) -> ApiResult<(i64, i64)> {
        let limit = self
            .parse::<i64>("limit")?
            .unwrap_or(DEFAULT_LIMIT)
            .clamp(1, MAX_LIMIT);
        let offset = match self.get("cursor") {
            None => 0,
            Some(c) => decode_cursor(c)
                .ok_or_else(|| invalid("cursor", "invalid", "This cursor is not valid."))?,
        };
        Ok((limit, offset))
    }
}

/// RFC 3339 time or `YYYY-MM-DD`.
#[must_use]
pub fn parse_time(raw: &str) -> Option<OffsetDateTime> {
    if let Ok(t) = OffsetDateTime::parse(raw, &Rfc3339) {
        return Some(t);
    }
    parse_date(raw).map(|d| d.midnight().assume_utc())
}

/// `YYYY-MM-DD`.
#[must_use]
pub fn parse_date(raw: &str) -> Option<time::Date> {
    let mut parts = raw.splitn(3, '-');
    let year: i32 = parts.next()?.parse().ok()?;
    let month: u8 = parts.next()?.parse().ok()?;
    let day: u8 = parts.next()?.parse().ok()?;
    time::Date::from_calendar_date(year, time::Month::try_from(month).ok()?, day).ok()
}

/// Encodes a list offset as a cursor.
#[must_use]
pub fn encode_cursor(offset: i64) -> String {
    format!("o{offset}")
}

/// Decodes a cursor made by [`encode_cursor`].
#[must_use]
pub fn decode_cursor(cursor: &str) -> Option<i64> {
    cursor
        .strip_prefix('o')?
        .parse::<i64>()
        .ok()
        .filter(|o| (0..=10_000_000).contains(o))
}

/// Builds `{items, next_cursor}` from a page fetched with `limit + 1` rows.
#[must_use]
pub fn page_body(mut items: Vec<Value>, limit: i64, offset: i64) -> Value {
    let limit_usize = usize::try_from(limit).unwrap_or(usize::MAX);
    let more = items.len() > limit_usize;
    items.truncate(limit_usize);
    json!({ "items": items, "next_cursor": if more { Some(encode_cursor(offset + limit)) } else { None } })
}

/// The entity tags of an `If-Match` header (weak prefixes dropped); `*`
/// matches anything.
#[must_use]
pub fn etag_matches(if_match: &str, current: &str) -> bool {
    if_match
        .split(',')
        .map(str::trim)
        .any(|tag| tag == "*" || tag.trim_start_matches("W/") == current)
}

/// Enforces `If-Match`: 428 when the header is missing, 412 when the item
/// changed since the client read it.
pub fn check_etag(headers: &HeaderMap, current: &str) -> ApiResult<()> {
    let Some(sent) = headers
        .get(header::IF_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(ApiError::precondition_required(
            "Send If-Match with the ETag from your last read of this item.",
        ));
    };
    if etag_matches(sent, current) {
        Ok(())
    } else {
        Err(ApiError::precondition_failed(
            "This item changed since you loaded it. Reload and try again.",
        )
        .with_extra(json!({ "current_etag": current })))
    }
}

/// Parses a JSON body. An empty body is `{}`, so bodies whose fields are
/// all optional may be omitted. Malformed input is a 422.
pub fn read_json<T: DeserializeOwned>(body: &Bytes) -> ApiResult<T> {
    let slice: &[u8] = if body.iter().all(u8::is_ascii_whitespace) {
        b"{}"
    } else {
        body.as_ref()
    };
    serde_json::from_slice::<T>(slice).map_err(|e| {
        invalid(
            "body",
            "invalid_json",
            &format!("The body is not valid: {e}"),
        )
    })
}

/// A trimmed, non-empty optional string.
#[must_use]
pub fn clean(s: Option<&str>) -> Option<String> {
    s.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// A required free-text field with a minimum length (in characters).
pub fn required_text(field: &str, value: Option<&str>, min_chars: usize) -> ApiResult<String> {
    match clean(value) {
        Some(v) if v.chars().count() >= min_chars && v.chars().count() <= 4000 => Ok(v),
        Some(_) => Err(invalid(
            field,
            "length",
            &format!("Write between {min_chars} and 4000 characters."),
        )),
        None => Err(invalid(field, "required", "This field is required.")),
    }
}

/// JSON with the item's `etag` field copied into the `ETag` header.
#[must_use]
pub fn json_with_etag(status: StatusCode, body: Value) -> Response {
    let etag = body
        .get("etag")
        .and_then(Value::as_str)
        .and_then(|e| HeaderValue::from_str(e).ok());
    let mut resp = (status, Json(body)).into_response();
    if let Some(etag) = etag {
        resp.headers_mut().insert(header::ETAG, etag);
    }
    resp
}

/// One successful mutation, as it goes into `review_action` and `audit_log`.
#[derive(Debug, Clone)]
pub struct Rec {
    action: &'static str,
    target_type: &'static str,
    target_id: Option<Uuid>,
    target_key: Option<String>,
    entity_id: Option<EntityId>,
    reason: Option<String>,
    before: Option<Value>,
    after: Option<Value>,
    audit: bool,
    review_action: Option<&'static str>,
}

impl Rec {
    /// A record of `action` (a name from `audit-log.md`) on a target type.
    #[must_use]
    pub fn new(action: &'static str, target_type: &'static str) -> Self {
        Self {
            action,
            target_type,
            target_id: None,
            target_key: None,
            entity_id: None,
            reason: None,
            before: None,
            after: None,
            audit: true,
            review_action: None,
        }
    }

    /// The target row.
    #[must_use]
    pub fn id(mut self, id: Uuid) -> Self {
        self.target_id = Some(id);
        self
    }

    /// A target without a UUID key (a domain, a model version).
    #[must_use]
    pub fn key(mut self, key: &str) -> Self {
        self.target_key = Some(key.to_owned());
        self
    }

    /// The entity the action concerns (for the audit screen's entity filter).
    #[must_use]
    pub fn entity(mut self, id: EntityId) -> Self {
        self.entity_id = Some(id);
        self
    }

    /// Reason or note.
    #[must_use]
    pub fn reason(mut self, reason: Option<String>) -> Self {
        self.reason = reason;
        self
    }

    /// Changed fields before.
    #[must_use]
    pub fn before(mut self, v: Value) -> Self {
        self.before = Some(v);
        self
    }

    /// Changed fields after.
    #[must_use]
    pub fn after(mut self, v: Value) -> Self {
        self.after = Some(v);
        self
    }

    /// The repository function that made the change has written the audit
    /// row itself; only the `review_action` row is written here.
    #[must_use]
    pub fn audited_by_callee(mut self) -> Self {
        self.audit = false;
        self
    }

    /// A different name for the `review_action` row than for the audit row.
    #[must_use]
    pub fn review_action_name(mut self, name: &'static str) -> Self {
        self.review_action = Some(name);
        self
    }
}

/// Audit payload of a mutation. No personal data: free text is the
/// reviewer's own reason, addresses appear only as keyed hashes.
#[must_use]
pub fn audit_payload(actor: &Actor, rec: &Rec, action_id: ReviewActionId) -> Value {
    let mut m = Map::new();
    m.insert("review_action_id".into(), json!(action_id));
    if let Some(e) = rec.entity_id {
        m.insert("entity_id".into(), json!(e));
    }
    if let Some(r) = &rec.reason {
        m.insert("reason".into(), json!(r));
    }
    if let Some(b) = &rec.before {
        m.insert("before".into(), b.clone());
    }
    if let Some(a) = &rec.after {
        m.insert("after".into(), a.clone());
    }
    if let Some(d) = actor.dispute_id {
        m.insert("dispute_id".into(), json!(d));
    }
    if let Some(ip) = &actor.ip_hash {
        m.insert("ip_hash".into(), json!(ip));
    }
    if let Some(r) = &actor.request_id {
        m.insert("request_id".into(), json!(r));
    }
    Value::Object(m)
}

/// Writes the `review_action` row and (unless the callee did) the
/// `audit_log` row of one mutation, on the mutation's transaction.
pub async fn record(
    conn: &mut Conn,
    actor: &Actor,
    now: OffsetDateTime,
    rec: Rec,
) -> ApiResult<ReviewActionId> {
    let id = ReviewActionId::new();
    review::insert_action(
        conn,
        &NewReviewAction {
            id,
            actor_id: actor.id(),
            action: rec.review_action.unwrap_or(rec.action).to_owned(),
            target_type: rec.target_type.to_owned(),
            target_id: rec.target_id,
            reason: rec.reason.clone(),
            before: rec.before.clone(),
            after: match (&rec.after, &rec.target_key) {
                (Some(Value::Object(m)), Some(k)) => {
                    let mut m = m.clone();
                    m.insert("target_key".into(), json!(k));
                    Some(Value::Object(m))
                }
                (None, Some(k)) => Some(json!({ "target_key": k })),
                (after, _) => after.clone(),
            },
            dispute_id: actor.dispute_id,
            at: now,
        },
    )
    .await?;
    if rec.audit {
        let target = rec
            .target_id
            .map(|u| u.to_string())
            .or_else(|| rec.target_key.clone())
            .unwrap_or_default();
        let mut entry = AuditEntry::new(actor.audit_actor(), rec.action)
            .payload(audit_payload(actor, &rec, id));
        if !target.is_empty() {
            entry = entry.target(rec.target_type, target);
        }
        audit::append(conn, &entry).await?;
    }
    metrics::counter!("bb_admin_actions_total", "action" => rec.action).increment(1);
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn if_match_parsing() {
        assert!(etag_matches("\"abc\"", "\"abc\""));
        assert!(etag_matches("W/\"abc\"", "\"abc\""));
        assert!(etag_matches("\"x\", \"abc\"", "\"abc\""));
        assert!(etag_matches("*", "\"abc\""));
        assert!(!etag_matches("\"abd\"", "\"abc\""));
    }

    #[test]
    fn if_match_statuses() {
        let mut h = HeaderMap::new();
        assert_eq!(
            check_etag(&h, "\"a\"").map_err(|e| e.status),
            Err(StatusCode::PRECONDITION_REQUIRED)
        );
        h.insert(header::IF_MATCH, HeaderValue::from_static("\"b\""));
        assert_eq!(
            check_etag(&h, "\"a\"").map_err(|e| e.status),
            Err(StatusCode::PRECONDITION_FAILED)
        );
        h.insert(header::IF_MATCH, HeaderValue::from_static("\"a\""));
        assert!(check_etag(&h, "\"a\"").is_ok());
    }

    #[test]
    fn cursors_round_trip() {
        assert_eq!(decode_cursor(&encode_cursor(75)), Some(75));
        assert_eq!(decode_cursor("x"), None);
        assert_eq!(decode_cursor("o-1"), None);
    }

    #[test]
    fn paging_detects_more() {
        let body = page_body(vec![json!(1), json!(2), json!(3)], 2, 0);
        assert_eq!(body["items"].as_array().map(Vec::len), Some(2));
        assert_eq!(body["next_cursor"], json!("o2"));
        let last = page_body(vec![json!(1)], 2, 2);
        assert!(last["next_cursor"].is_null());
    }

    #[test]
    fn dates_and_times() {
        assert!(parse_time("2026-03-01T10:00:00Z").is_some());
        assert_eq!(
            parse_time("2026-03-01").map(time::OffsetDateTime::unix_timestamp),
            Some(1_772_323_200)
        );
        assert!(parse_time("yesterday").is_none());
        assert!(parse_date("2026-02-30").is_none());
    }

    #[test]
    fn empty_body_is_an_empty_object() {
        #[derive(serde::Deserialize, Default)]
        struct B {
            note: Option<String>,
        }
        let b: B = read_json(&Bytes::from_static(b"  ")).unwrap_or_default();
        assert!(b.note.is_none());
        assert!(read_json::<B>(&Bytes::from_static(b"{nope")).is_err());
    }

    #[test]
    fn required_text_lengths() {
        assert!(required_text("reason", Some("  too short "), 20).is_err());
        assert!(required_text("reason", None, 1).is_err());
        assert_eq!(
            required_text("note", Some(" ok "), 1).ok().as_deref(),
            Some("ok")
        );
    }
}
