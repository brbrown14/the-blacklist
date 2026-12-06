//! S1 — the relevance gate (`claim-extraction.md` "S1"; `retrieval.md` §6).
//!
//! Input `[card] </s> chunk text`; output `p_relevant`: the chunk contains a
//! concrete extremism-relevant statement, event or affiliation about anyone.
//! A kept chunk goes on to S2–S5 only if `p_relevant ≥ θ₁`. The threshold is
//! set for recall, so the gate skips chunks with plainly nothing and does
//! not pre-judge. Long chunks are scored in overlapping windows inside the
//! classifier and the highest `p_relevant` wins.

use bb_core::card::TargetCard;
use bb_core::inference::{SeqClassifier, SeqInput};
use bb_core::{Error, Result};

/// Label of the positive class in the S1 head.
const RELEVANT: &str = "relevant";

/// The S1 input for one chunk: the card first, the chunk text second. Built
/// by the canonical builder shared with the training data.
#[must_use]
pub fn s1_input(card: &TargetCard, chunk_text: &str) -> SeqInput {
    let (a, b) = crate::teacher::inputs::s1(&card.text, chunk_text);
    SeqInput::pair(a, b)
}

/// `p_relevant` for each chunk text, in input order.
pub async fn score(
    model: &dyn SeqClassifier,
    card: &TargetCard,
    chunk_texts: &[&str],
) -> Result<Vec<f32>> {
    if chunk_texts.is_empty() {
        return Ok(Vec::new());
    }
    let inputs: Vec<SeqInput> = chunk_texts.iter().map(|t| s1_input(card, t)).collect();
    let outputs = model.classify(&inputs).await?;
    if outputs.len() != inputs.len() {
        return Err(Error::internal(format!(
            "S1 returned {} outputs for {} inputs",
            outputs.len(),
            inputs.len()
        )));
    }
    let idx = model
        .info()
        .calibration
        .label_index(0, RELEVANT)
        .unwrap_or(1);
    Ok(outputs
        .iter()
        .map(|o| o.p(0, idx).clamp(0.0, 1.0))
        .collect())
}

/// The gate decision.
#[must_use]
pub fn passes(p_relevant: f32, theta_1: f32) -> bool {
    p_relevant >= theta_1
}

#[cfg(test)]
mod tests {
    use super::*;
    use bb_core::card::{CardFacts, TargetCard};
    use bb_core::enums::EntityKind;
    use bb_core::ids::EntityId;
    use bb_core::inference::fake::FakeRelevance;

    fn card() -> TargetCard {
        TargetCard::render(&CardFacts {
            entity_id: EntityId::new(),
            name: "Example Band".into(),
            kind: EntityKind::Band,
            aliases: vec![],
            country: Some("PL".into()),
            begin_year: Some(1994),
            end_year: None,
            members: vec![],
            labels: vec![],
            namesakes: vec![],
        })
    }

    #[tokio::test]
    async fn fake_gate_separates_relevant_text() {
        let model = FakeRelevance::default();
        let p = score(
            &model,
            &card(),
            &[
                "The singer was convicted over neo-nazi lyrics.",
                "The album has nine tracks and a long intro.",
            ],
        )
        .await
        .unwrap();
        assert!(passes(p[0], 0.5));
        assert!(!passes(p[1], 0.5));
    }
}
