//! Configuration data and oversight: lexicon, source domains, staff users,
//! the audit log, and a read-only view of the job queues.

use std::collections::HashMap;

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use bb_core::enums::{JobStatus, ReputationTier, StaffRole};
use bb_core::ids::{EntityId, LexiconTermId, StaffId};
use bb_core::jobs::{kind, priority, queue as queues};
use bb_db::queue;
use bb_db::repo::audit::{self, AuditEntry};
use bb_db::repo::review::{
    self, AuditFilter, LexiconPatch, NewLexiconTerm, SourceDomainPatch, Versioned,
    LEXICON_CATEGORIES,
};
use bb_db::repo::settings as db_settings;
use bb_db::repo::staff::{self, NewStaff};
use bb_db::PgPool;
use serde::Deserialize;
use serde_json::{json, Value};
use time::OffsetDateTime;

use super::ctx::{
    check_etag, clean, conflict, invalid, json_with_etag, page_body, parse_id, read_json, record,
    required_text, Params, Rec,
};
use super::{enqueue_rescore, AdminState};
use crate::auth::{Actor, Permission};
use crate::error::{ApiError, ApiResult};

/// Rows checked by `GET /audit/verify`.
const VERIFY_WINDOW: i64 = 10_000;
/// Most entities one source-domain re-score enqueues.
const RESCORE_CAP: usize = 20_000;
/// Priority of re-scores after a source-reputation change.
const RESCORE_PRIORITY: i16 = 20;

// ---------------------------------------------------------------------------
// Lexicon
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct LexiconBody {
    term: Option<String>,
    lang: Option<String>,
    category: Option<String>,
    weight: Option<f32>,
    ambiguous: Option<bool>,
    is_prefix: Option<bool>,
    notes: Option<String>,
    active: Option<bool>,
}

fn check_lexicon_fields(b: &LexiconBody) -> ApiResult<()> {
    if b.term
        .as_deref()
        .is_some_and(|t| t.trim().is_empty() || t.chars().count() > 200)
    {
        return Err(invalid("term", "length", "Between 1 and 200 characters."));
    }
    if b.lang.as_deref().is_some_and(|l| {
        l.is_empty() || l.len() > 16 || !l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    }) {
        return Err(invalid(
            "lang",
            "invalid",
            "Use a BCP 47 language tag or und.",
        ));
    }
    if b.category
        .as_deref()
        .is_some_and(|c| !LEXICON_CATEGORIES.contains(&c))
    {
        return Err(invalid(
            "category",
            "invalid",
            "Choose a category from the list.",
        ));
    }
    if b.weight
        .is_some_and(|w| !w.is_finite() || !(0.0..=1.0).contains(&w))
    {
        return Err(invalid("weight", "range", "Between 0 and 1."));
    }
    Ok(())
}

/// `GET /lexicon?lang=&category=&active=`
pub async fn lexicon(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let p = Params(q);
    let (limit, offset) = p.page()?;
    let mut conn = st.conn().await?;
    let items = review::lexicon_json(
        &mut conn,
        p.get("lang"),
        p.get("category"),
        p.bool("active")?,
        limit + 1,
        offset,
    )
    .await?;
    let mut body = page_body(items, limit, offset);
    if offset == 0 {
        let version = db_settings::lexicon_version(&mut conn).await?;
        let drafts = review::lexicon_draft_count(&mut conn).await?;
        if let Some(obj) = body.as_object_mut() {
            obj.insert("published_version".into(), json!(version));
            obj.insert("drafts".into(), json!(drafts));
            obj.insert("categories".into(), json!(LEXICON_CATEGORIES));
        }
    }
    Ok(Json(body))
}

/// `POST /lexicon`: admins create a term; reviewers propose one (inactive).
pub async fn lexicon_create(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::ProposeLexicon)?;
    let input: LexiconBody = read_json(&body)?;
    check_lexicon_fields(&input)?;
    let term = clean(input.term.as_deref())
        .ok_or_else(|| invalid("term", "required", "This field is required."))?;
    let category = input
        .category
        .clone()
        .ok_or_else(|| invalid("category", "required", "This field is required."))?;
    let editor = actor.can(Permission::EditLexicon);
    let new = NewLexiconTerm {
        id: LexiconTermId::new(),
        term,
        lang: input.lang.clone().unwrap_or_else(|| "und".to_owned()),
        category,
        weight: input.weight.unwrap_or(1.0),
        ambiguous: input.ambiguous.unwrap_or(false),
        is_prefix: input.is_prefix.unwrap_or(false),
        notes: clean(input.notes.as_deref()),
        active: editor && input.active.unwrap_or(true),
        staff: actor.id(),
    };
    let now = st.now();
    let mut tx = st.begin().await?;
    review::insert_lexicon_term(&mut tx, &new).await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new(
            if editor {
                "lexicon.create"
            } else {
                "lexicon.propose"
            },
            "lexicon_term",
        )
        .id(new.id.0)
        .after(json!({
            "term": new.term, "lang": new.lang, "category": new.category, "weight": new.weight,
            "ambiguous": new.ambiguous, "is_prefix": new.is_prefix, "active": new.active,
        })),
    )
    .await?;
    let created = review::lexicon_term_json(&mut tx, new.id)
        .await?
        .unwrap_or(Value::Null);
    bb_db::commit(tx).await?;
    Ok(json_with_etag(StatusCode::CREATED, created))
}

/// `PATCH /lexicon/{id}`
pub async fn lexicon_patch(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::EditLexicon)?;
    let id: LexiconTermId = parse_id(&id, "lexicon term")?;
    let input: LexiconBody = read_json(&body)?;
    check_lexicon_fields(&input)?;
    let now = st.now();
    let mut tx = st.begin().await?;
    let etag = review::lock_etag(&mut tx, Versioned::LexiconTerm, id.0)
        .await?
        .ok_or_else(|| ApiError::not_found("No lexicon term has this ID."))?;
    check_etag(&headers, &etag)?;
    let before = review::lexicon_term_json(&mut tx, id)
        .await?
        .unwrap_or(Value::Null);
    let patch = LexiconPatch {
        term: clean(input.term.as_deref()),
        lang: input.lang.clone(),
        category: input.category.clone(),
        weight: input.weight,
        ambiguous: input.ambiguous,
        is_prefix: input.is_prefix,
        notes: input.notes.clone(),
        active: input.active,
    };
    if patch == LexiconPatch::default() {
        return Err(invalid("body", "empty", "Nothing to change."));
    }
    review::update_lexicon_term(&mut tx, id, &patch, actor.id()).await?;
    let after = review::lexicon_term_json(&mut tx, id)
        .await?
        .unwrap_or(Value::Null);
    let pick = |v: &Value| {
        json!({ "term": v.get("term"), "lang": v.get("lang"), "category": v.get("category"), "weight": v.get("weight"),
                "ambiguous": v.get("ambiguous"), "is_prefix": v.get("is_prefix"), "active": v.get("active") })
    };
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("lexicon.update", "lexicon_term")
            .id(id.0)
            .before(pick(&before))
            .after(pick(&after)),
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(json_with_etag(StatusCode::OK, after))
}

/// `POST /lexicon/publish`: publishes every draft as the next lexicon
/// version; workers reload on the notification and the recount job runs.
pub async fn lexicon_publish(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::EditLexicon)?;
    let now = st.now();
    let mut tx = st.begin().await?;
    if review::lexicon_draft_count(&mut tx).await? == 0 {
        return Err(conflict(
            "no_drafts",
            "There are no unpublished lexicon changes.",
        ));
    }
    let version = db_settings::bump_lexicon_version(&mut tx).await?;
    let terms = review::publish_lexicon_drafts(&mut tx, version).await?;
    let job = queue::enqueue_singleton(
        &mut tx,
        queues::MAINT,
        kind::MAINT_LEXICON_RECOUNT,
        json!({ "v": 1, "args": { "lexicon_version": version } }),
        priority::VERSION_CHANGE,
    )
    .await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("lexicon.publish", "lexicon")
            .key(&version.to_string())
            .after(json!({ "version": version, "terms": terms, "job_id": job })),
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(Json(
        json!({ "version": version, "terms": terms, "job_id": job }),
    ))
}

#[derive(Debug, Default, Deserialize)]
struct DryRunBody {
    term: Option<String>,
}

/// `POST /lexicon/dry-run`: how many chunks a term would match, with
/// samples. Reads only.
pub async fn lexicon_dry_run(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::ProposeLexicon)?;
    let input: DryRunBody = read_json(&body)?;
    let term = required_text("term", input.term.as_deref(), 2)?;
    let mut conn = st.conn().await?;
    Ok(Json(review::lexicon_dry_run(&mut conn, &term).await?))
}

// ---------------------------------------------------------------------------
// Source domains
// ---------------------------------------------------------------------------

/// `GET /source-domains?reputation=&q=`
pub async fn source_domains(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let p = Params(q);
    let (limit, offset) = p.page()?;
    let reputation = p.parse::<ReputationTier>("reputation")?;
    let mut conn = st.conn().await?;
    let items =
        review::source_domains_json(&mut conn, reputation, p.get("q"), limit + 1, offset).await?;
    Ok(Json(page_body(items, limit, offset)))
}

#[derive(Debug, Default, Deserialize)]
struct DomainBody {
    reputation: Option<String>,
    weight: Option<f32>,
    independence_group: Option<String>,
    enabled: Option<bool>,
    min_delay_ms: Option<i32>,
    notes: Option<String>,
}

/// `PATCH /source-domains/{domain}`
pub async fn source_domain_patch(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(domain): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::EditSources)?;
    let domain = domain.trim().to_ascii_lowercase();
    let input: DomainBody = read_json(&body)?;
    let reputation = match input.reputation.as_deref() {
        None => None,
        Some(r) => Some(r.parse::<ReputationTier>().map_err(|_| {
            invalid(
                "reputation",
                "invalid",
                "Choose a reputation tier from the list.",
            )
        })?),
    };
    if input
        .weight
        .is_some_and(|w| !w.is_finite() || !(0.0..=1.0).contains(&w))
    {
        return Err(invalid("weight", "range", "Between 0 and 1."));
    }
    if input
        .min_delay_ms
        .is_some_and(|d| !(0..=600_000).contains(&d))
    {
        return Err(invalid("min_delay_ms", "range", "Between 0 and 600000."));
    }
    let patch = SourceDomainPatch {
        reputation,
        weight: input.weight,
        independence_group: clean(input.independence_group.as_deref()),
        enabled: input.enabled,
        min_delay_ms: input.min_delay_ms,
        notes: input.notes.clone(),
    };
    if patch == SourceDomainPatch::default() {
        return Err(invalid("body", "empty", "Nothing to change."));
    }
    let now = st.now();
    let mut tx = st.begin().await?;
    let etag = review::source_domain_lock(&mut tx, &domain)
        .await?
        .ok_or_else(|| ApiError::not_found("No such source domain."))?;
    check_etag(&headers, &etag)?;
    let before = review::source_domain_json(&mut tx, &domain)
        .await?
        .unwrap_or(Value::Null);
    review::update_source_domain(&mut tx, &domain, &patch).await?;
    let mut after = review::source_domain_json(&mut tx, &domain)
        .await?
        .unwrap_or(Value::Null);
    let (affected, published) = review::source_domain_impact(&mut tx, &domain).await?;
    let pick = |v: &Value| {
        json!({ "reputation": v.get("reputation"), "weight": v.get("weight"), "independence_group": v.get("independence_group"),
                "enabled": v.get("enabled"), "min_delay_ms": v.get("min_delay_ms") })
    };
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("source_domain.update", "source_domain")
            .key(&domain)
            .before(pick(&before))
            .after(pick(&after)),
    )
    .await?;
    bb_db::commit(tx).await?;
    if let Some(obj) = after.as_object_mut() {
        obj.insert("affected_entities".into(), json!(affected));
        obj.insert("affected_published".into(), json!(published));
        obj.insert("rescore_offered".into(), json!(affected > 0));
    }
    Ok(json_with_etag(StatusCode::OK, after))
}

/// `POST /source-domains/{domain}/rescore`
pub async fn source_domain_rescore(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(domain): Path<String>,
) -> ApiResult<Response> {
    actor.require(Permission::EditSources)?;
    let domain = domain.trim().to_ascii_lowercase();
    let now = st.now();
    let mut tx = st.begin().await?;
    if review::source_domain_lock(&mut tx, &domain)
        .await?
        .is_none()
    {
        return Err(ApiError::not_found("No such source domain."));
    }
    let mut after: Option<EntityId> = None;
    let (mut seen, mut enqueued) = (0usize, 0usize);
    while seen < RESCORE_CAP {
        let page = review::source_domain_entities(&mut tx, &domain, after, 1000).await?;
        let Some(last) = page.last().copied() else {
            break;
        };
        for e in &page {
            if enqueue_rescore(&mut tx, *e, "source_reputation_change", RESCORE_PRIORITY)
                .await?
                .is_some()
            {
                enqueued += 1;
            }
        }
        seen += page.len();
        after = Some(last);
        if page.len() < 1000 {
            break;
        }
    }
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("source_domain.rescore", "source_domain")
            .key(&domain)
            .after(json!({ "entities": seen, "enqueued": enqueued })),
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "entities": seen, "enqueued": enqueued, "capped": seen >= RESCORE_CAP })),
    )
        .into_response())
}

// ---------------------------------------------------------------------------
// Staff
// ---------------------------------------------------------------------------

/// `GET /staff`
pub async fn staff_list(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::ManageStaff)?;
    let mut conn = st.conn().await?;
    let items = staff::list(&mut conn).await?;
    Ok(Json(json!({ "items": items, "next_cursor": null })))
}

#[derive(Debug, Default, Deserialize)]
struct StaffBody {
    oidc_sub: Option<String>,
    email: Option<String>,
    display_name: Option<String>,
    role: Option<String>,
    active: Option<bool>,
}

fn parse_role(raw: Option<&str>) -> ApiResult<Option<StaffRole>> {
    match raw {
        None => Ok(None),
        Some(r) => r
            .parse::<StaffRole>()
            .map(Some)
            .map_err(|_| invalid("role", "invalid", "Use admin, reviewer or viewer.")),
    }
}

/// `POST /staff`
pub async fn staff_create(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::ManageStaff)?;
    let input: StaffBody = read_json(&body)?;
    let now = st.now();
    actor.require_step_up(now)?;
    let role = parse_role(input.role.as_deref())?
        .ok_or_else(|| invalid("role", "required", "This field is required."))?;
    let new = NewStaff {
        oidc_sub: required_text("oidc_sub", input.oidc_sub.as_deref(), 1)?,
        email: clean(input.email.as_deref()),
        display_name: clean(input.display_name.as_deref()),
        role,
    };
    let mut tx = st.begin().await?;
    let created = staff::insert(&mut tx, &new).await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("staff.create", "staff_user")
            .id(created.id.0)
            .after(json!({ "role": role.as_str() })),
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(json_with_etag(StatusCode::CREATED, json!(created)))
}

/// What a staff change would do, and why it may not happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaffChangeError {
    /// An admin may not demote or deactivate themself.
    OwnAccount,
    /// The last active admin may not be removed.
    LastAdmin,
}

/// Checks a role/active change against the two protections.
pub fn check_staff_change(
    is_self: bool,
    current_role: StaffRole,
    currently_active: bool,
    new_role: Option<StaffRole>,
    new_active: Option<bool>,
    other_active_admins: i64,
) -> Result<(), StaffChangeError> {
    let loses_admin = current_role == StaffRole::Admin
        && currently_active
        && (new_role.is_some_and(|r| r != StaffRole::Admin) || new_active == Some(false));
    if is_self && (new_active == Some(false) || new_role.is_some_and(|r| r != current_role)) {
        return Err(StaffChangeError::OwnAccount);
    }
    if loses_admin && other_active_admins == 0 {
        return Err(StaffChangeError::LastAdmin);
    }
    Ok(())
}

/// `PATCH /staff/{id}`
// The changed user's role is read from the table on their next request, so
// the change takes effect at once without touching their session.
pub async fn staff_patch(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::ManageStaff)?;
    let id: StaffId = parse_id(&id, "staff user")?;
    let input: StaffBody = read_json(&body)?;
    let role = parse_role(input.role.as_deref())?;
    if role.is_none() && input.active.is_none() {
        return Err(invalid("body", "empty", "Nothing to change."));
    }
    let now = st.now();
    actor.require_step_up(now)?;
    let mut tx = st.begin().await?;
    let target = staff::lock(&mut tx, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No staff user has this ID."))?;
    check_etag(&headers, &target.etag)?;
    let others = staff::count_other_active_admins(&mut tx, id).await?;
    match check_staff_change(
        id == actor.id(),
        target.role,
        target.active,
        role,
        input.active,
        others,
    ) {
        Ok(()) => {}
        Err(StaffChangeError::OwnAccount) => {
            return Err(
                ApiError::forbidden("You cannot demote or deactivate your own account.")
                    .with_extra(json!({ "code": "own_account" })),
            )
        }
        Err(StaffChangeError::LastAdmin) => {
            return Err(conflict(
                "last_admin",
                "The last active admin cannot be removed.",
            ))
        }
    }
    let updated = staff::set_role_active(&mut tx, id, role, input.active).await?;
    record(
        &mut tx,
        &actor,
        now,
        Rec::new("staff.update", "staff_user")
            .id(id.0)
            .before(json!({ "role": target.role.as_str(), "active": target.active }))
            .after(json!({ "role": updated.role.as_str(), "active": updated.active })),
    )
    .await?;
    bb_db::commit(tx).await?;
    Ok(json_with_etag(StatusCode::OK, json!(updated)))
}

// ---------------------------------------------------------------------------
// Audit
// ---------------------------------------------------------------------------

/// `GET /audit`: newest first. Reviewers see their own actions, or the
/// history of one entity or target.
pub async fn audit_list(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::ViewAudit)?;
    let p = Params(q);
    let limit = p.parse::<i64>("limit")?.unwrap_or(50).clamp(1, 200);
    let mut filter = AuditFilter {
        actor: p.get("actor").map(str::to_owned),
        action: p.get("action").map(str::to_owned),
        target_type: p.get("target_type").map(str::to_owned),
        target_id: p.get("target_id").map(str::to_owned),
        entity_id: p.get("entity_id").map(str::to_owned),
        from: p.time("from")?,
        to: p.time("to")?,
        before_id: p.parse::<i64>("cursor")?,
    };
    if !actor.is_admin() && filter.entity_id.is_none() && filter.target_id.is_none() {
        filter.actor = Some(actor.audit_actor());
    }
    let mut conn = st.conn().await?;
    let mut items = review::audit_list(&mut conn, &filter, limit + 1).await?;
    let limit_usize = usize::try_from(limit).unwrap_or(usize::MAX);
    let more = items.len() > limit_usize;
    items.truncate(limit_usize);
    let next = if more {
        items
            .last()
            .and_then(|v| v.get("id"))
            .and_then(Value::as_i64)
            .map(|id| id.to_string())
    } else {
        None
    };
    Ok(Json(json!({ "items": items, "next_cursor": next })))
}

/// `GET /audit/verify`: re-computes the hash chain over the newest rows.
pub async fn audit_verify(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::ExportAudit)?;
    let mut conn = st.conn().await?;
    let head_id = audit::head(&mut conn).await?.map_or(0, |(id, _)| id);
    let from_id = (head_id - VERIFY_WINDOW).max(0);
    let report = audit::verify(
        &mut conn,
        from_id,
        u64::try_from(VERIFY_WINDOW).unwrap_or(10_000),
    )
    .await?;
    let ok = report.first_bad_id.is_none();
    audit::append(
        &mut conn,
        &AuditEntry::new(actor.audit_actor(), "audit.verify")
            .payload(json!({ "from_id": from_id, "checked": report.rows, "ok": ok, "first_bad_id": report.first_bad_id })),
    )
    .await?;
    if !ok {
        tracing::error!(first_bad_id = ?report.first_bad_id, "audit chain verification failed");
        metrics::counter!("bb_audit_verify_failures_total").increment(1);
    }
    Ok(Json(
        json!({ "checked": report.rows, "ok": ok, "first_bad_id": report.first_bad_id, "from_id": from_id, "last_id": report.last_id }),
    ))
}

struct ExportState {
    pool: PgPool,
    from: OffsetDateTime,
    to: OffsetDateTime,
    after_id: i64,
    rows: u64,
    done: bool,
}

async fn export_step(mut s: ExportState) -> Option<(Result<Bytes, std::io::Error>, ExportState)> {
    if s.done {
        return None;
    }
    let page = async {
        let mut conn = bb_db::acquire(&s.pool).await?;
        audit::in_range(&mut conn, s.from, s.to, s.after_id, 500).await
    }
    .await;
    match page {
        Err(e) => {
            s.done = true;
            Some((Err(std::io::Error::other(e.to_string())), s))
        }
        Ok(rows) if rows.is_empty() => {
            s.done = true;
            let trailer = json!({ "trailer": true, "rows": s.rows, "last_id": s.after_id });
            Some((Ok(Bytes::from(format!("{trailer}\n"))), s))
        }
        Ok(rows) => {
            let mut buf = String::new();
            for row in &rows {
                match serde_json::to_string(row) {
                    Ok(line) => {
                        buf.push_str(&line);
                        buf.push('\n');
                    }
                    Err(e) => {
                        s.done = true;
                        return Some((Err(std::io::Error::other(e.to_string())), s));
                    }
                }
                s.after_id = s.after_id.max(row.id);
                s.rows += 1;
            }
            Some((Ok(Bytes::from(buf)), s))
        }
    }
}

/// `GET /audit/export?from=&to=`: JSON Lines, oldest first, with a trailer
/// line `{trailer, rows, last_id}` that tells a complete export from a
/// broken connection.
pub async fn audit_export(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    actor.require(Permission::ExportAudit)?;
    let p = Params(q);
    let now = st.now();
    let from = p.time("from")?.unwrap_or(OffsetDateTime::UNIX_EPOCH);
    let to = p.time("to")?.unwrap_or(now);
    if from >= to {
        return Err(invalid("from", "range", "from must be before to."));
    }
    {
        let mut conn = st.conn().await?;
        audit::append(
            &mut conn,
            &AuditEntry::new(actor.audit_actor(), "audit.export").payload(json!({
                "from": bb_core::time::rfc3339(from), "to": bb_core::time::rfc3339(to), "ip_hash": actor.ip_hash,
            })),
        )
        .await?;
    }
    let state = ExportState {
        pool: st.app.admin_pool.clone(),
        from,
        to,
        after_id: 0,
        rows: 0,
        done: false,
    };
    let body = Body::from_stream(futures::stream::unfold(state, export_step));
    let mut resp = body.into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"audit-export.jsonl\""),
    );
    Ok(resp)
}

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

/// `GET /jobs`: queue depths and the newest dead jobs. Read-only; retry and
/// cancel are CLI commands.
pub async fn jobs(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let p = Params(q);
    let status = p.parse::<JobStatus>("status")?.unwrap_or(JobStatus::Dead);
    let limit = p.parse::<i64>("limit")?.unwrap_or(50).clamp(1, 200);
    let mut conn = st.conn().await?;
    let stats: Vec<Value> = queue::stats(&mut conn)
        .await?
        .into_iter()
        .map(|s| {
            json!({ "queue": s.queue, "ready": s.ready, "scheduled": s.scheduled, "running": s.running,
                    "dead": s.dead, "oldest_ready_secs": s.oldest_ready_secs })
        })
        .collect();
    let listed: Vec<Value> = queue::list_by_status(&mut conn, status, p.get("kind"), limit)
        .await?
        .into_iter()
        .map(|j| {
            json!({ "id": j.id, "queue": j.queue, "kind": j.kind, "status": j.status, "priority": j.priority,
                    "attempts": j.attempts, "max_attempts": j.max_attempts, "last_error": j.last_error,
                    "dedup_key": j.dedup_key, "run_at": bb_core::time::rfc3339(j.run_at),
                    "created_at": bb_core::time::rfc3339(j.created_at),
                    "finished_at": j.finished_at.map(bb_core::time::rfc3339) })
        })
        .collect();
    Ok(Json(
        json!({ "queues": stats, "status": status.as_str(), "jobs": listed }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use StaffRole::{Admin, Reviewer, Viewer};

    #[test]
    fn own_account_is_protected() {
        assert_eq!(
            check_staff_change(true, Admin, true, Some(Reviewer), None, 3),
            Err(StaffChangeError::OwnAccount)
        );
        assert_eq!(
            check_staff_change(true, Admin, true, None, Some(false), 3),
            Err(StaffChangeError::OwnAccount)
        );
        assert_eq!(
            check_staff_change(true, Admin, true, Some(Admin), Some(true), 0),
            Ok(())
        );
    }

    #[test]
    fn last_admin_is_protected() {
        assert_eq!(
            check_staff_change(false, Admin, true, Some(Viewer), None, 0),
            Err(StaffChangeError::LastAdmin)
        );
        assert_eq!(
            check_staff_change(false, Admin, true, None, Some(false), 0),
            Err(StaffChangeError::LastAdmin)
        );
        assert_eq!(
            check_staff_change(false, Admin, true, Some(Viewer), None, 1),
            Ok(())
        );
        assert_eq!(
            check_staff_change(false, Reviewer, true, Some(Viewer), None, 0),
            Ok(())
        );
        assert_eq!(
            check_staff_change(false, Admin, false, Some(Viewer), None, 0),
            Ok(())
        );
    }

    #[test]
    fn lexicon_field_checks() {
        let ok = LexiconBody {
            term: Some("blood and soil".into()),
            lang: Some("en".into()),
            category: Some("ideology".into()),
            weight: Some(0.8),
            ..LexiconBody::default()
        };
        assert!(check_lexicon_fields(&ok).is_ok());
        assert!(check_lexicon_fields(&LexiconBody {
            category: Some("misc".into()),
            ..LexiconBody::default()
        })
        .is_err());
        assert!(check_lexicon_fields(&LexiconBody {
            weight: Some(1.5),
            ..LexiconBody::default()
        })
        .is_err());
        assert!(check_lexicon_fields(&LexiconBody {
            lang: Some("en us".into()),
            ..LexiconBody::default()
        })
        .is_err());
    }
}
