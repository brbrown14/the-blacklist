//! S6 — machine translation of stored non-English quotes, for display only
//! (`claim-extraction.md` "S6").
//!
//! Faithfulness check: the cosine similarity of the bge-m3 vectors of quote
//! and translation must reach `θ_tr`; below that the translation is dropped
//! and the page shows the original only. A translation is never used for
//! matching or scoring.

use bb_core::inference::embed::cosine;
use bb_core::inference::{Embedder, Translator};
use bb_core::Result;

/// Whether a quote in this language gets a translation.
#[must_use]
pub fn needs_translation(lang: &str) -> bool {
    let l = lang.trim().to_ascii_lowercase();
    !(l.is_empty() || l == "en" || l.starts_with("en-") || l == "und")
}

/// The faithfulness decision.
#[must_use]
pub fn faithful(similarity: f32, theta_tr: f32) -> bool {
    similarity.is_finite() && similarity >= theta_tr
}

/// Translates one quote and keeps the translation only when it is faithful.
///
/// - No model covers the language → `None`.
/// - The translator fails or returns nothing → `None` (logged); a claim is
///   not held back for a display-only field.
/// - The embedder fails → the error is returned, so the run retries.
pub async fn translate_faithful(
    translator: &dyn Translator,
    embedder: &dyn Embedder,
    quote: &str,
    lang: &str,
    max_tokens: usize,
    theta_tr: f32,
) -> Result<Option<String>> {
    if !needs_translation(lang) || translator.model_for(lang).is_none() {
        return Ok(None);
    }
    let translation = match translator.translate(quote, lang, max_tokens).await {
        Ok(t) => t.trim().to_owned(),
        Err(e) => {
            tracing::warn!(error = %e, lang, "S6 translation failed; the claim is stored without one");
            return Ok(None);
        }
    };
    if translation.is_empty() {
        return Ok(None);
    }
    let vectors = embedder
        .embed(&[quote.to_owned(), translation.clone()])
        .await?;
    let similarity = match (vectors.first(), vectors.get(1)) {
        (Some(a), Some(b)) => cosine(a, b),
        _ => 0.0,
    };
    if faithful(similarity, theta_tr) {
        Ok(Some(translation))
    } else {
        tracing::debug!(
            similarity,
            theta_tr,
            lang,
            "S6 translation below the faithfulness threshold"
        );
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bb_core::inference::fake::{FakeEmbedder, FakeTranslator};

    #[test]
    fn language_rule() {
        assert!(!needs_translation("en"));
        assert!(!needs_translation("EN-gb"));
        assert!(!needs_translation(""));
        assert!(needs_translation("pl"));
    }

    #[tokio::test]
    async fn keeps_only_faithful_translations() {
        let tr = FakeTranslator;
        let emb = FakeEmbedder::new(256);
        let quote = "Zespół został skazany za teksty neonazistowskie w roku 2004";
        // The fake repeats the source text, so the vectors are close.
        let kept = translate_faithful(&tr, &emb, quote, "pl", 256, 0.5)
            .await
            .unwrap();
        assert!(kept.is_some());
        let dropped = translate_faithful(&tr, &emb, quote, "pl", 256, 1.01)
            .await
            .unwrap();
        assert!(dropped.is_none());
        assert!(translate_faithful(&tr, &emb, quote, "en", 256, 0.5)
            .await
            .unwrap()
            .is_none());
    }
}
