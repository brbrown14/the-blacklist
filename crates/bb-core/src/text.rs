//! Text normalisation and the parsed-text hand-over artefact.
//!
//! - Stored text is UTF-8 in **NFC** ([`nfc`]).
//! - The **match form** ([`match_form`]) is NFKC + lower case + unaccented and
//!   is used only for matching (`name_norm`, `alias_norm`, lexicon terms,
//!   verbatim quote location). It must agree with the SQL expression
//!   `unaccent_immutable(lower(normalize(x, NFKC)))`; the parity test against
//!   the pinned Postgres image is a Phase 1 task
//!   (`docs/03-processing-rag-prep/implementation-plan.md`, M1).
//! - Offsets are **byte offsets into the stored UTF-8 text**.
//! - [`ParsedText`] is what `doc.parse` (02) hands to `doc.chunk` (03) through
//!   the `derived` bucket (`parsed/<doc_id>.json.zst`).

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

use crate::error::{Error, Result};
use crate::ids::DocId;

/// Normalises to NFC, the stored form.
#[must_use]
pub fn nfc(s: &str) -> String {
    s.nfc().collect()
}

/// Letters that Unicode decomposition does not reduce to a base letter but
/// the Postgres `unaccent` rules do. Input is already lower case.
fn unaccent_special(c: char) -> Option<&'static str> {
    Some(match c {
        'ß' => "ss",
        'æ' => "ae",
        'œ' => "oe",
        'ø' => "o",
        'đ' | 'ð' => "d",
        'ł' => "l",
        'ħ' => "h",
        'ı' => "i",
        'þ' => "th",
        'ŧ' => "t",
        'ŋ' => "n",
        'ĸ' => "k",
        'ſ' => "s",
        '’' | '‘' | '‚' | '‛' => "'",
        '“' | '”' | '„' | '‟' => "\"",
        '–' | '—' | '‐' | '‑' | '‒' | '―' => "-",
        '…' => "...",
        _ => return None,
    })
}

/// Appends the match form of one source character to `out`.
fn push_match_char(c: char, out: &mut String) {
    for k in std::iter::once(c).nfkc() {
        for lower in k.to_lowercase() {
            if let Some(rep) = unaccent_special(lower) {
                out.push_str(rep);
                continue;
            }
            for d in std::iter::once(lower).nfd() {
                if is_combining_mark(d) {
                    continue;
                }
                if let Some(rep) = unaccent_special(d) {
                    out.push_str(rep);
                } else {
                    out.push(d);
                }
            }
        }
    }
}

/// The matching form: NFKC, lower case, accents removed. Never stored as
/// chunk text.
#[must_use]
pub fn match_form(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        push_match_char(c, &mut out);
    }
    out
}

/// A match form with a map from each of its bytes back to the source text.
#[derive(Debug, Clone, Default)]
pub struct MatchForm {
    /// The match-form text.
    pub text: String,
    /// `starts[i]` is the byte offset in the source of the character that
    /// produced byte `i` of `text`. Always a character boundary of the source.
    starts: Vec<u32>,
    /// `ends[i]` is the byte offset just past that source character.
    ends: Vec<u32>,
}

impl MatchForm {
    /// Maps a byte range of the match form back to a byte range of the
    /// source. The returned range always falls on source character
    /// boundaries. Returns `None` for an empty or out-of-bounds range.
    #[must_use]
    pub fn source_range(&self, start: usize, end: usize) -> Option<(usize, usize)> {
        if start >= end || end > self.text.len() {
            return None;
        }
        let s = *self.starts.get(start)? as usize;
        let e = *self.ends.get(end - 1)? as usize;
        (s < e).then_some((s, e))
    }

    /// Finds every occurrence of `needle_match_form` (already in match form)
    /// and returns the source byte ranges.
    #[must_use]
    pub fn find_all(&self, needle_match_form: &str) -> Vec<(usize, usize)> {
        if needle_match_form.is_empty() {
            return Vec::new();
        }
        self.text
            .match_indices(needle_match_form)
            .filter_map(|(i, m)| self.source_range(i, i + m.len()))
            .collect()
    }
}

/// [`match_form`] plus the offset map back to the source
/// (`bb_pipeline` mention tagging and the Gate 1 quote locator use the same
/// offset rules).
#[must_use]
pub fn match_form_with_offsets(s: &str) -> MatchForm {
    let mut text = String::with_capacity(s.len());
    let mut starts = Vec::with_capacity(s.len());
    let mut ends = Vec::with_capacity(s.len());
    for (i, c) in s.char_indices() {
        let before = text.len();
        push_match_char(c, &mut text);
        let src_start = u32::try_from(i).unwrap_or(u32::MAX);
        let src_end = u32::try_from(i + c.len_utf8()).unwrap_or(u32::MAX);
        for _ in before..text.len() {
            starts.push(src_start);
            ends.push(src_end);
        }
    }
    MatchForm { text, starts, ends }
}

/// Collapses whitespace runs to one space and trims. Used on top of the match
/// form for dedup keys ("normalised quote").
#[must_use]
pub fn squash_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Snaps a byte offset down to the nearest character boundary of `s`.
#[must_use]
pub fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Snaps a byte offset up to the nearest character boundary of `s`.
#[must_use]
pub fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

/// A URL-safe slug for cosmetic paths (`/band/{id}/{slug}`). Never looked up.
#[must_use]
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut dash = true;
    for c in match_form(name).chars() {
        if c.is_alphanumeric() {
            out.push(c);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "band".to_owned()
    } else {
        trimmed.chars().take(80).collect()
    }
}

/// ISO 15924 script of the first letter that has an unambiguous script, for
/// `entity_alias.script`. Coarse on purpose: only the scripts the scene uses.
#[must_use]
pub fn detect_script(s: &str) -> Option<&'static str> {
    for c in s.chars() {
        let u = c as u32;
        let script = match u {
            0x0041..=0x024F | 0x1E00..=0x1EFF => "Latn",
            0x0370..=0x03FF | 0x1F00..=0x1FFF => "Grek",
            0x0400..=0x052F => "Cyrl",
            0x0530..=0x058F => "Armn",
            0x0590..=0x05FF => "Hebr",
            0x0600..=0x06FF => "Arab",
            0x3040..=0x309F => "Hira",
            0x30A0..=0x30FF => "Kana",
            0x4E00..=0x9FFF => "Hani",
            0xAC00..=0xD7AF => "Hang",
            _ => continue,
        };
        if c.is_alphabetic() {
            return Some(script);
        }
    }
    None
}

/// Current schema version of the parsed-text artefact.
pub const PARSED_TEXT_VERSION: u8 = 1;

/// The parsed-text artefact (`docs/03-processing-rag-prep/normalization.md`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedText {
    /// Artefact schema version, currently 1.
    pub v: u8,
    /// The document this text belongs to.
    pub doc_id: DocId,
    /// Page or record title.
    pub title: Option<String>,
    /// Language hint from the connector (Wikipedia edition, `<html lang>`, …).
    pub lang_hint: Option<String>,
    /// Publication time from the page, when available.
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub published_at: Option<OffsetDateTime>,
    /// Text blocks in document order.
    pub blocks: Vec<TextBlock>,
}

/// One block of parsed text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextBlock {
    /// What the block is.
    pub kind: BlockKind,
    /// Plain text, or HTML when `kind = RawHtml`.
    pub text: String,
    /// For `Heading`.
    #[serde(default)]
    pub heading_level: Option<u8>,
    /// For `Field` ("Lyrical themes") and `Lyrics` (song title).
    #[serde(default)]
    pub label: Option<String>,
    /// For `Table`; the first row is the header.
    #[serde(default)]
    pub rows: Option<Vec<Vec<String>>>,
    /// Byte ranges in `text` with their absolute href.
    #[serde(default)]
    pub links: Vec<Link>,
}

impl TextBlock {
    /// A block with no label, rows or links.
    #[must_use]
    pub fn new(kind: BlockKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            heading_level: None,
            label: None,
            rows: None,
            links: Vec::new(),
        }
    }

    /// A heading block.
    #[must_use]
    pub fn heading(level: u8, text: impl Into<String>) -> Self {
        Self {
            heading_level: Some(level),
            ..Self::new(BlockKind::Heading, text)
        }
    }

    /// A labelled field, rendered as `Label: value` so that short,
    /// high-signal fields are retrievable like prose.
    #[must_use]
    pub fn field(label: impl Into<String>, value: &str) -> Self {
        let label = label.into();
        Self {
            text: format!("{label}: {value}"),
            label: Some(label),
            ..Self::new(BlockKind::Field, "")
        }
    }
}

/// Kind of a [`TextBlock`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    /// A section heading (`heading_level` set).
    Heading,
    /// Running prose.
    Paragraph,
    /// One list item.
    ListItem,
    /// A data table (`rows` set).
    Table,
    /// A block quotation.
    Quote,
    /// Song lyrics (`label` = song title).
    Lyrics,
    /// A labelled profile field (`label` set).
    Field,
    /// A figure or table caption, or meaningful image alt text.
    Caption,
    /// A whole HTML body for main-content extraction by 03.
    RawHtml,
}

/// A hyperlink inside a block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    /// Start byte in the block's `text`.
    pub start: u32,
    /// End byte (exclusive).
    pub end: u32,
    /// Absolute URL.
    pub href: String,
}

impl ParsedText {
    /// A new artefact at the current schema version.
    #[must_use]
    pub fn new(doc_id: DocId) -> Self {
        Self {
            v: PARSED_TEXT_VERSION,
            doc_id,
            title: None,
            lang_hint: None,
            published_at: None,
            blocks: Vec::new(),
        }
    }

    /// Object key in the `derived` bucket.
    #[must_use]
    pub fn object_key(doc_id: DocId) -> String {
        format!("parsed/{doc_id}.json.zst")
    }

    /// Serialises to zstd-compressed JSON.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let json = serde_json::to_vec(self)?;
        zstd::encode_all(json.as_slice(), 3)
            .map_err(|e| Error::Internal(format!("zstd encode: {e}")))
    }

    /// Reads zstd-compressed JSON. Refuses artefacts newer than this build
    /// understands and bodies that decompress to more than 64 MiB.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        const MAX: u64 = 64 * 1024 * 1024;
        let decoder =
            zstd::Decoder::new(bytes).map_err(|e| Error::Invalid(format!("zstd decode: {e}")))?;
        let mut json = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(decoder, MAX + 1), &mut json)
            .map_err(|e| Error::Invalid(format!("zstd decode: {e}")))?;
        if json.len() as u64 > MAX {
            return Err(Error::Invalid("parsed text artefact too large".into()));
        }
        let parsed: Self = serde_json::from_slice(&json)?;
        if parsed.v == 0 || parsed.v > PARSED_TEXT_VERSION {
            return Err(Error::Invalid(format!(
                "parsed text artefact version {} not supported (max {PARSED_TEXT_VERSION})",
                parsed.v
            )));
        }
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_form_folds_case_and_accents() {
        assert_eq!(match_form("Mötley Crüe"), "motley crue");
        assert_eq!(match_form("Żywiołak"), "zywiolak");
        assert_eq!(match_form("Straße"), "strasse");
        assert_eq!(match_form("ＡＢＣ"), "abc");
        assert_eq!(match_form("Ёлка"), "елка");
    }

    #[test]
    fn offsets_map_back_to_char_boundaries() {
        let src = "Die Straße in Köln";
        let mf = match_form_with_offsets(src);
        assert_eq!(mf.text, "die strasse in koln");
        let hits = mf.find_all("strasse");
        assert_eq!(hits.len(), 1);
        let (s, e) = hits[0];
        assert_eq!(&src[s..e], "Straße");
        let (s, e) = mf.find_all("koln")[0];
        assert_eq!(&src[s..e], "Köln");
    }

    #[test]
    fn offsets_hold_for_every_prefix() {
        let src = "Ærø — “Fjörd” №5 ﬁn";
        let mf = match_form_with_offsets(src);
        for end in 1..=mf.text.len() {
            if let Some((s, e)) = mf.source_range(0, end) {
                assert!(src.is_char_boundary(s) && src.is_char_boundary(e));
            }
        }
    }

    #[test]
    fn slug() {
        assert_eq!(slugify("Example Band!"), "example-band");
        assert_eq!(slugify("———"), "band");
    }

    #[test]
    fn parsed_text_round_trip() {
        let mut p = ParsedText::new(DocId::new());
        p.title = Some("T".into());
        p.blocks.push(TextBlock::heading(2, "History"));
        p.blocks
            .push(TextBlock::field("Lyrical themes", "Paganism, War"));
        let bytes = p.encode().unwrap();
        assert_eq!(ParsedText::decode(&bytes).unwrap(), p);
    }

    #[test]
    fn script_detection() {
        assert_eq!(detect_script("Пример"), Some("Cyrl"));
        assert_eq!(detect_script("Έλληνες"), Some("Grek"));
        assert_eq!(detect_script("1349"), None);
    }
}
