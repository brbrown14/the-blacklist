//! The fetch layer (`docs/02-ingestion-connectors/fetch-layer.md`).
//!
//! [`Fetcher::get`] is the only way a body enters the system. Order of
//! checks: canonical URL → gate pre-check (excluded list, SSRF, connector
//! switch) → suppression → domain row (switch, breaker) → access basis (API
//! surface or robots.txt) → daily budgets → rate limiter → transport, with
//! redirects followed by hand so that every hop is checked again.
//!
//! In replay mode (`fetch.replay = true`, the default outside live profiles)
//! no socket is opened: responses come from fixture files.

pub mod breaker;
pub mod canon;
pub mod client;
pub mod gate;
pub mod rate_limit;
pub mod replay;
pub mod robots;
pub mod snapshot;
pub mod ssrf;

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bb_core::enums::AccessBasis;
use bb_core::{Error, Result};
use bb_db::repo;
use bb_db::repo::source::{RobotsRow, SourceDomain};
use bb_db::Env;
use bytes::Bytes;
use time::OffsetDateTime;
use url::Url;

use crate::connector::{EndpointKind, FetchRequest};

use self::breaker::BreakerAction;
use self::client::{BodyCap, RawResponse, SendError, Transport};
use self::gate::{Gate, Permit};
use self::rate_limit::{Limiter, Slot};
use self::replay::{ReplayStore, ROBOTS_DIR};
use self::robots::RobotsState;

pub use self::gate::{ConnectorAccess, DenyReason};

/// Longest time a request waits inline for its rate-limit slot; beyond that
/// the job is deferred.
const MAX_INLINE_WAIT: Duration = Duration::from_secs(20);
/// Jitter fraction for ordinary domains.
const JITTER: f64 = 0.3;
/// Jitter fraction for strict domains.
// DEVIATION: the doc gives strict domains "a wider jitter" without a number;
// 100 % is used.
const JITTER_STRICT: f64 = 1.0;
/// Pause after a 429/503 that carries no `Retry-After`.
const DEFAULT_BACKOFF_SECS: u64 = 300;

/// Validators of the stored version, for a conditional request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conditional {
    /// `ETag` of the stored version.
    pub etag: Option<String>,
    /// `Last-Modified` of the stored version.
    pub last_modified: Option<String>,
}

/// A fetched body with everything the snapshot sidecar records.
#[derive(Debug, Clone)]
pub struct Fetched {
    /// URL as requested.
    pub requested_url: String,
    /// URL that answered, after redirects.
    pub final_url: Url,
    /// Canonical form of the final URL.
    pub canonical: String,
    /// Registrable domain of the final URL.
    pub domain: String,
    /// Redirect chain (every URL after the first).
    pub redirects: Vec<String>,
    /// HTTP status.
    pub status: u16,
    /// `Content-Type` without parameters.
    pub content_type: Option<String>,
    /// Response headers (lower-cased names).
    pub headers: BTreeMap<String, String>,
    /// The body.
    pub body: Bytes,
    /// Basis the request was made on.
    pub basis: AccessBasis,
    /// Hash of the robots.txt that allowed it.
    pub robots_hash: Option<String>,
    /// When the response arrived.
    pub fetched_at: OffsetDateTime,
}

impl Fetched {
    /// One response header.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

/// Result of one request.
#[derive(Debug, Clone)]
pub enum FetchOutcome {
    /// A body.
    Fetched(Box<Fetched>),
    /// 304: the stored version is current.
    NotModified,
    /// 404 or 410.
    Gone {
        /// The status.
        status: u16,
    },
    /// The request was not made, or its response was not accepted.
    Denied {
        /// Why.
        reason: DenyReason,
    },
}

/// The fetch layer.
pub struct Fetcher {
    env: Env,
    gate: Gate,
    limiter: Arc<Limiter>,
    transport: Option<Transport>,
    replay: Option<ReplayStore>,
    robots: Mutex<HashMap<String, RobotsState>>,
    slots: tokio::sync::Semaphore,
}

impl std::fmt::Debug for Fetcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fetcher")
            .field("replay", &self.replay.is_some())
            .finish_non_exhaustive()
    }
}

/// Seconds until the next UTC midnight.
fn secs_to_midnight(now: OffsetDateTime) -> u64 {
    let t = now.time();
    let elapsed = u64::from(t.hour()) * 3600 + u64::from(t.minute()) * 60 + u64::from(t.second());
    86_400u64.saturating_sub(elapsed).max(60)
}

impl Fetcher {
    /// Builds the fetch layer. In replay mode no HTTP client is built at all.
    pub fn new(env: &Env, access: Vec<ConnectorAccess>) -> Result<Self> {
        let f = &env.cfg.fetch;
        let token = robots::product_token(&f.user_agent_product);
        let (transport, replay) = if f.replay {
            (None, Some(ReplayStore::new(f.replay_dir.clone())))
        } else {
            (Some(Transport::new(Arc::clone(&env.cfg))?), None)
        };
        let _ =
            canon::load_public_suffix_list(&Path::new(&f.seed_dir).join("public_suffix_list.dat"));
        Ok(Self {
            env: env.clone(),
            gate: Gate::new(access, token),
            limiter: Arc::new(Limiter::new()),
            transport,
            replay,
            robots: Mutex::new(HashMap::new()),
            slots: tokio::sync::Semaphore::new(f.global_concurrency.max(1)),
        })
    }

    /// Whether responses come from fixtures.
    #[must_use]
    pub fn is_replay(&self) -> bool {
        self.replay.is_some()
    }

    /// The gate (for status output).
    #[must_use]
    pub fn gate(&self) -> &Gate {
        &self.gate
    }

    /// Issues one GET.
    ///
    /// Errors: `RateLimited` when the request has to wait (rate limit, daily
    /// budget, open breaker) — the caller defers the job; `Upstream` for
    /// transient failures; `upstream_fatal` for responses that will not get
    /// better by retrying.
    pub async fn get(
        &self,
        connector: &str,
        req: &FetchRequest,
        cond: Option<&Conditional>,
    ) -> Result<FetchOutcome> {
        let outcome = self.get_inner(connector, req, cond).await;
        let label = match &outcome {
            Ok(FetchOutcome::Fetched(_)) => "fetched",
            Ok(FetchOutcome::NotModified) => "not_modified",
            Ok(FetchOutcome::Gone { .. }) => "gone",
            Ok(FetchOutcome::Denied { reason }) => reason.as_str(),
            Err(Error::RateLimited { .. }) => "deferred",
            Err(_) => "error",
        };
        metrics::counter!("bb_fetch_total", "connector" => connector.to_owned(), "outcome" => label).increment(1);
        outcome
    }

    async fn get_inner(
        &self,
        connector: &str,
        req: &FetchRequest,
        cond: Option<&Conditional>,
    ) -> Result<FetchOutcome> {
        let mut url = req.url.clone();
        let mut redirects: Vec<String> = Vec::new();
        let max_redirects = usize::from(self.env.cfg.fetch.max_redirects);
        loop {
            if let Err(reason) = self.gate.precheck(connector, &url) {
                return Ok(FetchOutcome::Denied { reason });
            }
            let canonical = canon::canonicalize(url.as_str())?;
            let domain = canon::registrable_domain(&url);
            {
                let mut conn = bb_db::acquire(&self.env.pool).await?;
                if repo::source::is_suppressed(&mut conn, "url", &[canonical.as_str().to_owned()])
                    .await?
                    || repo::source::is_suppressed(
                        &mut conn,
                        "domain",
                        std::slice::from_ref(&domain),
                    )
                    .await?
                {
                    return Ok(FetchOutcome::Denied {
                        reason: DenyReason::Suppressed,
                    });
                }
            }
            let hop = if self.replay.is_some() {
                self.replay_hop(connector, &url).await?
            } else {
                self.live_hop(connector, &url, &domain, req.accept, cond)
                    .await?
            };
            let (resp, basis, robots_hash) = match hop {
                Hop::Denied(reason) => return Ok(FetchOutcome::Denied { reason }),
                Hop::Response(resp, basis, robots_hash) => (resp, basis, robots_hash),
            };
            match resp.status {
                301 | 302 | 303 | 307 | 308 => {
                    let Some(location) = resp.header("location") else {
                        return Err(Error::upstream_fatal(
                            domain,
                            format!("redirect {} without Location", resp.status),
                        ));
                    };
                    let next = url.join(location).map_err(|e| {
                        Error::upstream_fatal(domain.clone(), format!("bad redirect: {e}"))
                    })?;
                    redirects.push(next.as_str().to_owned());
                    if redirects.len() > max_redirects {
                        return Ok(FetchOutcome::Denied {
                            reason: DenyReason::TooManyRedirects,
                        });
                    }
                    url = next;
                }
                304 => return Ok(FetchOutcome::NotModified),
                404 | 410 => {
                    return Ok(FetchOutcome::Gone {
                        status: resp.status,
                    })
                }
                200..=299 => {
                    return Ok(FetchOutcome::Fetched(Box::new(Fetched {
                        requested_url: req.url.as_str().to_owned(),
                        canonical: canonical.as_str().to_owned(),
                        final_url: url,
                        domain,
                        redirects,
                        status: resp.status,
                        content_type: resp.content_type.clone(),
                        headers: resp.headers,
                        body: resp.body,
                        basis,
                        robots_hash,
                        fetched_at: self.env.clock.now(),
                    })));
                }
                500..=599 => {
                    return Err(Error::upstream(domain, format!("status {}", resp.status)))
                }
                other => return Err(Error::upstream_fatal(domain, format!("status {other}"))),
            }
        }
    }

    /// One hop from fixtures.
    async fn replay_hop(&self, connector: &str, url: &Url) -> Result<Hop> {
        let Some(store) = &self.replay else {
            return Err(Error::internal("replay store missing"));
        };
        let (basis, robots_hash) = match self.gate.api_permit(connector, url) {
            Some(Ok(permit)) => (permit.basis(), None),
            Some(Err(reason)) => return Ok(Hop::Denied(reason)),
            None => {
                let robots_url = canon::robots_url(url)?;
                // A missing robots fixture reads as 404: everything allowed.
                let row = match store.load(ROBOTS_DIR, robots_url.as_str()).await? {
                    Some((meta, body)) => RobotsRow {
                        origin: canon::origin(url),
                        body: Some(String::from_utf8_lossy(&body).into_owned()),
                        status: i16::try_from(meta.status).unwrap_or(500),
                        fetched_at: self.env.clock.now(),
                    },
                    None => RobotsRow {
                        origin: canon::origin(url),
                        body: None,
                        status: 404,
                        fetched_at: self.env.clock.now(),
                    },
                };
                let state = RobotsState::from_row(&row, self.gate.token());
                match self.gate.robots_permit(url, &state) {
                    Ok(permit) => (permit.basis(), permit.robots_hash().map(str::to_owned)),
                    Err(reason) => return Ok(Hop::Denied(reason)),
                }
            }
        };
        let Some((meta, body)) = store.load(connector, url.as_str()).await? else {
            return Err(Error::upstream_fatal(
                "replay",
                format!(
                    "no fixture for {connector} GET {url} under {}",
                    store.dir().display()
                ),
            ));
        };
        let content_type = meta
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| client::media_type(v));
        let headers = meta
            .headers
            .iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
            .collect();
        Ok(Hop::Response(
            RawResponse {
                status: meta.status,
                headers,
                content_type,
                body: Bytes::from(body),
            },
            basis,
            robots_hash,
        ))
    }

    /// One hop over the network.
    async fn live_hop(
        &self,
        connector: &str,
        url: &Url,
        domain: &str,
        accept: &str,
        cond: Option<&Conditional>,
    ) -> Result<Hop> {
        let Some(transport) = &self.transport else {
            return Err(Error::internal("transport missing"));
        };
        let f = &self.env.cfg.fetch;
        if f.contact_email.is_empty() && f.contact_url.is_empty() {
            return Err(Error::forbidden(
                "live fetching needs fetch.contact_email or fetch.contact_url (G-11)",
            ));
        }
        let now = self.env.clock.now();
        let default_delay = i32::try_from(f.default_delay_ms).unwrap_or(i32::MAX);
        let row = {
            let mut conn = bb_db::acquire(&self.env.pool).await?;
            repo::source::ensure_domain(&mut conn, domain, default_delay).await?
        };
        if !row.enabled {
            return Ok(Hop::Denied(DenyReason::DomainDisabled));
        }
        let mut probing = false;
        if let Some(until) = row.blocked_until {
            if until > now {
                let secs = u64::try_from((until - now).whole_seconds())
                    .unwrap_or(60)
                    .max(1);
                return Err(Error::rate_limited(
                    format!("{domain} is paused (circuit breaker)"),
                    Some(secs),
                ));
            }
            probing = row.breaker_trips > 0;
        }

        // Access basis.
        let mut delay_ms = u64::try_from(row.min_delay_ms).unwrap_or(0).max(1);
        let permit = match self.gate.api_permit(connector, url) {
            Some(Ok(p)) => p,
            Some(Err(reason)) => return Ok(Hop::Denied(reason)),
            None => {
                let state = self.robots_state(transport, url, false).await?;
                if let Some(ms) = robots::effective_delay_ms(delay_ms, state.crawl_delay_ms) {
                    delay_ms = ms;
                } else {
                    // Crawl-delay above the ceiling: the site does not
                    // want crawlers; switch the domain off for review.
                    let mut conn = bb_db::acquire(&self.env.pool).await?;
                    repo::source::set_block(&mut conn, domain, None, row.breaker_trips, false)
                        .await?;
                    tracing::warn!(domain, "crawl-delay above the ceiling; domain disabled");
                    return Ok(Hop::Denied(DenyReason::CrawlDelay));
                }
                match self.gate.robots_permit(url, &state) {
                    Ok(p) => p,
                    Err(reason) => return Ok(Hop::Denied(reason)),
                }
            }
        };

        // Rate limit first (cheap, in memory), then the daily budgets, so
        // that a deferred request does not use up budget.
        let key = canon::rate_bucket(domain).to_owned();
        let jitter = if row.strict { JITTER_STRICT } else { JITTER };
        let slot = self.wait_for_slot(&key, delay_ms, jitter).await?;
        {
            let mut conn = bb_db::acquire(&self.env.pool).await?;
            let day = self.env.clock.today();
            let connector_cap = self
                .gate
                .access(connector)
                .and_then(|a| a.daily_cap)
                .map(|c| i32::try_from(c).unwrap_or(i32::MAX));
            let ok = repo::crawl::budget_try_consume(
                &mut conn,
                &format!("domain:{domain}"),
                day,
                row.daily_cap,
            )
            .await?
                && repo::crawl::budget_try_consume(
                    &mut conn,
                    &format!("connector:{connector}"),
                    day,
                    connector_cap,
                )
                .await?;
            if !ok {
                return Err(Error::rate_limited(
                    format!("daily budget for {domain} / {connector} is used up"),
                    Some(secs_to_midnight(now)),
                ));
            }
        }
        let _global = self
            .slots
            .acquire()
            .await
            .map_err(|_| Error::internal("fetch semaphore closed"))?;
        let basis = permit.basis();
        let robots_hash = permit.robots_hash().map(str::to_owned);
        let sent = transport
            .send(connector, permit, accept, cond, BodyCap::Standard)
            .await;
        drop(slot);
        let resp = match sent {
            Ok(r) => r,
            Err(SendError::TooLarge) => return Ok(Hop::Denied(DenyReason::TooLarge)),
            Err(SendError::ContentType(ct)) => {
                tracing::debug!(domain, content_type = %ct, "content type not stored");
                return Ok(Hop::Denied(DenyReason::ContentType));
            }
            Err(SendError::Other(e)) => return Err(e),
            Err(SendError::Conn(msg)) => {
                if self.limiter.note_conn_error(&key) >= breaker::CONN_ERRORS_TO_SIGNAL {
                    self.block_signal(&key, domain, &row, probing).await?;
                }
                return Err(Error::upstream(domain, msg));
            }
        };

        if breaker::is_block_signal(resp.status, resp.header("cf-mitigated"), &resp.body) {
            let pause = self.block_signal(&key, domain, &row, probing).await?;
            return Err(match pause {
                Some(secs) => Error::rate_limited(
                    format!("{domain} answered {} (block signal)", resp.status),
                    Some(secs),
                ),
                None => Error::upstream(domain, format!("status {} (block signal)", resp.status)),
            });
        }
        if resp.status == 429 || resp.status == 503 {
            self.limiter.slow_down(&key);
            let secs = breaker::retry_after_secs(resp.header("retry-after"), now)
                .unwrap_or(DEFAULT_BACKOFF_SECS);
            self.limiter.hold(&key, Duration::from_secs(secs));
            if resp.header("retry-after").is_some() {
                let until = now + time::Duration::seconds(i64::try_from(secs).unwrap_or(3600));
                let mut conn = bb_db::acquire(&self.env.pool).await?;
                repo::source::set_blocked_until(&mut conn, domain, Some(until)).await?;
            }
            return Err(Error::rate_limited(
                format!("{domain} answered {}", resp.status),
                Some(secs),
            ));
        }
        self.limiter.note_success(&key);
        if probing && resp.status < 400 {
            let mut conn = bb_db::acquire(&self.env.pool).await?;
            repo::source::clear_block(&mut conn, domain).await?;
            tracing::info!(domain, "half-open probe succeeded; breaker closed");
        }
        Ok(Hop::Response(resp, basis, robots_hash))
    }

    /// Waits up to [`MAX_INLINE_WAIT`] for the bucket's slot.
    async fn wait_for_slot(&self, key: &str, delay_ms: u64, jitter: f64) -> Result<Slot> {
        let mut waited = Duration::ZERO;
        loop {
            match self.limiter.try_acquire(key, delay_ms, jitter) {
                Ok(slot) => return Ok(slot),
                Err(wait) => {
                    if waited + wait > MAX_INLINE_WAIT {
                        return Err(Error::rate_limited(
                            format!("rate limit for {key}"),
                            Some(wait.as_secs().max(1)),
                        ));
                    }
                    tokio::time::sleep(wait).await;
                    waited += wait;
                }
            }
        }
    }

    /// Records one block signal and applies the breaker's decision. Returns
    /// the pause in seconds when the breaker opened.
    async fn block_signal(
        &self,
        key: &str,
        domain: &str,
        row: &SourceDomain,
        probing: bool,
    ) -> Result<Option<u64>> {
        let in_window = self.limiter.note_block_signal(key);
        metrics::counter!("bb_fetch_block_signals_total", "domain" => domain.to_owned())
            .increment(1);
        let now = self.env.clock.now();
        match breaker::on_block_signal(in_window, row.breaker_trips, row.strict, probing) {
            BreakerAction::Counted => Ok(None),
            BreakerAction::Open { for_secs, trips } => {
                self.limiter.clear_block_signals(key);
                self.limiter.hold(key, Duration::from_secs(for_secs));
                let until =
                    now + time::Duration::seconds(i64::try_from(for_secs).unwrap_or(86_400));
                let mut conn = bb_db::acquire(&self.env.pool).await?;
                repo::source::set_block(&mut conn, domain, Some(until), trips, true).await?;
                tracing::warn!(domain, for_secs, trips, "circuit breaker opened");
                Ok(Some(for_secs))
            }
            BreakerAction::Disable { trips } => {
                self.limiter.clear_block_signals(key);
                let mut conn = bb_db::acquire(&self.env.pool).await?;
                repo::source::set_block(&mut conn, domain, None, trips, false).await?;
                let entry = repo::audit::AuditEntry::new(
                    repo::audit::actor::system("fetch"),
                    "source_domain.auto_disable",
                )
                .target("source_domain", domain)
                .payload(serde_json::json!({ "trips": trips }));
                repo::audit::append(&mut conn, &entry).await?;
                tracing::error!(
                    domain,
                    trips,
                    "domain disabled after repeated block signals; needs a human"
                );
                Ok(Some(86_400))
            }
        }
    }

    /// robots.txt state of a URL's origin: memory → `robots_cache` → network.
    async fn robots_state(
        &self,
        transport: &Transport,
        url: &Url,
        force: bool,
    ) -> Result<RobotsState> {
        let origin = canon::origin(url);
        let now = self.env.clock.now();
        let ttl = self.env.cfg.fetch.robots_ttl_secs;
        if !force {
            let cached = {
                let map = self.robots.lock().unwrap_or_else(PoisonError::into_inner);
                map.get(&origin).cloned()
            };
            if let Some(state) = cached {
                if state.is_fresh(now, ttl) {
                    return Ok(state);
                }
            }
            let mut conn = bb_db::acquire(&self.env.pool).await?;
            if let Some(row) = repo::source::robots_get(&mut conn, &origin).await? {
                let state = RobotsState::from_row(&row, self.gate.token());
                if state.is_fresh(now, ttl) {
                    self.remember_robots(&origin, &state);
                    return Ok(state);
                }
            }
        }
        let mut robots_url = canon::robots_url(url)?;
        let mut status: i16 = robots::STATUS_UNREACHABLE;
        let mut body: Option<String> = None;
        // RFC 9309: follow at most five redirects for robots.txt.
        for _ in 0..5 {
            let Ok(permit) = self.gate.robots_txt_permit(&robots_url) else {
                break;
            };
            match transport
                .send(
                    "_robots",
                    permit,
                    "text/plain,*/*;q=0.5",
                    None,
                    BodyCap::Robots,
                )
                .await
            {
                Ok(resp) => {
                    if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
                        match resp
                            .header("location")
                            .and_then(|l| robots_url.join(l).ok())
                        {
                            Some(next) => {
                                robots_url = next;
                                continue;
                            }
                            None => break,
                        }
                    }
                    status = i16::try_from(resp.status).unwrap_or(500);
                    if (200..300).contains(&resp.status) {
                        body = Some(String::from_utf8_lossy(&resp.body).into_owned());
                    }
                    break;
                }
                // Too large or unreadable: treated as unreachable (disallow).
                Err(_) => break,
            }
        }
        let row = RobotsRow {
            origin: origin.clone(),
            body,
            status,
            fetched_at: now,
        };
        let mut conn = bb_db::acquire(&self.env.pool).await?;
        repo::source::robots_put(&mut conn, &row).await?;
        let state = RobotsState::from_row(&row, self.gate.token());
        self.remember_robots(&origin, &state);
        Ok(state)
    }

    fn remember_robots(&self, origin: &str, state: &RobotsState) {
        let mut map = self.robots.lock().unwrap_or_else(PoisonError::into_inner);
        map.insert(origin.to_owned(), state.clone());
    }

    /// Re-fetches the robots.txt of one origin (`maint.robots_refresh`).
    /// Does nothing in replay mode.
    pub async fn refresh_robots(&self, origin: &str) -> Result<()> {
        let Some(transport) = &self.transport else {
            return Ok(());
        };
        let url =
            Url::parse(origin).map_err(|e| Error::invalid(format!("origin {origin}: {e}")))?;
        if canon::is_excluded(&url) || !ssrf::host_allowed(&url) {
            return Ok(());
        }
        self.robots_state(transport, &url, true).await.map(|_| ())
    }

    /// Downloads a dump file to `dest`, resuming at the file's current
    /// length. Only URLs on the connector's registered dump surface are
    /// accepted. Returns the number of bytes in the file.
    pub async fn download(&self, connector: &str, url: &Url, dest: &Path) -> Result<u64> {
        if self.gate.precheck(connector, url).is_err()
            || self.gate.surface_match(connector, url) != Some(EndpointKind::Dump)
        {
            return Err(Error::forbidden(format!(
                "{url} is not a registered dump URL of {connector}"
            )));
        }
        let permit: Permit = match self.gate.api_permit(connector, url) {
            Some(Ok(p)) => p,
            _ => {
                return Err(Error::forbidden(format!(
                    "connector {connector} may not download {url}"
                )))
            }
        };
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        if let Some(store) = &self.replay {
            let Some((_, body)) = store.load(connector, url.as_str()).await? else {
                return Err(Error::upstream_fatal(
                    "replay",
                    format!("no dump fixture for {url}"),
                ));
            };
            tokio::fs::write(dest, &body).await?;
            return Ok(body.len() as u64);
        }
        let Some(transport) = &self.transport else {
            return Err(Error::internal("transport missing"));
        };
        let offset = match tokio::fs::metadata(dest).await {
            Ok(m) => m.len(),
            Err(_) => 0,
        };
        let (status, len) = transport.download(permit, dest, offset).await?;
        match status {
            200 | 206 => Ok(len),
            // Range not satisfiable: the file is already complete.
            416 if offset > 0 => Ok(offset),
            404 | 410 => Err(Error::not_found(format!("dump {url}"))),
            s if s >= 500 => Err(Error::upstream(
                connector.to_owned(),
                format!("dump status {s}"),
            )),
            s => Err(Error::upstream_fatal(
                connector.to_owned(),
                format!("dump status {s}"),
            )),
        }
    }
}

/// Result of one hop.
enum Hop {
    Denied(DenyReason),
    Response(RawResponse, AccessBasis, Option<String>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn midnight() {
        assert_eq!(secs_to_midnight(datetime!(2026-01-01 23:00:00 UTC)), 3600);
        assert_eq!(secs_to_midnight(datetime!(2026-01-01 23:59:59 UTC)), 60);
    }
}
