//! The trigger terms parsers use for cheap "is this worth following" checks
//! (Wikipedia references, Bluesky posts, news titles).
//!
//! `parse` is pure, so it cannot read the lexicon table. Connectors hold a
//! [`TermSet`]: it starts with a small compiled-in list and is refreshed from
//! `lexicon_term` by the handlers. It decides only what gets fetched or kept,
//! never what anything means.

use std::sync::{Arc, RwLock};

use bb_core::text::match_form;

/// Compiled-in starting terms, in matching form. The live lexicon (owned by
/// 04/05) replaces nothing here; it is added on top.
const BUILTIN: &[&str] = &[
    "nsbm",
    "national socialist black metal",
    "national socialist",
    "nationalsozialis",
    "neo-nazi",
    "neonazi",
    "nazi",
    "fascis",
    "faschis",
    "faszys",
    "antifa",
    "white power",
    "white supremac",
    "rechtsrock",
    "rechtsextrem",
    "rock against communism",
    "blood & honour",
    "blood and honour",
    "antisemit",
    "racis",
    "rassis",
    "hate speech",
    "extremis",
    "нацист",
    "неонацист",
    "фашист",
    "ναζι",
];

/// Compiled-in disavowal markers.
const BUILTIN_DISAVOWAL: &[&str] = &[
    "we distance ourselves",
    "distance ourselves",
    "we do not support",
    "we condemn",
    "we reject",
    "no place for",
    "we apologise",
    "we apologize",
    "wir distanzieren uns",
    "distanzieren uns",
];

#[derive(Debug, Default)]
struct Inner {
    terms: Vec<String>,
    disavowal: Vec<String>,
}

/// A shared, refreshable set of trigger terms.
#[derive(Debug, Clone)]
pub struct TermSet {
    inner: Arc<RwLock<Inner>>,
}

impl Default for TermSet {
    fn default() -> Self {
        Self::builtin()
    }
}

fn word_boundary_match(haystack: &str, needle: &str) -> bool {
    // Short terms ("rac", "nazi") must start at a word boundary so that they
    // do not fire inside unrelated words; longer stems may match anywhere.
    let short = needle.chars().count() <= 4;
    for (idx, _) in haystack.match_indices(needle) {
        if !short {
            return true;
        }
        let before_ok = haystack[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let after = &haystack[idx + needle.len()..];
        let after_ok = after.chars().next().is_none_or(|c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

impl TermSet {
    /// The compiled-in list only.
    #[must_use]
    pub fn builtin() -> Self {
        let inner = Inner {
            terms: BUILTIN.iter().map(|t| match_form(t)).collect(),
            disavowal: BUILTIN_DISAVOWAL.iter().map(|t| match_form(t)).collect(),
        };
        Self {
            inner: Arc::new(RwLock::new(inner)),
        }
    }

    /// Replaces the lexicon part: `terms` are matching-form lexicon terms,
    /// `disavowal` those of category `disavowal_marker`. The compiled-in
    /// terms stay.
    pub fn refresh(&self, terms: Vec<String>, disavowal: Vec<String>) {
        let mut all: Vec<String> = BUILTIN.iter().map(|t| match_form(t)).collect();
        all.extend(terms.into_iter().filter(|t| t.chars().count() >= 3));
        all.sort();
        all.dedup();
        let mut dis: Vec<String> = BUILTIN_DISAVOWAL.iter().map(|t| match_form(t)).collect();
        dis.extend(disavowal.into_iter().filter(|t| t.chars().count() >= 3));
        dis.sort();
        dis.dedup();
        if let Ok(mut guard) = self.inner.write() {
            guard.terms = all;
            guard.disavowal = dis;
        }
    }

    /// Whether the text contains a trigger term.
    #[must_use]
    pub fn hits(&self, text: &str) -> bool {
        let norm = match_form(text);
        self.inner
            .read()
            .is_ok_and(|g| g.terms.iter().any(|t| word_boundary_match(&norm, t)))
    }

    /// Whether the text contains a disavowal marker.
    #[must_use]
    pub fn disavowal(&self, text: &str) -> bool {
        let norm = match_form(text);
        self.inner
            .read()
            .is_ok_and(|g| g.disavowal.iter().any(|t| word_boundary_match(&norm, t)))
    }

    /// Number of terms held (both lists).
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner
            .read()
            .map_or(0, |g| g.terms.len() + g.disavowal.len())
    }

    /// Whether the set is empty (it never is: the built-in list is kept).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_terms_match_with_boundaries() {
        let t = TermSet::builtin();
        assert!(t.hits("Band accused of NSBM ties"));
        assert!(t.hits("Konzert wegen Rechtsrock abgesagt"));
        assert!(t.hits("the neo-Nazi scene"));
        assert!(!t.hits("A new album and a tour"));
        // "nazi" is short: it must not fire inside another word.
        assert!(!t.hits("Benazir visited the studio"));
    }

    #[test]
    fn refresh_keeps_builtins() {
        let t = TermSet::builtin();
        t.refresh(
            vec!["hatecore".into(), "ab".into()],
            vec!["we were young and stupid".into()],
        );
        assert!(t.hits("a hatecore compilation"));
        assert!(t.hits("nsbm"));
        assert!(t.disavowal("Honestly, we were young and stupid."));
        assert!(!t.hits("ab"));
    }
}
