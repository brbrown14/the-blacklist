//! Small HTML helpers shared by the page connectors. Everything here is a
//! pure function over a parsed document.

use bb_core::text::squash_whitespace;
use scraper::{ElementRef, Html, Selector};
use serde_json::Value;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::connector::{DocMeta, ParseError};

/// Parses a document.
#[must_use]
pub fn parse(html: &str) -> Html {
    Html::parse_document(html)
}

/// Compiles a selector. A selector that does not compile is a programming
/// error, reported as `Unsupported` rather than a panic.
pub fn sel(css: &str) -> Result<Selector, ParseError> {
    Selector::parse(css).map_err(|e| ParseError::Unsupported(format!("selector {css}: {e}")))
}

/// Visible text of an element, whitespace squashed.
#[must_use]
pub fn text_of(el: ElementRef<'_>) -> String {
    let joined: String = el.text().collect::<Vec<_>>().join(" ");
    squash_whitespace(&joined).trim().to_owned()
}

/// Text of the first element matching `css`.
pub fn first_text(doc: &Html, css: &str) -> Result<Option<String>, ParseError> {
    let s = sel(css)?;
    Ok(doc.select(&s).next().map(text_of).filter(|t| !t.is_empty()))
}

/// An attribute of the first element matching `css`.
pub fn first_attr(doc: &Html, css: &str, attr: &str) -> Result<Option<String>, ParseError> {
    let s = sel(css)?;
    Ok(doc
        .select(&s)
        .find_map(|e| e.value().attr(attr))
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty()))
}

/// `content` of a `<meta>` by `property` or `name`.
pub fn meta(doc: &Html, key: &str) -> Result<Option<String>, ParseError> {
    if let Some(v) = first_attr(doc, &format!("meta[property=\"{key}\"]"), "content")? {
        return Ok(Some(v));
    }
    first_attr(doc, &format!("meta[name=\"{key}\"]"), "content")
}

/// Every JSON-LD object in the document (`@graph` arrays are flattened).
pub fn json_ld(doc: &Html) -> Result<Vec<Value>, ParseError> {
    let s = sel("script[type=\"application/ld+json\"]")?;
    let mut out = Vec::new();
    for el in doc.select(&s) {
        let raw: String = el.text().collect();
        let Ok(value) = serde_json::from_str::<Value>(raw.trim()) else {
            continue;
        };
        flatten_ld(value, &mut out);
    }
    Ok(out)
}

fn flatten_ld(value: Value, out: &mut Vec<Value>) {
    match value {
        Value::Array(items) => {
            for item in items {
                flatten_ld(item, out);
            }
        }
        Value::Object(mut map) => {
            if let Some(graph) = map.remove("@graph") {
                flatten_ld(graph, out);
            }
            if !map.is_empty() {
                out.push(Value::Object(map));
            }
        }
        _ => {}
    }
}

/// Whether a JSON-LD object has the given `@type`.
#[must_use]
pub fn ld_is(obj: &Value, ty: &str) -> bool {
    match obj.get("@type") {
        Some(Value::String(s)) => s == ty,
        Some(Value::Array(a)) => a.iter().any(|v| v.as_str() == Some(ty)),
        _ => false,
    }
}

/// Parses a timestamp as found in pages: RFC 3339, or a bare `YYYY-MM-DD`.
#[must_use]
pub fn parse_time(raw: &str) -> Option<OffsetDateTime> {
    let raw = raw.trim();
    if let Ok(t) = OffsetDateTime::parse(raw, &Rfc3339) {
        return Some(t);
    }
    let date_part = raw.get(..10)?;
    let mut parts = date_part.split('-');
    let y: i32 = parts.next()?.parse().ok()?;
    let m: u8 = parts.next()?.parse().ok()?;
    let d: u8 = parts.next()?.parse().ok()?;
    let month = time::Month::try_from(m).ok()?;
    let date = time::Date::from_calendar_date(y, month, d).ok()?;
    Some(date.midnight().assume_utc())
}

/// Title, publication time, language and canonical link of a page, from
/// JSON-LD, `OpenGraph` and plain HTML, in that order.
pub fn doc_meta(doc: &Html, own_url: &str) -> Result<DocMeta, ParseError> {
    let ld = json_ld(doc)?;
    let article = ld.iter().find(|o| {
        ld_is(o, "NewsArticle")
            || ld_is(o, "Article")
            || ld_is(o, "BlogPosting")
            || ld_is(o, "Report")
    });
    let mut title = article
        .and_then(|a| a.get("headline"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    if title.is_none() {
        title = meta(doc, "og:title")?;
    }
    if title.is_none() {
        title = first_text(doc, "title")?;
    }
    let mut published = article
        .and_then(|a| a.get("datePublished"))
        .and_then(Value::as_str)
        .and_then(parse_time);
    if published.is_none() {
        published = meta(doc, "article:published_time")?
            .as_deref()
            .and_then(parse_time);
    }
    if published.is_none() {
        published = first_attr(doc, "time[datetime]", "datetime")?
            .as_deref()
            .and_then(parse_time);
    }
    let lang = first_attr(doc, "html", "lang")?
        .map(|l| {
            l.split(['-', '_'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
        })
        .filter(|l| (2..=3).contains(&l.len()));
    let canonical_url = first_attr(doc, "link[rel=\"canonical\"]", "href")?
        .filter(|c| c.starts_with("http") && c != own_url);
    Ok(DocMeta {
        title: title.map(|t| squash_whitespace(&t).trim().to_owned()),
        published_at: published,
        lang,
        canonical_url,
    })
}

/// Absolute form of `href` relative to `base`; `None` for non-HTTP links.
#[must_use]
pub fn absolute(base: &str, href: &str) -> Option<String> {
    let base = url::Url::parse(base).ok()?;
    let joined = base.join(href.trim()).ok()?;
    matches!(joined.scheme(), "http" | "https").then(|| joined.as_str().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"<html lang="de-DE"><head><title> A  title </title>
      <link rel="canonical" href="https://example.org/a">
      <meta property="article:published_time" content="2024-03-05T10:00:00+01:00">
      <script type="application/ld+json">{"@graph":[{"@type":"NewsArticle","headline":"LD headline"}]}</script>
      </head><body><p>Hello <b>world</b></p></body></html>"#;

    #[test]
    fn meta_extraction() {
        let doc = parse(PAGE);
        let m = doc_meta(&doc, "https://example.org/b").unwrap();
        assert_eq!(m.title.as_deref(), Some("LD headline"));
        assert_eq!(m.lang.as_deref(), Some("de"));
        assert_eq!(m.canonical_url.as_deref(), Some("https://example.org/a"));
        assert_eq!(
            m.published_at.map(time::OffsetDateTime::unix_timestamp),
            Some(1_709_629_200)
        );
        assert_eq!(
            first_text(&doc, "p").unwrap().as_deref(),
            Some("Hello world")
        );
    }

    #[test]
    fn dates() {
        assert!(parse_time("2024-03-05").is_some());
        assert!(parse_time("yesterday").is_none());
        assert_eq!(
            absolute("https://a.example/x/y", "../z").as_deref(),
            Some("https://a.example/z")
        );
        assert!(absolute("https://a.example/", "mailto:x@y").is_none());
    }
}
