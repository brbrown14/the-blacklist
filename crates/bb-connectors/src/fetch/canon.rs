//! URL canonicalisation, registrable domains and the excluded-domain list
//! (`fetch-layer.md`, "URL canonicalisation"; ADR I-14).

use std::path::Path;
use std::sync::OnceLock;

use bb_core::{Error, Result};
use url::{Host, Url};

/// Query parameters that only track the visitor.
const TRACKING_PARAMS: &[&str] = &[
    "fbclid", "gclid", "mc_cid", "mc_eid", "ref", "ref_src", "igshid",
];

/// Registrable domains that are never fetched, whatever their robots.txt
/// says (`sources/README.md`, "Excluded"). A tip URL on one of them cannot
/// trigger a fetch by accident.
const EXCLUDED_DOMAINS: &[&str] = &[
    "x.com",
    "twitter.com",
    "t.co",
    "instagram.com",
    "facebook.com",
    "fb.com",
    "threads.net",
    "rateyourmusic.com",
    "spotify.com",
    "youtube.com",
    "youtu.be",
];

/// Hosts excluded where the whole registrable domain is not.
const EXCLUDED_HOSTS: &[&str] = &["music.apple.com", "itunes.apple.com"];

/// Two-label public suffixes used when no public suffix list file is loaded.
/// Deliberately short: it only has to keep the common country-code second
/// levels from collapsing into one rate-limit bucket.
const FALLBACK_SUFFIXES: &[&str] = &[
    "co.uk",
    "org.uk",
    "ac.uk",
    "gov.uk",
    "me.uk",
    "com.au",
    "net.au",
    "org.au",
    "co.nz",
    "org.nz",
    "co.jp",
    "ne.jp",
    "or.jp",
    "com.br",
    "org.br",
    "com.ar",
    "com.mx",
    "com.pl",
    "org.pl",
    "net.pl",
    "edu.pl",
    "com.ua",
    "org.ua",
    "in.ua",
    "kiev.ua",
    "com.ru",
    "org.ru",
    "spb.ru",
    "msk.ru",
    "co.za",
    "org.za",
    "com.tr",
    "org.tr",
    "com.gr",
    "co.il",
    "org.il",
    "com.cn",
    "org.cn",
    "com.tw",
    "co.kr",
    "or.kr",
    "co.in",
    "org.in",
    "com.es",
    "org.es",
    "com.pt",
    "co.at",
    "or.at",
    "com.hr",
    "co.rs",
    "org.rs",
    "co.hu",
    "com.co",
    "com.sg",
    "com.my",
    "co.id",
    "github.io",
    "blogspot.com",
    "wordpress.com",
    "neocities.org",
    "noblogs.org",
    "substack.com",
];

/// Whether a query parameter is a tracking parameter.
#[must_use]
pub fn is_tracking_param(name: &str) -> bool {
    name.starts_with("utm_") || TRACKING_PARAMS.contains(&name)
}

/// Canonical form of a URL: `https`, lower-case host in punycode, no default
/// port, fragment or user-info, tracking parameters removed. Anything but
/// `http` and `https` is refused. `http` is always upgraded; a plain-`http`
/// fetch is never made.
pub fn canonicalize(raw: &str) -> Result<Url> {
    let mut url =
        Url::parse(raw.trim()).map_err(|e| Error::Invalid(format!("not a URL ({e}): {raw}")))?;
    match url.scheme() {
        "https" => {}
        "http" => {
            url.set_scheme("https")
                .map_err(|()| Error::Invalid(format!("cannot upgrade to https: {raw}")))?;
        }
        other => {
            return Err(Error::Invalid(format!(
                "scheme {other} is not fetched: {raw}"
            )))
        }
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(Error::Invalid(format!("URL has no host: {raw}")));
    }
    url.set_fragment(None);
    // Both setters only fail for URLs that cannot have credentials at all.
    let _ = url.set_username("");
    let _ = url.set_password(None);
    if url.query().is_some() {
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        let kept: Vec<&(String, String)> = pairs
            .iter()
            .filter(|(k, _)| !is_tracking_param(k))
            .collect();
        if kept.is_empty() {
            url.set_query(None);
        } else if kept.len() != pairs.len() {
            let mut out = url.query_pairs_mut();
            out.clear();
            for (k, v) in kept {
                out.append_pair(k, v);
            }
            out.finish();
        }
    }
    Ok(url)
}

/// The origin (`https://host[:port]`); robots.txt is per origin.
#[must_use]
pub fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}

/// The robots.txt URL of a URL's origin.
pub fn robots_url(url: &Url) -> Result<Url> {
    Url::parse(&format!("{}/robots.txt", origin(url)))
        .map_err(|e| Error::Invalid(format!("robots url: {e}")))
}

static PUBLIC_SUFFIXES: OnceLock<Option<publicsuffix::List>> = OnceLock::new();

/// Loads a public suffix list file (`public_suffix_list.dat`) once, if it
/// exists. Without one, [`registrable_domain`] uses a short compiled-in list
/// of two-label suffixes. Returns whether a list is loaded.
pub fn load_public_suffix_list(path: &Path) -> bool {
    PUBLIC_SUFFIXES
        .get_or_init(|| {
            let text = std::fs::read_to_string(path).ok()?;
            let list = parse_public_suffix_list(&text);
            if list.is_none() {
                tracing::warn!(path = %path.display(), "public suffix list did not parse; using the built-in fallback");
            }
            list
        })
        .is_some()
}

// UNVERIFIED: publicsuffix 2.x — `List: FromStr`, and `Psl::domain(&[u8])`
// returning a `Domain` with `as_bytes()`.
fn parse_public_suffix_list(text: &str) -> Option<publicsuffix::List> {
    text.parse::<publicsuffix::List>().ok()
}

// UNVERIFIED: see `parse_public_suffix_list`.
fn psl_registrable(list: &publicsuffix::List, host: &str) -> Option<String> {
    use publicsuffix::Psl;
    let domain = list.domain(host.as_bytes())?;
    std::str::from_utf8(domain.as_bytes())
        .ok()
        .map(str::to_owned)
}

/// Registrable domain of a host name, using only the compiled-in suffixes.
#[must_use]
pub fn fallback_registrable(host: &str) -> String {
    let host = host.trim_end_matches('.');
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() <= 2 {
        return host.to_owned();
    }
    let last_two = labels[labels.len() - 2..].join(".");
    if FALLBACK_SUFFIXES.contains(&last_two.as_str()) {
        labels[labels.len() - 3..].join(".")
    } else {
        last_two
    }
}

/// Registrable domain of a host name (`source_domain.domain`, the rate-limit
/// key). An IP literal is returned as it is.
#[must_use]
pub fn registrable_domain_of_host(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.parse::<std::net::IpAddr>().is_ok() {
        return host;
    }
    if let Some(Some(list)) = PUBLIC_SUFFIXES.get() {
        if let Some(domain) = psl_registrable(list, &host) {
            return domain;
        }
    }
    fallback_registrable(&host)
}

/// Registrable domain of a URL.
#[must_use]
pub fn registrable_domain(url: &Url) -> String {
    match url.host() {
        Some(Host::Domain(d)) => registrable_domain_of_host(d),
        Some(Host::Ipv4(ip)) => ip.to_string(),
        Some(Host::Ipv6(ip)) => ip.to_string(),
        None => String::new(),
    }
}

/// Whether a registrable domain is on the compiled-in excluded list.
#[must_use]
pub fn is_excluded_domain(domain: &str) -> bool {
    EXCLUDED_DOMAINS.contains(&domain)
}

/// Whether a URL is on the excluded list (by registrable domain or host).
#[must_use]
pub fn is_excluded(url: &Url) -> bool {
    is_excluded_domain(&registrable_domain(url))
        || url.host_str().is_some_and(|h| EXCLUDED_HOSTS.contains(&h))
}

/// The rate-limit bucket of a registrable domain. Wikimedia enforces its
/// limits per client across all its sites, so they share one bucket.
#[must_use]
pub fn rate_bucket(domain: &str) -> &str {
    match domain {
        "wikipedia.org" | "wikidata.org" | "wikimedia.org" => "wikimedia",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_forms() {
        let cases = [
            (
                "HTTP://Example.COM:80/a?utm_source=x&b=1#frag",
                "https://example.com/a?b=1",
            ),
            ("https://user:pw@example.com:443/a", "https://example.com/a"),
            (
                "https://example.com/a?fbclid=1&gclid=2",
                "https://example.com/a",
            ),
            (
                "https://example.com/a?x=1&ref=home&y=2",
                "https://example.com/a?x=1&y=2",
            ),
            ("https://example.com:8443/a", "https://example.com:8443/a"),
            (
                "https://bücher.example/weg",
                "https://xn--bcher-kva.example/weg",
            ),
            (
                "https://example.com/w/api.php?titles=A|B&format=json",
                "https://example.com/w/api.php?titles=A|B&format=json",
            ),
        ];
        for (input, want) in cases {
            assert_eq!(canonicalize(input).unwrap().as_str(), want, "{input}");
        }
    }

    #[test]
    fn refuses_other_schemes() {
        assert!(canonicalize("ftp://example.com/a").is_err());
        assert!(canonicalize("file:///etc/passwd").is_err());
        assert!(canonicalize("javascript:alert(1)").is_err());
        assert!(canonicalize("not a url").is_err());
    }

    #[test]
    fn registrable_domains() {
        assert_eq!(
            fallback_registrable("www.metal-archives.com"),
            "metal-archives.com"
        );
        assert_eq!(
            fallback_registrable("someband.bandcamp.com"),
            "bandcamp.com"
        );
        assert_eq!(fallback_registrable("de.wikipedia.org"), "wikipedia.org");
        assert_eq!(fallback_registrable("news.bbc.co.uk"), "bbc.co.uk");
        assert_eq!(fallback_registrable("example.com"), "example.com");
        assert_eq!(fallback_registrable("localhost"), "localhost");
        let u = Url::parse("https://192.0.2.7/x").unwrap();
        assert_eq!(registrable_domain(&u), "192.0.2.7");
    }

    #[test]
    fn excluded_and_buckets() {
        assert!(is_excluded(
            &Url::parse("https://mobile.twitter.com/x/status/1").unwrap()
        ));
        assert!(is_excluded(
            &Url::parse("https://music.apple.com/album/1").unwrap()
        ));
        assert!(!is_excluded(&Url::parse("https://www.apple.com/").unwrap()));
        assert!(!is_excluded(
            &Url::parse("https://www.metal-archives.com/").unwrap()
        ));
        assert_eq!(rate_bucket("wikidata.org"), "wikimedia");
        assert_eq!(rate_bucket("discogs.com"), "discogs.com");
    }

    #[test]
    fn origins() {
        let u = Url::parse("https://a.bandcamp.com/album/x?y=1").unwrap();
        assert_eq!(origin(&u), "https://a.bandcamp.com");
        assert_eq!(
            robots_url(&u).unwrap().as_str(),
            "https://a.bandcamp.com/robots.txt"
        );
    }
}
