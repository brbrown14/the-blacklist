//! Server-side sessions (`authn-authz.md`, "Sessions"): the `tower-sessions`
//! layer over `tower_sessions.session`, and the signature on the cookie.
//!
//! The workspace builds `tower-sessions` without its `signed` feature, so the
//! cookie is signed here: an outer middleware appends
//! `.<base64url(HMAC-SHA-256(session_key, id))>` to the session ID on the way
//! out and verifies and strips it on the way in. A cookie with a missing or
//! wrong signature is dropped before the session layer sees it, so a guessed
//! or stolen-from-the-database session ID is useless without the key.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::HeaderValue;
use axum::middleware::Next;
use axum::response::Response;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, Mac};
use sha2::Sha256;
// UNVERIFIED: tower-sessions 0.15 exports `SessionManagerLayer`, `Expiry`
// and `cookie::SameSite` at these paths and the builder methods below exist
// with these names (they do in 0.12–0.14).
use tower_sessions::cookie::SameSite;
use tower_sessions::{Expiry, SessionManagerLayer};
// UNVERIFIED: tower-sessions-sqlx-store 0.16 `PostgresStore::new(PgPool)`,
// default schema `tower_sessions`, table `session`. `migrate()` is not
// called: the table comes from the project's migrations.
use tower_sessions_sqlx_store::PostgresStore;

/// Session key: staff user ID (UUID).
pub const K_STAFF: &str = "staff_id";
/// Session key: time of the last OIDC login, Unix seconds.
pub const K_LOGIN_AT: &str = "login_at";
/// Session key: time of the last request, Unix seconds.
pub const K_LAST_SEEN: &str = "last_seen";
/// Session key: CSRF token.
pub const K_CSRF: &str = "csrf";
/// Session key: the login in flight (state, nonce, PKCE verifier).
pub const K_PENDING: &str = "oidc_pending";

/// Cookie name: `__Host-` prefixed when served over HTTPS (the prefix
/// requires `Secure`), plain in local development over HTTP.
#[must_use]
pub fn cookie_name(https: bool) -> &'static str {
    if https {
        "__Host-bb_admin"
    } else {
        "bb_admin"
    }
}

/// Builds the session layer. The store expiry is the idle timeout plus a
/// margin; the exact idle and absolute limits are enforced by the guard with
/// the application clock.
#[must_use]
pub fn layer(
    pool: bb_db::PgPool,
    https: bool,
    idle_minutes: u32,
) -> SessionManagerLayer<PostgresStore> {
    let store = PostgresStore::new(pool);
    SessionManagerLayer::new(store)
        .with_name(cookie_name(https))
        .with_secure(https)
        .with_http_only(true)
        .with_same_site(SameSite::Lax)
        .with_path("/")
        .with_expiry(Expiry::OnInactivity(time::Duration::minutes(
            i64::from(idle_minutes) + 5,
        )))
}

/// Decodes a configured key: hex when it is valid hex, else the raw bytes.
#[must_use]
pub fn key_bytes(secret: &str) -> Vec<u8> {
    let s = secret.trim();
    match hex::decode(s) {
        Ok(bytes) if !bytes.is_empty() => bytes,
        _ => s.as_bytes().to_vec(),
    }
}

/// Signs and verifies the session cookie.
#[derive(Clone)]
pub struct CookieSigner {
    name: &'static str,
    /// Current key first, then the previous key (accepted, never used to sign).
    keys: Vec<Vec<u8>>,
}

impl std::fmt::Debug for CookieSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CookieSigner")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl CookieSigner {
    /// A signer for cookie `name`. An empty `current` key (development only;
    /// configuration validation refuses it in live profiles) is replaced by a
    /// random per-process key, so sessions end at restart.
    #[must_use]
    pub fn new(name: &'static str, current: &str, previous: &str) -> Self {
        let mut keys = Vec::new();
        if current.trim().is_empty() {
            keys.push(crate::entropy::random_bytes::<32>().to_vec());
        } else {
            keys.push(key_bytes(current));
        }
        if !previous.trim().is_empty() {
            keys.push(key_bytes(previous));
        }
        Self { name, keys }
    }

    fn mac(key: &[u8], id: &str) -> Option<Hmac<Sha256>> {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).ok()?;
        mac.update(b"bb-admin-session\0");
        mac.update(id.as_bytes());
        Some(mac)
    }

    /// `<id>.<signature>`.
    #[must_use]
    pub fn sign(&self, id: &str) -> String {
        let sig = self
            .keys
            .first()
            .and_then(|k| Self::mac(k, id))
            .map(|m| URL_SAFE_NO_PAD.encode(m.finalize().into_bytes()))
            .unwrap_or_default();
        format!("{id}.{sig}")
    }

    /// The session ID of a signed cookie value, when a signature by one of
    /// the keys checks out.
    #[must_use]
    pub fn verify<'a>(&self, value: &'a str) -> Option<&'a str> {
        let (id, sig) = value.rsplit_once('.')?;
        if id.is_empty() {
            return None;
        }
        let sig = URL_SAFE_NO_PAD.decode(sig).ok()?;
        self.keys
            .iter()
            .any(|k| Self::mac(k, id).is_some_and(|m| m.verify_slice(&sig).is_ok()))
            .then_some(id)
    }

    /// Rewrites one `Cookie` header: our cookie loses its signature when it
    /// verifies and is removed when it does not; other cookies pass.
    #[must_use]
    pub fn rewrite_cookie_header(&self, header: &str) -> String {
        let mut out: Vec<String> = Vec::new();
        for pair in header.split(';') {
            let pair = pair.trim();
            if pair.is_empty() {
                continue;
            }
            match pair.split_once('=') {
                Some((name, value)) if name.trim() == self.name => {
                    if let Some(id) = self.verify(value.trim()) {
                        out.push(format!("{}={id}", self.name));
                    }
                }
                _ => out.push(pair.to_owned()),
            }
        }
        out.join("; ")
    }

    /// Rewrites one `Set-Cookie` header: when it sets our cookie to a
    /// non-empty value, the value gets its signature. `None` leaves the
    /// header as it is.
    #[must_use]
    pub fn rewrite_set_cookie(&self, header: &str) -> Option<String> {
        let rest = header.strip_prefix(self.name)?.strip_prefix('=')?;
        let (value, attrs) = match rest.split_once(';') {
            Some((v, a)) => (v, Some(a)),
            None => (rest, None),
        };
        if value.is_empty() || value.contains('.') {
            return None;
        }
        let signed = self.sign(value);
        Some(match attrs {
            Some(a) => format!("{}={signed};{a}", self.name),
            None => format!("{}={signed}", self.name),
        })
    }
}

/// Middleware outside the session layer: verifies the cookie signature on
/// the request and signs the cookie on the response.
pub async fn sign_cookies(
    State(signer): State<Arc<CookieSigner>>,
    mut req: Request,
    next: Next,
) -> Response {
    let incoming: Vec<String> = req
        .headers()
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .map(str::to_owned)
        .collect();
    if !incoming.is_empty() {
        req.headers_mut().remove(COOKIE);
        for h in &incoming {
            let rewritten = signer.rewrite_cookie_header(h);
            if rewritten.is_empty() {
                continue;
            }
            if let Ok(v) = HeaderValue::from_str(&rewritten) {
                req.headers_mut().append(COOKIE, v);
            }
        }
    }
    let mut resp = next.run(req).await;
    let outgoing: Vec<HeaderValue> = resp.headers().get_all(SET_COOKIE).iter().cloned().collect();
    if !outgoing.is_empty() {
        resp.headers_mut().remove(SET_COOKIE);
        for v in outgoing {
            let replaced = v
                .to_str()
                .ok()
                .and_then(|s| signer.rewrite_set_cookie(s))
                .and_then(|s| HeaderValue::from_str(&s).ok());
            resp.headers_mut().append(SET_COOKIE, replaced.unwrap_or(v));
        }
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signer() -> CookieSigner {
        CookieSigner::new("bb_admin", "00112233445566778899aabbccddeeff", "")
    }

    #[test]
    fn sign_then_verify() {
        let s = signer();
        let signed = s.sign("abcDEF_-123");
        assert_eq!(s.verify(&signed), Some("abcDEF_-123"));
        assert_eq!(s.verify("abcDEF_-123"), None);
        assert_eq!(s.verify("abcDEF_-123.AAAA"), None);
        let mut tampered = signed.clone();
        tampered.replace_range(0..1, "x");
        assert_eq!(s.verify(&tampered), None);
    }

    #[test]
    fn previous_key_is_accepted() {
        let old = CookieSigner::new("bb_admin", "aa", "");
        let new = CookieSigner::new("bb_admin", "bb", "aa");
        assert_eq!(new.verify(&old.sign("id1")), Some("id1"));
        assert_eq!(old.verify(&new.sign("id1")), None);
    }

    #[test]
    fn request_cookie_is_stripped_or_dropped() {
        let s = signer();
        let good = format!("theme=dark; bb_admin={}", s.sign("sid"));
        assert_eq!(s.rewrite_cookie_header(&good), "theme=dark; bb_admin=sid");
        assert_eq!(
            s.rewrite_cookie_header("bb_admin=sid; theme=dark"),
            "theme=dark"
        );
        assert_eq!(s.rewrite_cookie_header("bb_admin=sid.bogus"), "");
    }

    #[test]
    fn set_cookie_is_signed_once() {
        let s = signer();
        let out = s
            .rewrite_set_cookie("bb_admin=sid; HttpOnly; Path=/")
            .unwrap_or_default();
        assert!(out.starts_with("bb_admin=sid."));
        assert!(out.ends_with("; HttpOnly; Path=/"));
        assert_eq!(s.rewrite_set_cookie("bb_admin=; Max-Age=0"), None);
        assert_eq!(s.rewrite_set_cookie("other=1"), None);
        assert_eq!(s.rewrite_set_cookie(&out), None);
    }

    #[test]
    fn key_decoding() {
        assert_eq!(key_bytes("0a0b"), vec![0x0a, 0x0b]);
        assert_eq!(key_bytes("not hex"), b"not hex".to_vec());
    }
}
