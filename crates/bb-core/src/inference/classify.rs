//! `ort`-backed sequence classifier (S1 relevance gate, S3 claim classifier).

use std::path::Path;

use async_trait::async_trait;

use super::encode::{Encoded, TextEncoder, Truncate};
use super::onnx::{files, OnnxSession, OutTensor};
use super::{softmax, Calibration, ModelInfo, SeqClassifier, SeqInput, SeqOutput};
use crate::enums::{Provider, StageRole};
use crate::error::{Error, Result};

/// Overlap between windows of a long second segment, in tokens.
const WINDOW_STRIDE: usize = 128;

/// A fine-tuned encoder with one or more classification heads.
#[derive(Debug)]
pub struct OnnxSeqClassifier {
    info: ModelInfo,
    session: OnnxSession,
    encoder: TextEncoder,
    batch_size: usize,
    /// Index in head 0 whose probability picks the winning window of a
    /// multi-window input (`relevant` for S1). `None` = use the first window.
    positive_index: Option<usize>,
}

impl OnnxSeqClassifier {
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
        if calibration.heads.is_empty() {
            return Err(Error::Invalid(format!(
                "{version}: calibration.json lists no heads"
            )));
        }
        let session =
            OnnxSession::load(&dir.join(files::graph_for(provider)), provider, cpu_threads)?;
        let truncation = Truncate::from_extra(&calibration.extra, Truncate::OnlySecond);
        let encoder = TextEncoder::load(
            &dir.join(files::TOKENIZER),
            calibration.max_length,
            WINDOW_STRIDE,
            truncation,
            calibration.pad_token_id,
        )?;
        let positive_index = calibration
            .extra
            .get("positive_index")
            .and_then(serde_json::Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .or_else(|| calibration.label_index(0, "relevant"));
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
            positive_index,
        })
    }

    fn head_outputs(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for h in &self.info.calibration.heads {
            if !names.contains(&h.output) {
                names.push(h.output.clone());
            }
        }
        names
    }

    fn probs_for(&self, tensors: &[OutTensor], row: usize) -> SeqOutput {
        let heads = self
            .info
            .calibration
            .heads
            .iter()
            .map(|h| {
                tensors
                    .iter()
                    .find(|t| t.name == h.output)
                    .map(|t| softmax(t.row(row), h.temperature))
                    .unwrap_or_default()
            })
            .collect();
        SeqOutput { heads }
    }
}

#[async_trait]
impl SeqClassifier for OnnxSeqClassifier {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    async fn classify(&self, batch: &[SeqInput]) -> Result<Vec<SeqOutput>> {
        // Encode every input into one or more windows, remembering the owner.
        let mut windows: Vec<(usize, Encoded)> = Vec::new();
        for (i, input) in batch.iter().enumerate() {
            let mut encs = self.encoder.encode_windows(&input.a, input.b.as_deref())?;
            if self.positive_index.is_none() {
                encs.truncate(1);
            }
            for e in encs {
                windows.push((i, e));
            }
        }

        let outputs = self.head_outputs();
        let mut per_window: Vec<SeqOutput> = Vec::with_capacity(windows.len());
        for group in windows.chunks(self.batch_size) {
            let refs: Vec<&Encoded> = group.iter().map(|(_, e)| e).collect();
            let feeds = self.encoder.feeds(&refs, &self.info.calibration.inputs);
            let tensors = self.session.run(feeds, outputs.clone()).await?;
            for row in 0..group.len() {
                per_window.push(self.probs_for(&tensors, row));
            }
        }

        // Fold windows back to one output per input.
        let mut result: Vec<Option<SeqOutput>> = vec![None; batch.len()];
        for ((owner, _), out) in windows.iter().zip(per_window) {
            let slot = &mut result[*owner];
            let replace = match (slot.as_ref(), self.positive_index) {
                (None, _) => true,
                (Some(best), Some(idx)) => out.p(0, idx) > best.p(0, idx),
                (Some(_), None) => false,
            };
            if replace {
                *slot = Some(out);
            }
        }
        Ok(result.into_iter().map(Option::unwrap_or_default).collect())
    }
}
