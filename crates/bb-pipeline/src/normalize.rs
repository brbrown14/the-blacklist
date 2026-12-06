//! Normalisation of the parsed-text artefact: text cleaning, main-content
//! extraction for `RawHtml` blocks, and boilerplate removal
//! (`docs/03-processing-rag-prep/normalization.md`).
//!
//! Cleaning is idempotent: cleaning cleaned text changes nothing. Every
//! step keeps a byte map from its input to its output so that link ranges
//! survive.

use std::collections::HashSet;
use std::sync::OnceLock;

use bb_core::text::{match_form, BlockKind, ParsedText, TextBlock};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

use crate::html;

/// A link inside a cleaned block (byte range of the cleaned text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanLink {
    /// Start byte.
    pub start: usize,
    /// End byte (exclusive).
    pub end: usize,
    /// Target as written in the source.
    pub href: String,
}

/// A block after cleaning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanBlock {
    /// Kind (never `RawHtml`).
    pub kind: BlockKind,
    /// Cleaned text (NFC, single spaces).
    pub text: String,
    /// Heading level for headings.
    pub heading_level: Option<u8>,
    /// Field label, song title of lyrics, table caption.
    pub label: Option<String>,
    /// Table rows.
    pub rows: Option<Vec<Vec<String>>>,
    /// Links inside `text`.
    pub links: Vec<CleanLink>,
    /// Came out of HTML extraction (boilerplate rules apply).
    pub from_html: bool,
}

/// A normalised document.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Normalized {
    /// Cleaned title.
    pub title: Option<String>,
    /// Blocks in document order.
    pub blocks: Vec<CleanBlock>,
    /// Characters of content text (headings excluded).
    pub chars: usize,
    /// Blocks dropped as boilerplate or duplicates.
    pub dropped: usize,
}

// ---------------------------------------------------------------------------
// Text cleaning
// ---------------------------------------------------------------------------

fn named_entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "laquo" => '«',
        "raquo" => '»',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "shy" => '\u{00AD}',
        _ => return None,
    })
}

/// Parses an entity at the start of `s` (which begins with `&`). Returns the
/// character and the byte length consumed.
fn entity_at(s: &str) -> Option<(char, usize)> {
    let semi = s.as_bytes().iter().take(12).position(|b| *b == b';')?;
    let body = s.get(1..semi)?;
    let c = if let Some(num) = body.strip_prefix('#') {
        let code = match num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => num.parse::<u32>().ok()?,
        };
        char::from_u32(code).filter(|c| *c != '\0')?
    } else {
        named_entity(body)?
    };
    Some((c, semi + 1))
}

fn pos(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// One pass of entity decoding. `None` when the text has no entity.
fn decode_once(src: &str) -> Option<(String, Vec<u32>)> {
    if !src.contains('&') {
        return None;
    }
    let mut out = String::with_capacity(src.len());
    let mut map = vec![0u32; src.len() + 1];
    let mut changed = false;
    let mut i = 0usize;
    while i < src.len() {
        let rest = &src[i..];
        if rest.starts_with('&') {
            if let Some((c, len)) = entity_at(rest) {
                for m in &mut map[i..i + len] {
                    *m = pos(out.len());
                }
                out.push(c);
                i += len;
                changed = true;
                continue;
            }
        }
        let Some(c) = rest.chars().next() else { break };
        for m in &mut map[i..i + c.len_utf8()] {
            *m = pos(out.len());
        }
        out.push(c);
        i += c.len_utf8();
    }
    map[src.len()] = pos(out.len());
    changed.then_some((out, map))
}

fn is_invisible(c: char) -> bool {
    (c.is_control() && !c.is_whitespace())
        || matches!(
            c,
            '\u{200B}'..='\u{200D}' | '\u{FEFF}' | '\u{00AD}' | '\u{2060}'
        )
}

/// Removes control and zero-width characters, collapses whitespace and
/// trims. With `keep_lines`, line breaks survive as `\n` and blank lines as
/// `\n\n`; otherwise every whitespace run becomes one space.
fn squash(src: &str, keep_lines: bool) -> (String, Vec<u32>) {
    let mut out = String::with_capacity(src.len());
    let mut map = vec![0u32; src.len() + 1];
    let mut pending_ws = false;
    let mut pending_newlines = 0u8;
    for (i, c) in src.char_indices() {
        let len = c.len_utf8();
        if is_invisible(c) {
            for m in &mut map[i..i + len] {
                *m = pos(out.len());
            }
            continue;
        }
        if c.is_whitespace() {
            pending_ws = true;
            if c == '\n' {
                pending_newlines = pending_newlines.saturating_add(1);
            }
            for m in &mut map[i..i + len] {
                *m = pos(out.len());
            }
            continue;
        }
        if pending_ws && !out.is_empty() {
            if keep_lines && pending_newlines >= 2 {
                out.push_str("\n\n");
            } else if keep_lines && pending_newlines == 1 {
                out.push('\n');
            } else {
                out.push(' ');
            }
        }
        pending_ws = false;
        pending_newlines = 0;
        for m in &mut map[i..i + len] {
            *m = pos(out.len());
        }
        out.push(c);
    }
    map[src.len()] = pos(out.len());
    (out, map)
}

/// NFC, one grapheme cluster at a time (so the byte map stays exact).
fn nfc_mapped(src: &str) -> (String, Vec<u32>) {
    let mut out = String::with_capacity(src.len());
    let mut map = vec![0u32; src.len() + 1];
    for (i, g) in src.grapheme_indices(true) {
        for m in &mut map[i..i + g.len()] {
            *m = pos(out.len());
        }
        if g.is_ascii() {
            out.push_str(g);
        } else {
            out.extend(g.nfc());
        }
    }
    map[src.len()] = pos(out.len());
    (out, map)
}

fn compose(first: &[u32], second: &[u32]) -> Vec<u32> {
    first
        .iter()
        .map(|i| second.get(*i as usize).copied().unwrap_or(0))
        .collect()
}

/// Cleans a text. Returns the cleaned text and, for every byte offset of
/// the input (including its length), the matching byte offset of the
/// output. `decode_entities` is for text that did not come out of an HTML
/// parser; entities are decoded to a fixpoint (`&amp;amp;` becomes `&`).
#[must_use]
pub fn clean_text(src: &str, decode_entities: bool, keep_lines: bool) -> (String, Vec<u32>) {
    let mut text = src.to_owned();
    let mut map: Vec<u32> = (0..=src.len()).map(pos).collect();
    if decode_entities {
        for _ in 0..4 {
            let Some((next, m)) = decode_once(&text) else {
                break;
            };
            map = compose(&map, &m);
            text = next;
        }
    }
    // NFC can only change what squash sees by composing characters, and
    // squash never changes what NFC sees, so two rounds reach the fixpoint.
    let (squashed, m1) = squash(&text, keep_lines);
    let (normal, m2) = nfc_mapped(&squashed);
    map = compose(&compose(&map, &m1), &m2);
    (normal, map)
}

/// [`clean_text`] without the map.
#[must_use]
pub fn clean(src: &str, decode_entities: bool) -> String {
    clean_text(src, decode_entities, false).0
}

// ---------------------------------------------------------------------------
// Boilerplate
// ---------------------------------------------------------------------------

/// Blocks shorter than this are checked against the phrase list.
const PHRASE_MAX_CHARS: usize = 200;

/// Repeated blocks at least this long are dropped inside one document.
const DUPLICATE_MIN_CHARS: usize = 40;

#[derive(serde::Deserialize)]
struct PhraseFile {
    phrases: Vec<String>,
}

fn phrases() -> &'static [String] {
    static PHRASES: OnceLock<Vec<String>> = OnceLock::new();
    PHRASES.get_or_init(|| {
        let file: PhraseFile =
            toml::from_str(include_str!("../data/boilerplate.toml")).unwrap_or(PhraseFile {
                phrases: Vec::new(),
            });
        file.phrases
            .iter()
            .map(|p| match_form(p))
            .filter(|p| !p.is_empty())
            .collect()
    })
}

/// Hash under which a block is compared across the documents of a domain:
/// SHA-256 of its matching form.
#[must_use]
pub fn block_hash(text: &str) -> Vec<u8> {
    Sha256::digest(match_form(text).as_bytes()).to_vec()
}

fn is_phrase_boilerplate(text: &str) -> bool {
    if text.chars().count() >= PHRASE_MAX_CHARS {
        return false;
    }
    let form = match_form(text);
    phrases().iter().any(|p| form.contains(p.as_str()))
}

// ---------------------------------------------------------------------------
// Blocks
// ---------------------------------------------------------------------------

fn clean_block(b: &TextBlock, from_html: bool) -> Option<CleanBlock> {
    let keep_lines = matches!(b.kind, BlockKind::Lyrics | BlockKind::Table);
    let decode = !from_html;
    let (text, map) = clean_text(&b.text, decode, keep_lines);
    let rows: Option<Vec<Vec<String>>> = b.rows.as_ref().map(|rows| {
        rows.iter()
            .map(|r| r.iter().map(|c| clean(c, decode)).collect::<Vec<String>>())
            .filter(|r| r.iter().any(|c| !c.is_empty()))
            .collect()
    });
    let has_rows = rows.as_ref().is_some_and(|r| !r.is_empty());
    if text.is_empty() && !has_rows {
        return None;
    }
    let mut links: Vec<CleanLink> = Vec::new();
    for l in &b.links {
        let s = (l.start as usize).min(b.text.len());
        let e = (l.end as usize).min(b.text.len());
        let (cs, ce) = (map[s] as usize, map[e] as usize);
        if cs < ce && ce <= text.len() && text.is_char_boundary(cs) && text.is_char_boundary(ce) {
            links.push(CleanLink {
                start: cs,
                end: ce,
                href: l.href.trim().to_owned(),
            });
        }
    }
    Some(CleanBlock {
        kind: if b.kind == BlockKind::RawHtml {
            BlockKind::Paragraph
        } else {
            b.kind
        },
        text,
        heading_level: b.heading_level,
        label: b
            .label
            .as_deref()
            .map(|l| clean(l, decode))
            .filter(|l| !l.is_empty()),
        rows: if has_rows { rows } else { None },
        links,
        from_html,
    })
}

/// Cleaned blocks of a document before boilerplate removal.
fn cleaned_blocks(parsed: &ParsedText, doc_url: &str) -> Vec<CleanBlock> {
    let mut out: Vec<CleanBlock> = Vec::new();
    for b in &parsed.blocks {
        if b.kind == BlockKind::RawHtml {
            for hb in html::extract(&b.text, doc_url) {
                out.extend(clean_block(&hb, true));
            }
        } else {
            out.extend(clean_block(b, false));
        }
    }
    out
}

fn is_content(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Paragraph | BlockKind::ListItem | BlockKind::Quote | BlockKind::Caption
    )
}

/// Normalises a parsed document. `domain_boilerplate` holds the block
/// hashes that `maint.boilerplate` found on most pages of the document's
/// domain; they are applied to HTML-derived blocks only.
#[must_use]
pub fn normalize(
    parsed: &ParsedText,
    doc_url: &str,
    domain_boilerplate: Option<&HashSet<Vec<u8>>>,
) -> Normalized {
    let cleaned = cleaned_blocks(parsed, doc_url);
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    let mut blocks: Vec<CleanBlock> = Vec::with_capacity(cleaned.len());
    let mut dropped = 0usize;
    for b in cleaned {
        if is_content(b.kind) {
            let long = b.text.chars().count() >= DUPLICATE_MIN_CHARS;
            let hash = if long || (b.from_html && domain_boilerplate.is_some()) {
                Some(block_hash(&b.text))
            } else {
                None
            };
            if b.from_html {
                let by_domain = match (&hash, domain_boilerplate) {
                    (Some(h), Some(set)) => set.contains(h),
                    _ => false,
                };
                if by_domain || is_phrase_boilerplate(&b.text) {
                    dropped += 1;
                    continue;
                }
            }
            if long {
                if let Some(h) = hash {
                    if !seen.insert(h) {
                        dropped += 1;
                        continue;
                    }
                }
            }
        }
        blocks.push(b);
    }
    // A heading with nothing under it (its content was boilerplate) goes too.
    let mut keep = vec![true; blocks.len()];
    for i in 0..blocks.len() {
        if blocks[i].kind != BlockKind::Heading || !blocks[i].from_html {
            continue;
        }
        let level = blocks[i].heading_level.unwrap_or(6);
        let has_content = blocks[i + 1..]
            .iter()
            .take_while(|n| {
                !(n.kind == BlockKind::Heading && n.heading_level.unwrap_or(6) <= level)
            })
            .any(|n| n.kind != BlockKind::Heading);
        if !has_content {
            keep[i] = false;
        }
    }
    let mut it = keep.into_iter();
    blocks.retain(|_| it.next().unwrap_or(true));

    let chars = blocks
        .iter()
        .filter(|b| b.kind != BlockKind::Heading)
        .map(|b| {
            b.text.chars().count()
                + b.rows.as_ref().map_or(0, |r| {
                    r.iter().flatten().map(|c| c.chars().count()).sum::<usize>()
                })
        })
        .sum();
    Normalized {
        title: parsed
            .title
            .as_deref()
            .map(|t| clean(t, true))
            .filter(|t| !t.is_empty()),
        blocks,
        chars,
        dropped,
    }
}

/// Hashes of the HTML-derived content blocks of a document, before any
/// boilerplate rule (input of `maint.boilerplate`).
#[must_use]
pub fn html_block_hashes(parsed: &ParsedText, doc_url: &str) -> HashSet<Vec<u8>> {
    cleaned_blocks(parsed, doc_url)
        .iter()
        .filter(|b| b.from_html && is_content(b.kind) && !b.text.is_empty())
        .map(|b| block_hash(&b.text))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bb_core::ids::DocId;
    use bb_core::text::Link;

    #[test]
    fn cleaning_is_idempotent() {
        let samples = [
            "  Hello\u{00A0}  world \n\n next\tline  ",
            "Tom &amp;amp; Jerry &lt;b&gt; &#8211; &#x2014; &unknown; & alone",
            "e\u{0301}cole\u{200B} zero\u{FEFF}width",
            "line one\nline two\n\n\nstanza two",
            "",
        ];
        for s in samples {
            for keep in [false, true] {
                let once = clean_text(s, true, keep).0;
                let twice = clean_text(&once, true, keep).0;
                assert_eq!(once, twice, "not idempotent for {s:?}");
            }
        }
    }

    #[test]
    fn cleaning_results() {
        assert_eq!(
            clean("  Hello\u{00A0}  world \n next ", true),
            "Hello world next"
        );
        assert_eq!(clean("Tom &amp;amp; Jerry", true), "Tom & Jerry");
        assert_eq!(clean("Tom &amp; Jerry", false), "Tom &amp; Jerry");
        assert_eq!(clean("e\u{0301}cole", true), "école");
        assert_eq!(clean_text("a\nb\n\n\nc", true, true).0, "a\nb\n\nc");
    }

    #[test]
    fn links_follow_the_text() {
        let mut b = TextBlock::new(BlockKind::Paragraph, "  See   &amp; hear  Darkthrone  now");
        let start = b.text.find("Darkthrone").unwrap_or(0);
        b.links.push(Link {
            start: pos(start),
            end: pos(start + 10),
            href: "https://example.org/d".into(),
        });
        let c = clean_block(&b, false).unwrap_or_else(|| panic!("block dropped"));
        assert_eq!(c.text, "See & hear Darkthrone now");
        assert_eq!(&c.text[c.links[0].start..c.links[0].end], "Darkthrone");
    }

    #[test]
    fn duplicates_and_boilerplate() {
        let mut p = ParsedText::new(DocId::new());
        let long = "This paragraph is long enough to count as a duplicate when repeated.";
        p.blocks.push(TextBlock::new(BlockKind::Paragraph, long));
        p.blocks.push(TextBlock::new(BlockKind::Paragraph, long));
        p.blocks
            .push(TextBlock::new(BlockKind::Paragraph, "Short."));
        p.blocks
            .push(TextBlock::new(BlockKind::Paragraph, "Short."));
        let n = normalize(&p, "https://example.org/a", None);
        assert_eq!(n.blocks.len(), 3);
        assert_eq!(n.dropped, 1);
        // Typed blocks are never dropped by the phrase list.
        let mut q = ParsedText::new(DocId::new());
        q.blocks
            .push(TextBlock::new(BlockKind::Paragraph, "All rights reserved."));
        assert_eq!(normalize(&q, "https://example.org/a", None).blocks.len(), 1);
        assert!(is_phrase_boilerplate(
            "© 2020 Example. All rights reserved."
        ));
    }
}
