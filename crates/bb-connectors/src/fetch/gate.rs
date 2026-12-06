//! The access gate (`fetch-layer.md`, "Access gate"; ADR I-02, I-05, I-14).
//!
//! A request needs a [`Permit`]. Only this module can construct one, and the
//! transport takes it by value, so no request leaves without passing the
//! gate. There is no config key, environment variable, feature flag or CLI
//! option that skips it: dev and eval use replay mode, which makes no
//! requests at all.
//!
//! | Basis | When | Check |
//! |---|---|---|
//! | `robots` | any web page | robots.txt of the origin allows the path for our token |
//! | `api_terms` | a URL inside a connector's registered API surface | the connector is enabled and its credentials exist |
//! | `dump_licence` | a registered dump URL | same list, kind `dump` |
//! | `manual_upload` | a reviewer uploads a file | no request is made; never a permit |

use std::collections::HashMap;

use bb_core::enums::AccessBasis;
use url::Url;

use super::canon;
use super::robots::RobotsState;
use super::ssrf;
use crate::connector::{ApiEndpoint, EndpointKind};

/// Why the gate (or the layers around it) refused a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenyReason {
    /// robots.txt disallows the path, or could not be read.
    Robots,
    /// The domain is on the compiled-in excluded list.
    Excluded,
    /// The URL or its domain is on the suppression list.
    Suppressed,
    /// `source_domain.enabled = false`.
    DomainDisabled,
    /// The connector is unknown or switched off.
    ConnectorDisabled,
    /// The connector's credentials are missing.
    NoCredentials,
    /// The target is a loopback, private or otherwise internal address.
    Ssrf,
    /// The response has a content type that is not accepted.
    ContentType,
    /// The body is over the size cap.
    TooLarge,
    /// More redirects than allowed.
    TooManyRedirects,
    /// The robots.txt crawl-delay is above the ceiling; the domain was
    /// disabled for a person to look at.
    CrawlDelay,
}

impl DenyReason {
    /// Label for `bb_fetch_denied_total{reason}` and `crawl_state.last_status`.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Robots => "robots_denied",
            Self::Excluded => "excluded_domain",
            Self::Suppressed => "suppressed",
            Self::DomainDisabled => "domain_disabled",
            Self::ConnectorDisabled => "connector_disabled",
            Self::NoCredentials => "no_credentials",
            Self::Ssrf => "ssrf_refused",
            Self::ContentType => "content_type",
            Self::TooLarge => "too_large",
            Self::TooManyRedirects => "too_many_redirects",
            Self::CrawlDelay => "crawl_delay_too_large",
        }
    }
}

/// What the gate knows about one connector.
#[derive(Debug, Clone)]
pub struct ConnectorAccess {
    /// Connector name.
    pub name: &'static str,
    /// Its compiled-in API surface.
    pub surface: &'static [ApiEndpoint],
    /// `[connectors.<name>] enabled`.
    pub enabled: bool,
    /// Whether the secret the connector needs is set (or it needs none).
    pub has_credentials: bool,
    /// `[connectors.<name>] daily_cap`.
    pub daily_cap: Option<u32>,
}

/// Proof that the gate allowed one request. Cannot be built outside this
/// module.
#[derive(Debug)]
pub struct Permit {
    url: Url,
    basis: AccessBasis,
    robots_hash: Option<String>,
    lift_body_cap: bool,
}

impl Permit {
    fn new(url: Url, basis: AccessBasis, robots_hash: Option<String>, lift_body_cap: bool) -> Self {
        Self {
            url,
            basis,
            robots_hash,
            lift_body_cap,
        }
    }

    /// The URL the permit is for.
    #[must_use]
    pub fn url(&self) -> &Url {
        &self.url
    }

    /// The access basis.
    #[must_use]
    pub const fn basis(&self) -> AccessBasis {
        self.basis
    }

    /// SHA-256 (hex) of the robots.txt that allowed the request.
    #[must_use]
    pub fn robots_hash(&self) -> Option<&str> {
        self.robots_hash.as_deref()
    }

    /// Whether the body size cap is lifted (registered dump URLs only).
    #[must_use]
    pub const fn lift_body_cap(&self) -> bool {
        self.lift_body_cap
    }
}

/// The gate.
#[derive(Debug, Clone, Default)]
pub struct Gate {
    access: HashMap<String, ConnectorAccess>,
    token: String,
}

impl Gate {
    /// A gate for the given connectors; `token` is the robots.txt product
    /// token.
    #[must_use]
    pub fn new(access: Vec<ConnectorAccess>, token: String) -> Self {
        Self {
            access: access.into_iter().map(|a| (a.name.to_owned(), a)).collect(),
            token,
        }
    }

    /// The robots.txt product token.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// What the gate knows about a connector.
    #[must_use]
    pub fn access(&self, connector: &str) -> Option<&ConnectorAccess> {
        self.access.get(connector)
    }

    /// Checks that apply to every request whatever its basis: the excluded
    /// list, the SSRF guard on the host, and the connector switch.
    pub fn precheck(&self, connector: &str, url: &Url) -> Result<(), DenyReason> {
        if canon::is_excluded(url) {
            return Err(DenyReason::Excluded);
        }
        if !ssrf::host_allowed(url) {
            return Err(DenyReason::Ssrf);
        }
        match self.access.get(connector) {
            Some(a) if a.enabled => Ok(()),
            _ => Err(DenyReason::ConnectorDisabled),
        }
    }

    /// The registered endpoint of the connector that `url` falls inside.
    #[must_use]
    pub fn surface_match(&self, connector: &str, url: &Url) -> Option<EndpointKind> {
        self.access
            .get(connector)?
            .surface
            .iter()
            .find(|ep| ep.matches(url))
            .map(|ep| ep.kind)
    }

    /// A permit on the `api_terms` / `dump_licence` basis, when `url` is
    /// inside the connector's registered surface. `None` = not on the
    /// surface: the request is a page fetch and needs robots.txt.
    pub fn api_permit(&self, connector: &str, url: &Url) -> Option<Result<Permit, DenyReason>> {
        let kind = self.surface_match(connector, url)?;
        let access = self.access.get(connector)?;
        if !access.enabled {
            return Some(Err(DenyReason::ConnectorDisabled));
        }
        if !access.has_credentials {
            return Some(Err(DenyReason::NoCredentials));
        }
        Some(Ok(match kind {
            EndpointKind::Api => Permit::new(url.clone(), AccessBasis::ApiTerms, None, false),
            EndpointKind::Dump => Permit::new(url.clone(), AccessBasis::DumpLicence, None, true),
        }))
    }

    /// A permit on the `robots` basis: robots.txt of the URL's origin must
    /// allow the path for our token.
    pub fn robots_permit(&self, url: &Url, robots: &RobotsState) -> Result<Permit, DenyReason> {
        if robots.allows(&self.token, url) {
            Ok(Permit::new(
                url.clone(),
                AccessBasis::Robots,
                robots.hash.clone(),
                false,
            ))
        } else {
            Err(DenyReason::Robots)
        }
    }

    /// A permit for the robots.txt file itself, which a crawler may always
    /// request (RFC 9309). Refuses any other path.
    pub fn robots_txt_permit(&self, url: &Url) -> Result<Permit, DenyReason> {
        if url.path() != "/robots.txt" || url.query().is_some() {
            return Err(DenyReason::Robots);
        }
        if canon::is_excluded(url) {
            return Err(DenyReason::Excluded);
        }
        if !ssrf::host_allowed(url) {
            return Err(DenyReason::Ssrf);
        }
        Ok(Permit::new(url.clone(), AccessBasis::Robots, None, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::robots::RobotsState;
    use bb_db::repo::source::RobotsRow;
    use time::macros::datetime;

    const SURFACE: &[ApiEndpoint] = &[
        ApiEndpoint::api("api.example.org", "/v1/"),
        ApiEndpoint::dump("data.example.org", "/dumps/"),
    ];

    fn gate(enabled: bool, creds: bool) -> Gate {
        Gate::new(
            vec![ConnectorAccess {
                name: "demo",
                surface: SURFACE,
                enabled,
                has_credentials: creds,
                daily_cap: None,
            }],
            "TheBlacklistBot".into(),
        )
    }

    fn robots(status: i16, body: &str) -> RobotsState {
        RobotsState::from_row(
            &RobotsRow {
                origin: "https://example.org".into(),
                body: Some(body.to_owned()),
                status,
                fetched_at: datetime!(2026-12-01 00:00 UTC),
            },
            "TheBlacklistBot",
        )
    }

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn api_surface_gives_api_and_dump_bases() {
        let g = gate(true, true);
        let p = g
            .api_permit("demo", &url("https://api.example.org/v1/artists/1"))
            .unwrap()
            .unwrap();
        assert_eq!(p.basis(), AccessBasis::ApiTerms);
        assert!(!p.lift_body_cap());
        let p = g
            .api_permit("demo", &url("https://data.example.org/dumps/a.tar.xz"))
            .unwrap()
            .unwrap();
        assert_eq!(p.basis(), AccessBasis::DumpLicence);
        assert!(p.lift_body_cap());
        assert!(g
            .api_permit("demo", &url("https://api.example.org/other"))
            .is_none());
        assert!(g
            .api_permit("nope", &url("https://api.example.org/v1/x"))
            .is_none());
    }

    #[test]
    fn api_surface_needs_an_enabled_connector_with_credentials() {
        let u = url("https://api.example.org/v1/artists/1");
        assert_eq!(
            gate(false, true)
                .api_permit("demo", &u)
                .unwrap()
                .unwrap_err(),
            DenyReason::ConnectorDisabled
        );
        assert_eq!(
            gate(true, false)
                .api_permit("demo", &u)
                .unwrap()
                .unwrap_err(),
            DenyReason::NoCredentials
        );
    }

    #[test]
    fn robots_basis_follows_the_file() {
        let g = gate(true, true);
        let r = robots(200, "User-agent: *\nDisallow: /private/\n");
        assert_eq!(
            g.robots_permit(&url("https://example.org/a"), &r)
                .unwrap()
                .basis(),
            AccessBasis::Robots
        );
        assert_eq!(
            g.robots_permit(&url("https://example.org/private/a"), &r)
                .unwrap_err(),
            DenyReason::Robots
        );
        // Unreachable robots.txt: nothing is fetched.
        let down = robots(503, "");
        assert_eq!(
            g.robots_permit(&url("https://example.org/a"), &down)
                .unwrap_err(),
            DenyReason::Robots
        );
    }

    #[test]
    fn precheck_refuses_excluded_internal_and_disabled() {
        let g = gate(true, true);
        assert_eq!(
            g.precheck("demo", &url("https://twitter.com/x"))
                .unwrap_err(),
            DenyReason::Excluded
        );
        assert_eq!(
            g.precheck("demo", &url("https://127.0.0.1/x")).unwrap_err(),
            DenyReason::Ssrf
        );
        assert_eq!(
            g.precheck("other", &url("https://example.org/x"))
                .unwrap_err(),
            DenyReason::ConnectorDisabled
        );
        assert!(g.precheck("demo", &url("https://example.org/x")).is_ok());
        assert_eq!(
            gate(false, true)
                .precheck("demo", &url("https://example.org/x"))
                .unwrap_err(),
            DenyReason::ConnectorDisabled
        );
    }

    #[test]
    fn robots_txt_permit_is_only_for_robots_txt() {
        let g = gate(true, true);
        assert!(g
            .robots_txt_permit(&url("https://example.org/robots.txt"))
            .is_ok());
        assert!(g
            .robots_txt_permit(&url("https://example.org/secret"))
            .is_err());
        assert!(g
            .robots_txt_permit(&url("https://10.0.0.1/robots.txt"))
            .is_err());
    }
}
