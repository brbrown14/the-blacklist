//! Who a public request comes from: an address key for rate limiting and a
//! daily-salted hash for storage (`abuse-protection.md`, "Client identity").
//! There are no accounts and no cookies.

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap};
use axum::middleware::Next;
use axum::response::Response;
use bb_core::config::Secret;
use time::Date;

use super::crypto::{hmac_sha256, sha256};
use super::PublicState;
use crate::clientip;
use crate::entropy::random_bytes;

/// The identity of the client of one request. Inserted into the request
/// extensions by [`identify`].
#[derive(Clone)]
pub struct ClientInfo {
    /// Address key (IPv4 address or IPv6 /64). In memory only: never logged,
    /// never stored.
    pub key: String,
    /// `sha256(daily_salt || key)`: what `client_hash` columns store.
    pub hash: [u8; 32],
    /// Whether the user agent looks like a crawler (not counted as demand).
    pub is_bot: bool,
}

impl std::fmt::Debug for ClientInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientInfo")
            .field("is_bot", &self.is_bot)
            .finish_non_exhaustive()
    }
}

/// The source of the daily salt.
///
/// With `secrets.client_hash_key` set, the salt of a day is
/// `HMAC(key, "bb-client-salt:" || date)`: it changes at 00:00 UTC, is never
/// written anywhere, and survives a restart, so the per-client-day caps keep
/// counting. Without the key (dev) the seed is random per process. Hashes
/// of different days cannot be linked without the key.
pub struct DailySalt {
    seed: Vec<u8>,
}

impl std::fmt::Debug for DailySalt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DailySalt(***)")
    }
}

impl DailySalt {
    /// From `secrets.client_hash_key`, or a random seed when it is unset.
    #[must_use]
    pub fn from_secret(secret: &Secret) -> Self {
        if secret.is_empty() {
            Self {
                seed: random_bytes::<32>().to_vec(),
            }
        } else {
            Self {
                seed: secret.expose().as_bytes().to_vec(),
            }
        }
    }

    /// From explicit seed bytes (tests).
    #[must_use]
    #[allow(dead_code)]
    pub fn from_seed(seed: &[u8]) -> Self {
        Self {
            seed: seed.to_vec(),
        }
    }

    fn salt_for(&self, day: Date) -> [u8; 32] {
        let label = format!(
            "bb-client-salt:{:04}-{:02}-{:02}",
            day.year(),
            u8::from(day.month()),
            day.day()
        );
        hmac_sha256(&self.seed, label.as_bytes())
    }

    /// The storage hash of an address key on `day`.
    #[must_use]
    pub fn client_hash(&self, day: Date, address_key: &str) -> [u8; 32] {
        let salt = self.salt_for(day);
        let mut input = Vec::with_capacity(salt.len() + address_key.len());
        input.extend_from_slice(&salt);
        input.extend_from_slice(address_key.as_bytes());
        sha256(&input)
    }
}

const BOT_MARKERS: &[&str] = &[
    "bot",
    "crawl",
    "spider",
    "slurp",
    "curl/",
    "wget/",
    "python-requests",
    "httpclient",
    "scrapy",
    "headless",
    "facebookexternalhit",
    "preview",
    "monitor",
    "feedfetcher",
];

/// Whether a user agent belongs to the crawler class (or is missing).
#[must_use]
pub fn looks_like_bot(headers: &HeaderMap) -> bool {
    let Some(ua) = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
    else {
        return true;
    };
    let ua = ua.to_ascii_lowercase();
    ua.trim().is_empty() || BOT_MARKERS.iter().any(|m| ua.contains(m))
}

/// Outermost middleware of the public router: works out the client address
/// behind the trusted proxies and stores a [`ClientInfo`] in the request.
pub async fn identify(State(s): State<PublicState>, mut req: Request, next: Next) -> Response {
    let peer = clientip::peer_ip(&req);
    let ip = clientip::client_ip(req.headers(), peer, s.app.cfg.api.trusted_proxies);
    let key = clientip::address_key(ip);
    let hash = s.salt.client_hash(s.app.clock.today(), &key);
    let is_bot = looks_like_bot(req.headers());
    req.extensions_mut()
        .insert(ClientInfo { key, hash, is_bot });
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use time::macros::date;

    #[test]
    fn hash_changes_with_the_day_and_the_client() {
        let salt = DailySalt::from_seed(b"seed");
        let a1 = salt.client_hash(date!(2026 - 12 - 01), "4:192.0.2.1");
        let a2 = salt.client_hash(date!(2026 - 12 - 02), "4:192.0.2.1");
        let b1 = salt.client_hash(date!(2026 - 12 - 01), "4:192.0.2.2");
        assert_ne!(a1, a2);
        assert_ne!(a1, b1);
        assert_eq!(a1, salt.client_hash(date!(2026 - 12 - 01), "4:192.0.2.1"));
        assert_ne!(
            a1,
            DailySalt::from_seed(b"other").client_hash(date!(2026 - 12 - 01), "4:192.0.2.1")
        );
    }

    #[test]
    fn bots_by_user_agent() {
        let mut h = HeaderMap::new();
        assert!(looks_like_bot(&h));
        h.insert(
            header::USER_AGENT,
            HeaderValue::from_static("Mozilla/5.0 (compatible; Googlebot/2.1)"),
        );
        assert!(looks_like_bot(&h));
        h.insert(
            header::USER_AGENT,
            HeaderValue::from_static("Mozilla/5.0 (X11; Linux x86_64) Firefox/133.0"),
        );
        assert!(!looks_like_bot(&h));
    }
}
