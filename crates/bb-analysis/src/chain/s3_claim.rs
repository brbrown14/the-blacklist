//! S3 — claim type and polarity (`claim-extraction.md` "S3").
//!
//! Heads: `claim_type` (the 12 types plus `none`) and `polarity`. The full
//! distribution of each head is kept. Argmax `none` drops the candidate;
//! `extract_confidence` is the calibrated probability of the chosen type.

use std::collections::BTreeMap;

use bb_core::card::TargetCard;
use bb_core::enums::{ClaimPolarity, ClaimType};
use bb_core::inference::{labels, ModelInfo, SeqClassifier, SeqInput, SeqOutput};
use bb_core::{Error, Result};
use bb_db::repo::analysis::ChunkDoc;

use super::{dropped, S3Out};

/// The S3 input for one span: `(card, left ⟨e⟩ span ⟨/e⟩ right)`, built by
/// the canonical builder shared with the training data
/// (`crate::teacher::inputs::s3`), so serving and training cannot diverge.
///
/// Note: `bb_core::inference::fake::FakeClaimClassifier` classifies the
/// *first* segment, which here is the card; with the fake chain S3 therefore
/// returns `none` unless the fake is changed to read the second segment.
#[must_use]
pub fn s3_input(card: &TargetCard, chunk: &ChunkDoc, start: usize, end: usize) -> SeqInput {
    let (a, b) = crate::teacher::inputs::s3(&card.text, &chunk.text, start, end);
    SeqInput::pair(a, b)
}

/// Runs S3; one output per input.
pub async fn classify(model: &dyn SeqClassifier, inputs: &[SeqInput]) -> Result<Vec<SeqOutput>> {
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    let out = model.classify(inputs).await?;
    if out.len() != inputs.len() {
        return Err(Error::internal(format!(
            "S3 returned {} outputs for {} inputs",
            out.len(),
            inputs.len()
        )));
    }
    Ok(out)
}

/// Polarity normalisation: `disavowal` and `denial` → `refutes`;
/// `accusation_only` → `supports`.
#[must_use]
pub const fn normalise_polarity(claim_type: ClaimType, polarity: ClaimPolarity) -> ClaimPolarity {
    match claim_type {
        ClaimType::Disavowal | ClaimType::Denial => ClaimPolarity::Refutes,
        ClaimType::AccusationOnly => ClaimPolarity::Supports,
        _ => polarity,
    }
}

/// What S3 decided for one span.
#[derive(Debug, Clone, PartialEq)]
pub struct S3Decision {
    /// The record for `stage_outputs`.
    pub out: S3Out,
    /// The chosen type, when the candidate survives.
    pub claim_type: Option<ClaimType>,
    /// Normalised polarity.
    pub polarity: ClaimPolarity,
    /// Drop reason, if any.
    pub dropped: Option<&'static str>,
    /// Smallest distance of a probability used here to its decision boundary.
    pub decision_margin: f32,
}

fn distribution(labels: &[String], probs: &[f32]) -> BTreeMap<String, f32> {
    labels
        .iter()
        .zip(probs.iter())
        .map(|(l, p)| (l.clone(), *p))
        .collect()
}

/// Turns the two head distributions into a decision.
#[must_use]
pub fn interpret(info: &ModelInfo, output: &SeqOutput, theta_type: f32) -> S3Decision {
    let type_labels = info.head_labels(0);
    let empty: Vec<f32> = Vec::new();
    let type_probs = output.heads.first().unwrap_or(&empty);
    let (idx, p_type) = output.argmax(0).unwrap_or((usize::MAX, 0.0));
    let label = type_labels
        .get(idx)
        .map_or(labels::S3_NONE, String::as_str)
        .to_owned();
    let second = type_probs
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != idx)
        .map(|(_, p)| *p)
        .fold(0.0_f32, f32::max);
    let margin = (p_type - second).max(0.0);

    let pol_labels = info.head_labels(1);
    let pol_probs = output.heads.get(1).unwrap_or(&empty);
    let (pol_idx, p_polarity) = output.argmax(1).unwrap_or((usize::MAX, 0.0));
    let raw_polarity: ClaimPolarity = pol_labels
        .get(pol_idx)
        .and_then(|l| l.parse().ok())
        .unwrap_or(ClaimPolarity::Neutral);

    let parsed: Option<ClaimType> = if label == labels::S3_NONE {
        None
    } else {
        label.parse().ok()
    };
    let polarity = parsed.map_or(raw_polarity, |t| normalise_polarity(t, raw_polarity));

    let mut decision_margin = margin;
    let dropped = if parsed.is_none() {
        Some(dropped::TYPE_NONE)
    } else if p_type < theta_type {
        Some(dropped::TYPE_BELOW_THRESHOLD)
    } else {
        None
    };
    if parsed.is_some() && theta_type > 0.0 {
        decision_margin = decision_margin.min((p_type - theta_type).abs());
    }

    S3Decision {
        out: S3Out {
            claim_type: label,
            p_type,
            polarity: polarity.as_str().to_owned(),
            p_polarity,
            margin,
            types: distribution(type_labels, type_probs),
            polarities: distribution(pol_labels, pol_probs),
        },
        claim_type: if dropped.is_none() { parsed } else { None },
        polarity,
        dropped,
        decision_margin,
    }
}

/// Reads a stored S3 record back (reused results of an earlier run).
#[must_use]
pub fn from_stored(out: &S3Out) -> Option<(ClaimType, ClaimPolarity)> {
    let t: ClaimType = out.claim_type.parse().ok()?;
    let p: ClaimPolarity = out.polarity.parse().unwrap_or(ClaimPolarity::Neutral);
    Some((t, normalise_polarity(t, p)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bb_core::inference::fake::FakeClaimClassifier;

    #[tokio::test]
    async fn fake_types_and_polarity() {
        let model = FakeClaimClassifier::default();
        // Segment order of `teacher::inputs::s3`: target card, then context.
        let inputs = vec![
            SeqInput::pair("card", "The singer was convicted over neo-nazi lyrics."),
            SeqInput::pair("card", "The band denied being a nazi band."),
            SeqInput::pair("card", "The album has nine tracks."),
        ];
        let out = classify(&model, &inputs).await.unwrap();
        let a = interpret(model.info(), &out[0], 0.5);
        assert_eq!(a.claim_type, Some(ClaimType::Conviction));
        assert_eq!(a.polarity, ClaimPolarity::Supports);
        assert!(a.dropped.is_none());
        assert!((a.out.p_type - 0.9).abs() < 1e-6);
        assert_eq!(a.out.types.len(), 13);
        let b = interpret(model.info(), &out[1], 0.5);
        assert_eq!(b.claim_type, Some(ClaimType::Denial));
        assert_eq!(b.polarity, ClaimPolarity::Refutes);
        let c = interpret(model.info(), &out[2], 0.5);
        assert_eq!(c.dropped, Some(dropped::TYPE_NONE));
        assert_eq!(c.out.claim_type, "none");
        let d = interpret(model.info(), &out[0], 0.95);
        assert_eq!(d.dropped, Some(dropped::TYPE_BELOW_THRESHOLD));
        assert!(d.claim_type.is_none());
    }

    #[test]
    fn polarity_normalisation() {
        assert_eq!(
            normalise_polarity(ClaimType::Disavowal, ClaimPolarity::Supports),
            ClaimPolarity::Refutes
        );
        assert_eq!(
            normalise_polarity(ClaimType::AccusationOnly, ClaimPolarity::Neutral),
            ClaimPolarity::Supports
        );
        assert_eq!(
            normalise_polarity(ClaimType::Statement, ClaimPolarity::Refutes),
            ClaimPolarity::Refutes
        );
    }
}
