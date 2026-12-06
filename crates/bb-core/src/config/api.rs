//! `[api]` (owner: 06 public API).
//!
//! Rate limits and the proof-of-work challenge are specified in
//! `docs/06-public-api-web/abuse-protection.md`.

use serde::{Deserialize, Serialize};

use super::{check, Config, Profile};

/// Captcha / challenge mode for public POSTs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptchaMode {
    /// No challenge (dev, and the personal profile per G-13).
    Off,
    /// Self-hosted proof-of-work challenge (`X-BB-Challenge`).
    #[default]
    Pow,
}

/// `[api.forms]`: kill switches for the public write routes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FormsConfig {
    /// `POST /disputes`
    pub disputes_enabled: bool,
    /// `POST /tips`
    pub tips_enabled: bool,
    /// `POST /bands/{id}/request-analysis`
    pub requests_enabled: bool,
}

impl Default for FormsConfig {
    fn default() -> Self {
        Self {
            disputes_enabled: true,
            tips_enabled: true,
            requests_enabled: true,
        }
    }
}

/// `[api.rate]`: per-client limits (requests per minute and burst).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RateConfig {
    /// Read routes: requests per minute.
    pub read_per_min: u32,
    /// Read routes: burst.
    pub read_burst: u32,
    /// Search: requests per minute.
    pub search_per_min: u32,
    /// Search: burst.
    pub search_burst: u32,
    /// Public POSTs: requests per hour.
    pub post_per_hour: u32,
    /// Dispute status lookups per minute.
    pub dispute_status_per_min: u32,
    /// Analysis requests per client per day.
    pub requests_per_client_per_day: u32,
    /// Analysis requests accepted at public priority per day, site-wide.
    pub requests_daily_budget: u32,
}

impl Default for RateConfig {
    fn default() -> Self {
        Self {
            read_per_min: 120,
            read_burst: 40,
            search_per_min: 30,
            search_burst: 10,
            post_per_hour: 5,
            dispute_status_per_min: 10,
            requests_per_client_per_day: 5,
            requests_daily_budget: 200,
        }
    }
}

/// `[api]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ApiConfig {
    /// Listen address.
    pub bind: String,
    /// Public hostname (serves `/api/v1` only).
    pub public_host: String,
    /// Admin hostname (serves `/admin/api/v1` only; G-11).
    pub admin_host: String,
    /// Scheme used when building absolute URLs (`https` behind Caddy).
    pub scheme: String,
    /// Skip the Host-derived surface check (dev only: both routers on any
    /// host).
    pub single_host: bool,
    /// Number of trusted reverse proxies in front (for the client address).
    pub trusted_proxies: u8,
    /// Challenge mode.
    pub captcha: CaptchaMode,
    /// Proof-of-work difficulty in leading zero bits.
    pub pow_difficulty_bits: u8,
    /// Challenge lifetime.
    pub pow_ttl_secs: u64,
    /// Write-route switches.
    pub forms: FormsConfig,
    /// Rate limits.
    pub rate: RateConfig,
    /// In-process response cache TTL.
    pub cache_ttl_secs: u64,
    /// In-process response cache size (entries).
    pub cache_max_entries: u64,
    /// Request timeout.
    pub request_timeout_secs: u64,
    /// JSON body cap in bytes.
    pub max_body_bytes: usize,
    /// Dispute SLA in days.
    pub dispute_sla_days: u32,
    /// Methodology version string shown by `/meta`.
    pub methodology_version: String,
    /// Directory with the built web assets' `index.html` shell (server-side
    /// metadata rendering, W-03). Empty = Caddy serves the static shell.
    pub web_shell_dir: String,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:8000".into(),
            public_host: "localhost".into(),
            admin_host: "admin.localhost".into(),
            scheme: "http".into(),
            single_host: true,
            trusted_proxies: 0,
            captcha: CaptchaMode::Off,
            pow_difficulty_bits: 20,
            pow_ttl_secs: 300,
            forms: FormsConfig::default(),
            rate: RateConfig::default(),
            cache_ttl_secs: 60,
            cache_max_entries: 50_000,
            request_timeout_secs: 10,
            max_body_bytes: 16 * 1024,
            dispute_sla_days: 14,
            methodology_version: "2026-12".into(),
            web_shell_dir: String::new(),
        }
    }
}

impl ApiConfig {
    /// Absolute origin of the public site.
    #[must_use]
    pub fn public_origin(&self) -> String {
        format!("{}://{}", self.scheme, self.public_host)
    }

    /// Absolute origin of the admin console.
    #[must_use]
    pub fn admin_origin(&self) -> String {
        format!("{}://{}", self.scheme, self.admin_host)
    }

    pub(crate) fn validate(&self, cfg: &Config, problems: &mut Vec<String>) {
        check(
            problems,
            self.bind.parse::<std::net::SocketAddr>().is_ok(),
            "api.bind must be host:port",
        );
        check(
            problems,
            !self.public_host.is_empty(),
            "api.public_host must be set",
        );
        check(
            problems,
            !self.admin_host.is_empty(),
            "api.admin_host must be set",
        );
        check(
            problems,
            (8..=32).contains(&self.pow_difficulty_bits),
            "api.pow_difficulty_bits must be within 8..=32",
        );
        if cfg.profile == Profile::Prod {
            check(
                problems,
                self.captcha != CaptchaMode::Off,
                "api.captcha = \"off\" is refused in prod",
            );
            check(
                problems,
                !self.single_host,
                "api.single_host is refused in prod (G-11)",
            );
            check(
                problems,
                self.public_host != self.admin_host,
                "api.public_host and api.admin_host must differ",
            );
        }
        if cfg.profile.is_live() {
            let s = &cfg.secrets;
            check(
                problems,
                !s.cursor_key.is_placeholder(),
                "secrets.cursor_key is unset",
            );
            check(
                problems,
                !s.contact_enc_key.is_placeholder(),
                "secrets.contact_enc_key is unset",
            );
            if self.captcha == CaptchaMode::Pow {
                check(
                    problems,
                    !s.challenge_hmac_key.is_placeholder(),
                    "secrets.challenge_hmac_key is unset",
                );
            }
        }
    }
}
