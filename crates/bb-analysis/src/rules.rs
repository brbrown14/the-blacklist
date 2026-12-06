//! The hard rules HR-00 … HR-99 (`docs/04-analysis-engine/scoring.md`).
//!
//! [`evaluate`] is a pure function of the usable claims, the association
//! features, the coverage context and the scorer's proposal. It returns the
//! tier, the cited claims, the confidence and a full trace. Thresholds come
//! from `config/rules.v1.toml` ([`Ruleset`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use bb_core::enums::{ClaimRole, ClaimType, ReputationTier};
use bb_core::ids::ClaimId;
use bb_core::time::PartialDate;
use bb_core::version::RULESET_VERSION;
use bb_core::{Error, Result, Tier};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::features::{
    is_accusation, is_after, is_concrete, is_explicit, is_refuting_statement, is_scene, is_tie,
    qualifies, rule_date, ScoreContext, ScoringClaim,
};
use crate::graph::{Association, GraphRules};
use crate::scorer::{model_tier, ModelOutput};

// ---------------------------------------------------------------------------
// Ruleset
// ---------------------------------------------------------------------------

/// `[qualifying]`: which sources may count in an eligibility rule (HR-10).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualifyingRules {
    /// Qualifying reputations.
    pub reputations: Vec<ReputationTier>,
    /// Minimum domain weight.
    pub min_weight: f64,
}

/// `[hr30]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hr30Rules {
    /// Imagery claims must come from this many documents.
    pub min_imagery_docs: usize,
    /// Concrete claims must span this many qualifying groups.
    pub min_qualifying_groups: usize,
}

/// `[hr40]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hr40Rules {
    /// (b) scene claims needed.
    pub scene_min_claims: usize,
    /// (b) distinct related entities or dates needed.
    pub scene_min_distinct: usize,
    /// (b) documents needed.
    pub scene_min_docs: usize,
    /// (d) qualifying scene claims needed.
    pub structural_scene_min_claims: usize,
    /// (d) structural links needed.
    pub structural_min: u32,
}

/// `[hr50]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hr50Rules {
    /// (b) accusations needed.
    pub accusation_min_claims: usize,
    /// (b) qualifying groups needed.
    pub accusation_min_groups: usize,
}

/// `[hr60]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hr60Rules {
    /// Hop-1 aggregate that fires the rule.
    pub assoc_1hop_min: f64,
    /// Contribution a neighbour needs to count.
    pub neighbour_min_contribution: f64,
    /// Neighbours needed at that contribution.
    pub neighbours_min: usize,
}

/// `[hr99]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hr99Rules {
    /// `wrong_subject` verdicts in a run that raise the alarm.
    pub wrong_subject_alarm: u32,
}

/// `[cited]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CitedRules {
    /// Most decisive claims.
    pub max_decisive: usize,
    /// Most supporting claims.
    pub max_supporting: usize,
    /// Most context claims.
    pub max_context: usize,
}

/// `[confidence]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct ConfidenceRules {
    /// Weight of the independence term.
    pub w_ind: f64,
    /// Weight of the reputation term.
    pub w_rep: f64,
    /// Weight of the margin term.
    pub w_margin: f64,
    /// Weight of the coverage term.
    pub w_cov: f64,
    /// Weight of the review term.
    pub w_rev: f64,
    /// Qualifying groups that give full independence.
    pub ind_groups_full: f64,
    /// Distance from `p_hi` that gives a full margin.
    pub margin_span: f64,
    /// Margin term in rules-only mode.
    pub margin_rules_only: f64,
    /// Connectors that give full coverage.
    pub cov_connectors_full: f64,
    /// Coverage factor without a profile document.
    pub cov_no_profile_factor: f64,
    /// Penalty when a denial exists.
    pub penalty_denial: f64,
    /// Penalty when model and rules disagree.
    pub penalty_disagreement: f64,
    /// Penalty for same-name entities.
    pub penalty_same_name: f64,
    /// Penalty for a weakly extracted decisive claim.
    pub penalty_low_extract: f64,
    /// Extraction confidence below which that penalty applies.
    pub low_extract_threshold: f64,
    /// Cap for T2 by association only.
    pub assoc_only_cap: f64,
    /// T0 factor after a short-circuited run with few documents.
    pub t0_short_circuit_factor: f64,
    /// "Few documents" for that factor.
    pub t0_short_circuit_min_docs: u32,
}

/// `[model]`: scorer thresholds used when `calibration.json` lacks one.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRules {
    /// Default `p_hi`.
    pub p_hi_default: f64,
    /// Default `θ_explicit`.
    pub theta_explicit_default: f64,
    /// Default `p_lo`.
    pub p_lo_default: f64,
}

/// The typed `config/rules.v<n>.toml`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ruleset {
    /// Must equal `bb_core::version::RULESET_VERSION`.
    pub ruleset_version: i32,
    /// HR-10.
    pub qualifying: QualifyingRules,
    /// HR-30.
    pub hr30: Hr30Rules,
    /// HR-40.
    pub hr40: Hr40Rules,
    /// HR-50.
    pub hr50: Hr50Rules,
    /// HR-60.
    pub hr60: Hr60Rules,
    /// HR-99.
    pub hr99: Hr99Rules,
    /// Citation limits.
    pub cited: CitedRules,
    /// Confidence.
    pub confidence: ConfidenceRules,
    /// Scorer defaults.
    pub model: ModelRules,
    /// Graph propagation.
    pub graph: GraphRules,
}

impl Ruleset {
    /// Parses a ruleset and checks its version.
    pub fn from_toml(text: &str) -> Result<Self> {
        let rs: Self = toml::from_str(text).map_err(|e| Error::Invalid(format!("ruleset: {e}")))?;
        if rs.ruleset_version != RULESET_VERSION {
            return Err(Error::Invalid(format!(
                "ruleset: file has ruleset_version {}, this build expects {RULESET_VERSION}",
                rs.ruleset_version
            )));
        }
        Ok(rs)
    }

    /// The ruleset compiled into the crate.
    pub fn builtin() -> Result<Self> {
        Self::from_toml(include_str!("../../../config/rules.v1.toml"))
    }

    /// Loads `<config_dir>/<file>`; the compiled-in ruleset when the file
    /// does not exist.
    pub fn load(config_dir: &Path, file: &str) -> Result<Self> {
        let path = config_dir.join(file);
        if path.is_file() {
            Self::from_toml(&std::fs::read_to_string(&path)?)
        } else {
            tracing::warn!(path = %path.display(), "ruleset file not found; using the compiled-in ruleset");
            Self::builtin()
        }
    }
}

// ---------------------------------------------------------------------------
// Outcome
// ---------------------------------------------------------------------------

/// Which part of HR-40 fired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hr40Variant {
    /// (a) with a `member_org_membership` claim.
    MemberOrg,
    /// (a) with a `conviction` claim.
    Conviction,
    /// (b) repeated scene claims.
    RepeatedScene,
    /// (c) explicit content from a single qualifying group.
    SingleSource,
    /// (d) scene claims with structural confirmation.
    SceneStructural,
}

impl Hr40Variant {
    /// Letter used in the trace.
    #[must_use]
    pub const fn letter(self) -> &'static str {
        match self {
            Self::MemberOrg | Self::Conviction => "a",
            Self::RepeatedScene => "b",
            Self::SingleSource => "c",
            Self::SceneStructural => "d",
        }
    }
}

/// Which part of HR-50 fired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hr50Variant {
    /// (a) a concrete claim from a qualifying group.
    DirectConcern,
    /// (b) repeated accusations.
    RepeatedAccusations,
}

/// Result of HR-90.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disavowal {
    /// No qualifying disavowal, or no T3/T4 eligibility.
    None,
    /// Tier set to 1.
    Applied,
    /// No disavowal has a date.
    Undated,
    /// A concrete claim is dated after the disavowal.
    Contradicted,
    /// A concrete claim cannot be placed before or after the disavowal.
    Unresolved,
}

impl Disavowal {
    /// Trace / trajectory name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Applied => "applied",
            Self::Undated => "undated",
            Self::Contradicted => "contradicted",
            Self::Unresolved => "unresolved",
        }
    }
}

/// What the rules decided.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleOutcome {
    /// The tier.
    pub tier: Tier,
    /// The scorer's proposal (`ceiling` in rules-only mode).
    pub model_tier: Tier,
    /// Lowest tier the rules allow.
    pub floor: u8,
    /// Highest tier the rules allow.
    pub ceiling: u8,
    /// HR-30 fired.
    pub hr30: bool,
    /// HR-40 variant that fired.
    pub hr40: Option<Hr40Variant>,
    /// HR-50 variant that fired.
    pub hr50: Option<Hr50Variant>,
    /// HR-60 fired.
    pub hr60: bool,
    /// HR-85 fired.
    pub hr85: bool,
    /// HR-90 result.
    pub disavowal: Disavowal,
    /// The disavowal HR-90 looked at.
    pub disavowal_claim: Option<ClaimId>,
    /// Its year.
    pub disavowal_year: Option<i32>,
    /// A usable denial exists (HR-95).
    pub denial: bool,
    /// Usable claims that fired no rule (HR-75).
    pub leads: usize,
    /// T2 rests on association alone.
    pub assoc_only: bool,
    /// HR-99.
    pub review_reasons: Vec<String>,
    /// Cited claims with their role, in display order.
    pub cited: Vec<(ClaimId, ClaimRole)>,
    /// Confidence in [0, 1].
    pub confidence: f32,
    /// `rule_trace.confidence_terms`.
    pub confidence_terms: Value,
    /// `rule_trace.rules`.
    pub trace: Vec<Value>,
    /// IDs of the rules that fired (for metrics).
    pub fired: Vec<&'static str>,
}

impl RuleOutcome {
    /// Keys of the public basis sentences for this outcome
    /// (`[basis]` of the summary templates).
    #[must_use]
    pub fn basis_keys(&self) -> Vec<&'static str> {
        let mut keys: Vec<&'static str> = Vec::new();
        match self.tier.value() {
            4 => keys.push("t4_explicit"),
            3 => keys.push(match self.hr40 {
                Some(Hr40Variant::MemberOrg) => "t3_member_org_membership",
                Some(Hr40Variant::Conviction) => "t3_member_conviction",
                Some(Hr40Variant::RepeatedScene) => "t3_repeated_scene",
                Some(Hr40Variant::SingleSource) => "t3_single_source",
                Some(Hr40Variant::SceneStructural) => "t3_scene_structural",
                None => "t4_explicit",
            }),
            2 => {
                match self.hr50 {
                    Some(Hr50Variant::DirectConcern) => keys.push("t2_direct_concern"),
                    Some(Hr50Variant::RepeatedAccusations) => keys.push("t2_repeated_accusations"),
                    None => {}
                }
                if self.hr60 || keys.is_empty() {
                    keys.push("t2_association");
                }
            }
            1 => keys.push("t1_disavowal"),
            _ => keys.push(if self.leads > 0 {
                "t0_leads_only"
            } else {
                "t0_no_evidence"
            }),
        }
        if self.denial && self.tier != Tier::T0 {
            keys.push("denial_noted");
        }
        keys
    }

    /// Claims cited with a role.
    #[must_use]
    pub fn cited_with(&self, role: ClaimRole) -> Vec<ClaimId> {
        self.cited
            .iter()
            .filter(|(_, r)| *r == role)
            .map(|(id, _)| *id)
            .collect()
    }
}

const fn tier_of(n: u8) -> Tier {
    match n {
        0 => Tier::T0,
        1 => Tier::T1,
        2 => Tier::T2,
        3 => Tier::T3,
        _ => Tier::T4,
    }
}

fn tier_u8(t: Tier) -> u8 {
    u8::try_from(t.value()).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Best first: qualifying, higher weight, approved, earlier date, ID.
fn best_first<'a>(mut claims: Vec<&'a ScoringClaim>, rs: &Ruleset) -> Vec<&'a ScoringClaim> {
    claims.sort_by(|a, b| {
        let qa = qualifies(a, &rs.qualifying);
        let qb = qualifies(b, &rs.qualifying);
        qb.cmp(&qa)
            .then(
                b.weight
                    .partial_cmp(&a.weight)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(b.approved().cmp(&a.approved()))
            .then_with(|| match (rule_date(a), rule_date(b)) {
                (Some(x), Some(y)) => x.date.cmp(&y.date),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then(a.id.cmp(&b.id))
    });
    claims
}

fn group_set<'a>(claims: &[&'a ScoringClaim]) -> BTreeSet<&'a str> {
    claims
        .iter()
        .map(|c| c.independence_group.as_str())
        .collect()
}

fn ids(claims: &[&ScoringClaim]) -> Vec<String> {
    claims.iter().map(|c| c.id.to_string()).collect()
}

fn push_unique<'a>(set: &mut Vec<&'a ScoringClaim>, c: &'a ScoringClaim) {
    if !set.iter().any(|x| x.id == c.id) {
        set.push(c);
    }
}

fn scene_key(c: &ScoringClaim) -> String {
    if let Some(id) = c.related_entity_id {
        return format!("e:{id}");
    }
    if let Some(name) = c.related_entity_name.as_deref() {
        return format!("n:{}", name.to_lowercase());
    }
    match c.event {
        Some(d) => format!("d:{}", d.display()),
        None => format!("c:{}", c.id),
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Evaluates the hard rules.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn evaluate(
    claims: &[ScoringClaim],
    assoc: &Association,
    ctx: &ScoreContext,
    model: Option<&ModelOutput>,
    rs: &Ruleset,
) -> RuleOutcome {
    let mut trace: Vec<Value> = Vec::new();
    let mut fired: Vec<&'static str> = Vec::new();
    let mut reasons: Vec<String> = Vec::new();

    // HR-00 scope.
    let scope: Vec<&ScoringClaim> = claims.iter().filter(|c| c.domain_enabled).collect();
    trace.push(json!({"id": "HR-00", "fired": true,
        "inputs": {"usable_claims": scope.len(), "ignored_disabled_domain": claims.len() - scope.len()}}));

    // HR-10 qualifying sources.
    let q = |c: &ScoringClaim| qualifies(c, &rs.qualifying);
    let non_qualifying = scope.iter().filter(|c| !q(c)).count();
    trace.push(json!({"id": "HR-10", "fired": non_qualifying > 0, "inputs": {"non_qualifying_claims": non_qualifying}}));

    // HR-20 accusations never count for T3/T4.
    let accusations: Vec<&ScoringClaim> =
        scope.iter().copied().filter(|c| is_accusation(c)).collect();
    trace.push(json!({"id": "HR-20", "fired": !accusations.is_empty(), "inputs": {"accusation_only": accusations.len()}}));

    let concrete: Vec<&ScoringClaim> = scope.iter().copied().filter(|c| is_concrete(c)).collect();
    let concrete_q = best_first(concrete.iter().copied().filter(|c| q(c)).collect(), rs);
    let concrete_q_groups = group_set(&concrete_q);

    // HR-30 (a) and (b).
    let explicit: Vec<&ScoringClaim> = concrete
        .iter()
        .copied()
        .filter(|c| is_explicit(c))
        .collect();
    let worded_q = best_first(
        explicit
            .iter()
            .copied()
            .filter(|c| c.claim_type != ClaimType::Imagery && q(c))
            .collect(),
        rs,
    );
    let imagery = best_first(
        explicit
            .iter()
            .copied()
            .filter(|c| c.claim_type == ClaimType::Imagery)
            .collect(),
        rs,
    );
    let imagery_docs: BTreeSet<_> = imagery.iter().map(|c| c.doc_id).collect();
    let imagery_ok = imagery_docs.len() >= rs.hr30.min_imagery_docs && imagery.iter().any(|c| q(c));
    let mut a_set: Vec<&ScoringClaim> = Vec::new();
    if let Some(best) = worded_q.first() {
        a_set.push(best);
    } else if imagery_ok {
        // `imagery` is best first, so its head is a qualifying claim.
        let mut docs = BTreeSet::new();
        for c in &imagery {
            if docs.len() < rs.hr30.min_imagery_docs && docs.insert(c.doc_id) {
                a_set.push(c);
            }
        }
    }
    let hr30_ab = !a_set.is_empty();
    let hr30 = hr30_ab && concrete_q_groups.len() >= rs.hr30.min_qualifying_groups;
    let mut hr30_set = a_set.clone();
    if hr30 {
        let mut groups: BTreeSet<&str> = hr30_set
            .iter()
            .filter(|c| q(c))
            .map(|c| c.independence_group.as_str())
            .collect();
        for c in &concrete_q {
            if groups.len() >= rs.hr30.min_qualifying_groups {
                break;
            }
            if groups.insert(c.independence_group.as_str()) {
                push_unique(&mut hr30_set, c);
            }
        }
    }
    {
        let mut entry = json!({"id": "HR-30", "fired": hr30, "inputs": {
            "explicit": explicit.len(),
            "explicit_qualifying": explicit.iter().filter(|c| q(c)).count(),
            "qualifying_groups": concrete_q_groups.len()}});
        if let Some(map) = entry.as_object_mut() {
            if hr30 {
                map.insert("effect".into(), json!({"ceiling": 4}));
                map.insert("claims".into(), json!(ids(&hr30_set)));
            } else if hr30_ab {
                map.insert(
                    "why_not".into(),
                    json!(format!(
                        "needs {} qualifying groups, has {}",
                        rs.hr30.min_qualifying_groups,
                        concrete_q_groups.len()
                    )),
                );
            }
        }
        trace.push(entry);
    }
    if hr30 {
        fired.push("HR-30");
    }

    // HR-40.
    let ties_q = best_first(
        scope
            .iter()
            .copied()
            .filter(|c| is_tie(c) && q(c))
            .collect(),
        rs,
    );
    let scene = best_first(scope.iter().copied().filter(|c| is_scene(c)).collect(), rs);
    let scene_q: Vec<&ScoringClaim> = scene.iter().copied().filter(|c| q(c)).collect();
    let scene_keys: BTreeSet<String> = scene.iter().map(|c| scene_key(c)).collect();
    let scene_docs: BTreeSet<_> = scene.iter().map(|c| c.doc_id).collect();
    let structural = assoc.n_releases_on_flagged_labels + assoc.n_flagged_festival_appearances;
    let (hr40, hr40_set): (Option<Hr40Variant>, Vec<&ScoringClaim>) =
        if let Some(best) = ties_q.first() {
            let v = if best.claim_type == ClaimType::Conviction {
                Hr40Variant::Conviction
            } else {
                Hr40Variant::MemberOrg
            };
            (Some(v), vec![*best])
        } else if scene.len() >= rs.hr40.scene_min_claims
            && scene_keys.len() >= rs.hr40.scene_min_distinct
            && scene_docs.len() >= rs.hr40.scene_min_docs
            && !scene_q.is_empty()
        {
            (
                Some(Hr40Variant::RepeatedScene),
                scene.iter().copied().take(rs.cited.max_decisive).collect(),
            )
        } else if hr30_ab && !hr30 {
            (Some(Hr40Variant::SingleSource), a_set.clone())
        } else if scene_q.len() >= rs.hr40.structural_scene_min_claims
            && structural >= rs.hr40.structural_min
        {
            (
                Some(Hr40Variant::SceneStructural),
                scene_q
                    .iter()
                    .copied()
                    .take(rs.hr40.structural_scene_min_claims)
                    .collect(),
            )
        } else {
            (None, Vec::new())
        };
    {
        let mut entry = json!({"id": "HR-40", "fired": hr40.is_some(), "inputs": {
            "tie_claims": ids(&ties_q),
            "scene_claims": scene.len(),
            "scene_distinct": scene_keys.len(),
            "scene_documents": scene_docs.len(),
            "structural": structural}});
        if let (Some(v), Some(map)) = (hr40, entry.as_object_mut()) {
            map.insert("variant".into(), json!(v.letter()));
            map.insert("claims".into(), json!(ids(&hr40_set)));
            map.insert("groups".into(), json!(group_set(&hr40_set)));
            map.insert("effect".into(), json!({"ceiling": 3}));
        }
        trace.push(entry);
    }
    if hr40.is_some() {
        fired.push("HR-40");
    }

    // HR-50.
    let accusations_q = best_first(accusations.iter().copied().filter(|c| q(c)).collect(), rs);
    let accusation_groups = group_set(&accusations_q);
    let (hr50, hr50_set): (Option<Hr50Variant>, Vec<&ScoringClaim>) =
        if let Some(best) = concrete_q.first() {
            (Some(Hr50Variant::DirectConcern), vec![*best])
        } else if accusations_q.len() >= rs.hr50.accusation_min_claims
            && accusation_groups.len() >= rs.hr50.accusation_min_groups
        {
            let mut seen = BTreeSet::new();
            let mut set = Vec::new();
            for c in &accusations_q {
                if seen.len()
                    < rs.hr50
                        .accusation_min_groups
                        .max(rs.hr50.accusation_min_claims)
                    && seen.insert(c.independence_group.as_str())
                {
                    set.push(*c);
                }
            }
            (Some(Hr50Variant::RepeatedAccusations), set)
        } else {
            (None, Vec::new())
        };
    {
        let mut entry = json!({"id": "HR-50", "fired": hr50.is_some(), "inputs": {
            "concrete_qualifying": concrete_q.len(),
            "accusations_qualifying": accusations_q.len(),
            "accusation_groups": accusation_groups.len()}});
        if let (Some(v), Some(map)) = (hr50, entry.as_object_mut()) {
            map.insert(
                "variant".into(),
                json!(if v == Hr50Variant::DirectConcern {
                    "a"
                } else {
                    "b"
                }),
            );
            map.insert("effect".into(), json!({"floor": 2}));
        }
        trace.push(entry);
    }
    if hr50.is_some() {
        fired.push("HR-50");
    }

    // HR-60.
    let strong = assoc.neighbours_at_least(rs.hr60.neighbour_min_contribution);
    let hr60 =
        assoc.assoc_1hop + 1e-9 >= rs.hr60.assoc_1hop_min || strong >= rs.hr60.neighbours_min;
    {
        let mut entry = json!({"id": "HR-60", "fired": hr60,
            "inputs": {"assoc_1hop": round2(assoc.assoc_1hop), "neighbours_at_threshold": strong}});
        if let (true, Some(map)) = (hr60, entry.as_object_mut()) {
            map.insert("effect".into(), json!({"floor": 2}));
        }
        trace.push(entry);
    }
    if hr60 {
        fired.push("HR-60");
    }

    // Ceiling and floor; HR-70.
    let eligible = hr30 || hr40.is_some();
    let ceiling: u8 = if hr30 {
        4
    } else if hr40.is_some() {
        3
    } else if hr50.is_some() || hr60 {
        2
    } else {
        0
    };
    let floor: u8 = if hr50.is_some() || hr60 { 2 } else { 0 };
    let proposal: u8 = model.map_or(ceiling, |m| model_tier(m, hr30));
    let hr70 = !eligible && proposal > 2;
    trace.push(json!({"id": "HR-70", "fired": hr70}));
    if hr70 {
        fired.push("HR-70");
    }

    // HR-75 leads only.
    let supporting_all = scope
        .iter()
        .filter(|c| is_concrete(c) || is_accusation(c))
        .count();
    let leads = if ceiling == 0 { supporting_all } else { 0 };
    trace.push(json!({"id": "HR-75", "fired": leads > 0, "inputs": {"unused_leads": leads}}));
    if leads > 0 {
        fired.push("HR-75");
    }

    // HR-80 combine.
    let mut tier: u8 = proposal.clamp(floor, ceiling.max(floor));
    {
        let mut inputs = json!({"model_tier": proposal, "floor": floor, "ceiling": ceiling});
        if let (Some(m), Some(map)) = (model, inputs.as_object_mut()) {
            map.insert("p".into(), json!(round2(m.p)));
            map.insert("p_hi".into(), json!(round2(m.p_hi)));
            map.insert("p_explicit".into(), json!(round2(m.p_explicit)));
            map.insert("p_concern".into(), json!(round2(m.p_concern)));
        }
        trace.push(
            json!({"id": "HR-80", "fired": true, "inputs": inputs, "effect": {"tier": tier}}),
        );
    }

    // Decisive set: the highest eligibility rule that fired.
    let decisive: Vec<&ScoringClaim> = if hr30 {
        hr30_set.clone()
    } else if hr40.is_some() {
        hr40_set.clone()
    } else {
        hr50_set.clone()
    };
    let decisive: Vec<&ScoringClaim> = decisive.into_iter().take(rs.cited.max_decisive).collect();

    // HR-85 reviewer floor.
    let approved_n = decisive.iter().filter(|c| c.approved()).count();
    let hr85 = ceiling >= 3 && !decisive.is_empty() && approved_n == decisive.len();
    if hr85 {
        tier = ceiling;
        fired.push("HR-85");
    }
    {
        let mut entry = json!({"id": "HR-85", "fired": hr85,
            "inputs": {"deciding_approved": approved_n, "deciding_total": if ceiling >= 3 { decisive.len() } else { 0 }}});
        if let (true, Some(map)) = (hr85, entry.as_object_mut()) {
            map.insert("effect".into(), json!({"tier": tier}));
        }
        trace.push(entry);
    }
    let combined = tier;

    // HR-90 disavowal.
    let disavowals_q = best_first(
        scope
            .iter()
            .copied()
            .filter(|c| c.claim_type == ClaimType::Disavowal && q(c))
            .collect(),
        rs,
    );
    let mut disavowal = Disavowal::None;
    let mut disavowal_claim: Option<&ScoringClaim> = None;
    let mut disavowal_date: Option<PartialDate> = None;
    if eligible && !disavowals_q.is_empty() {
        for c in &disavowals_q {
            if let Some(d) = rule_date(c) {
                if disavowal_date.is_none_or(|cur| d.date > cur.date) {
                    disavowal_date = Some(d);
                    disavowal_claim = Some(c);
                }
            }
        }
        match disavowal_date {
            None => {
                disavowal = Disavowal::Undated;
                disavowal_claim = disavowals_q.first().copied();
            }
            Some(d) => {
                let mut contradicted = false;
                let mut unresolved = false;
                for c in &concrete_q {
                    match (c.event, c.doc_published_at) {
                        (Some(e), _) => contradicted |= is_after(e, d),
                        (None, Some(p)) => unresolved |= p.date() > d.date,
                        (None, None) => unresolved = true,
                    }
                }
                disavowal = if contradicted {
                    Disavowal::Contradicted
                } else if unresolved {
                    Disavowal::Unresolved
                } else {
                    Disavowal::Applied
                };
            }
        }
    }
    match disavowal {
        Disavowal::Applied => tier = 1,
        Disavowal::Undated => reasons.push("disavowal_undated".into()),
        Disavowal::Contradicted => reasons.push("disavowal_contradicted".into()),
        Disavowal::Unresolved => reasons.push("disavowal_unresolved".into()),
        Disavowal::None => {}
    }
    {
        let mut entry = json!({"id": "HR-90", "fired": disavowal == Disavowal::Applied, "inputs": {
            "disavowals": disavowals_q.len(),
            "outcome": disavowal.as_str(),
            "disavowal_claim": disavowal_claim.map(|c| c.id.to_string()),
            "disavowal_date": disavowal_date.map(|d| d.display())}});
        if let (Disavowal::Applied, Some(map)) = (disavowal, entry.as_object_mut()) {
            map.insert("effect".into(), json!({"tier": 1}));
        }
        trace.push(entry);
    }
    if disavowal == Disavowal::Applied {
        fired.push("HR-90");
    }

    // HR-95 denial.
    let denials = best_first(
        scope
            .iter()
            .copied()
            .filter(|c| c.claim_type == ClaimType::Denial)
            .collect(),
        rs,
    );
    let denial = !denials.is_empty();
    {
        let mut entry =
            json!({"id": "HR-95", "fired": denial, "inputs": {"denials": denials.len()}});
        if let (true, Some(map)) = (denial, entry.as_object_mut()) {
            map.insert(
                "effect".into(),
                json!({"confidence_penalty": rs.confidence.penalty_denial}),
            );
        }
        trace.push(entry);
    }
    if denial {
        fired.push("HR-95");
    }

    // HR-99 review reasons.
    let model_below = model.is_some() && ceiling >= 3 && proposal < 3 && !hr85;
    let model_above = model.is_some_and(|m| m.p >= m.p_hi) && ceiling <= 2;
    if tier_of(tier).requires_review() {
        reasons.push("tier_requires_review".into());
    }
    if model_below {
        reasons.push("model_below_rules".into());
    }
    if model_above {
        reasons.push("model_above_rules".into());
    }
    if ctx.wrong_subject_latest_run >= rs.hr99.wrong_subject_alarm {
        reasons.push("wrong_subject_alarm".into());
    }
    if ctx.n_same_name > 0 && !concrete.is_empty() {
        reasons.push("same_name_entities".into());
    }
    if hr40 == Some(Hr40Variant::SingleSource) {
        reasons.push("single_source_explicit".into());
    }
    if ctx.injection_suspect {
        reasons.push("injection_suspect".into());
    }
    if ctx.prior_override {
        reasons.push("prior_override".into());
    }
    reasons.sort();
    reasons.dedup();
    trace.push(
        json!({"id": "HR-99", "fired": !reasons.is_empty(), "inputs": {"review_reasons": reasons}}),
    );

    // Cited claims.
    let assoc_only = tier == 2 && hr60 && hr50.is_none() && !eligible;
    let direct_basis = tier != 0 && !assoc_only;
    let mut cited: Vec<(ClaimId, ClaimRole)> = Vec::new();
    let mut supporting: Vec<&ScoringClaim> = Vec::new();
    let decisive_cited: Vec<&ScoringClaim> = if direct_basis {
        decisive.clone()
    } else {
        Vec::new()
    };
    if direct_basis {
        for c in &decisive_cited {
            cited.push((c.id, ClaimRole::Decisive));
        }
        let rest: Vec<&ScoringClaim> = scope
            .iter()
            .copied()
            .filter(|c| {
                (is_concrete(c) || is_accusation(c)) && !decisive_cited.iter().any(|d| d.id == c.id)
            })
            .collect();
        supporting = best_first(rest, rs)
            .into_iter()
            .take(rs.cited.max_supporting)
            .collect();
        for c in &supporting {
            cited.push((c.id, ClaimRole::Supporting));
        }
        let mut context: Vec<&ScoringClaim> = Vec::new();
        if let Some(d) = disavowal_claim {
            context.push(d);
        }
        let others: Vec<&ScoringClaim> = scope
            .iter()
            .copied()
            .filter(|c| {
                matches!(c.claim_type, ClaimType::Disavowal | ClaimType::Denial)
                    || is_refuting_statement(c)
            })
            .collect();
        for c in best_first(others, rs) {
            push_unique(&mut context, c);
        }
        for c in context.into_iter().take(rs.cited.max_context) {
            cited.push((c.id, ClaimRole::Context));
        }
    }

    // Confidence.
    let cr = &rs.confidence;
    let cov = (f64::from(ctx.n_connectors_checked) / cr.cov_connectors_full).min(1.0)
        * if ctx.has_profile_doc {
            1.0
        } else {
            cr.cov_no_profile_factor
        };
    let (confidence, confidence_terms) = if tier == 0 {
        let factor = if ctx.short_circuit && ctx.n_docs_checked < cr.t0_short_circuit_min_docs {
            cr.t0_short_circuit_factor
        } else {
            1.0
        };
        (
            (cov * factor).clamp(0.0, 1.0),
            json!({"S_cov": round2(cov), "t0_factor": factor}),
        )
    } else {
        let cited_claims: Vec<&ScoringClaim> = decisive_cited
            .iter()
            .chain(supporting.iter())
            .copied()
            .collect();
        let q_groups: BTreeSet<&str> = cited_claims
            .iter()
            .filter(|c| q(c))
            .map(|c| c.independence_group.as_str())
            .collect();
        #[allow(clippy::cast_precision_loss)]
        let s_ind = (q_groups.len() as f64 / cr.ind_groups_full).min(1.0);
        let mut best: BTreeMap<&str, f64> = BTreeMap::new();
        for c in &cited_claims {
            let w = f64::from(c.weight);
            let e = best.entry(c.independence_group.as_str()).or_insert(w);
            if w > *e {
                *e = w;
            }
        }
        #[allow(clippy::cast_precision_loss)]
        let s_rep = if best.is_empty() {
            0.0
        } else {
            best.values().sum::<f64>() / best.len() as f64
        };
        let s_margin = model.map_or(cr.margin_rules_only, |m| {
            ((m.p - m.p_hi).abs() / cr.margin_span).min(1.0)
        });
        #[allow(clippy::cast_precision_loss)]
        let s_rev = if decisive_cited.is_empty() {
            0.0
        } else {
            decisive_cited.iter().filter(|c| c.approved()).count() as f64
                / decisive_cited.len() as f64
        };
        let mut penalties = 0.0;
        if denial {
            penalties += cr.penalty_denial;
        }
        if model.is_some() && proposal != combined {
            penalties += cr.penalty_disagreement;
        }
        if ctx.n_same_name > 0 {
            penalties += cr.penalty_same_name;
        }
        if decisive_cited.iter().any(|c| {
            c.extract_confidence
                .is_some_and(|e| f64::from(e) < cr.low_extract_threshold)
        }) {
            penalties += cr.penalty_low_extract;
        }
        let mut conf = (cr.w_ind * s_ind
            + cr.w_rep * s_rep
            + cr.w_margin * s_margin
            + cr.w_cov * cov
            + cr.w_rev * s_rev
            - penalties)
            .clamp(0.0, 1.0);
        if assoc_only {
            conf = conf.min(cr.assoc_only_cap);
        }
        (
            conf,
            json!({"S_ind": round2(s_ind), "S_rep": round2(s_rep), "S_margin": round2(s_margin),
                "S_cov": round2(cov), "S_rev": round2(s_rev), "penalties": round2(penalties)}),
        )
    };

    #[allow(clippy::cast_possible_truncation)]
    let confidence = round2(confidence) as f32;
    RuleOutcome {
        tier: tier_of(tier),
        model_tier: tier_of(proposal),
        floor,
        ceiling,
        hr30,
        hr40,
        hr50,
        hr60,
        hr85,
        disavowal,
        disavowal_claim: disavowal_claim.map(|c| c.id),
        disavowal_year: disavowal_date.map(|d| d.date.year()),
        denial,
        leads,
        assoc_only,
        review_reasons: reasons,
        cited,
        confidence,
        confidence_terms,
        trace,
        fired,
    }
}

/// Checks a stored `rule_trace` against the invariants the rules guarantee
/// for the computed tier (used by `maint.assessment_audit`). Returns the
/// violations.
#[must_use]
pub fn check_trace(tier: Tier, rule_trace: &Value) -> Vec<String> {
    let fired = |id: &str| {
        rule_trace
            .get("rules")
            .and_then(Value::as_array)
            .is_some_and(|rules| {
                rules.iter().any(|r| {
                    r.get("id").and_then(Value::as_str) == Some(id)
                        && r.get("fired").and_then(Value::as_bool) == Some(true)
                })
            })
    };
    let mut problems = Vec::new();
    let t = tier_u8(tier);
    if t == 4 && !fired("HR-30") {
        problems.push("tier 4 without HR-30".to_owned());
    }
    if t == 3 && !fired("HR-30") && !fired("HR-40") {
        problems.push("tier 3 without HR-30 or HR-40".to_owned());
    }
    if t == 2 && !fired("HR-50") && !fired("HR-60") {
        problems.push("tier 2 without HR-50 or HR-60".to_owned());
    }
    if t == 1 && !fired("HR-90") {
        problems.push("tier 1 without HR-90".to_owned());
    }
    if rule_trace
        .get("fingerprint")
        .and_then(Value::as_str)
        .is_none()
    {
        problems.push("no fingerprint".to_owned());
    }
    problems
}

#[cfg(test)]
mod tests {
    use bb_core::enums::{ClaimType as T, ReputationTier as R};
    use time::macros::{date, datetime};

    use super::*;
    use crate::features::testkit::{approved, claim, in_year};
    use crate::graph::testkit::link;
    use crate::graph::{compute, GraphInput};

    fn rs() -> Ruleset {
        Ruleset::builtin().unwrap()
    }

    fn ctx() -> ScoreContext {
        let mut c = ScoreContext::empty(date!(2026 - 12 - 01));
        c.n_connectors_checked = 5;
        c.has_profile_doc = true;
        c.n_docs_checked = 10;
        c
    }

    fn run(claims: &[ScoringClaim]) -> RuleOutcome {
        evaluate(claims, &Association::default(), &ctx(), None, &rs())
    }

    fn model(p: f64, p_explicit: f64, p_concern: f64) -> ModelOutput {
        ModelOutput {
            version: "gbm@t".into(),
            p,
            p_raw: p,
            p_explicit,
            p_concern,
            p_hi: 0.72,
            theta_explicit: 0.6,
            p_lo: 0.15,
        }
    }

    fn strong_assoc() -> Association {
        let input = GraphInput {
            direct: vec![
                link(2, "split_with", 4, Some(date!(2026 - 01 - 01))),
                link(3, "released_on", 4, Some(date!(2026 - 01 - 01))),
                link(4, "played_at", 4, Some(date!(2026 - 01 - 01))),
            ],
            ..Default::default()
        };
        compute(&input, &rs().graph, date!(2026 - 12 - 01), 1.0)
    }

    #[test]
    fn builtin_ruleset_parses() {
        let r = rs();
        assert_eq!(r.ruleset_version, RULESET_VERSION);
        assert_eq!(r.cited.max_decisive, 6);
        assert!(Ruleset::from_toml("ruleset_version = 1").is_err());
    }

    #[test]
    fn nothing_is_t0() {
        let o = run(&[]);
        assert_eq!(o.tier, Tier::T0);
        assert!(o.cited.is_empty());
        assert!(o.review_reasons.is_empty());
        assert_eq!(o.basis_keys(), vec!["t0_no_evidence"]);
        assert!((o.confidence - 1.0).abs() < 1e-6);
    }

    #[test]
    fn t4_needs_two_qualifying_groups() {
        let one = run(&[claim(1, T::Lyrics, "a.example", R::Journalism)]);
        assert_eq!(one.tier, Tier::T3);
        assert_eq!(one.hr40, Some(Hr40Variant::SingleSource));
        assert!(one
            .review_reasons
            .contains(&"single_source_explicit".to_owned()));

        let two = run(&[
            claim(1, T::Lyrics, "a.example", R::Journalism),
            claim(2, T::Festival, "b.example", R::Research),
        ]);
        assert_eq!(two.tier, Tier::T4);
        assert_eq!(two.cited_with(ClaimRole::Decisive).len(), 2);
        assert_eq!(two.basis_keys(), vec!["t4_explicit"]);
        assert!(two
            .review_reasons
            .contains(&"tier_requires_review".to_owned()));
    }

    #[test]
    fn imagery_needs_two_documents() {
        let one = run(&[claim(1, T::Imagery, "a.example", R::Journalism)]);
        assert_eq!(one.tier, Tier::T2);
        let two = run(&[
            claim(1, T::Imagery, "a.example", R::Journalism),
            claim(2, T::Imagery, "b.example", R::Journalism),
        ]);
        assert_eq!(two.tier, Tier::T4);
    }

    #[test]
    fn tie_claim_is_t3_and_crowd_is_a_lead() {
        let o = run(&[claim(1, T::Conviction, "a.example", R::Journalism)]);
        assert_eq!(o.tier, Tier::T3);
        assert_eq!(o.basis_keys(), vec!["t3_member_conviction"]);

        let crowd = run(&[
            claim(1, T::Conviction, "forum.example", R::Crowd),
            claim(2, T::Lyrics, "forum2.example", R::Unknown),
        ]);
        assert_eq!(crowd.tier, Tier::T0);
        assert_eq!(crowd.leads, 2);
        assert!(crowd.cited.is_empty());
        assert_eq!(crowd.basis_keys(), vec!["t0_leads_only"]);
    }

    #[test]
    fn accusations_never_exceed_t2() {
        let many: Vec<ScoringClaim> = (0..10)
            .map(|i| {
                claim(
                    i,
                    T::AccusationOnly,
                    &format!("s{i}.example"),
                    R::Journalism,
                )
            })
            .collect();
        let o = evaluate(
            &many,
            &Association::default(),
            &ctx(),
            Some(&model(0.99, 0.99, 0.99)),
            &rs(),
        );
        assert_eq!(o.tier, Tier::T2);
        assert_eq!(o.hr50, Some(Hr50Variant::RepeatedAccusations));
        assert!(o.review_reasons.contains(&"model_above_rules".to_owned()));
        assert_eq!(run(&many[..1]).tier, Tier::T0);
    }

    #[test]
    fn association_alone_never_exceeds_t2() {
        let a = strong_assoc();
        for m in [
            None,
            Some(model(0.99, 0.99, 0.99)),
            Some(model(0.0, 0.0, 0.0)),
        ] {
            let o = evaluate(&[], &a, &ctx(), m.as_ref(), &rs());
            assert_eq!(o.tier, Tier::T2);
            assert!(o.assoc_only);
            assert!(o.cited.is_empty());
            assert!(o.confidence <= 0.60 + 1e-6);
            assert_eq!(o.basis_keys(), vec!["t2_association"]);
        }
    }

    #[test]
    fn model_can_withhold_but_not_raise() {
        let claims = [claim(1, T::Conviction, "a.example", R::Journalism)];
        let low = evaluate(
            &claims,
            &Association::default(),
            &ctx(),
            Some(&model(0.1, 0.0, 0.0)),
            &rs(),
        );
        assert_eq!(low.tier, Tier::T2);
        assert!(low.review_reasons.contains(&"model_below_rules".to_owned()));

        let approved_claims = [approved(claim(
            1,
            T::Conviction,
            "a.example",
            R::Journalism,
        ))];
        let floor = evaluate(
            &approved_claims,
            &Association::default(),
            &ctx(),
            Some(&model(0.1, 0.0, 0.0)),
            &rs(),
        );
        assert_eq!(floor.tier, Tier::T3);
        assert!(floor.hr85);
        assert!(!floor
            .review_reasons
            .contains(&"model_below_rules".to_owned()));

        let high = evaluate(
            &claims,
            &Association::default(),
            &ctx(),
            Some(&model(0.99, 0.99, 0.99)),
            &rs(),
        );
        assert_eq!(high.tier, Tier::T3);
    }

    #[test]
    fn disavowal_date_handling() {
        let tie = in_year(claim(1, T::Conviction, "a.example", R::Journalism), 2004);
        let dis = in_year(claim(2, T::Disavowal, "b.example", R::Journalism), 2012);
        let o = run(&[tie.clone(), dis.clone()]);
        assert_eq!(o.tier, Tier::T1);
        assert_eq!(o.disavowal_year, Some(2012));
        assert_eq!(o.basis_keys(), vec!["t1_disavowal"]);
        assert!(o.cited.contains(&(dis.id, ClaimRole::Context)));

        let later = in_year(claim(3, T::Festival, "c.example", R::Journalism), 2015);
        let o = run(&[tie.clone(), dis.clone(), later]);
        assert_eq!(o.tier, Tier::T3);
        assert!(o
            .review_reasons
            .contains(&"disavowal_contradicted".to_owned()));

        let same_year = in_year(claim(3, T::Festival, "c.example", R::Journalism), 2012);
        assert_eq!(run(&[tie.clone(), dis.clone(), same_year]).tier, Tier::T1);

        let mut undated_fact = claim(4, T::Festival, "c.example", R::Journalism);
        undated_fact.doc_published_at = Some(datetime!(2020-01-01 00:00 UTC));
        let o = run(&[tie.clone(), dis.clone(), undated_fact.clone()]);
        assert_eq!(o.tier, Tier::T3);
        assert!(o
            .review_reasons
            .contains(&"disavowal_unresolved".to_owned()));
        undated_fact.doc_published_at = Some(datetime!(2010-01-01 00:00 UTC));
        assert_eq!(run(&[tie.clone(), dis, undated_fact]).tier, Tier::T1);

        let undated = claim(2, T::Disavowal, "b.example", R::Journalism);
        let o = run(&[tie.clone(), undated]);
        assert_eq!(o.tier, Tier::T3);
        assert!(o.review_reasons.contains(&"disavowal_undated".to_owned()));

        let crowd_dis = in_year(claim(2, T::Disavowal, "forum.example", R::Crowd), 2012);
        assert_eq!(run(&[tie, crowd_dis]).tier, Tier::T3);
    }

    #[test]
    fn tier_one_only_with_hr90() {
        let dis = in_year(claim(2, T::Disavowal, "b.example", R::Journalism), 2012);
        let o = run(std::slice::from_ref(&dis));
        assert_eq!(o.tier, Tier::T0);
        let o = run(&[dis, claim(1, T::AccusationOnly, "a.example", R::Journalism)]);
        assert_ne!(o.tier, Tier::T1);
    }

    #[test]
    fn denial_lowers_confidence_only() {
        let tie = claim(1, T::Conviction, "a.example", R::Journalism);
        let without = run(std::slice::from_ref(&tie));
        let with = run(&[tie, claim(2, T::Denial, "b.example", R::Journalism)]);
        assert_eq!(with.tier, without.tier);
        assert!((without.confidence - with.confidence - 0.10).abs() < 0.011);
        assert!(with.basis_keys().contains(&"denial_noted"));
    }

    #[test]
    fn removing_a_supporting_claim_never_raises() {
        let all = vec![
            claim(1, T::Lyrics, "a.example", R::Journalism),
            claim(2, T::Festival, "b.example", R::Research),
            claim(3, T::Conviction, "c.example", R::Journalism),
            claim(4, T::AccusationOnly, "d.example", R::Journalism),
            claim(5, T::Split, "forum.example", R::Crowd),
        ];
        let full = run(&all).tier;
        for skip in 0..all.len() {
            let fewer: Vec<ScoringClaim> = all
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != skip)
                .map(|(_, c)| c.clone())
                .collect();
            assert!(run(&fewer).tier.value() <= full.value());
        }
    }

    #[test]
    fn deterministic_and_date_shift_invariant() {
        let claims = vec![
            in_year(claim(1, T::Conviction, "a.example", R::Journalism), 2019),
            in_year(claim(2, T::Festival, "b.example", R::Journalism), 2021),
        ];
        let a = run(&claims);
        assert_eq!(a, run(&claims));
        let shifted: Vec<ScoringClaim> = vec![
            in_year(claim(1, T::Conviction, "a.example", R::Journalism), 1989),
            in_year(claim(2, T::Festival, "b.example", R::Journalism), 1991),
        ];
        let b = run(&shifted);
        assert_eq!(a.tier, b.tier);
        assert_eq!(a.model_tier, b.model_tier);
        assert!((a.confidence - b.confidence).abs() < 1e-6);
    }

    #[test]
    fn trace_check_matches_outcomes() {
        let o = run(&[claim(1, T::Conviction, "a.example", R::Journalism)]);
        let good = json!({"rules": o.trace, "fingerprint": "sha256:00"});
        assert!(check_trace(o.tier, &good).is_empty());
        assert!(!check_trace(Tier::T4, &good).is_empty());
        assert!(!check_trace(Tier::T1, &good).is_empty());
    }

    #[test]
    fn same_name_and_alarm_reasons() {
        let mut c = ctx();
        c.n_same_name = 1;
        c.wrong_subject_latest_run = 3;
        c.injection_suspect = true;
        c.prior_override = true;
        let o = evaluate(
            &[claim(1, T::Festival, "a.example", R::Journalism)],
            &Association::default(),
            &c,
            None,
            &rs(),
        );
        assert_eq!(o.tier, Tier::T2);
        for r in [
            "same_name_entities",
            "wrong_subject_alarm",
            "injection_suspect",
            "prior_override",
        ] {
            assert!(o.review_reasons.contains(&r.to_owned()), "{r}");
        }
        assert!(!o
            .review_reasons
            .contains(&"tier_requires_review".to_owned()));
    }
}
