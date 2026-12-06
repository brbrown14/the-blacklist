//! The verbatim locator for teacher quotes.
//!
//! A quote is accepted only when it can be found in the stored chunk text:
//! first byte for byte, then in the matching form (`bb_core::text::match_form`)
//! with whitespace runs collapsed and zero-width characters ignored. A quote
//! with an ellipsis is accepted when every part is found, in order.
//! **A quote that cannot be found is discarded. It is never repaired.**

use bb_core::text::{match_form, match_form_with_offsets, MatchForm};

/// Shortest acceptable quote, in characters.
pub const MIN_QUOTE_CHARS: usize = 12;
/// Longest acceptable quote, in characters; also the longest located span in bytes.
pub const MAX_QUOTE_LEN: usize = 600;
/// Fewest words in an acceptable quote.
pub const MIN_QUOTE_WORDS: usize = 3;

/// A located span of the chunk text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Located {
    /// Start byte offset in the chunk text (a character boundary).
    pub start: usize,
    /// End byte offset (exclusive, a character boundary).
    pub end: usize,
    /// How it was found: `exact`, `normalised` or `ellipsis`.
    pub how: &'static str,
}

/// Characters that carry no content and are ignored when matching.
#[must_use]
pub fn is_zero_width(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}' | '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' | '\u{2060}'
    )
}

/// Whether a quote has an acceptable length (12–600 characters, ≥ 3 words).
#[must_use]
pub fn quote_acceptable(quote: &str) -> bool {
    let q = quote.trim();
    let chars = q.chars().count();
    (MIN_QUOTE_CHARS..=MAX_QUOTE_LEN).contains(&chars)
        && q.split_whitespace().count() >= MIN_QUOTE_WORDS
}

/// Collapses whitespace and control characters to single spaces, removes
/// zero-width characters and trims. Returns the text and, per output byte,
/// the byte range of the input character it came from.
fn squash(s: &str) -> (String, Vec<(u32, u32)>) {
    let mut out = String::with_capacity(s.len());
    let mut map: Vec<(u32, u32)> = Vec::with_capacity(s.len());
    let mut pending_space: Option<(u32, u32)> = None;
    for (i, c) in s.char_indices() {
        let range = (
            u32::try_from(i).unwrap_or(u32::MAX),
            u32::try_from(i + c.len_utf8()).unwrap_or(u32::MAX),
        );
        if is_zero_width(c) {
            continue;
        }
        if c.is_whitespace() || c.is_control() {
            if !out.is_empty() && pending_space.is_none() {
                pending_space = Some(range);
            }
            continue;
        }
        if let Some(sp) = pending_space.take() {
            out.push(' ');
            map.push(sp);
        }
        let before = out.len();
        out.push(c);
        for _ in before..out.len() {
            map.push(range);
        }
    }
    (out, map)
}

/// The chunk text prepared for matching.
#[derive(Debug)]
pub struct Haystack<'a> {
    source: &'a str,
    form: MatchForm,
    squashed: String,
    map: Vec<(u32, u32)>,
}

impl<'a> Haystack<'a> {
    /// Prepares `source` (the stored chunk text).
    #[must_use]
    pub fn new(source: &'a str) -> Self {
        let form = match_form_with_offsets(source);
        let (squashed, map) = squash(&form.text);
        Self {
            source,
            form,
            squashed,
            map,
        }
    }

    /// Finds `needle` at or after source byte `from`. Tries the exact text
    /// first, then the normalised form. Returns source byte offsets.
    #[must_use]
    pub fn find_from(&self, needle: &str, from: usize) -> Option<(usize, usize, bool)> {
        let needle = needle.trim();
        if needle.is_empty() {
            return None;
        }
        if from <= self.source.len() && self.source.is_char_boundary(from) {
            if let Some(i) = self.source[from..].find(needle) {
                return Some((from + i, from + i + needle.len(), true));
            }
        }
        let (n, _) = squash(&match_form(needle));
        if n.is_empty() {
            return None;
        }
        let mut search_at = 0usize;
        while search_at <= self.squashed.len() {
            let i = search_at + self.squashed[search_at..].find(&n)?;
            let j = i + n.len();
            let form_start = self.map.get(i)?.0 as usize;
            let form_end = self.map.get(j - 1)?.1 as usize;
            if let Some((s, e)) = self.form.source_range(form_start, form_end) {
                if s >= from {
                    return Some((s, e, false));
                }
            }
            // Advance by one character of the squashed text.
            let step = self.squashed[i..].chars().next().map_or(1, char::len_utf8);
            search_at = i + step;
        }
        None
    }
}

/// Locates a teacher quote in the chunk text. Returns `None` when the quote
/// is too short or long, or cannot be found (then the claim is discarded).
#[must_use]
pub fn locate_quote(text: &str, quote: &str) -> Option<Located> {
    if !quote_acceptable(quote) {
        return None;
    }
    let hay = Haystack::new(text);
    let parts: Vec<&str> = quote
        .split("...")
        .flat_map(|p| p.split('\u{2026}'))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    match parts.as_slice() {
        [] => None,
        [one] => {
            let (start, end, exact) = hay.find_from(one, 0)?;
            Some(Located {
                start,
                end,
                how: if exact { "exact" } else { "normalised" },
            })
        }
        many => {
            let mut cursor = 0usize;
            let mut first_start: Option<usize> = None;
            for part in many {
                let (s, e, _) = hay.find_from(part, cursor)?;
                if first_start.is_none() {
                    first_start = Some(s);
                }
                cursor = e;
            }
            let start = first_start?;
            (cursor > start && cursor - start <= MAX_QUOTE_LEN).then_some(Located {
                start,
                end: cursor,
                how: "ellipsis",
            })
        }
    }
}

/// Locates a short surface string (speaker, related entity, date) in the
/// chunk text: the occurrence closest to the byte range `near`.
#[must_use]
pub fn locate_text(text: &str, needle: &str, near: (usize, usize)) -> Option<(usize, usize)> {
    let needle = needle.trim();
    if needle.chars().count() < 2 || needle.len() > 200 {
        return None;
    }
    let hay = Haystack::new(text);
    let mut best: Option<(usize, usize, usize)> = None;
    let mut from = 0usize;
    while let Some((s, e, _)) = hay.find_from(needle, from) {
        let dist = if e <= near.0 {
            near.0 - e
        } else {
            s.saturating_sub(near.1)
        };
        let better = match best {
            Some((_, _, d)) => dist < d,
            None => true,
        };
        if better {
            best = Some((s, e, dist));
        }
        if e <= from {
            break;
        }
        from = e;
    }
    best.map(|(s, e, _)| (s, e))
}

/// Character offset of a byte offset (for trainers that index by code point).
#[must_use]
pub fn char_offset(text: &str, byte: usize) -> usize {
    let b = bb_core::text::floor_char_boundary(text, byte.min(text.len()));
    text[..b].chars().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "In 1997 the guitarist said: \u{201c}We stand  for\nnational socialism.\u{201d} Later the band played Wrocław. The label denied it.";

    #[test]
    fn exact_match() {
        let l = locate_quote(TEXT, "Later the band played Wrocław.").unwrap();
        assert_eq!(l.how, "exact");
        assert_eq!(&TEXT[l.start..l.end], "Later the band played Wrocław.");
    }

    #[test]
    fn whitespace_and_case_are_normalised_but_text_is_not_repaired() {
        let l = locate_quote(TEXT, "we stand for national socialism").unwrap();
        assert_eq!(l.how, "normalised");
        assert_eq!(&TEXT[l.start..l.end], "We stand  for\nnational socialism");
        // One wrong word: discarded, not repaired.
        assert!(locate_quote(TEXT, "we stand for national capitalism").is_none());
    }

    #[test]
    fn ellipsis_parts_must_be_in_order() {
        let l = locate_quote(TEXT, "the guitarist said ... the band played").unwrap();
        assert_eq!(l.how, "ellipsis");
        assert!(TEXT[l.start..l.end].starts_with("the guitarist said"));
        assert!(TEXT[l.start..l.end].ends_with("the band played"));
        assert!(locate_quote(TEXT, "the band played ... the guitarist said").is_none());
    }

    #[test]
    fn length_limits() {
        assert!(!quote_acceptable("too short"));
        assert!(!quote_acceptable("onelongwordwithoutspaces"));
        assert!(quote_acceptable("three short words"));
        assert!(!quote_acceptable(&"word ".repeat(200)));
    }

    #[test]
    fn zero_width_characters_are_ignored() {
        let text = "The band re\u{200b}leased a record on that label in 2003.";
        let l = locate_quote(text, "released a record on that label").unwrap();
        assert_eq!(
            &text[l.start..l.end],
            "re\u{200b}leased a record on that label"
        );
    }

    #[test]
    fn nearest_surface_string() {
        let text = "Odal spoke. Much later, after the trial, Odal spoke again about the band.";
        let (s, _) = locate_text(text, "Odal", (50, 70)).unwrap();
        assert!(s > 20);
        assert!(locate_text(text, "x", (0, 1)).is_none());
        assert_eq!(char_offset("żółw x", 4), 2);
    }
}
