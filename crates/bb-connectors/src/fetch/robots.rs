//! robots.txt handling (RFC 9309; `fetch-layer.md`, "robots.txt handling").
//!
//! | Fetch result | Meaning |
//! |---|---|
//! | 2xx | Parse with `texting_robots`, evaluate for our product token (rules for `*` apply when the token has no group) |
//! | 4xx except 429 | No restrictions ("unavailable") |
//! | 5xx, 429, timeout, network error | Disallow everything ("unreachable") until it can be read |

use bb_db::repo::source::RobotsRow;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use url::Url;

/// Status stored in `robots_cache` when the fetch failed without an HTTP
/// status (timeout, connection error).
pub const STATUS_UNREACHABLE: i16 = 0;
/// A crawl-delay above this disables the domain for a human to look at.
pub const MAX_CRAWL_DELAY_MS: u64 = 120_000;
/// Body cap for robots.txt, bytes.
pub const ROBOTS_BODY_CAP: u64 = 500 * 1024;
/// An unreachable robots.txt is tried again after this long, not after the
/// full cache lifetime.
pub const UNREACHABLE_RETRY_SECS: i64 = 3600;

/// What a cached robots.txt means for the origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RobotsRules {
    /// No restrictions (robots.txt does not exist).
    AllowAll,
    /// Everything is disallowed (robots.txt could not be read).
    DisallowAll,
    /// Rules to evaluate.
    Parsed(String),
}

/// Maps a robots.txt fetch result to rules.
#[must_use]
pub fn classify(status: i16, body: Option<&str>) -> RobotsRules {
    match status {
        200..=299 => RobotsRules::Parsed(body.unwrap_or_default().to_owned()),
        429 => RobotsRules::DisallowAll,
        400..=499 => RobotsRules::AllowAll,
        _ => RobotsRules::DisallowAll,
    }
}

/// A robots.txt in force for one origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RobotsState {
    /// The rules.
    pub rules: RobotsRules,
    /// SHA-256 (hex) of the body, recorded in the snapshot sidecar.
    pub hash: Option<String>,
    /// `Crawl-delay` for our token, in milliseconds.
    pub crawl_delay_ms: Option<u64>,
    /// When it was fetched.
    pub fetched_at: OffsetDateTime,
    /// HTTP status of the fetch (0 = unreachable).
    pub status: i16,
}

impl RobotsState {
    /// Builds the state from a cache row.
    #[must_use]
    pub fn from_row(row: &RobotsRow, token: &str) -> Self {
        let rules = classify(row.status, row.body.as_deref());
        let (hash, crawl_delay_ms) = match &rules {
            RobotsRules::Parsed(body) => (
                Some(hex::encode(Sha256::digest(body.as_bytes()))),
                crawl_delay_ms(body, token),
            ),
            _ => (None, None),
        };
        Self {
            rules,
            hash,
            crawl_delay_ms,
            fetched_at: row.fetched_at,
            status: row.status,
        }
    }

    /// Whether the cached copy may still be used at `now`.
    #[must_use]
    pub fn is_fresh(&self, now: OffsetDateTime, ttl_secs: u64) -> bool {
        let age = (now - self.fetched_at).whole_seconds();
        let ttl = i64::try_from(ttl_secs).unwrap_or(i64::MAX);
        let limit = if self.rules == RobotsRules::DisallowAll {
            UNREACHABLE_RETRY_SECS.min(ttl)
        } else {
            ttl
        };
        age >= 0 && age < limit
    }

    /// Whether `url` may be fetched.
    #[must_use]
    pub fn allows(&self, token: &str, url: &Url) -> bool {
        match &self.rules {
            RobotsRules::AllowAll => true,
            RobotsRules::DisallowAll => false,
            RobotsRules::Parsed(body) => parsed_allows(body, token, url.as_str()),
        }
    }
}

// UNVERIFIED: texting_robots 0.2 — `Robot::new(agent, &[u8])`,
// `Robot::allowed(&str)` and the public field `delay: Option<f32>`.
fn parsed_allows(body: &str, token: &str, url: &str) -> bool {
    match texting_robots::Robot::new(token, body.as_bytes()) {
        Ok(robot) => robot.allowed(url),
        // A file we cannot read is treated like one we could not fetch.
        Err(_) => false,
    }
}

/// `Crawl-delay` for our token, in milliseconds.
// UNVERIFIED: see `parsed_allows`.
#[must_use]
pub fn crawl_delay_ms(body: &str, token: &str) -> Option<u64> {
    let robot = texting_robots::Robot::new(token, body.as_bytes()).ok()?;
    let secs = robot.delay?;
    if !secs.is_finite() || secs <= 0.0 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ms = (f64::from(secs) * 1000.0).round().min(1.0e12) as u64;
    Some(ms)
}

/// The delay in force: the larger of the domain's floor and the crawl-delay.
/// `None` when the crawl-delay is above the 120-second ceiling, in which
/// case the domain is disabled and a person decides.
#[must_use]
pub fn effective_delay_ms(domain_delay_ms: u64, crawl_delay_ms: Option<u64>) -> Option<u64> {
    match crawl_delay_ms {
        Some(d) if d > MAX_CRAWL_DELAY_MS => None,
        Some(d) => Some(domain_delay_ms.max(d)),
        None => Some(domain_delay_ms),
    }
}

/// The robots.txt product token: the User-Agent product without its version.
#[must_use]
pub fn product_token(user_agent_product: &str) -> String {
    let token = user_agent_product
        .split('/')
        .next()
        .unwrap_or_default()
        .trim();
    if token.is_empty() {
        "TheBlacklistBot".to_owned()
    } else {
        token.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    const TOKEN: &str = "TheBlacklistBot";

    fn state(status: i16, body: Option<&str>) -> RobotsState {
        let row = RobotsRow {
            origin: "https://example.com".into(),
            body: body.map(str::to_owned),
            status,
            fetched_at: datetime!(2026-12-01 00:00 UTC),
        };
        RobotsState::from_row(&row, TOKEN)
    }

    fn url(path: &str) -> Url {
        Url::parse(&format!("https://example.com{path}")).unwrap()
    }

    #[test]
    fn status_classes_follow_rfc_9309() {
        assert!(state(404, None).allows(TOKEN, &url("/anything")));
        assert!(state(403, None).allows(TOKEN, &url("/anything")));
        assert!(!state(500, None).allows(TOKEN, &url("/anything")));
        assert!(!state(503, None).allows(TOKEN, &url("/anything")));
        assert!(!state(429, None).allows(TOKEN, &url("/anything")));
        assert!(!state(STATUS_UNREACHABLE, None).allows(TOKEN, &url("/anything")));
    }

    #[test]
    fn rules_for_star_apply_without_a_group_for_the_token() {
        let s = state(200, Some("User-agent: *\nDisallow: /private/\nAllow: /\n"));
        assert!(s.allows(TOKEN, &url("/bands/x/1")));
        assert!(!s.allows(TOKEN, &url("/private/x")));
        assert!(s.hash.is_some());
    }

    #[test]
    fn a_group_for_the_token_wins() {
        let body = "User-agent: *\nAllow: /\n\nUser-agent: TheBlacklistBot\nDisallow: /\n";
        let s = state(200, Some(body));
        assert!(!s.allows(TOKEN, &url("/bands/x/1")));
        assert!(s.allows("OtherBot", &url("/bands/x/1")));
    }

    #[test]
    fn empty_file_allows_everything() {
        assert!(state(200, Some("")).allows(TOKEN, &url("/a")));
    }

    #[test]
    fn crawl_delay_and_ceiling() {
        let s = state(200, Some("User-agent: *\nCrawl-delay: 10\nDisallow:\n"));
        assert_eq!(s.crawl_delay_ms, Some(10_000));
        assert_eq!(effective_delay_ms(5000, s.crawl_delay_ms), Some(10_000));
        assert_eq!(effective_delay_ms(15_000, Some(10_000)), Some(15_000));
        assert_eq!(effective_delay_ms(5000, Some(600_000)), None);
        assert_eq!(effective_delay_ms(5000, None), Some(5000));
    }

    #[test]
    fn freshness() {
        let ok = state(200, Some(""));
        assert!(ok.is_fresh(datetime!(2026-12-01 23:00 UTC), 24 * 3600));
        assert!(!ok.is_fresh(datetime!(2026-12-02 00:00:01 UTC), 24 * 3600));
        let unreachable = state(503, None);
        assert!(unreachable.is_fresh(datetime!(2026-12-01 00:30 UTC), 24 * 3600));
        assert!(!unreachable.is_fresh(datetime!(2026-12-01 01:30 UTC), 24 * 3600));
    }

    #[test]
    fn token_from_product() {
        assert_eq!(product_token("TheBlacklistBot/0.1"), "TheBlacklistBot");
        assert_eq!(product_token(""), "TheBlacklistBot");
    }
}
