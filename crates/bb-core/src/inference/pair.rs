//! `ort`-backed pair classifier (S4 subject attribution, S5 NLI verifier).
//!
//! One head. Callers build inputs that fit the window (card ≤ ~96 tokens,
//! chunk window ±200 tokens); truncation here is only a safety net and its
//! side is set per model by `calibration.json` → `extra.truncation`
//! (`only_second` for S4: card first, context second; `only_first` for S5:
//! premise first, hypothesis second).

use std::path::Path;

use async_trait::async_trait;

use super::encode::{Encoded, TextEncoder, Truncate};
use super::onnx::{files, OnnxSession};
use super::{softmax, Calibration, ModelInfo, PairClassifier, Probs};
use crate::enums::{Provider, StageRole};
use crate::error::{Error, Result};

/// A fine-tuned cross-encoder with one classification head.
#[derive(Debug)]
pub struct OnnxPairClassifier {
    info: ModelInfo,
    session: OnnxSession,
    encoder: TextEncoder,
    batch_size: usize,
}

impl OnnxPairClassifier {
    /// Loads a model from a local directory holding the files of one
    /// `models/<stage>/<version>/` prefix.
    pub fn load(
        dir: &Path,
        role: StageRole,
        version: &str,
        provider: Provider,
        cpu_threads: usize,
        batch_size: usize,
    ) -> Result<Self> {
        let calibration = Calibration::from_json(&std::fs::read(dir.join(files::CALIBRATION))?)?;
        if calibration.heads.len() != 1 {
            return Err(Error::Invalid(format!(
                "{version}: a pair classifier needs exactly one head, calibration.json lists {}",
                calibration.heads.len()
            )));
        }
        let session =
            OnnxSession::load(&dir.join(files::graph_for(provider)), provider, cpu_threads)?;
        let default_side = if role == StageRole::S5 {
            Truncate::OnlyFirst
        } else {
            Truncate::OnlySecond
        };
        let truncation = Truncate::from_extra(&calibration.extra, default_side);
        let encoder = TextEncoder::load(
            &dir.join(files::TOKENIZER),
            calibration.max_length,
            0,
            truncation,
            calibration.pad_token_id,
        )?;
        Ok(Self {
            info: ModelInfo {
                role,
                version: version.to_owned(),
                provider,
                calibration,
            },
            session,
            encoder,
            batch_size: batch_size.max(1),
        })
    }
}

#[async_trait]
impl PairClassifier for OnnxPairClassifier {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    async fn classify_pairs(&self, batch: &[(String, String)]) -> Result<Vec<Probs>> {
        let head = &self.info.calibration.heads[0];
        let mut encoded: Vec<Encoded> = Vec::with_capacity(batch.len());
        for (a, b) in batch {
            let mut windows = self.encoder.encode_windows(a, Some(b))?;
            encoded.push(if windows.is_empty() {
                Encoded::default()
            } else {
                windows.swap_remove(0)
            });
        }
        let mut out = Vec::with_capacity(batch.len());
        for group in encoded.chunks(self.batch_size) {
            let refs: Vec<&Encoded> = group.iter().collect();
            let feeds = self.encoder.feeds(&refs, &self.info.calibration.inputs);
            let tensors = self.session.run(feeds, vec![head.output.clone()]).await?;
            let logits = tensors
                .first()
                .ok_or_else(|| Error::Internal(format!("{}: no output", self.info.version)))?;
            for row in 0..group.len() {
                out.push(softmax(logits.row(row), head.temperature));
            }
        }
        Ok(out)
    }
}
