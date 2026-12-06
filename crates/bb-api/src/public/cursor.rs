//! Opaque, signed pagination cursors (ADR W-12). A cursor is
//! `base64url(json) "." base64url(mac)` where the JSON is
//! `{"k": kind, "e": expiry, "p": payload}` and the MAC is the first 16 bytes
//! of HMAC-SHA-256 under `secrets.cursor_key`. Cursors expire after one hour
//! and are bound to the endpoint kind that issued them.

use bb_core::config::Secret;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

use super::crypto::{b64, ct_eq, hmac_sha256, unb64};
use crate::entropy::random_bytes;
use crate::error::ApiError;

/// Cursor lifetime in seconds.
pub const CURSOR_TTL_SECS: i64 = 3600;
const MAC_LEN: usize = 16;

#[derive(Serialize, Deserialize)]
struct Envelope {
    k: String,
    e: i64,
    p: Value,
}

/// Signs and checks cursors.
pub struct CursorSigner {
    key: Vec<u8>,
}

impl std::fmt::Debug for CursorSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CursorSigner(***)")
    }
}

fn invalid() -> ApiError {
    ApiError::bad_request("The cursor is invalid or has expired. Start again from the first page.")
}

impl CursorSigner {
    /// From `secrets.cursor_key`; a random per-process key when unset (dev).
    #[must_use]
    pub fn from_secret(secret: &Secret) -> Self {
        if secret.is_empty() {
            Self {
                key: random_bytes::<32>().to_vec(),
            }
        } else {
            Self {
                key: secret.expose().as_bytes().to_vec(),
            }
        }
    }

    /// From explicit key bytes (tests).
    #[must_use]
    #[allow(dead_code)]
    pub fn from_key(key: &[u8]) -> Self {
        Self { key: key.to_vec() }
    }

    fn mac(&self, body: &str) -> Vec<u8> {
        hmac_sha256(&self.key, body.as_bytes())[..MAC_LEN].to_vec()
    }

    /// Encodes `payload` as a cursor of `kind`.
    pub fn encode<T: Serialize>(
        &self,
        kind: &str,
        payload: &T,
        now: OffsetDateTime,
    ) -> Result<String, ApiError> {
        let envelope = Envelope {
            k: kind.to_owned(),
            e: now.unix_timestamp() + CURSOR_TTL_SECS,
            p: serde_json::to_value(payload).map_err(ApiError::internal)?,
        };
        let json = serde_json::to_vec(&envelope).map_err(ApiError::internal)?;
        let body = b64(&json);
        let mac = b64(&self.mac(&body));
        Ok(format!("{body}.{mac}"))
    }

    /// Decodes a cursor of `kind`. A forged, foreign or expired cursor is a
    /// 400.
    pub fn decode<T: DeserializeOwned>(
        &self,
        kind: &str,
        cursor: &str,
        now: OffsetDateTime,
    ) -> Result<T, ApiError> {
        if cursor.len() > 2048 {
            return Err(invalid());
        }
        let (body, mac) = cursor.split_once('.').ok_or_else(invalid)?;
        let given = unb64(mac).ok_or_else(invalid)?;
        if !ct_eq(&given, &self.mac(body)) {
            return Err(invalid());
        }
        let json = unb64(body).ok_or_else(invalid)?;
        let envelope: Envelope = serde_json::from_slice(&json).map_err(|_| invalid())?;
        if envelope.k != kind || envelope.e < now.unix_timestamp() {
            return Err(invalid());
        }
        serde_json::from_value(envelope.p).map_err(|_| invalid())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Page {
        q: String,
        o: u32,
    }

    const NOW: OffsetDateTime = datetime!(2027-03-02 10:15:00 UTC);

    #[test]
    fn round_trip() {
        let s = CursorSigner::from_key(b"k");
        let c = s
            .encode(
                "search",
                &Page {
                    q: "burzum".into(),
                    o: 20,
                },
                NOW,
            )
            .unwrap();
        assert!(!c.contains("burzum"));
        let back: Page = s.decode("search", &c, NOW).unwrap();
        assert_eq!(
            back,
            Page {
                q: "burzum".into(),
                o: 20
            }
        );
    }

    #[test]
    fn tampering_wrong_kind_wrong_key_and_expiry_fail() {
        let s = CursorSigner::from_key(b"k");
        let c = s
            .encode(
                "search",
                &Page {
                    q: "x".into(),
                    o: 1,
                },
                NOW,
            )
            .unwrap();
        assert!(s.decode::<Page>("evidence", &c, NOW).is_err());
        assert!(CursorSigner::from_key(b"other")
            .decode::<Page>("search", &c, NOW)
            .is_err());
        let mut tampered = c.clone();
        tampered.replace_range(0..1, if c.starts_with('A') { "B" } else { "A" });
        assert!(s.decode::<Page>("search", &tampered, NOW).is_err());
        assert!(s.decode::<Page>("search", "garbage", NOW).is_err());
        let late = NOW + time::Duration::seconds(CURSOR_TTL_SECS + 1);
        assert!(s.decode::<Page>("search", &c, late).is_err());
        let in_time = NOW + time::Duration::seconds(CURSOR_TTL_SECS - 1);
        assert!(s.decode::<Page>("search", &c, in_time).is_ok());
    }
}
