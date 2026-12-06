//! Token counting for the chunker.
//!
//! Sizes are measured with the embedding model's own tokenizer (bge-m3,
//! `pipeline.chunk.tokenizer_path`). When that file is absent and
//! `inference.fake` is on (dev and tests), a character-class estimate is
//! used instead; otherwise the caller retries until the file is there.

use std::path::Path;
use std::sync::Arc;

use bb_core::config::Config;
use bb_core::{Error, Result};

/// Counts model tokens in a text (without special tokens).
pub trait TokenCounter: Send + Sync {
    /// Number of tokens `text` encodes to.
    fn count(&self, text: &str) -> usize;
}

/// Estimate used when no tokenizer file is available: about 1.3 tokens per
/// alphabetic word, one per CJK character, one per punctuation mark.
#[derive(Debug, Clone, Copy, Default)]
pub struct HeuristicCounter;

fn is_cjk(c: char) -> bool {
    matches!(u32::from(c), 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF)
}

impl TokenCounter for HeuristicCounter {
    fn count(&self, text: &str) -> usize {
        let mut word_chars = 0usize;
        let mut tokens_x10 = 0usize;
        for c in text.chars() {
            if is_cjk(c) {
                tokens_x10 += 10 + word_tokens_x10(word_chars);
                word_chars = 0;
            } else if c.is_alphanumeric() {
                word_chars += 1;
            } else {
                tokens_x10 += word_tokens_x10(word_chars);
                word_chars = 0;
                if !c.is_whitespace() {
                    tokens_x10 += 10;
                }
            }
        }
        tokens_x10 += word_tokens_x10(word_chars);
        tokens_x10.div_ceil(10)
    }
}

/// Tokens (times ten) of one word of `chars` characters: 1.3 for a short
/// word, one more per four characters beyond six.
fn word_tokens_x10(chars: usize) -> usize {
    if chars == 0 {
        0
    } else if chars <= 6 {
        13
    } else {
        13 + (chars - 6).div_ceil(4) * 10
    }
}

/// Counter backed by a `tokenizer.json`.
struct HfCounter {
    inner: tokenizers::Tokenizer,
}

impl TokenCounter for HfCounter {
    fn count(&self, text: &str) -> usize {
        match self.inner.encode(text, false) {
            Ok(enc) => enc.get_ids().len(),
            // An encode failure must not lose the document: fall back to the estimate.
            Err(_) => HeuristicCounter.count(text),
        }
    }
}

/// Loads a `tokenizer.json` (blocking file read and parse).
pub fn load_file(path: &Path) -> Result<Arc<dyn TokenCounter>> {
    let mut inner = tokenizers::Tokenizer::from_file(path)
        .map_err(|e| Error::internal(format!("tokenizer {}: {e}", path.display())))?;
    // UNVERIFIED: tokenizers 0.23 `with_truncation` returns a Result and `with_padding` does not.
    if inner.with_truncation(None).is_err() {
        return Err(Error::internal("tokenizer: cannot disable truncation"));
    }
    inner.with_padding(None);
    Ok(Arc::new(HfCounter { inner }))
}

/// The counter for this configuration: the tokenizer file when it exists;
/// the estimate when it does not and `inference.fake` is on; `None`
/// otherwise (the caller retries in 30 s).
pub fn load(cfg: &Config) -> Result<Option<Arc<dyn TokenCounter>>> {
    let path = Path::new(&cfg.pipeline.chunk.tokenizer_path);
    if path.is_file() {
        return load_file(path).map(Some);
    }
    if cfg.inference.fake {
        tracing::warn!(path = %path.display(), "tokenizer file missing; using the token estimate (inference.fake)");
        return Ok(Some(Arc::new(HeuristicCounter)));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heuristic_is_monotone_and_nonzero() {
        let c = HeuristicCounter;
        assert_eq!(c.count(""), 0);
        assert_eq!(c.count("   "), 0);
        let a = c.count("The band released an album.");
        let b = c.count("The band released an album. Then they split up for good.");
        assert!(a >= 5);
        assert!(b > a);
        assert!(c.count("日本語") >= 3);
        assert!(c.count("Donaudampfschifffahrtsgesellschaft") > c.count("Donau"));
    }
}
