//! `model.evaluate`: the promotion gate P1–P6 (continuous-learning.md).
//!
//! | Check | What it asks |
//! |---|---|
//! | P1 | Candidate ≥ active − 0.01 on every headline metric and better on one; S5 supported precision ≥ 0.95 and S4 trap rate ≤ 0.02 in `reviewed` mode |
//! | P2 | No T3/T4 false positive on reviewed non-serious bands |
//! | P3 | Not more disagreements with review clicks than the active model |
//! | P4 | INT8 agrees with FP32 (≥ 99% of decisions; S2 ≥ 98% identical span sets) |
//! | P5 | Tier churn ≤ `[train] max_churn`; no move in or out of {1, 3, 4} without approval |
//! | P6 | On the sealed test split the candidate is not more than 0.02 worse |
//!
//! Gate mode is `provisional` until the test split holds enough reviewed
//! bands (`[train] min_reference_serious` / `min_reference_other`), then
//! `reviewed`. Outcomes: any failed check rejects the candidate; a
//! `provisional` gate, or any check that could not be verified, leaves it
//! `awaiting_approval`; otherwise it is promoted (`model.promote_auto`).
//! The report is stored under `model_version.metrics.gate`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use bb_core::enums::{ModelStatus, Provider, StageRole};
use bb_core::ids::EntityId;
use bb_core::inference::load::{fetch_artefact, load_scorer, load_stage};
use bb_core::inference::onnx::files;
use bb_core::inference::scorer::FeatureSpec;
use bb_core::inference::{labels, Calibration, ChainModels, SeqInput, TabularModel};
use bb_core::jobs::{kind, priority, queue as queues};
use bb_core::{Error, Result};
use bb_db::queue::{self, JobCtx};
use bb_db::repo::models::{self, ModelVersion};
use bb_db::repo::{audit, card, learning as repo};
use bb_db::Env;
use serde::Serialize;
use serde_json::{json, Value};

use crate::teacher::inputs;

/// Allowed loss on a headline metric against the active model (P1).
const P1_TOLERANCE: f64 = 0.01;
/// Allowed loss on the sealed test split (P6).
const P6_TOLERANCE: f64 = 0.02;
/// Minimum S5 supported precision in `reviewed` mode.
const S5_MIN_SUPPORTED_PRECISION: f64 = 0.95;
/// Maximum S4 trap rate (wrong-subject spans accepted) in `reviewed` mode.
const S4_MAX_TRAP_RATE: f64 = 0.02;
/// Minimum INT8/FP32 agreement (P4).
const P4_MIN_AGREEMENT: f64 = 0.99;
/// Minimum share of identical span sets for S2 (P4).
const P4_MIN_AGREEMENT_S2: f64 = 0.98;
/// Random non-serious bands in the churn sample (P5).
const CHURN_RANDOM: i64 = 2000;
/// Entities re-checked by the stored-claim projection when no projector is set.
const PROJECTION_ENTITIES: usize = 600;
/// Teacher hold-out rows read for the gate.
const MAX_TEACHER_ROWS: i64 = 4000;
/// Reference examples read for the gate.
const MAX_REF_ROWS: i64 = 5000;
/// Items compared by the parity check.
const PARITY_ITEMS: usize = 500;
/// Model batch size used by the gate.
const BATCH: usize = 32;
/// Scorer threshold name for the serious vote, and its default.
const THETA_SERIOUS: &str = "theta_serious";

/// Result of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    /// The check holds.
    Pass,
    /// The check is violated; the candidate is rejected.
    Fail,
    /// The check cannot decide alone; the owner must approve.
    NeedsApproval,
    /// The check could not be run (treated like `NeedsApproval`).
    Skipped,
}

/// One gate check with its evidence.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Check {
    /// `P1` … `P6` (or `artefact`).
    pub id: String,
    /// Result.
    pub status: CheckStatus,
    /// Numbers behind the result.
    pub detail: Value,
}

impl Check {
    fn new(id: &str, status: CheckStatus, detail: Value) -> Self {
        Self {
            id: id.to_owned(),
            status,
            detail,
        }
    }
}

/// Which labels the gate could rely on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GateMode {
    /// Too few reviewed bands: teacher hold-out only, never auto-promote.
    Provisional,
    /// The reference set is large enough.
    Reviewed,
}

impl GateMode {
    /// `provisional` or `reviewed`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Provisional => "provisional",
            Self::Reviewed => "reviewed",
        }
    }
}

/// What the gate decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Activated automatically.
    Promoted,
    /// Waits for the owner.
    AwaitingApproval,
    /// Rejected.
    Rejected,
    /// Not a candidate any more; nothing was done.
    Skipped,
}

/// The gate report stored in `model_version.metrics.gate`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GateReport {
    /// Candidate version.
    pub version: String,
    /// Stage.
    pub stage: String,
    /// Gate mode.
    pub gate_mode: GateMode,
    /// The checks.
    pub checks: Vec<Check>,
    /// The decision.
    pub outcome: Outcome,
    /// When the gate ran (RFC 3339).
    pub evaluated_at: String,
}

/// Gate mode from the size of the sealed test split.
#[must_use]
pub fn gate_mode(test_serious: i64, test_other: i64, min_serious: u32, min_other: u32) -> GateMode {
    if test_serious >= i64::from(min_serious) && test_other >= i64::from(min_other) {
        GateMode::Reviewed
    } else {
        GateMode::Provisional
    }
}

/// The decision for a set of checks. Pure.
#[must_use]
pub fn decide(mode: GateMode, checks: &[Check]) -> Outcome {
    if checks.iter().any(|c| c.status == CheckStatus::Fail) {
        return Outcome::Rejected;
    }
    let open = checks
        .iter()
        .any(|c| matches!(c.status, CheckStatus::NeedsApproval | CheckStatus::Skipped));
    if mode == GateMode::Provisional || open {
        Outcome::AwaitingApproval
    } else {
        Outcome::Promoted
    }
}

// ---------------------------------------------------------------------------
// Evaluation items
// ---------------------------------------------------------------------------

/// A classification item (S1, S3, S4, S5).
#[derive(Debug, Clone, PartialEq)]
pub struct PairItem {
    /// First sequence.
    pub a: String,
    /// Second sequence.
    pub b: String,
    /// Gold label.
    pub gold: String,
    /// Gold polarity (S3 only).
    pub gold2: Option<String>,
    /// Whether the label is a review click (else a teacher label).
    pub click: bool,
}

/// A tagging item (S2).
#[derive(Debug, Clone, PartialEq)]
pub struct TagItem {
    /// Chunk text.
    pub text: String,
    /// Gold EVIDENCE spans (byte offsets).
    pub gold: Vec<(usize, usize)>,
    /// Whether `gold` lists every span of the chunk (precision can be measured).
    pub complete: bool,
}

/// The items of one stage.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StageSet {
    /// Classification items.
    pub pairs: Vec<PairItem>,
    /// Tagging items.
    pub tags: Vec<TagItem>,
}

impl StageSet {
    /// Number of items.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pairs.len() + self.tags.len()
    }

    /// Whether there are no items.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn str_at<'a>(v: &'a Value, pointer: &str) -> Option<&'a str> {
    v.pointer(pointer).and_then(Value::as_str)
}

fn flag(v: &Value, pointer: &str) -> bool {
    v.pointer(pointer).and_then(Value::as_bool).unwrap_or(false)
}

fn span_at(v: &Value) -> Option<(usize, usize)> {
    let s = usize::try_from(v.get("start")?.as_u64()?).ok()?;
    let e = usize::try_from(v.get("end")?.as_u64()?).ok()?;
    (e > s).then_some((s, e))
}

fn pair_at(
    v: &Value,
    pointer: &str,
    gold: &str,
    gold2: Option<&str>,
    click: bool,
) -> Option<PairItem> {
    let p = v.pointer(pointer)?;
    Some(PairItem {
        a: p.get("a")?.as_str()?.to_owned(),
        b: p.get("b")?.as_str()?.to_owned(),
        gold: gold.to_owned(),
        gold2: gold2.map(str::to_owned),
        click,
    })
}

/// Adds the items a finished teacher row (`train_label.located`) gives for
/// `stage`. Pure.
pub fn add_teacher_row(set: &mut StageSet, stage: StageRole, text: &str, located: &Value) {
    let empty = Vec::new();
    let claims = located
        .get("claims")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    match stage {
        StageRole::S1 => {
            if let (true, Some(card), Some(label)) = (
                flag(located, "/s1/use"),
                str_at(located, "/card"),
                str_at(located, "/s1/label"),
            ) {
                set.pairs.push(PairItem {
                    a: card.to_owned(),
                    b: text.to_owned(),
                    gold: label.to_owned(),
                    gold2: None,
                    click: false,
                });
            }
        }
        StageRole::S2 => {
            if flag(located, "/s2/complete") {
                let gold = located
                    .pointer("/s2/spans")
                    .and_then(Value::as_array)
                    .unwrap_or(&empty)
                    .iter()
                    .filter(|s| s.get("label").and_then(Value::as_str) == Some("EVIDENCE"))
                    .filter_map(span_at)
                    .collect();
                set.tags.push(TagItem {
                    text: text.to_owned(),
                    gold,
                    complete: true,
                });
            }
        }
        StageRole::S3 => {
            for c in claims.iter().filter(|c| flag(c, "/use/s3")) {
                if let Some(gold) = str_at(c, "/s3/claim_type") {
                    set.pairs.extend(pair_at(
                        c,
                        "/inputs/s3",
                        gold,
                        str_at(c, "/s3/polarity"),
                        false,
                    ));
                }
            }
        }
        StageRole::S4 => {
            for c in claims.iter().filter(|c| flag(c, "/use/s4")) {
                if let Some(gold) = str_at(c, "/s4/label") {
                    set.pairs
                        .extend(pair_at(c, "/inputs/s4", gold, None, false));
                }
            }
        }
        StageRole::S5 => {
            for c in claims {
                if flag(c, "/use/s5") {
                    if let Some(gold) = str_at(c, "/s5/label") {
                        set.pairs
                            .extend(pair_at(c, "/inputs/s5", gold, None, false));
                    }
                }
                for extra in c
                    .get("s5_extra")
                    .and_then(Value::as_array)
                    .unwrap_or(&empty)
                {
                    if let Some(gold) = extra.get("label").and_then(Value::as_str) {
                        set.pairs.extend(pair_at(extra, "", gold, None, false));
                    }
                }
            }
        }
        StageRole::S6 | StageRole::Scorer => {}
    }
}

/// Adds the items a reference example (`ref_example.labels` / `.inputs`)
/// gives for `stage`. Pure.
pub fn add_ref_example(
    set: &mut StageSet,
    stage: StageRole,
    text: &str,
    labels: &Value,
    example_inputs: &Value,
) {
    match stage {
        StageRole::S1 => {
            if let (true, Some(card), Some(label)) = (
                flag(labels, "/s1/use"),
                str_at(example_inputs, "/card"),
                str_at(labels, "/s1/label"),
            ) {
                set.pairs.push(PairItem {
                    a: card.to_owned(),
                    b: text.to_owned(),
                    gold: label.to_owned(),
                    gold2: None,
                    click: true,
                });
            }
        }
        StageRole::S2 => {
            if flag(labels, "/s2/use") {
                if let Some(span) = labels.pointer("/s2/span").and_then(span_at) {
                    set.tags.push(TagItem {
                        text: text.to_owned(),
                        gold: vec![span],
                        complete: false,
                    });
                }
            }
        }
        StageRole::S3 => {
            if let (true, Some(gold)) = (flag(labels, "/s3/use"), str_at(labels, "/s3/claim_type"))
            {
                set.pairs.extend(pair_at(
                    example_inputs,
                    "/s3",
                    gold,
                    str_at(labels, "/s3/polarity"),
                    true,
                ));
            }
        }
        StageRole::S4 => {
            if let (true, Some(gold)) = (flag(labels, "/s4/use"), str_at(labels, "/s4/label")) {
                set.pairs
                    .extend(pair_at(example_inputs, "/s4", gold, None, true));
            }
        }
        StageRole::S5 => {
            if let (true, Some(gold)) = (flag(labels, "/s5/use"), str_at(labels, "/s5/label")) {
                set.pairs
                    .extend(pair_at(example_inputs, "/s5", gold, None, true));
            }
        }
        StageRole::S6 | StageRole::Scorer => {}
    }
}

/// A model decision for one item.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pred {
    /// Predicted label (classification stages).
    pub label: String,
    /// Predicted polarity (S3).
    pub label2: Option<String>,
    /// Predicted EVIDENCE spans (S2).
    pub spans: Vec<(usize, usize)>,
}

fn label_name(names: &[String], fallback: &[&str], idx: usize) -> String {
    names
        .get(idx)
        .cloned()
        .or_else(|| fallback.get(idx).map(|s| (*s).to_owned()))
        .unwrap_or_else(|| idx.to_string())
}

/// Whether `models` has the model of `stage` loaded.
#[must_use]
pub fn has_stage(models: &ChainModels, stage: StageRole) -> bool {
    match stage {
        StageRole::S1 => models.s1.is_some(),
        StageRole::S2 => models.s2.is_some(),
        StageRole::S3 => models.s3.is_some(),
        StageRole::S4 => models.s4.is_some(),
        StageRole::S5 => models.s5.is_some(),
        StageRole::S6 => models.s6.is_some(),
        StageRole::Scorer => false,
    }
}

/// Runs the model of `stage` over the items: one [`Pred`] per pair item, or
/// per tag item for S2. Only the `bb_core::inference` traits are used.
pub async fn predict(
    models: &ChainModels,
    stage: StageRole,
    set: &StageSet,
    overrides: &BTreeMap<String, f32>,
) -> Result<Vec<Pred>> {
    let missing = || Error::NotFound(format!("no {stage} model is loaded"));
    let mut out = Vec::with_capacity(set.len());
    match stage {
        StageRole::S1 | StageRole::S3 => {
            let model = if stage == StageRole::S1 {
                models.s1.clone()
            } else {
                models.s3.clone()
            }
            .ok_or_else(missing)?;
            let info = model.info();
            let relevant_idx = info.calibration.label_index(0, "relevant").unwrap_or(1);
            let theta = info
                .calibration
                .threshold(labels::theta::S1, overrides, 0.5);
            for batch in set.pairs.chunks(BATCH) {
                let inputs: Vec<SeqInput> = batch
                    .iter()
                    .map(|p| SeqInput::pair(p.a.clone(), p.b.clone()))
                    .collect();
                for o in model.classify(&inputs).await? {
                    if stage == StageRole::S1 {
                        let label = if o.p(0, relevant_idx) >= theta {
                            "relevant"
                        } else {
                            "not_relevant"
                        };
                        out.push(Pred {
                            label: label.to_owned(),
                            ..Pred::default()
                        });
                    } else {
                        let label = o
                            .argmax(0)
                            .map(|(i, _)| label_name(info.head_labels(0), &[], i))
                            .unwrap_or_default();
                        let label2 = if o.heads.len() > 1 {
                            o.argmax(1).map(|(i, _)| {
                                label_name(info.head_labels(1), labels::S3_POLARITY, i)
                            })
                        } else {
                            None
                        };
                        out.push(Pred {
                            label,
                            label2,
                            ..Pred::default()
                        });
                    }
                }
            }
        }
        StageRole::S4 | StageRole::S5 => {
            let (model, fallback) = if stage == StageRole::S4 {
                (models.s4.clone(), labels::S4)
            } else {
                (models.s5.clone(), labels::S5)
            };
            let model = model.ok_or_else(missing)?;
            let info = model.info();
            for batch in set.pairs.chunks(BATCH) {
                let pairs: Vec<(String, String)> =
                    batch.iter().map(|p| (p.a.clone(), p.b.clone())).collect();
                for probs in model.classify_pairs(&pairs).await? {
                    let label = bb_core::inference::argmax(&probs)
                        .map(|(i, _)| label_name(info.head_labels(0), fallback, i))
                        .unwrap_or_default();
                    out.push(Pred {
                        label,
                        ..Pred::default()
                    });
                }
            }
        }
        StageRole::S2 => {
            let model = models.s2.clone().ok_or_else(missing)?;
            for batch in set.tags.chunks(BATCH) {
                let texts: Vec<String> = batch.iter().map(|t| t.text.clone()).collect();
                for spans in model.tag(&texts).await? {
                    let spans = spans
                        .iter()
                        .filter(|s| s.label == "EVIDENCE")
                        .map(|s| (s.start, s.end))
                        .collect();
                    out.push(Pred {
                        spans,
                        ..Pred::default()
                    });
                }
            }
        }
        StageRole::S6 | StageRole::Scorer => {
            return Err(Error::Invalid(format!("{stage} has no gate items")))
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Metrics (pure)
// ---------------------------------------------------------------------------

#[allow(clippy::cast_precision_loss)]
fn ratio(num: usize, den: usize) -> Option<f64> {
    (den > 0).then(|| num as f64 / den as f64)
}

fn f1(precision: Option<f64>, recall: Option<f64>) -> Option<f64> {
    let (p, r) = (precision?, recall?);
    Some(if p + r > 0.0 {
        2.0 * p * r / (p + r)
    } else {
        0.0
    })
}

fn overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Whether a smaller value of the metric is better.
#[must_use]
pub fn lower_is_better(metric: &str) -> bool {
    matches!(metric, "pass_rate" | "trap_rate" | "ece")
}

/// Headline metrics of a stage on a set. A metric without samples is left
/// out. Pure.
#[must_use]
pub fn stage_metrics(stage: StageRole, set: &StageSet, preds: &[Pred]) -> BTreeMap<String, f64> {
    let mut m = BTreeMap::new();
    let mut put = |name: &str, v: Option<f64>| {
        if let Some(v) = v {
            m.insert(name.to_owned(), v);
        }
    };
    let pairs: Vec<(&PairItem, &Pred)> = set.pairs.iter().zip(preds.iter()).collect();
    match stage {
        StageRole::S1 => {
            let gold_pos = pairs.iter().filter(|(i, _)| i.gold == "relevant").count();
            let tp = pairs
                .iter()
                .filter(|(i, p)| i.gold == "relevant" && p.label == "relevant")
                .count();
            let pred_pos = pairs.iter().filter(|(_, p)| p.label == "relevant").count();
            put("recall", ratio(tp, gold_pos));
            put("pass_rate", ratio(pred_pos, pairs.len()));
        }
        StageRole::S2 => {
            let (mut gold_n, mut gold_hit, mut gold_exact) = (0usize, 0usize, 0usize);
            let (mut pred_n, mut pred_hit, mut pred_exact) = (0usize, 0usize, 0usize);
            for (item, pred) in set.tags.iter().zip(preds.iter()) {
                gold_n += item.gold.len();
                gold_hit += item
                    .gold
                    .iter()
                    .filter(|g| pred.spans.iter().any(|p| overlap(*p, **g)))
                    .count();
                gold_exact += item.gold.iter().filter(|g| pred.spans.contains(g)).count();
                if item.complete {
                    pred_n += pred.spans.len();
                    pred_hit += pred
                        .spans
                        .iter()
                        .filter(|p| item.gold.iter().any(|g| overlap(**p, *g)))
                        .count();
                    pred_exact += pred.spans.iter().filter(|p| item.gold.contains(p)).count();
                }
            }
            // No predicted span on complete items is perfect precision.
            let precision = |hit: usize| {
                if pred_n == 0 {
                    Some(1.0)
                } else {
                    ratio(hit, pred_n)
                }
            };
            put(
                "f1_overlap",
                f1(precision(pred_hit), ratio(gold_hit, gold_n)),
            );
            put(
                "f1_exact",
                f1(precision(pred_exact), ratio(gold_exact, gold_n)),
            );
        }
        StageRole::S3 => {
            let classes: BTreeSet<&str> = pairs
                .iter()
                .flat_map(|(i, p)| [i.gold.as_str(), p.label.as_str()])
                .collect();
            let mut sum = 0.0;
            let mut n = 0usize;
            for c in &classes {
                let tp = pairs
                    .iter()
                    .filter(|(i, p)| i.gold == *c && p.label == *c)
                    .count();
                let gold = pairs.iter().filter(|(i, _)| i.gold == *c).count();
                let pred = pairs.iter().filter(|(_, p)| p.label == *c).count();
                if gold == 0 {
                    continue;
                }
                sum += f1(ratio(tp, pred).or(Some(0.0)), ratio(tp, gold)).unwrap_or(0.0);
                n += 1;
            }
            #[allow(clippy::cast_precision_loss)]
            put("macro_f1", (n > 0).then(|| sum / n as f64));
            let with_polarity: Vec<&(&PairItem, &Pred)> = pairs
                .iter()
                .filter(|(i, p)| {
                    i.gold != labels::S3_NONE && i.gold2.is_some() && p.label2.is_some()
                })
                .collect();
            let ok = with_polarity
                .iter()
                .filter(|(i, p)| i.gold2 == p.label2)
                .count();
            put("polarity_accuracy", ratio(ok, with_polarity.len()));
        }
        StageRole::S4 => {
            let ok = pairs.iter().filter(|(i, p)| i.gold == p.label).count();
            let gold_no = pairs.iter().filter(|(i, _)| i.gold == "no").count();
            let trapped = pairs
                .iter()
                .filter(|(i, p)| i.gold == "no" && p.label == "yes")
                .count();
            put("accuracy", ratio(ok, pairs.len()));
            put("trap_rate", ratio(trapped, gold_no));
        }
        StageRole::S5 => {
            let tp = pairs
                .iter()
                .filter(|(i, p)| i.gold == "entailment" && p.label == "entailment")
                .count();
            let pred = pairs
                .iter()
                .filter(|(_, p)| p.label == "entailment")
                .count();
            let gold = pairs.iter().filter(|(i, _)| i.gold == "entailment").count();
            put("supported_precision", ratio(tp, pred));
            put("supported_recall", ratio(tp, gold));
        }
        StageRole::S6 | StageRole::Scorer => {}
    }
    m
}

/// P1 (and, with `tolerance = 0.02` and `need_better = false`, P6): compares
/// the candidate's headline metrics with the active model's. Pure.
#[must_use]
pub fn compare_headlines(
    stage: StageRole,
    mode: GateMode,
    candidate: &BTreeMap<String, f64>,
    active: Option<&BTreeMap<String, f64>>,
    tolerance: f64,
    need_better: bool,
) -> (CheckStatus, Value) {
    let detail = |why: &str| json!({"candidate": candidate, "active": active, "note": why});
    if candidate.is_empty() {
        return (
            CheckStatus::NeedsApproval,
            detail("no evaluation items for this stage"),
        );
    }
    if mode == GateMode::Reviewed {
        if stage == StageRole::S5
            && candidate
                .get("supported_precision")
                .is_some_and(|p| *p < S5_MIN_SUPPORTED_PRECISION)
        {
            return (
                CheckStatus::Fail,
                detail("S5 supported precision is below 0.95"),
            );
        }
        if stage == StageRole::S4
            && candidate
                .get("trap_rate")
                .is_some_and(|r| *r > S4_MAX_TRAP_RATE)
        {
            return (CheckStatus::Fail, detail("S4 trap rate is above 0.02"));
        }
    }
    let Some(active) = active else {
        return (CheckStatus::Pass, detail("no active model to compare with"));
    };
    let mut better = false;
    let mut compared = 0;
    for (name, cand) in candidate {
        let Some(act) = active.get(name) else {
            continue;
        };
        compared += 1;
        let gain = if lower_is_better(name) {
            act - cand
        } else {
            cand - act
        };
        if gain < -tolerance {
            return (
                CheckStatus::Fail,
                detail(&format!(
                    "{name} is more than {tolerance} worse than the active model"
                )),
            );
        }
        if gain > 0.0 {
            better = true;
        }
    }
    if compared == 0 {
        return (
            CheckStatus::NeedsApproval,
            detail("no metric could be compared with the active model"),
        );
    }
    if need_better && !better {
        return (
            CheckStatus::Fail,
            detail("not better than the active model on any headline metric"),
        );
    }
    (CheckStatus::Pass, detail("ok"))
}

/// Items where the prediction differs from a review click. Pure.
#[must_use]
pub fn click_disagreements(stage: StageRole, set: &StageSet, preds: &[Pred]) -> usize {
    if stage == StageRole::S2 {
        set.tags
            .iter()
            .zip(preds.iter())
            .filter(|(item, pred)| {
                item.gold
                    .iter()
                    .any(|g| !pred.spans.iter().any(|p| overlap(*p, *g)))
            })
            .count()
    } else {
        set.pairs
            .iter()
            .zip(preds.iter())
            .filter(|(i, p)| i.click && i.gold != p.label)
            .count()
    }
}

/// Share of items on which two prediction lists agree (P4). For S2 an item
/// agrees when both span sets are identical. Pure.
#[must_use]
pub fn parity(a: &[Pred], b: &[Pred]) -> Option<f64> {
    if a.len() != b.len() {
        return None;
    }
    let same = a
        .iter()
        .zip(b.iter())
        .filter(|(x, y)| x.label == y.label && x.label2 == y.label2 && x.spans == y.spans)
        .count();
    ratio(same, a.len())
}

// ---------------------------------------------------------------------------
// Tier projection (P2, P5)
// ---------------------------------------------------------------------------

/// An end-to-end dry run: the tier each entity would get if `candidate`
/// replaced the active model of `stage` (the other stages stay as they are),
/// without writing anything. The extraction and scoring code owns the pieces
/// needed for it, so the crate root wires an implementation in with
/// [`set_tier_projector`]. Without one, P2 and P5 cannot be verified and the
/// candidate always waits for the owner's approval.
#[async_trait]
pub trait TierProjector: Send + Sync {
    /// Projected effective tiers for `entities`.
    async fn project(
        &self,
        env: &Env,
        candidate: &ChainModels,
        stage: StageRole,
        entities: &[EntityId],
    ) -> Result<Vec<(EntityId, i16)>>;
}

static PROJECTOR: OnceLock<Arc<dyn TierProjector>> = OnceLock::new();

/// Installs the tier projector. Returns `false` when one was already set.
pub fn set_tier_projector(projector: Arc<dyn TierProjector>) -> bool {
    PROJECTOR.set(projector).is_ok()
}

fn serious(tier: i16) -> bool {
    matches!(tier, 1 | 3 | 4)
}

/// P5 from current and projected tiers: `(status, changed, touches {1,3,4})`.
#[must_use]
pub fn churn_check(
    current: &[(EntityId, i16)],
    projected: &HashMap<EntityId, i16>,
    max_churn: f64,
) -> (CheckStatus, usize, bool) {
    let mut changed = 0usize;
    let mut touches = false;
    for (entity, tier) in current {
        if let Some(new) = projected.get(entity) {
            if new != tier {
                changed += 1;
                touches |= serious(*tier) || serious(*new);
            }
        }
    }
    let churn = ratio(changed, current.len()).unwrap_or(0.0);
    let status = if churn > max_churn {
        CheckStatus::Fail
    } else if touches {
        CheckStatus::NeedsApproval
    } else {
        CheckStatus::Pass
    };
    (status, changed, touches)
}

async fn projection_checks(
    env: &Env,
    mode: GateMode,
    candidate: &ChainModels,
    stage: StageRole,
    version: &str,
) -> Result<(Check, Check)> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    let sample = repo::churn_sample(&mut conn, CHURN_RANDOM, version).await?;
    let ref_bands = repo::ref_bands(&mut conn, &["train", "val"]).await?;
    drop(conn);
    if let Some(projector) = PROJECTOR.get() {
        let current: Vec<(EntityId, i16)> = sample.iter().map(|b| (b.entity_id, b.tier)).collect();
        let reviewed_other: Vec<EntityId> = ref_bands
            .iter()
            .filter(|(b, _)| !matches!(b.tier, 3 | 4))
            .map(|(b, _)| b.entity_id)
            .collect();
        let mut ids: Vec<EntityId> = current.iter().map(|(e, _)| *e).collect();
        ids.extend(reviewed_other.iter().copied());
        ids.sort();
        ids.dedup();
        let projected: HashMap<EntityId, i16> = projector
            .project(env, candidate, stage, &ids)
            .await?
            .into_iter()
            .collect();
        let false_positives = reviewed_other
            .iter()
            .filter(|e| projected.get(e).is_some_and(|t| matches!(t, 3 | 4)))
            .count();
        let p2_status = match (false_positives, mode) {
            (0, _) => CheckStatus::Pass,
            (_, GateMode::Reviewed) => CheckStatus::Fail,
            (_, GateMode::Provisional) => CheckStatus::NeedsApproval,
        };
        let p2 = Check::new(
            "P2",
            p2_status,
            json!({"reviewed_non_serious": reviewed_other.len(), "projected_t3_t4": false_positives}),
        );
        let (status, changed, touches) = churn_check(&current, &projected, env.cfg.train.max_churn);
        let p5 = Check::new(
            "P5",
            status,
            json!({"sample": current.len(), "changed": changed, "touches_1_3_4": touches, "max_churn": env.cfg.train.max_churn}),
        );
        return Ok((p2, p5));
    }

    // No projector: re-run the candidate on the stored claims of the sample.
    // A claim the candidate would no longer accept may lower a tier, so this
    // is an upper bound on losses; gains cannot be seen without re-extraction.
    let p2 = Check::new(
        "P2",
        CheckStatus::NeedsApproval,
        json!({"note": "no tier projector installed; not verified"}),
    );
    if !matches!(stage, StageRole::S3 | StageRole::S4 | StageRole::S5) {
        let p5 = Check::new(
            "P5",
            CheckStatus::NeedsApproval,
            json!({"note": "no tier projector installed; not verified"}),
        );
        return Ok((p2, p5));
    }
    let entities: Vec<EntityId> = sample
        .iter()
        .take(PROJECTION_ENTITIES)
        .map(|b| b.entity_id)
        .collect();
    let mut conn = bb_db::acquire(&env.pool).await?;
    let claims = repo::usable_claims(&mut conn, &entities).await?;
    let mut cards: HashMap<EntityId, (String, String)> = HashMap::new();
    let mut set = StageSet::default();
    let mut owners: Vec<EntityId> = Vec::with_capacity(claims.len());
    for c in &claims {
        if let std::collections::hash_map::Entry::Vacant(e) = cards.entry(c.entity_id) {
            let loaded = card::load_card(&mut conn, c.entity_id).await?;
            e.insert((loaded.text, loaded.name));
        }
        let Some((card_text, name)) = cards.get(&c.entity_id) else {
            continue;
        };
        let (start, end) = (
            usize::try_from(c.quote_start).unwrap_or(0),
            usize::try_from(c.quote_end).unwrap_or(0),
        );
        let polarity = inputs::normalise_polarity(&c.claim_type, &c.polarity);
        let (pair, gold) = match stage {
            StageRole::S3 => (
                inputs::s3(card_text, &c.text, start, end),
                c.claim_type.as_str(),
            ),
            StageRole::S4 => (
                inputs::s4(card_text, c.prev_text.as_deref(), &c.text, start, end),
                "yes",
            ),
            _ => (
                inputs::s5(&c.text, start, end, &c.claim_type, polarity, name),
                "entailment",
            ),
        };
        set.pairs.push(PairItem {
            a: pair.0,
            b: pair.1,
            gold: gold.to_owned(),
            gold2: None,
            click: false,
        });
        owners.push(c.entity_id);
    }
    drop(conn);
    let preds = predict(candidate, stage, &set, &env.cfg.chain.thresholds).await?;
    let mut affected: BTreeSet<EntityId> = BTreeSet::new();
    for ((item, pred), owner) in set.pairs.iter().zip(preds.iter()).zip(owners.iter()) {
        if item.gold != pred.label {
            affected.insert(*owner);
        }
    }
    let p5 = Check::new(
        "P5",
        CheckStatus::NeedsApproval,
        json!({
            "note": "stored-claim projection (upper bound on lost claims); gains not verified",
            "entities": entities.len(),
            "claims": set.pairs.len(),
            "entities_with_lost_claims": affected.len(),
            "loss_upper_bound": ratio(affected.len(), entities.len()),
            "max_churn": env.cfg.train.max_churn,
        }),
    );
    Ok((p2, p5))
}

// ---------------------------------------------------------------------------
// Chain stages
// ---------------------------------------------------------------------------

async fn load_candidate(env: &Env, mv: &ModelVersion, provider: Provider) -> Result<ChainModels> {
    let art = mv.artefact();
    let dir = fetch_artefact(
        env.buckets.models.as_ref(),
        &art,
        Path::new(&env.cfg.chain.cache_dir),
    )
    .await?;
    let cfg = env.cfg.chain.clone();
    let (role, version) = (mv.role, mv.version.clone());
    tokio::task::spawn_blocking(move || {
        let mut m = ChainModels::default();
        load_stage(&mut m, role, &version, &dir, provider, &cfg)?;
        Ok(m)
    })
    .await
    .map_err(|e| Error::Internal(format!("model load task: {e}")))?
}

async fn metrics_on(
    models: &ChainModels,
    stage: StageRole,
    set: &StageSet,
    env: &Env,
) -> Result<(Vec<Pred>, BTreeMap<String, f64>)> {
    let preds = predict(models, stage, set, &env.cfg.chain.thresholds).await?;
    let m = stage_metrics(stage, set, &preds);
    Ok((preds, m))
}

async fn chain_checks(env: &Env, mode: GateMode, mv: &ModelVersion) -> Result<Vec<Check>> {
    let stage = mv.role;
    let candidate = match load_candidate(env, mv, Provider::Cpu).await {
        Ok(c) => c,
        Err(e) if e.is_retryable() => return Err(e),
        Err(e) => {
            return Ok(vec![Check::new(
                "artefact",
                CheckStatus::Fail,
                json!({"error": e.to_string()}),
            )])
        }
    };
    let active = env.chain.current();
    let active_loaded = has_stage(&active, stage);

    let mut conn = bb_db::acquire(&env.pool).await?;
    let teacher_rows = repo::teacher_eval_rows(&mut conn, "gate", MAX_TEACHER_ROWS).await?;
    let refs = repo::ref_examples(&mut conn, &["train", "val"], MAX_REF_ROWS).await?;
    let test_refs = if mode == GateMode::Reviewed {
        repo::ref_examples(&mut conn, &["test"], MAX_REF_ROWS).await?
    } else {
        Vec::new()
    };
    drop(conn);

    // P1 items: reviewed mode uses the validation clicks; teacher hold-out
    // rows fill in where clicks cannot (S1/S2 negatives) or are too few.
    let mut headline = StageSet::default();
    if mode == GateMode::Reviewed {
        for r in refs.iter().filter(|r| r.split == "val") {
            add_ref_example(
                &mut headline,
                stage,
                &r.text,
                &r.example.labels,
                &r.example.inputs,
            );
        }
    }
    if mode == GateMode::Provisional
        || matches!(stage, StageRole::S1 | StageRole::S2)
        || headline.len() < 30
    {
        for t in &teacher_rows {
            add_teacher_row(&mut headline, stage, &t.text, &t.located);
        }
    }
    let mut checks = Vec::new();
    let (cand_preds, cand_metrics) = metrics_on(&candidate, stage, &headline, env).await?;
    let active_metrics = if active_loaded {
        Some(metrics_on(&active, stage, &headline, env).await?.1)
    } else {
        None
    };
    let (status, mut detail) = compare_headlines(
        stage,
        mode,
        &cand_metrics,
        active_metrics.as_ref(),
        P1_TOLERANCE,
        true,
    );
    detail["items"] = json!(headline.len());
    checks.push(Check::new("P1", status, detail));

    // P2 and P5.
    let (p2, p5) = projection_checks(env, mode, &candidate, stage, &mv.version).await?;
    checks.push(p2);

    // P3: disagreements with review clicks (train + val).
    let mut clicks = StageSet::default();
    for r in &refs {
        add_ref_example(
            &mut clicks,
            stage,
            &r.text,
            &r.example.labels,
            &r.example.inputs,
        );
    }
    if clicks.is_empty() {
        checks.push(Check::new(
            "P3",
            CheckStatus::Pass,
            json!({"items": 0, "note": "no review clicks for this stage yet"}),
        ));
    } else {
        let cand = click_disagreements(
            stage,
            &clicks,
            &predict(&candidate, stage, &clicks, &env.cfg.chain.thresholds).await?,
        );
        let act = if active_loaded {
            Some(click_disagreements(
                stage,
                &clicks,
                &predict(&active, stage, &clicks, &env.cfg.chain.thresholds).await?,
            ))
        } else {
            None
        };
        let status = if act.is_some_and(|a| cand > a) {
            CheckStatus::NeedsApproval
        } else {
            CheckStatus::Pass
        };
        checks.push(Check::new(
            "P3",
            status,
            json!({"items": clicks.len(), "candidate": cand, "active": act}),
        ));
    }

    // P4: INT8 (CPU provider) against FP32 (CUDA provider).
    let mut parity_set = headline.clone();
    parity_set.pairs.truncate(PARITY_ITEMS);
    parity_set.tags.truncate(PARITY_ITEMS);
    let p4 = match load_candidate(env, mv, Provider::Cuda).await {
        Ok(fp32) => match predict(&fp32, stage, &parity_set, &env.cfg.chain.thresholds).await {
            Ok(fp32_preds) => {
                let n = fp32_preds.len();
                let int8_preds: Vec<Pred> = cand_preds.iter().take(n).cloned().collect();
                let min = if stage == StageRole::S2 {
                    P4_MIN_AGREEMENT_S2
                } else {
                    P4_MIN_AGREEMENT
                };
                match parity(&int8_preds, &fp32_preds) {
                    Some(a) if a >= min => Check::new(
                        "P4",
                        CheckStatus::Pass,
                        json!({"agreement": a, "items": n, "min": min}),
                    ),
                    Some(a) => Check::new(
                        "P4",
                        CheckStatus::Fail,
                        json!({"agreement": a, "items": n, "min": min}),
                    ),
                    None => Check::new(
                        "P4",
                        CheckStatus::Skipped,
                        json!({"note": "no items to compare"}),
                    ),
                }
            }
            Err(e) => Check::new(
                "P4",
                CheckStatus::Skipped,
                json!({"note": "FP32 graph could not be run here", "error": e.to_string()}),
            ),
        },
        Err(e) => Check::new(
            "P4",
            CheckStatus::Skipped,
            json!({"note": "FP32 graph could not be loaded here", "error": e.to_string()}),
        ),
    };
    checks.push(p4);
    checks.push(p5);

    // P6: the sealed test split, reviewed mode only. Only pass/fail and the
    // aggregate go into the registry; the aggregate is also exported.
    if mode == GateMode::Reviewed {
        let mut sealed = StageSet::default();
        for r in &test_refs {
            add_ref_example(
                &mut sealed,
                stage,
                &r.text,
                &r.example.labels,
                &r.example.inputs,
            );
        }
        if sealed.is_empty() {
            checks.push(Check::new(
                "P6",
                CheckStatus::Skipped,
                json!({"note": "no sealed test items for this stage"}),
            ));
        } else {
            let cand = metrics_on(&candidate, stage, &sealed, env).await?.1;
            let act = if active_loaded {
                Some(metrics_on(&active, stage, &sealed, env).await?.1)
            } else {
                None
            };
            let (status, detail) =
                compare_headlines(stage, mode, &cand, act.as_ref(), P6_TOLERANCE, false);
            export_test_run(env, &mv.version, &detail).await;
            checks.push(Check::new(
                "P6",
                status,
                json!({"items": sealed.len(), "passed": status == CheckStatus::Pass}),
            ));
        }
    } else {
        checks.push(Check::new(
            "P6",
            CheckStatus::Skipped,
            json!({"note": "provisional gate: the sealed test split is not used"}),
        ));
    }
    Ok(checks)
}

async fn export_test_run(env: &Env, version: &str, detail: &Value) {
    let key = format!("eval/test_runs/{version}.json");
    let body = serde_json::to_vec_pretty(detail).unwrap_or_default();
    if let Err(e) = env
        .buckets
        .exports
        .put(&key, bytes::Bytes::from(body))
        .await
    {
        tracing::warn!(error = %e, key = %key, "could not export the sealed test aggregate");
    }
}

// ---------------------------------------------------------------------------
// Scorer
// ---------------------------------------------------------------------------

/// Builds the scorer input row from stored assessment features: a JSON
/// object keyed by feature name; numbers are taken as they are, booleans as
/// 0/1, anything missing as 0.
#[must_use]
pub fn feature_vector(spec: &FeatureSpec, features: &Value) -> Vec<f32> {
    spec.features
        .iter()
        .map(|name| match features.get(name) {
            #[allow(clippy::cast_possible_truncation)]
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) as f32,
            Some(Value::Bool(true)) => 1.0,
            _ => 0.0,
        })
        .collect()
}

/// Scorer headline metrics from `(p_serious, reviewed tier)` pairs: recall of
/// T3/T4 at zero false positives, T4 recall at `theta`, and expected
/// calibration error (10 bins). Pure.
#[must_use]
pub fn scorer_metrics(scored: &[(f32, i16)], theta: f32) -> BTreeMap<String, f64> {
    let mut m = BTreeMap::new();
    let serious: Vec<f32> = scored
        .iter()
        .filter(|(_, t)| matches!(t, 3 | 4))
        .map(|(p, _)| *p)
        .collect();
    let others: Vec<f32> = scored
        .iter()
        .filter(|(_, t)| !matches!(t, 3 | 4))
        .map(|(p, _)| *p)
        .collect();
    if !serious.is_empty() {
        let bar = others.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let above = serious.iter().filter(|p| **p > bar).count();
        if let Some(r) = ratio(above, serious.len()) {
            m.insert("serious_recall_at_zero_fp".to_owned(), r);
        }
    }
    let t4: Vec<f32> = scored
        .iter()
        .filter(|(_, t)| *t == 4)
        .map(|(p, _)| *p)
        .collect();
    if let Some(r) = ratio(t4.iter().filter(|p| **p >= theta).count(), t4.len()) {
        m.insert("t4_recall".to_owned(), r);
    }
    if !scored.is_empty() {
        let mut ece = 0.0f64;
        for bin in 0..10u8 {
            let lo = f32::from(bin) / 10.0;
            let hi = f32::from(bin + 1) / 10.0;
            let in_bin: Vec<&(f32, i16)> = scored
                .iter()
                .filter(|(p, _)| *p >= lo && (*p < hi || (bin == 9 && *p <= 1.0)))
                .collect();
            if in_bin.is_empty() {
                continue;
            }
            #[allow(clippy::cast_precision_loss)]
            let n = in_bin.len() as f64;
            let conf: f64 = in_bin.iter().map(|(p, _)| f64::from(*p)).sum::<f64>() / n;
            #[allow(clippy::cast_precision_loss)]
            let acc = in_bin.iter().filter(|(_, t)| matches!(t, 3 | 4)).count() as f64 / n;
            #[allow(clippy::cast_precision_loss)]
            let weight = n / scored.len() as f64;
            ece += weight * (conf - acc).abs();
        }
        m.insert("ece".to_owned(), ece);
    }
    m
}

struct LoadedScorer {
    model: Arc<dyn TabularModel>,
    spec: FeatureSpec,
    theta: f32,
    serious_idx: usize,
}

impl LoadedScorer {
    async fn p_serious(&self, features: &Value) -> Result<f32> {
        let out = self
            .model
            .predict(&feature_vector(&self.spec, features))
            .await?;
        Ok(out.get(self.serious_idx).copied().unwrap_or(0.0))
    }
}

async fn open_scorer(
    env: &Env,
    mv: &ModelVersion,
    model: Option<Arc<dyn TabularModel>>,
) -> Result<LoadedScorer> {
    let store = env.buckets.models.as_ref();
    let spec = FeatureSpec::from_json(
        &store
            .get(&format!("{}{}", mv.artefact_prefix, files::FEATURE_SPEC))
            .await?,
    )?;
    // The scorer's calibration file is optional; without it the serious vote
    // is taken at 0.5.
    let theta = match store
        .get(&format!("{}{}", mv.artefact_prefix, files::CALIBRATION))
        .await
    {
        Ok(bytes) => Calibration::from_json(&bytes).map_or(0.5, |c| {
            c.threshold(THETA_SERIOUS, &env.cfg.chain.thresholds, 0.5)
        }),
        Err(_) => 0.5,
    };
    let model = match model {
        Some(m) => m,
        None => load_scorer(store, &mv.artefact(), &env.cfg.chain).await?,
    };
    let serious_idx = spec
        .outputs
        .iter()
        .position(|o| o == "p_serious")
        .unwrap_or(0);
    Ok(LoadedScorer {
        model,
        spec,
        theta,
        serious_idx,
    })
}

async fn score_bands(
    scorer: &LoadedScorer,
    bands: &[(repo::RefBand, String)],
    split: &str,
) -> Result<Vec<(f32, i16)>> {
    let mut out = Vec::new();
    for (b, s) in bands {
        if s == split {
            out.push((scorer.p_serious(&b.features).await?, b.tier));
        }
    }
    Ok(out)
}

async fn scorer_checks(env: &Env, mode: GateMode, mv: &ModelVersion) -> Result<Vec<Check>> {
    let candidate = match open_scorer(env, mv, None).await {
        Ok(c) => c,
        Err(e) if e.is_retryable() => return Err(e),
        Err(e) => {
            return Ok(vec![Check::new(
                "artefact",
                CheckStatus::Fail,
                json!({"error": e.to_string()}),
            )])
        }
    };
    let mut conn = bb_db::acquire(&env.pool).await?;
    let active_row = models::active_for(&mut conn, StageRole::Scorer).await?;
    let bands = repo::ref_bands(&mut conn, &["train", "val", "test"]).await?;
    let sample = repo::churn_sample(&mut conn, CHURN_RANDOM, &mv.version).await?;
    drop(conn);
    let active = match (active_row, env.scorer.current()) {
        (Some(row), Some(model)) => open_scorer(env, &row, Some(model)).await.ok(),
        _ => None,
    };
    let mut checks = Vec::new();

    // P1 on the validation bands.
    let cand_val = scorer_metrics(
        &score_bands(&candidate, &bands, "val").await?,
        candidate.theta,
    );
    let act_val = match &active {
        Some(a) => Some(scorer_metrics(
            &score_bands(a, &bands, "val").await?,
            a.theta,
        )),
        None => None,
    };
    let (status, detail) = compare_headlines(
        StageRole::Scorer,
        mode,
        &cand_val,
        act_val.as_ref(),
        P1_TOLERANCE,
        true,
    );
    checks.push(Check::new("P1", status, detail));

    // P2: reviewed non-serious bands (train + val) the candidate votes serious.
    let mut false_positives = 0usize;
    let mut reviewed_other = 0usize;
    for (b, split) in &bands {
        if split != "test" && !matches!(b.tier, 3 | 4) {
            reviewed_other += 1;
            if candidate.p_serious(&b.features).await? >= candidate.theta {
                false_positives += 1;
            }
        }
    }
    // The scorer's vote is not the tier (the rules decide), so a vote on a
    // reviewed non-serious band asks for approval instead of rejecting.
    let p2 = if false_positives == 0 {
        CheckStatus::Pass
    } else {
        CheckStatus::NeedsApproval
    };
    checks.push(Check::new(
        "P2",
        p2,
        json!({"reviewed_non_serious": reviewed_other, "serious_votes": false_positives}),
    ));
    checks.push(Check::new(
        "P3",
        CheckStatus::Pass,
        json!({"note": "band labels are covered by P1 and P2 for the scorer"}),
    ));
    checks.push(Check::new(
        "P4",
        CheckStatus::Skipped,
        json!({"note": "the scorer has one graph; its export parity (|dp| <= 1e-5 on parity.jsonl) is checked by the trainer"}),
    ));

    // P5: serious votes that flip on the churn sample.
    let p5 = match &active {
        Some(a) => {
            let mut flips = 0usize;
            for b in &sample {
                let new = candidate.p_serious(&b.features).await? >= candidate.theta;
                let old = a.p_serious(&b.features).await? >= a.theta;
                if new != old {
                    flips += 1;
                }
            }
            let churn = ratio(flips, sample.len()).unwrap_or(0.0);
            let status = if churn > env.cfg.train.max_churn {
                CheckStatus::Fail
            } else if flips > 0 {
                CheckStatus::NeedsApproval
            } else {
                CheckStatus::Pass
            };
            Check::new(
                "P5",
                status,
                json!({"sample": sample.len(), "serious_vote_flips": flips, "max_churn": env.cfg.train.max_churn}),
            )
        }
        None => Check::new(
            "P5",
            CheckStatus::NeedsApproval,
            json!({"note": "no active scorer to compare with"}),
        ),
    };
    checks.push(p5);

    // P6.
    if mode == GateMode::Reviewed {
        let cand = scorer_metrics(
            &score_bands(&candidate, &bands, "test").await?,
            candidate.theta,
        );
        let act = match &active {
            Some(a) => Some(scorer_metrics(
                &score_bands(a, &bands, "test").await?,
                a.theta,
            )),
            None => None,
        };
        let (status, detail) = compare_headlines(
            StageRole::Scorer,
            mode,
            &cand,
            act.as_ref(),
            P6_TOLERANCE,
            false,
        );
        export_test_run(env, &mv.version, &detail).await;
        checks.push(Check::new(
            "P6",
            status,
            json!({"passed": status == CheckStatus::Pass}),
        ));
    } else {
        checks.push(Check::new(
            "P6",
            CheckStatus::Skipped,
            json!({"note": "provisional gate: the sealed test split is not used"}),
        ));
    }
    Ok(checks)
}

// ---------------------------------------------------------------------------
// The handler body
// ---------------------------------------------------------------------------

/// Runs the gate for `version` and applies its outcome: `rejected`,
/// `awaiting_approval`, or activation with a `model.promote_auto` audit entry
/// and a `maint.reextract_plan` job. A version that is not `candidate` or
/// `awaiting_approval` is left alone.
pub async fn evaluate(env: &Env, ctx: &JobCtx, version: &str) -> Result<GateReport> {
    let now = ctx.clock.now();
    let mut conn = bb_db::acquire(&env.pool).await?;
    let mv = models::get_by_version(&mut conn, version)
        .await?
        .ok_or_else(|| Error::NotFound(format!("model {version}")))?;
    let mut test_serious = 0i64;
    let mut test_other = 0i64;
    for (split, is_serious, n) in repo::ref_band_split_counts(&mut conn).await? {
        if split == "test" {
            if is_serious {
                test_serious = n;
            } else {
                test_other = n;
            }
        }
    }
    drop(conn);
    let mode = gate_mode(
        test_serious,
        test_other,
        env.cfg.train.min_reference_serious,
        env.cfg.train.min_reference_other,
    );
    let mut report = GateReport {
        version: mv.version.clone(),
        stage: mv.role.as_str().to_owned(),
        gate_mode: mode,
        checks: Vec::new(),
        outcome: Outcome::Skipped,
        evaluated_at: bb_core::time::rfc3339(now),
    };
    if !matches!(
        mv.status,
        ModelStatus::Candidate | ModelStatus::AwaitingApproval
    ) {
        return Ok(report);
    }
    report.checks = match mv.role {
        StageRole::Scorer => scorer_checks(env, mode, &mv).await?,
        // S6 is a fixed third-party translation bundle: there is nothing to
        // compare, so a new bundle always needs the owner.
        StageRole::S6 => vec![Check::new(
            "P1",
            CheckStatus::NeedsApproval,
            json!({"note": "S6 bundles are approved by the owner"}),
        )],
        _ => chain_checks(env, mode, &mv).await?,
    };
    report.outcome = decide(mode, &report.checks);

    let mut tx = bb_db::begin(&env.pool).await?;
    models::merge_metrics(&mut tx, &mv.version, &json!({"gate": report})).await?;
    match report.outcome {
        Outcome::Rejected => {
            models::set_status(&mut tx, &mv.version, ModelStatus::Rejected, None).await?;
        }
        Outcome::AwaitingApproval => {
            models::set_status(&mut tx, &mv.version, ModelStatus::AwaitingApproval, None).await?;
        }
        Outcome::Promoted => {
            let previous = models::activate(&mut tx, &mv.version, None).await?;
            let entry = audit::AuditEntry::new(audit::actor::system("promotion_gate"), "model.promote_auto")
                .target("model_version", mv.id)
                .payload(json!({"version": mv.version, "stage": mv.role.as_str(), "previous": previous, "gate_mode": mode.as_str()}));
            audit::append(&mut tx, &entry).await?;
            queue::enqueue_singleton(
                &mut tx,
                queues::MAINT,
                kind::MAINT_REEXTRACT_PLAN,
                json!({"v": 1}),
                priority::VERSION_CHANGE,
            )
            .await?;
        }
        Outcome::Skipped => {}
    }
    bb_db::commit(tx).await?;
    let outcome_label = match report.outcome {
        Outcome::Promoted => "promoted",
        Outcome::AwaitingApproval => "awaiting_approval",
        Outcome::Rejected => "rejected",
        Outcome::Skipped => "skipped",
    };
    metrics::counter!("bb_model_gate_total", "stage" => mv.role.as_str(), "outcome" => outcome_label).increment(1);
    tracing::info!(version = %mv.version, mode = mode.as_str(), outcome = outcome_label, "promotion gate finished");
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn pair(gold: &str, click: bool) -> PairItem {
        PairItem {
            a: "a".into(),
            b: "b".into(),
            gold: gold.into(),
            gold2: None,
            click,
        }
    }

    fn pred(label: &str) -> Pred {
        Pred {
            label: label.into(),
            ..Pred::default()
        }
    }

    fn metrics(pairs: &[(&str, f64)]) -> BTreeMap<String, f64> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
    }

    #[test]
    fn modes_and_decisions() {
        assert_eq!(gate_mode(29, 500, 30, 100), GateMode::Provisional);
        assert_eq!(gate_mode(30, 100, 30, 100), GateMode::Reviewed);
        let pass = Check::new("P1", CheckStatus::Pass, json!({}));
        let open = Check::new("P5", CheckStatus::NeedsApproval, json!({}));
        let fail = Check::new("P4", CheckStatus::Fail, json!({}));
        assert_eq!(
            decide(GateMode::Reviewed, std::slice::from_ref(&pass)),
            Outcome::Promoted
        );
        assert_eq!(
            decide(GateMode::Provisional, std::slice::from_ref(&pass)),
            Outcome::AwaitingApproval
        );
        assert_eq!(
            decide(GateMode::Reviewed, &[pass.clone(), open.clone()]),
            Outcome::AwaitingApproval
        );
        assert_eq!(
            decide(GateMode::Provisional, &[pass, open, fail]),
            Outcome::Rejected
        );
    }

    #[test]
    fn s4_and_s5_metrics() {
        let set = StageSet {
            pairs: vec![
                pair("yes", false),
                pair("no", false),
                pair("no", false),
                pair("cannot_tell", false),
            ],
            tags: vec![],
        };
        let preds = vec![pred("yes"), pred("yes"), pred("no"), pred("cannot_tell")];
        let m = stage_metrics(StageRole::S4, &set, &preds);
        assert!((m["accuracy"] - 0.75).abs() < 1e-9);
        assert!((m["trap_rate"] - 0.5).abs() < 1e-9);
        let set = StageSet {
            pairs: vec![
                pair("entailment", false),
                pair("neutral", false),
                pair("entailment", false),
            ],
            tags: vec![],
        };
        let m = stage_metrics(
            StageRole::S5,
            &set,
            &[pred("entailment"), pred("entailment"), pred("neutral")],
        );
        assert!((m["supported_precision"] - 0.5).abs() < 1e-9);
        assert!((m["supported_recall"] - 0.5).abs() < 1e-9);
    }

    #[test]
    fn s2_and_s3_metrics() {
        let set = StageSet {
            pairs: vec![],
            tags: vec![
                TagItem {
                    text: String::new(),
                    gold: vec![(0, 10), (20, 30)],
                    complete: true,
                },
                TagItem {
                    text: String::new(),
                    gold: vec![],
                    complete: true,
                },
            ],
        };
        let preds = vec![
            Pred {
                spans: vec![(0, 10), (40, 50)],
                ..Pred::default()
            },
            Pred::default(),
        ];
        let m = stage_metrics(StageRole::S2, &set, &preds);
        assert!((m["f1_exact"] - 0.5).abs() < 1e-9);
        assert!((m["f1_overlap"] - 0.5).abs() < 1e-9);
        let set = StageSet {
            pairs: vec![pair("lyrics", false), pair("none", false)],
            tags: vec![],
        };
        let m = stage_metrics(StageRole::S3, &set, &[pred("lyrics"), pred("lyrics")]);
        // lyrics: P 0.5, R 1 -> F1 2/3; none: F1 0.
        assert!((m["macro_f1"] - 1.0 / 3.0).abs() < 1e-9);
    }

    #[test]
    fn headline_comparison() {
        let active = metrics(&[("accuracy", 0.90), ("trap_rate", 0.01)]);
        let better = metrics(&[("accuracy", 0.92), ("trap_rate", 0.015)]);
        assert_eq!(
            compare_headlines(
                StageRole::S4,
                GateMode::Reviewed,
                &better,
                Some(&active),
                0.01,
                true
            )
            .0,
            CheckStatus::Pass
        );
        let worse = metrics(&[("accuracy", 0.95), ("trap_rate", 0.019 + 0.011)]);
        assert_eq!(
            compare_headlines(
                StageRole::S4,
                GateMode::Provisional,
                &worse,
                Some(&active),
                0.01,
                true
            )
            .0,
            CheckStatus::Fail
        );
        // Reviewed mode blocks a high trap rate even without an active model.
        assert_eq!(
            compare_headlines(StageRole::S4, GateMode::Reviewed, &worse, None, 0.01, true).0,
            CheckStatus::Fail
        );
        let same = active.clone();
        assert_eq!(
            compare_headlines(
                StageRole::S4,
                GateMode::Reviewed,
                &same,
                Some(&active),
                0.01,
                true
            )
            .0,
            CheckStatus::Fail
        );
        assert_eq!(
            compare_headlines(
                StageRole::S4,
                GateMode::Reviewed,
                &same,
                Some(&active),
                0.02,
                false
            )
            .0,
            CheckStatus::Pass
        );
        assert_eq!(
            compare_headlines(
                StageRole::S4,
                GateMode::Reviewed,
                &BTreeMap::new(),
                None,
                0.01,
                true
            )
            .0,
            CheckStatus::NeedsApproval
        );
        let low = metrics(&[("supported_precision", 0.9)]);
        assert_eq!(
            compare_headlines(StageRole::S5, GateMode::Reviewed, &low, None, 0.01, true).0,
            CheckStatus::Fail
        );
        assert_eq!(
            compare_headlines(StageRole::S5, GateMode::Provisional, &low, None, 0.01, true).0,
            CheckStatus::Pass
        );
    }

    #[test]
    fn clicks_parity_and_churn() {
        let set = StageSet {
            pairs: vec![pair("yes", true), pair("no", true), pair("no", false)],
            tags: vec![],
        };
        assert_eq!(
            click_disagreements(
                StageRole::S4,
                &set,
                &[pred("yes"), pred("yes"), pred("yes")]
            ),
            1
        );
        assert_eq!(
            parity(&[pred("a"), pred("b")], &[pred("a"), pred("c")]),
            Some(0.5)
        );
        assert_eq!(parity(&[pred("a")], &[]), None);

        let e = |n: u128| EntityId(Uuid::from_u128(n));
        let current = vec![(e(1), 0), (e(2), 2), (e(3), 3), (e(4), 0)];
        let unchanged: HashMap<EntityId, i16> = current.iter().copied().collect();
        assert_eq!(
            churn_check(&current, &unchanged, 0.02),
            (CheckStatus::Pass, 0, false)
        );
        let mut moved = unchanged.clone();
        moved.insert(e(3), 2);
        assert_eq!(
            churn_check(&current, &moved, 0.5),
            (CheckStatus::NeedsApproval, 1, true)
        );
        assert_eq!(churn_check(&current, &moved, 0.02).0, CheckStatus::Fail);
    }

    #[test]
    fn items_from_rows() {
        let located = json!({
            "card": "CARD",
            "s1": {"label": "relevant", "use": true},
            "s2": {"complete": true, "spans": [{"label": "EVIDENCE", "start": 3, "end": 9}, {"label": "DATE", "start": 0, "end": 2}]},
            "claims": [{
                "use": {"s2": true, "s3": true, "s4": true, "s5": true},
                "s3": {"claim_type": "lyrics", "polarity": "supports"},
                "s4": {"label": "yes"},
                "s5": {"label": "entailment"},
                "inputs": {"s3": {"a": "c", "b": "x"}, "s4": {"a": "c", "b": "y"}, "s5": {"a": "p", "b": "h"}},
                "s5_extra": [{"a": "p", "b": "h2", "label": "contradiction"}],
            }],
        });
        let mut s = StageSet::default();
        add_teacher_row(&mut s, StageRole::S1, "chunk", &located);
        assert_eq!(
            s.pairs[0],
            PairItem {
                a: "CARD".into(),
                b: "chunk".into(),
                gold: "relevant".into(),
                gold2: None,
                click: false
            }
        );
        let mut s = StageSet::default();
        add_teacher_row(&mut s, StageRole::S2, "chunk", &located);
        assert_eq!(s.tags[0].gold, vec![(3, 9)]);
        let mut s = StageSet::default();
        add_teacher_row(&mut s, StageRole::S5, "chunk", &located);
        assert_eq!(s.pairs.len(), 2);
        assert_eq!(s.pairs[1].gold, "contradiction");

        let labels = json!({"s4": {"label": "no", "use": true}, "s2": {"use": true, "span": {"start": 1, "end": 4}}});
        let example_inputs = json!({"card": "CARD", "s4": {"a": "c", "b": "y"}});
        let mut s = StageSet::default();
        add_ref_example(&mut s, StageRole::S4, "chunk", &labels, &example_inputs);
        assert!(s.pairs[0].click);
        assert_eq!(s.pairs[0].gold, "no");
        let mut s = StageSet::default();
        add_ref_example(&mut s, StageRole::S2, "chunk", &labels, &example_inputs);
        assert!(!s.tags[0].complete);
    }

    #[test]
    fn scorer_numbers() {
        let spec = FeatureSpec {
            format: 1,
            input: "features".into(),
            features: vec!["a".into(), "b".into(), "c".into()],
            outputs: vec!["p_serious".into()],
        };
        assert_eq!(
            feature_vector(&spec, &json!({"a": 2.5, "b": true})),
            vec![2.5, 1.0, 0.0]
        );
        let scored = vec![(0.9, 4), (0.6, 3), (0.2, 3), (0.5, 0), (0.1, 2)];
        let m = scorer_metrics(&scored, 0.5);
        // Two of three serious bands score above the best non-serious band (0.5).
        assert!((m["serious_recall_at_zero_fp"] - 2.0 / 3.0).abs() < 1e-9);
        assert!((m["t4_recall"] - 1.0).abs() < 1e-9);
        assert!(m["ece"] > 0.0);
    }
}
