//! S5 — the NLI verifier, Gate 2 (`verification.md`).
//!
//! The `(premise, hypothesis)` pair is built by the canonical builder shared
//! with the training data (`crate::teacher::inputs::s5`): the premise is the
//! marked span in its chunk window, the hypothesis is the claim rendered as
//! an English sentence about the target. The verdict combines S5's
//! probabilities with S4's decision.
//!
//! DEVIATION: `verification.md` keeps the hypothesis templates in
//! `config/hypotheses.v<n>.toml` and puts the target card in the premise.
//! The training rows are built by `teacher::inputs`, which embeds the
//! templates and has no card in the premise; serving follows it so the two
//! cannot diverge. The template version is `teacher::inputs::INPUT_FORMAT`.

use bb_core::enums::{ClaimPolarity, ClaimType, Verdict};
use bb_core::inference::{ModelInfo, PairClassifier, Probs};
use bb_core::{Error, Result};
use bb_db::repo::analysis::ChunkDoc;
use serde_json::{json, Value};

use super::s4_subject::Subject;
use super::{S4Out, S5Out, Thresholds};
use crate::teacher::inputs;

/// The hypothesis-template version stamp: the `hyp` key of `model_versions`
/// and `analysis_run.hypotheses_version`. A change re-verifies pending
/// claims on the next run.
#[must_use]
pub fn hypotheses_stamp() -> String {
    format!("hyp.{}", inputs::INPUT_FORMAT)
}

/// ID of the template used for a claim type and polarity, e.g.
/// `statement_refutes@in1`.
#[must_use]
pub fn hypothesis_id(claim_type: ClaimType, polarity: ClaimPolarity) -> String {
    let p = inputs::normalise_polarity(claim_type.as_str(), polarity.as_str());
    let form = if p == "refutes" {
        "refutes"
    } else {
        "supports"
    };
    format!("{}_{form}@{}", claim_type.as_str(), inputs::INPUT_FORMAT)
}

/// The S5 input pair for one candidate: `(premise, hypothesis)`.
#[must_use]
pub fn s5_input(
    chunk: &ChunkDoc,
    start: usize,
    end: usize,
    claim_type: ClaimType,
    polarity: ClaimPolarity,
    target_name: &str,
) -> (String, String) {
    inputs::s5(
        &chunk.text,
        start,
        end,
        claim_type.as_str(),
        polarity.as_str(),
        target_name,
    )
}

/// Runs S5 over `(premise, hypothesis)` pairs.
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
            "S5 returned {} outputs for {} inputs",
            out.len(),
            pairs.len()
        )));
    }
    Ok(out)
}

/// `(p_entail, p_neutral, p_contra)` read by label name, falling back to the
/// fixed order.
#[must_use]
pub fn probabilities(info: &ModelInfo, probs: &[f32]) -> (f32, f32, f32) {
    let at = |label: &str, fallback: usize| {
        let idx = info.calibration.label_index(0, label).unwrap_or(fallback);
        probs.get(idx).copied().unwrap_or(0.0)
    };
    (
        at("entailment", 0),
        at("neutral", 1),
        at("contradiction", 2),
    )
}

/// Verdict mapping, first match wins: S4 `no` → `wrong_subject`; S4
/// `cannot_tell` → `unclear`; `p_entail ≥ θ_sup` → `supported`;
/// `p_entail ≤ θ_uns` or `p_contra ≥ θ_con` → `unsupported`; otherwise
/// `unclear`. Also returns the decision margin (infinite when S4 decided).
#[must_use]
pub fn verdict(subject: Subject, p_entail: f32, p_contra: f32, t: &Thresholds) -> (Verdict, f32) {
    match subject {
        Subject::No => return (Verdict::WrongSubject, f32::INFINITY),
        Subject::CannotTell => return (Verdict::Unclear, f32::INFINITY),
        Subject::Yes => {}
    }
    let margin = (p_entail - t.theta_sup)
        .abs()
        .min((p_entail - t.theta_uns).abs())
        .min((p_contra - t.theta_con).abs());
    let v = if p_entail >= t.theta_sup {
        Verdict::Supported
    } else if p_entail <= t.theta_uns || p_contra >= t.theta_con {
        Verdict::Unsupported
    } else {
        Verdict::Unclear
    };
    (v, margin)
}

/// `claim.verify_scores`: the three probabilities, the S4 distribution and
/// the hypothesis used.
#[must_use]
pub fn verify_scores(s5: &S5Out, s4: &S4Out) -> Value {
    json!({
        "p_entail": s5.entail,
        "p_neutral": s5.neutral,
        "p_contra": s5.contra,
        "s4": { "yes": s4.yes, "no": s4.no, "cannot_tell": s4.cannot_tell },
        "hypothesis": s5.hypothesis,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_and_ids() {
        assert_eq!(hypotheses_stamp(), format!("hyp.{}", inputs::INPUT_FORMAT));
        assert!(hypothesis_id(ClaimType::Statement, ClaimPolarity::Refutes)
            .starts_with("statement_refutes@"));
        assert!(hypothesis_id(ClaimType::Statement, ClaimPolarity::Neutral)
            .starts_with("statement_supports@"));
        assert!(hypothesis_id(ClaimType::Denial, ClaimPolarity::Supports)
            .starts_with("denial_refutes@"));
    }

    #[test]
    fn verdict_mapping() {
        let t = Thresholds::default();
        assert_eq!(verdict(Subject::No, 0.99, 0.0, &t).0, Verdict::WrongSubject);
        assert_eq!(
            verdict(Subject::CannotTell, 0.99, 0.0, &t).0,
            Verdict::Unclear
        );
        assert_eq!(verdict(Subject::Yes, 0.95, 0.01, &t).0, Verdict::Supported);
        assert_eq!(verdict(Subject::Yes, 0.1, 0.1, &t).0, Verdict::Unsupported);
        assert_eq!(verdict(Subject::Yes, 0.5, 0.75, &t).0, Verdict::Unsupported);
        let (v, m) = verdict(Subject::Yes, 0.5, 0.1, &t);
        assert_eq!(v, Verdict::Unclear);
        assert!((m - 0.3).abs() < 1e-5);
    }

    #[test]
    fn verify_scores_contract() {
        let s5 = S5Out {
            entail: 0.9,
            neutral: 0.07,
            contra: 0.03,
            hypothesis: "lyrics_supports@in1".into(),
            verdict: "supported".into(),
        };
        let s4 = S4Out {
            yes: 0.8,
            no: 0.1,
            cannot_tell: 0.1,
            alias_in_sentence: true,
        };
        let v = verify_scores(&s5, &s4);
        assert!(
            v["p_entail"].is_number() && v["p_neutral"].is_number() && v["p_contra"].is_number()
        );
        assert!(v["s4"]["yes"].is_number() && v["s4"]["cannot_tell"].is_number());
        assert_eq!(v["hypothesis"], "lyrics_supports@in1");
    }
}
