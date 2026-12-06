//! `ort`-backed token classifier (S2 span tagger).
//!
//! BIO tags over `EVIDENCE`, `SPEAKER`, `REL_ENTITY`, `DATE`. Span offsets
//! come from the tokenizer's offset mapping into the tagged text, so a quote
//! is a slice of the source by construction. The decoder snaps span edges to
//! UTF-8 character boundaries and trims whitespace.

use std::path::Path;

use async_trait::async_trait;

use super::encode::{Encoded, TextEncoder, Truncate};
use super::onnx::{files, OnnxSession};
use super::{argmax, softmax, Calibration, ModelInfo, TagSpan, TokenTagger};
use crate::enums::{Provider, StageRole};
use crate::error::{Error, Result};
use crate::text::{ceil_char_boundary, floor_char_boundary};

/// Overlap between windows of a long text, in tokens.
const WINDOW_STRIDE: usize = 64;

/// A fine-tuned encoder with a token-classification head.
#[derive(Debug)]
pub struct OnnxTokenTagger {
    info: ModelInfo,
    session: OnnxSession,
    encoder: TextEncoder,
    batch_size: usize,
}

impl OnnxTokenTagger {
    /// Loads a model from a local directory holding the files of one
    /// `models/<stage>/<version>/` prefix.
    pub fn load(
        dir: &Path,
        version: &str,
        provider: Provider,
        cpu_threads: usize,
        batch_size: usize,
    ) -> Result<Self> {
        let calibration = Calibration::from_json(&std::fs::read(dir.join(files::CALIBRATION))?)?;
        if calibration.heads.len() != 1 {
            return Err(Error::Invalid(format!(
                "{version}: the tagger needs exactly one head"
            )));
        }
        let session =
            OnnxSession::load(&dir.join(files::graph_for(provider)), provider, cpu_threads)?;
        let encoder = TextEncoder::load(
            &dir.join(files::TOKENIZER),
            calibration.max_length,
            WINDOW_STRIDE,
            Truncate::LongestFirst,
            calibration.pad_token_id,
        )?;
        Ok(Self {
            info: ModelInfo {
                role: StageRole::S2,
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

/// One token's decision: label index, probability, byte range.
#[derive(Debug, Clone, Copy)]
struct TokenTag {
    label: usize,
    prob: f32,
    start: usize,
    end: usize,
}

/// Turns per-token BIO decisions into spans. `labels[i]` is `O`, `B-X` or
/// `I-X`. An `I-X` without a preceding span of type `X` opens one (lenient
/// decoding).
fn decode_bio(tokens: &[TokenTag], labels: &[String], text: &str) -> Vec<TagSpan> {
    struct Open {
        kind: String,
        start: usize,
        end: usize,
        sum: f32,
        n: u32,
    }
    fn close(open: Option<Open>, text: &str, out: &mut Vec<TagSpan>) {
        let Some(o) = open else { return };
        let mut start = floor_char_boundary(text, o.start);
        let mut end = ceil_char_boundary(text, o.end.min(text.len()));
        if start >= end {
            return;
        }
        let slice = &text[start..end];
        let lead = slice.len() - slice.trim_start().len();
        let trail = slice.len() - slice.trim_end().len();
        start += lead;
        end -= trail.min(end - start);
        if start < end {
            out.push(TagSpan {
                label: o.kind,
                start,
                end,
                score: o.sum / o.n.max(1) as f32,
            });
        }
    }

    let mut out = Vec::new();
    let mut open: Option<Open> = None;
    for t in tokens {
        if t.start == t.end {
            continue; // special token
        }
        let label = labels.get(t.label).map_or("O", String::as_str);
        let (prefix, kind) = match label.split_once('-') {
            Some((p, k)) if p == "B" || p == "I" => (p, k),
            _ => ("O", ""),
        };
        match prefix {
            "B" => {
                close(open.take(), text, &mut out);
                open = Some(Open {
                    kind: kind.to_owned(),
                    start: t.start,
                    end: t.end,
                    sum: t.prob,
                    n: 1,
                });
            }
            "I" => match open.as_mut() {
                Some(o) if o.kind == kind => {
                    o.end = t.end;
                    o.sum += t.prob;
                    o.n += 1;
                }
                _ => {
                    close(open.take(), text, &mut out);
                    open = Some(Open {
                        kind: kind.to_owned(),
                        start: t.start,
                        end: t.end,
                        sum: t.prob,
                        n: 1,
                    });
                }
            },
            _ => close(open.take(), text, &mut out),
        }
    }
    close(open, text, &mut out);
    out
}

/// Merges spans of the same label that overlap (they come from overlapping
/// windows) and sorts by start offset.
pub(crate) fn merge_spans(mut spans: Vec<TagSpan>) -> Vec<TagSpan> {
    spans.sort_by(|a, b| {
        a.label
            .cmp(&b.label)
            .then(a.start.cmp(&b.start))
            .then(a.end.cmp(&b.end))
    });
    let mut merged: Vec<TagSpan> = Vec::with_capacity(spans.len());
    for s in spans {
        match merged.last_mut() {
            Some(last) if last.label == s.label && s.start < last.end => {
                last.end = last.end.max(s.end);
                last.score = last.score.max(s.score);
            }
            _ => merged.push(s),
        }
    }
    merged.sort_by(|a, b| a.start.cmp(&b.start).then(a.end.cmp(&b.end)));
    merged
}

#[async_trait]
impl TokenTagger for OnnxTokenTagger {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    async fn tag(&self, batch: &[String]) -> Result<Vec<Vec<TagSpan>>> {
        let head = &self.info.calibration.heads[0];
        let mut windows: Vec<(usize, Encoded)> = Vec::new();
        for (i, text) in batch.iter().enumerate() {
            for e in self.encoder.encode_windows(text, None)? {
                windows.push((i, e));
            }
        }

        let mut spans: Vec<Vec<TagSpan>> = vec![Vec::new(); batch.len()];
        for group in windows.chunks(self.batch_size) {
            let refs: Vec<&Encoded> = group.iter().map(|(_, e)| e).collect();
            let feeds = self.encoder.feeds(&refs, &self.info.calibration.inputs);
            let tensors = self.session.run(feeds, vec![head.output.clone()]).await?;
            let logits = tensors
                .first()
                .ok_or_else(|| Error::Internal(format!("{}: no output", self.info.version)))?;
            for (row, (owner, enc)) in group.iter().enumerate() {
                let mut tokens = Vec::with_capacity(enc.ids.len());
                for (j, (start, end)) in enc.offsets.iter().enumerate() {
                    let probs = softmax(logits.row2(row, j), head.temperature);
                    let (label, prob) = argmax(&probs).unwrap_or((0, 0.0));
                    tokens.push(TokenTag {
                        label,
                        prob,
                        start: *start,
                        end: *end,
                    });
                }
                spans[*owner].extend(decode_bio(&tokens, &head.labels, &batch[*owner]));
            }
        }
        Ok(spans.into_iter().map(merge_spans).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels() -> Vec<String> {
        ["O", "B-EVIDENCE", "I-EVIDENCE", "B-DATE", "I-DATE"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
    }

    fn tok(label: usize, start: usize, end: usize) -> TokenTag {
        TokenTag {
            label,
            prob: 0.9,
            start,
            end,
        }
    }

    #[test]
    fn bio_decoding_gives_byte_slices() {
        let text = "In 2004 he was convicted.";
        // "In"(O) " 2004"(B-DATE) " he"(B-EV) " was"(I-EV) " convicted"(I-EV) "."(O)
        let tokens = vec![
            tok(0, 0, 0),
            tok(0, 0, 2),
            tok(3, 2, 7),
            tok(1, 7, 10),
            tok(2, 10, 14),
            tok(2, 14, 24),
            tok(0, 24, 25),
        ];
        let spans = decode_bio(&tokens, &labels(), text);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].label, "DATE");
        assert_eq!(&text[spans[0].start..spans[0].end], "2004");
        assert_eq!(&text[spans[1].start..spans[1].end], "he was convicted");
    }

    #[test]
    fn lenient_i_without_b_opens_a_span() {
        let text = "abc def";
        let spans = decode_bio(&[tok(2, 0, 3), tok(2, 3, 7)], &labels(), text);
        assert_eq!(spans.len(), 1);
        assert_eq!(&text[spans[0].start..spans[0].end], "abc def");
    }

    #[test]
    fn overlapping_window_spans_merge() {
        let a = TagSpan {
            label: "EVIDENCE".into(),
            start: 10,
            end: 30,
            score: 0.8,
        };
        let b = TagSpan {
            label: "EVIDENCE".into(),
            start: 20,
            end: 40,
            score: 0.9,
        };
        let c = TagSpan {
            label: "DATE".into(),
            start: 12,
            end: 16,
            score: 0.7,
        };
        let m = merge_spans(vec![a, b, c]);
        assert_eq!(m.len(), 2);
        assert_eq!((m[0].start, m[0].end), (10, 40));
        assert_eq!(m[1].label, "DATE");
    }

    #[test]
    fn spans_snap_to_char_boundaries() {
        let text = "é fakt";
        // Offsets that cut the two-byte "é" in half.
        let spans = decode_bio(&[tok(1, 1, 6)], &labels(), text);
        assert_eq!(spans.len(), 1);
        assert!(text.is_char_boundary(spans[0].start) && text.is_char_boundary(spans[0].end));
    }
}
