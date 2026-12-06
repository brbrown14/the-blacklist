//! Watchdog and research organisations (`sources/watchdog.md`): listing
//! pages of reports are expanded into report pages and PDFs, which are
//! stored and handed on for text extraction.
//!
//! Options (`[connectors.watchdog.options]`):
//! * `sites` — listing URLs this connector may expand. A `Seed::Listing`
//!   whose key is not in the list is refused, so a typo in `crawl_feed`
//!   cannot point the crawler somewhere new.
//
// DEVIATION: the doc keeps the site list in `deploy/seed/watchdog.toml`,
// which this section does not own; the list is a connector option instead.

use async_trait::async_trait;
use bb_core::config::ConnectorConfig;
use bb_core::enums::EntityKind;
use bb_core::{Error, Result};

use crate::connector::{
    Connector, DiscoverCtx, DiscoveredRef, Discovery, DocRelation, FetchRef, FetchRequest,
    KnownIds, ParseError, ParsedRecords, RawDoc, Seed, TextOutput, ACCEPT_DOCUMENT,
};
use crate::fetch::{canon, FetchOutcome};
use crate::html;
use crate::sources::generic_html;
use crate::sources::url;

/// Report links taken from one listing page.
const MAX_LINKS: usize = 200;
/// List items longer than this are prose, not names.
const MAX_NAME_CHARS: usize = 80;
/// List items kept for alias matching per document.
const MAX_NAMES: usize = 2000;
/// Priority of report fetches.
const PRIORITY_REPORT: i16 = 45;

/// The watchdog connector.
#[derive(Debug, Clone, Default)]
pub struct Watchdog {
    sites: Vec<String>,
}

impl Watchdog {
    /// Builds the connector from its options.
    #[must_use]
    pub fn new(cfg: &ConnectorConfig) -> Self {
        Self {
            sites: cfg.list_opt("sites"),
        }
    }
}

/// Links on a listing page that stay on the listing's registrable domain and
/// are not the listing itself, in document order without duplicates.
pub fn report_links(listing_url: &str, body: &str) -> std::result::Result<Vec<String>, ParseError> {
    let Ok(base) = canon::canonicalize(listing_url) else {
        return Ok(Vec::new());
    };
    let domain = canon::registrable_domain(&base);
    let page = html::parse(body);
    let anchors = html::sel("a[href]")?;
    let mut out: Vec<String> = Vec::new();
    for a in page.select(&anchors) {
        let Some(abs) = a
            .value()
            .attr("href")
            .and_then(|h| html::absolute(listing_url, h))
        else {
            continue;
        };
        let Ok(c) = canon::canonicalize(&abs) else {
            continue;
        };
        // Same site, a real path, and not a navigation link back to the
        // listing or the front page.
        if canon::registrable_domain(&c) != domain || c.path().len() <= 1 || c == base {
            continue;
        }
        let s = c.as_str().to_owned();
        if !out.contains(&s) {
            out.push(s);
        }
        if out.len() >= MAX_LINKS {
            break;
        }
    }
    Ok(out)
}

/// Short list items and table cells: candidates for "this report lists these
/// bands".
pub fn listed_names(body: &str) -> std::result::Result<Vec<String>, ParseError> {
    let page = html::parse(body);
    let cells = html::sel("li, td")?;
    let mut out = Vec::new();
    for el in page.select(&cells) {
        let text = html::text_of(el);
        let n = text.chars().count();
        if (3..=MAX_NAME_CHARS).contains(&n) {
            out.push(text);
            if out.len() >= MAX_NAMES {
                break;
            }
        }
    }
    Ok(out)
}

#[async_trait]
impl Connector for Watchdog {
    fn name(&self) -> &'static str {
        "watchdog"
    }

    fn applies_to(&self, _kind: EntityKind) -> bool {
        false
    }

    fn interval_multiplier(&self, _tier: Option<i16>) -> Option<f64> {
        None
    }

    fn doc_relation(&self) -> DocRelation {
        DocRelation::Mentions
    }

    async fn discover(&self, ctx: &DiscoverCtx, seed: Seed) -> Result<Discovery> {
        let Seed::Listing { key } = seed else {
            return Err(Error::invalid("watchdog discovers from listing seeds only"));
        };
        if !self.sites.iter().any(|s| s == &key) {
            return Err(Error::forbidden(format!(
                "{key} is not in connectors.watchdog.options.sites"
            )));
        }
        let req = FetchRequest::new(url(&key)?).index();
        let body = match ctx.get(&req).await? {
            FetchOutcome::Fetched(f) => String::from_utf8_lossy(&f.body).into_owned(),
            FetchOutcome::NotModified => return Ok(Discovery::default()),
            FetchOutcome::Gone { status } => {
                return Err(Error::upstream_fatal(
                    "watchdog",
                    format!("listing {key} answered {status}"),
                ))
            }
            FetchOutcome::Denied { reason } => {
                return Err(Error::forbidden(format!(
                    "listing {key}: {}",
                    reason.as_str()
                )))
            }
        };
        let links = report_links(&key, &body).map_err(|e| Error::upstream_fatal("watchdog", e))?;
        let fresh = ctx.new_urls(&links).await?;
        let mut refs = Vec::new();
        for link in fresh {
            let Ok(parsed) = url(&link) else {
                continue;
            };
            refs.push(DiscoveredRef {
                connector: "watchdog".to_owned(),
                fetch_ref: FetchRef {
                    kind: EntityKind::Org,
                    external_id: None,
                    url: Some(parsed),
                    hint: Some("report".to_owned()),
                },
                priority: PRIORITY_REPORT,
                entity_id: None,
            });
        }
        Ok(Discovery {
            refs,
            ..Discovery::default()
        })
    }

    fn plan(&self, r: &FetchRef, _known: &KnownIds) -> Result<Vec<FetchRequest>> {
        let target = r
            .url
            .clone()
            .ok_or_else(|| Error::invalid("watchdog needs a URL reference"))?;
        Ok(vec![FetchRequest::new(target).accept(ACCEPT_DOCUMENT)])
    }

    fn parse(&self, doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
        let mut out = generic_html::parse_page(doc)?;
        if out.text == TextOutput::MainContent && generic_html::looks_like_html(doc) {
            out.weak_names = listed_names(&doc.text())?;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTING: &str = r#"<html><body>
        <a href="/">Home</a>
        <a href="/reports/">Reports</a>
        <a href="/reports/2024-rechtsrock.pdf">Report 2024</a>
        <a href="/reports/2024-rechtsrock.pdf#page=2">Same report</a>
        <a href="https://elsewhere.example/x">Elsewhere</a>
        <a href="mailto:info@example.org">Mail</a>
        </body></html>"#;

    #[test]
    fn links_stay_on_site() {
        let links = report_links("https://watch.example.org/reports/", LISTING).unwrap();
        assert_eq!(
            links,
            vec!["https://watch.example.org/reports/2024-rechtsrock.pdf".to_owned()]
        );
    }

    #[test]
    fn names_from_lists() {
        let body = "<ul><li>Band One</li><li>x</li><li>This item is a long sentence that goes on and on and certainly is not the name of any band at all, really.</li></ul><table><tr><td>Band Two</td></tr></table>";
        assert_eq!(
            listed_names(body).unwrap(),
            vec!["Band One".to_owned(), "Band Two".to_owned()]
        );
    }

    #[test]
    fn report_page_parse() {
        let doc = generic_html::test_doc(
            "https://watch.example.org/r",
            "text/html",
            b"<html><body><ul><li>Band One</li></ul></body></html>",
            None,
        );
        let recs = Watchdog::default().parse(&doc).unwrap();
        assert_eq!(recs.weak_names, vec!["Band One".to_owned()]);
    }
}
