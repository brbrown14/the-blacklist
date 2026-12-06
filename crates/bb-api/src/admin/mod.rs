//! The staff console's API (`docs/05-review-moderation/admin-api.md`):
//! everything under `/admin/api/v1`, with sessions, CSRF and RBAC applied.
//!
//! Every mutating handler follows one shape: check the permission, open a
//! transaction, lock the row, check `If-Match` and the workflow rules, make
//! the change, write one `review_action` and one `audit_log` row
//! ([`ctx::record`]), commit. An error before the commit rolls everything
//! back, so a failed call leaves no trace.

pub mod assessments;
pub mod claims;
pub mod ctx;
pub mod disputes;
pub mod documents;
pub mod entities;
pub mod learning;
pub mod openapi;
pub mod settings;

use std::sync::Arc;

use axum::extract::DefaultBodyLimit;
use axum::http::{header, HeaderValue};
use axum::routing::{get, patch, post};
use axum::Router;
use bb_core::ids::{EntityId, JobId};
use bb_core::jobs::AssessmentScore;
use bb_db::queue::{self, EnqueueOpts};
use bb_db::{Conn, PoolConn, Tx};
use time::OffsetDateTime;
use tower_http::set_header::SetResponseHeaderLayer;

use crate::auth::oidc::{self, AuthRuntime};
use crate::auth::session::{self, CookieSigner};
use crate::error::ApiResult;
use crate::state::AppState;

/// Base path of the admin API.
pub const BASE: &str = "/admin/api/v1";

/// State of the admin router.
#[derive(Debug, Clone)]
pub struct AdminState {
    /// The shared application state.
    pub app: AppState,
    /// OIDC discovery cache, login limiter, address-hash key.
    pub auth: Arc<AuthRuntime>,
}

impl AdminState {
    /// Now, from the application clock.
    #[must_use]
    pub fn now(&self) -> OffsetDateTime {
        self.app.clock.now()
    }

    /// A connection of role `bb_api_admin`.
    pub async fn conn(&self) -> ApiResult<PoolConn> {
        Ok(bb_db::acquire(&self.app.admin_pool).await?)
    }

    /// A transaction of role `bb_api_admin`.
    pub async fn begin(&self) -> ApiResult<Tx<'static>> {
        Ok(bb_db::begin(&self.app.admin_pool).await?)
    }
}

/// Enqueues `assessment.score` for an entity on the caller's transaction.
/// `None` when a live job for the entity already exists.
pub async fn enqueue_rescore(
    conn: &mut Conn,
    entity_id: EntityId,
    reason: &str,
    priority: i16,
) -> ApiResult<Option<JobId>> {
    let mut payload = AssessmentScore::new(entity_id);
    payload.reason = Some(reason.to_owned());
    Ok(queue::enqueue(conn, &payload, EnqueueOpts::priority(priority)).await?)
}

/// Everything staff-facing: `/admin/api/v1/…` and `/auth/…` (absolute paths), with the session layer, CSRF and RBAC applied. The returned router has its state applied.
///
/// The OIDC routes are mounted under `/admin/api/v1/auth/…` only (the
/// redirect URI in `authn-authz.md`); `/auth/*` on the admin host belongs to
/// the identity provider in the deployment.
pub fn router(state: crate::state::AppState) -> axum::Router {
    let https = state.cfg.api.scheme.eq_ignore_ascii_case("https");
    let secrets = &state.cfg.secrets;
    let signer = Arc::new(CookieSigner::new(
        session::cookie_name(https),
        secrets.session_key.expose(),
        secrets.session_key_previous.expose(),
    ));
    let sessions = session::layer(
        state.admin_pool.clone(),
        https,
        state.cfg.admin.session_idle_minutes,
    );
    let st = AdminState {
        auth: Arc::new(AuthRuntime::new(secrets.audit_ip_key.expose())),
        app: state,
    };

    let open: Router<AdminState> = Router::new()
        .route("/auth/login", get(oidc::login))
        .route("/auth/callback", get(oidc::callback));

    let protected: Router<AdminState> = Router::new()
        .route("/auth/me", get(oidc::me))
        .route("/auth/logout", post(oidc::logout))
        .route("/openapi.json", get(openapi::document))
        // Dashboard and queues
        .route("/dashboard", get(entities::dashboard))
        .route("/review-load", get(entities::review_load))
        .route("/review-load/banner/dismiss", post(entities::dismiss_banner))
        .route("/queue/assessments", get(entities::assessment_queue))
        .route("/queue/assessments/{entity_id}/lock", post(entities::lock).delete(entities::unlock))
        .route("/results", get(entities::results))
        .route("/results/next-unreviewed", get(entities::next_unreviewed))
        // Entities and assessments
        .route("/entities/{id}", get(entities::detail).patch(entities::patch_entity))
        .route("/entities/{id}/review", get(entities::review_bundle))
        .route("/entities/{id}/history", get(entities::history))
        .route("/entities/{id}/reanalyse", post(entities::reanalyse))
        .route("/entities/{id}/rescore", post(entities::rescore))
        .route("/assessments/{id}", get(assessments::detail))
        .route("/assessments/{id}/override", post(assessments::set_override).delete(assessments::clear_override))
        .route("/assessments/{id}/approve", post(assessments::approve))
        .route("/assessments/{id}/mark-reviewed", post(assessments::mark_reviewed))
        .route("/assessments/{id}/send-back", post(assessments::send_back))
        .route("/assessments/{id}/withdraw", post(assessments::withdraw))
        .route("/assessments/{id}/republish", post(assessments::republish))
        .route("/assessments/{id}/hold", post(assessments::hold))
        // Claims
        .route("/claims", post(claims::create))
        .route("/claims/rejected-subject", get(claims::rejected_subject))
        .route("/claims/{id}", get(claims::detail))
        .route("/claims/{id}/review", post(claims::decide))
        .route("/claims/{id}/translation-flag", post(claims::translation_flag))
        .route("/claims/{id}/reclassify", post(claims::reclassify))
        .route("/documents/{doc_id}/claims/reject", post(claims::bulk_reject))
        // Documents
        .route("/documents", post(documents::upload).layer(DefaultBodyLimit::max(documents::MAX_UPLOAD_BODY)))
        .route("/documents/{doc_id}", get(documents::detail))
        .route("/documents/{doc_id}/chunks/{chunk_id}", get(documents::chunk))
        .route("/documents/{doc_id}/snapshot/rendered", get(documents::snapshot_rendered))
        .route("/documents/{doc_id}/snapshot/raw", get(documents::snapshot_raw))
        .route("/documents/{doc_id}/snapshot/verify", get(documents::snapshot_verify))
        // Spot checks and models
        .route("/spot-checks", get(learning::spot_checks))
        .route("/spot-checks/{id}/answer", post(learning::answer))
        .route("/models", get(learning::models))
        .route("/models/{version}", get(learning::model))
        .route("/models/{version}/approve", post(learning::approve_model))
        .route("/models/{version}/reject", post(learning::reject_model))
        // Merges
        .route("/merge-candidates", get(entities::merge_candidates))
        .route("/merge-candidates/{id}/decide", post(entities::decide_merge))
        .route("/merges/{merge_log_id}/undo", post(entities::undo_merge))
        // Disputes and tips
        .route("/disputes", get(disputes::list))
        .route("/disputes/{id}", get(disputes::detail))
        .route("/disputes/{id}/reveal-contact", post(disputes::reveal_contact))
        .route("/disputes/{id}/transition", post(disputes::transition))
        .route("/tips", get(disputes::tips))
        .route("/tips/bulk-discard", post(disputes::bulk_discard))
        .route("/tips/{id}/triage", post(disputes::triage))
        // Configuration data
        .route("/lexicon", get(settings::lexicon).post(settings::lexicon_create))
        .route("/lexicon/publish", post(settings::lexicon_publish))
        .route("/lexicon/dry-run", post(settings::lexicon_dry_run))
        .route("/lexicon/{id}", patch(settings::lexicon_patch))
        .route("/source-domains", get(settings::source_domains))
        .route("/source-domains/{domain}", patch(settings::source_domain_patch))
        .route("/source-domains/{domain}/rescore", post(settings::source_domain_rescore))
        // Staff, audit, jobs
        .route("/staff", get(settings::staff_list).post(settings::staff_create))
        .route("/staff/{id}", patch(settings::staff_patch))
        .route("/audit", get(settings::audit_list))
        .route("/audit/verify", get(settings::audit_verify))
        .route("/audit/export", get(settings::audit_export))
        .route("/jobs", get(settings::jobs))
        .layer(axum::middleware::from_fn_with_state(st.clone(), crate::auth::guard));

    Router::new()
        .nest(BASE, open.merge(protected))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
        .layer(sessions)
        .layer(axum::middleware::from_fn_with_state(
            signer,
            session::sign_cookies,
        ))
        .with_state(st)
}
