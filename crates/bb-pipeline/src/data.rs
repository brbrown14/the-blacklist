//! Data files compiled into the crate (`crates/bb-pipeline/data`): common
//! words per language, music cue words, music-press domains.

use std::collections::HashSet;
use std::sync::OnceLock;

use bb_core::text::match_form;

const WORD_LISTS: &[&str] = &[
    include_str!("../data/wordfreq/en.txt"),
    include_str!("../data/wordfreq/de.txt"),
    include_str!("../data/wordfreq/fr.txt"),
    include_str!("../data/wordfreq/es.txt"),
    include_str!("../data/wordfreq/pl.txt"),
    include_str!("../data/wordfreq/sv.txt"),
    include_str!("../data/wordfreq/fi.txt"),
    include_str!("../data/wordfreq/ru.txt"),
];

#[derive(serde::Deserialize, Default)]
struct CueFile {
    #[serde(default)]
    cues: Vec<String>,
    #[serde(default)]
    press_domains: Vec<String>,
}

fn cue_file() -> &'static CueFile {
    static FILE: OnceLock<CueFile> = OnceLock::new();
    FILE.get_or_init(|| toml::from_str(include_str!("../data/music_cues.toml")).unwrap_or_default())
}

/// Dictionary words (matching form) of the supported languages. A
/// single-word alias found here is ambiguous: "Death", "Grave", "Burzum" is
/// not.
pub fn common_words() -> &'static HashSet<String> {
    static WORDS: OnceLock<HashSet<String>> = OnceLock::new();
    WORDS.get_or_init(|| {
        WORD_LISTS
            .iter()
            .flat_map(|list| list.split_whitespace())
            .map(match_form)
            .filter(|w| !w.is_empty())
            .collect()
    })
}

/// Music cue words in matching form (rule R4).
pub fn music_cues() -> &'static HashSet<String> {
    static CUES: OnceLock<HashSet<String>> = OnceLock::new();
    CUES.get_or_init(|| {
        cue_file()
            .cues
            .iter()
            .map(|c| match_form(c))
            .filter(|c| !c.is_empty())
            .collect()
    })
}

/// Whether a domain is on the music-press list (the domain itself or a
/// parent domain).
#[must_use]
pub fn is_music_press(domain: &str) -> bool {
    let d = domain
        .trim()
        .trim_start_matches("www.")
        .to_ascii_lowercase();
    cue_file()
        .press_domains
        .iter()
        .any(|p| d == *p || d.ends_with(&format!(".{p}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_files_parse() {
        assert!(common_words().contains("death"));
        assert!(common_words().contains(&match_form("смерть")));
        assert!(!common_words().contains("burzum"));
        assert!(music_cues().contains("album"));
        assert!(is_music_press("www.metal-archives.com"));
        assert!(is_music_press("someband.bandcamp.com"));
        assert!(!is_music_press("example.org"));
    }
}
