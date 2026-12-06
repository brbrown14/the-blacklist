//! `[fetch]` and `[connectors.<name>]` (owner: 02 ingestion).
//!
//! Limits per domain are data (`source_domain`), not config. This file holds
//! only process-wide fetch settings and per-connector switches.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{check, Config, Profile};

/// `[fetch]`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FetchConfig {
    /// Product token of the honest User-Agent.
    pub user_agent_product: String,
    /// Contact URL placed in the User-Agent (a page describing the crawler).
    pub contact_url: String,
    /// Dedicated contact e-mail placed in the User-Agent (OD-6). Must be set
    /// before the first live crawl.
    pub contact_email: String,
    /// Global cap on concurrent outbound requests.
    pub global_concurrency: usize,
    /// Body size cap for HTML and JSON responses, in bytes.
    pub max_body_bytes: u64,
    /// Body size cap for PDFs, in bytes.
    pub max_pdf_bytes: u64,
    /// Default floor between two requests to one domain.
    pub default_delay_ms: u64,
    /// Connect timeout.
    pub connect_timeout_secs: u64,
    /// Total request timeout.
    pub request_timeout_secs: u64,
    /// Maximum redirects followed (each re-checked by the gate).
    pub max_redirects: u8,
    /// robots.txt cache lifetime.
    pub robots_ttl_secs: u64,
    /// Replay mode: serve recorded fixtures, make no network calls.
    pub replay: bool,
    /// Directory of recorded fixtures for replay mode and `crawl record`.
    pub replay_dir: String,
    /// Path of the reference seed directory (`deploy/seed`).
    pub seed_dir: String,
}

impl Default for FetchConfig {
    fn default() -> Self {
        Self {
            user_agent_product: "TheBlacklistBot/0.1".into(),
            contact_url: String::new(),
            contact_email: String::new(),
            global_concurrency: 8,
            max_body_bytes: 5 * 1024 * 1024,
            max_pdf_bytes: 25 * 1024 * 1024,
            default_delay_ms: 5000,
            connect_timeout_secs: 10,
            request_timeout_secs: 60,
            max_redirects: 5,
            robots_ttl_secs: 24 * 3600,
            replay: true,
            replay_dir: "crates/bb-connectors/fixtures".into(),
            seed_dir: "deploy/seed".into(),
        }
    }
}

impl FetchConfig {
    /// The User-Agent header value: product, contact URL and e-mail.
    #[must_use]
    pub fn user_agent(&self) -> String {
        let mut parts = Vec::new();
        if !self.contact_url.is_empty() {
            parts.push(format!("+{}", self.contact_url));
        }
        if !self.contact_email.is_empty() {
            parts.push(self.contact_email.clone());
        }
        if parts.is_empty() {
            self.user_agent_product.clone()
        } else {
            format!("{} ({})", self.user_agent_product, parts.join("; "))
        }
    }

    pub(crate) fn validate(&self, cfg: &Config, problems: &mut Vec<String>) {
        check(
            problems,
            self.global_concurrency > 0,
            "fetch.global_concurrency must be > 0",
        );
        check(
            problems,
            self.default_delay_ms >= 1000,
            "fetch.default_delay_ms must be >= 1000",
        );
        check(
            problems,
            self.max_body_bytes > 0,
            "fetch.max_body_bytes must be > 0",
        );
        if cfg.profile == Profile::Prod {
            check(problems, !self.replay, "fetch.replay is refused in prod");
        }
        if cfg.profile == Profile::Eval {
            check(
                problems,
                self.replay,
                "fetch.replay must be true in eval (no outbound fetch)",
            );
        }
        if cfg.profile.is_live() && !self.replay {
            check(
                problems,
                self.contact_email.contains('@') || !self.contact_url.is_empty(),
                "fetch.contact_email or fetch.contact_url must be set before live crawling (OD-6)",
            );
        }
    }
}

/// Settings of one connector.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConnectorConfig {
    /// Master switch. A job for a disabled connector is `Dead`.
    pub enabled: bool,
    /// Requests per day across the connector's domains (`None` = the
    /// `source_domain.daily_cap` values alone apply).
    pub daily_cap: Option<u32>,
    /// Connector-specific options (documented in each `sources/<name>.rs`).
    pub options: BTreeMap<String, serde_json::Value>,
}

impl ConnectorConfig {
    /// A string option.
    #[must_use]
    pub fn str_opt(&self, key: &str) -> Option<&str> {
        self.options.get(key).and_then(serde_json::Value::as_str)
    }

    /// An integer option.
    #[must_use]
    pub fn u64_opt(&self, key: &str) -> Option<u64> {
        self.options.get(key).and_then(serde_json::Value::as_u64)
    }

    /// A boolean option (default `false`).
    #[must_use]
    pub fn bool_opt(&self, key: &str) -> bool {
        self.options
            .get(key)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    }

    /// A list-of-strings option.
    #[must_use]
    pub fn list_opt(&self, key: &str) -> Vec<String> {
        self.options
            .get(key)
            .and_then(serde_json::Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// `[connectors]`: one table per source.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConnectorsConfig {
    /// `MusicBrainz` (dump + API).
    pub musicbrainz: ConnectorConfig,
    /// Wikidata (SPARQL + entity API).
    pub wikidata: ConnectorConfig,
    /// Discogs (dump + API; needs `secrets.discogs_token`).
    pub discogs: ConnectorConfig,
    /// Wikipedia (`MediaWiki` API, all languages).
    pub wikipedia: ConnectorConfig,
    /// Metal Archives (slow page crawl; off until its preconditions are
    /// recorded).
    pub metal_archives: ConnectorConfig,
    /// News (GDELT + RSS + article fetch).
    pub news: ConnectorConfig,
    /// Antifascist / watchdog research (curated list, manual upload).
    pub watchdog: ConnectorConfig,
    /// Last.fm (needs `secrets.lastfm_key`).
    pub lastfm: ConnectorConfig,
    /// Bandcamp (page crawl; off until its preconditions are recorded).
    pub bandcamp: ConnectorConfig,
    /// Bluesky (AT Protocol).
    pub bluesky: ConnectorConfig,
    /// Reddit (leads only, ephemeral; needs the Reddit secrets).
    pub reddit: ConnectorConfig,
    /// Generic HTML articles (used by news, watchdog and triaged tips).
    pub generic_html: ConnectorConfig,
}

impl ConnectorsConfig {
    /// Every connector with its name.
    #[must_use]
    pub fn all(&self) -> Vec<(&'static str, &ConnectorConfig)> {
        vec![
            ("musicbrainz", &self.musicbrainz),
            ("wikidata", &self.wikidata),
            ("discogs", &self.discogs),
            ("wikipedia", &self.wikipedia),
            ("metal_archives", &self.metal_archives),
            ("news", &self.news),
            ("watchdog", &self.watchdog),
            ("lastfm", &self.lastfm),
            ("bandcamp", &self.bandcamp),
            ("bluesky", &self.bluesky),
            ("reddit", &self.reddit),
            ("generic_html", &self.generic_html),
        ]
    }

    /// Settings by connector name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&ConnectorConfig> {
        self.all()
            .into_iter()
            .find(|(n, _)| *n == name)
            .map(|(_, c)| c)
    }

    pub(crate) fn validate(&self, cfg: &Config, problems: &mut Vec<String>) {
        if !cfg.profile.is_live() || cfg.fetch.replay {
            return;
        }
        let s = &cfg.secrets;
        check(
            problems,
            !self.discogs.enabled || !s.discogs_token.is_placeholder(),
            "connectors.discogs is enabled but secrets.discogs_token is unset",
        );
        check(
            problems,
            !self.lastfm.enabled || !s.lastfm_key.is_placeholder(),
            "connectors.lastfm is enabled but secrets.lastfm_key is unset",
        );
        check(
            problems,
            !self.reddit.enabled
                || !(s.reddit_client_id.is_placeholder()
                    || s.reddit_client_secret.is_placeholder()),
            "connectors.reddit is enabled but the Reddit secrets are unset",
        );
    }
}
