//! The one library error type (`cross-cutting-contracts.md`, "Errors").
//!
//! Libraries return [`Result<T>`]. Binaries use `anyhow` only at the top
//! level. The API maps each variant to an RFC 9457 problem document, and job
//! handlers map it to a [`crate::JobOutcome`].

use std::fmt::Display;

/// Library result alias.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Error returned by every library crate.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The thing asked for does not exist (or is hidden from the caller).
    #[error("not found: {0}")]
    NotFound(String),
    /// The request conflicts with current state (unique violation, stale
    /// `If-Match`, invalid state transition).
    #[error("conflict: {0}")]
    Conflict(String),
    /// The input is malformed or fails validation.
    #[error("invalid: {0}")]
    Invalid(String),
    /// A rate limit or budget was hit. `retry_after_secs` when known.
    #[error("rate limited: {message}")]
    RateLimited {
        /// What was limited.
        message: String,
        /// Seconds until a retry may succeed.
        retry_after_secs: Option<u64>,
    },
    /// The caller may not do this.
    #[error("forbidden: {0}")]
    Forbidden(String),
    /// A dependency failed: database, object store, model server, third-party
    /// site.
    #[error("upstream {service}: {message}")]
    Upstream {
        /// Short name of the dependency (`postgres`, `objstore`, `embed`, …).
        service: String,
        /// What went wrong.
        message: String,
        /// Whether trying again later can help.
        retryable: bool,
    },
    /// A bug or an unexpected condition.
    #[error("internal: {0}")]
    Internal(String),
}

impl Error {
    /// `NotFound` with a formatted message.
    pub fn not_found(what: impl Display) -> Self {
        Self::NotFound(what.to_string())
    }

    /// `Conflict` with a formatted message.
    pub fn conflict(what: impl Display) -> Self {
        Self::Conflict(what.to_string())
    }

    /// `Invalid` with a formatted message.
    pub fn invalid(what: impl Display) -> Self {
        Self::Invalid(what.to_string())
    }

    /// `Forbidden` with a formatted message.
    pub fn forbidden(what: impl Display) -> Self {
        Self::Forbidden(what.to_string())
    }

    /// `Internal` with a formatted message.
    pub fn internal(what: impl Display) -> Self {
        Self::Internal(what.to_string())
    }

    /// A retryable upstream failure.
    pub fn upstream(service: impl Into<String>, message: impl Display) -> Self {
        Self::Upstream {
            service: service.into(),
            message: message.to_string(),
            retryable: true,
        }
    }

    /// An upstream failure that retrying will not fix.
    pub fn upstream_fatal(service: impl Into<String>, message: impl Display) -> Self {
        Self::Upstream {
            service: service.into(),
            message: message.to_string(),
            retryable: false,
        }
    }

    /// `RateLimited` with an optional retry hint.
    pub fn rate_limited(message: impl Display, retry_after_secs: Option<u64>) -> Self {
        Self::RateLimited {
            message: message.to_string(),
            retry_after_secs,
        }
    }

    /// Whether a job that hit this error should be retried.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Upstream { retryable, .. } => *retryable,
            Self::RateLimited { .. } | Self::Conflict(_) | Self::Internal(_) => true,
            Self::NotFound(_) | Self::Invalid(_) | Self::Forbidden(_) => false,
        }
    }

    /// Stable machine name of the variant, used in metrics labels and logs.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "not_found",
            Self::Conflict(_) => "conflict",
            Self::Invalid(_) => "invalid",
            Self::RateLimited { .. } => "rate_limited",
            Self::Forbidden(_) => "forbidden",
            Self::Upstream { .. } => "upstream",
            Self::Internal(_) => "internal",
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Invalid(format!("json: {e}"))
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Upstream {
            service: "io".into(),
            message: e.to_string(),
            retryable: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryable_matrix() {
        assert!(Error::upstream("embed", "down").is_retryable());
        assert!(!Error::upstream_fatal("embed", "bad model").is_retryable());
        assert!(!Error::invalid("x").is_retryable());
        assert!(!Error::not_found("x").is_retryable());
        assert!(Error::rate_limited("x", Some(3)).is_retryable());
    }
}
