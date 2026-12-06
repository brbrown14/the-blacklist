//! News discovery (`sources/news.md`): RSS/Atom feeds of music and
//! anti-fascist press, and GDELT DOC API queries for flagged names. This
//! connector only *finds* article URLs; the articles are fetched by
//! `generic_html` on the `robots` basis.
//!
//! An item is kept when its title or summary names a known entity (alias of
//! two or more words, or eight or more characters) or hits the lexicon.
//!
//! Seeds:
//! * `Seed::Feed { url }` — one feed.
//! * `Seed::Query { text, lang }` — a GDELT query. `text` may end in
//!   `||timespan=<n>d` (default 8 days, one more than the weekly interval).

use async_trait::async_trait;
use bb_core::enums::EntityKind;
use bb_core::ids::EntityId;
use bb_core::{Error, Result};
use serde_json::Value;

use crate::connector::{
    alias_ngrams, ApiEndpoint, Connector, DiscoverCtx, DiscoveredRef, Discovery, DocRelation,
    FetchRef, FetchRequest, KnownIds, ParseError, ParsedRecords, RawDoc, Seed, ACCEPT_FEED,
};
use crate::fetch::FetchOutcome;
use crate::sources::{arr_at, str_at, url, url_with};

/// The news discovery connector.
#[derive(Debug, Clone, Copy, Default)]
pub struct News;

const SURFACE: &[ApiEndpoint] = &[ApiEndpoint::api("api.gdeltproject.org", "/api/v2/doc/")];
/// GDELT DOC API endpoint.
const GDELT: &str = "https://api.gdeltproject.org/api/v2/doc/doc";
/// Seconds between runs of a per-entity query.
pub const QUERY_INTERVAL_SECS: f64 = 7.0 * 86_400.0;
/// Items taken from one feed or query.
const MAX_ITEMS: usize = 100;
/// Priority of an article that names a known entity.
const PRIORITY_NAMED: i16 = 50;
/// Priority of an article kept on a lexicon hit alone.
const PRIORITY_LEXICON: i16 = 35;
/// Context terms of a per-entity query.
const QUERY_CONTEXT: &str = "(nazi OR neonazi OR fascist OR \"far-right\" OR racist OR antisemitic OR rechtsextrem OR rechtsrock)";

/// One item of a feed or a result list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Article URL.
    pub url: String,
    /// Title.
    pub title: String,
    /// Summary, when the feed has one.
    pub summary: String,
}

/// The weekly GDELT query for an entity name, or `None` when the name is too
/// short or too common to search for (one word under eight characters).
#[must_use]
pub fn query_for_name(name: &str) -> Option<String> {
    let clean: String = name
        .chars()
        .filter(|c| *c != '"' && *c != '(' && *c != ')')
        .collect();
    let clean = clean.trim();
    if clean.is_empty() || alias_ngrams(clean).is_empty() {
        return None;
    }
    Some(format!("\"{clean}\" {QUERY_CONTEXT}||timespan=8d"))
}

/// Splits a query seed into the GDELT query and its timespan.
#[must_use]
pub fn split_query(text: &str) -> (&str, &str) {
    match text.split_once("||timespan=") {
        Some((q, span)) if !span.trim().is_empty() => (q.trim(), span.trim()),
        _ => (text.trim(), "8d"),
    }
}

/// The quoted name at the start of a per-entity query.
#[must_use]
pub fn quoted_name(query: &str) -> Option<&str> {
    let rest = query.trim().strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(&rest[..end]).filter(|n| !n.is_empty())
}

// UNVERIFIED: feed-rs 2 — `feed_rs::parser::parse(impl Read)` returning a
// `Feed` with `entries`; `Entry::title` / `summary` are `Option<Text>` with a
// `content: String`; `Entry::links` is a `Vec<Link>` with `href: String`.
/// Items of an RSS or Atom document.
pub fn feed_items(body: &[u8]) -> Result<Vec<Item>> {
    let feed = feed_rs::parser::parse(body)
        .map_err(|e| Error::upstream_fatal("news", format!("feed does not parse: {e}")))?;
    let mut items = Vec::new();
    for entry in feed.entries.into_iter().take(MAX_ITEMS) {
        let Some(link) = entry.links.first().map(|l| l.href.clone()) else {
            continue;
        };
        let title = entry.title.map(|t| t.content).unwrap_or_default();
        let summary = entry.summary.map(|t| t.content).unwrap_or_default();
        items.push(Item {
            url: link,
            title,
            summary,
        });
    }
    Ok(items)
}

/// Items of a GDELT `artlist` JSON response. An empty or non-JSON body (the
/// API answers plain text for "no results" and for malformed queries) gives
/// no items.
#[must_use]
pub fn gdelt_items(body: &[u8]) -> Vec<Item> {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    arr_at(&value, "articles")
        .iter()
        .take(MAX_ITEMS)
        .filter_map(|a| {
            Some(Item {
                url: str_at(a, &["url"])?.to_owned(),
                title: str_at(a, &["title"]).unwrap_or("").to_owned(),
                summary: String::new(),
            })
        })
        .collect()
}

impl News {
    /// Filters items and turns the survivors into `generic_html` references.
    async fn to_refs(
        ctx: &DiscoverCtx,
        items: Vec<Item>,
        for_entity: Option<EntityId>,
    ) -> Result<Vec<DiscoveredRef>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        // Summaries carry mark-up in many feeds; matching works on words, so
        // tags only add noise that never matches an alias.
        let texts: Vec<String> = items
            .iter()
            .map(|i| format!("{} {}", i.title, i.summary))
            .collect();
        let matched = ctx.match_entities(&texts).await?;
        let mut kept: Vec<(String, Option<EntityId>)> = Vec::new();
        for ((item, text), entity) in items.iter().zip(&texts).zip(matched) {
            let entity = entity.or(for_entity);
            if entity.is_some() || ctx.lexicon_hit(text) {
                kept.push((item.url.clone(), entity));
            }
        }
        let urls: Vec<String> = kept.iter().map(|(u, _)| u.clone()).collect();
        let fresh = ctx.new_urls(&urls).await?;
        let mut refs = Vec::new();
        for canonical in fresh {
            // `new_urls` returns canonical forms; find the item it came from.
            let entity = kept
                .iter()
                .find(|(u, _)| {
                    crate::fetch::canon::canonicalize(u).is_ok_and(|c| c.as_str() == canonical)
                })
                .and_then(|(_, e)| *e);
            let Ok(parsed) = url(&canonical) else {
                continue;
            };
            refs.push(DiscoveredRef {
                connector: "generic_html".to_owned(),
                fetch_ref: FetchRef {
                    kind: EntityKind::Band,
                    external_id: None,
                    url: Some(parsed),
                    hint: Some("news".to_owned()),
                },
                priority: if entity.is_some() {
                    PRIORITY_NAMED
                } else {
                    PRIORITY_LEXICON
                },
                entity_id: entity,
            });
        }
        Ok(refs)
    }
}

#[async_trait]
impl Connector for News {
    fn name(&self) -> &'static str {
        "news"
    }

    fn api_surface(&self) -> &'static [ApiEndpoint] {
        SURFACE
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
        match seed {
            Seed::Feed { url: feed_url } => {
                let req = FetchRequest::new(url(&feed_url)?)
                    .accept(ACCEPT_FEED)
                    .index();
                let items = match ctx.get(&req).await? {
                    FetchOutcome::Fetched(f) => feed_items(&f.body)?,
                    FetchOutcome::NotModified => Vec::new(),
                    FetchOutcome::Gone { status } => {
                        return Err(Error::upstream_fatal(
                            "news",
                            format!("feed {feed_url} answered {status}"),
                        ))
                    }
                    FetchOutcome::Denied { reason } => {
                        return Err(Error::forbidden(format!(
                            "feed {feed_url}: {}",
                            reason.as_str()
                        )))
                    }
                };
                Ok(Discovery {
                    refs: Self::to_refs(ctx, items, None).await?,
                    ..Discovery::default()
                })
            }
            Seed::Query { text, lang } => {
                let (query, span) = split_query(&text);
                let mut q = query.to_owned();
                if let Some(l) = lang.as_deref().filter(|l| !l.is_empty()) {
                    q.push_str(&format!(" sourcelang:{l}"));
                }
                let req_url = url_with(
                    GDELT,
                    &[
                        ("query", q.as_str()),
                        ("mode", "artlist"),
                        ("format", "json"),
                        ("maxrecords", "75"),
                        ("sort", "datedesc"),
                        ("timespan", span),
                    ],
                )?;
                let items = match ctx.get(&FetchRequest::json(req_url).index()).await? {
                    FetchOutcome::Fetched(f) => gdelt_items(&f.body),
                    FetchOutcome::Denied { reason } => {
                        return Err(Error::forbidden(format!("gdelt: {}", reason.as_str())))
                    }
                    _ => Vec::new(),
                };
                // A per-entity query: results concern that entity even when
                // the title does not repeat the name.
                let for_entity = match quoted_name(query) {
                    Some(name) => ctx
                        .match_entities(&[name.to_owned()])
                        .await?
                        .into_iter()
                        .next()
                        .flatten(),
                    None => None,
                };
                Ok(Discovery {
                    refs: Self::to_refs(ctx, items, for_entity).await?,
                    ..Discovery::default()
                })
            }
            other => Err(Error::invalid(format!(
                "news has no discovery for {other:?}"
            ))),
        }
    }

    fn plan(&self, _r: &FetchRef, _known: &KnownIds) -> Result<Vec<FetchRequest>> {
        Err(Error::invalid(
            "news only discovers; articles are fetched by generic_html",
        ))
    }

    fn parse(&self, _doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
        Err(ParseError::Unsupported(
            "news stores no documents of its own".to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries() {
        assert!(query_for_name("Burzum").is_none());
        let q = query_for_name("Der \"Stürmer\"").unwrap();
        assert!(q.starts_with("\"Der Stürmer\" ("));
        let (query, span) = split_query(&q);
        assert_eq!(span, "8d");
        assert_eq!(quoted_name(query), Some("Der Stürmer"));
        assert_eq!(
            split_query("metal festival nazi"),
            ("metal festival nazi", "8d")
        );
        assert_eq!(split_query("x||timespan=3d"), ("x", "3d"));
        assert_eq!(quoted_name("no quotes"), None);
    }

    #[test]
    fn gdelt_parsing() {
        let body = br#"{"articles":[{"url":"https://example.org/a","title":"A title","seendate":"20260101T000000Z"},{"title":"no url"}]}"#;
        let items = gdelt_items(body);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "A title");
        assert!(gdelt_items(b"Your query was too short").is_empty());
    }

    #[test]
    fn rss_parsing() {
        let body = br#"<?xml version="1.0"?><rss version="2.0"><channel><title>t</title>
            <item><title>First</title><link>https://example.org/1</link><description>Sum</description></item>
            <item><title>No link</title></item></channel></rss>"#;
        let items = feed_items(body).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url, "https://example.org/1");
        assert_eq!(items[0].title, "First");
    }
}
