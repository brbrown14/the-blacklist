//! `[oidc]` and `[admin]` (owner: 05 review and moderation).
//!
//! Staff sign in with OIDC against Authelia (G-09); sessions live in
//! Postgres. See `docs/05-review-moderation/authn-authz.md`.

use serde::{Deserialize, Serialize};

use super::{check, is_http_url, Config};

/// `[oidc]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OidcConfig {
    /// Issuer URL (`BB_OIDC__ISSUER`), e.g. `https://auth.blacklist.lan`.
    pub issuer: String,
    /// Client ID registered with the provider.
    pub client_id: String,
    /// Redirect URL: `<admin origin>/admin/api/v1/auth/callback`.
    pub redirect_url: String,
    /// Scopes requested besides `openid`.
    pub scopes: Vec<String>,
    /// Claim holding the staff groups (mapped to roles).
    pub groups_claim: String,
    /// Group name that grants `admin`.
    pub admin_group: String,
    /// Group name that grants `reviewer`.
    pub reviewer_group: String,
    /// Group name that grants `viewer`.
    pub viewer_group: String,
    /// Dev-only: skip OIDC and sign every request in as this `oidc_sub` with
    /// the `admin` role. Refused in personal/prod.
    pub dev_bypass_sub: Option<String>,
}

impl Default for OidcConfig {
    fn default() -> Self {
        Self {
            issuer: String::new(),
            client_id: "blacklist-admin".into(),
            redirect_url: String::new(),
            scopes: vec!["profile".into(), "email".into(), "groups".into()],
            groups_claim: "groups".into(),
            admin_group: "bb-admin".into(),
            reviewer_group: "bb-reviewer".into(),
            viewer_group: "bb-viewer".into(),
            dev_bypass_sub: None,
        }
    }
}

impl OidcConfig {
    pub(crate) fn validate(&self, cfg: &Config, problems: &mut Vec<String>) {
        if cfg.profile.is_live() {
            check(
                problems,
                self.dev_bypass_sub.is_none(),
                "oidc.dev_bypass_sub is refused in personal/prod",
            );
            check(
                problems,
                is_http_url(&self.issuer),
                "oidc.issuer must be an http(s) URL",
            );
            check(
                problems,
                is_http_url(&self.redirect_url),
                "oidc.redirect_url must be an http(s) URL",
            );
            check(
                problems,
                !cfg.secrets.oidc_client_secret.is_placeholder(),
                "secrets.oidc_client_secret is unset",
            );
            check(
                problems,
                !cfg.secrets.session_key.is_placeholder(),
                "secrets.session_key is unset",
            );
        }
    }
}

/// `[admin]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdminConfig {
    /// Idle session lifetime.
    pub session_idle_minutes: u32,
    /// Absolute session lifetime.
    pub session_max_hours: u32,
    /// How long a reviewer's claim on an entity's workspace lasts.
    pub claim_lock_minutes: u32,
    /// Page size of the queues.
    pub queue_page_size: u32,
    /// Review backlog size that raises the G-16 revisit banner.
    pub backlog_revisit_items: u32,
    /// Review backlog age (days) that raises the G-16 revisit banner.
    pub backlog_revisit_days: u32,
}

impl Default for AdminConfig {
    fn default() -> Self {
        Self {
            session_idle_minutes: 60,
            session_max_hours: 12,
            claim_lock_minutes: 30,
            queue_page_size: 50,
            backlog_revisit_items: 200,
            backlog_revisit_days: 30,
        }
    }
}

impl AdminConfig {
    pub(crate) fn validate(&self, _cfg: &Config, problems: &mut Vec<String>) {
        check(
            problems,
            self.session_idle_minutes > 0,
            "admin.session_idle_minutes must be > 0",
        );
        check(
            problems,
            self.queue_page_size > 0 && self.queue_page_size <= 200,
            "admin.queue_page_size must be within 1..=200",
        );
    }
}
