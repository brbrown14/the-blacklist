//! S4 — subject attribution (`claim-extraction.md` "S4").
//!
//! Input pair: (`card`, `preceding context ⟨e⟩ span ⟨/e⟩ right context`).
//! Output `yes` / `no` / `cannot_tell`.
//!
//! - `yes`: the candidate goes on.
//! - `cannot_tell`: stored; S5 forces the verdict `unclear`.
//! - `no`: see [`Subject::No`] and the run handler. When a target alias is
//!   in the span's sentence the candidate is stored as `wrong_subject` (the
//!   same-name signal entity resolution monitors); otherwise it is not
//!   stored for the target and the cross-reference rule applies.

use std::collections::BTreeSet;

use bb_core::card::TargetCard;
use bb_core::ids::EntityId;
use bb_core::inference::{ModelInfo, PairClassifier, Probs};
use bb_core::text::match_form;
use bb_core::{Error, Result};
use bb_db::repo::analysis::{ChunkDoc, MentionSpan};

use super::card::Target;
use super::{sentence_bounds, sentence_range_of, S4Out};

/// Where a target alias occurs relative to the span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AliasWhere {
    /// In the span's sentence(s).
    Sentence,
    /// Elsewhere in the chunk.
    Chunk,
    /// Only in the document title.
    Title,
    /// Nowhere in what S4 sees.
    None,
}

impl AliasWhere {
    /// Marker value.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Sentence => "sentence",
            Self::Chunk => "chunk",
            Self::Title => "title",
            Self::None => "none",
        }
    }
}

/// The extra features S4 gets as text markers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubjectMarkers {
    /// Where a target alias occurs.
    pub target_alias: AliasWhere,
    /// Whether a same-name entity (NOT THE TARGET) is mentioned in the chunk.
    pub not_target_alias: bool,
    /// Distinct other entities the gazetteer found in the chunk.
    pub other_mentions: usize,
    /// Other entities mentioned in the span's sentence(s).
    pub others_in_sentence: Vec<EntityId>,
}

fn overlaps(m: &MentionSpan, lo: usize, hi: usize) -> bool {
    let start = usize::try_from(m.start).unwrap_or(0);
    let end = usize::try_from(m.end).unwrap_or(0);
    start < hi && end > lo
}

/// Computes the markers for one span. `mentions` are the mentions of this
/// chunk only.
#[must_use]
pub fn markers(
    target: &Target,
    chunk: &ChunkDoc,
    mentions: &[MentionSpan],
    start: usize,
    end: usize,
) -> SubjectMarkers {
    let sentences = sentence_bounds(&chunk.text);
    let (lo, hi) = sentence_range_of(&sentences, start, end);
    let tid = target.id();

    let in_sentence = mentions
        .iter()
        .any(|m| m.entity_id == tid && overlaps(m, lo, hi))
        || chunk
            .text
            .get(lo..hi)
            .is_some_and(|s| target.named_in(&match_form(s)));
    let target_alias = if in_sentence {
        AliasWhere::Sentence
    } else if mentions.iter().any(|m| m.entity_id == tid)
        || target.named_in(&match_form(&chunk.text))
    {
        AliasWhere::Chunk
    } else if chunk
        .doc_title
        .as_deref()
        .is_some_and(|t| target.named_in(&match_form(t)))
    {
        AliasWhere::Title
    } else {
        AliasWhere::None
    };

    let others: BTreeSet<EntityId> = mentions
        .iter()
        .filter(|m| m.entity_id != tid)
        .map(|m| m.entity_id)
        .collect();
    let others_in_sentence: BTreeSet<EntityId> = mentions
        .iter()
        .filter(|m| m.entity_id != tid && overlaps(m, lo, hi))
        .map(|m| m.entity_id)
        .collect();

    SubjectMarkers {
        target_alias,
        not_target_alias: others.iter().any(|e| target.namesakes.contains(e)),
        other_mentions: others.len(),
        others_in_sentence: others_in_sentence.into_iter().collect(),
    }
}

/// The S4 input pair for one span: the card first; the tail of the preceding
/// chunk and the marked context second. Built by the canonical builder
/// shared with the training data (`crate::teacher::inputs::s4`).
///
/// DEVIATION: the doc appends the alias / mention markers to the input as
/// text. The training rows do not carry them, so they are not part of the
/// model input; [`markers`] still decides how an S4 `no` is handled and
/// feeds the cross-reference rule.
#[must_use]
pub fn s4_input(card: &TargetCard, chunk: &ChunkDoc, start: usize, end: usize) -> (String, String) {
    crate::teacher::inputs::s4(
        &card.text,
        chunk.prev_text.as_deref(),
        &chunk.text,
        start,
        end,
    )
}

/// Runs S4; one distribution per pair.
pub async fn classify(
    model: &dyn PairClassifier,
    pairs: &[(String, String)],
) -> Result<Vec<Probs>> {
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    let out = model.classify_pairs(pairs).await?;
    if out.len() != pairs.len() {
        return Err(Error::internal(format!(
            "S4 returned {} outputs for {} inputs",
            out.len(),
            pairs.len()
        )));
    }
    Ok(out)
}

/// The S4 decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    /// About the target.
    Yes,
    /// About another entity.
    No,
    /// Cannot be decided from the context shown.
    CannotTell,
}

/// The decision from a stored or fresh distribution: `yes` when it is the
/// most likely class and reaches `theta_subject`; `no` when that is the most
/// likely class; otherwise `cannot_tell`.
#[must_use]
pub fn decide(out: &S4Out, theta_subject: f32) -> Subject {
    if out.yes >= out.no && out.yes >= out.cannot_tell && out.yes >= theta_subject {
        Subject::Yes
    } else if out.no > out.yes && out.no >= out.cannot_tell {
        Subject::No
    } else {
        Subject::CannotTell
    }
}

/// Reads the distribution by label name (falling back to the fixed order
/// `yes`, `no`, `cannot_tell`) and returns the record, the decision and the
/// decision margin.
#[must_use]
pub fn interpret(
    info: &ModelInfo,
    probs: &[f32],
    theta_subject: f32,
    alias_in_sentence: bool,
) -> (S4Out, Subject, f32) {
    let at = |label: &str, fallback: usize| {
        let idx = info.calibration.label_index(0, label).unwrap_or(fallback);
        probs.get(idx).copied().unwrap_or(0.0)
    };
    let out = S4Out {
        yes: at("yes", 0),
        no: at("no", 1),
        cannot_tell: at("cannot_tell", 2),
        alias_in_sentence,
    };
    let subject = decide(&out, theta_subject);
    let mut sorted = [out.yes, out.no, out.cannot_tell];
    sorted.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    let margin = (out.yes - theta_subject).abs().min(sorted[0] - sorted[1]);
    (out, subject, margin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions() {
        let o = |yes, no, cannot_tell| S4Out {
            yes,
            no,
            cannot_tell,
            alias_in_sentence: false,
        };
        assert_eq!(decide(&o(0.9, 0.05, 0.05), 0.5), Subject::Yes);
        assert_eq!(decide(&o(0.45, 0.3, 0.25), 0.5), Subject::CannotTell);
        assert_eq!(decide(&o(0.1, 0.8, 0.1), 0.5), Subject::No);
        assert_eq!(decide(&o(0.1, 0.3, 0.6), 0.5), Subject::CannotTell);
    }

    #[tokio::test]
    async fn fake_subject_reads_the_context() {
        use bb_core::inference::fake::FakeSubject;
        let model = FakeSubject::default();
        let card = "TARGET: Example Band | band | PL | 1994–".to_owned();
        let probs = classify(
            &model,
            &[
                (
                    card.clone(),
                    "⟨e⟩Example Band played a nazi festival.⟨/e⟩".to_owned(),
                ),
                (card, "⟨e⟩They played a nazi festival.⟨/e⟩".to_owned()),
            ],
        )
        .await
        .unwrap();
        let (a, sa, _) = interpret(model.info(), &probs[0], 0.5, true);
        assert_eq!(sa, Subject::Yes);
        assert!(a.alias_in_sentence);
        let (_, sb, m) = interpret(model.info(), &probs[1], 0.5, false);
        assert_eq!(sb, Subject::CannotTell);
        assert!(m >= 0.0);
    }
}
