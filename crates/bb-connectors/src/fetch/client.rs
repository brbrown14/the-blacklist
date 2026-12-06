//! The transport: the only place in the workspace that builds a
//! `reqwest::Client` for crawling (`docs/02-ingestion-connectors/fetch-layer.md`,
//! ADR I-01). It cannot be called without a [`Permit`] from the gate.
//!
//! No cookies, no redirects (the fetcher follows them by hand so that every
//! hop passes the gate), connect and total timeouts, a DNS resolver that
//! refuses private addresses, and body size caps enforced while reading.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bb_core::config::Config;
use bb_core::{Error, Result};
use bytes::{Bytes, BytesMut};
use tokio::io::AsyncWriteExt;

use super::gate::Permit;
use super::robots::ROBOTS_BODY_CAP;
use super::ssrf;
use super::Conditional;

/// Seconds a dump download may go without receiving a byte.
const DUMP_STALL_SECS: u64 = 60;
/// Cap on a dump-location response read into memory.
const DUMP_INLINE_CAP: u64 = 16 * 1024 * 1024;
/// Reddit's token endpoint (script-app client-credentials grant).
const REDDIT_TOKEN_URL: &str = "https://www.reddit.com/api/v1/access_token";

/// Which body cap applies to a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fetch) enum BodyCap {
    /// HTML / JSON / feeds (`fetch.max_body_bytes`); PDFs get
    /// `fetch.max_pdf_bytes`.
    Standard,
    /// robots.txt: 500 KiB.
    Robots,
}

/// A response as the transport saw it.
#[derive(Debug, Clone)]
pub(in crate::fetch) struct RawResponse {
    /// HTTP status.
    pub status: u16,
    /// Response headers, lower-cased names; only text values are kept.
    pub headers: BTreeMap<String, String>,
    /// `Content-Type` without parameters, lower-cased.
    pub content_type: Option<String>,
    /// Body (empty for redirects and 304).
    pub body: Bytes,
}

impl RawResponse {
    /// One header.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

/// Why the transport produced no response.
#[derive(Debug)]
pub(in crate::fetch) enum SendError {
    /// Connection failure or timeout. Counts towards the breaker.
    Conn(String),
    /// The body is over the cap.
    TooLarge,
    /// The content type is not one we store.
    ContentType(String),
    /// Anything else (bad credentials set-up and the like).
    Other(Error),
}

/// Whether a content type is one the fetch layer stores.
#[must_use]
pub fn accepted_content_type(ct: &str) -> bool {
    matches!(
        ct,
        "" | "text/html"
            | "application/xhtml+xml"
            | "application/json"
            | "application/xml"
            | "text/xml"
            | "application/pdf"
            | "text/plain"
            | "application/rss+xml"
            | "application/atom+xml"
    ) || ct.ends_with("+json")
        || ct.ends_with("+xml")
}

/// The media type of a `Content-Type` value: parameters dropped, lower case.
#[must_use]
pub fn media_type(value: &str) -> String {
    value
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

// UNVERIFIED: reqwest 0.12 custom DNS — `reqwest::dns::{Resolve, Resolving,
// Name, Addrs}`, `Name::as_str()`, `Addrs = Box<dyn Iterator<Item =
// SocketAddr> + Send>` and `ClientBuilder::dns_resolver(Arc<R>)`.
#[derive(Debug)]
struct GuardedResolver;

impl reqwest::dns::Resolve for GuardedResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            // One private address poisons the whole answer: a name that
            // resolves to both a public and an internal address is refused
            // (DNS-rebinding guard).
            if addrs.is_empty() || addrs.iter().any(|a| !ssrf::ip_allowed(a.ip())) {
                let err: Box<dyn std::error::Error + Send + Sync> = Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("{host}: address not allowed"),
                ));
                return Err(err);
            }
            let iter: reqwest::dns::Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

/// The HTTP transport.
pub(in crate::fetch) struct Transport {
    client: reqwest::Client,
    cfg: Arc<Config>,
    reddit_token: Mutex<Option<(String, Instant)>>,
}

impl std::fmt::Debug for Transport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transport").finish_non_exhaustive()
    }
}

impl Transport {
    /// Builds the one client.
    pub fn new(cfg: Arc<Config>) -> Result<Self> {
        let f = &cfg.fetch;
        let mut headers = reqwest::header::HeaderMap::new();
        if !f.contact_email.is_empty() {
            if let Ok(v) = reqwest::header::HeaderValue::from_str(&f.contact_email) {
                headers.insert(reqwest::header::FROM, v);
            }
        }
        let client = reqwest::Client::builder()
            .user_agent(f.user_agent())
            .default_headers(headers)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(f.connect_timeout_secs))
            .timeout(Duration::from_secs(f.request_timeout_secs))
            .dns_resolver(Arc::new(GuardedResolver))
            .build()
            .map_err(|e| Error::internal(format!("http client: {e}")))?;
        Ok(Self {
            client,
            cfg,
            reddit_token: Mutex::new(None),
        })
    }

    /// Sends one GET. The permit is consumed: one permit, one request.
    pub async fn send(
        &self,
        connector: &str,
        permit: Permit,
        accept: &str,
        cond: Option<&Conditional>,
        cap: BodyCap,
    ) -> std::result::Result<RawResponse, SendError> {
        let mut url = permit.url().clone();
        let mut req_headers: Vec<(reqwest::header::HeaderName, String)> = Vec::new();
        self.attach_credentials(connector, &permit, &mut url, &mut req_headers)
            .await
            .map_err(SendError::Other)?;
        let mut req = self.client.get(url).header(reqwest::header::ACCEPT, accept);
        for (name, value) in req_headers {
            req = req.header(name, value);
        }
        if let Some(c) = cond {
            if let Some(etag) = &c.etag {
                req = req.header(reqwest::header::IF_NONE_MATCH, etag);
            }
            if let Some(lm) = &c.last_modified {
                req = req.header(reqwest::header::IF_MODIFIED_SINCE, lm);
            }
        }
        let mut resp = req.send().await.map_err(|e| SendError::Conn(scrub(&e)))?;
        let status = resp.status().as_u16();
        let mut headers = BTreeMap::new();
        for (name, value) in resp.headers() {
            if let Ok(v) = value.to_str() {
                headers.insert(name.as_str().to_ascii_lowercase(), v.to_owned());
            }
        }
        let content_type = headers.get("content-type").map(|v| media_type(v));
        let is_success = (200..300).contains(&status);
        if is_success {
            if let Some(ct) = &content_type {
                // Dump directories serve pointer and checksum files with
                // arbitrary types; the registered dump surface is trusted.
                if cap == BodyCap::Standard && !permit.lift_body_cap() && !accepted_content_type(ct)
                {
                    return Err(SendError::ContentType(ct.clone()));
                }
            }
        }
        let limit = if permit.lift_body_cap() {
            // In-memory reads from a dump location are pointer and checksum
            // files; the archives themselves go through `download`.
            DUMP_INLINE_CAP
        } else if cap == BodyCap::Robots {
            ROBOTS_BODY_CAP
        } else if content_type.as_deref() == Some("application/pdf") {
            self.cfg.fetch.max_pdf_bytes
        } else {
            self.cfg.fetch.max_body_bytes
        };
        if is_success && resp.content_length().is_some_and(|n| n > limit) {
            return Err(SendError::TooLarge);
        }
        let mut body = BytesMut::new();
        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    if (body.len() as u64).saturating_add(chunk.len() as u64) > limit {
                        if is_success {
                            return Err(SendError::TooLarge);
                        }
                        break;
                    }
                    body.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(e) => return Err(SendError::Conn(scrub(&e))),
            }
        }
        Ok(RawResponse {
            status,
            headers,
            content_type,
            body: body.freeze(),
        })
    }

    /// Streams a dump file to `dest`, resuming at `offset` with a `Range`
    /// request. Returns the HTTP status and the file's length afterwards.
    pub async fn download(&self, permit: Permit, dest: &Path, offset: u64) -> Result<(u16, u64)> {
        if !permit.lift_body_cap() {
            return Err(Error::forbidden("download needs a dump permit"));
        }
        let mut req = self
            .client
            .get(permit.url().clone())
            .timeout(Duration::from_hours(48));
        if offset > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={offset}-"));
        }
        let mut resp = req
            .send()
            .await
            .map_err(|e| Error::upstream("dump", scrub(&e)))?;
        let status = resp.status().as_u16();
        if status != 200 && status != 206 {
            return Ok((status, offset));
        }
        let append = status == 206 && offset > 0;
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(append)
            .truncate(!append)
            .open(dest)
            .await?;
        let mut written = if append { offset } else { 0 };
        loop {
            let next =
                tokio::time::timeout(Duration::from_secs(DUMP_STALL_SECS), resp.chunk()).await;
            match next {
                Err(_) => {
                    return Err(Error::upstream(
                        "dump",
                        format!("stalled for {DUMP_STALL_SECS} s"),
                    ))
                }
                Ok(Err(e)) => return Err(Error::upstream("dump", scrub(&e))),
                Ok(Ok(None)) => break,
                Ok(Ok(Some(chunk))) => {
                    file.write_all(&chunk).await?;
                    written += chunk.len() as u64;
                }
            }
        }
        file.flush().await?;
        Ok((status, written))
    }

    /// Adds the credentials a connector's API needs. They never reach the
    /// stored URL or the sidecar: the permit's URL stays as planned.
    async fn attach_credentials(
        &self,
        connector: &str,
        permit: &Permit,
        url: &mut url::Url,
        headers: &mut Vec<(reqwest::header::HeaderName, String)>,
    ) -> Result<()> {
        if permit.basis() != bb_core::enums::AccessBasis::ApiTerms {
            return Ok(());
        }
        let secrets = &self.cfg.secrets;
        match connector {
            "discogs" if !secrets.discogs_token.is_placeholder() => {
                headers.push((
                    reqwest::header::AUTHORIZATION,
                    format!("Discogs token={}", secrets.discogs_token.expose()),
                ));
            }
            "lastfm" if !secrets.lastfm_key.is_placeholder() => {
                url.query_pairs_mut()
                    .append_pair("api_key", secrets.lastfm_key.expose());
            }
            "reddit" => {
                let token = self.reddit_token().await?;
                headers.push((reqwest::header::AUTHORIZATION, format!("Bearer {token}")));
            }
            _ => {}
        }
        Ok(())
    }

    // DEVIATION: the docs name the `oauth2` crate. A client-credentials grant
    // is one POST, so it is done by hand rather than through an API that
    // cannot be checked here.
    async fn reddit_token(&self) -> Result<String> {
        {
            let guard = self
                .reddit_token
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some((token, until)) = guard.as_ref() {
                if Instant::now() < *until {
                    return Ok(token.clone());
                }
            }
        }
        let secrets = &self.cfg.secrets;
        if secrets.reddit_client_id.is_placeholder()
            || secrets.reddit_client_secret.is_placeholder()
        {
            return Err(Error::forbidden("reddit credentials are not configured"));
        }
        let resp = self
            .client
            .post(REDDIT_TOKEN_URL)
            .basic_auth(
                secrets.reddit_client_id.expose(),
                Some(secrets.reddit_client_secret.expose()),
            )
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body("grant_type=client_credentials")
            .send()
            .await
            .map_err(|e| Error::upstream("reddit", scrub(&e)))?;
        if !resp.status().is_success() {
            return Err(Error::upstream(
                "reddit",
                format!("token endpoint answered {}", resp.status().as_u16()),
            ));
        }
        let body: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| Error::upstream("reddit", scrub(&e)))?;
        let token = body
            .get("access_token")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Error::upstream("reddit", "token response has no access_token"))?
            .to_owned();
        let ttl = body
            .get("expires_in")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(3600);
        let until = Instant::now() + Duration::from_secs(ttl.saturating_sub(60).max(60));
        let mut guard = self
            .reddit_token
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *guard = Some((token.clone(), until));
        Ok(token)
    }
}

/// An error message without the URL (which may carry an API key).
fn scrub(e: &reqwest::Error) -> String {
    let kind = if e.is_timeout() {
        "timeout"
    } else if e.is_connect() {
        "connect"
    } else if e.is_body() || e.is_decode() {
        "body"
    } else {
        "request"
    };
    format!("{kind} error")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_types() {
        assert!(accepted_content_type("text/html"));
        assert!(accepted_content_type("application/sparql-results+json"));
        assert!(accepted_content_type("application/atom+xml"));
        assert!(accepted_content_type(""));
        assert!(!accepted_content_type("image/png"));
        assert!(!accepted_content_type("application/zip"));
        assert_eq!(media_type("Text/HTML; charset=utf-8"), "text/html");
    }
}
