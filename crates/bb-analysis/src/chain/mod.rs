//! The run-time chain S1–S6 as `analysis.run` uses it
//! (`docs/04-analysis-engine/claim-extraction.md`, Part A).
//!
//! The models themselves are loaded by `bb-worker` into `Env::chain` and are
//! used here only through the `bb_core::inference` traits. This module holds
//! what sits around them: the input builders (one function per stage, so the
//! training export can mirror them exactly), span decoding, decision rules,
//! the per-chunk record written to `run_chunk.stage_outputs`, and the reuse
//! rules of incremental runs.
//!
//! | Stage | Module | Input | Decision |
//! |---|---|---|---|
//! | S1 | [`s1_relevance`] | `(card, chunk)` | `p_relevant ≥ θ₁` |
//! | S2 | [`s2_spans`] | chunk text | spans as byte offsets |
//! | S3 | [`s3_claim`] | `(card, marked context)` | type ≠ `none`, polarity |
//! | S4 | [`s4_subject`] | `(card, previous tail + marked context)` | `yes` / `no` / `cannot_tell` |
//! | S5 | [`s5_verify`] | `(marked context, hypothesis)` | verdict |
//! | S6 | [`s6_translate`] | quote | translation if faithful |
//!
//! The S1, S3, S4 and S5 input strings come from `crate::teacher::inputs`,
//! the single definition shared with the training data.

pub mod card;
pub mod dates;
pub mod s1_relevance;
pub mod s2_spans;
pub mod s3_claim;
pub mod s4_subject;
pub mod s5_verify;
pub mod s6_translate;

use std::collections::BTreeMap;

use bb_core::enums::{Provider, StageRole};
use bb_core::inference::{labels, ChainModels};
use bb_core::text::{ceil_char_boundary, floor_char_boundary};
use bb_core::version::ModelVersions;
use bb_db::repo::analysis::ChunkDoc;
use serde::{Deserialize, Serialize};

/// Span label of an evidence span.
pub const EVIDENCE: &str = "EVIDENCE";
/// Span label of a speaker.
pub const SPEAKER: &str = "SPEAKER";
/// Span label of a related entity.
pub const REL_ENTITY: &str = "REL_ENTITY";
/// Span label of a date expression.
pub const DATE: &str = "DATE";

/// Opening marker around the evidence span in S3, S4 and S5 inputs.
pub const MARK_OPEN: &str = "⟨e⟩";
/// Closing marker.
pub const MARK_CLOSE: &str = "⟨/e⟩";

/// Reasons a span was dropped, as written to `stage_outputs.spans[].dropped`.
pub mod dropped {
    /// S2: shorter than the minimum length.
    pub const TOO_SHORT: &str = "too_short";
    /// S2: longer than the maximum length.
    pub const TOO_LONG: &str = "too_long";
    /// S2: beyond the per-chunk cap of evidence spans.
    pub const OVER_CAP: &str = "over_cap";
    /// S3: the most likely class is `none`.
    pub const TYPE_NONE: &str = "type_none";
    /// S3: the chosen type is below `theta_type`.
    pub const TYPE_BELOW_THRESHOLD: &str = "type_below_threshold";
    /// S4: about another entity; not stored for the target (ADR A-11).
    pub const SUBJECT_NO: &str = "subject_no";
    /// Gate 1 failed: a bug in span decoding.
    pub const QUOTE_INVARIANT: &str = "quote_invariant";
    /// A stored claim with the same key exists.
    pub const DUPLICATE: &str = "duplicate";
    /// The span is inside, or contains, a stored claim's span.
    pub const CONTAINED: &str = "contained";

    /// The stage that produced a drop reason (2–4), or 9 for reasons that
    /// arise after the stages (Gate 1, de-duplication).
    #[must_use]
    pub fn stage(reason: &str) -> u8 {
        match reason {
            TOO_SHORT | TOO_LONG | OVER_CAP => 2,
            TYPE_NONE | TYPE_BELOW_THRESHOLD => 3,
            SUBJECT_NO => 4,
            _ => 9,
        }
    }
}

// ---------------------------------------------------------------------------
// Thresholds
// ---------------------------------------------------------------------------

/// The calibrated thresholds of one chain, with `[chain.thresholds]`
/// overrides applied.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    /// S1 relevance gate.
    pub theta_1: f32,
    /// S3 minimum probability of the chosen type (0 = argmax only).
    pub theta_type: f32,
    /// S4 minimum `yes` probability.
    pub theta_subject: f32,
    /// S5: `p_entail ≥` this → `supported`.
    pub theta_sup: f32,
    /// S5: `p_entail ≤` this → `unsupported`.
    pub theta_uns: f32,
    /// S5: `p_contra ≥` this → `unsupported`.
    pub theta_con: f32,
    /// S6 faithfulness (bge-m3 cosine of quote and translation).
    pub theta_tr: f32,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            theta_1: 0.5,
            theta_type: 0.0,
            theta_subject: 0.5,
            theta_sup: 0.9,
            theta_uns: 0.2,
            theta_con: 0.7,
            theta_tr: 0.80,
        }
    }
}

impl Thresholds {
    /// Reads each threshold from the override map, then from the stage's
    /// `calibration.json`, then from the defaults above.
    #[must_use]
    pub fn from_chain(chain: &ChainModels, overrides: &BTreeMap<String, f32>) -> Self {
        let d = Self::default();
        let over = |name: &str, default: f32| overrides.get(name).copied().unwrap_or(default);
        let mut t = Self {
            theta_1: over(labels::theta::S1, d.theta_1),
            theta_type: over(labels::theta::S3_TYPE, d.theta_type),
            theta_subject: over(labels::theta::S4_YES, d.theta_subject),
            theta_sup: over(labels::theta::S5_SUPPORTED, d.theta_sup),
            theta_uns: over(labels::theta::S5_UNSUPPORTED, d.theta_uns),
            theta_con: over(labels::theta::S5_CONTRADICTION, d.theta_con),
            theta_tr: over(labels::theta::S6_FAITHFUL, d.theta_tr),
        };
        if let Some(m) = &chain.s1 {
            t.theta_1 = m
                .info()
                .calibration
                .threshold(labels::theta::S1, overrides, d.theta_1);
        }
        if let Some(m) = &chain.s3 {
            t.theta_type =
                m.info()
                    .calibration
                    .threshold(labels::theta::S3_TYPE, overrides, d.theta_type);
        }
        if let Some(m) = &chain.s4 {
            t.theta_subject =
                m.info()
                    .calibration
                    .threshold(labels::theta::S4_YES, overrides, d.theta_subject);
        }
        if let Some(m) = &chain.s5 {
            let c = &m.info().calibration;
            t.theta_sup = c.threshold(labels::theta::S5_SUPPORTED, overrides, d.theta_sup);
            t.theta_uns = c.threshold(labels::theta::S5_UNSUPPORTED, overrides, d.theta_uns);
            t.theta_con = c.threshold(labels::theta::S5_CONTRADICTION, overrides, d.theta_con);
        }
        t
    }
}

// ---------------------------------------------------------------------------
// run_chunk.stage_outputs
// ---------------------------------------------------------------------------

/// S1 result of a chunk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct S1Out {
    /// `p_relevant`.
    pub p: f32,
    /// S1 version that produced it.
    pub version: String,
}

/// S3 result of a span.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct S3Out {
    /// Chosen claim type, or `none`.
    #[serde(rename = "type")]
    pub claim_type: String,
    /// Calibrated probability of the chosen type (`extract_confidence`).
    pub p_type: f32,
    /// Polarity after normalisation (`disavowal`, `denial` → `refutes`;
    /// `accusation_only` → `supports`).
    pub polarity: String,
    /// Probability of the polarity head's most likely class.
    pub p_polarity: f32,
    /// Distance between the two most likely types.
    #[serde(default)]
    pub margin: f32,
    /// Full distribution of the type head.
    #[serde(default)]
    pub types: BTreeMap<String, f32>,
    /// Full distribution of the polarity head.
    #[serde(default)]
    pub polarities: BTreeMap<String, f32>,
}

/// S4 distribution of a span.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct S4Out {
    /// The span is about the target.
    pub yes: f32,
    /// The span is about another entity.
    pub no: f32,
    /// Cannot be decided from the context shown.
    pub cannot_tell: f32,
    /// Whether a target alias occurs in the span's sentence(s). Decides
    /// between "another entity" and "same-name entity" for S4 = `no`.
    #[serde(default)]
    pub alias_in_sentence: bool,
}

/// S5 result of a span.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct S5Out {
    /// `p_entail`.
    pub entail: f32,
    /// `p_neutral`.
    pub neutral: f32,
    /// `p_contra`.
    pub contra: f32,
    /// Hypothesis template ID.
    pub hypothesis: String,
    /// Verdict (`supported`, `unsupported`, `wrong_subject`, `unclear`).
    pub verdict: String,
}

/// A `SPEAKER`, `REL_ENTITY` or `DATE` span.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuxSpan {
    /// Start byte in the chunk text.
    pub start: usize,
    /// End byte (exclusive).
    pub end: usize,
    /// Span label.
    pub label: String,
    /// Mean token probability.
    pub score: f32,
}

/// One `EVIDENCE` span and what each stage said about it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpanOut {
    /// Start byte in the chunk text.
    pub start: usize,
    /// End byte (exclusive).
    pub end: usize,
    /// Always `EVIDENCE`.
    pub label: String,
    /// Mean token probability (S2).
    pub score: f32,
    /// S3 result.
    #[serde(default)]
    pub s3: Option<S3Out>,
    /// S4 result.
    #[serde(default)]
    pub s4: Option<S4Out>,
    /// S5 result.
    #[serde(default)]
    pub s5: Option<S5Out>,
    /// `None`, or why the candidate was dropped (see [`dropped`]).
    #[serde(default)]
    pub dropped: Option<String>,
    /// Attached `SPEAKER` span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<AuxSpan>,
    /// Attached `REL_ENTITY` span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel_entity: Option<AuxSpan>,
    /// Attached `DATE` span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<AuxSpan>,
}

impl SpanOut {
    /// A fresh evidence span with no stage results.
    #[must_use]
    pub fn evidence(start: usize, end: usize, score: f32) -> Self {
        Self {
            start,
            end,
            label: EVIDENCE.to_owned(),
            score,
            s3: None,
            s4: None,
            s5: None,
            dropped: None,
            speaker: None,
            rel_entity: None,
            date: None,
        }
    }

    /// Whether the span is still a candidate.
    #[must_use]
    pub fn live(&self) -> bool {
        self.dropped.is_none()
    }
}

/// The JSON stored in `run_chunk.stage_outputs`.
///
/// Contract with the learning loop (uncertainty sampling): `s1.p`,
/// `s1.version`, `spans[].{start, end, label, score, s3, s4, s5, dropped}`
/// and `min_margin`. The other keys are this crate's own bookkeeping for
/// incremental runs.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StageOutputs {
    /// S1 result.
    #[serde(default)]
    pub s1: Option<S1Out>,
    /// Evidence spans, in text order.
    #[serde(default)]
    pub spans: Vec<SpanOut>,
    /// Smallest absolute distance between a stage probability used for a
    /// decision on this chunk and its threshold (lower = more uncertain).
    #[serde(default)]
    pub min_margin: Option<f32>,
    /// Every `SPEAKER`, `REL_ENTITY` and `DATE` span S2 returned.
    #[serde(default)]
    pub aux_spans: Vec<AuxSpan>,
    /// Whether S2 ran on the chunk.
    #[serde(default)]
    pub s2_done: bool,
    /// Stage versions (and `hyp`) these results were computed with.
    #[serde(default)]
    pub versions: BTreeMap<String, String>,
    /// Hash of the target card these results were computed with.
    #[serde(default)]
    pub card_hash: String,
    /// Whether every result was taken from an earlier run.
    #[serde(default)]
    pub cached: bool,
    /// Ambiguous lexicon terms found in the chunk (they are not counted in
    /// `chunk.lexicon_hits`).
    #[serde(default)]
    pub ambiguous_hits: u32,
}

// ---------------------------------------------------------------------------
// Incremental reuse
// ---------------------------------------------------------------------------

/// How much of a chunk's earlier stage results can be reused (A-19; cache
/// key per stage: stage version, card hash, chunk). A promotion of a stage
/// invalidates that stage and the stages after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reuse {
    /// Nothing: run S1 onward.
    None,
    /// S1 is current.
    S1,
    /// S1 and S2 are current.
    S2,
    /// S1–S3 are current.
    S3,
    /// S1–S4 are current; only S5 (model or hypothesis templates) changed.
    S4,
    /// Everything is current: no stage runs, the claims already exist.
    All,
}

impl Reuse {
    /// Number of the last reusable stage (0–5).
    #[must_use]
    pub const fn level(self) -> u8 {
        match self {
            Self::None => 0,
            Self::S1 => 1,
            Self::S2 => 2,
            Self::S3 => 3,
            Self::S4 => 4,
            Self::All => 5,
        }
    }
}

/// Compares the versions a chunk's stored results were computed with against
/// the current ones (`current` includes the `hyp` stamp).
#[must_use]
pub fn reuse_level(cached: &StageOutputs, current: &ModelVersions, card_hash: &str) -> Reuse {
    if cached.card_hash.is_empty() || cached.card_hash != card_hash || cached.versions.is_empty() {
        return Reuse::None;
    }
    let old = ModelVersions(cached.versions.clone());
    let hyp_same = old.0.get("hyp") == current.0.get("hyp");
    match old.first_changed_stage(current) {
        Some(StageRole::S1) => Reuse::None,
        Some(StageRole::S2) => Reuse::S1,
        Some(StageRole::S3) => Reuse::S2,
        Some(StageRole::S4) => Reuse::S3,
        Some(StageRole::S5) => Reuse::S4,
        // S6 only translates stored quotes; a new S6 does not change claims.
        Some(StageRole::S6 | StageRole::Scorer) | None => {
            if hyp_same {
                Reuse::All
            } else {
                Reuse::S4
            }
        }
    }
}

/// Prepares stored outputs for a partial re-run: results of stages after
/// `reuse` are cleared, and spans dropped by a stage after `reuse` become
/// candidates again.
#[must_use]
pub fn apply_reuse(mut cached: StageOutputs, reuse: Reuse) -> StageOutputs {
    let level = reuse.level();
    if level == 0 {
        cached.s1 = None;
    }
    if level < 2 {
        cached.spans.clear();
        cached.aux_spans.clear();
        cached.s2_done = false;
    }
    if level < 5 {
        for span in &mut cached.spans {
            if span
                .dropped
                .as_deref()
                .is_some_and(|r| dropped::stage(r) <= level)
            {
                continue;
            }
            span.dropped = None;
            if level < 3 {
                span.s3 = None;
            }
            if level < 4 {
                span.s4 = None;
            }
            span.s5 = None;
        }
        cached.min_margin = None;
    }
    cached.cached = level == 5;
    cached
}

/// One kept chunk on its way through the chain.
#[derive(Debug, Clone)]
pub struct ChunkState {
    /// The chunk with its text and document facts.
    pub doc: ChunkDoc,
    /// Stage results so far.
    pub out: StageOutputs,
    /// What was reused from an earlier run.
    pub reuse: Reuse,
    /// `p_relevant ≥ θ₁`.
    pub gated_in: bool,
    /// S1 was computed in this run (to be stored in `chunk_relevance`).
    pub s1_fresh: bool,
    /// Provider that produced the results.
    pub provider: Option<Provider>,
    /// The injection-pattern regex matched the chunk text.
    pub injection_suspect: bool,
    /// The chunk was created after the previous run's watermark.
    pub is_new: bool,
}

impl ChunkState {
    /// Whether S2–S5 have work to do on this chunk.
    #[must_use]
    pub fn needs_extraction(&self) -> bool {
        self.gated_in && self.reuse != Reuse::All
    }

    /// Folds a decision margin into `min_margin`.
    pub fn note_margin(&mut self, margin: f32) {
        note_margin(&mut self.out.min_margin, margin);
    }
}

/// Folds `|p − θ|` into a running minimum.
pub fn note_margin(slot: &mut Option<f32>, margin: f32) {
    if !margin.is_finite() {
        return;
    }
    let m = margin.abs();
    *slot = Some(slot.map_or(m, |cur| cur.min(m)));
}

// ---------------------------------------------------------------------------
// Text windows
// ---------------------------------------------------------------------------

/// Characters per bge-m3 token in a chunk, used to turn the token budgets of
/// the docs ("±150 tokens") into character windows without a tokenizer.
#[must_use]
pub fn chars_per_token(text: &str, token_count: i16) -> f32 {
    if token_count <= 0 {
        return 4.0;
    }
    #[allow(clippy::cast_precision_loss)]
    let chars = text.chars().count() as f32;
    (chars / f32::from(token_count)).clamp(1.5, 8.0)
}

/// Character budget for a number of tokens in this chunk.
#[must_use]
pub fn token_budget_chars(text: &str, token_count: i16, tokens: usize) -> usize {
    let per = chars_per_token(text, token_count);
    // Truncation is intended: a budget in whole characters.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let n = (per * tokens as f32).floor() as usize;
    n.max(1)
}

/// Byte index `n` characters before `idx` (0 when the text is shorter).
#[must_use]
pub fn back_chars(text: &str, idx: usize, n: usize) -> usize {
    let idx = floor_char_boundary(text, idx);
    if n == 0 {
        return idx;
    }
    text[..idx]
        .char_indices()
        .rev()
        .nth(n - 1)
        .map_or(0, |(i, _)| i)
}

/// Byte index `n` characters after `idx` (the text length when shorter).
#[must_use]
pub fn fwd_chars(text: &str, idx: usize, n: usize) -> usize {
    let idx = ceil_char_boundary(text, idx);
    text[idx..]
        .char_indices()
        .nth(n)
        .map_or(text.len(), |(i, _)| idx + i)
}

/// The last `n` characters of a text.
#[must_use]
pub fn tail_chars(text: &str, n: usize) -> &str {
    &text[back_chars(text, text.len(), n)..]
}

/// `left ⟨e⟩span⟨/e⟩ right` with at most `left_chars` / `right_chars`
/// characters of context from the same text. Offsets that do not fall on a
/// character boundary are snapped outward.
#[must_use]
pub fn marked_window(
    text: &str,
    start: usize,
    end: usize,
    left_chars: usize,
    right_chars: usize,
) -> String {
    let start = floor_char_boundary(text, start.min(text.len()));
    let end = ceil_char_boundary(text, end.min(text.len())).max(start);
    let from = back_chars(text, start, left_chars);
    let to = fwd_chars(text, end, right_chars);
    let mut out = String::with_capacity(to - from + MARK_OPEN.len() + MARK_CLOSE.len());
    out.push_str(&text[from..start]);
    out.push_str(MARK_OPEN);
    out.push_str(&text[start..end]);
    out.push_str(MARK_CLOSE);
    out.push_str(&text[end..to]);
    out
}

/// Byte ranges of sentences, covering the whole text. A sentence ends after
/// `.`, `!`, `?` or `…` followed by whitespace, after a CJK full stop, or at
/// a newline. Coarse on purpose: it only groups spans.
#[must_use]
pub fn sentence_bounds(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let end = i + c.len_utf8();
        let boundary = match c {
            '\n' | '。' | '！' | '？' => true,
            '.' | '!' | '?' | '…' => chars.peek().is_none_or(|(_, next)| next.is_whitespace()),
            _ => false,
        };
        if boundary {
            push_sentence(text, &mut out, start, end);
            start = end;
        }
    }
    push_sentence(text, &mut out, start, text.len());
    out
}

/// Adds `[start, end)` as a sentence; a whitespace-only piece is joined to
/// the sentence before it so the ranges stay contiguous.
fn push_sentence(text: &str, out: &mut Vec<(usize, usize)>, start: usize, end: usize) {
    if end <= start {
        return;
    }
    let blank = text.get(start..end).is_none_or(|s| s.trim().is_empty());
    match out.last_mut() {
        Some(last) if blank => last.1 = end,
        _ => out.push((start, end)),
    }
}

/// The byte range of the sentence(s) a span overlaps.
#[must_use]
pub fn sentence_range_of(sentences: &[(usize, usize)], start: usize, end: usize) -> (usize, usize) {
    let mut lo = start;
    let mut hi = end;
    for (s, e) in sentences {
        if *e > start && *s < end {
            lo = lo.min(*s);
            hi = hi.max(*e);
        }
    }
    (lo, hi)
}

/// Collapses whitespace and clips to `max_chars` characters (field values
/// taken from spans: speaker names, related-entity names).
#[must_use]
pub fn clean_field(s: &str, max_chars: usize) -> String {
    let squashed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    squashed.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn versions(s3: &str, hyp: &str) -> ModelVersions {
        let mut v = ModelVersions::new();
        v.set(StageRole::S1, "s1@a");
        v.set(StageRole::S2, "s2@a");
        v.set(StageRole::S3, s3);
        v.set(StageRole::S4, "s4@a");
        v.set(StageRole::S5, "s5@a");
        v.set_hypotheses(hyp);
        v
    }

    fn cached(v: &ModelVersions) -> StageOutputs {
        let mut span = SpanOut::evidence(0, 20, 0.9);
        span.s3 = Some(S3Out {
            claim_type: "conviction".into(),
            p_type: 0.9,
            polarity: "supports".into(),
            p_polarity: 0.8,
            margin: 0.7,
            types: BTreeMap::new(),
            polarities: BTreeMap::new(),
        });
        span.s4 = Some(S4Out {
            yes: 0.9,
            no: 0.05,
            cannot_tell: 0.05,
            alias_in_sentence: true,
        });
        span.s5 = Some(S5Out {
            entail: 0.95,
            neutral: 0.03,
            contra: 0.02,
            hypothesis: "h".into(),
            verdict: "supported".into(),
        });
        let mut short = SpanOut::evidence(30, 35, 0.5);
        short.dropped = Some(dropped::TOO_SHORT.to_owned());
        let mut none = SpanOut::evidence(40, 80, 0.5);
        none.dropped = Some(dropped::TYPE_NONE.to_owned());
        StageOutputs {
            s1: Some(S1Out {
                p: 0.9,
                version: "s1@a".into(),
            }),
            spans: vec![span, short, none],
            min_margin: Some(0.05),
            aux_spans: Vec::new(),
            s2_done: true,
            versions: v.0.clone(),
            card_hash: "card".into(),
            cached: false,
            ambiguous_hits: 0,
        }
    }

    #[test]
    fn reuse_levels() {
        let v = versions("s3@a", "h1");
        let c = cached(&v);
        assert_eq!(reuse_level(&c, &v, "card"), Reuse::All);
        assert_eq!(reuse_level(&c, &v, "other card"), Reuse::None);
        assert_eq!(reuse_level(&c, &versions("s3@b", "h1"), "card"), Reuse::S2);
        assert_eq!(reuse_level(&c, &versions("s3@a", "h2"), "card"), Reuse::S4);
        let mut v6 = v.clone();
        v6.set(StageRole::S6, "s6@new");
        assert_eq!(reuse_level(&c, &v6, "card"), Reuse::All);
        assert_eq!(
            reuse_level(&StageOutputs::default(), &v, "card"),
            Reuse::None
        );
    }

    #[test]
    fn apply_reuse_clears_later_stages_only() {
        let v = versions("s3@a", "h1");
        let after_s3_promotion = apply_reuse(cached(&v), Reuse::S2);
        assert!(after_s3_promotion.s1.is_some());
        assert!(after_s3_promotion.s2_done);
        assert_eq!(after_s3_promotion.spans.len(), 3);
        assert!(
            after_s3_promotion.spans[0].s3.is_none() && after_s3_promotion.spans[0].s5.is_none()
        );
        // The S2 drop stays, the S3 drop is undone.
        assert_eq!(
            after_s3_promotion.spans[1].dropped.as_deref(),
            Some(dropped::TOO_SHORT)
        );
        assert!(after_s3_promotion.spans[2].dropped.is_none());

        let after_template_change = apply_reuse(cached(&v), Reuse::S4);
        assert!(
            after_template_change.spans[0].s3.is_some()
                && after_template_change.spans[0].s4.is_some()
        );
        assert!(after_template_change.spans[0].s5.is_none());
        assert_eq!(
            after_template_change.spans[2].dropped.as_deref(),
            Some(dropped::TYPE_NONE)
        );

        let nothing = apply_reuse(cached(&v), Reuse::None);
        assert!(nothing.s1.is_none() && nothing.spans.is_empty() && !nothing.s2_done);

        let all = apply_reuse(cached(&v), Reuse::All);
        assert!(all.cached);
        assert!(all.spans[0].s5.is_some());
    }

    #[test]
    fn stage_outputs_contract_shape() {
        let v = versions("s3@a", "h1");
        let json = serde_json::to_value(cached(&v)).unwrap();
        assert!(json["s1"]["p"].is_number());
        assert_eq!(json["s1"]["version"], "s1@a");
        let span = &json["spans"][0];
        assert_eq!(span["label"], "EVIDENCE");
        assert_eq!(span["s3"]["type"], "conviction");
        assert!(span["s3"]["p_type"].is_number() && span["s3"]["p_polarity"].is_number());
        assert!(span["s4"]["yes"].is_number() && span["s4"]["cannot_tell"].is_number());
        assert_eq!(span["s5"]["verdict"], "supported");
        assert!(span["s5"]["entail"].is_number() && span["s5"]["contra"].is_number());
        assert!(span["dropped"].is_null());
        assert_eq!(json["spans"][1]["dropped"], "too_short");
        assert!(json["min_margin"].is_number());
        let back: StageOutputs = serde_json::from_value(json).unwrap();
        assert_eq!(back.spans.len(), 3);
    }

    #[test]
    fn windows_respect_char_boundaries() {
        let text = "Zażółć gęślą jaźń. Ёлка стоит. Τέλος.";
        let start = text.find("gęślą").unwrap();
        let end = start + "gęślą".len();
        let w = marked_window(text, start, end, 3, 4);
        assert_eq!(w, "łć ⟨e⟩gęślą⟨/e⟩ jaź");
        assert_eq!(back_chars(text, 0, 5), 0);
        assert_eq!(fwd_chars(text, text.len(), 5), text.len());
        assert_eq!(tail_chars(text, 6), "Τέλος.");
        // Offsets inside a multi-byte character are snapped, never panic.
        let inside = text.find('ż').unwrap() + 1;
        let w = marked_window(text, inside, inside + 1, 0, 0);
        assert!(w.starts_with(MARK_OPEN) && w.ends_with(MARK_CLOSE));
    }

    #[test]
    fn sentences_cover_the_text() {
        let text = "First one. Second one!\nThird without end";
        let s = sentence_bounds(text);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0], (0, 10));
        assert_eq!(s.last().unwrap().1, text.len());
        let mut pos = 0;
        for (a, b) in &s {
            assert_eq!(*a, pos);
            pos = *b;
        }
        let (lo, hi) = sentence_range_of(&s, 12, 15);
        assert_eq!(&text[lo..hi], " Second one!\n");
    }

    #[test]
    fn margins_keep_the_minimum() {
        let mut m = None;
        note_margin(&mut m, 0.4);
        note_margin(&mut m, -0.1);
        note_margin(&mut m, f32::NAN);
        assert!((m.unwrap() - 0.1).abs() < 1e-6);
    }
}
