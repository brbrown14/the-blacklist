//! The three public write paths: analysis requests, disputes and tips
//! (`api-spec.md`, `abuse-protection.md`). Nothing submitted here is ever
//! shown publicly.

use axum::body::Body;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::Extension;
use bb_core::enums::{EntityKind, EntityStatus};
use bb_core::ids::EntityId;
use bb_core::jobs::priority;
use bb_db::repo::entity;
use bb_db::repo::public as repo;
use serde::Deserialize;
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use super::bands::{lookup_band, BandLookup};
use super::challenge::{ChallengeVerifier, Purpose, CHALLENGE_HEADER, MIN_FILL_SECS};
use super::http::{
    no_store_json, parse_id, parse_json, permanent_redirect, printable, read_json, ts, ts_opt,
    QueryParams,
};
use super::identity::ClientInfo;
use super::validate::{
    clean_line, normalise_public_ref, plain_text, public_ref_from, public_url, valid_email,
};
use super::PublicState;
use crate::entropy::random_bytes;
use crate::error::{ApiError, ApiResult, FieldError};

/// A published assessment younger than this refuses a new request (409).
const FRESH_DAYS: i64 = 30;
/// Distinct clients per entity per day that count as demand.
const DEMAND_CLIENTS_PER_ENTITY: i64 = 5;
/// Tips / disputes for one entity in 24 h that switch its forms to a higher
/// difficulty.
const FLOOD_TIPS: i64 = 20;
const FLOOD_DISPUTES: i64 = 10;
/// The one body every accepted analysis request gets (W-01).
const REQUEST_MESSAGE: &str =
    "Analysis requested. Results appear on this page when available; this can take several days.";

fn start_of_day(now: OffsetDateTime) -> OffsetDateTime {
    now.replace_time(time::Time::MIDNIGHT)
}

fn secs_to_midnight(now: OffsetDateTime) -> u64 {
    let passed = (now - start_of_day(now)).whole_seconds();
    u64::try_from(86_400 - passed).unwrap_or(60).max(60)
}

fn disabled(what: &str) -> ApiError {
    ApiError::unavailable(format!(
        "{what} are switched off for the moment. Reading the site is not affected."
    ))
}

fn check_challenge(
    s: &PublicState,
    headers: &HeaderMap,
    purpose: Purpose,
    flooded: bool,
    min_age_secs: i64,
    now: OffsetDateTime,
) -> ApiResult<()> {
    let bits = s.challenge.required_bits(Some(purpose), flooded, now);
    let header = headers.get(CHALLENGE_HEADER).and_then(|v| v.to_str().ok());
    s.challenge
        .verify(header, bits, min_age_secs, now)
        .map_err(|e| e.into_api_error(bits))
}

/// Whether an entity's forms are being flooded (more than 20 tips or 10
/// disputes in 24 h).
#[must_use]
pub fn is_flooded(c: &repo::SubmissionCounts) -> bool {
    c.tips_for_entity > FLOOD_TIPS || c.disputes_for_entity > FLOOD_DISPUTES
}

async fn submission_counts(
    s: &PublicState,
    conn: &mut bb_db::Conn,
    client: &ClientInfo,
    entity_id: Option<Uuid>,
    now: OffsetDateTime,
) -> ApiResult<repo::SubmissionCounts> {
    let counts = repo::submission_counts(
        conn,
        &client.hash,
        entity_id,
        start_of_day(now),
        now - time::Duration::hours(24),
    )
    .await?;
    if is_flooded(&counts) {
        metrics::counter!("bb_public_entity_flood_total").increment(1);
    }
    let _ = s;
    Ok(counts)
}

// ---------------------------------------------------------------------------
// Analysis requests
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyBody {}

/// Priority of a public request: 80 while the client is within its fair
/// share and the site within its daily budget, 40 (backfill order) beyond.
#[must_use]
pub fn request_priority(
    counts: &repo::RequestCounts,
    fair_per_client: i64,
    daily_budget: i64,
) -> i16 {
    let within_client = counts.by_client < fair_per_client;
    // An entity already asked for today is part of `distinct_entities`.
    let within_budget = if counts.by_entity > 0 {
        counts.distinct_entities <= daily_budget
    } else {
        counts.distinct_entities < daily_budget
    };
    if within_client && within_budget {
        priority::PUBLIC_REQUEST
    } else {
        priority::BACKFILL_MAX
    }
}

/// `POST /api/v1/bands/{id}/request-analysis`
pub async fn request_analysis(
    State(s): State<PublicState>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
    Extension(client): Extension<ClientInfo>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    QueryParams::parse(raw.as_deref(), &[])?;
    let cfg = &s.app.cfg.api;
    if !cfg.forms.requests_enabled {
        return Err(disabled("Analysis requests"));
    }
    let id = parse_id(&id)?;
    let bytes = axum::body::to_bytes(body, cfg.max_body_bytes)
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "validation",
                "Payload too large",
                "The request body is too large.",
            )
        })?;
    if !bytes.iter().all(u8::is_ascii_whitespace) {
        let _: EmptyBody = parse_json(&bytes)?;
    }
    let now = s.app.clock.now();
    check_challenge(&s, &headers, Purpose::RequestAnalysis, false, 0, now)?;

    let mut conn = bb_db::acquire(&s.app.public_pool).await?;
    let band = match lookup_band(&mut conn, id).await? {
        BandLookup::Moved(to) => {
            return Ok(permanent_redirect(&format!(
                "/api/v1/bands/{to}/request-analysis"
            )))
        }
        BandLookup::Found(e) => e,
    };
    if !band.in_scope {
        return Err(ApiError::not_found("No such band."));
    }
    if let Some(a) = repo::assessment(&mut conn, band.id).await? {
        if let Some(published) = a
            .published_at
            .filter(|p| now - *p < time::Duration::days(FRESH_DAYS))
        {
            metrics::counter!("bb_analysis_requests_total", "outcome" => "fresh").increment(1);
            return Err(ApiError::conflict(format!(
                "This band was last analysed on {}. A new analysis can be requested {FRESH_DAYS} days after that.",
                super::http::date(published.date())
            )));
        }
    }
    let since = start_of_day(now);
    let counts = repo::analysis_request_counts(&mut conn, &client.hash, band.id, since).await?;
    drop(conn);
    let caps = s.limits.daily;
    if counts.by_client >= caps.requests_hard {
        metrics::counter!("bb_analysis_requests_total", "outcome" => "client_cap").increment(1);
        return Err(ApiError::rate_limited(secs_to_midnight(now)));
    }
    let prio = request_priority(&counts, caps.requests_fair, caps.requests_budget);

    // The request row and its job are written together; if the queue insert
    // fails nothing is recorded and the caller gets a 503.
    let written = async {
        let mut tx = bb_db::begin(&s.app.public_pool).await?;
        repo::insert_analysis_request(&mut tx, band.id, &client.hash, now).await?;
        repo::enqueue_public_analysis(&mut tx, band.id, prio, None).await?;
        bb_db::commit(tx).await
    }
    .await;
    if let Err(e) = written {
        tracing::warn!(error = %e, "analysis request could not be recorded");
        metrics::counter!("bb_analysis_requests_total", "outcome" => "error").increment(1);
        return Err(ApiError::unavailable(
            "The request could not be recorded. Try again shortly.",
        ));
    }

    // Demand counts distinct clients, at most five per entity per day.
    if counts.by_client_entity == 0
        && counts.distinct_clients < DEMAND_CLIENTS_PER_ENTITY
        && !client.is_bot
    {
        s.demand.request(band.id.0);
    }
    s.cache.invalidate_entity(band.id.0);
    s.challenge.record_post(now);
    let outcome = if prio == priority::PUBLIC_REQUEST {
        "priority"
    } else {
        "backfill"
    };
    metrics::counter!("bb_analysis_requests_total", "outcome" => outcome).increment(1);
    metrics::counter!("bb_public_posts_total", "route" => Purpose::RequestAnalysis.label())
        .increment(1);
    let used = counts.distinct_entities + i64::from(counts.by_entity == 0);
    let remaining = u32::try_from((caps.requests_budget - used).max(0)).unwrap_or(0);
    metrics::gauge!("bb_analysis_public_budget_remaining").set(f64::from(remaining));
    Ok(no_store_json(
        StatusCode::ACCEPTED,
        &json!({"analysis_state": "pending", "message": REQUEST_MESSAGE}),
    ))
}

// ---------------------------------------------------------------------------
// Disputes
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DisputeBody {
    entity_id: String,
    assessment_id: String,
    #[serde(default)]
    claim_ids: Vec<String>,
    claimant_role: String,
    #[serde(default)]
    contact_email: Option<String>,
    body: String,
    #[serde(default)]
    evidence_urls: Vec<String>,
    #[serde(default)]
    consent: bool,
    /// Honeypot: hidden in the form, so only scripts fill it.
    #[serde(default)]
    website: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct ValidDispute {
    entity_id: Uuid,
    assessment_id: Uuid,
    claim_ids: Vec<Uuid>,
    claimant_role: String,
    contact_email: Option<String>,
    body: String,
    evidence_urls: Vec<String>,
}

fn validate_dispute(b: &DisputeBody) -> Result<ValidDispute, Vec<FieldError>> {
    let mut errors = Vec::new();
    let entity_id = Uuid::parse_str(b.entity_id.trim()).ok();
    if entity_id.is_none() {
        errors.push(FieldError::new(
            "entity_id",
            "invalid",
            "Must be a band ID.",
        ));
    }
    let assessment_id = Uuid::parse_str(b.assessment_id.trim()).ok();
    if assessment_id.is_none() {
        errors.push(FieldError::new(
            "assessment_id",
            "invalid",
            "Must be an assessment ID.",
        ));
    }
    let mut claim_ids = Vec::new();
    if b.claim_ids.len() > 20 {
        errors.push(FieldError::new(
            "claim_ids",
            "too_many",
            "At most 20 claims can be named.",
        ));
    } else {
        for (i, c) in b.claim_ids.iter().enumerate() {
            match Uuid::parse_str(c.trim()) {
                Ok(id) => claim_ids.push(id),
                Err(_) => errors.push(FieldError::new(
                    format!("claim_ids[{i}]"),
                    "invalid",
                    "Must be a claim ID.",
                )),
            }
        }
        claim_ids.sort_unstable();
        claim_ids.dedup();
    }
    if !matches!(
        b.claimant_role.as_str(),
        "band_member" | "representative" | "third_party"
    ) {
        errors.push(FieldError::new(
            "claimant_role",
            "unknown_value",
            "Must be band_member, representative or third_party.",
        ));
    }
    let contact_email = b
        .contact_email
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(str::to_owned);
    if contact_email.as_deref().is_some_and(|e| !valid_email(e)) {
        errors.push(FieldError::new(
            "contact_email",
            "invalid_email",
            "Must be a valid e-mail address.",
        ));
    }
    let body = match plain_text("body", &b.body, 50, 5000) {
        Ok(t) => t,
        Err(e) => {
            errors.push(e);
            String::new()
        }
    };
    let mut evidence_urls = Vec::new();
    if b.evidence_urls.len() > 10 {
        errors.push(FieldError::new(
            "evidence_urls",
            "too_many",
            "At most 10 URLs can be given.",
        ));
    } else {
        for (i, u) in b.evidence_urls.iter().enumerate() {
            match public_url(u, false) {
                Ok(url) => evidence_urls.push(url),
                Err(e) => errors.push(e.field_error(&format!("evidence_urls[{i}]"))),
            }
        }
    }
    if !b.consent {
        errors.push(FieldError::new(
            "consent",
            "required",
            "The privacy notice must be acknowledged.",
        ));
    }
    match (entity_id, assessment_id) {
        (Some(entity_id), Some(assessment_id)) if errors.is_empty() => Ok(ValidDispute {
            entity_id,
            assessment_id,
            claim_ids,
            claimant_role: b.claimant_role.clone(),
            contact_email,
            body,
            evidence_urls,
        }),
        _ => Err(errors),
    }
}

fn dispute_created(public_ref: &str, sla_due_at: OffsetDateTime) -> Response {
    no_store_json(
        StatusCode::CREATED,
        &json!({
            "public_ref": public_ref,
            "status": "open",
            "sla_due_at": ts(sla_due_at),
            "status_url": format!("/dispute/{public_ref}"),
        }),
    )
}

/// `POST /api/v1/disputes`
pub async fn create_dispute(
    State(s): State<PublicState>,
    RawQuery(raw): RawQuery,
    Extension(client): Extension<ClientInfo>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    QueryParams::parse(raw.as_deref(), &[])?;
    let cfg = &s.app.cfg.api;
    if !cfg.forms.disputes_enabled {
        return Err(disabled("Disputes"));
    }
    let input: DisputeBody = read_json(&headers, body, cfg.max_body_bytes).await?;
    let now = s.app.clock.now();
    let sla_due_at = now + time::Duration::days(i64::from(cfg.dispute_sla_days));
    let honeypot = input
        .website
        .as_deref()
        .is_some_and(|w| !w.trim().is_empty());
    let valid = validate_dispute(&input).map_err(ApiError::validation)?;

    let mut conn = bb_db::acquire(&s.app.public_pool).await?;
    let counts = submission_counts(&s, &mut conn, &client, Some(valid.entity_id), now).await?;
    check_challenge(
        &s,
        &headers,
        Purpose::Disputes,
        is_flooded(&counts),
        MIN_FILL_SECS,
        now,
    )?;
    if honeypot {
        // Accepted and dropped: a script learns nothing from the response.
        metrics::counter!("bb_public_posts_total", "route" => "honeypot").increment(1);
        return Ok(dispute_created(
            &public_ref_from(random_bytes::<8>()),
            sla_due_at,
        ));
    }

    let unknown = || {
        ApiError::validation(vec![FieldError::new(
            "assessment_id",
            "not_published",
            "This is not the published rating of that band. Reload the band page and try again.",
        )])
    };
    match lookup_band(&mut conn, valid.entity_id).await {
        Ok(BandLookup::Found(_)) => {}
        Ok(BandLookup::Moved(_)) | Err(_) => {
            return Err(ApiError::validation(vec![FieldError::new(
                "entity_id",
                "unknown",
                "No such band.",
            )]));
        }
    }
    let assessment = repo::assessment(&mut conn, EntityId(valid.entity_id))
        .await?
        .ok_or_else(unknown)?;
    if assessment.id != valid.assessment_id {
        return Err(unknown());
    }
    let known =
        repo::count_claims_in_assessment(&mut conn, assessment.id, &valid.claim_ids).await?;
    if usize::try_from(known).unwrap_or(0) != valid.claim_ids.len() {
        return Err(ApiError::validation(vec![FieldError::new(
            "claim_ids",
            "not_in_assessment",
            "Every claim must belong to the disputed rating.",
        )]));
    }
    let caps = s.limits.daily;
    if counts.disputes_by_client >= caps.disputes
        || counts.open_disputes_by_client_entity >= caps.open_disputes_per_entity
    {
        return Err(ApiError::rate_limited(secs_to_midnight(now)));
    }

    let contact_enc = match &valid.contact_email {
        Some(email) => Some(s.contact_key.encrypt(email)?),
        None => None,
    };
    let mut new = repo::NewDispute {
        id: Uuid::now_v7(),
        public_ref: public_ref_from(random_bytes::<8>()),
        entity_id: valid.entity_id,
        assessment_id: valid.assessment_id,
        claim_ids: valid.claim_ids,
        claimant_role: valid.claimant_role,
        contact_enc,
        body: valid.body,
        evidence_urls: valid.evidence_urls,
        sla_due_at,
        client_hash: client.hash.to_vec(),
        created_at: now,
    };
    let mut attempts = 0;
    loop {
        match repo::insert_dispute(&mut conn, &new).await {
            Ok(()) => break,
            // A reference collision (60 random bits): draw again.
            Err(bb_core::Error::Conflict(_)) if attempts < 3 => {
                attempts += 1;
                new.id = Uuid::now_v7();
                new.public_ref = public_ref_from(random_bytes::<8>());
            }
            Err(e) => return Err(e.into()),
        }
    }
    drop(conn);
    s.challenge.record_post(now);
    metrics::counter!("bb_public_posts_total", "route" => Purpose::Disputes.label()).increment(1);
    Ok(dispute_created(&new.public_ref, sla_due_at))
}

/// `GET /api/v1/disputes/{public_ref}`: status for the holder of the
/// reference. The reference is a bearer secret, so misses are counted and
/// twenty an hour block the client for an hour.
pub async fn dispute_status(
    State(s): State<PublicState>,
    Path(public_ref): Path<String>,
    RawQuery(raw): RawQuery,
    Extension(client): Extension<ClientInfo>,
) -> ApiResult<Response> {
    QueryParams::parse(raw.as_deref(), &[])?;
    if let Some(secs) = s.limits.status_block_secs(&client.key) {
        return Err(ApiError::rate_limited(secs));
    }
    let miss = || {
        s.limits.record_status_miss(&client.key);
        ApiError::not_found("No dispute with this reference.")
    };
    let Some(reference) = normalise_public_ref(&public_ref) else {
        return Err(miss());
    };
    let mut conn = bb_db::acquire(&s.app.public_pool).await?;
    let Some(row) = repo::dispute_status(&mut conn, &reference).await? else {
        return Err(miss());
    };
    Ok(no_store_json(
        StatusCode::OK,
        &json!({
            "public_ref": row.public_ref,
            "status": row.status,
            "created_at": ts(row.created_at),
            "sla_due_at": ts_opt(row.sla_due_at),
            "resolved_at": ts_opt(row.resolved_at),
            "resolution_summary": row.resolution_public,
        }),
    ))
}

// ---------------------------------------------------------------------------
// Tips
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TipBody {
    #[serde(default)]
    entity_id: Option<String>,
    #[serde(default)]
    entity_name: Option<String>,
    url: String,
    #[serde(default)]
    note: Option<String>,
    /// Honeypot.
    #[serde(default)]
    website: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct ValidTip {
    entity_id: Option<Uuid>,
    entity_name: Option<String>,
    url: String,
    note: Option<String>,
}

fn validate_tip(b: &TipBody) -> Result<ValidTip, Vec<FieldError>> {
    let mut errors = Vec::new();
    let entity_id = match b
        .entity_id
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        None => None,
        Some(text) => {
            if let Ok(id) = Uuid::parse_str(text) {
                Some(id)
            } else {
                errors.push(FieldError::new(
                    "entity_id",
                    "invalid",
                    "Must be a band ID.",
                ));
                None
            }
        }
    };
    let entity_name = b
        .entity_name
        .as_deref()
        .map(clean_line)
        .filter(|n| !n.is_empty());
    if entity_name
        .as_deref()
        .is_some_and(|n| n.chars().count() > 200)
    {
        errors.push(FieldError::new(
            "entity_name",
            "too_long",
            "Must be at most 200 characters.",
        ));
    }
    if b.entity_id.as_deref().is_none_or(|v| v.trim().is_empty()) && entity_name.is_none() {
        errors.push(FieldError::new(
            "entity_id",
            "required",
            "Give the band's ID or its name.",
        ));
    }
    let url = match public_url(&b.url, true) {
        Ok(u) => u,
        Err(e) => {
            errors.push(e.field_error("url"));
            String::new()
        }
    };
    let note = match b.note.as_deref().filter(|n| !n.trim().is_empty()) {
        None => None,
        Some(n) => match plain_text("note", n, 0, 1000) {
            Ok(t) => Some(t),
            Err(e) => {
                errors.push(e);
                None
            }
        },
    };
    if errors.is_empty() {
        Ok(ValidTip {
            entity_id,
            entity_name,
            url,
            note,
        })
    } else {
        Err(errors)
    }
}

/// `POST /api/v1/tips`
pub async fn create_tip(
    State(s): State<PublicState>,
    RawQuery(raw): RawQuery,
    Extension(client): Extension<ClientInfo>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    QueryParams::parse(raw.as_deref(), &[])?;
    let cfg = &s.app.cfg.api;
    if !cfg.forms.tips_enabled {
        return Err(disabled("Tips"));
    }
    let input: TipBody = read_json(&headers, body, cfg.max_body_bytes).await?;
    let now = s.app.clock.now();
    let honeypot = input
        .website
        .as_deref()
        .is_some_and(|w| !w.trim().is_empty());
    let valid = validate_tip(&input).map_err(ApiError::validation)?;
    let received = || no_store_json(StatusCode::ACCEPTED, &json!({"received": true}));

    let mut conn = bb_db::acquire(&s.app.public_pool).await?;
    let counts = submission_counts(&s, &mut conn, &client, valid.entity_id, now).await?;
    check_challenge(
        &s,
        &headers,
        Purpose::Tips,
        is_flooded(&counts),
        MIN_FILL_SECS,
        now,
    )?;
    if honeypot {
        metrics::counter!("bb_public_posts_total", "route" => "honeypot").increment(1);
        return Ok(received());
    }
    if let Some(id) = valid.entity_id {
        let ok = entity::get(&mut conn, EntityId(id))
            .await?
            .is_some_and(|e| e.status == EntityStatus::Active && e.kind != EntityKind::Person);
        if !ok {
            return Err(ApiError::validation(vec![FieldError::new(
                "entity_id",
                "unknown",
                format!("No such band: {}", printable(&id.to_string(), 40)),
            )]));
        }
    }
    if counts.tips_by_client >= s.limits.daily.tips {
        return Err(ApiError::rate_limited(secs_to_midnight(now)));
    }
    let tip = repo::NewTip {
        id: Uuid::now_v7(),
        entity_id: valid.entity_id,
        entity_name: valid.entity_name,
        url: valid.url,
        note: valid.note,
        client_hash: client.hash.to_vec(),
        created_at: now,
    };
    repo::insert_tip(&mut conn, &tip).await?;
    drop(conn);
    s.challenge.record_post(now);
    metrics::counter!("bb_public_posts_total", "route" => Purpose::Tips.label()).increment(1);
    Ok(received())
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn dispute() -> DisputeBody {
        DisputeBody {
            entity_id: "01939f2e-0000-7000-8000-000000000001".into(),
            assessment_id: "01939f2e-0000-7000-8000-000000000002".into(),
            claim_ids: vec!["01939f2e-0000-7000-8000-000000000003".into()],
            claimant_role: "band_member".into(),
            contact_email: Some("name@example.org".into()),
            body: "The cited article refers to a different band with the same name, from another country.".into(),
            evidence_urls: vec!["https://example.org/statement".into()],
            consent: true,
            website: None,
        }
    }

    fn codes(errors: &[FieldError]) -> Vec<(&str, &str)> {
        errors
            .iter()
            .map(|e| (e.field.as_str(), e.code.as_str()))
            .collect()
    }

    #[test]
    fn a_good_dispute_passes() {
        let v = validate_dispute(&dispute()).unwrap();
        assert_eq!(v.claim_ids.len(), 1);
        assert_eq!(v.contact_email.as_deref(), Some("name@example.org"));
    }

    #[test]
    fn dispute_field_errors_are_collected() {
        let mut d = dispute();
        d.body = "too short".into();
        d.consent = false;
        d.claimant_role = "fan".into();
        d.contact_email = Some("nope".into());
        d.evidence_urls = vec!["http://127.0.0.1/".into(), "https://example.org/ok".into()];
        d.claim_ids = vec!["x".into()];
        let errors = validate_dispute(&d).unwrap_err();
        let got = codes(&errors);
        for want in [
            ("body", "too_short"),
            ("consent", "required"),
            ("claimant_role", "unknown_value"),
            ("contact_email", "invalid_email"),
            ("evidence_urls[0]", "invalid_url"),
            ("claim_ids[0]", "invalid"),
        ] {
            assert!(got.contains(&want), "{want:?} missing from {got:?}");
        }
    }

    #[test]
    fn dispute_limits() {
        let mut d = dispute();
        d.claim_ids = vec!["01939f2e-0000-7000-8000-000000000003".into(); 21];
        d.evidence_urls = vec!["https://example.org/a".into(); 11];
        d.contact_email = Some("  ".into());
        let got = validate_dispute(&d).unwrap_err();
        assert_eq!(
            codes(&got),
            vec![("claim_ids", "too_many"), ("evidence_urls", "too_many")]
        );
        d.claim_ids.clear();
        d.evidence_urls.clear();
        assert_eq!(validate_dispute(&d).unwrap().contact_email, None);
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let err = parse_json::<TipBody>(
            br#"{"url": "https://example.org/x", "entity_name": "X", "admin": true}"#,
        )
        .unwrap_err();
        assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(parse_json::<EmptyBody>(b"{}").is_ok());
        assert!(parse_json::<EmptyBody>(br#"{"x": 1}"#).is_err());
    }

    #[test]
    fn tips() {
        let tip =
            |entity_id: Option<&str>, name: Option<&str>, url: &str, note: Option<&str>| TipBody {
                entity_id: entity_id.map(str::to_owned),
                entity_name: name.map(str::to_owned),
                url: url.to_owned(),
                note: note.map(str::to_owned),
                website: None,
            };
        let ok = validate_tip(&tip(
            None,
            Some("  Example   Band "),
            "https://example.org/interview",
            Some("note"),
        ))
        .unwrap();
        assert_eq!(ok.entity_name.as_deref(), Some("Example Band"));
        let e = validate_tip(&tip(None, None, "https://example.org/x", None)).unwrap_err();
        assert_eq!(codes(&e), vec![("entity_id", "required")]);
        let e = validate_tip(&tip(None, Some("X"), "https://x.com/a/status/1", None)).unwrap_err();
        assert_eq!(codes(&e), vec![("url", "excluded_source")]);
        let e = validate_tip(&tip(
            None,
            Some("X"),
            "http://localhost/a",
            Some(&"n".repeat(1001)),
        ))
        .unwrap_err();
        assert_eq!(
            codes(&e),
            vec![("url", "invalid_url"), ("note", "too_long")]
        );
        let e = validate_tip(&tip(Some("nope"), None, "https://example.org/x", None)).unwrap_err();
        assert_eq!(codes(&e)[0], ("entity_id", "invalid"));
    }

    #[test]
    fn priority_follows_fairness_and_budget() {
        let c = |by_client, by_entity, distinct_entities| repo::RequestCounts {
            by_client,
            by_entity,
            by_client_entity: 0,
            distinct_clients: 0,
            distinct_entities,
        };
        assert_eq!(request_priority(&c(0, 0, 0), 10, 200), 80);
        assert_eq!(request_priority(&c(9, 0, 199), 10, 200), 80);
        assert_eq!(request_priority(&c(10, 0, 0), 10, 200), 40);
        assert_eq!(request_priority(&c(0, 0, 200), 10, 200), 40);
        assert_eq!(request_priority(&c(0, 3, 200), 10, 200), 80);
        assert_eq!(request_priority(&c(0, 3, 201), 10, 200), 40);
    }

    #[test]
    fn day_arithmetic_and_flood() {
        let now = datetime!(2027-03-02 23:00:00 UTC);
        assert_eq!(start_of_day(now), datetime!(2027-03-02 00:00:00 UTC));
        assert_eq!(secs_to_midnight(now), 3600);
        let mut c = repo::SubmissionCounts::default();
        assert!(!is_flooded(&c));
        c.disputes_for_entity = 11;
        assert!(is_flooded(&c));
    }
}
