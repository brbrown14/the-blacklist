//! Tokenisation shared by the `ort`-backed classifiers and the tagger.
//!
//! Offsets returned by the tokenizer are **byte offsets into the original
//! string** (`Tokenizer::encode`, not `encode_char_offsets`), which is what
//! makes S2 quotes extractive by construction (G-15).

use std::path::Path;

use tokenizers::{Tokenizer, TruncationDirection, TruncationParams, TruncationStrategy};

use super::onnx::Feed;
use crate::error::{Error, Result};

fn tok_err(e: impl std::fmt::Display) -> Error {
    Error::Internal(format!("tokenizer: {e}"))
}

/// Which side loses tokens when a pair does not fit the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Truncate {
    /// Keep the first segment whole (card + long text).
    OnlySecond,
    /// Keep the second segment whole (long premise + short hypothesis).
    OnlyFirst,
    /// Trim the longer segment.
    LongestFirst,
}

impl Truncate {
    /// Parses the `truncation` key of `calibration.json`'s `extra` object.
    #[must_use]
    pub fn from_extra(extra: &serde_json::Value, default: Self) -> Self {
        match extra.get("truncation").and_then(serde_json::Value::as_str) {
            Some("only_second") => Self::OnlySecond,
            Some("only_first") => Self::OnlyFirst,
            Some("longest_first") => Self::LongestFirst,
            _ => default,
        }
    }

    const fn strategy(self) -> TruncationStrategy {
        match self {
            Self::OnlySecond => TruncationStrategy::OnlySecond,
            Self::OnlyFirst => TruncationStrategy::OnlyFirst,
            Self::LongestFirst => TruncationStrategy::LongestFirst,
        }
    }
}

/// One encoded window.
#[derive(Debug, Clone, Default)]
pub struct Encoded {
    /// Token IDs.
    pub ids: Vec<i64>,
    /// Attention mask.
    pub mask: Vec<i64>,
    /// Token type IDs.
    pub type_ids: Vec<i64>,
    /// Byte offsets of each token in its own segment.
    pub offsets: Vec<(usize, usize)>,
    /// Segment index of each token (`None` for special tokens).
    pub seq_ids: Vec<Option<usize>>,
}

/// A tokenizer configured for one model.
#[derive(Clone)]
pub struct TextEncoder {
    pair: Tokenizer,
    single: Tokenizer,
    pad_id: i64,
}

impl std::fmt::Debug for TextEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextEncoder")
            .field("pad_id", &self.pad_id)
            .finish()
    }
}

impl TextEncoder {
    /// Loads `tokenizer.json` and configures truncation to `max_len` tokens
    /// with `stride` overlapping tokens between windows.
    pub fn load(
        path: &Path,
        max_len: usize,
        stride: usize,
        pair_truncation: Truncate,
        pad_id: i64,
    ) -> Result<Self> {
        let base =
            Tokenizer::from_file(path).map_err(|e| tok_err(format!("{}: {e}", path.display())))?;
        Self::from_tokenizer(base, max_len, stride, pair_truncation, pad_id)
    }

    /// As [`TextEncoder::load`], from an already parsed tokenizer.
    pub fn from_tokenizer(
        base: Tokenizer,
        max_len: usize,
        stride: usize,
        pair_truncation: Truncate,
        pad_id: i64,
    ) -> Result<Self> {
        let mut pair = base.clone();
        pair.with_truncation(Some(TruncationParams {
            max_length: max_len,
            strategy: pair_truncation.strategy(),
            stride,
            direction: TruncationDirection::Right,
        }))
        .map_err(tok_err)?;
        pair.with_padding(None);

        let mut single = base;
        single
            .with_truncation(Some(TruncationParams {
                max_length: max_len,
                strategy: TruncationStrategy::LongestFirst,
                stride,
                direction: TruncationDirection::Right,
            }))
            .map_err(tok_err)?;
        single.with_padding(None);

        Ok(Self {
            pair,
            single,
            pad_id,
        })
    }

    fn convert(e: &tokenizers::Encoding) -> Encoded {
        Encoded {
            ids: e.get_ids().iter().map(|v| i64::from(*v)).collect(),
            mask: e
                .get_attention_mask()
                .iter()
                .map(|v| i64::from(*v))
                .collect(),
            type_ids: e.get_type_ids().iter().map(|v| i64::from(*v)).collect(),
            offsets: e.get_offsets().to_vec(),
            seq_ids: e.get_sequence_ids(),
        }
    }

    /// Encodes one text or pair. The first element is the leading window;
    /// further elements are the overflowing windows, in order.
    pub fn encode_windows(&self, a: &str, b: Option<&str>) -> Result<Vec<Encoded>> {
        let enc = match b {
            Some(b) => self.pair.encode((a, b), true).map_err(tok_err)?,
            None => self.single.encode(a, true).map_err(tok_err)?,
        };
        let mut out = Vec::with_capacity(1 + enc.get_overflowing().len());
        out.push(Self::convert(&enc));
        for o in enc.get_overflowing() {
            out.push(Self::convert(o));
        }
        Ok(out)
    }

    /// Token count of a text including special tokens, without truncation
    /// limits applied beyond the window.
    pub fn count(&self, text: &str) -> Result<usize> {
        let enc = self.single.encode(text, true).map_err(tok_err)?;
        let overflow: usize = enc
            .get_overflowing()
            .iter()
            .map(tokenizers::Encoding::len)
            .sum();
        Ok(enc.len() + overflow)
    }

    /// Decodes token IDs to text, skipping special tokens.
    pub fn decode(&self, ids: &[u32]) -> Result<String> {
        self.single.decode(ids, true).map_err(tok_err)
    }

    /// Pads `items` to their longest member and builds the feeds named in
    /// `input_names` (`input_ids`, `attention_mask`, optional
    /// `token_type_ids`, in that order).
    #[must_use]
    pub fn feeds(&self, items: &[&Encoded], input_names: &[String]) -> Vec<Feed> {
        let batch = items.len();
        let width = items.iter().map(|e| e.ids.len()).max().unwrap_or(0).max(1);
        let mut ids = Vec::with_capacity(batch * width);
        let mut mask = Vec::with_capacity(batch * width);
        let mut types = Vec::with_capacity(batch * width);
        for e in items {
            let pad = width - e.ids.len();
            ids.extend_from_slice(&e.ids);
            ids.extend(std::iter::repeat_n(self.pad_id, pad));
            mask.extend_from_slice(&e.mask);
            mask.extend(std::iter::repeat_n(0, pad));
            types.extend_from_slice(&e.type_ids);
            types.extend(std::iter::repeat_n(0, pad));
        }
        let shape = vec![batch, width];
        let mut feeds = Vec::with_capacity(input_names.len());
        for (i, name) in input_names.iter().enumerate() {
            let data = match (i, name.as_str()) {
                (_, "attention_mask") | (1, _) => mask.clone(),
                (_, "token_type_ids") | (2, _) => types.clone(),
                _ => ids.clone(),
            };
            feeds.push(Feed::i64(name.clone(), shape.clone(), data));
        }
        feeds
    }
}
