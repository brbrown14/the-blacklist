//! OIDC authorisation-code flow with PKCE against Authelia
//! (`authn-authz.md`, "Login flow"), and the four `/auth` handlers.
//!
//! Discovery is lazy: the provider metadata is fetched on the first login
//! and cached for an hour, so the API starts when the provider is down.
//! Everything that touches `openidconnect` is in this file.

use std::collections::HashMap;

use axum::extract::{Query, Request, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use bb_core::config::OidcConfig;
use bb_core::enums::StaffRole;
use bb_db::repo::audit::{self, AuditEntry};
use bb_db::repo::staff::{self, NewStaff, StaffUser};
// UNVERIFIED: openidconnect 4 paths and signatures used in this file:
// `core::{CoreClient, CoreProviderMetadata, CoreAuthenticationFlow}`,
// `CoreProviderMetadata::discover_async(IssuerUrl, &reqwest::Client)`,
// `CoreClient::from_provider_metadata(meta, ClientId, Option<ClientSecret>)`,
// `.set_redirect_uri(RedirectUrl)`, `.authorize_url(flow, state_fn, nonce_fn)`
// with `.add_scope`, `.set_pkce_challenge`, `.add_extra_param`, `.url()`,
// `.exchange_code(code)` returning a `Result`, `.set_pkce_verifier`,
// `.request_async(&client)`, `TokenResponse::id_token()`,
// `IdToken::claims(&verifier, &Nonce)`, and the re-export
// `openidconnect::reqwest` (the crate's default `reqwest` feature).
use openidconnect::core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata};
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, IssuerUrl, Nonce, PkceCodeChallenge,
    PkceCodeVerifier, RedirectUrl, Scope, TokenResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use time::OffsetDateTime;
use tower_sessions::Session;

use super::session::{K_CSRF, K_LAST_SEEN, K_LOGIN_AT, K_PENDING, K_STAFF};
use super::{bypass_sub, permissions, tokens_equal, Actor, LoginLimiter};
use crate::admin::AdminState;
use crate::error::{ApiError, ApiResult};

/// Seconds the provider metadata (and with it the signing keys) is cached.
const DISCOVERY_TTL_SECS: i64 = 3600;
/// Allowed clock difference between the provider and this host.
const IAT_SKEW_SECS: i64 = 300;

/// Authentication state shared by the admin router.
pub struct AuthRuntime {
    /// Key of the audit log's address hash.
    pub ip_key: Vec<u8>,
    /// Limiter of the login routes.
    pub limiter: LoginLimiter,
    http: Option<openidconnect::reqwest::Client>,
    metadata: tokio::sync::Mutex<Option<(OffsetDateTime, CoreProviderMetadata)>>,
}

impl std::fmt::Debug for AuthRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthRuntime").finish_non_exhaustive()
    }
}

impl AuthRuntime {
    /// Builds the runtime. Nothing is fetched here.
    #[must_use]
    pub fn new(audit_ip_key: &str) -> Self {
        // Redirects are not followed: the token endpoint must answer itself
        // (an SSRF precaution the openidconnect documentation asks for).
        let http = openidconnect::reqwest::ClientBuilder::new()
            .redirect(openidconnect::reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(10))
            .build();
        let http = match http {
            Ok(c) => Some(c),
            Err(e) => {
                tracing::error!(error = %e, "could not build the OIDC HTTP client; logins will fail");
                None
            }
        };
        let ip_key = if audit_ip_key.trim().is_empty() {
            crate::entropy::random_bytes::<32>().to_vec()
        } else {
            super::session::key_bytes(audit_ip_key)
        };
        Self {
            ip_key,
            limiter: LoginLimiter::default(),
            http,
            metadata: tokio::sync::Mutex::new(None),
        }
    }

    fn http(&self) -> ApiResult<&openidconnect::reqwest::Client> {
        self.http
            .as_ref()
            .ok_or_else(|| ApiError::unavailable("Login is not available."))
    }

    async fn provider(
        &self,
        cfg: &OidcConfig,
        now: OffsetDateTime,
    ) -> ApiResult<CoreProviderMetadata> {
        let mut guard = self.metadata.lock().await;
        if let Some((at, meta)) = guard.as_ref() {
            if (now - *at).whole_seconds() < DISCOVERY_TTL_SECS {
                return Ok(meta.clone());
            }
        }
        let issuer = IssuerUrl::new(cfg.issuer.clone())
            .map_err(|e| ApiError::internal(format!("oidc.issuer: {e}")))?;
        let meta = CoreProviderMetadata::discover_async(issuer, self.http()?)
            .await
            .map_err(|e| {
                tracing::warn!(error = %e, "OIDC discovery failed");
                ApiError::unavailable("The identity provider cannot be reached.")
            })?;
        *guard = Some((now, meta.clone()));
        Ok(meta)
    }
}

/// What the session remembers between login and callback.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Pending {
    state: String,
    nonce: String,
    verifier: String,
    return_to: String,
    step_up: bool,
}

/// The claims this module reads from the verified ID token.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IdClaims {
    /// Subject.
    pub sub: String,
    /// E-mail.
    pub email: Option<String>,
    /// Display name (`name`, else `preferred_username`).
    pub name: Option<String>,
    /// Group names from the configured claim.
    pub groups: Vec<String>,
    /// Authentication methods, when the provider states them.
    pub amr: Option<Vec<String>>,
    /// Issue time, Unix seconds.
    pub iat: Option<i64>,
    /// Time the user last authenticated, Unix seconds.
    pub auth_time: Option<i64>,
}

fn string_list(v: Option<&Value>) -> Option<Vec<String>> {
    match v? {
        Value::Array(items) => Some(
            items
                .iter()
                .filter_map(|i| i.as_str().map(str::to_owned))
                .collect(),
        ),
        Value::String(s) => Some(
            s.split([' ', ','])
                .filter(|p| !p.is_empty())
                .map(str::to_owned)
                .collect(),
        ),
        _ => None,
    }
}

/// Reads the claims from a JWT payload that the library has already
/// verified (signature, issuer, audience, expiry, nonce).
pub fn parse_claims(jwt: &str, groups_claim: &str) -> Option<IdClaims> {
    let payload = jwt.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    let text = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    Some(IdClaims {
        sub: text("sub")?,
        email: text("email"),
        name: text("name").or_else(|| text("preferred_username")),
        groups: string_list(v.get(groups_claim)).unwrap_or_default(),
        amr: string_list(v.get("amr")),
        iat: v.get("iat").and_then(Value::as_i64),
        auth_time: v.get("auth_time").and_then(Value::as_i64),
    })
}

/// The role a first login is provisioned with, from the provider's groups.
/// The highest matching group wins; no match means no access.
#[must_use]
pub fn role_from_groups(cfg: &OidcConfig, groups: &[String]) -> Option<StaffRole> {
    let has = |g: &str| !g.is_empty() && groups.iter().any(|x| x == g);
    if has(&cfg.admin_group) {
        Some(StaffRole::Admin)
    } else if has(&cfg.reviewer_group) {
        Some(StaffRole::Reviewer)
    } else if has(&cfg.viewer_group) {
        Some(StaffRole::Viewer)
    } else {
        None
    }
}

/// Whether the stated authentication methods show only a password. An
/// absent `amr` claim is not judged here: the provider's client policy
/// (`two_factor`) is the control, this is a second check.
#[must_use]
pub fn single_factor_only(amr: Option<&[String]>) -> bool {
    match amr {
        Some(methods) if !methods.is_empty() => methods.iter().all(|m| m == "pwd"),
        _ => false,
    }
}

/// A safe post-login target: a path on this host, never another origin.
#[must_use]
pub fn safe_return_to(raw: Option<&str>) -> String {
    match raw {
        Some(p)
            if p.starts_with('/')
                && !p.starts_with("//")
                && !p.contains('\\')
                && !p.chars().any(char::is_control) =>
        {
            p.to_owned()
        }
        _ => "/".to_owned(),
    }
}

fn found(location: &str) -> Response {
    match axum::http::HeaderValue::from_str(location) {
        Ok(v) => (
            StatusCode::FOUND,
            [
                (header::LOCATION, v),
                (
                    header::CACHE_CONTROL,
                    axum::http::HeaderValue::from_static("no-store"),
                ),
            ],
        )
            .into_response(),
        Err(_) => ApiError::internal("redirect target is not a valid header value").into_response(),
    }
}

fn rate_limit(st: &AdminState, req: &Request, now: OffsetDateTime) -> ApiResult<Option<String>> {
    let ip = crate::clientip::client_ip(
        req.headers(),
        crate::clientip::peer_ip(req),
        st.app.cfg.api.trusted_proxies,
    );
    if st
        .auth
        .limiter
        .allow(&crate::clientip::address_key(ip), now.unix_timestamp())
    {
        Ok(super::ip_hash(&st.auth.ip_key, ip))
    } else {
        Err(ApiError::rate_limited(60))
    }
}

fn client_parts(
    cfg: &OidcConfig,
    secret: &str,
) -> ApiResult<(ClientId, Option<ClientSecret>, RedirectUrl)> {
    let redirect = RedirectUrl::new(cfg.redirect_url.clone())
        .map_err(|e| ApiError::internal(format!("oidc.redirect_url: {e}")))?;
    let secret = if secret.is_empty() {
        None
    } else {
        Some(ClientSecret::new(secret.to_owned()))
    };
    Ok((ClientId::new(cfg.client_id.clone()), secret, redirect))
}

fn session_err(e: impl std::fmt::Display) -> ApiError {
    tracing::warn!(error = %e, "session store error");
    ApiError::unavailable("The session store is temporarily unavailable.")
}

/// `GET /admin/api/v1/auth/login?return_to=`: starts the flow and redirects
/// to the provider. Called again by a logged-in user it is a step-up.
pub async fn login(
    State(st): State<AdminState>,
    session: Session,
    Query(q): Query<HashMap<String, String>>,
    req: Request,
) -> Response {
    let limited = rate_limit(&st, &req, st.app.clock.now());
    drop(req);
    match login_inner(&st, &session, &q, limited).await {
        Ok(r) => r,
        Err(e) => e.into_response(),
    }
}

async fn login_inner(
    st: &AdminState,
    session: &Session,
    q: &HashMap<String, String>,
    limited: ApiResult<Option<String>>,
) -> ApiResult<Response> {
    let now = st.app.clock.now();
    limited?;
    let return_to = safe_return_to(q.get("return_to").map(String::as_str));
    if bypass_sub(st).is_some() {
        return Ok(found(&return_to));
    }
    let cfg = &st.app.cfg.oidc;
    let meta = st.auth.provider(cfg, now).await?;
    let (client_id, secret, redirect) =
        client_parts(cfg, st.app.cfg.secrets.oidc_client_secret.expose())?;
    let client =
        CoreClient::from_provider_metadata(meta, client_id, secret).set_redirect_uri(redirect);
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let step_up = session
        .get::<uuid::Uuid>(K_STAFF)
        .await
        .map_err(session_err)?
        .is_some();
    let mut request = client
        .authorize_url(
            CoreAuthenticationFlow::AuthorizationCode,
            CsrfToken::new_random,
            Nonce::new_random,
        )
        .set_pkce_challenge(challenge);
    for scope in cfg.scopes.iter().filter(|s| s.as_str() != "openid") {
        request = request.add_scope(Scope::new(scope.clone()));
    }
    if step_up {
        request = request.add_extra_param("prompt", "login");
    }
    let (url, state, nonce) = request.url();
    let pending = Pending {
        state: state.secret().clone(),
        nonce: nonce.secret().clone(),
        verifier: verifier.secret().clone(),
        return_to,
        step_up,
    };
    session
        .insert(K_PENDING, pending)
        .await
        .map_err(session_err)?;
    Ok(found(url.as_str()))
}

/// `GET /admin/api/v1/auth/callback?code&state`: finishes the flow, creates
/// the session and redirects to `return_to`.
pub async fn callback(
    State(st): State<AdminState>,
    session: Session,
    Query(q): Query<HashMap<String, String>>,
    req: Request,
) -> Response {
    let limited = rate_limit(&st, &req, st.app.clock.now());
    drop(req);
    match callback_inner(&st, &session, &q, limited).await {
        Ok(r) => r,
        Err(e) => e.into_response(),
    }
}

async fn deny(st: &AdminState, sub: Option<&str>, reason: &str, ip_hash: Option<&str>) -> ApiError {
    metrics::counter!("bb_admin_logins_total", "outcome" => "denied").increment(1);
    let entry = AuditEntry::new(audit::actor::system("auth"), "auth.denied")
        .payload(json!({ "sub": sub, "reason": reason, "ip_hash": ip_hash }));
    match bb_db::acquire(&st.app.admin_pool).await {
        Ok(mut conn) => {
            if let Err(e) = audit::append(&mut conn, &entry).await {
                tracing::error!(error = %e, "could not audit a denied login");
            }
        }
        Err(e) => tracing::error!(error = %e, "could not audit a denied login"),
    }
    ApiError::forbidden("This account may not use the console.")
        .with_extra(json!({ "code": "login_denied", "reason": reason }))
}

async fn callback_inner(
    st: &AdminState,
    session: &Session,
    q: &HashMap<String, String>,
    limited: ApiResult<Option<String>>,
) -> ApiResult<Response> {
    let now = st.app.clock.now();
    let ip_hash = limited?;
    let cfg = &st.app.cfg.oidc;
    let pending: Option<Pending> = session.remove(K_PENDING).await.map_err(session_err)?;
    let Some(pending) = pending else {
        return Err(ApiError::bad_request(
            "No login is in progress for this browser. Start again.",
        ));
    };
    if let Some(err) = q.get("error") {
        tracing::info!(error = %err, "the provider refused the login");
        return Err(deny(st, None, "provider_error", ip_hash.as_deref()).await);
    }
    let (Some(code), Some(state)) = (q.get("code"), q.get("state")) else {
        return Err(ApiError::bad_request("The callback needs code and state."));
    };
    if !tokens_equal(state, &pending.state) {
        return Err(ApiError::bad_request(
            "The login state does not match. Start again.",
        ));
    }

    let meta = st.auth.provider(cfg, now).await?;
    let (client_id, secret, redirect) =
        client_parts(cfg, st.app.cfg.secrets.oidc_client_secret.expose())?;
    let client =
        CoreClient::from_provider_metadata(meta, client_id, secret).set_redirect_uri(redirect);
    let token = client
        .exchange_code(AuthorizationCode::new(code.clone()))
        .map_err(|e| ApiError::internal(format!("the provider has no token endpoint: {e}")))?
        .set_pkce_verifier(PkceCodeVerifier::new(pending.verifier.clone()))
        .request_async(st.auth.http()?)
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, "OIDC code exchange failed");
            ApiError::bad_request("The login could not be completed. Start again.")
        })?;
    let Some(id_token) = token.id_token() else {
        return Err(ApiError::bad_request("The provider sent no ID token."));
    };
    // Signature, issuer, audience, expiry and nonce are checked here.
    let nonce = Nonce::new(pending.nonce.clone());
    if let Err(e) = id_token.claims(&client.id_token_verifier(), &nonce) {
        tracing::warn!(error = %e, "ID token rejected");
        return Err(deny(st, None, "invalid_id_token", ip_hash.as_deref()).await);
    }
    // UNVERIFIED: `IdToken` serialises as its compact JWT string.
    let jwt = serde_json::to_value(id_token)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    let Some(claims) = parse_claims(&jwt, &cfg.groups_claim) else {
        return Err(deny(st, None, "unreadable_claims", ip_hash.as_deref()).await);
    };
    if claims
        .iat
        .is_some_and(|iat| (now.unix_timestamp() - iat).abs() > IAT_SKEW_SECS)
    {
        return Err(deny(st, Some(&claims.sub), "iat_skew", ip_hash.as_deref()).await);
    }
    if st.app.cfg.profile.is_live() && single_factor_only(claims.amr.as_deref()) {
        return Err(deny(st, Some(&claims.sub), "single_factor", ip_hash.as_deref()).await);
    }
    if pending.step_up
        && claims
            .auth_time
            .is_some_and(|t| now.unix_timestamp() - t > super::STEP_UP_SECS + IAT_SKEW_SECS)
    {
        return Err(deny(
            st,
            Some(&claims.sub),
            "stale_authentication",
            ip_hash.as_deref(),
        )
        .await);
    }

    let previous: Option<uuid::Uuid> = session.get(K_STAFF).await.map_err(session_err)?;
    let mut tx = bb_db::begin(&st.app.admin_pool).await?;
    let existing = staff::get_by_sub(&mut tx, &claims.sub).await?;
    let user: StaffUser = match existing {
        Some(u) if u.active => u,
        Some(_) => {
            drop(tx);
            return Err(deny(st, Some(&claims.sub), "inactive", ip_hash.as_deref()).await);
        }
        None => {
            // R-01: roles live in `staff_user`. The provider's groups only
            // decide the role a user is created with on first login.
            let Some(role) = role_from_groups(cfg, &claims.groups) else {
                drop(tx);
                return Err(deny(st, Some(&claims.sub), "no_group", ip_hash.as_deref()).await);
            };
            let new = NewStaff {
                oidc_sub: claims.sub.clone(),
                email: claims.email.clone(),
                display_name: claims.name.clone(),
                role,
            };
            let u = staff::insert(&mut tx, &new).await?;
            audit::append(
                &mut tx,
                &AuditEntry::new(audit::actor::system("auth"), "staff.create")
                    .target("staff_user", u.id)
                    .payload(json!({ "role": role.as_str(), "provisioned_from": "oidc_groups" })),
            )
            .await?;
            u
        }
    };
    staff::record_login(
        &mut tx,
        user.id,
        claims.email.as_deref(),
        claims.name.as_deref(),
        now,
    )
    .await?;
    let step_up = previous == Some(user.id.0);
    audit::append(
        &mut tx,
        &AuditEntry::new(
            audit::actor::staff(user.id),
            if step_up { "auth.stepup" } else { "auth.login" },
        )
        .target("staff_user", user.id)
        .payload(json!({ "ip_hash": ip_hash })),
    )
    .await?;
    bb_db::commit(tx).await?;

    // A new session ID at every login (session fixation).
    session.cycle_id().await.map_err(session_err)?;
    let csrf = hex::encode(crate::entropy::random_bytes::<32>());
    session
        .insert(K_STAFF, user.id.0)
        .await
        .map_err(session_err)?;
    session
        .insert(K_LOGIN_AT, now.unix_timestamp())
        .await
        .map_err(session_err)?;
    session
        .insert(K_LAST_SEEN, now.unix_timestamp())
        .await
        .map_err(session_err)?;
    session.insert(K_CSRF, csrf).await.map_err(session_err)?;
    metrics::counter!("bb_admin_logins_total", "outcome" => "ok").increment(1);
    Ok(found(&pending.return_to))
}

/// `GET /admin/api/v1/auth/me`: the current user, the CSRF token and the
/// permissions the console uses to hide controls.
pub async fn me(Extension(actor): Extension<Actor>) -> Json<Value> {
    Json(json!({
        "id": actor.staff.id,
        "display_name": actor.staff.display_name,
        "email": actor.staff.email,
        "role": actor.staff.role.as_str(),
        "csrf_token": actor.csrf_token,
        "login_at": bb_core::time::rfc3339(actor.login_at),
        "step_up_until": bb_core::time::rfc3339(actor.login_at + time::Duration::seconds(super::STEP_UP_SECS)),
        "permissions": permissions::names(actor.staff.role),
        "dev_bypass": actor.bypass,
    }))
}

/// `POST /admin/api/v1/auth/logout`: deletes the server-side session and
/// clears the cookie. The console then sends the browser to the provider's
/// logout URL.
pub async fn logout(
    State(st): State<AdminState>,
    session: Session,
    Extension(actor): Extension<Actor>,
) -> Response {
    let entry = AuditEntry::new(actor.audit_actor(), "auth.logout")
        .target("staff_user", actor.staff.id)
        .payload(json!({ "ip_hash": actor.ip_hash }));
    let audited = async {
        let mut conn = bb_db::acquire(&st.app.admin_pool).await?;
        audit::append(&mut conn, &entry).await
    }
    .await;
    if let Err(e) = audited {
        return ApiError::from(e).into_response();
    }
    if let Err(e) = session.flush().await {
        return session_err(e).into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jwt(payload: &Value) -> String {
        format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(payload.to_string()))
    }

    #[test]
    fn claims_are_read_from_the_payload() {
        let token = jwt(
            &json!({ "sub": "u1", "email": "a@example.org", "preferred_username": "anna",
                                  "groups": ["bl-reviewers", "other"], "amr": ["pwd", "otp"], "iat": 100 }),
        );
        let c = parse_claims(&token, "groups").unwrap_or_default();
        assert_eq!(c.sub, "u1");
        assert_eq!(c.name.as_deref(), Some("anna"));
        assert_eq!(c.groups, vec!["bl-reviewers", "other"]);
        assert_eq!(c.iat, Some(100));
        assert!(!single_factor_only(c.amr.as_deref()));
        assert!(parse_claims("garbage", "groups").is_none());
        assert!(parse_claims(&jwt(&json!({ "email": "x" })), "groups").is_none());
    }

    #[test]
    fn single_factor_detection() {
        assert!(single_factor_only(Some(&["pwd".to_owned()])));
        assert!(!single_factor_only(Some(&[
            "pwd".to_owned(),
            "mfa".to_owned()
        ])));
        assert!(!single_factor_only(None));
    }

    #[test]
    fn return_to_stays_on_this_host() {
        assert_eq!(safe_return_to(Some("/queue?tier=4")), "/queue?tier=4");
        assert_eq!(safe_return_to(Some("//evil.test")), "/");
        assert_eq!(safe_return_to(Some("https://evil.test")), "/");
        assert_eq!(safe_return_to(Some("/\\evil")), "/");
        assert_eq!(safe_return_to(None), "/");
    }
}
