//! The self-hosted proof-of-work challenge on public POSTs
//! (`abuse-protection.md`, "Proof-of-work challenge"; ADR W-09).
//!
//! ```text
//! challenge = v1.<issued_at>.<difficulty>.<salt>.<mac>
//!   issued_at   unix seconds
//!   difficulty  leading zero bits required
//!   salt        16 random bytes, base64url without padding
//!   mac         HMAC-SHA-256(key, "v1.<issued_at>.<difficulty>.<salt>"), base64url
//!
//! solution  = X-BB-Challenge: <challenge>.<nonce>
//!   nonce       1–64 characters of [A-Za-z0-9_-]
//!   condition   SHA-256(ascii(<salt>) || ascii(<nonce>)) has ≥ difficulty leading zero bits
//! ```
//!
//! The hash input is the salt **as the text that appears in the challenge**
//! followed by the nonce text, so a browser needs no base64 decoding. The
//! server keeps no per-challenge state except the set of solved salts until
//! they expire (replay protection).

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use bb_core::config::{ApiConfig, CaptchaMode, Secret};
use time::OffsetDateTime;

use super::crypto::{b64, ct_eq, hmac_sha256, leading_zero_bits, sha256, unb64};
use crate::entropy::random_bytes;
use crate::error::ApiError;

/// Header that carries the solved challenge.
pub const CHALLENGE_HEADER: &str = "x-bb-challenge";
/// Name of the algorithm in the challenge response.
pub const ALGORITHM: &str = "sha256-leading-zero-bits";
/// Highest difficulty ever asked for.
pub const MAX_BITS: u8 = 26;
/// Extra bits for disputes over tips and analysis requests.
const DISPUTE_EXTRA_BITS: u8 = 2;
/// Extra bits for an entity whose forms are being flooded.
const FLOOD_EXTRA_BITS: u8 = 4;
/// Width of one volume bucket.
const BUCKET_SECS: i64 = 600;
/// Buckets in seven days.
const BUCKETS_KEPT: usize = 7 * 24 * 6;
/// A quiet site has a median of zero posts per bucket; surges are measured
/// against at least this many.
const MIN_BASELINE: u32 = 10;
/// Minimum time between issue and submit on the forms.
pub const MIN_FILL_SECS: i64 = 3;

/// Which public POST a challenge is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// `POST /bands/{id}/request-analysis`
    RequestAnalysis,
    /// `POST /tips`
    Tips,
    /// `POST /disputes`
    Disputes,
}

impl Purpose {
    /// Parses the `for` query parameter of `GET /challenge`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "request-analysis" => Some(Self::RequestAnalysis),
            "tips" => Some(Self::Tips),
            "disputes" => Some(Self::Disputes),
            _ => None,
        }
    }

    /// Metric label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::RequestAnalysis => "request_analysis",
            Self::Tips => "tips",
            Self::Disputes => "disputes",
        }
    }
}

/// Why a solution was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChallengeError {
    /// No `X-BB-Challenge` header.
    Missing,
    /// Not of the documented shape.
    Malformed,
    /// The MAC does not verify (forged, or the secret was rotated).
    BadMac,
    /// Older than the validity window, or issued in the future.
    Expired,
    /// Issued at a lower difficulty than is required now.
    TooEasy,
    /// The hash condition does not hold.
    WrongSolution,
    /// Already used.
    Replayed,
    /// Submitted sooner after issue than a person could fill the form.
    TooFast,
}

impl ChallengeError {
    /// Metric label (`bb_challenge_failed_total{reason}`).
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Malformed => "malformed",
            Self::BadMac => "bad_mac",
            Self::Expired => "expired",
            Self::TooEasy => "low_difficulty",
            Self::WrongSolution => "wrong_solution",
            Self::Replayed => "replay",
            Self::TooFast => "too_fast",
        }
    }

    /// The problem document: 428 `challenge-required` when the header is
    /// missing, 422 `challenge-invalid` otherwise (`api-spec.md`).
    ///
    /// DEVIATION from `error.rs`: its `challenge_required()` /
    /// `challenge_invalid()` helpers answer 403; the public API spec and its
    /// tests name 428 and 422, so the same slugs are sent with those codes.
    #[must_use]
    pub fn into_api_error(self, required_bits: u8) -> ApiError {
        use axum::http::StatusCode;
        let extra = serde_json::json!({ "required_difficulty": required_bits });
        match self {
            Self::Missing => ApiError::new(
                StatusCode::PRECONDITION_REQUIRED,
                "challenge-required",
                "Challenge required",
                "Solve a challenge from /api/v1/challenge and resend with the X-BB-Challenge header.",
            )
            .with_extra(extra),
            other => {
                let detail = match other {
                    Self::Expired => "The challenge has expired. Fetch a new one.",
                    Self::TooEasy => "The challenge difficulty is too low for this request. Fetch a new one.",
                    Self::Replayed => "The challenge was already used. Fetch a new one.",
                    Self::TooFast => "The form was submitted too quickly. Wait a few seconds and try again.",
                    Self::WrongSolution => "The challenge solution is wrong.",
                    _ => "The challenge is not valid. Fetch a new one.",
                };
                ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "challenge-invalid", "Challenge invalid", detail)
                    .with_extra(extra)
            }
        }
    }
}

/// The verifier behind `X-BB-Challenge` (OD-3: a third-party captcha can be
/// swapped in behind the same header by implementing this trait).
pub trait ChallengeVerifier: Send + Sync {
    /// Checks a solved challenge. `required_bits` is the difficulty the
    /// request needs now; `min_age_secs` the minimum fill time.
    fn verify(
        &self,
        header: Option<&str>,
        required_bits: u8,
        min_age_secs: i64,
        now: OffsetDateTime,
    ) -> Result<(), ChallengeError>;
}

/// An issued challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issued {
    /// The challenge text.
    pub challenge: String,
    /// Leading zero bits required.
    pub difficulty: u8,
    /// When it stops being accepted.
    pub expires_at: OffsetDateTime,
}

#[derive(Debug, Default)]
struct Volume {
    /// `(bucket index, posts)`, oldest first.
    buckets: VecDeque<(i64, u32)>,
}

impl Volume {
    fn record(&mut self, now_unix: i64) {
        let idx = now_unix.div_euclid(BUCKET_SECS);
        match self.buckets.back_mut() {
            Some((last, n)) if *last == idx => *n = n.saturating_add(1),
            _ => self.buckets.push_back((idx, 1)),
        }
        self.trim(idx);
    }

    fn trim(&mut self, idx: i64) {
        let oldest = idx - i64::try_from(BUCKETS_KEPT).unwrap_or(1008);
        while self.buckets.front().is_some_and(|(b, _)| *b < oldest) {
            self.buckets.pop_front();
        }
    }

    /// Extra bits for the current POST volume: +2 above 3× the seven-day
    /// median per ten minutes, +4 above 10×.
    fn surge_bits(&self, now_unix: i64) -> u8 {
        let idx = now_unix.div_euclid(BUCKET_SECS);
        let oldest = idx - i64::try_from(BUCKETS_KEPT).unwrap_or(1008);
        let current = self
            .buckets
            .iter()
            .find(|(b, _)| *b == idx)
            .map_or(0, |(_, n)| *n);
        let mut past: Vec<u32> = self
            .buckets
            .iter()
            .filter(|(b, _)| *b < idx && *b >= oldest)
            .map(|(_, n)| *n)
            .collect();
        // Buckets without posts are not stored; they count as zero.
        past.resize(BUCKETS_KEPT.max(past.len()), 0);
        past.sort_unstable();
        let median = past.get(past.len() / 2).copied().unwrap_or(0);
        let baseline = median.max(MIN_BASELINE);
        if current > baseline.saturating_mul(10) {
            4
        } else if current > baseline.saturating_mul(3) {
            2
        } else {
            0
        }
    }
}

/// The proof-of-work issuer and verifier.
pub struct PowChallenge {
    key: Vec<u8>,
    mode: CaptchaMode,
    base_bits: u8,
    ttl_secs: i64,
    seen: Mutex<HashMap<String, i64>>,
    volume: Mutex<Volume>,
}

impl std::fmt::Debug for PowChallenge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PowChallenge")
            .field("mode", &self.mode)
            .field("base_bits", &self.base_bits)
            .finish_non_exhaustive()
    }
}

fn valid_nonce(nonce: &str) -> bool {
    !nonce.is_empty()
        && nonce.len() <= 64
        && nonce
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Whether `SHA-256(salt || nonce)` meets `bits` (both taken as text).
#[must_use]
pub fn solves(salt: &str, nonce: &str, bits: u8) -> bool {
    let mut input = Vec::with_capacity(salt.len() + nonce.len());
    input.extend_from_slice(salt.as_bytes());
    input.extend_from_slice(nonce.as_bytes());
    leading_zero_bits(&sha256(&input)) >= u32::from(bits)
}

impl PowChallenge {
    /// From `[api]` and `secrets.challenge_hmac_key`. Without a key (dev) a
    /// random one is used for the life of the process.
    #[must_use]
    pub fn new(api: &ApiConfig, key: &Secret) -> Self {
        let key = if key.is_empty() {
            random_bytes::<32>().to_vec()
        } else {
            key.expose().as_bytes().to_vec()
        };
        Self::with_key(key, api.captcha, api.pow_difficulty_bits, api.pow_ttl_secs)
    }

    /// From explicit values (tests).
    #[must_use]
    pub fn with_key(key: Vec<u8>, mode: CaptchaMode, base_bits: u8, ttl_secs: u64) -> Self {
        Self {
            key,
            mode,
            base_bits: base_bits.min(MAX_BITS),
            ttl_secs: i64::try_from(ttl_secs.clamp(30, 3600)).unwrap_or(300),
            seen: Mutex::new(HashMap::new()),
            volume: Mutex::new(Volume::default()),
        }
    }

    /// Whether POSTs must carry a solved challenge.
    #[must_use]
    pub fn enforced(&self) -> bool {
        self.mode != CaptchaMode::Off
    }

    /// The difficulty a request needs at `now`: base, +2 for disputes, the
    /// adaptive surge bits, +4 for a flooded entity, capped at 26. A
    /// challenge asked for without a purpose is issued at the dispute level
    /// so that it is good for every route.
    #[must_use]
    pub fn required_bits(
        &self,
        purpose: Option<Purpose>,
        flooded: bool,
        now: OffsetDateTime,
    ) -> u8 {
        let mut bits = self.base_bits;
        if matches!(purpose, Some(Purpose::Disputes) | None) {
            bits = bits.saturating_add(DISPUTE_EXTRA_BITS);
        }
        let surge = self
            .volume
            .lock()
            .map_or(0, |v| v.surge_bits(now.unix_timestamp()));
        bits = bits.saturating_add(surge);
        if flooded {
            bits = bits.saturating_add(FLOOD_EXTRA_BITS);
        }
        bits.min(MAX_BITS)
    }

    /// Counts one accepted public POST for the adaptive difficulty.
    pub fn record_post(&self, now: OffsetDateTime) {
        if let Ok(mut v) = self.volume.lock() {
            v.record(now.unix_timestamp());
        }
    }

    fn mac(&self, issued_at: i64, difficulty: u8, salt: &str) -> String {
        b64(&hmac_sha256(
            &self.key,
            format!("v1.{issued_at}.{difficulty}.{salt}").as_bytes(),
        ))
    }

    /// Issues a challenge at `difficulty`.
    #[must_use]
    pub fn issue(&self, difficulty: u8, now: OffsetDateTime) -> Issued {
        let issued_at = now.unix_timestamp();
        let salt = b64(&random_bytes::<16>());
        let mac = self.mac(issued_at, difficulty, &salt);
        metrics::counter!("bb_challenge_issued_total").increment(1);
        metrics::gauge!("bb_challenge_difficulty_bits").set(f64::from(difficulty));
        Issued {
            challenge: format!("v1.{issued_at}.{difficulty}.{salt}.{mac}"),
            difficulty,
            expires_at: now + time::Duration::seconds(self.ttl_secs),
        }
    }

    fn check(
        &self,
        header: Option<&str>,
        required_bits: u8,
        min_age_secs: i64,
        now: OffsetDateTime,
    ) -> Result<(), ChallengeError> {
        let header = header
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .ok_or(ChallengeError::Missing)?;
        if header.len() > 512 {
            return Err(ChallengeError::Malformed);
        }
        let parts: Vec<&str> = header.split('.').collect();
        let [version, issued_at, difficulty, salt, mac, nonce] = parts.as_slice() else {
            return Err(ChallengeError::Malformed);
        };
        if *version != "v1" || !valid_nonce(nonce) || salt.is_empty() {
            return Err(ChallengeError::Malformed);
        }
        let issued: i64 = issued_at.parse().map_err(|_| ChallengeError::Malformed)?;
        let bits: u8 = difficulty.parse().map_err(|_| ChallengeError::Malformed)?;
        let given_mac = unb64(mac).ok_or(ChallengeError::Malformed)?;
        let expected = hmac_sha256(&self.key, format!("v1.{issued}.{bits}.{salt}").as_bytes());
        if !ct_eq(&given_mac, &expected) {
            return Err(ChallengeError::BadMac);
        }
        let age = now.unix_timestamp() - issued;
        // A small allowance for clock steps between issue and verify.
        if age > self.ttl_secs || age < -5 {
            return Err(ChallengeError::Expired);
        }
        if bits < required_bits {
            return Err(ChallengeError::TooEasy);
        }
        if !solves(salt, nonce, bits) {
            return Err(ChallengeError::WrongSolution);
        }
        if age < min_age_secs {
            return Err(ChallengeError::TooFast);
        }
        let now_unix = now.unix_timestamp();
        let mut seen = self.seen.lock().map_err(|_| ChallengeError::Replayed)?;
        seen.retain(|_, expires| *expires >= now_unix);
        if seen.contains_key(*salt) {
            return Err(ChallengeError::Replayed);
        }
        seen.insert((*salt).to_owned(), issued + self.ttl_secs);
        Ok(())
    }
}

impl ChallengeVerifier for PowChallenge {
    fn verify(
        &self,
        header: Option<&str>,
        required_bits: u8,
        min_age_secs: i64,
        now: OffsetDateTime,
    ) -> Result<(), ChallengeError> {
        if !self.enforced() {
            return Ok(());
        }
        let result = self.check(header, required_bits, min_age_secs, now);
        if let Err(e) = result {
            metrics::counter!("bb_challenge_failed_total", "reason" => e.reason()).increment(1);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    const NOW: OffsetDateTime = datetime!(2027-03-02 10:15:00 UTC);

    fn pow(bits: u8) -> PowChallenge {
        PowChallenge::with_key(b"test-key".to_vec(), CaptchaMode::Pow, bits, 300)
    }

    fn solve(challenge: &str, bits: u8) -> String {
        let salt = challenge.split('.').nth(3).unwrap();
        let mut n: u64 = 0;
        loop {
            let nonce = n.to_string();
            if solves(salt, &nonce, bits) {
                return format!("{challenge}.{nonce}");
            }
            n += 1;
        }
    }

    #[test]
    fn issue_solve_verify() {
        let p = pow(8);
        let issued = p.issue(8, NOW);
        assert_eq!(issued.difficulty, 8);
        assert_eq!(issued.expires_at, NOW + time::Duration::seconds(300));
        assert_eq!(issued.challenge.split('.').count(), 5);
        let header = solve(&issued.challenge, 8);
        assert_eq!(
            p.verify(Some(&header), 8, 0, NOW + time::Duration::seconds(10)),
            Ok(())
        );
    }

    #[test]
    fn missing_and_malformed() {
        let p = pow(8);
        assert_eq!(p.verify(None, 8, 0, NOW), Err(ChallengeError::Missing));
        assert_eq!(
            p.verify(Some("  "), 8, 0, NOW),
            Err(ChallengeError::Missing)
        );
        assert_eq!(
            p.verify(Some("v1.1.2.3"), 8, 0, NOW),
            Err(ChallengeError::Malformed)
        );
        assert_eq!(
            p.verify(Some("v2.1.8.c2FsdA.bWFj.1"), 8, 0, NOW),
            Err(ChallengeError::Malformed)
        );
        assert_eq!(
            p.verify(Some("v1.x.8.c2FsdA.bWFj.1"), 8, 0, NOW),
            Err(ChallengeError::Malformed)
        );
    }

    #[test]
    fn wrong_mac_and_rotated_secret() {
        let p = pow(8);
        let issued = p.issue(8, NOW);
        let header = solve(&issued.challenge, 8);
        let other = PowChallenge::with_key(b"rotated".to_vec(), CaptchaMode::Pow, 8, 300);
        assert_eq!(
            other.verify(Some(&header), 8, 0, NOW),
            Err(ChallengeError::BadMac)
        );
        // Raising the difficulty field by hand breaks the MAC.
        let forged = header.replacen(".8.", ".1.", 1);
        assert_eq!(
            p.verify(Some(&forged), 1, 0, NOW),
            Err(ChallengeError::BadMac)
        );
    }

    #[test]
    fn expired_low_difficulty_wrong_solution_replay_too_fast() {
        let p = pow(8);
        let issued = p.issue(8, NOW);
        let header = solve(&issued.challenge, 8);
        assert_eq!(
            p.verify(Some(&header), 8, 0, NOW + time::Duration::seconds(301)),
            Err(ChallengeError::Expired)
        );
        assert_eq!(
            p.verify(Some(&header), 10, 0, NOW),
            Err(ChallengeError::TooEasy)
        );
        assert_eq!(
            p.verify(Some(&header), 8, 3, NOW + time::Duration::seconds(1)),
            Err(ChallengeError::TooFast)
        );

        // A nonce that does not meet the condition.
        let salt = issued.challenge.split('.').nth(3).unwrap().to_owned();
        let mut n = 0u64;
        while solves(&salt, &n.to_string(), 8) {
            n += 1;
        }
        let bad = format!("{}.{n}", issued.challenge);
        assert_eq!(
            p.verify(Some(&bad), 8, 0, NOW),
            Err(ChallengeError::WrongSolution)
        );

        assert_eq!(
            p.verify(Some(&header), 8, 3, NOW + time::Duration::seconds(4)),
            Ok(())
        );
        assert_eq!(
            p.verify(Some(&header), 8, 3, NOW + time::Duration::seconds(5)),
            Err(ChallengeError::Replayed)
        );
    }

    #[test]
    fn off_mode_accepts_everything() {
        let p = PowChallenge::with_key(b"k".to_vec(), CaptchaMode::Off, 20, 300);
        assert!(!p.enforced());
        assert_eq!(p.verify(None, 20, 3, NOW), Ok(()));
    }

    #[test]
    fn difficulty_by_purpose_flood_and_cap() {
        let p = pow(20);
        assert_eq!(p.required_bits(Some(Purpose::Tips), false, NOW), 20);
        assert_eq!(
            p.required_bits(Some(Purpose::RequestAnalysis), false, NOW),
            20
        );
        assert_eq!(p.required_bits(Some(Purpose::Disputes), false, NOW), 22);
        assert_eq!(p.required_bits(None, false, NOW), 22);
        assert_eq!(p.required_bits(Some(Purpose::Tips), true, NOW), 24);
        assert_eq!(p.required_bits(Some(Purpose::Disputes), true, NOW), 26);
        let high = pow(25);
        assert_eq!(
            high.required_bits(Some(Purpose::Disputes), true, NOW),
            MAX_BITS
        );
    }

    #[test]
    fn surge_raises_difficulty() {
        let p = pow(20);
        for _ in 0..31 {
            p.record_post(NOW);
        }
        assert_eq!(p.required_bits(Some(Purpose::Tips), false, NOW), 22);
        for _ in 0..70 {
            p.record_post(NOW);
        }
        assert_eq!(p.required_bits(Some(Purpose::Tips), false, NOW), 24);
        // The next window starts calm again.
        let later = NOW + time::Duration::seconds(BUCKET_SECS);
        assert_eq!(p.required_bits(Some(Purpose::Tips), false, later), 20);
    }

    #[test]
    fn problem_statuses() {
        assert_eq!(
            ChallengeError::Missing.into_api_error(20).status.as_u16(),
            428
        );
        assert_eq!(
            ChallengeError::Missing.into_api_error(20).slug,
            "challenge-required"
        );
        assert_eq!(
            ChallengeError::Replayed.into_api_error(20).status.as_u16(),
            422
        );
        assert_eq!(
            ChallengeError::Expired.into_api_error(20).slug,
            "challenge-invalid"
        );
    }
}
