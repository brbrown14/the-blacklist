//! Bandcamp (`sources/bandcamp.md`): the artist's or label's own page — a
//! primary source for self-description. Fetched on the `robots` basis; only
//! the profile page, never the shop or the player.
//!
//! External ID (source `bandcamp`): the subdomain (`example` for
//! `example.bandcamp.com`). Pages on custom domains arrive as URL
//! references.

use bb_core::enums::EntityKind;
use bb_core::text::{BlockKind, TextBlock};
use bb_core::{Error, Result};
use serde_json::Value;

use crate::connector::{
    Backfill, Connector, EntityRecord, ExtRef, FetchRef, FetchRequest, KnownIds, ParseError,
    ParsedRecords, RawDoc, TextOutput,
};
use crate::html;
use crate::sources::{drift, str_at, url};

/// The Bandcamp connector.
#[derive(Debug, Clone, Copy, Default)]
pub struct Bandcamp;

/// Whether a string is a usable Bandcamp subdomain.
#[must_use]
pub fn is_subdomain(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !s.starts_with('-')
}

/// The subdomain of a `*.bandcamp.com` URL.
#[must_use]
pub fn subdomain_of(page_url: &str) -> Option<String> {
    let u = url::Url::parse(page_url).ok()?;
    let sub = u.host_str()?.strip_suffix(".bandcamp.com")?;
    is_subdomain(sub).then(|| sub.to_owned())
}

impl Connector for Bandcamp {
    fn name(&self) -> &'static str {
        "bandcamp"
    }

    fn applies_to(&self, kind: EntityKind) -> bool {
        matches!(kind, EntityKind::Band | EntityKind::Label)
    }

    fn backfill(&self) -> Backfill {
        Backfill::WithExternalId("bandcamp")
    }

    fn primary_domain(&self) -> Option<&'static str> {
        Some("bandcamp.com")
    }

    fn interval_multiplier(&self, _tier: Option<i16>) -> Option<f64> {
        Some(2.0)
    }

    fn plan(&self, r: &FetchRef, known: &KnownIds) -> Result<Vec<FetchRequest>> {
        if let Some(u) = &r.url {
            return Ok(vec![FetchRequest::new(u.clone()).tag("profile")]);
        }
        let Some(sub) = r.external_id.as_deref().or_else(|| known.first("bandcamp")) else {
            return Ok(Vec::new());
        };
        if !is_subdomain(sub) {
            return Err(Error::invalid(format!("bandcamp subdomain {sub:?}")));
        }
        Ok(vec![FetchRequest::new(url(&format!(
            "https://{sub}.bandcamp.com/"
        ))?)
        .tag("profile")])
    }

    fn parse(&self, doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
        let text = doc.text();
        let page = html::parse(&text);
        let ld = html::json_ld(&page)?;
        // The profile is the `publisher` / `byArtist` of the featured album,
        // or a MusicGroup object of its own, depending on the page.
        let group = ld
            .iter()
            .find(|o| html::ld_is(o, "MusicGroup"))
            .or_else(|| {
                ld.iter().find_map(|o| {
                    o.get("publisher")
                        .or_else(|| o.get("byArtist"))
                        .filter(|p| html::ld_is(p, "MusicGroup"))
                })
            });
        let name = group
            .and_then(|g| str_at(g, &["name"]).map(str::to_owned))
            .or(html::meta(&page, "og:site_name")?)
            .or(html::first_text(&page, "#band-name-location .title")?)
            .ok_or_else(|| drift("bandcamp page without a band name"))?;
        let mut out = ParsedRecords::default();
        let mut blocks = vec![TextBlock::heading(1, name.clone())];
        let bio = group
            .and_then(|g| str_at(g, &["description"]).map(str::to_owned))
            .or(html::first_text(&page, "#bio-text")?)
            .or(html::first_text(&page, ".signed-out-artists-bio-text")?);
        if let Some(bio) = bio {
            blocks.push(TextBlock::new(BlockKind::Paragraph, bio));
        }
        let location = group
            .and_then(|g| g.get("foundingLocation"))
            .and_then(|l| l.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or(html::first_text(&page, "#band-name-location .location")?);
        if let Some(location) = location.filter(|l| !l.trim().is_empty()) {
            blocks.push(TextBlock::field("Location", &location));
        }
        // Album and track descriptions on the landing page are the band's
        // own words too.
        for obj in ld
            .iter()
            .filter(|o| html::ld_is(o, "MusicAlbum") || html::ld_is(o, "MusicRecording"))
        {
            if let (Some(title), Some(desc)) =
                (str_at(obj, &["name"]), str_at(obj, &["description"]))
            {
                blocks.push(TextBlock::heading(2, title));
                blocks.push(TextBlock::new(BlockKind::Paragraph, desc));
            }
        }
        if let Some(sub) = subdomain_of(&doc.url) {
            let ext = ExtRef::new("bandcamp", sub);
            let kind = doc.fetch_ref.as_ref().map_or(EntityKind::Band, |r| r.kind);
            let kind = if kind == EntityKind::Label {
                EntityKind::Label
            } else {
                EntityKind::Band
            };
            let mut rec = EntityRecord::new(ext.clone(), kind, name.clone());
            rec.url = Some(doc.url.clone());
            out.entities.push(rec);
            out.about.push(ext);
        }
        out.doc_meta.title = Some(name);
        out.doc_meta.lang = html::first_attr(&page, "html", "lang")?
            .map(|l| l.chars().take(2).collect::<String>().to_lowercase())
            .filter(|l| l.len() == 2);
        out.text = TextOutput::Blocks(blocks);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::generic_html::test_doc;

    #[test]
    fn profile_from_json_ld() {
        let body = br#"<html lang="en"><head><script type="application/ld+json">
            {"@type":"MusicAlbum","name":"Demo","description":"Recorded in a cellar.","publisher":{"@type":"MusicGroup","name":"Example","description":"We are Example.","foundingLocation":{"name":"Oslo, Norway"}}}
            </script></head><body></body></html>"#;
        let doc = test_doc(
            "https://example.bandcamp.com/",
            "text/html",
            body,
            Some("profile"),
        );
        let recs = Bandcamp.parse(&doc).unwrap();
        assert_eq!(recs.entities[0].ext, ExtRef::new("bandcamp", "example"));
        let TextOutput::Blocks(blocks) = &recs.text else {
            panic!("expected blocks");
        };
        let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "Example",
                "We are Example.",
                "Location: Oslo, Norway",
                "Demo",
                "Recorded in a cellar."
            ]
        );
    }

    #[test]
    fn fallback_and_drift() {
        let body = br#"<html><head><meta property="og:site_name" content="Example"></head><body><div id="bio-text">Bio here</div></body></html>"#;
        let doc = test_doc(
            "https://music.example.org/",
            "text/html",
            body,
            Some("profile"),
        );
        let recs = Bandcamp.parse(&doc).unwrap();
        // A custom domain gives no subdomain, so no entity record.
        assert!(recs.entities.is_empty());
        assert_eq!(recs.text.len(), 2);
        let empty = test_doc(
            "https://example.bandcamp.com/",
            "text/html",
            b"<html><body></body></html>",
            None,
        );
        assert!(matches!(Bandcamp.parse(&empty), Err(ParseError::Drift(_))));
    }

    #[test]
    fn plans() {
        let r = FetchRef {
            kind: EntityKind::Band,
            external_id: Some("example".into()),
            url: None,
            hint: None,
        };
        assert_eq!(
            Bandcamp.plan(&r, &KnownIds::default()).unwrap()[0]
                .url
                .as_str(),
            "https://example.bandcamp.com/"
        );
        let bad = FetchRef {
            kind: EntityKind::Band,
            external_id: Some("a.b/c".into()),
            url: None,
            hint: None,
        };
        assert!(Bandcamp.plan(&bad, &KnownIds::default()).is_err());
        assert_eq!(
            subdomain_of("https://example.bandcamp.com/album/x").as_deref(),
            Some("example")
        );
        assert_eq!(subdomain_of("https://bandcamp.com/"), None);
    }
}
