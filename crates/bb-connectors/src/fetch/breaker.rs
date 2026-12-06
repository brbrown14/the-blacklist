//! Circuit breaker rules (`fetch-layer.md`, "Circuit breaker"; ADR I-07).
//!
//! Pure functions: the state lives in `source_domain` (`blocked_until`,
//! `breaker_trips`, `enabled`) and, for the ten-minute signal window, in the
//! rate limiter's per-domain bucket.

use time::format_description::well_known::Rfc2822;
use time::OffsetDateTime;

/// Window in which block signals are counted, seconds.
pub const SIGNAL_WINDOW_SECS: u64 = 600;
/// Block signals within the window that open the breaker of a normal domain.
pub const SIGNALS_TO_OPEN: usize = 3;
/// Connection failures in a row that count as one block signal.
pub const CONN_ERRORS_TO_SIGNAL: u8 = 3;
/// Smallest pause a `Retry-After` causes, seconds.
pub const RETRY_AFTER_MIN_SECS: u64 = 60;
/// Largest pause a `Retry-After` causes, seconds.
pub const RETRY_AFTER_MAX_SECS: u64 = 24 * 3600;

/// What a block signal leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerAction {
    /// Counted; the breaker stays closed.
    Counted,
    /// The breaker opens.
    Open {
        /// How long it stays open, seconds.
        for_secs: u64,
        /// The new trip count.
        trips: i16,
    },
    /// The domain is disabled until an operator re-enables it.
    Disable {
        /// The new trip count.
        trips: i16,
    },
}

/// How long the breaker stays open on its `trips`-th trip, or `None` when
/// that trip disables the domain.
///
/// Normal domains: 1 h, 4 h, 16 h, 64 h, then disabled. Strict domains:
/// 24 h, 24 h, then disabled on the third trip.
#[must_use]
pub fn open_secs(trips: i16, strict: bool) -> Option<u64> {
    if strict {
        return (trips < 3).then_some(24 * 3600);
    }
    match trips {
        i16::MIN..=1 => Some(3600),
        2 => Some(4 * 3600),
        3 => Some(16 * 3600),
        4 => Some(64 * 3600),
        _ => None,
    }
}

/// Decides what a block signal does.
///
/// `signals_in_window` includes this signal. A strict domain, or a half-open
/// probe (`probing`), opens on the first signal.
#[must_use]
pub fn on_block_signal(
    signals_in_window: usize,
    trips_before: i16,
    strict: bool,
    probing: bool,
) -> BreakerAction {
    let threshold = if strict || probing {
        1
    } else {
        SIGNALS_TO_OPEN
    };
    if signals_in_window < threshold {
        return BreakerAction::Counted;
    }
    let trips = trips_before.saturating_add(1);
    match open_secs(trips, strict) {
        Some(for_secs) => BreakerAction::Open { for_secs, trips },
        None => BreakerAction::Disable { trips },
    }
}

/// Markers of a bot-challenge interstitial in a response body.
const CHALLENGE_MARKERS: &[&str] = &[
    "just a moment...",
    "cf-browser-verification",
    "challenge-platform",
    "cf-challenge",
    "attention required! | cloudflare",
    "checking your browser before accessing",
    "enable javascript and cookies to continue",
    "ddos protection by",
];

/// Whether a body looks like a bot-challenge interstitial. Only the first
/// 8 KiB are examined.
#[must_use]
pub fn is_challenge_body(body: &[u8]) -> bool {
    let head = &body[..body.len().min(8192)];
    let text = String::from_utf8_lossy(head).to_lowercase();
    CHALLENGE_MARKERS.iter().any(|m| text.contains(m))
}

/// Whether a response is a block signal: 403, 429, 451, or a 503 that
/// carries a challenge marker. A challenge is never answered or retried
/// with a different client.
#[must_use]
pub fn is_block_signal(status: u16, cf_mitigated: Option<&str>, body: &[u8]) -> bool {
    let challenge_header = cf_mitigated.is_some_and(|v| v.trim().eq_ignore_ascii_case("challenge"));
    match status {
        403 | 429 | 451 => true,
        503 => challenge_header || is_challenge_body(body),
        _ => challenge_header,
    }
}

/// Seconds a `Retry-After` header asks for (delta-seconds or an HTTP date),
/// clamped to 60 s – 24 h. `None` when the header is absent or unreadable.
#[must_use]
pub fn retry_after_secs(header: Option<&str>, now: OffsetDateTime) -> Option<u64> {
    let raw = header?.trim();
    let secs = if let Ok(n) = raw.parse::<u64>() {
        n
    } else {
        let at = OffsetDateTime::parse(raw, &Rfc2822).ok()?;
        u64::try_from((at - now).whole_seconds()).unwrap_or(0)
    };
    Some(secs.clamp(RETRY_AFTER_MIN_SECS, RETRY_AFTER_MAX_SECS))
}

/// Human name of a breaker state for `crawl status`.
#[must_use]
pub fn state_name(
    enabled: bool,
    blocked_until: Option<OffsetDateTime>,
    trips: i16,
    now: OffsetDateTime,
) -> &'static str {
    if !enabled {
        "disabled"
    } else if blocked_until.is_some_and(|t| t > now) {
        "open"
    } else if blocked_until.is_some() && trips > 0 {
        "half_open"
    } else {
        "closed"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn normal_domain_opens_on_the_third_signal() {
        assert_eq!(on_block_signal(1, 0, false, false), BreakerAction::Counted);
        assert_eq!(on_block_signal(2, 0, false, false), BreakerAction::Counted);
        assert_eq!(
            on_block_signal(3, 0, false, false),
            BreakerAction::Open {
                for_secs: 3600,
                trips: 1
            }
        );
    }

    #[test]
    fn open_durations_grow_then_disable() {
        assert_eq!(
            on_block_signal(3, 1, false, false),
            BreakerAction::Open {
                for_secs: 4 * 3600,
                trips: 2
            }
        );
        assert_eq!(
            on_block_signal(3, 2, false, false),
            BreakerAction::Open {
                for_secs: 16 * 3600,
                trips: 3
            }
        );
        assert_eq!(
            on_block_signal(3, 3, false, false),
            BreakerAction::Open {
                for_secs: 64 * 3600,
                trips: 4
            }
        );
        assert_eq!(
            on_block_signal(3, 4, false, false),
            BreakerAction::Disable { trips: 5 }
        );
    }

    #[test]
    fn strict_domain_opens_at_once_for_a_day_and_disables_on_the_third_trip() {
        assert_eq!(
            on_block_signal(1, 0, true, false),
            BreakerAction::Open {
                for_secs: 24 * 3600,
                trips: 1
            }
        );
        assert_eq!(
            on_block_signal(1, 1, true, false),
            BreakerAction::Open {
                for_secs: 24 * 3600,
                trips: 2
            }
        );
        assert_eq!(
            on_block_signal(1, 2, true, false),
            BreakerAction::Disable { trips: 3 }
        );
    }

    #[test]
    fn failed_probe_reopens_at_once() {
        assert_eq!(
            on_block_signal(1, 1, false, true),
            BreakerAction::Open {
                for_secs: 4 * 3600,
                trips: 2
            }
        );
    }

    #[test]
    fn block_signals() {
        assert!(is_block_signal(403, None, b""));
        assert!(is_block_signal(429, None, b""));
        assert!(is_block_signal(451, None, b""));
        assert!(!is_block_signal(
            503,
            None,
            b"Service temporarily unavailable"
        ));
        assert!(is_block_signal(503, Some("challenge"), b""));
        assert!(is_block_signal(
            503,
            None,
            b"<html><title>Just a moment...</title>"
        ));
        assert!(!is_block_signal(200, None, b"<html>fine</html>"));
        assert!(!is_block_signal(404, None, b""));
    }

    #[test]
    fn retry_after_is_clamped() {
        let now = datetime!(2026-12-01 12:00 UTC);
        assert_eq!(retry_after_secs(Some("5"), now), Some(60));
        assert_eq!(retry_after_secs(Some("120"), now), Some(120));
        assert_eq!(retry_after_secs(Some("9999999"), now), Some(24 * 3600));
        assert_eq!(retry_after_secs(Some("soon"), now), None);
        assert_eq!(retry_after_secs(None, now), None);
    }

    #[test]
    fn state_names() {
        let now = datetime!(2026-12-01 12:00 UTC);
        assert_eq!(state_name(true, None, 0, now), "closed");
        assert_eq!(
            state_name(true, Some(datetime!(2026-12-01 13:00 UTC)), 1, now),
            "open"
        );
        assert_eq!(
            state_name(true, Some(datetime!(2026-12-01 11:00 UTC)), 1, now),
            "half_open"
        );
        assert_eq!(state_name(false, None, 5, now), "disabled");
    }
}
