//! The in-process response cache (ADR W-05) and conditional GET.
//!
//! Finished response bodies are cached with their `ETag`. Keys of per-entity
//! responses carry an *epoch* of that entity; `NOTIFY bb_public_invalidate`
//! bumps the epoch, which makes every cached response of the entity
//! unreachable at once (the old entries age out by TTL). An empty payload,
//! or a reconnect of the listener, drops everything.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use bb_core::config::ApiConfig;
use bytes::Bytes;
use moka::future::Cache;
use uuid::Uuid;

use super::crypto::sha256;

/// Bumped when the shape of any cached response changes, so that `ETags` of
/// an old build never validate against a new one.
pub const SHAPE_VERSION: &str = "1";

/// `Content-Type` of JSON bodies.
pub const JSON: &str = "application/json; charset=utf-8";
/// `Content-Type` of the band shell.
pub const HTML: &str = "text/html; charset=utf-8";
/// `Content-Type` of sitemaps.
pub const XML: &str = "application/xml; charset=utf-8";
/// `Content-Type` of `robots.txt`.
pub const TEXT: &str = "text/plain; charset=utf-8";

/// Search results are cached for at most this long.
const SEARCH_TTL_SECS: u64 = 30;
/// Sitemaps are cached for this long.
const SITEMAP_TTL_SECS: u64 = 3600;
/// Entities with a bumped epoch remembered before a full flush.
const MAX_EPOCHS: usize = 100_000;

/// A finished response body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cached {
    /// The body.
    pub body: Bytes,
    /// Strong `ETag`, with quotes.
    pub etag: String,
    /// `Content-Type`.
    pub content_type: &'static str,
}

impl Cached {
    /// Wraps a body; the `ETag` is a hash of the body and [`SHAPE_VERSION`].
    ///
    /// DEVIATION: `architecture.md` derives the `ETag` from the assessment ID,
    /// its `published_at`, the dispute flag and the shape version. Hashing
    /// the finished body covers all of those and everything else in the
    /// response, and needs no per-endpoint rule.
    #[must_use]
    pub fn new(body: impl Into<Bytes>, content_type: &'static str) -> Self {
        let body: Bytes = body.into();
        let etag = etag_for(&body);
        Self {
            body,
            etag,
            content_type,
        }
    }

    /// A JSON body.
    #[must_use]
    pub fn json(value: &serde_json::Value) -> Self {
        Self::new(value.to_string(), JSON)
    }
}

/// The strong `ETag` of a body.
#[must_use]
pub fn etag_for(body: &[u8]) -> String {
    let mut input = Vec::with_capacity(body.len() + 8);
    input.extend_from_slice(SHAPE_VERSION.as_bytes());
    input.push(0);
    input.extend_from_slice(body);
    format!("\"{}\"", hex::encode(&sha256(&input)[..16]))
}

/// Whether `If-None-Match` lists `etag` (or `*`). Weak validators match
/// their strong form, as RFC 9110 prescribes for `If-None-Match`.
#[must_use]
pub fn if_none_match(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .any(|candidate| {
            candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate) == etag
        })
}

/// Builds the response for a cached body: 304 when the client already has
/// it, else 200 with `ETag` and `Cache-Control`.
#[must_use]
pub fn respond(
    request_headers: &HeaderMap,
    cached: &Cached,
    cache_control: &'static str,
) -> Response {
    let not_modified = if_none_match(request_headers, &cached.etag);
    let mut resp = if not_modified {
        let mut r = Response::new(Body::empty());
        *r.status_mut() = StatusCode::NOT_MODIFIED;
        r
    } else {
        let mut r = Response::new(Body::from(cached.body.clone()));
        r.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(cached.content_type),
        );
        r
    };
    let headers = resp.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&cached.etag) {
        headers.insert(header::ETAG, v);
    }
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    resp
}

/// The caches of the public router.
pub struct ResponseCache {
    main: Cache<String, Cached>,
    search: Cache<String, Cached>,
    sitemap: Cache<String, Cached>,
    global_epoch: AtomicU64,
    epochs: Mutex<HashMap<Uuid, u64>>,
}

impl std::fmt::Debug for ResponseCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResponseCache").finish_non_exhaustive()
    }
}

impl ResponseCache {
    /// Caches sized and timed from `[api]`.
    #[must_use]
    pub fn new(api: &ApiConfig) -> Self {
        let ttl = api.cache_ttl_secs.max(1);
        let cap = api.cache_max_entries.max(16);
        Self {
            main: Cache::builder()
                .max_capacity(cap)
                .time_to_live(Duration::from_secs(ttl))
                .build(),
            search: Cache::builder()
                .max_capacity(cap)
                .time_to_live(Duration::from_secs(ttl.min(SEARCH_TTL_SECS)))
                .build(),
            sitemap: Cache::builder()
                .max_capacity(64)
                .time_to_live(Duration::from_secs(SITEMAP_TTL_SECS))
                .build(),
            global_epoch: AtomicU64::new(0),
            epochs: Mutex::new(HashMap::new()),
        }
    }

    fn epoch_of(&self, entity: Uuid) -> u64 {
        self.epochs
            .lock()
            .ok()
            .and_then(|m| m.get(&entity).copied())
            .unwrap_or(0)
    }

    /// The cache key of a per-entity response: `<prefix>:<id>:<epochs>:<rest>`.
    #[must_use]
    pub fn entity_key(&self, prefix: &str, entity: Uuid, rest: &str) -> String {
        let global = self.global_epoch.load(Ordering::Relaxed);
        format!(
            "{prefix}:{entity}:{global}.{}:{rest}",
            self.epoch_of(entity)
        )
    }

    /// A per-entity or site-wide response, if cached.
    pub async fn get(&self, key: &str) -> Option<Cached> {
        let hit = self.main.get(key).await;
        count(hit.is_some(), "main");
        hit
    }

    /// Caches a response.
    pub async fn put(&self, key: String, value: Cached) {
        self.main.insert(key, value).await;
    }

    /// A search page, if cached.
    pub async fn get_search(&self, key: &str) -> Option<Cached> {
        let hit = self.search.get(key).await;
        count(hit.is_some(), "search");
        hit
    }

    /// Caches a search page (30 s).
    pub async fn put_search(&self, key: String, value: Cached) {
        self.search.insert(key, value).await;
    }

    /// A sitemap document, if cached.
    pub async fn get_sitemap(&self, key: &str) -> Option<Cached> {
        self.sitemap.get(key).await
    }

    /// Caches a sitemap document (1 h).
    pub async fn put_sitemap(&self, key: String, value: Cached) {
        self.sitemap.insert(key, value).await;
    }

    /// Makes every cached response of one entity unreachable. Sitemaps are
    /// dropped as well, since the entity may have become (non-)indexable.
    pub fn invalidate_entity(&self, entity: Uuid) {
        let mut flush = false;
        if let Ok(mut map) = self.epochs.lock() {
            if map.len() >= MAX_EPOCHS {
                map.clear();
                flush = true;
            } else {
                *map.entry(entity).or_insert(0) += 1;
            }
        }
        if flush {
            self.invalidate_all();
        } else {
            self.sitemap.invalidate_all();
        }
        metrics::counter!("bb_public_cache_invalidations_total", "scope" => "entity").increment(1);
    }

    /// Drops everything.
    pub fn invalidate_all(&self) {
        self.global_epoch.fetch_add(1, Ordering::Relaxed);
        self.main.invalidate_all();
        self.search.invalidate_all();
        self.sitemap.invalidate_all();
        metrics::counter!("bb_public_cache_invalidations_total", "scope" => "all").increment(1);
    }

    /// Applies one `bb_public_invalidate` payload: an entity ID, or anything
    /// else for "everything".
    pub fn apply_notification(&self, payload: &str) {
        match Uuid::parse_str(payload.trim()) {
            Ok(id) => self.invalidate_entity(id),
            Err(_) => self.invalidate_all(),
        }
    }
}

fn count(hit: bool, cache: &'static str) {
    let outcome = if hit { "hit" } else { "miss" };
    metrics::counter!("bb_public_cache_total", "cache" => cache, "outcome" => outcome).increment(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn etag_is_strong_and_stable() {
        let a = etag_for(b"{\"a\":1}");
        assert!(a.starts_with('"') && a.ends_with('"') && a.len() == 34);
        assert_eq!(a, etag_for(b"{\"a\":1}"));
        assert_ne!(a, etag_for(b"{\"a\":2}"));
    }

    #[test]
    fn if_none_match_lists_and_weak_forms() {
        let etag = etag_for(b"x");
        let mut h = HeaderMap::new();
        assert!(!if_none_match(&h, &etag));
        h.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_str(&format!("\"other\", W/{etag}")).unwrap(),
        );
        assert!(if_none_match(&h, &etag));
        h.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        assert!(if_none_match(&h, &etag));
        h.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"nope\""));
        assert!(!if_none_match(&h, &etag));
    }

    #[test]
    fn respond_304_and_200() {
        let cached = Cached::json(&serde_json::json!({"a": 1}));
        let mut h = HeaderMap::new();
        let ok = respond(&h, &cached, "public, max-age=60");
        assert_eq!(ok.status(), StatusCode::OK);
        assert_eq!(
            ok.headers().get(header::ETAG).unwrap().to_str().unwrap(),
            cached.etag
        );
        assert_eq!(
            ok.headers().get(header::CACHE_CONTROL).unwrap(),
            "public, max-age=60"
        );
        h.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_str(&cached.etag).unwrap(),
        );
        let not_modified = respond(&h, &cached, "public, max-age=60");
        assert_eq!(not_modified.status(), StatusCode::NOT_MODIFIED);
        assert!(not_modified.headers().contains_key(header::ETAG));
    }

    #[test]
    fn invalidating_an_entity_changes_its_keys_only() {
        let cache = ResponseCache::new(&ApiConfig::default());
        let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
        let (ka, kb) = (
            cache.entity_key("band", a, ""),
            cache.entity_key("band", b, ""),
        );
        cache.apply_notification(&a.to_string());
        assert_ne!(cache.entity_key("band", a, ""), ka);
        assert_eq!(cache.entity_key("band", b, ""), kb);
        cache.apply_notification("");
        assert_ne!(cache.entity_key("band", b, ""), kb);
    }
}
