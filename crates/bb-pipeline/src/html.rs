//! Main-content extraction for `RawHtml` blocks (generic web pages).
//!
//! Readability first; when its result is too small, the largest
//! `article` / `main` / `[role=main]` element; when there is none, the body.
//! The chosen subtree is walked into typed blocks; navigation, forms and
//! scripts are skipped.

use bb_core::text::{BlockKind, Link, TextBlock};
use scraper::{ElementRef, Html, Selector};

/// Minimum extracted characters for an extraction to be accepted.
pub const MIN_EXTRACT_CHARS: usize = 200;

/// Readability's result must hold at least this share of the page text.
const MIN_READABILITY_SHARE_PERCENT: usize = 25;

const SKIP: &[&str] = &[
    "script", "style", "noscript", "template", "nav", "header", "footer", "aside", "form",
    "iframe", "svg", "button", "select", "input", "textarea", "head", "object", "embed", "canvas",
    "dialog", "menu",
];

const BLOCK: &[&str] = &[
    "div", "section", "article", "main", "body", "html", "ul", "ol", "dl", "figure", "details",
    "summary", "address", "center", "tbody", "thead", "tr", "td", "th", "hgroup", "fieldset",
];

#[derive(Default)]
struct Walker {
    blocks: Vec<TextBlock>,
    cur: String,
    links: Vec<Link>,
}

fn offset(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl Walker {
    fn flush(&mut self, kind: BlockKind) {
        let text = std::mem::take(&mut self.cur);
        let links = std::mem::take(&mut self.links);
        if text.trim().is_empty() {
            return;
        }
        let mut block = TextBlock::new(kind, text);
        block.links = links;
        self.blocks.push(block);
    }

    /// Appends the inline content of `el` to the current text.
    fn inline(&mut self, el: ElementRef<'_>, skip_lists: bool) {
        for child in el.children() {
            if let Some(t) = child.value().as_text() {
                self.cur.push_str(t);
                continue;
            }
            let Some(ce) = ElementRef::wrap(child) else {
                continue;
            };
            let name = ce.value().name();
            if SKIP.contains(&name) || (skip_lists && (name == "ul" || name == "ol")) {
                continue;
            }
            if name == "br" {
                self.cur.push('\n');
                continue;
            }
            if name == "a" {
                let start = self.cur.len();
                self.inline(ce, skip_lists);
                let end = self.cur.len();
                if let Some(href) = ce.value().attr("href") {
                    if end > start && !href.starts_with('#') && !href.starts_with("javascript:") {
                        self.links.push(Link {
                            start: offset(start),
                            end: offset(end),
                            href: href.to_owned(),
                        });
                    }
                }
                continue;
            }
            self.inline(ce, skip_lists);
            if BLOCK.contains(&name) || name == "p" || name == "li" {
                self.cur.push(' ');
            }
        }
    }

    fn table(&mut self, el: ElementRef<'_>) {
        let (Ok(tr), Ok(cell)) = (Selector::parse("tr"), Selector::parse("th, td")) else {
            return;
        };
        let mut rows: Vec<Vec<String>> = Vec::new();
        for row in el.select(&tr) {
            let cells: Vec<String> = row
                .select(&cell)
                .map(|c| c.text().collect::<Vec<_>>().join(" ").trim().to_owned())
                .collect();
            if cells.iter().any(|c| !c.is_empty()) {
                rows.push(cells);
            }
        }
        if rows.is_empty() {
            return;
        }
        let text = rows
            .iter()
            .map(|r| r.join(" | "))
            .collect::<Vec<_>>()
            .join("\n");
        let mut block = TextBlock::new(BlockKind::Table, text);
        block.rows = Some(rows);
        self.blocks.push(block);
    }

    fn walk(&mut self, el: ElementRef<'_>) {
        for child in el.children() {
            if let Some(t) = child.value().as_text() {
                self.cur.push_str(t);
                continue;
            }
            let Some(ce) = ElementRef::wrap(child) else {
                continue;
            };
            let name = ce.value().name();
            if SKIP.contains(&name) {
                continue;
            }
            match name {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    self.flush(BlockKind::Paragraph);
                    self.inline(ce, false);
                    let text = std::mem::take(&mut self.cur);
                    self.links.clear();
                    if !text.trim().is_empty() {
                        let level = name.as_bytes().get(1).map_or(2, |b| b.saturating_sub(b'0'));
                        self.blocks
                            .push(TextBlock::heading(level.clamp(1, 6), text.trim()));
                    }
                }
                "p" | "pre" | "dt" | "dd" => {
                    self.flush(BlockKind::Paragraph);
                    self.inline(ce, false);
                    self.flush(BlockKind::Paragraph);
                }
                "li" => {
                    self.flush(BlockKind::Paragraph);
                    self.inline(ce, true);
                    self.flush(BlockKind::ListItem);
                    // Nested lists become their own items.
                    for nested in ce.children().filter_map(ElementRef::wrap) {
                        let n = nested.value().name();
                        if n == "ul" || n == "ol" {
                            self.walk(nested);
                            self.flush(BlockKind::Paragraph);
                        }
                    }
                }
                "blockquote" => {
                    self.flush(BlockKind::Paragraph);
                    self.inline(ce, false);
                    self.flush(BlockKind::Quote);
                }
                "figcaption" | "caption" => {
                    self.flush(BlockKind::Paragraph);
                    self.inline(ce, false);
                    self.flush(BlockKind::Caption);
                }
                "table" => {
                    self.flush(BlockKind::Paragraph);
                    self.table(ce);
                }
                "br" => self.cur.push('\n'),
                "a" => {
                    let start = self.cur.len();
                    self.inline(ce, false);
                    let end = self.cur.len();
                    if let Some(href) = ce.value().attr("href") {
                        if end > start && !href.starts_with('#') && !href.starts_with("javascript:")
                        {
                            self.links.push(Link {
                                start: offset(start),
                                end: offset(end),
                                href: href.to_owned(),
                            });
                        }
                    }
                }
                _ if BLOCK.contains(&name) => {
                    self.flush(BlockKind::Paragraph);
                    self.walk(ce);
                    self.flush(BlockKind::Paragraph);
                }
                _ => self.walk(ce),
            }
        }
    }
}

fn blocks_of(el: ElementRef<'_>) -> Vec<TextBlock> {
    let mut w = Walker::default();
    w.walk(el);
    w.flush(BlockKind::Paragraph);
    w.blocks
}

fn text_chars(blocks: &[TextBlock]) -> usize {
    blocks
        .iter()
        .map(|b| b.text.chars().filter(|c| !c.is_whitespace()).count())
        .sum()
}

/// Readability's main-content HTML, when it finds any.
fn readable_html(html: &str, url: &str) -> Option<String> {
    // UNVERIFIED: dom_smoothie 0.20 `Readability::new(html, Option<&str>, Option<Config>)` and
    // `parse() -> Result<Article>` with `Article::content` (HTML of the main content).
    let mut readability = dom_smoothie::Readability::new(html, Some(url), None).ok()?;
    let article = readability.parse().ok()?;
    let content = article.content.to_string();
    if content.trim().is_empty() {
        None
    } else {
        Some(content)
    }
}

/// Extracts the main content of an HTML page as typed blocks. Returns an
/// empty list when the page has no text.
#[must_use]
pub fn extract(html: &str, url: &str) -> Vec<TextBlock> {
    let doc = Html::parse_document(html);
    let all = blocks_of(doc.root_element());
    let all_chars = text_chars(&all);
    if all_chars == 0 {
        return Vec::new();
    }

    if let Some(content) = readable_html(html, url) {
        let fragment = Html::parse_fragment(&content);
        let blocks = blocks_of(fragment.root_element());
        let chars = text_chars(&blocks);
        if chars >= MIN_EXTRACT_CHARS && chars * 100 >= all_chars * MIN_READABILITY_SHARE_PERCENT {
            return blocks;
        }
    }

    if let Ok(sel) = Selector::parse("article, main, [role=main]") {
        let mut best: Option<(usize, Vec<TextBlock>)> = None;
        for el in doc.select(&sel) {
            let blocks = blocks_of(el);
            let chars = text_chars(&blocks);
            if best.as_ref().is_none_or(|(n, _)| chars > *n) {
                best = Some((chars, blocks));
            }
        }
        if let Some((chars, blocks)) = best {
            if chars >= MIN_EXTRACT_CHARS {
                return blocks;
            }
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_structure_and_skips_navigation() {
        let html = r#"<html><body><nav><a href="/x">Home</a></nav>
            <div><h2>History</h2><p>The band formed in <a href="https://example.org/oslo">Oslo</a>.</p>
            <ul><li>First item</li><li>Second item</li></ul>
            <blockquote>We never said that.</blockquote>
            <table><tr><th>Year</th><th>Title</th></tr><tr><td>1994</td><td>Debut</td></tr></table>
            <script>var x = 1;</script></div><footer>Imprint</footer></body></html>"#;
        let doc = Html::parse_document(html);
        let blocks = blocks_of(doc.root_element());
        let kinds: Vec<BlockKind> = blocks.iter().map(|b| b.kind).collect();
        assert_eq!(
            kinds,
            vec![
                BlockKind::Heading,
                BlockKind::Paragraph,
                BlockKind::ListItem,
                BlockKind::ListItem,
                BlockKind::Quote,
                BlockKind::Table
            ]
        );
        assert_eq!(blocks[0].heading_level, Some(2));
        let p = &blocks[1];
        assert_eq!(p.links.len(), 1);
        let l = &p.links[0];
        assert_eq!(&p.text[l.start as usize..l.end as usize], "Oslo");
        assert!(blocks.iter().all(|b| !b.text.contains("Home")
            && !b.text.contains("Imprint")
            && !b.text.contains("var x")));
        assert_eq!(blocks[5].rows.as_ref().map(Vec::len), Some(2));
    }
}
