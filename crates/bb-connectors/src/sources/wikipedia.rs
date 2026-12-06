//! Wikipedia (`sources/wikipedia.md`): article text through the REST API
//! (Parsoid HTML), found through the entity's Wikidata sitelinks.
//!
//! A fetch for an entity first asks Wikidata for the sitelinks (an index
//! request, re-read every time); each language edition then becomes its own
//! reference `lang:Title`, fetched with a conditional request so that an
//! unchanged revision costs one 304.
//!
//! Options: `languages` — editions always fetched (default `en`, `de`).
//! Entities published at tier 2 or above get every edition.
//
// DEVIATION: the doc stores the revision permalink (`?oldid=`) as
// `source_doc.url`. The revision is not known when the request is planned
// (`plan` is pure), so the article URL is stored; the revision is in the
// snapshot itself (`<html about=…/revision/N>`) and in the sidecar's ETag.

use bb_core::config::ConnectorConfig;
use bb_core::enums::EntityKind;
use bb_core::text::{BlockKind, TextBlock};
use bb_core::{Error, Result};
use scraper::ElementRef;
use serde_json::Value;

use crate::connector::{
    ApiEndpoint, Backfill, Connector, DocMeta, FetchRef, FetchRequest, FollowUp, KnownIds,
    ParseError, ParsedRecords, RawDoc, TextOutput,
};
use crate::html;
use crate::sources::wikidata::is_qid;
use crate::sources::{drift, url, url_with};
use crate::terms::TermSet;

const SURFACE: &[ApiEndpoint] = &[
    ApiEndpoint::api(".wikipedia.org", "/api/rest_v1/"),
    ApiEndpoint::api("www.wikidata.org", "/w/api.php"),
];
/// Priority of edition fetches.
const PRIORITY_EDITION: i16 = 30;
/// Priority of references cited next to a lexicon hit.
const PRIORITY_REFERENCE: i16 = 60;
/// References followed per article.
const MAX_REFERENCES: usize = 30;
/// Sections that hold no prose about the subject.
const SKIP_SECTIONS: &[&str] = &[
    "references",
    "external links",
    "see also",
    "notes",
    "further reading",
    "bibliography",
    "einzelnachweise",
    "weblinks",
    "siehe auch",
    "literatur",
    "anmerkungen",
];

/// The Wikipedia connector.
#[derive(Debug, Clone)]
pub struct Wikipedia {
    languages: Vec<String>,
    terms: TermSet,
}

impl Wikipedia {
    /// Builds the connector from its options.
    #[must_use]
    pub fn new(cfg: &ConnectorConfig, terms: TermSet) -> Self {
        let mut languages = cfg.list_opt("languages");
        if languages.is_empty() {
            languages = vec!["en".to_owned(), "de".to_owned()];
        }
        Self { languages, terms }
    }
}

/// Splits a `lang:Title` reference.
#[must_use]
pub fn split_ref(external_id: &str) -> Option<(&str, &str)> {
    let (lang, title) = external_id.split_once(':')?;
    let lang_ok =
        (2..=12).contains(&lang.len()) && lang.chars().all(|c| c.is_ascii_lowercase() || c == '-');
    (lang_ok && !title.trim().is_empty()).then_some((lang, title))
}

/// The language of a sitelink key (`dewiki` → `de`); `None` for sister
/// projects (`commonswiki`, `dewikiquote`, …).
#[must_use]
pub fn sitelink_lang(key: &str) -> Option<String> {
    let lang = key.strip_suffix("wiki")?;
    if lang.is_empty()
        || matches!(
            lang,
            "commons" | "species" | "meta" | "mediawiki" | "wikidata" | "sources" | "simple"
        )
    {
        return None;
    }
    Some(lang.replace('_', "-"))
}

fn has_class(el: ElementRef<'_>, needle: &str) -> bool {
    el.value()
        .attr("class")
        .is_some_and(|c| c.split_whitespace().any(|x| x == needle))
}

/// Whether an element sits inside something that is not article prose.
fn in_furniture(el: ElementRef<'_>) -> bool {
    el.ancestors().filter_map(ElementRef::wrap).any(|a| {
        let name = a.value().name();
        name == "table"
            || name == "figure"
            || name == "style"
            || [
                "navbox",
                "infobox",
                "reflist",
                "mw-references-wrap",
                "hatnote",
                "thumb",
                "metadata",
                "noprint",
            ]
            .iter()
            .any(|c| has_class(a, c))
    })
}

fn is_reference_sup(el: ElementRef<'_>) -> bool {
    el.value().name() == "sup" && (has_class(el, "mw-ref") || has_class(el, "reference"))
}

/// Text of a block element without the `[1]` reference markers.
fn prose_text(el: ElementRef<'_>) -> String {
    let mut out = String::new();
    for node in el.descendants() {
        let Some(text) = node.value().as_text() else {
            continue;
        };
        let in_marker = node
            .ancestors()
            .take_while(|a| a.id() != el.id())
            .filter_map(ElementRef::wrap)
            .any(is_reference_sup);
        if !in_marker {
            out.push_str(text);
        }
    }
    bb_core::text::squash_whitespace(&out).trim().to_owned()
}

/// IDs of the notes cited inside an element (`#cite_note-…`).
fn cited_notes(el: ElementRef<'_>, anchors: &scraper::Selector) -> Vec<String> {
    el.select(anchors)
        .filter_map(|a| a.value().attr("href"))
        .filter_map(|h| h.split_once('#').map(|(_, frag)| frag))
        .filter(|frag| frag.starts_with("cite_note"))
        .map(str::to_owned)
        .collect()
}

impl Wikipedia {
    fn parse_sitelinks(doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
        let value = doc.json()?;
        let entities = value
            .get("entities")
            .and_then(Value::as_object)
            .ok_or_else(|| drift("sitelinks: no `entities` object"))?;
        let kind = doc.fetch_ref.as_ref().map_or(EntityKind::Band, |r| r.kind);
        let mut out = ParsedRecords::default();
        for entity in entities.values() {
            let Some(links) = entity.get("sitelinks").and_then(Value::as_object) else {
                continue;
            };
            for (key, link) in links {
                let (Some(lang), Some(title)) = (
                    sitelink_lang(key),
                    link.get("title").and_then(Value::as_str),
                ) else {
                    continue;
                };
                let fetch_ref = FetchRef {
                    kind,
                    external_id: Some(format!("{lang}:{title}")),
                    url: None,
                    hint: None,
                };
                out.follow.push(FollowUp::same_entity(
                    "wikipedia",
                    fetch_ref,
                    PRIORITY_EDITION,
                ));
            }
        }
        Ok(out)
    }

    fn parse_page(&self, doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
        let text = doc.text();
        let page = html::parse(&text);
        let mut out = ParsedRecords::default();
        let lang = doc
            .fetch_ref
            .as_ref()
            .and_then(|r| r.external_id.as_deref())
            .and_then(split_ref)
            .map(|(l, _)| l.to_owned());
        out.doc_meta = DocMeta {
            title: html::first_text(&page, "title")?,
            published_at: None,
            lang,
            canonical_url: None,
        };

        // Disambiguation pages list other subjects; they say nothing about
        // this one.
        let disambig = html::sel("meta[property=\"mw:PageProp/disambiguation\"], link[rel=\"mw:PageProp/disambiguation\"]")?;
        if page.select(&disambig).next().is_some() {
            return Ok(out);
        }
        let body_sel = html::sel("body")?;
        if page.select(&body_sel).next().is_none() {
            return Err(drift("article without <body>"));
        }

        let blocks_sel = html::sel("h2, h3, h4, p, li, blockquote")?;
        let anchors = html::sel("a[href]")?;
        let mut blocks: Vec<TextBlock> = Vec::new();
        let mut skipping = false;
        let mut section_hit = false;
        let mut wanted_notes: Vec<String> = Vec::new();
        for el in page.select(&blocks_sel) {
            if in_furniture(el) {
                continue;
            }
            let name = el.value().name();
            let content = prose_text(el);
            if content.is_empty() {
                continue;
            }
            match name {
                "h2" | "h3" | "h4" => {
                    let level: u8 = match name {
                        "h2" => 2,
                        "h3" => 3,
                        _ => 4,
                    };
                    if level == 2 {
                        skipping = SKIP_SECTIONS.contains(&content.to_lowercase().as_str());
                        section_hit = false;
                    }
                    if !skipping {
                        section_hit = section_hit || self.terms.hits(&content);
                        blocks.push(TextBlock::heading(level, content));
                    }
                }
                _ if skipping => {}
                // A list item inside a blockquote, or a paragraph inside a
                // list item, would be emitted twice; keep the outer one.
                _ if el
                    .ancestors()
                    .filter_map(ElementRef::wrap)
                    .any(|a| matches!(a.value().name(), "li" | "blockquote")) => {}
                _ => {
                    if section_hit || self.terms.hits(&content) {
                        for note in cited_notes(el, &anchors) {
                            if !wanted_notes.contains(&note) {
                                wanted_notes.push(note);
                            }
                        }
                    }
                    let kind = match name {
                        "li" => BlockKind::ListItem,
                        "blockquote" => BlockKind::Quote,
                        _ => BlockKind::Paragraph,
                    };
                    blocks.push(TextBlock::new(kind, content));
                }
            }
        }
        if blocks.iter().all(|b| b.kind == BlockKind::Heading) {
            // Redirect stubs and empty pages.
            return Ok(out);
        }

        // Sources cited next to a lexicon hit are fetched as documents that
        // mention the entity; Wikipedia itself is never the evidence (G-4).
        if !wanted_notes.is_empty() {
            let notes_sel = html::sel("li[id]")?;
            let ext_sel = html::sel("a[rel~=\"mw:ExtLink\"], a.external")?;
            let kind = doc.fetch_ref.as_ref().map_or(EntityKind::Band, |r| r.kind);
            let mut seen: Vec<String> = Vec::new();
            'notes: for li in page.select(&notes_sel) {
                if !li
                    .value()
                    .attr("id")
                    .is_some_and(|id| wanted_notes.iter().any(|n| n == id))
                {
                    continue;
                }
                for a in li.select(&ext_sel) {
                    let Some(abs) = a
                        .value()
                        .attr("href")
                        .and_then(|h| html::absolute(&doc.url, h))
                    else {
                        continue;
                    };
                    let Ok(target) = crate::fetch::canon::canonicalize(&abs) else {
                        continue;
                    };
                    if crate::fetch::canon::is_excluded(&target)
                        || seen.iter().any(|s| s == target.as_str())
                    {
                        continue;
                    }
                    seen.push(target.as_str().to_owned());
                    let fetch_ref = FetchRef {
                        kind,
                        external_id: None,
                        url: Some(target),
                        hint: Some("wikipedia_reference".to_owned()),
                    };
                    out.follow.push(FollowUp::same_entity(
                        "generic_html",
                        fetch_ref,
                        PRIORITY_REFERENCE,
                    ));
                    if seen.len() >= MAX_REFERENCES {
                        break 'notes;
                    }
                }
            }
        }
        out.text = TextOutput::Blocks(blocks);
        Ok(out)
    }
}

impl Connector for Wikipedia {
    fn name(&self) -> &'static str {
        "wikipedia"
    }

    fn api_surface(&self) -> &'static [ApiEndpoint] {
        SURFACE
    }

    fn applies_to(&self, kind: EntityKind) -> bool {
        kind != EntityKind::Release
    }

    fn backfill(&self) -> Backfill {
        Backfill::WithExternalId("wikidata")
    }

    fn primary_domain(&self) -> Option<&'static str> {
        Some("wikipedia.org")
    }

    fn accept_ref(&self, r: &FetchRef, tier: Option<i16>) -> bool {
        match r.external_id.as_deref().and_then(split_ref) {
            Some((lang, _)) => {
                self.languages.iter().any(|l| l == lang) || tier.is_some_and(|t| t >= 2)
            }
            None => true,
        }
    }

    fn plan(&self, r: &FetchRef, known: &KnownIds) -> Result<Vec<FetchRequest>> {
        if let Some(ext) = r.external_id.as_deref() {
            let (lang, title) = split_ref(ext).ok_or_else(|| {
                Error::invalid(format!("wikipedia reference {ext:?} is not lang:Title"))
            })?;
            let title = title.trim().replace(' ', "_");
            // The title is one path segment: a slash in it must be encoded.
            let mut u = url(&format!(
                "https://{lang}.wikipedia.org/api/rest_v1/page/html/"
            ))?;
            u.path_segments_mut()
                .map_err(|()| Error::invalid("wikipedia url cannot be a base"))?
                .pop_if_empty()
                .push(&title);
            let mut article = url(&format!("https://{lang}.wikipedia.org/wiki/"))?;
            article
                .path_segments_mut()
                .map_err(|()| Error::invalid("wikipedia url cannot be a base"))?
                .pop_if_empty()
                .push(&title);
            return Ok(vec![FetchRequest::new(u)
                .tag("page")
                .store_as(article.as_str(), article.as_str())]);
        }
        let Some(qid) = known.first("wikidata").filter(|q| is_qid(q)) else {
            // No Wikidata item, no safe way to find the right article.
            return Ok(Vec::new());
        };
        let u = url_with(
            "https://www.wikidata.org/w/api.php",
            &[
                ("action", "wbgetentities"),
                ("ids", qid),
                ("props", "sitelinks"),
                ("format", "json"),
            ],
        )?;
        Ok(vec![FetchRequest::json(u)
            .tag("sitelinks")
            .supplement()
            .index()])
    }

    fn parse(&self, doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
        if doc.tag_is("sitelinks") {
            Self::parse_sitelinks(doc)
        } else {
            self.parse_page(doc)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::generic_html::test_doc;

    fn connector() -> Wikipedia {
        Wikipedia::new(&ConnectorConfig::default(), TermSet::builtin())
    }

    fn page_ref(ext: &str) -> FetchRef {
        FetchRef {
            kind: EntityKind::Band,
            external_id: Some(ext.to_owned()),
            url: None,
            hint: None,
        }
    }

    #[test]
    fn refs_and_sitelinks() {
        assert_eq!(
            split_ref("de:Beispiel (Band)"),
            Some(("de", "Beispiel (Band)"))
        );
        assert_eq!(split_ref("Q123"), None);
        assert_eq!(sitelink_lang("dewiki").as_deref(), Some("de"));
        assert_eq!(
            sitelink_lang("zh_min_nanwiki").as_deref(),
            Some("zh-min-nan")
        );
        assert_eq!(sitelink_lang("commonswiki"), None);
        assert_eq!(sitelink_lang("dewikiquote"), None);
    }

    #[test]
    fn plan_encodes_titles() {
        let reqs = connector()
            .plan(&page_ref("en:AC/DC"), &KnownIds::default())
            .unwrap();
        assert_eq!(
            reqs[0].url.as_str(),
            "https://en.wikipedia.org/api/rest_v1/page/html/AC%2FDC"
        );
        assert_eq!(
            reqs[0].store_canonical.as_deref(),
            Some("https://en.wikipedia.org/wiki/AC%2FDC")
        );
        let bare = FetchRef {
            kind: EntityKind::Band,
            external_id: None,
            url: None,
            hint: None,
        };
        assert!(connector()
            .plan(&bare, &KnownIds::default())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn language_filter() {
        let c = connector();
        assert!(c.accept_ref(&page_ref("de:X"), None));
        assert!(!c.accept_ref(&page_ref("pl:X"), Some(1)));
        assert!(c.accept_ref(&page_ref("pl:X"), Some(3)));
    }

    #[test]
    fn sitelinks_become_follow_ups() {
        let body = br#"{"entities":{"Q1":{"sitelinks":{"enwiki":{"title":"Example Band"},"commonswiki":{"title":"Category:Example"}}}}}"#;
        let doc = test_doc(
            "https://www.wikidata.org/w/api.php",
            "application/json",
            body,
            Some("sitelinks"),
        );
        let recs = connector().parse(&doc).unwrap();
        assert_eq!(recs.follow.len(), 1);
        assert_eq!(
            recs.follow[0].fetch_ref.external_id.as_deref(),
            Some("en:Example Band")
        );
        assert!(recs.follow[0].same_entity);
    }

    #[test]
    fn article_blocks_and_references() {
        let body = br#"<html><head><title>Example Band</title></head><body>
            <section><p>Example Band is a band.<sup class="mw-ref reference"><a href="./Example_Band#cite_note-1">[1]</a></sup></p></section>
            <section><h2>Controversy</h2>
              <p>The band was accused of neo-nazi ties.<sup class="mw-ref reference"><a href="./Example_Band#cite_note-2">[2]</a></sup></p>
              <table class="infobox"><tr><td><p>Infobox text</p></td></tr></table>
            </section>
            <section><h2>References</h2><ol class="mw-references references">
              <li id="cite_note-1"><span class="mw-reference-text"><a rel="mw:ExtLink" href="https://example.org/one">One</a></span></li>
              <li id="cite_note-2"><span class="mw-reference-text"><a rel="mw:ExtLink nofollow" href="https://example.org/two">Two</a></span></li>
            </ol></section></body></html>"#;
        let mut doc = test_doc(
            "https://en.wikipedia.org/wiki/Example_Band",
            "text/html",
            body,
            Some("page"),
        );
        doc.fetch_ref = Some(page_ref("en:Example Band"));
        let recs = connector().parse(&doc).unwrap();
        let TextOutput::Blocks(blocks) = &recs.text else {
            panic!("expected blocks");
        };
        let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "Example Band is a band.",
                "Controversy",
                "The band was accused of neo-nazi ties."
            ]
        );
        assert_eq!(recs.doc_meta.lang.as_deref(), Some("en"));
        assert_eq!(recs.follow.len(), 1);
        assert_eq!(
            recs.follow[0].fetch_ref.url.as_ref().map(url::Url::as_str),
            Some("https://example.org/two")
        );
        assert_eq!(recs.follow[0].connector, "generic_html");
    }

    #[test]
    fn disambiguation_is_empty() {
        let body = br#"<html><head><title>X</title><meta property="mw:PageProp/disambiguation" content=""></head><body><p>X may refer to:</p></body></html>"#;
        let doc = test_doc(
            "https://en.wikipedia.org/wiki/X",
            "text/html",
            body,
            Some("page"),
        );
        assert!(connector().parse(&doc).unwrap().text.is_empty());
    }
}
