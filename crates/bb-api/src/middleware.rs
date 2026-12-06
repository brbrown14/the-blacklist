//! Middleware shared by both routers: request IDs, request metrics, host
//! separation (G-11), security headers, the request timeout and the
//! `problem+json` finishing step.
//!
//! Order on the assembled application, outermost first (see `main.rs`):
//! [`request_context`] → compression → [`problem_type_layer`] →
//! [`security_headers`] → [`host_gate`] → routes.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use bb_core::config::Config;
use serde_json::{json, Value};
use tracing::Instrument;

use crate::error::ApiError;
use crate::public::ratelimit;

/// The ID of the current request, stored in the request extensions and
/// echoed as `X-Request-Id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestId(pub String);

/// State of the global middleware.
#[derive(Debug, Clone)]
pub struct GlobalCtx {
    /// Validated configuration.
    pub cfg: Arc<Config>,
}

const X_REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

/// Longest request target accepted (`api-spec.md`, "Limits").
pub const MAX_URL_BYTES: usize = 2048;

/// Content-Security-Policy of HTML documents (`security.md`, Caddy outline).
pub const HTML_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
                            font-src 'self'; connect-src 'self'; form-action 'self'; base-uri 'none'; \
                            frame-ancestors 'none'";
/// Content-Security-Policy of everything that is not a document.
pub const API_CSP: &str = "default-src 'none'; frame-ancestors 'none'";

// ---------------------------------------------------------------------------
// Surfaces
// ---------------------------------------------------------------------------

/// Which hostname a path belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// `/healthz`, `/readyz`: answered on every host.
    Health,
    /// `/metrics`: answered only when addressed by neither public nor admin
    /// hostname (the internal scrape).
    Metrics,
    /// `/admin/…` and `/auth/…`: admin hostname only.
    Admin,
    /// Everything else: public hostname only.
    Public,
}

/// Classifies a request path.
#[must_use]
pub fn surface_of(path: &str) -> Surface {
    if path == "/healthz" || path == "/readyz" {
        Surface::Health
    } else if path == "/metrics" {
        Surface::Metrics
    } else if path == "/admin"
        || path == "/auth"
        || path.starts_with("/admin/")
        || path.starts_with("/auth/")
    {
        Surface::Admin
    } else {
        Surface::Public
    }
}

/// Splits `host[:port]` into the host name and whether a port was given.
/// IPv6 literals lose their brackets: `[::1]:8000` → (`::1`, true).
fn split_port(host: &str) -> (&str, bool) {
    if let Some(rest) = host.strip_prefix('[') {
        return match rest.split_once(']') {
            Some((name, tail)) => (name, tail.len() > 1 && tail.starts_with(':')),
            None => (rest, false),
        };
    }
    match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
            (name, true)
        }
        _ => (host, false),
    }
}

/// Whether a request's `Host` names the configured hostname. Ports are
/// ignored unless both sides carry one.
#[must_use]
pub fn host_matches(request_host: &str, configured: &str) -> bool {
    let (req, cfg) = (
        request_host.trim().trim_end_matches('.'),
        configured.trim().trim_end_matches('.'),
    );
    if req.is_empty() || cfg.is_empty() {
        return false;
    }
    if req.eq_ignore_ascii_case(cfg) {
        return true;
    }
    let ((req_name, req_port), (cfg_name, cfg_port)) = (split_port(req), split_port(cfg));
    !(req_port && cfg_port) && req_name.eq_ignore_ascii_case(cfg_name)
}

/// Whether a request for `path` addressed to `host` may be served.
#[must_use]
pub fn surface_allowed(path: &str, host: &str, public_host: &str, admin_host: &str) -> bool {
    let on_public = host_matches(host, public_host);
    let on_admin = host_matches(host, admin_host);
    match surface_of(path) {
        Surface::Health => true,
        Surface::Metrics => !on_public && !on_admin,
        Surface::Admin => on_admin,
        Surface::Public => on_public,
    }
}

fn request_host(req: &Request) -> String {
    req.headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
        .or_else(|| req.uri().authority().map(|a| a.as_str().to_owned()))
        .unwrap_or_default()
}

/// Host separation (G-11): unless `api.single_host` is set, admin and auth
/// paths answer only on `api.admin_host` and public paths only on
/// `api.public_host`; anything else is a 404.
pub async fn host_gate(State(ctx): State<GlobalCtx>, req: Request, next: Next) -> Response {
    let api = &ctx.cfg.api;
    if req.uri().path_and_query().map_or(0, |pq| pq.as_str().len()) > MAX_URL_BYTES {
        return ApiError::bad_request("The request URL is too long.").into_response();
    }
    if !api.single_host {
        let host = request_host(&req);
        if !surface_allowed(req.uri().path(), &host, &api.public_host, &api.admin_host) {
            return ApiError::not_found("No such resource.").into_response();
        }
    }
    next.run(req).await
}

// ---------------------------------------------------------------------------
// Request context
// ---------------------------------------------------------------------------

/// Low-cardinality route label for metrics and logs.
#[must_use]
pub fn route_label(method: &Method, path: &str) -> &'static str {
    match surface_of(path) {
        Surface::Health | Surface::Metrics => "ops",
        Surface::Admin => {
            if path.starts_with("/auth") {
                "auth"
            } else {
                "admin"
            }
        }
        Surface::Public => ratelimit::classify(method, path).map_or("other", |g| g.label()),
    }
}

/// Outermost middleware: assigns the request ID, opens the request span,
/// counts the request and sets `X-Request-Id` on the response.
pub async fn request_context(mut req: Request, next: Next) -> Response {
    let id = uuid::Uuid::now_v7().simple().to_string();
    req.extensions_mut().insert(RequestId(id.clone()));
    let label = route_label(req.method(), req.uri().path());
    let method = req.method().as_str().to_owned();
    let started = Instant::now();
    let span = tracing::info_span!("http", request_id = %id, method = %method, route = label);
    let mut resp = next.run(req).instrument(span).await;
    let status = resp.status();
    metrics::counter!("bb_http_requests_total", "route" => label, "status" => status.as_u16().to_string())
        .increment(1);
    metrics::histogram!("bb_http_request_duration_seconds", "route" => label)
        .record(started.elapsed().as_secs_f64());
    if status.is_server_error() {
        tracing::warn!(request_id = %id, route = label, status = status.as_u16(), "request failed");
    }
    if let Ok(v) = HeaderValue::from_str(&id) {
        resp.headers_mut().insert(X_REQUEST_ID, v);
    }
    resp
}

// ---------------------------------------------------------------------------
// Timeout
// ---------------------------------------------------------------------------

/// Request timeout: a handler that runs longer answers 503 with
/// `Retry-After` and is dropped.
pub async fn timeout(State(secs): State<u64>, req: Request, next: Next) -> Response {
    match tokio::time::timeout(Duration::from_secs(secs.max(1)), next.run(req)).await {
        Ok(resp) => resp,
        Err(_) => {
            ApiError::unavailable("The request took too long. Try again shortly.").into_response()
        }
    }
}

// ---------------------------------------------------------------------------
// Security headers
// ---------------------------------------------------------------------------

fn set_if_absent(headers: &mut HeaderMap, name: HeaderName, value: &'static str) {
    if !headers.contains_key(&name) {
        headers.insert(name, HeaderValue::from_static(value));
    }
}

fn is_html(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"))
}

/// Adds the security headers of `security.md` to a response's headers.
/// Headers a handler already set are left alone.
pub fn apply_security_headers(headers: &mut HeaderMap, path: &str, https: bool) {
    let csp = if is_html(headers) { HTML_CSP } else { API_CSP };
    set_if_absent(headers, header::CONTENT_SECURITY_POLICY, csp);
    set_if_absent(headers, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set_if_absent(headers, header::REFERRER_POLICY, "no-referrer");
    set_if_absent(headers, header::X_FRAME_OPTIONS, "DENY");
    set_if_absent(
        headers,
        HeaderName::from_static("permissions-policy"),
        "geolocation=(), camera=(), microphone=(), interest-cohort=()",
    );
    set_if_absent(
        headers,
        HeaderName::from_static("cross-origin-opener-policy"),
        "same-origin",
    );
    set_if_absent(
        headers,
        HeaderName::from_static("cross-origin-resource-policy"),
        "same-origin",
    );
    if https {
        set_if_absent(
            headers,
            header::STRICT_TRANSPORT_SECURITY,
            "max-age=63072000; includeSubDomains; preload",
        );
    }
    // API responses are never to be indexed (seo-prerender.md).
    if path.starts_with("/api/") || path.starts_with("/admin/") || path.starts_with("/auth/") {
        set_if_absent(headers, HeaderName::from_static("x-robots-tag"), "noindex");
    }
    headers.remove(header::SERVER);
}

/// Sets the security headers on every response. No CORS headers are sent:
/// the API is same-origin only.
pub async fn security_headers(State(ctx): State<GlobalCtx>, req: Request, next: Next) -> Response {
    let path = req.uri().path().to_owned();
    let https = ctx.cfg.api.scheme.eq_ignore_ascii_case("https");
    let mut resp = next.run(req).await;
    apply_security_headers(resp.headers_mut(), &path, https);
    resp
}

// ---------------------------------------------------------------------------
// problem+json
// ---------------------------------------------------------------------------

fn slug_for_status(status: StatusCode) -> &'static str {
    match status.as_u16() {
        404 => "not-found",
        410 => "gone",
        429 => "rate-limited",
        503 | 504 => "unavailable",
        s if s >= 500 => "internal",
        _ => "validation",
    }
}

/// Finishes a problem document: makes `type` absolute, and fills in
/// `instance` and `request_id`.
#[must_use]
pub fn finish_problem(
    mut doc: Value,
    public_origin: &str,
    instance: &str,
    request_id: &str,
) -> Value {
    if let Some(obj) = doc.as_object_mut() {
        let absolute = match obj.get("type").and_then(Value::as_str) {
            Some(t) if t.starts_with('/') => {
                Some(format!("{}{t}", public_origin.trim_end_matches('/')))
            }
            _ => None,
        };
        if let Some(t) = absolute {
            obj.insert("type".into(), json!(t));
        }
        obj.entry("instance").or_insert_with(|| json!(instance));
        obj.insert("request_id".into(), json!(request_id));
    }
    doc
}

fn problem_response(mut parts: axum::http::response::Parts, doc: &Value) -> Response {
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.remove(header::CONTENT_ENCODING);
    parts.headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/problem+json"),
    );
    if !parts.headers.contains_key(header::CACHE_CONTROL) {
        parts
            .headers
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    Response::from_parts(parts, Body::from(doc.to_string()))
}

/// The `problem_type_layer` that `error.rs` refers to. Every
/// `application/problem+json` response gets an absolute `type`
/// (`https://<public_host>/problems/<slug>`), its `instance` and the
/// `request_id`. Error responses that did not come from [`ApiError`] (axum's
/// own plain-text rejections, empty 404s and 405s) are turned into problem
/// documents too, so that API clients only ever see one error shape.
pub async fn problem_type_layer(
    State(ctx): State<GlobalCtx>,
    req: Request,
    next: Next,
) -> Response {
    let request_id = req
        .extensions()
        .get::<RequestId>()
        .map(|r| r.0.clone())
        .unwrap_or_default();
    let instance = req.uri().path().to_owned();
    let resp = next.run(req).await;
    let status = resp.status();
    if !(status.is_client_error() || status.is_server_error()) {
        return resp;
    }
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let origin = ctx.cfg.api.public_origin();
    if content_type.starts_with("application/problem+json") {
        let (parts, body) = resp.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 256 * 1024).await else {
            return ApiError::internal("problem body could not be read").into_response();
        };
        return match serde_json::from_slice::<Value>(&bytes) {
            Ok(doc) => {
                problem_response(parts, &finish_problem(doc, &origin, &instance, &request_id))
            }
            Err(_) => Response::from_parts(parts, Body::from(bytes)),
        };
    }
    // Leave documents and structured bodies of other handlers alone.
    if !(content_type.is_empty() || content_type.starts_with("text/plain")) {
        return resp;
    }
    let (parts, body) = resp.into_parts();
    let text = match axum::body::to_bytes(body, 8 * 1024).await {
        Ok(bytes) => String::from_utf8_lossy(&bytes).trim().to_owned(),
        Err(_) => String::new(),
    };
    let title = status.canonical_reason().unwrap_or("Error");
    let detail = if text.is_empty() || status.is_server_error() {
        title.to_owned()
    } else {
        text
    };
    let doc = json!({
        "type": format!("/problems/{}", slug_for_status(status)),
        "title": title,
        "status": status.as_u16(),
        "detail": detail,
    });
    problem_response(parts, &finish_problem(doc, &origin, &instance, &request_id))
}

/// Fallback of the assembled application: a 404 problem document.
pub async fn not_found() -> Response {
    ApiError::not_found("No such resource.").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surfaces() {
        assert_eq!(surface_of("/healthz"), Surface::Health);
        assert_eq!(surface_of("/metrics"), Surface::Metrics);
        assert_eq!(surface_of("/admin/api/v1/queue"), Surface::Admin);
        assert_eq!(surface_of("/auth/login"), Surface::Admin);
        assert_eq!(surface_of("/api/v1/bands"), Surface::Public);
        assert_eq!(surface_of("/administrators"), Surface::Public);
        assert_eq!(surface_of("/band/x/y"), Surface::Public);
    }

    #[test]
    fn host_matching_ignores_case_and_ports() {
        assert!(host_matches("Example.org", "example.org"));
        assert!(host_matches("example.org:443", "example.org"));
        assert!(host_matches("example.org", "example.org:8000"));
        assert!(host_matches("localhost:8000", "localhost:8000"));
        assert!(!host_matches("localhost:8001", "localhost:8000"));
        assert!(!host_matches("admin.example.org", "example.org"));
        assert!(!host_matches("", "example.org"));
        assert!(host_matches("[::1]:8000", "[::1]"));
    }

    #[test]
    fn admin_paths_only_on_the_admin_host() {
        let (p, a) = ("example.org", "admin.example.org");
        assert!(!surface_allowed("/admin/api/v1/queue", "example.org", p, a));
        assert!(surface_allowed(
            "/admin/api/v1/queue",
            "admin.example.org",
            p,
            a
        ));
        assert!(surface_allowed("/auth/login", "admin.example.org", p, a));
        assert!(!surface_allowed("/api/v1/bands", "admin.example.org", p, a));
        assert!(surface_allowed("/api/v1/bands", "example.org", p, a));
        assert!(!surface_allowed("/api/v1/bands", "evil.test", p, a));
        assert!(surface_allowed("/healthz", "anything", p, a));
    }

    #[test]
    fn metrics_never_on_a_public_or_admin_hostname() {
        let (p, a) = ("example.org", "admin.example.org");
        assert!(!surface_allowed("/metrics", "example.org", p, a));
        assert!(!surface_allowed("/metrics", "admin.example.org", p, a));
        assert!(surface_allowed("/metrics", "api:8000", p, a));
    }

    #[test]
    fn problem_documents_get_absolute_types() {
        let doc = json!({"type": "/problems/not-found", "title": "Not found", "status": 404, "detail": "x"});
        let out = finish_problem(doc, "https://example.org", "/api/v1/bands/1", "rid");
        assert_eq!(out["type"], "https://example.org/problems/not-found");
        assert_eq!(out["instance"], "/api/v1/bands/1");
        assert_eq!(out["request_id"], "rid");
        let keep = finish_problem(
            json!({"type": "about:blank"}),
            "https://example.org",
            "/",
            "r",
        );
        assert_eq!(keep["type"], "about:blank");
    }

    #[test]
    fn html_gets_the_site_policy_and_api_paths_are_noindex() {
        let mut h = HeaderMap::new();
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        apply_security_headers(&mut h, "/band/x/y", true);
        assert_eq!(h.get(header::CONTENT_SECURITY_POLICY).unwrap(), HTML_CSP);
        assert!(h.contains_key(header::STRICT_TRANSPORT_SECURITY));
        assert!(!h.contains_key("x-robots-tag"));
        assert!(!h.contains_key("access-control-allow-origin"));

        let mut h = HeaderMap::new();
        apply_security_headers(&mut h, "/api/v1/meta", false);
        assert_eq!(h.get(header::CONTENT_SECURITY_POLICY).unwrap(), API_CSP);
        assert_eq!(h.get("x-robots-tag").unwrap(), "noindex");
        assert!(!h.contains_key(header::STRICT_TRANSPORT_SECURITY));
        assert_eq!(h.get(header::X_FRAME_OPTIONS).unwrap(), "DENY");
    }

    #[test]
    fn statuses_map_to_problem_slugs() {
        assert_eq!(slug_for_status(StatusCode::NOT_FOUND), "not-found");
        assert_eq!(slug_for_status(StatusCode::PAYLOAD_TOO_LARGE), "validation");
        assert_eq!(
            slug_for_status(StatusCode::TOO_MANY_REQUESTS),
            "rate-limited"
        );
        assert_eq!(
            slug_for_status(StatusCode::INTERNAL_SERVER_ERROR),
            "internal"
        );
        assert_eq!(
            slug_for_status(StatusCode::SERVICE_UNAVAILABLE),
            "unavailable"
        );
    }
}
