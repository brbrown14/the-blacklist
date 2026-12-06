//! Link mentions: a hyperlink to an entity's page on a known source is the
//! strongest mention there is (confidence 1.0). This module turns an `href`
//! into the keys under which `entity_external_id` may hold the entity.

use url::Url;

/// How a link may identify an entity.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LinkKey {
    /// `(entity_external_id.source, external_id)`.
    External(String, String),
    /// A normalised URL to compare with `entity_external_id.url` (Wikipedia
    /// sitelinks).
    Url(String),
}

fn leading_digits(s: &str) -> Option<&str> {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    if end == 0 {
        None
    } else {
        Some(&s[..end])
    }
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36 && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// The key of a link, or `None` when the link does not point at a page of a
/// known source. Relative links resolve against `base` (the document URL).
#[must_use]
pub fn classify(href: &str, base: Option<&str>) -> Option<LinkKey> {
    let url = match Url::parse(href) {
        Ok(u) => u,
        Err(_) => Url::parse(base?).ok()?.join(href).ok()?,
    };
    if url.scheme() != "http" && url.scheme() != "https" {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let segs: Vec<&str> = url
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();
    let ext = |source: &str, id: &str| Some(LinkKey::External(source.to_owned(), id.to_owned()));

    if host == "metal-archives.com" {
        // /bands/<name>/<id>, /labels/<name>/<id> (labels are keyed `l<id>`).
        return match segs.as_slice() {
            ["bands", _, id, ..] => ext("ma", leading_digits(id)?),
            ["labels", _, id, ..] => ext("ma", &format!("l{}", leading_digits(id)?)),
            _ => None,
        };
    }
    if host == "discogs.com" {
        // Optional language prefix: /de/artist/123-Name.
        let rest: &[&str] = match segs.as_slice() {
            [first, rest @ ..] if first.len() == 2 => rest,
            all => all,
        };
        return match rest {
            ["artist", id, ..] => ext("discogs", &format!("a{}", leading_digits(id)?)),
            ["label", id, ..] => ext("discogs", &format!("l{}", leading_digits(id)?)),
            ["release", id, ..] => ext("discogs", &format!("r{}", leading_digits(id)?)),
            _ => None,
        };
    }
    if host == "musicbrainz.org" {
        return match segs.as_slice() {
            ["artist" | "label" | "release-group" | "release", id, ..] if is_uuid(id) => {
                ext("mb", &id.to_ascii_lowercase())
            }
            _ => None,
        };
    }
    if host == "wikidata.org" {
        return match segs.as_slice() {
            ["wiki" | "entity", q]
                if q.starts_with('Q')
                    && q[1..].chars().all(|c| c.is_ascii_digit())
                    && q.len() > 1 =>
            {
                ext("wikidata", q)
            }
            _ => None,
        };
    }
    if host == "last.fm" {
        return match segs.as_slice() {
            ["music", slug] => ext("lastfm", slug),
            [lang, "music", slug] if lang.len() == 2 => ext("lastfm", slug),
            _ => None,
        };
    }
    if let Some(sub) = host.strip_suffix(".bandcamp.com") {
        if !sub.is_empty() && !sub.contains('.') && sub != "daily" {
            return ext("bandcamp", sub);
        }
        return None;
    }
    if host == "bsky.app" {
        return match segs.as_slice() {
            ["profile", who] if who.starts_with("did:") => ext("bluesky", who),
            _ => None,
        };
    }
    if host.ends_with(".wikipedia.org") {
        let lang = host
            .trim_end_matches(".wikipedia.org")
            .trim_end_matches(".m");
        return match segs.as_slice() {
            ["wiki", title] if !title.contains(':') => Some(LinkKey::Url(format!(
                "https://{lang}.wikipedia.org/wiki/{title}"
            ))),
            _ => None,
        };
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::unnecessary_wraps)] // tail of Option-returning match arms
    fn ext(s: &str, id: &str) -> Option<LinkKey> {
        Some(LinkKey::External(s.to_owned(), id.to_owned()))
    }

    #[test]
    fn known_sources() {
        assert_eq!(
            classify("https://www.metal-archives.com/bands/Darkthrone/146", None),
            ext("ma", "146")
        );
        assert_eq!(
            classify("https://www.discogs.com/artist/252211-Darkthrone", None),
            ext("discogs", "a252211")
        );
        assert_eq!(
            classify("https://www.discogs.com/de/label/7704-Peaceville", None),
            ext("discogs", "l7704")
        );
        assert_eq!(
            classify(
                "https://musicbrainz.org/artist/0A1B2C3D-0000-1111-2222-333344445555",
                None
            ),
            ext("mb", "0a1b2c3d-0000-1111-2222-333344445555")
        );
        assert_eq!(
            classify("https://www.wikidata.org/wiki/Q12345", None),
            ext("wikidata", "Q12345")
        );
        assert_eq!(
            classify("https://someband.bandcamp.com/album/x", None),
            ext("bandcamp", "someband")
        );
        assert_eq!(
            classify("https://www.last.fm/music/Some+Band", None),
            ext("lastfm", "Some+Band")
        );
        assert_eq!(
            classify("https://en.m.wikipedia.org/wiki/Darkthrone#History", None),
            Some(LinkKey::Url(
                "https://en.wikipedia.org/wiki/Darkthrone".to_owned()
            ))
        );
    }

    #[test]
    fn relative_and_unknown() {
        assert_eq!(
            classify(
                "/bands/Darkthrone/146",
                Some("https://www.metal-archives.com/x")
            ),
            ext("ma", "146")
        );
        assert_eq!(classify("/bands/Darkthrone/146", None), None);
        assert_eq!(classify("https://example.org/artist/1", None), None);
        assert_eq!(classify("mailto:a@example.org", None), None);
        assert_eq!(
            classify("https://en.wikipedia.org/wiki/File:X.jpg", None),
            None
        );
    }
}
