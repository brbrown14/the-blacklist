//! Bluesky (`sources/bluesky.md`, ADR I-15): public posts of accounts that
//! belong to an entity — a primary source for statements and disavowals.
//! Read through the public `AppView` API (`api_terms` basis); no login.
//!
//! One feed page is fetched per run. Each post worth keeping is carved out
//! into its own document (`SubDoc`), so that a claim cites one post, with
//! its own URL and hash, not a page of fifty. A post is kept when it is at
//! least 80 characters long or hits the lexicon or a disavowal marker.
//! Reposts are not the account's own words: they are listed as fields on
//! the feed page document, and only when they hit the lexicon.
//!
//! External ID (source `bluesky`): the handle or DID. Hint `cursor:<c>`
//! continues a feed; pagination stops at the first page that yields no new
//! post.
//
// DEVIATION: the doc asks for deleted posts to be noticed on re-crawl. A
// feed page does not say what was deleted, and checking every stored post
// would multiply the request count; it is not implemented.

use bb_core::enums::EntityKind;
use bb_core::text::{BlockKind, TextBlock};
use bb_core::{Error, Result};
use serde_json::Value;

use crate::connector::{
    ApiEndpoint, Backfill, Connector, DocMeta, ExtRef, FetchRef, FetchRequest, FollowUp, KnownIds,
    ParseError, ParsedRecords, RawDoc, SubDoc, TextOutput,
};
use crate::html::parse_time;
use crate::sources::{arr_at, drift, str_at, url_with};
use crate::terms::TermSet;

const SURFACE: &[ApiEndpoint] = &[ApiEndpoint::api("public.api.bsky.app", "/xrpc/")];
const FEED: &str = "https://public.api.bsky.app/xrpc/app.bsky.feed.getAuthorFeed";
/// Posts at least this long are kept regardless of content.
const MIN_CHARS: usize = 80;
/// Priority of the next feed page.
const PRIORITY_PAGE: i16 = 25;

/// The Bluesky connector.
#[derive(Debug, Clone)]
pub struct Bluesky {
    terms: TermSet,
}

impl Bluesky {
    /// Builds the connector.
    #[must_use]
    pub fn new(terms: TermSet) -> Self {
        Self { terms }
    }

    fn worth_keeping(&self, text: &str) -> bool {
        text.chars().count() >= MIN_CHARS || self.terms.hits(text) || self.terms.disavowal(text)
    }
}

/// Whether a string is a handle or a DID.
#[must_use]
pub fn is_actor(s: &str) -> bool {
    let ok_chars = |x: &str| {
        x.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '_'))
    };
    !s.is_empty() && s.len() <= 253 && ok_chars(s) && (s.starts_with("did:") || s.contains('.'))
}

/// Web URL of a post from its `at://did/app.bsky.feed.post/rkey` URI.
#[must_use]
pub fn post_url(at_uri: &str) -> Option<String> {
    let rest = at_uri.strip_prefix("at://")?;
    let mut parts = rest.split('/');
    let did = parts.next().filter(|d| d.starts_with("did:"))?;
    if parts.next()? != "app.bsky.feed.post" {
        return None;
    }
    let rkey = parts
        .next()
        .filter(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_alphanumeric()))?;
    Some(format!("https://bsky.app/profile/{did}/post/{rkey}"))
}

impl Bluesky {
    fn parse_feed(&self, doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
        let value = doc.json()?;
        if value.get("feed").and_then(Value::as_array).is_none() {
            return Err(drift("author feed without `feed`"));
        }
        let mut out = ParsedRecords::default();
        let mut reposts: Vec<TextBlock> = Vec::new();
        let mut actor: Option<String> = None;
        for item in arr_at(&value, "feed") {
            let Some(post) = item.get("post") else {
                continue;
            };
            let (Some(uri), Some(text)) =
                (str_at(post, &["uri"]), str_at(post, &["record", "text"]))
            else {
                continue;
            };
            let author_handle = str_at(post, &["author", "handle"]).unwrap_or("");
            let is_repost = item
                .get("reason")
                .and_then(|r| r.get("$type"))
                .and_then(Value::as_str)
                .is_some_and(|t| t.ends_with("reasonRepost"));
            if is_repost {
                if self.terms.hits(text) {
                    reposts.push(TextBlock::field(format!("Reposted @{author_handle}"), text));
                }
                continue;
            }
            if actor.is_none() {
                actor = str_at(post, &["author", "did"]).map(str::to_owned);
            }
            if !self.worth_keeping(text) {
                continue;
            }
            let Some(url) = post_url(uri) else {
                continue;
            };
            // Only what a claim needs is kept: no counts, no viewer state,
            // no avatars.
            let body = serde_json::json!({
                "uri": uri,
                "cid": str_at(post, &["cid"]),
                "author": { "did": str_at(post, &["author", "did"]), "handle": author_handle },
                "text": text,
                "createdAt": str_at(post, &["record", "createdAt"]),
                "langs": post.get("record").and_then(|r| r.get("langs")),
            });
            out.sub_docs.push(SubDoc {
                url,
                content_type: "application/json".to_owned(),
                body: serde_json::to_vec(&body)
                    .map_err(|e| ParseError::Malformed(e.to_string()))?,
                tag: "post".to_owned(),
                published_at: str_at(post, &["record", "createdAt"]).and_then(parse_time),
            });
        }
        if let Some(did) = actor {
            // The DID is the stable identifier; handles change.
            out.self_ids.push(ExtRef::new("bluesky", did));
        }
        if !reposts.is_empty() {
            out.text = TextOutput::Blocks(reposts);
        }
        if let (Some(cursor), Some(r)) = (str_at(&value, &["cursor"]), doc.fetch_ref.as_ref()) {
            if let Some(actor_id) = r.external_id.clone() {
                let next = FetchRef {
                    kind: r.kind,
                    external_id: Some(actor_id),
                    url: None,
                    hint: Some(format!("cursor:{cursor}")),
                };
                let mut follow = FollowUp::same_entity("bluesky", next, PRIORITY_PAGE);
                follow.only_if_new = true;
                out.follow.push(follow);
            }
        }
        Ok(out)
    }

    fn parse_post(doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
        let value = doc.json()?;
        let text = str_at(&value, &["text"])
            .ok_or_else(|| ParseError::Malformed("post without text".to_owned()))?;
        let handle = str_at(&value, &["author", "handle"]).unwrap_or("unknown");
        let lang = arr_at(&value, "langs")
            .first()
            .and_then(Value::as_str)
            .map(|l| l.chars().take(2).collect::<String>().to_lowercase());
        Ok(ParsedRecords {
            text: TextOutput::Blocks(vec![TextBlock::new(BlockKind::Paragraph, text)]),
            doc_meta: DocMeta {
                title: Some(format!("Post by @{handle}")),
                published_at: str_at(&value, &["createdAt"]).and_then(parse_time),
                lang,
                canonical_url: None,
            },
            ..ParsedRecords::default()
        })
    }
}

impl Connector for Bluesky {
    fn name(&self) -> &'static str {
        "bluesky"
    }

    fn api_surface(&self) -> &'static [ApiEndpoint] {
        SURFACE
    }

    fn applies_to(&self, kind: EntityKind) -> bool {
        matches!(
            kind,
            EntityKind::Band
                | EntityKind::Person
                | EntityKind::Label
                | EntityKind::Festival
                | EntityKind::Org
        )
    }

    fn backfill(&self) -> Backfill {
        Backfill::WithExternalId("bluesky")
    }

    fn primary_domain(&self) -> Option<&'static str> {
        Some("bsky.app")
    }

    fn interval_multiplier(&self, tier: Option<i16>) -> Option<f64> {
        Some(if tier.is_some_and(|t| t >= 3) {
            1.0
        } else {
            3.0
        })
    }

    fn interval_cap_days(&self, tier: Option<i16>) -> Option<f64> {
        // A statement or disavowal by a flagged entity should be seen
        // within a week (ADR I-15).
        tier.is_some_and(|t| t >= 1).then_some(7.0)
    }

    fn plan(&self, r: &FetchRef, known: &KnownIds) -> Result<Vec<FetchRequest>> {
        let Some(actor) = r.external_id.as_deref().or_else(|| known.first("bluesky")) else {
            return Ok(Vec::new());
        };
        if !is_actor(actor) {
            return Err(Error::invalid(format!("bluesky actor {actor:?}")));
        }
        let mut params = vec![
            ("actor", actor),
            ("limit", "50"),
            ("filter", "posts_no_replies"),
        ];
        if let Some(cursor) = r.hint.as_deref().and_then(|h| h.strip_prefix("cursor:")) {
            params.push(("cursor", cursor));
        }
        // A feed page changes with every post: no validators, always read.
        Ok(vec![FetchRequest::json(url_with(FEED, &params)?)
            .tag("feed")
            .index()])
    }

    fn parse(&self, doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
        if doc.tag_is("post") {
            Self::parse_post(doc)
        } else {
            self.parse_feed(doc)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::generic_html::test_doc;

    fn connector() -> Bluesky {
        Bluesky::new(TermSet::builtin())
    }

    #[test]
    fn urls_and_actors() {
        assert_eq!(
            post_url("at://did:plc:abc123/app.bsky.feed.post/3kxyz").as_deref(),
            Some("https://bsky.app/profile/did:plc:abc123/post/3kxyz")
        );
        assert_eq!(
            post_url("at://did:plc:abc123/app.bsky.feed.like/3kxyz"),
            None
        );
        assert!(is_actor("example.bsky.social"));
        assert!(is_actor("did:plc:abc123"));
        assert!(!is_actor("no spaces.allowed"));
        assert!(!is_actor("plainword"));
    }

    #[test]
    fn feed_is_carved_into_posts() {
        let long = "x".repeat(90);
        let body = serde_json::json!({
            "cursor": "2026-01-01T00:00:00Z",
            "feed": [
                {"post": {"uri": "at://did:plc:abc/app.bsky.feed.post/1", "cid": "c1", "author": {"did": "did:plc:abc", "handle": "example.bsky.social"},
                          "record": {"text": long, "createdAt": "2026-01-02T10:00:00Z", "langs": ["en"]}}},
                {"post": {"uri": "at://did:plc:abc/app.bsky.feed.post/2", "author": {"did": "did:plc:abc", "handle": "example.bsky.social"},
                          "record": {"text": "short", "createdAt": "2026-01-02T11:00:00Z"}}},
                {"post": {"uri": "at://did:plc:other/app.bsky.feed.post/3", "author": {"did": "did:plc:other", "handle": "other.example"},
                          "record": {"text": "also short", "createdAt": "2026-01-02T12:00:00Z"}},
                 "reason": {"$type": "app.bsky.feed.defs#reasonRepost"}}
            ]
        });
        let mut doc = test_doc(
            "https://public.api.bsky.app/xrpc/app.bsky.feed.getAuthorFeed?actor=x",
            "application/json",
            body.to_string().as_bytes(),
            Some("feed"),
        );
        doc.fetch_ref = Some(FetchRef {
            kind: EntityKind::Band,
            external_id: Some("example.bsky.social".into()),
            url: None,
            hint: None,
        });
        let recs = connector().parse(&doc).unwrap();
        assert_eq!(recs.sub_docs.len(), 1);
        assert_eq!(
            recs.sub_docs[0].url,
            "https://bsky.app/profile/did:plc:abc/post/1"
        );
        assert!(recs.sub_docs[0].published_at.is_some());
        assert_eq!(recs.self_ids, vec![ExtRef::new("bluesky", "did:plc:abc")]);
        assert!(recs.text.is_empty());
        assert_eq!(recs.follow.len(), 1);
        assert!(recs.follow[0].only_if_new);
        assert_eq!(
            recs.follow[0].fetch_ref.hint.as_deref(),
            Some("cursor:2026-01-01T00:00:00Z")
        );

        let post = test_doc(
            &recs.sub_docs[0].url,
            "application/json",
            &recs.sub_docs[0].body,
            Some("post"),
        );
        let parsed = connector().parse(&post).unwrap();
        assert_eq!(
            parsed.doc_meta.title.as_deref(),
            Some("Post by @example.bsky.social")
        );
        assert_eq!(parsed.doc_meta.lang.as_deref(), Some("en"));
        assert_eq!(parsed.text.len(), 1);
    }

    #[test]
    fn plan_and_drift() {
        let c = connector();
        let r = FetchRef {
            kind: EntityKind::Band,
            external_id: Some("example.bsky.social".into()),
            url: None,
            hint: Some("cursor:abc".into()),
        };
        let reqs = c.plan(&r, &KnownIds::default()).unwrap();
        assert!(reqs[0].url.as_str().ends_with("&cursor=abc"));
        assert!(!reqs[0].conditional);
        let bad = test_doc(
            "https://public.api.bsky.app/xrpc/x",
            "application/json",
            b"{}",
            Some("feed"),
        );
        assert!(matches!(c.parse(&bad), Err(ParseError::Drift(_))));
    }
}
