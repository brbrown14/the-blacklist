//! Reddit (`sources/reddit.md`, ADR I-08): a lead source only. Search
//! results are read in memory; the only thing kept is the *outbound link* of
//! a post and the permalink where it was found, as a `tip` for a reviewer.
//! No post text, no user names, no snapshot.
//!
//! Disabled by default; needs `secrets.reddit_client_id` and
//! `secrets.reddit_client_secret` (the transport gets an application-only
//! token).

use async_trait::async_trait;
use bb_core::enums::EntityKind;
use bb_core::{Error, Result};
use serde_json::Value;

use crate::connector::{
    ApiEndpoint, Connector, DiscoverCtx, Discovery, FetchRef, FetchRequest, KnownIds, LeadRecord,
    ParseError, ParsedRecords, RawDoc, Seed, SnapshotPolicy,
};
use crate::fetch::FetchOutcome;
use crate::sources::{arr_at, str_at, url_with};

/// The Reddit lead connector.
#[derive(Debug, Clone, Copy, Default)]
pub struct Reddit;

const SURFACE: &[ApiEndpoint] = &[ApiEndpoint::api("oauth.reddit.com", "/")];

/// Outbound links of a search listing: `(url, permalink, title)`. Self
/// posts and links back into Reddit carry no lead.
#[must_use]
pub fn outbound_links(listing: &Value) -> Vec<(String, String, String)> {
    let children = listing
        .get("data")
        .map_or(&[][..], |d| arr_at(d, "children"));
    let mut out = Vec::new();
    for child in children {
        let Some(data) = child.get("data") else {
            continue;
        };
        if data
            .get("is_self")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        let (Some(link), Some(permalink)) = (str_at(data, &["url"]), str_at(data, &["permalink"]))
        else {
            continue;
        };
        let host_is_reddit = url::Url::parse(link)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .is_none_or(|h| {
                h.ends_with("reddit.com")
                    || h.ends_with("redd.it")
                    || h.ends_with("redditmedia.com")
            });
        if host_is_reddit {
            continue;
        }
        out.push((
            link.to_owned(),
            format!("https://www.reddit.com{permalink}"),
            str_at(data, &["title"]).unwrap_or("").to_owned(),
        ));
    }
    out
}

#[async_trait]
impl Connector for Reddit {
    fn name(&self) -> &'static str {
        "reddit"
    }

    fn api_surface(&self) -> &'static [ApiEndpoint] {
        SURFACE
    }

    fn applies_to(&self, _kind: EntityKind) -> bool {
        false
    }

    fn snapshot_policy(&self) -> SnapshotPolicy {
        SnapshotPolicy::Ephemeral
    }

    fn interval_multiplier(&self, _tier: Option<i16>) -> Option<f64> {
        None
    }

    fn required_secret(&self) -> Option<&'static str> {
        Some("reddit")
    }

    async fn discover(&self, ctx: &DiscoverCtx, seed: Seed) -> Result<Discovery> {
        let Seed::Query { text, .. } = seed else {
            return Err(Error::invalid("reddit discovers from query seeds only"));
        };
        let req_url = url_with(
            "https://oauth.reddit.com/search",
            &[
                ("q", text.as_str()),
                ("sort", "new"),
                ("t", "week"),
                ("limit", "50"),
                ("type", "link"),
                ("raw_json", "1"),
            ],
        )?;
        let listing: Value = match ctx.get(&FetchRequest::json(req_url).index()).await? {
            FetchOutcome::Fetched(f) => serde_json::from_slice(&f.body)
                .map_err(|e| Error::upstream("reddit", format!("listing: {e}")))?,
            FetchOutcome::Denied { reason } => {
                return Err(Error::forbidden(format!("reddit: {}", reason.as_str())))
            }
            _ => return Ok(Discovery::default()),
        };
        let links = outbound_links(&listing);
        // Titles are used here, in memory, to guess the entity; they are not
        // stored.
        let titles: Vec<String> = links.iter().map(|(_, _, t)| t.clone()).collect();
        let matched = ctx.match_entities(&titles).await?;
        let leads = links
            .into_iter()
            .zip(matched)
            .map(|((link, permalink, _), entity_id)| LeadRecord {
                url: link,
                found_at: Some(permalink),
                entity_id,
            })
            .collect();
        Ok(Discovery {
            leads,
            ..Discovery::default()
        })
    }

    fn plan(&self, _r: &FetchRef, _known: &KnownIds) -> Result<Vec<FetchRequest>> {
        Err(Error::invalid("reddit only discovers leads"))
    }

    fn parse(&self, doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
        let listing = doc.json()?;
        let leads = outbound_links(&listing)
            .into_iter()
            .map(|(link, permalink, _)| LeadRecord {
                url: link,
                found_at: Some(permalink),
                entity_id: None,
            })
            .collect();
        Ok(ParsedRecords {
            leads,
            ..ParsedRecords::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_outbound_links_are_leads() {
        let listing = serde_json::json!({"data": {"children": [
            {"data": {"url": "https://example.org/article", "permalink": "/r/metal/comments/1/x/", "title": "T", "is_self": false}},
            {"data": {"url": "https://www.reddit.com/r/metal/comments/2/y/", "permalink": "/r/metal/comments/2/y/", "is_self": true}},
            {"data": {"url": "https://i.redd.it/abc.jpg", "permalink": "/r/metal/comments/3/z/", "is_self": false}}
        ]}});
        let links = outbound_links(&listing);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].0, "https://example.org/article");
        assert_eq!(links[0].1, "https://www.reddit.com/r/metal/comments/1/x/");
    }
}
