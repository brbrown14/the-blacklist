//! `ort`-backed machine translation into English (S6, display only).
//!
//! One Marian (`opus-mt-<xx>-en`) encoder/decoder pair per source language,
//! exported by `train/` with Optimum. Decoding is greedy and re-runs the
//! decoder over the whole prefix at each step (no past-key-values), which is
//! fast enough for evidence quotes of at most a few sentences and keeps the
//! graph interface trivial.
//!
//! Bundle layout under `models/s6/<version>/`:
//!
//! ```text
//! calibration.json           stage "s6"; thresholds.theta_tr; extra.languages
//! <lang>/encoder_model.{fp32,int8}.onnx
//! <lang>/decoder_model.{fp32,int8}.onnx
//! <lang>/tokenizer.json
//! ```
//!
//! `extra.languages` maps an ISO 639-1 code to
//! `{"model": "opus-mt-pl-en", "dir": "pl", "decoder_start_token_id": 63429,
//!   "eos_token_id": 0, "pad_token_id": 63429}`.
//!
//! *Unverified until Phase 3*: Marian ships `SentencePiece` files, not a
//! `tokenizer.json`; the export step must produce one (see
//! `train/blacklist_train/export_mt.py`). If that proves impractical, replace
//! [`TextEncoder`] here with a `SentencePiece` binding — the trait does not
//! change.

use std::collections::BTreeMap;
use std::path::Path;

use async_trait::async_trait;
use serde::Deserialize;

use super::encode::{Encoded, TextEncoder, Truncate};
use super::onnx::{Feed, OnnxSession};
use super::{argmax, Calibration, Translator};
use crate::enums::Provider;
use crate::error::{Error, Result};

#[derive(Debug, Clone, Deserialize)]
struct LangSpec {
    model: String,
    #[serde(default)]
    dir: Option<String>,
    decoder_start_token_id: i64,
    #[serde(default)]
    eos_token_id: i64,
    #[serde(default)]
    pad_token_id: Option<i64>,
}

#[derive(Debug)]
struct LangModel {
    spec: LangSpec,
    encoder: OnnxSession,
    decoder: OnnxSession,
    tokenizer: TextEncoder,
}

/// The S6 bundle: one small model per source language.
#[derive(Debug)]
pub struct OnnxTranslator {
    version: String,
    provider: Provider,
    calibration: Calibration,
    langs: BTreeMap<String, LangModel>,
}

fn graph_name(stem: &str, provider: Provider) -> String {
    match provider {
        Provider::Cuda => format!("{stem}.fp32.onnx"),
        Provider::Cpu => format!("{stem}.int8.onnx"),
    }
}

impl OnnxTranslator {
    /// Loads every language listed in `calibration.json`. A language whose
    /// files are missing is skipped with a warning rather than failing the
    /// whole bundle.
    pub fn load(dir: &Path, version: &str, provider: Provider, cpu_threads: usize) -> Result<Self> {
        let calibration =
            Calibration::from_json(&std::fs::read(dir.join(super::onnx::files::CALIBRATION))?)?;
        let specs: BTreeMap<String, LangSpec> = calibration
            .extra
            .get("languages")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| Error::Invalid(format!("{version}: extra.languages: {e}")))?
            .unwrap_or_default();
        let mut langs = BTreeMap::new();
        for (lang, spec) in specs {
            let sub = dir.join(spec.dir.clone().unwrap_or_else(|| lang.clone()));
            let loaded = (|| -> Result<LangModel> {
                let encoder = OnnxSession::load(
                    &sub.join(graph_name("encoder_model", provider)),
                    provider,
                    cpu_threads,
                )?;
                let decoder = OnnxSession::load(
                    &sub.join(graph_name("decoder_model", provider)),
                    provider,
                    cpu_threads,
                )?;
                let pad = spec.pad_token_id.unwrap_or(spec.decoder_start_token_id);
                let tokenizer = TextEncoder::load(
                    &sub.join(super::onnx::files::TOKENIZER),
                    calibration.max_length,
                    0,
                    Truncate::LongestFirst,
                    pad,
                )?;
                Ok(LangModel {
                    spec: spec.clone(),
                    encoder,
                    decoder,
                    tokenizer,
                })
            })();
            match loaded {
                Ok(m) => {
                    langs.insert(lang, m);
                }
                Err(e) => tracing::warn!(lang = %lang, error = %e, "S6: language model not loaded"),
            }
        }
        Ok(Self {
            version: version.to_owned(),
            provider,
            calibration,
            langs,
        })
    }

    /// The bundle's calibration (holds `theta_tr`).
    #[must_use]
    pub const fn calibration(&self) -> &Calibration {
        &self.calibration
    }

    /// Languages that loaded.
    #[must_use]
    pub fn languages(&self) -> Vec<String> {
        self.langs.keys().cloned().collect()
    }
}

#[async_trait]
impl Translator for OnnxTranslator {
    fn version(&self) -> &str {
        &self.version
    }

    fn provider(&self) -> Provider {
        self.provider
    }

    fn model_for(&self, src_lang: &str) -> Option<String> {
        self.langs.get(src_lang).map(|m| m.spec.model.clone())
    }

    async fn translate(&self, text: &str, src_lang: &str, max_tokens: usize) -> Result<String> {
        let m = self.langs.get(src_lang).ok_or_else(|| {
            Error::NotFound(format!("no translation model for language {src_lang}"))
        })?;
        let src: Encoded = m
            .tokenizer
            .encode_windows(text, None)?
            .into_iter()
            .next()
            .unwrap_or_default();
        if src.ids.is_empty() {
            return Ok(String::new());
        }
        let src_len = src.ids.len();
        let enc_out = m
            .encoder
            .run(
                vec![
                    Feed::i64("input_ids", vec![1, src_len], src.ids.clone()),
                    Feed::i64("attention_mask", vec![1, src_len], src.mask.clone()),
                ],
                vec!["last_hidden_state".to_owned()],
            )
            .await?;
        let hidden = enc_out
            .into_iter()
            .next()
            .ok_or_else(|| Error::Internal("S6 encoder returned nothing".into()))?;

        let mut out_ids: Vec<i64> = vec![m.spec.decoder_start_token_id];
        let limit = max_tokens.clamp(1, 512);
        for _ in 0..limit {
            let len = out_ids.len();
            let logits = m
                .decoder
                .run(
                    vec![
                        Feed::i64("input_ids", vec![1, len], out_ids.clone()),
                        Feed::i64("encoder_attention_mask", vec![1, src_len], src.mask.clone()),
                        Feed::f32(
                            "encoder_hidden_states",
                            hidden.shape.clone(),
                            hidden.data.clone(),
                        ),
                    ],
                    vec!["logits".to_owned()],
                )
                .await?;
            let logits = logits
                .first()
                .ok_or_else(|| Error::Internal("S6 decoder returned nothing".into()))?;
            let Some((next, _)) = argmax(logits.row2(0, len - 1)) else {
                break;
            };
            let next = i64::try_from(next).unwrap_or(m.spec.eos_token_id);
            if next == m.spec.eos_token_id {
                break;
            }
            out_ids.push(next);
        }
        let ids: Vec<u32> = out_ids
            .iter()
            .skip(1)
            .filter_map(|v| u32::try_from(*v).ok())
            .collect();
        Ok(m.tokenizer.decode(&ids)?.trim().to_owned())
    }
}
