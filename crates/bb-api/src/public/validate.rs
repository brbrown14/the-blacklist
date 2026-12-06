//! Validation and cleaning of what the public types into the forms
//! (`abuse-protection.md`, "Input validation"). Nothing submitted here is
//! ever shown publicly; it is stored as plain text for reviewers.

use bb_core::text::nfc;

use crate::error::FieldError;

/// Platforms the project does not use as sources; tips pointing at them are
/// refused with an explanation (`/meta.excluded_sources`).
pub const EXCLUDED_SOURCES: &[&str] = &["x", "instagram", "facebook", "rateyourmusic"];

const EXCLUDED_DOMAINS: &[(&str, &str)] = &[
    ("x.com", "X"),
    ("twitter.com", "X"),
    ("t.co", "X"),
    ("instagram.com", "Instagram"),
    ("instagr.am", "Instagram"),
    ("facebook.com", "Facebook"),
    ("fb.com", "Facebook"),
    ("fb.me", "Facebook"),
    ("rateyourmusic.com", "RateYourMusic"),
];

const INTERNAL_SUFFIXES: &[&str] = &[
    "localhost",
    "local",
    "localdomain",
    "internal",
    "intranet",
    "lan",
    "home",
    "corp",
    "test",
    "invalid",
    "arpa",
];

/// Normalises free text for storage: NFC, line endings to `\n`, control
/// characters removed (newlines and tabs stay), outer whitespace trimmed.
#[must_use]
pub fn clean_text(input: &str) -> String {
    let unified = input.replace("\r\n", "\n").replace('\r', "\n");
    let kept: String = unified
        .chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .collect();
    nfc(kept.trim())
}

/// One-line variant of [`clean_text`]: every whitespace run becomes a space.
#[must_use]
pub fn clean_line(input: &str) -> String {
    clean_text(input)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether text contains something shaped like an HTML tag (`<a …>`,
/// `</p>`, `<!-- -->`). The forms take plain text only.
#[must_use]
pub fn looks_like_html(text: &str) -> bool {
    let bytes = text.as_bytes();
    for (i, b) in bytes.iter().enumerate() {
        if *b != b'<' {
            continue;
        }
        let Some(next) = bytes.get(i + 1) else {
            continue;
        };
        if (next.is_ascii_alphabetic() || *next == b'/' || *next == b'!')
            && bytes[i + 1..].contains(&b'>')
        {
            return true;
        }
    }
    false
}

/// Checks a plain-text field: length in characters within `min..=max`, no
/// HTML. Returns the cleaned text.
pub fn plain_text(field: &str, input: &str, min: usize, max: usize) -> Result<String, FieldError> {
    let text = clean_text(input);
    let len = text.chars().count();
    if len < min {
        return Err(FieldError::new(
            field,
            "too_short",
            format!("Must be at least {min} characters."),
        ));
    }
    if len > max {
        return Err(FieldError::new(
            field,
            "too_long",
            format!("Must be at most {max} characters."),
        ));
    }
    if looks_like_html(&text) {
        return Err(FieldError::new(
            field,
            "html_not_allowed",
            "Plain text only; HTML is not accepted.",
        ));
    }
    Ok(text)
}

/// Syntax check of an e-mail address (no verification mail in v1).
#[must_use]
pub fn valid_email(email: &str) -> bool {
    if email.is_empty() || email.chars().count() > 254 || !email.is_ascii() {
        return false;
    }
    let Some((local, domain)) = email.rsplit_once('@') else {
        return false;
    };
    let local_ok = !local.is_empty()
        && local.len() <= 64
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+/=?^_`{|}~.-".contains(&b));
    let labels: Vec<&str> = domain.split('.').collect();
    let domain_ok = labels.len() >= 2
        && domain.len() <= 253
        && labels.iter().all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && labels
            .last()
            .is_some_and(|tld| tld.bytes().any(|b| b.is_ascii_alphabetic()));
    local_ok && domain_ok
}

/// Why a URL was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrlError {
    /// Longer than 500 characters.
    TooLong,
    /// Not parseable, or not `http`/`https`.
    Invalid,
    /// IP literal, `localhost`, an internal suffix, or a URL with credentials.
    NotPublic,
    /// A platform the project does not use as a source.
    Excluded(&'static str),
}

impl UrlError {
    /// The field error for this refusal.
    #[must_use]
    pub fn field_error(&self, field: &str) -> FieldError {
        match self {
            Self::TooLong => FieldError::new(field, "too_long", "URLs may be at most 500 characters."),
            Self::Invalid => FieldError::new(field, "invalid_url", "Must be a complete http or https URL."),
            Self::NotPublic => {
                FieldError::new(field, "invalid_url", "The URL must point at a public website by name.")
            }
            Self::Excluded(platform) => FieldError::new(
                field,
                "excluded_source",
                format!(
                    "{platform} is not used as a source by this project, so links to it cannot be accepted. \
                     If the same information is reported elsewhere, send that link instead."
                ),
            ),
        }
    }
}

fn excluded_platform(host: &str) -> Option<&'static str> {
    EXCLUDED_DOMAINS
        .iter()
        .find(|(domain, _)| host == *domain || host.ends_with(&format!(".{domain}")))
        .map(|(_, platform)| *platform)
}

/// Validates a URL from a form: `http`/`https`, at most 500 characters, a
/// public DNS name as host (no IP literal, no `localhost`, no internal
/// suffix, no credentials). With `refuse_excluded`, links to excluded
/// platforms are refused too. The URL is **not fetched** by the API.
/// Returns the URL as typed (trimmed).
pub fn public_url(input: &str, refuse_excluded: bool) -> Result<String, UrlError> {
    let text = input.trim();
    if text.chars().count() > 500 {
        return Err(UrlError::TooLong);
    }
    if text.chars().any(char::is_control) || text.contains(char::is_whitespace) {
        return Err(UrlError::Invalid);
    }
    let parsed = url::Url::parse(text).map_err(|_| UrlError::Invalid)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(UrlError::Invalid);
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(UrlError::NotPublic);
    }
    let host = match parsed.host() {
        Some(url::Host::Domain(d)) => d.trim_end_matches('.').to_ascii_lowercase(),
        Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)) => return Err(UrlError::NotPublic),
        None => return Err(UrlError::Invalid),
    };
    let labels: Vec<&str> = host.split('.').collect();
    let tld = labels.last().copied().unwrap_or_default();
    if labels.len() < 2
        || labels.iter().any(|l| l.is_empty())
        || INTERNAL_SUFFIXES.contains(&tld)
        || tld.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(UrlError::NotPublic);
    }
    if refuse_excluded {
        if let Some(platform) = excluded_platform(&host) {
            return Err(UrlError::Excluded(platform));
        }
    }
    Ok(text.to_owned())
}

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Formats 60 random bits as a dispute reference: `D-XXXX-XXXX-XXXX`, twelve
/// Crockford base32 characters.
#[must_use]
pub fn public_ref_from(random: [u8; 8]) -> String {
    let mut bits = u64::from_be_bytes(random) >> 4;
    let mut chars = [b'0'; 12];
    for slot in chars.iter_mut().rev() {
        let idx = usize::try_from(bits & 0x1f).unwrap_or(0);
        *slot = CROCKFORD[idx];
        bits >>= 5;
    }
    let text: String = chars.iter().map(|b| char::from(*b)).collect();
    format!("D-{}-{}-{}", &text[0..4], &text[4..8], &text[8..12])
}

/// Brings a typed dispute reference into canonical form: case folded, the
/// look-alikes `I`/`L` → `1` and `O` → `0`, separators optional. `None` when
/// it cannot be a reference.
#[must_use]
pub fn normalise_public_ref(input: &str) -> Option<String> {
    let upper = input.trim().to_ascii_uppercase();
    let rest = upper.strip_prefix('D')?;
    let mut chars = String::with_capacity(12);
    for c in rest.chars() {
        let mapped = match c {
            '-' | ' ' | '_' => continue,
            'I' | 'L' => '1',
            'O' => '0',
            other => other,
        };
        if !mapped.is_ascii() || !CROCKFORD.contains(&(mapped as u8)) {
            return None;
        }
        chars.push(mapped);
    }
    if chars.len() != 12 {
        return None;
    }
    Some(format!(
        "D-{}-{}-{}",
        &chars[0..4],
        &chars[4..8],
        &chars[8..12]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_cleaned() {
        assert_eq!(clean_text("  a\u{0}b\r\nc\u{7}  "), "ab\nc");
        assert_eq!(clean_line(" a \n b\t c "), "a b c");
        // NFC: e + combining acute → é
        assert_eq!(clean_text("e\u{301}"), "\u{e9}");
    }

    #[test]
    fn html_is_detected_but_comparisons_are_not() {
        assert!(looks_like_html("see <a href=\"x\">this</a>"));
        assert!(looks_like_html("<script>alert(1)</script>"));
        assert!(looks_like_html("<!-- x -->"));
        assert!(!looks_like_html("I <3 this band and 2 < 3"));
        assert!(!looks_like_html("a < b"));
    }

    #[test]
    fn plain_text_limits_count_characters() {
        assert_eq!(
            plain_text("body", "ab", 3, 10).unwrap_err().code,
            "too_short"
        );
        assert_eq!(
            plain_text("body", &"x".repeat(11), 3, 10).unwrap_err().code,
            "too_long"
        );
        assert_eq!(
            plain_text("body", "<b>bold</b> claim", 3, 100)
                .unwrap_err()
                .code,
            "html_not_allowed"
        );
        assert_eq!(plain_text("body", "żółć", 4, 4).unwrap(), "żółć");
    }

    #[test]
    fn emails() {
        for ok in [
            "name@example.org",
            "a.b+c@sub.example.co.uk",
            "x_y@example-site.de",
        ] {
            assert!(valid_email(ok), "{ok}");
        }
        for bad in [
            "",
            "name",
            "@example.org",
            "name@",
            "name@localhost",
            "a b@example.org",
            "a..b@example.org",
            "name@-example.org",
            "name@example..org",
            "nämé@example.org",
            "name@example.123",
        ] {
            assert!(!valid_email(bad), "{bad}");
        }
        assert!(!valid_email(&format!("{}@example.org", "a".repeat(65))));
    }

    #[test]
    fn urls_must_be_public_http() {
        assert_eq!(
            public_url(" https://example.org/statement ", false).unwrap(),
            "https://example.org/statement"
        );
        assert!(public_url("http://sub.example.org/a?b=c#d", true).is_ok());
        for bad in [
            "ftp://example.org/x",
            "javascript:alert(1)",
            "example.org",
            "https://",
            "https://exa mple.org",
        ] {
            assert_eq!(public_url(bad, false), Err(UrlError::Invalid), "{bad}");
        }
        for internal in [
            "http://127.0.0.1/admin",
            "http://[::1]/",
            "http://localhost/x",
            "http://localhost:8000/x",
            "http://printer.local/",
            "http://db.internal/",
            "http://intranet/",
            "https://user:pass@example.org/",
            "http://2130706433/",
        ] {
            assert_eq!(
                public_url(internal, false),
                Err(UrlError::NotPublic),
                "{internal}"
            );
        }
        let long = format!("https://example.org/{}", "a".repeat(500));
        assert_eq!(public_url(&long, false), Err(UrlError::TooLong));
    }

    #[test]
    fn excluded_platforms_are_refused_for_tips_only() {
        for u in [
            "https://x.com/someone/status/1",
            "https://www.instagram.com/p/x",
            "https://m.facebook.com/x",
            "https://rateyourmusic.com/artist/x",
            "https://twitter.com/x",
        ] {
            assert!(
                matches!(public_url(u, true), Err(UrlError::Excluded(_))),
                "{u}"
            );
            assert!(public_url(u, false).is_ok(), "{u}");
        }
        assert!(public_url("https://notx.com/a", true).is_ok());
        assert!(public_url("https://example.org/x.com", true).is_ok());
        let fe = UrlError::Excluded("X").field_error("url");
        assert_eq!(fe.code, "excluded_source");
        assert!(fe.message.contains("not used as a source"));
    }

    #[test]
    fn public_refs() {
        let r = public_ref_from([0xff; 8]);
        assert_eq!(r, "D-ZZZZ-ZZZZ-ZZZZ");
        assert_eq!(public_ref_from([0; 8]), "D-0000-0000-0000");
        let r = public_ref_from([0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0]);
        assert_eq!(r.len(), 16);
        assert_eq!(normalise_public_ref(&r).as_deref(), Some(r.as_str()));
        assert_eq!(
            normalise_public_ref("d-7k3m-9qxt-2hfa").as_deref(),
            Some("D-7K3M-9QXT-2HFA")
        );
        assert_eq!(
            normalise_public_ref("D7K3M9QXT2HFA").as_deref(),
            Some("D-7K3M-9QXT-2HFA")
        );
        assert_eq!(
            normalise_public_ref("D-OIL0-0000-0000").as_deref(),
            Some("D-0110-0000-0000")
        );
        assert_eq!(normalise_public_ref("D-7K3M-9QXT"), None);
        assert_eq!(normalise_public_ref("X-7K3M-9QXT-2HFA"), None);
        assert_eq!(normalise_public_ref("D-7K3M-9QXT-2HFU"), None);
    }
}
