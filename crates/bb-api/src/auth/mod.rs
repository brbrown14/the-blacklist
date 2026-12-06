//! Staff authentication and authorisation (`authn-authz.md`): OIDC login,
//! server-side sessions, CSRF, step-up and the role check.
//!
//! [`guard`] runs in front of every admin route except login and callback.
//! It loads the session and the `staff_user` row (on every request, so a
//! deactivation or role change takes effect at once), enforces the idle and
//! absolute session limits with the application clock, checks `Origin` and
//! `X-BB-CSRF` on non-GET requests, and puts an [`Actor`] into the request
//! extensions. Handlers take `Extension<Actor>` and call
//! [`Actor::require`] with the permission they need.

pub mod oidc;
pub mod permissions;
pub mod session;

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;

use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use bb_core::enums::StaffRole;
use bb_core::ids::{DisputeId, StaffId};
use bb_db::repo::staff::{self, NewStaff, StaffUser};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use time::OffsetDateTime;
use tower_sessions::Session;
use uuid::Uuid;

use crate::admin::AdminState;
use crate::error::{ApiError, ApiResult};
pub use permissions::Permission;

/// Step-up window: sensitive actions need a login this recent.
pub const STEP_UP_SECS: i64 = 15 * 60;

/// The authenticated staff user of a request.
#[derive(Debug, Clone)]
pub struct Actor {
    /// The `staff_user` row as of this request.
    pub staff: StaffUser,
    /// Time of the last OIDC login of this session.
    pub login_at: OffsetDateTime,
    /// CSRF token of the session.
    pub csrf_token: String,
    /// Keyed hash of the client address, for audit payloads.
    pub ip_hash: Option<String>,
    /// Request ID, for audit payloads.
    pub request_id: Option<String>,
    /// Dispute the console says this action is taken for (`X-BB-Dispute`).
    pub dispute_id: Option<DisputeId>,
    /// Development bypass (`oidc.dev_bypass_sub`, non-live profiles only).
    pub bypass: bool,
}

impl Actor {
    /// Staff user ID.
    #[must_use]
    pub fn id(&self) -> StaffId {
        self.staff.id
    }

    /// Role.
    #[must_use]
    #[allow(dead_code)] // part of the session API; no handler needs it yet
    pub fn role(&self) -> StaffRole {
        self.staff.role
    }

    /// Whether the user is an admin.
    #[must_use]
    pub fn is_admin(&self) -> bool {
        self.staff.role == StaffRole::Admin
    }

    /// Actor string for the audit log (`staff:<id>`).
    #[must_use]
    pub fn audit_actor(&self) -> String {
        bb_db::repo::audit::actor::staff(self.staff.id)
    }

    /// Whether the role holds `perm`.
    #[must_use]
    pub fn can(&self, perm: Permission) -> bool {
        permissions::allowed(self.staff.role, perm)
    }

    /// 403 unless the role holds `perm`.
    pub fn require(&self, perm: Permission) -> ApiResult<()> {
        if self.can(perm) {
            Ok(())
        } else {
            Err(ApiError::forbidden(format!(
                "Your role does not include the permission \"{}\".",
                perm.as_str()
            ))
            .with_extra(
                serde_json::json!({ "code": "permission_denied", "permission": perm.as_str() }),
            ))
        }
    }

    /// 401 `reauth-required` unless the login is at most 15 minutes old.
    pub fn require_step_up(&self, now: OffsetDateTime) -> ApiResult<()> {
        if self.bypass || step_up_fresh(self.login_at, now) {
            Ok(())
        } else {
            Err(ApiError::unauthorized(
                "reauth-required",
                "This action needs a fresh login (within the last 15 minutes).",
            )
            .with_extra(serde_json::json!({ "code": "reauth_required" })))
        }
    }
}

/// Whether a login at `login_at` still satisfies step-up at `now`.
#[must_use]
pub fn step_up_fresh(login_at: OffsetDateTime, now: OffsetDateTime) -> bool {
    let age = (now - login_at).whole_seconds();
    (-60..=STEP_UP_SECS).contains(&age)
}

/// Why a session is no longer valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionExpiry {
    /// Still valid.
    Valid,
    /// No request for longer than the idle timeout.
    Idle,
    /// Older than the absolute lifetime.
    Absolute,
}

/// Applies the idle and absolute limits (all times in Unix seconds).
#[must_use]
pub fn session_expiry(
    login_at: i64,
    last_seen: i64,
    now: i64,
    idle_minutes: u32,
    max_hours: u32,
) -> SessionExpiry {
    if now - login_at > i64::from(max_hours) * 3600 {
        SessionExpiry::Absolute
    } else if now - last_seen > i64::from(idle_minutes) * 60 {
        SessionExpiry::Idle
    } else {
        SessionExpiry::Valid
    }
}

/// `hex(HMAC-SHA-256(audit_ip_key, address))`: lets the audit log group
/// events by client without storing the address.
#[must_use]
pub fn ip_hash(key: &[u8], ip: Option<IpAddr>) -> Option<String> {
    let ip = ip?;
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).ok()?;
    mac.update(ip.to_string().as_bytes());
    Some(hex::encode(mac.finalize().into_bytes()))
}

/// Whether a state-changing request comes from the console's own origin.
/// `Origin` decides when present; otherwise `Referer` must be under the
/// origin. A request with neither header is refused when `strict`.
#[must_use]
pub fn origin_ok(headers: &HeaderMap, admin_origin: &str, strict: bool) -> bool {
    let get = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
    };
    if let Some(origin) = get("origin") {
        return origin.eq_ignore_ascii_case(admin_origin) || (!strict && origin != "null");
    }
    if let Some(referer) = get("referer") {
        let under = referer.len() > admin_origin.len()
            && referer.is_char_boundary(admin_origin.len())
            && referer[..admin_origin.len()].eq_ignore_ascii_case(admin_origin)
            && referer[admin_origin.len()..].starts_with('/');
        return under || !strict;
    }
    !strict
}

/// Constant-time comparison of two tokens.
#[must_use]
pub fn tokens_equal(a: &str, b: &str) -> bool {
    !a.is_empty() && a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

/// Fixed-window limiter for the login routes (10 per minute per address).
#[derive(Debug, Default)]
pub struct LoginLimiter {
    windows: Mutex<HashMap<String, (i64, u32)>>,
}

impl LoginLimiter {
    /// Requests allowed per minute and address.
    pub const PER_MINUTE: u32 = 10;

    /// Counts one request; `false` when the address is over its limit.
    pub fn allow(&self, key: &str, now_unix: i64) -> bool {
        let window = now_unix.div_euclid(60);
        let Ok(mut map) = self.windows.lock() else {
            return true;
        };
        if map.len() > 10_000 {
            map.retain(|_, (w, _)| *w == window);
        }
        let entry = map.entry(key.to_owned()).or_insert((window, 0));
        if entry.0 != window {
            *entry = (window, 0);
        }
        entry.1 += 1;
        entry.1 <= Self::PER_MINUTE
    }
}

fn unauthenticated(slug: &'static str, detail: &str) -> Response {
    ApiError::unauthorized(slug, detail)
        .with_extra(serde_json::json!({ "code": slug.replace('-', "_") }))
        .into_response()
}

fn store_error(e: &dyn std::fmt::Display) -> Response {
    tracing::warn!(error = %e, "session store error");
    ApiError::unavailable("The session store is temporarily unavailable.").into_response()
}

async fn bypass_staff(st: &AdminState, sub: &str) -> ApiResult<StaffUser> {
    let mut conn = bb_db::acquire(&st.app.admin_pool).await?;
    if let Some(s) = staff::get_by_sub(&mut conn, sub).await? {
        return Ok(s);
    }
    let new = NewStaff {
        oidc_sub: sub.to_owned(),
        email: None,
        display_name: Some("Development".to_owned()),
        role: StaffRole::Admin,
    };
    match staff::insert(&mut conn, &new).await {
        Ok(s) => Ok(s),
        // Two first requests raced; the row exists now.
        Err(bb_core::Error::Conflict(_)) => staff::get_by_sub(&mut conn, sub)
            .await?
            .ok_or_else(|| ApiError::internal("development staff user vanished")),
        Err(e) => Err(e.into()),
    }
}

/// The development bypass subject, when the profile allows one.
#[must_use]
pub fn bypass_sub(st: &AdminState) -> Option<&str> {
    if st.app.cfg.profile.is_live() {
        return None;
    }
    st.app
        .cfg
        .oidc
        .dev_bypass_sub
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Authentication middleware of the admin router. See the module docs.
pub async fn guard(
    State(st): State<AdminState>,
    session: Session,
    mut req: Request,
    next: Next,
) -> Response {
    let now = st.app.clock.now();
    let cfg = &st.app.cfg;
    let ip = crate::clientip::client_ip(
        req.headers(),
        crate::clientip::peer_ip(&req),
        cfg.api.trusted_proxies,
    );
    let ip_hash = ip_hash(&st.auth.ip_key, ip);
    let request_id = req
        .extensions()
        .get::<crate::middleware::RequestId>()
        .map(|r| r.0.clone())
        .or_else(|| {
            req.headers()
                .get("x-request-id")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        });
    let dispute_id = req
        .headers()
        .get("x-bb-dispute")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<DisputeId>().ok());
    let safe = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);

    if let Some(sub) = bypass_sub(&st) {
        let staff = match bypass_staff(&st, sub).await {
            Ok(s) => s,
            Err(e) => return e.into_response(),
        };
        req.extensions_mut().insert(Actor {
            staff,
            login_at: now,
            csrf_token: "dev-bypass".to_owned(),
            ip_hash,
            request_id,
            dispute_id,
            bypass: true,
        });
        return next.run(req).await;
    }

    // UNVERIFIED: tower-sessions `Session::{get, insert, flush}` are async and
    // return `Result<_, tower_sessions::session::Error>` (Display).
    let staff_id: Option<Uuid> = match session.get(session::K_STAFF).await {
        Ok(v) => v,
        Err(e) => return store_error(&e),
    };
    let Some(staff_id) = staff_id else {
        return unauthenticated("unauthenticated", "Log in to use the console.");
    };
    let login_at: i64 = session
        .get(session::K_LOGIN_AT)
        .await
        .ok()
        .flatten()
        .unwrap_or(0);
    let last_seen: i64 = session
        .get(session::K_LAST_SEEN)
        .await
        .ok()
        .flatten()
        .unwrap_or(0);
    let csrf_token: String = session
        .get(session::K_CSRF)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let now_unix = now.unix_timestamp();
    if session_expiry(
        login_at,
        last_seen,
        now_unix,
        cfg.admin.session_idle_minutes,
        cfg.admin.session_max_hours,
    ) != SessionExpiry::Valid
    {
        if let Err(e) = session.flush().await {
            tracing::warn!(error = %e, "could not delete an expired session");
        }
        return unauthenticated("session-expired", "Your session has expired. Log in again.");
    }

    let staff = {
        let mut conn = match bb_db::acquire(&st.app.admin_pool).await {
            Ok(c) => c,
            Err(e) => return ApiError::from(e).into_response(),
        };
        match staff::get(&mut conn, StaffId(staff_id)).await {
            Ok(s) => s,
            Err(e) => return ApiError::from(e).into_response(),
        }
    };
    let Some(staff) = staff.filter(|s| s.active) else {
        if let Err(e) = session.flush().await {
            tracing::warn!(error = %e, "could not delete the session of a deactivated user");
        }
        return unauthenticated("unauthenticated", "This account is not active.");
    };

    if !safe {
        let strict = cfg.profile.is_live() || !cfg.api.single_host;
        if !origin_ok(req.headers(), &cfg.api.admin_origin(), strict) {
            metrics::counter!("bb_admin_csrf_rejected_total", "reason" => "origin").increment(1);
            return ApiError::forbidden("The request did not come from the console.")
                .with_extra(serde_json::json!({ "code": "bad_origin" }))
                .into_response();
        }
        let sent = req
            .headers()
            .get("x-bb-csrf")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if !tokens_equal(sent, &csrf_token) {
            metrics::counter!("bb_admin_csrf_rejected_total", "reason" => "token").increment(1);
            return ApiError::forbidden("The X-BB-CSRF header is missing or wrong.")
                .with_extra(serde_json::json!({ "code": "csrf_failed" }))
                .into_response();
        }
    }

    // Sliding idle timeout; one store write per minute at most.
    if now_unix - last_seen >= 60 {
        if let Err(e) = session.insert(session::K_LAST_SEEN, now_unix).await {
            return store_error(&e);
        }
    }

    let login_at =
        OffsetDateTime::from_unix_timestamp(login_at).unwrap_or(OffsetDateTime::UNIX_EPOCH);
    req.extensions_mut().insert(Actor {
        staff,
        login_at,
        csrf_token,
        ip_hash,
        request_id,
        dispute_id,
        bypass: false,
    });
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn expiry_limits() {
        assert_eq!(session_expiry(0, 0, 10, 30, 8), SessionExpiry::Valid);
        assert_eq!(session_expiry(0, 0, 31 * 60, 30, 8), SessionExpiry::Idle);
        assert_eq!(
            session_expiry(0, 8 * 3600, 8 * 3600 + 1, 30, 8),
            SessionExpiry::Absolute
        );
    }

    #[test]
    fn step_up_window() {
        let t = OffsetDateTime::UNIX_EPOCH;
        assert!(step_up_fresh(t, t + time::Duration::minutes(15)));
        assert!(!step_up_fresh(t, t + time::Duration::minutes(16)));
    }

    #[test]
    fn origin_rules() {
        let origin = "https://admin.example.org";
        let mut h = HeaderMap::new();
        assert!(!origin_ok(&h, origin, true));
        assert!(origin_ok(&h, origin, false));
        h.insert(
            "origin",
            HeaderValue::from_static("https://admin.example.org"),
        );
        assert!(origin_ok(&h, origin, true));
        h.insert(
            "origin",
            HeaderValue::from_static("https://evil.example.org"),
        );
        assert!(!origin_ok(&h, origin, true));
        let mut r = HeaderMap::new();
        r.insert(
            "referer",
            HeaderValue::from_static("https://admin.example.org/queue"),
        );
        assert!(origin_ok(&r, origin, true));
        r.insert(
            "referer",
            HeaderValue::from_static("https://admin.example.org.evil.test/"),
        );
        assert!(!origin_ok(&r, origin, true));
    }

    #[test]
    fn token_comparison() {
        assert!(tokens_equal("abc", "abc"));
        assert!(!tokens_equal("abc", "abd"));
        assert!(!tokens_equal("", ""));
    }

    #[test]
    fn limiter_caps_per_window() {
        let l = LoginLimiter::default();
        for _ in 0..LoginLimiter::PER_MINUTE {
            assert!(l.allow("4:1.2.3.4", 120));
        }
        assert!(!l.allow("4:1.2.3.4", 121));
        assert!(l.allow("4:1.2.3.4", 180));
        assert!(l.allow("4:5.6.7.8", 121));
    }

    #[test]
    fn ip_hash_is_keyed() {
        let ip: IpAddr = "192.0.2.1".parse().unwrap_or(IpAddr::from([0, 0, 0, 0]));
        let a = ip_hash(b"k1", Some(ip));
        assert_eq!(a.as_ref().map(String::len), Some(64));
        assert_ne!(a, ip_hash(b"k2", Some(ip)));
        assert_eq!(ip_hash(b"k1", None), None);
    }
}
