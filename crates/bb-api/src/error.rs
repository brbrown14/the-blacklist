//! The API error type: an RFC 9457 `application/problem+json` document.
//!
//! Shared by the public and the admin routers. Handlers return
//! [`ApiResult<T>`]; `?` works on `bb_core::Result` through
//! `From<bb_core::Error>`.

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::{json, Value};

/// One field-level validation error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldError {
    /// Field path, e.g. `body` or `evidence_urls[2]`.
    pub field: String,
    /// Stable code, e.g. `required`, `too_long`, `invalid_url`.
    pub code: String,
    /// Human message.
    pub message: String,
}

impl FieldError {
    /// A field error.
    pub fn new(
        field: impl Into<String>,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            field: field.into(),
            code: code.into(),
            message: message.into(),
        }
    }
}

/// An error response.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    /// HTTP status.
    pub status: StatusCode,
    /// Problem slug; the `type` is `https://<public_host>/problems/<slug>`
    /// (the host is filled in by the `problem_type_layer` middleware; until
    /// then it is the relative `/problems/<slug>`).
    pub slug: &'static str,
    /// Short title.
    pub title: &'static str,
    /// Detail safe to show to the caller.
    pub detail: String,
    /// Field errors (validation only).
    pub errors: Vec<FieldError>,
    /// `Retry-After` seconds (429 and 503).
    pub retry_after: Option<u64>,
    /// Extra members merged into the problem document.
    pub extra: Option<Value>,
}

/// Handler result.
pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    /// A problem with the given status, slug and title.
    pub fn new(
        status: StatusCode,
        slug: &'static str,
        title: &'static str,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            status,
            slug,
            title,
            detail: detail.into(),
            errors: Vec::new(),
            retry_after: None,
            extra: None,
        }
    }

    /// 404.
    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not-found", "Not found", detail)
    }

    /// 410.
    pub fn gone(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::GONE, "gone", "Gone", detail)
    }

    /// 400 without field errors.
    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "validation",
            "Invalid request",
            detail,
        )
    }

    /// 422 with field errors.
    pub fn validation(errors: Vec<FieldError>) -> Self {
        let mut e = Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation",
            "Invalid request",
            "One or more fields are invalid.",
        );
        e.errors = errors;
        e
    }

    /// 401.
    pub fn unauthorized(slug: &'static str, detail: impl Into<String>) -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            slug,
            "Authentication required",
            detail,
        )
    }

    /// 403.
    pub fn forbidden(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", "Forbidden", detail)
    }

    /// 409.
    pub fn conflict(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "conflict", "Conflict", detail)
    }

    /// 412 (`If-Match` did not match).
    pub fn precondition_failed(detail: impl Into<String>) -> Self {
        Self::new(
            StatusCode::PRECONDITION_FAILED,
            "precondition-failed",
            "Precondition failed",
            detail,
        )
    }

    /// 428 (`If-Match` missing).
    pub fn precondition_required(detail: impl Into<String>) -> Self {
        Self::new(
            StatusCode::PRECONDITION_REQUIRED,
            "precondition-required",
            "Precondition required",
            detail,
        )
    }

    /// 429.
    pub fn rate_limited(retry_after_secs: u64) -> Self {
        let mut e = Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate-limited",
            "Too many requests",
            "Slow down and try again later.",
        );
        e.retry_after = Some(retry_after_secs.max(1));
        e
    }

    /// 403 asking for a proof-of-work challenge.
    #[allow(dead_code)] // not raised by any handler yet
    pub fn challenge_required() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "challenge-required",
            "Challenge required",
            "Solve a challenge from /api/v1/challenge and resend.",
        )
    }

    /// 403 for a wrong or expired challenge solution.
    #[allow(dead_code)] // not raised by any handler yet
    pub fn challenge_invalid(detail: impl Into<String>) -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "challenge-invalid",
            "Challenge invalid",
            detail,
        )
    }

    /// 503.
    pub fn unavailable(detail: impl Into<String>) -> Self {
        let mut e = Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "Temporarily unavailable",
            detail,
        );
        e.retry_after = Some(30);
        e
    }

    /// 500. The detail is logged, not returned.
    pub fn internal(detail: impl std::fmt::Display) -> Self {
        tracing::error!(error = %detail, "internal error");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "Internal error",
            "Something went wrong on our side.",
        )
    }

    /// Adds extra members to the problem document.
    #[must_use]
    pub fn with_extra(mut self, extra: Value) -> Self {
        self.extra = Some(extra);
        self
    }
}

impl From<bb_core::Error> for ApiError {
    fn from(e: bb_core::Error) -> Self {
        use bb_core::Error as E;
        match e {
            E::NotFound(what) => Self::not_found(format!("{what} was not found.")),
            E::Conflict(msg) => Self::conflict(msg),
            E::Invalid(msg) => Self::bad_request(msg),
            E::Forbidden(msg) => Self::forbidden(msg),
            E::RateLimited {
                retry_after_secs, ..
            } => Self::rate_limited(retry_after_secs.unwrap_or(30)),
            E::Upstream {
                service, message, ..
            } => {
                tracing::warn!(service = %service, error = %message, "upstream error");
                Self::unavailable("A dependency is temporarily unavailable.")
            }
            E::Internal(msg) => Self::internal(msg),
        }
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}: {}", self.status.as_u16(), self.slug, self.detail)
    }
}

impl std::error::Error for ApiError {}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = json!({
            "type": format!("/problems/{}", self.slug),
            "title": self.title,
            "status": self.status.as_u16(),
            "detail": self.detail,
        });
        if let Some(obj) = body.as_object_mut() {
            if !self.errors.is_empty() {
                obj.insert("errors".into(), json!(self.errors));
            }
            if let Some(Value::Object(extra)) = self.extra {
                for (k, v) in extra {
                    obj.entry(k).or_insert(v);
                }
            }
        }
        let mut resp = (self.status, body.to_string()).into_response();
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        if let Some(secs) = self.retry_after {
            if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
                resp.headers_mut().insert(header::RETRY_AFTER, v);
            }
        }
        resp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_errors_map_to_statuses() {
        assert_eq!(
            ApiError::from(bb_core::Error::not_found("band x")).status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            ApiError::from(bb_core::Error::conflict("dup")).status,
            StatusCode::CONFLICT
        );
        assert_eq!(
            ApiError::from(bb_core::Error::invalid("bad")).status,
            StatusCode::BAD_REQUEST
        );
        let rl = ApiError::from(bb_core::Error::rate_limited("slow", Some(7)));
        assert_eq!(
            (rl.status, rl.retry_after),
            (StatusCode::TOO_MANY_REQUESTS, Some(7))
        );
    }
}
