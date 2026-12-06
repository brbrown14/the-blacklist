//! Language detection (`lingua`), restricted to the configured allow-list.
//!
//! The decision rule is separate from the detector so it can be tested
//! without loading language models.

use bb_core::config::LangConfig;
use lingua::{Language, LanguageDetector, LanguageDetectorBuilder};

/// Language tag of text whose language is not known.
pub const UNDETERMINED: &str = "und";

/// ISO 639-1 code to `lingua` language, for the languages the project reads.
fn language_for(code: &str) -> Option<Language> {
    Some(match code {
        "en" => Language::English,
        "de" => Language::German,
        "fr" => Language::French,
        "es" => Language::Spanish,
        "it" => Language::Italian,
        "pt" => Language::Portuguese,
        "nl" => Language::Dutch,
        "sv" => Language::Swedish,
        "da" => Language::Danish,
        "nb" | "no" => Language::Bokmal,
        "nn" => Language::Nynorsk,
        "fi" => Language::Finnish,
        "pl" => Language::Polish,
        "cs" => Language::Czech,
        "sk" => Language::Slovak,
        "hu" => Language::Hungarian,
        "ro" => Language::Romanian,
        "bg" => Language::Bulgarian,
        "sr" => Language::Serbian,
        "hr" => Language::Croatian,
        "sl" => Language::Slovene,
        "ru" => Language::Russian,
        "uk" => Language::Ukrainian,
        "be" => Language::Belarusian,
        "el" => Language::Greek,
        "tr" => Language::Turkish,
        "et" => Language::Estonian,
        "lv" => Language::Latvian,
        "lt" => Language::Lithuanian,
        "ja" => Language::Japanese,
        _ => return None,
    })
}

/// Detector over the allow-list.
pub struct LangDetector {
    inner: Option<LanguageDetector>,
    codes: Vec<(Language, String)>,
    single: Option<String>,
}

impl std::fmt::Debug for LangDetector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LangDetector")
            .field("languages", &self.codes.len())
            .finish()
    }
}

impl LangDetector {
    /// Builds the detector for the allowed language codes. Unknown codes are
    /// skipped with a warning. Loading the models is lazy inside `lingua`.
    #[must_use]
    pub fn new(cfg: &LangConfig) -> Self {
        let mut codes: Vec<(Language, String)> = Vec::new();
        for code in &cfg.allow {
            let primary = code.split('-').next().unwrap_or(code).to_ascii_lowercase();
            match language_for(&primary) {
                Some(lang) => {
                    if !codes.iter().any(|(l, _)| *l == lang) {
                        codes.push((lang, primary));
                    }
                }
                None => {
                    tracing::warn!(code = %code, "pipeline.lang.allow: language not supported by the detector");
                }
            }
        }
        // lingua needs at least two languages to build a detector.
        if codes.len() < 2 {
            let single = codes.first().map(|(_, c)| c.clone());
            return Self {
                inner: None,
                codes,
                single,
            };
        }
        let langs: Vec<Language> = codes.iter().map(|(l, _)| *l).collect();
        // UNVERIFIED: lingua 1.8 `LanguageDetectorBuilder::from_languages(&[Language]).build()`.
        let inner = LanguageDetectorBuilder::from_languages(&langs).build();
        Self {
            inner: Some(inner),
            codes,
            single: None,
        }
    }

    /// The two best `(code, confidence)` values for a text, best first.
    #[must_use]
    pub fn top_two(&self, text: &str) -> Vec<(String, f64)> {
        let Some(det) = &self.inner else {
            return self.single.iter().map(|c| (c.clone(), 1.0)).collect();
        };
        // UNVERIFIED: lingua 1.8 `compute_language_confidence_values(text) -> Vec<(Language, f64)>`, sorted descending.
        let values: Vec<(Language, f64)> = det.compute_language_confidence_values(text);
        values
            .into_iter()
            .take(2)
            .filter_map(|(l, p)| {
                self.codes
                    .iter()
                    .find(|(x, _)| *x == l)
                    .map(|(_, c)| (c.clone(), p))
            })
            .collect()
    }

    /// Language of a text: the detector's best guess when the text is long
    /// enough and the guess is confident and clear of the runner-up;
    /// otherwise `fallback` (the document language or the connector's hint);
    /// otherwise `und`.
    #[must_use]
    pub fn detect(&self, text: &str, fallback: Option<&str>, cfg: &LangConfig) -> String {
        let chars = text.chars().filter(|c| c.is_alphabetic()).count();
        let ranked = if chars >= cfg.min_chars {
            self.top_two(text)
        } else {
            Vec::new()
        };
        decide(&ranked, fallback, cfg)
    }
}

/// The decision rule on ranked confidences.
#[must_use]
pub fn decide(ranked: &[(String, f64)], fallback: Option<&str>, cfg: &LangConfig) -> String {
    if let Some((best, p)) = ranked.first() {
        let second = ranked.get(1).map_or(0.0, |(_, q)| *q);
        if *p >= cfg.min_confidence && *p - second >= cfg.min_margin {
            return best.clone();
        }
    }
    match fallback {
        Some(f) if !f.is_empty() => f.split('-').next().unwrap_or(f).to_ascii_lowercase(),
        _ => UNDETERMINED.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> LangConfig {
        LangConfig {
            allow: vec!["en".into(), "de".into()],
            min_chars: 40,
            min_confidence: 0.70,
            min_margin: 0.15,
        }
    }

    #[test]
    fn decision_rule() {
        let c = cfg();
        let confident = vec![("de".to_owned(), 0.93), ("en".to_owned(), 0.05)];
        assert_eq!(decide(&confident, Some("en"), &c), "de");
        let close = vec![("de".to_owned(), 0.75), ("en".to_owned(), 0.70)];
        assert_eq!(decide(&close, Some("en-GB"), &c), "en");
        let weak = vec![("de".to_owned(), 0.5)];
        assert_eq!(decide(&weak, None, &c), "und");
        assert_eq!(decide(&[], Some(""), &c), "und");
    }
}
