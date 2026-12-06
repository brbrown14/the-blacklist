//! Generic page connector: fetches one URL on the `robots` basis and hands
//! the page (or PDF) on for main-content extraction. Used for news articles,
//! references found on Wikipedia, staff-submitted URLs and manual uploads.
//!
//! It knows nothing about any site's layout, so it produces no entity
//! records: only metadata and text.

use bb_core::enums::EntityKind;
use bb_core::{Error, Result};

use crate::connector::{
    Connector, DocRelation, FetchRef, FetchRequest, KnownIds, ParseError, ParsedRecords, RawDoc,
    TextOutput, ACCEPT_DOCUMENT,
};
use crate::html;

/// The generic page connector.
#[derive(Debug, Clone, Copy, Default)]
pub struct GenericHtml;

/// Whether a body looks like HTML.
#[must_use]
pub fn looks_like_html(doc: &RawDoc) -> bool {
    match doc.content_type.as_deref() {
        Some("text/html" | "application/xhtml+xml") => true,
        Some("text/plain" | "application/pdf" | "application/json") => false,
        _ => {
            let head =
                String::from_utf8_lossy(&doc.body[..doc.body.len().min(512)]).to_ascii_lowercase();
            head.contains("<html") || head.contains("<!doctype html")
        }
    }
}

/// Parses a page generically: metadata plus "extract the main content".
pub fn parse_page(doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
    let mut out = ParsedRecords::default();
    if doc.body.is_empty() {
        return Ok(out);
    }
    if doc.is_pdf() {
        out.text = TextOutput::MainContent;
        return Ok(out);
    }
    if looks_like_html(doc) {
        let text = doc.text();
        let page = html::parse(&text);
        out.doc_meta = html::doc_meta(&page, &doc.url)?;
        out.text = TextOutput::MainContent;
        return Ok(out);
    }
    if doc.content_type.as_deref() == Some("text/plain") {
        out.text = TextOutput::MainContent;
        return Ok(out);
    }
    Err(ParseError::Unsupported(format!(
        "content type {:?}",
        doc.content_type
    )))
}

impl Connector for GenericHtml {
    fn name(&self) -> &'static str {
        "generic_html"
    }

    fn applies_to(&self, _kind: EntityKind) -> bool {
        // Never chosen per entity: pages arrive as URL references.
        false
    }

    fn interval_multiplier(&self, _tier: Option<i16>) -> Option<f64> {
        None
    }

    fn doc_relation(&self) -> DocRelation {
        DocRelation::Mentions
    }

    fn plan(&self, r: &FetchRef, _known: &KnownIds) -> Result<Vec<FetchRequest>> {
        let url = r
            .url
            .clone()
            .ok_or_else(|| Error::invalid("generic_html needs a URL reference"))?;
        Ok(vec![FetchRequest::new(url).accept(ACCEPT_DOCUMENT)])
    }

    fn parse(&self, doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError> {
        parse_page(doc)
    }
}

#[cfg(test)]
pub(crate) fn test_doc(url: &str, content_type: &str, body: &[u8], tag: Option<&str>) -> RawDoc {
    RawDoc {
        doc_id: bb_core::ids::DocId::new(),
        url: url.to_owned(),
        url_canonical: url.to_owned(),
        content_type: Some(content_type.to_owned()),
        body: bytes::Bytes::copy_from_slice(body),
        fetched_at: time::OffsetDateTime::UNIX_EPOCH,
        role: crate::connector::RequestRole::Primary,
        tag: tag.map(str::to_owned),
        fetch_ref: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_page_gives_meta_and_main_content() {
        let body = br#"<html lang="en"><head><title>Report on a festival</title></head><body><article><p>Text</p></article></body></html>"#;
        let doc = test_doc("https://example.org/a", "text/html", body, None);
        let recs = GenericHtml.parse(&doc).unwrap();
        assert_eq!(recs.text, TextOutput::MainContent);
        assert_eq!(recs.doc_meta.title.as_deref(), Some("Report on a festival"));
        assert_eq!(recs.doc_meta.lang.as_deref(), Some("en"));
        assert_eq!(recs.record_count(), 0);
    }

    #[test]
    fn pdf_and_unknown() {
        let pdf = test_doc(
            "https://example.org/r.pdf",
            "application/pdf",
            b"%PDF-1.7 ...",
            None,
        );
        assert_eq!(
            GenericHtml.parse(&pdf).unwrap().text,
            TextOutput::MainContent
        );
        let json = test_doc("https://example.org/x", "application/json", b"{}", None);
        assert!(matches!(
            GenericHtml.parse(&json),
            Err(ParseError::Unsupported(_))
        ));
    }

    #[test]
    fn plan_needs_a_url() {
        let bare = FetchRef {
            kind: EntityKind::Band,
            external_id: None,
            url: None,
            hint: None,
        };
        assert!(GenericHtml.plan(&bare, &KnownIds::default()).is_err());
    }
}
