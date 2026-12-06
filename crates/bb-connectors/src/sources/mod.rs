//! One module per source (`docs/02-ingestion-connectors/sources/`), and the
//! small helpers their parsers share.

pub mod bandcamp;
pub mod bluesky;
pub mod discogs;
pub mod generic_html;
pub mod lastfm;
pub mod metal_archives;
pub mod musicbrainz;
pub mod news;
pub mod reddit;
pub mod watchdog;
pub mod wikidata;
pub mod wikipedia;

use std::sync::Arc;

use bb_core::config::Config;
use bb_core::time::PartialDate;
use bb_core::{Error, Result};
use serde_json::Value;
use url::Url;

use crate::connector::{Connector, ParseError};
use crate::terms::TermSet;

/// Every connector, built from the config. Disabled ones are built too: the
/// registry decides whether their jobs run.
#[must_use]
pub fn all(cfg: &Config, terms: &TermSet) -> Vec<Arc<dyn Connector>> {
    let opts = |name: &str| cfg.connectors.get(name).cloned().unwrap_or_default();
    vec![
        Arc::new(musicbrainz::MusicBrainz::new(&opts("musicbrainz"))),
        Arc::new(wikidata::Wikidata::new(&opts("wikidata"))),
        Arc::new(discogs::Discogs::new(&opts("discogs"))),
        Arc::new(wikipedia::Wikipedia::new(&opts("wikipedia"), terms.clone())),
        Arc::new(metal_archives::MetalArchives),
        Arc::new(news::News),
        Arc::new(watchdog::Watchdog::new(&opts("watchdog"))),
        Arc::new(lastfm::LastFm),
        Arc::new(bandcamp::Bandcamp),
        Arc::new(bluesky::Bluesky::new(terms.clone())),
        Arc::new(reddit::Reddit),
        Arc::new(generic_html::GenericHtml),
    ]
}

/// Parses a URL built by a connector.
pub(crate) fn url(s: &str) -> Result<Url> {
    Url::parse(s).map_err(|e| Error::invalid(format!("url {s}: {e}")))
}

/// A URL with query parameters appended (properly encoded).
pub(crate) fn url_with(base: &str, params: &[(&str, &str)]) -> Result<Url> {
    let mut u = url(base)?;
    {
        let mut q = u.query_pairs_mut();
        for (k, v) in params {
            q.append_pair(k, v);
        }
    }
    Ok(u)
}

/// A string at a path of object keys.
pub(crate) fn str_at<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = v;
    for key in path {
        cur = cur.get(key)?;
    }
    cur.as_str().map(str::trim).filter(|s| !s.is_empty())
}

/// An array at a key, or an empty slice.
pub(crate) fn arr_at<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    match v.get(key).and_then(Value::as_array) {
        Some(items) => items.as_slice(),
        None => &[],
    }
}

/// The year at the start of a date-like string (`1987`, `1987-05`,
/// `+1987-00-00T00:00:00Z`).
#[must_use]
pub fn year_of(s: &str) -> Option<i16> {
    let s = s.trim().trim_start_matches('+');
    let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
    if digits.len() != 4 {
        return None;
    }
    digits.parse().ok().filter(|y| (1000..=2200).contains(y))
}

/// A partial date from `YYYY`, `YYYY-MM` or `YYYY-MM-DD` (zero month or day
/// lowers the precision).
#[must_use]
pub fn partial_date(s: &str) -> Option<PartialDate> {
    let s = s.trim().trim_start_matches('+');
    let mut parts = s.get(..s.len().min(10))?.split('-');
    let y: i32 = parts.next()?.parse().ok()?;
    if !(1000..=2200).contains(&y) {
        return None;
    }
    let m: u8 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let d: u8 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    if m == 0 {
        return PartialDate::year(y);
    }
    if d == 0 {
        return PartialDate::month(y, m);
    }
    let month = time::Month::try_from(m).ok()?;
    time::Date::from_calendar_date(y, month, d)
        .ok()
        .map(PartialDate::day)
}

/// A two-letter upper-case country code, or nothing.
#[must_use]
pub fn country_code(s: &str) -> Option<String> {
    let s = s.trim();
    (s.len() == 2 && s.chars().all(|c| c.is_ascii_alphabetic())).then(|| s.to_ascii_uppercase())
}

/// A drift error.
pub(crate) fn drift(what: &str) -> ParseError {
    ParseError::Drift(what.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bb_core::enums::DatePrecision;

    #[test]
    fn years_and_dates() {
        assert_eq!(year_of("1987-05-01"), Some(1987));
        assert_eq!(year_of("+1991-00-00T00:00:00Z"), Some(1991));
        assert_eq!(year_of("87"), None);
        assert_eq!(
            partial_date("1987").map(|d| d.precision),
            Some(DatePrecision::Year)
        );
        assert_eq!(
            partial_date("1987-05").map(|d| d.precision),
            Some(DatePrecision::Month)
        );
        assert_eq!(
            partial_date("1987-05-17").map(|d| d.precision),
            Some(DatePrecision::Day)
        );
        assert_eq!(
            partial_date("+1987-00-00T00:00:00Z").map(|d| d.precision),
            Some(DatePrecision::Year)
        );
        assert!(partial_date("soon").is_none());
    }

    #[test]
    fn countries() {
        assert_eq!(country_code("de").as_deref(), Some("DE"));
        assert_eq!(country_code("Germany"), None);
    }

    #[test]
    fn every_connector_has_a_distinct_name() {
        let all = all(&Config::default(), &TermSet::builtin());
        let mut names: Vec<&str> = all.iter().map(|c| c.name()).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(names.len(), before);
        assert_eq!(before, 12);
    }

    #[test]
    fn url_params_are_encoded() {
        let u = url_with("https://example.org/api", &[("q", "a b&c")]).unwrap();
        assert_eq!(u.as_str(), "https://example.org/api?q=a+b%26c");
    }
}
