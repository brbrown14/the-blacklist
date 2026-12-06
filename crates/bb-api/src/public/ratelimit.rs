//! Per-client rate limits (`abuse-protection.md`, "Rate limits").
//!
//! GCRA with the client's address key, state in memory, one limiter per
//! route group plus a global per-client limit and a server-wide ceiling.
//! State is per process; a restart resets it.
//!
//! DEVIATION: the docs name `tower_governor`. The same algorithm is written
//! out here instead, because the limits need the trusted-proxy client key,
//! `RateLimit-*` headers, `problem+json` bodies and two extra rules (graph
//! depth 2, the dispute-status miss block) that the layer does not give, and
//! because this code could not be compiled against the crate when written.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use bb_core::config::RateConfig;

use super::identity::ClientInfo;
use super::PublicState;
use crate::error::ApiError;

/// Route groups with their own limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    /// `GET /bands?q=`
    Search,
    /// `GET /bands/{id}`, `/history`, and the band HTML shell.
    Band,
    /// `GET /bands/{id}/evidence`, `/sources/{doc_id}`
    Evidence,
    /// `GET /bands/{id}/graph`
    Graph,
    /// `GET /challenge`
    Challenge,
    /// `POST /bands/{id}/request-analysis`
    RequestAnalysis,
    /// `POST /tips`
    Tips,
    /// `POST /disputes`
    Disputes,
    /// `GET /disputes/{public_ref}`
    DisputeStatus,
    /// `GET /meta`, `/openapi.json`
    Meta,
    /// `robots.txt` and the sitemaps.
    Seo,
}

impl Group {
    /// Every group.
    pub const ALL: [Self; 11] = [
        Self::Search,
        Self::Band,
        Self::Evidence,
        Self::Graph,
        Self::Challenge,
        Self::RequestAnalysis,
        Self::Tips,
        Self::Disputes,
        Self::DisputeStatus,
        Self::Meta,
        Self::Seo,
    ];

    /// Metric label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::Band => "band",
            Self::Evidence => "evidence",
            Self::Graph => "graph",
            Self::Challenge => "challenge",
            Self::RequestAnalysis => "request_analysis",
            Self::Tips => "tips",
            Self::Disputes => "disputes",
            Self::DisputeStatus => "dispute_status",
            Self::Meta => "meta",
            Self::Seo => "seo",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Search => 0,
            Self::Band => 1,
            Self::Evidence => 2,
            Self::Graph => 3,
            Self::Challenge => 4,
            Self::RequestAnalysis => 5,
            Self::Tips => 6,
            Self::Disputes => 7,
            Self::DisputeStatus => 8,
            Self::Meta => 9,
            Self::Seo => 10,
        }
    }
}

/// The route group of a public request, from its method and path.
#[must_use]
#[allow(clippy::case_sensitive_file_extension_comparisons)] // exact route names
pub fn classify(method: &Method, path: &str) -> Option<Group> {
    let get = method == Method::GET || method == Method::HEAD;
    let post = method == Method::POST;
    if let Some(rest) = path.strip_prefix("/api/v1/") {
        let segs: Vec<&str> = rest.trim_end_matches('/').split('/').collect();
        return match (segs.as_slice(), get, post) {
            (["bands"], true, _) => Some(Group::Search),
            (["bands", _] | ["bands", _, "history"], true, _) => Some(Group::Band),
            (["bands", _, "evidence"] | ["sources", _], true, _) => Some(Group::Evidence),
            (["bands", _, "graph"], true, _) => Some(Group::Graph),
            (["bands", _, "request-analysis"], _, true) => Some(Group::RequestAnalysis),
            (["disputes"], _, true) => Some(Group::Disputes),
            (["disputes", _], true, _) => Some(Group::DisputeStatus),
            (["tips"], _, true) => Some(Group::Tips),
            (["challenge"], true, _) => Some(Group::Challenge),
            (["meta" | "openapi.json"], true, _) => Some(Group::Meta),
            _ => None,
        };
    }
    if !get {
        return None;
    }
    if path.starts_with("/band/") {
        Some(Group::Band)
    } else if path == "/robots.txt" || (path.starts_with("/sitemap") && path.ends_with(".xml")) {
        Some(Group::Seo)
    } else {
        None
    }
}

/// A limit: `limit` requests per `period`, with `burst` allowed at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    /// Sustained requests per period.
    pub limit: u32,
    /// The period.
    pub period: Duration,
    /// Requests allowed in one burst.
    pub burst: u32,
}

impl Quota {
    /// `limit` per minute.
    #[must_use]
    pub const fn per_minute(limit: u32, burst: u32) -> Self {
        Self {
            limit,
            period: Duration::from_secs(60),
            burst,
        }
    }

    /// `limit` per hour.
    #[must_use]
    pub const fn per_hour(limit: u32, burst: u32) -> Self {
        Self {
            limit,
            period: Duration::from_secs(3600),
            burst,
        }
    }

    /// `limit` per second.
    #[must_use]
    pub const fn per_second(limit: u32, burst: u32) -> Self {
        Self {
            limit,
            period: Duration::from_secs(1),
            burst,
        }
    }

    fn interval_ns(&self) -> u64 {
        let period = u64::try_from(self.period.as_nanos()).unwrap_or(u64::MAX);
        (period / u64::from(self.limit.max(1))).max(1)
    }
}

/// Outcome of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    /// Whether the request may proceed.
    pub allowed: bool,
    /// The burst size (`RateLimit-Limit`).
    pub limit: u32,
    /// Requests left in the burst (`RateLimit-Remaining`).
    pub remaining: u32,
    /// Seconds until the burst is full again (`RateLimit-Reset`).
    pub reset_secs: u64,
    /// Seconds until a retry can succeed (`Retry-After`; 0 when allowed).
    pub retry_after_secs: u64,
}

fn ceil_secs(ns: u64) -> u64 {
    ns.div_ceil(1_000_000_000)
}

/// One GCRA step. `tat` is the stored theoretical arrival time (nanoseconds
/// on the limiter's clock), `now` the current time. Returns the decision and
/// the value to store (unchanged when rejected).
#[must_use]
pub fn gcra_step(tat: Option<u64>, now: u64, quota: &Quota) -> (Decision, u64) {
    let interval = quota.interval_ns();
    let burst = quota.burst.max(1);
    let tolerance = interval.saturating_mul(u64::from(burst));
    let base = tat.unwrap_or(now).max(now);
    let new_tat = base.saturating_add(interval);
    let horizon = now.saturating_add(tolerance);
    if new_tat > horizon {
        let wait = new_tat - horizon;
        let decision = Decision {
            allowed: false,
            limit: burst,
            remaining: 0,
            reset_secs: ceil_secs(base.saturating_sub(now)),
            retry_after_secs: ceil_secs(wait).max(1),
        };
        (decision, base)
    } else {
        let remaining = u32::try_from((horizon - new_tat) / interval).unwrap_or(u32::MAX);
        let decision = Decision {
            allowed: true,
            limit: burst,
            remaining,
            reset_secs: ceil_secs(new_tat - now),
            retry_after_secs: 0,
        };
        (decision, new_tat)
    }
}

const PRUNE_ABOVE: usize = 100_000;

/// A keyed GCRA limiter.
#[derive(Debug)]
pub struct Gcra {
    quota: Quota,
    state: Mutex<HashMap<String, u64>>,
}

impl Gcra {
    /// A limiter for `quota`.
    #[must_use]
    pub fn new(quota: Quota) -> Self {
        Self {
            quota,
            state: Mutex::new(HashMap::new()),
        }
    }

    /// Checks and counts one request of `key` at `now`.
    pub fn check(&self, key: &str, now: u64) -> Decision {
        let Ok(mut map) = self.state.lock() else {
            // A poisoned lock must not take the site down: let the request through.
            return Decision {
                allowed: true,
                limit: self.quota.burst,
                remaining: 0,
                reset_secs: 0,
                retry_after_secs: 0,
            };
        };
        if map.len() > PRUNE_ABOVE {
            map.retain(|_, tat| *tat > now);
        }
        let (decision, tat) = gcra_step(map.get(key).copied(), now, &self.quota);
        if decision.allowed {
            map.insert(key.to_owned(), tat);
        }
        decision
    }

    /// Drops keys whose bucket is full again.
    pub fn prune(&self, now: u64) {
        if let Ok(mut map) = self.state.lock() {
            map.retain(|_, tat| *tat > now);
        }
    }
}

/// Requests per client per minute over all routes, and the burst.
const GLOBAL_PER_MIN: u32 = 300;
const GLOBAL_BURST: u32 = 60;
/// Server-wide ceiling in requests per second.
const CEILING_RPS: u32 = 500;
/// Dispute-status misses per client per hour before the block.
const STATUS_MISSES_PER_HOUR: u32 = 20;
const STATUS_BLOCK: Duration = Duration::from_secs(3600);

/// Per-day caps derived from `[api.rate]` (see [`Limits::from_config`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DailyCaps {
    /// Analysis requests per client per day that enqueue at public priority.
    pub requests_fair: i64,
    /// Analysis requests per client per day accepted at all.
    pub requests_hard: i64,
    /// Public-priority analyses per day, site-wide.
    pub requests_budget: i64,
    /// Tips per client per day.
    pub tips: i64,
    /// Disputes per client per day.
    pub disputes: i64,
    /// Open disputes per entity per client-day.
    pub open_disputes_per_entity: i64,
}

/// All limiters of the public router.
#[derive(Debug)]
pub struct Limits {
    start: Instant,
    ceiling: Gcra,
    global: Gcra,
    groups: Vec<Gcra>,
    graph_deep: Gcra,
    status_misses: Gcra,
    blocked: Mutex<HashMap<String, u64>>,
    /// Per-day caps enforced by the form handlers.
    pub daily: DailyCaps,
}

impl Limits {
    /// Builds the limiters from `[api.rate]`.
    ///
    /// The config has fewer knobs than the table in `abuse-protection.md`;
    /// the other groups are derived from them in the table's proportions
    /// (evidence = read / 2, graph and meta and challenge = read / 4, graph
    /// depth 2 = read / 12, request-analysis = 2 × post, disputes = 3/5 ×
    /// post; day caps: tips 3 × post, disputes 1 × post, analysis requests
    /// 3 × the per-client fairness threshold).
    #[must_use]
    pub fn from_config(rate: &RateConfig) -> Self {
        let read = rate.read_per_min.max(1);
        let read_burst = rate.read_burst.max(1);
        let post = rate.post_per_hour.max(1);
        let quota = |g: Group| match g {
            Group::Search => {
                Quota::per_minute(rate.search_per_min.max(1), rate.search_burst.max(1))
            }
            Group::Band => Quota::per_minute(read, read_burst),
            Group::Evidence => Quota::per_minute((read / 2).max(1), (read_burst / 2).max(1)),
            Group::Graph | Group::Challenge | Group::Meta | Group::Seo => {
                Quota::per_minute((read / 4).max(1), (read_burst / 4).max(1))
            }
            Group::RequestAnalysis => Quota::per_hour(post * 2, 3),
            Group::Tips => Quota::per_hour(post, 2),
            Group::Disputes => Quota::per_hour((post * 3 / 5).max(1), 1),
            Group::DisputeStatus => Quota::per_minute(rate.dispute_status_per_min.max(1), 5),
        };
        let groups: Vec<Gcra> = Group::ALL.iter().map(|g| Gcra::new(quota(*g))).collect();
        let fair = i64::from(rate.requests_per_client_per_day.max(1));
        Self {
            start: Instant::now(),
            ceiling: Gcra::new(Quota::per_second(CEILING_RPS, CEILING_RPS)),
            global: Gcra::new(Quota::per_minute(GLOBAL_PER_MIN, GLOBAL_BURST)),
            groups,
            graph_deep: Gcra::new(Quota::per_minute(
                (read / 12).max(1),
                (read_burst / 8).max(1),
            )),
            status_misses: Gcra::new(Quota::per_hour(
                STATUS_MISSES_PER_HOUR,
                STATUS_MISSES_PER_HOUR,
            )),
            blocked: Mutex::new(HashMap::new()),
            daily: DailyCaps {
                requests_fair: fair,
                requests_hard: fair * 3,
                requests_budget: i64::from(rate.requests_daily_budget),
                tips: i64::from(post) * 3,
                disputes: i64::from(post),
                open_disputes_per_entity: 3,
            },
        }
    }

    /// Nanoseconds on the limiter's monotonic clock.
    #[must_use]
    pub fn now_ns(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    /// Checks the limit of a route group.
    pub fn check_group(&self, group: Group, key: &str, now: u64) -> Decision {
        match self.groups.get(group.index()) {
            Some(g) => g.check(key, now),
            None => Decision {
                allowed: true,
                limit: 0,
                remaining: 0,
                reset_secs: 0,
                retry_after_secs: 0,
            },
        }
    }

    /// The extra limit on `GET /bands/{id}/graph?depth=2`.
    pub fn check_graph_deep(&self, key: &str) -> Result<(), ApiError> {
        let d = self.graph_deep.check(key, self.now_ns());
        if d.allowed {
            Ok(())
        } else {
            metrics::counter!("bb_ratelimit_rejected_total", "route" => "graph_depth2")
                .increment(1);
            Err(ApiError::rate_limited(d.retry_after_secs))
        }
    }

    /// Seconds a client is still blocked from dispute-status lookups.
    #[must_use]
    pub fn status_block_secs(&self, key: &str) -> Option<u64> {
        let now = self.now_ns();
        let map = self.blocked.lock().ok()?;
        let until = *map.get(key)?;
        (until > now).then(|| ceil_secs(until - now).max(1))
    }

    /// Records a dispute-status miss; the 21st within an hour blocks the
    /// client for an hour (the reference is a bearer secret).
    pub fn record_status_miss(&self, key: &str) {
        let now = self.now_ns();
        if self.status_misses.check(key, now).allowed {
            return;
        }
        let block = u64::try_from(STATUS_BLOCK.as_nanos()).unwrap_or(u64::MAX);
        if let Ok(mut map) = self.blocked.lock() {
            map.insert(key.to_owned(), now.saturating_add(block));
        }
        metrics::counter!("bb_ratelimit_rejected_total", "route" => "dispute_status_block")
            .increment(1);
    }

    /// Drops idle keys from every limiter. Called periodically.
    pub fn prune(&self) {
        let now = self.now_ns();
        self.ceiling.prune(now);
        self.global.prune(now);
        self.graph_deep.prune(now);
        self.status_misses.prune(now);
        for g in &self.groups {
            g.prune(now);
        }
        if let Ok(mut map) = self.blocked.lock() {
            map.retain(|_, until| *until > now);
        }
    }
}

fn set_header(headers: &mut HeaderMap, name: &'static str, value: u64) {
    if let Ok(v) = HeaderValue::from_str(&value.to_string()) {
        headers.insert(HeaderName::from_static(name), v);
    }
}

fn apply_headers(headers: &mut HeaderMap, d: &Decision) {
    set_header(headers, "ratelimit-limit", u64::from(d.limit));
    set_header(headers, "ratelimit-remaining", u64::from(d.remaining));
    set_header(headers, "ratelimit-reset", d.reset_secs);
}

fn reject(label: &'static str, d: &Decision) -> Response {
    metrics::counter!("bb_ratelimit_rejected_total", "route" => label).increment(1);
    let mut resp = ApiError::rate_limited(d.retry_after_secs).into_response();
    apply_headers(resp.headers_mut(), d);
    resp
}

/// Rate-limit middleware of the public router. Runs after
/// [`super::identity::identify`]. Order of checks: server-wide ceiling (503),
/// global per-client limit (429), route-group limit (429). Responses carry
/// `RateLimit-Limit`, `RateLimit-Remaining` and `RateLimit-Reset`.
pub async fn rate_limit(State(s): State<PublicState>, req: Request, next: Next) -> Response {
    let limits = &s.limits;
    let now = limits.now_ns();
    if !limits.ceiling.check("*", now).allowed {
        metrics::counter!("bb_ratelimit_rejected_total", "route" => "ceiling").increment(1);
        let mut e = ApiError::unavailable("The service is busy. Try again shortly.");
        e.retry_after = Some(1);
        return e.into_response();
    }
    let key = req
        .extensions()
        .get::<ClientInfo>()
        .map_or_else(|| "unknown".to_owned(), |c| c.key.clone());
    let global = limits.global.check(&key, now);
    if !global.allowed {
        return reject("global", &global);
    }
    let decision = match classify(req.method(), req.uri().path()) {
        Some(group) => {
            let d = limits.check_group(group, &key, now);
            if !d.allowed {
                return reject(group.label(), &d);
            }
            d
        }
        None => global,
    };
    let mut resp = next.run(req).await;
    apply_headers(resp.headers_mut(), &decision);
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC: u64 = 1_000_000_000;

    #[test]
    fn burst_then_reject_then_refill() {
        let g = Gcra::new(Quota::per_minute(60, 3));
        assert!(g.check("a", 0).allowed);
        assert!(g.check("a", 0).allowed);
        let third = g.check("a", 0);
        assert!(third.allowed);
        assert_eq!(third.remaining, 0);
        let fourth = g.check("a", 0);
        assert!(!fourth.allowed);
        assert_eq!(fourth.retry_after_secs, 1);
        // One token per second at 60/min.
        assert!(g.check("a", SEC).allowed);
        assert!(!g.check("a", SEC).allowed);
        // Other clients are not affected.
        assert!(g.check("b", 0).allowed);
    }

    #[test]
    fn remaining_counts_down() {
        let g = Gcra::new(Quota::per_minute(120, 40));
        let first = g.check("a", 0);
        assert_eq!((first.limit, first.remaining), (40, 39));
        assert_eq!(g.check("a", 0).remaining, 38);
    }

    #[test]
    fn hourly_limits_have_long_retry() {
        let g = Gcra::new(Quota::per_hour(3, 1));
        assert!(g.check("a", 0).allowed);
        let d = g.check("a", 0);
        assert!(!d.allowed);
        assert_eq!(d.retry_after_secs, 1200);
        assert!(g.check("a", 1200 * SEC).allowed);
    }

    #[test]
    fn rejected_requests_do_not_push_the_window() {
        let g = Gcra::new(Quota::per_minute(60, 1));
        assert!(g.check("a", 0).allowed);
        for _ in 0..10 {
            assert!(!g.check("a", SEC / 2).allowed);
        }
        assert!(g.check("a", SEC).allowed);
    }

    #[test]
    fn classification() {
        let get = Method::GET;
        let post = Method::POST;
        assert_eq!(classify(&get, "/api/v1/bands"), Some(Group::Search));
        assert_eq!(classify(&get, "/api/v1/bands/abc"), Some(Group::Band));
        assert_eq!(
            classify(&get, "/api/v1/bands/abc/history"),
            Some(Group::Band)
        );
        assert_eq!(
            classify(&get, "/api/v1/bands/abc/evidence"),
            Some(Group::Evidence)
        );
        assert_eq!(classify(&get, "/api/v1/sources/abc"), Some(Group::Evidence));
        assert_eq!(
            classify(&get, "/api/v1/bands/abc/graph"),
            Some(Group::Graph)
        );
        assert_eq!(
            classify(&post, "/api/v1/bands/abc/request-analysis"),
            Some(Group::RequestAnalysis)
        );
        assert_eq!(classify(&post, "/api/v1/disputes"), Some(Group::Disputes));
        assert_eq!(
            classify(&get, "/api/v1/disputes/D-1"),
            Some(Group::DisputeStatus)
        );
        assert_eq!(classify(&post, "/api/v1/tips"), Some(Group::Tips));
        assert_eq!(classify(&get, "/api/v1/challenge"), Some(Group::Challenge));
        assert_eq!(classify(&get, "/api/v1/meta"), Some(Group::Meta));
        assert_eq!(classify(&get, "/api/v1/openapi.json"), Some(Group::Meta));
        assert_eq!(classify(&get, "/band/abc/slug"), Some(Group::Band));
        assert_eq!(classify(&get, "/sitemap-2.xml"), Some(Group::Seo));
        assert_eq!(classify(&get, "/robots.txt"), Some(Group::Seo));
        assert_eq!(classify(&get, "/api/v1/tips"), None);
        assert_eq!(classify(&get, "/nope"), None);
    }

    #[test]
    fn groups_index_matches_all() {
        for (i, g) in Group::ALL.iter().enumerate() {
            assert_eq!(g.index(), i);
        }
    }

    #[test]
    fn limits_follow_the_config() {
        let limits = Limits::from_config(&RateConfig::default());
        let d = limits.check_group(Group::Band, "a", 0);
        assert_eq!(d.limit, RateConfig::default().read_burst);
        assert_eq!(limits.daily.requests_budget, 200);
        // Disputes: burst 1.
        assert!(limits.check_group(Group::Disputes, "a", 0).allowed);
        assert!(!limits.check_group(Group::Disputes, "a", 0).allowed);
    }

    #[test]
    fn status_misses_block_after_twenty() {
        let limits = Limits::from_config(&RateConfig::default());
        for _ in 0..20 {
            limits.record_status_miss("a");
        }
        assert!(limits.status_block_secs("a").is_none());
        limits.record_status_miss("a");
        assert!(limits.status_block_secs("a").is_some());
        assert!(limits.status_block_secs("b").is_none());
    }
}
