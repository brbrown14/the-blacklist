//! The feature vector (`docs/04-analysis-engine/scoring.md`, "Feature
//! vector") and the claim vocabulary the rules share with it.
//!
//! Pure functions of their inputs: no I/O and no clock except the injected
//! "as of" date. Features are addressed **by name**; [`schema`] fixes the
//! order used for display and export, and the scorer's `feature_spec.json`
//! picks its own columns by name ([`Features::vector`]).

use std::collections::{BTreeMap, BTreeSet};

use bb_core::enums::{
    ClaimPolarity, ClaimType, DatePrecision, EffectiveSource, EntityKind, ReputationTier,
};
use bb_core::time::PartialDate;
use bb_core::{Error, Result};
use serde_json::Value;
use time::Date;

pub use bb_db::repo::assessment::ScoringClaim;

use crate::graph::Association;
use crate::rules::QualifyingRules;

/// `feature_schema_version`: 2 since G-15 / G-18 (calibrated probabilities
/// instead of the confidence enum; recency features for the `concern` head
/// only).
pub const FEATURE_SCHEMA_VERSION: u32 = 2;

/// Everything scoring knows about an entity besides its claims and graph.
#[derive(Debug, Clone, PartialEq)]
pub struct ScoreContext {
    /// The date scoring is "as of" (from the injected clock).
    pub as_of: Date,
    /// Kind of the entity.
    pub entity_kind: EntityKind,
    /// First active year.
    pub begin_year: Option<i32>,
    /// Last active year (`None` = still active or unknown).
    pub end_year: Option<i32>,
    /// Other active entities of the same kind with the same name.
    pub n_same_name: u32,
    /// Documents linked to the entity.
    pub n_docs_checked: u32,
    /// Connectors that looked for the entity.
    pub n_connectors_checked: u32,
    /// Whether a profile document about the entity exists.
    pub has_profile_doc: bool,
    /// Whether the latest run ended at the S1 gate.
    pub short_circuit: bool,
    /// Claims a reviewer rejected.
    pub n_rejected_by_reviewer: u32,
    /// Claims about the entity that carry a verdict.
    pub n_verified_total: u32,
    /// Of those, verdicts other than `supported`.
    pub n_not_supported: u32,
    /// `wrong_subject` verdicts in the latest run.
    pub wrong_subject_latest_run: u32,
    /// Whether a chunk of the latest run matched an injection pattern.
    pub injection_suspect: bool,
    /// Whether the published assessment has `override_tier`.
    pub prior_override: bool,
    /// Normalised Last.fm weak signal.
    pub lastfm_tag_weight: Option<f64>,
}

impl ScoreContext {
    /// A context with nothing checked; for tests and the eval harness.
    #[must_use]
    pub fn empty(as_of: Date) -> Self {
        Self {
            as_of,
            entity_kind: EntityKind::Band,
            begin_year: None,
            end_year: None,
            n_same_name: 0,
            n_docs_checked: 0,
            n_connectors_checked: 0,
            has_profile_doc: false,
            short_circuit: false,
            n_rejected_by_reviewer: 0,
            n_verified_total: 0,
            n_not_supported: 0,
            wrong_subject_latest_run: 0,
            injection_suspect: false,
            prior_override: false,
            lastfm_tag_weight: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Claim vocabulary
// ---------------------------------------------------------------------------

/// Explicit claim types: the band's own words, lyrics or imagery.
#[must_use]
pub fn is_explicit_type(t: ClaimType) -> bool {
    matches!(
        t,
        ClaimType::SelfIdentification
            | ClaimType::Lyrics
            | ClaimType::Imagery
            | ClaimType::Statement
    )
}

/// Tie claim types: a member's organisation membership or conviction.
#[must_use]
pub fn is_tie_type(t: ClaimType) -> bool {
    matches!(t, ClaimType::MemberOrgMembership | ClaimType::Conviction)
}

/// Scene claim types: label affiliation, festival appearance, split.
#[must_use]
pub fn is_scene_type(t: ClaimType) -> bool {
    matches!(
        t,
        ClaimType::LabelAffiliation | ClaimType::Festival | ClaimType::Split
    )
}

/// Concrete claim: supports ties and states a fact (not `accusation_only`,
/// not a counter-evidence type).
#[must_use]
pub fn is_concrete(c: &ScoringClaim) -> bool {
    c.polarity == ClaimPolarity::Supports
        && (is_explicit_type(c.claim_type)
            || is_tie_type(c.claim_type)
            || is_scene_type(c.claim_type))
}

/// Explicit claim: concrete and of an explicit type.
#[must_use]
pub fn is_explicit(c: &ScoringClaim) -> bool {
    is_concrete(c) && is_explicit_type(c.claim_type)
}

/// Tie claim: concrete and of a tie type.
#[must_use]
pub fn is_tie(c: &ScoringClaim) -> bool {
    is_concrete(c) && is_tie_type(c.claim_type)
}

/// Scene claim: concrete and of a scene type.
#[must_use]
pub fn is_scene(c: &ScoringClaim) -> bool {
    is_concrete(c) && is_scene_type(c.claim_type)
}

/// An accusation without a concrete fact.
#[must_use]
pub fn is_accusation(c: &ScoringClaim) -> bool {
    c.claim_type == ClaimType::AccusationOnly && c.polarity != ClaimPolarity::Refutes
}

/// A statement that rejects far-right views.
#[must_use]
pub fn is_refuting_statement(c: &ScoringClaim) -> bool {
    c.claim_type == ClaimType::Statement && c.polarity == ClaimPolarity::Refutes
}

/// Counter-evidence: disavowal, denial or refuting statement.
#[must_use]
pub fn is_counter(c: &ScoringClaim) -> bool {
    matches!(c.claim_type, ClaimType::Disavowal | ClaimType::Denial) || is_refuting_statement(c)
}

/// Supporting evidence in the wide sense: concrete claims and accusations.
#[must_use]
pub fn is_supporting(c: &ScoringClaim) -> bool {
    is_concrete(c) || is_accusation(c)
}

/// Whether a claim may count in an eligibility rule (HR-10): its own source
/// domain has a qualifying reputation and enough weight.
#[must_use]
pub fn qualifies(c: &ScoringClaim, q: &QualifyingRules) -> bool {
    c.domain_enabled && q.reputations.contains(&c.reputation) && f64::from(c.weight) >= q.min_weight
}

/// The date the hard rules compare (HR-90): `event_date`, else the citing
/// document's `published_at`. A date that only says when we found the text
/// (`first_seen`) is not a date for the rules.
#[must_use]
pub fn rule_date(c: &ScoringClaim) -> Option<PartialDate> {
    c.event
        .or_else(|| c.doc_published_at.map(|p| PartialDate::day(p.date())))
}

/// The claim's effective date when it says something about the real world
/// (`event` or `published`), for recency features.
#[must_use]
pub fn dated(c: &ScoringClaim) -> Option<PartialDate> {
    if c.effective_source == EffectiveSource::FirstSeen {
        None
    } else {
        c.effective.or_else(|| rule_date(c))
    }
}

/// Years between a date and `as_of`, never negative.
#[must_use]
pub fn years_between(earlier: Date, as_of: Date) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let days = (as_of - earlier).whole_days() as f64;
    (days / 365.25).max(0.0)
}

/// Truncates a date to a precision (year → 1 January, month → the 1st).
#[must_use]
pub fn truncate(date: Date, precision: DatePrecision) -> Date {
    match precision {
        DatePrecision::Day => date,
        DatePrecision::Month => {
            Date::from_calendar_date(date.year(), date.month(), 1).unwrap_or(date)
        }
        DatePrecision::Year | DatePrecision::Unknown => {
            Date::from_calendar_date(date.year(), time::Month::January, 1).unwrap_or(date)
        }
    }
}

/// The coarser of two precisions.
#[must_use]
pub fn coarser(a: DatePrecision, b: DatePrecision) -> DatePrecision {
    fn rank(p: DatePrecision) -> u8 {
        match p {
            DatePrecision::Day => 0,
            DatePrecision::Month => 1,
            DatePrecision::Year | DatePrecision::Unknown => 2,
        }
    }
    if rank(a) >= rank(b) {
        a
    } else {
        b
    }
}

/// Whether `a` is after `b` when both are compared at the coarser of their
/// precisions.
#[must_use]
pub fn is_after(a: PartialDate, b: PartialDate) -> bool {
    let p = coarser(a.precision, b.precision);
    truncate(a.date, p) > truncate(b.date, p)
}

// ---------------------------------------------------------------------------
// Feature vector
// ---------------------------------------------------------------------------

const ASSOC_KINDS: [&str; 6] = [
    "on_flagged_label",
    "at_flagged_festival",
    "split_with_flagged",
    "shared_member",
    "member_in_flagged_org",
    "collab_with_flagged",
];

/// Feature names in their fixed order.
#[must_use]
pub fn schema() -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for t in ClaimType::ALL {
        names.push(format!("n_{}", t.as_str()));
        names.push(format!("g_{}", t.as_str()));
    }
    for n in [
        "n_explicit",
        "g_explicit",
        "n_explicit_primary",
        "max_w_explicit",
        "n_tie",
        "g_tie",
        "max_w_tie",
        "n_scene",
        "g_scene",
        "n_scene_distinct_related",
        "n_refuting_statement",
        "disavowal_after_last_support",
        "years_since_disavowal",
        "g_total",
        "g_qualifying",
        "sum_w",
        "max_w",
        "share_research",
        "share_journalism",
        "share_crowd",
        "years_since_latest_support",
        "years_since_earliest_support",
        "years_active_after_last_tie",
        "share_dated",
        "mean_extract_conf",
        "mean_p_entail",
        "share_approved",
        "n_rejected_by_reviewer",
        "share_unsupported_in_runs",
        "n_langs",
        "share_non_english",
        "assoc_1hop",
        "assoc_2hop",
        "assoc_score",
        "assoc_max_contrib",
        "n_flagged_neighbours_1hop",
        "n_flagged_neighbours_2hop",
        "n_t4_neighbours_1hop",
    ] {
        names.push(n.to_owned());
    }
    for k in ASSOC_KINDS {
        names.push(format!("c_{k}"));
    }
    for n in [
        "n_releases_on_flagged_labels",
        "n_flagged_festival_appearances",
        "assoc_most_recent_year",
        "lastfm_tag_weight",
        "n_crowd_mentions",
        "n_docs_checked",
        "n_connectors_checked",
        "has_profile_doc",
        "short_circuit",
    ] {
        names.push(n.to_owned());
    }
    for k in EntityKind::ALL {
        names.push(format!("kind_{}", k.as_str()));
    }
    names.push("n_same_name_entities".to_owned());
    names.push("active_years".to_owned());
    names
}

/// The recency features. They feed the scorer's `concern` head only, with a
/// non-decreasing constraint, and never a tier-setting head (A-20).
pub const RECENCY_FEATURES: [&str; 3] = [
    "years_since_latest_support",
    "years_since_earliest_support",
    "years_active_after_last_tie",
];

/// A feature vector: one `f64` per name of [`schema`]; `NaN` = missing.
#[derive(Debug, Clone, PartialEq)]
pub struct Features {
    names: Vec<String>,
    values: Vec<f64>,
}

impl Features {
    /// Value of a feature (`NaN` when missing or unknown).
    #[must_use]
    pub fn get(&self, name: &str) -> f64 {
        self.names
            .iter()
            .position(|n| n == name)
            .and_then(|i| self.values.get(i).copied())
            .unwrap_or(f64::NAN)
    }

    /// Names and values in schema order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, f64)> + '_ {
        self.names
            .iter()
            .map(String::as_str)
            .zip(self.values.iter().copied())
    }

    /// The JSON object stored in `assessment.features` (`NaN` → `null`).
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut map = serde_json::Map::new();
        for (name, value) in self.iter() {
            let v = if value.is_finite() {
                serde_json::Number::from_f64(round6(value)).map_or(Value::Null, Value::Number)
            } else {
                Value::Null
            };
            map.insert(name.to_owned(), v);
        }
        Value::Object(map)
    }

    /// The scorer's input row: the named columns in the given order. A name
    /// this code does not produce is an error (the caller falls back to
    /// `rules-only`).
    pub fn vector(&self, columns: &[String]) -> Result<Vec<f32>> {
        let mut out = Vec::with_capacity(columns.len());
        for c in columns {
            let Some(i) = self.names.iter().position(|n| n == c) else {
                return Err(Error::Invalid(format!(
                    "scorer expects feature {c}, which this build does not produce"
                )));
            };
            #[allow(clippy::cast_possible_truncation)]
            out.push(self.values.get(i).copied().unwrap_or(f64::NAN) as f32);
        }
        Ok(out)
    }
}

fn round6(v: f64) -> f64 {
    (v * 1_000_000.0).round() / 1_000_000.0
}

#[allow(clippy::cast_precision_loss)]
fn count(n: usize) -> f64 {
    n as f64
}

fn share(part: usize, whole: usize) -> f64 {
    if whole == 0 {
        f64::NAN
    } else {
        count(part) / count(whole)
    }
}

fn groups<'a>(claims: impl Iterator<Item = &'a ScoringClaim>) -> BTreeSet<&'a str> {
    claims.map(|c| c.independence_group.as_str()).collect()
}

fn max_weight<'a>(claims: impl Iterator<Item = &'a ScoringClaim>) -> f64 {
    claims
        .map(|c| f64::from(c.weight))
        .fold(
            f64::NAN,
            |acc, w| if acc.is_nan() || w > acc { w } else { acc },
        )
}

/// Builds the feature vector from the usable claims about an entity (claims
/// from disabled domains are ignored, HR-00), the association features and
/// the coverage context.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn build(
    claims: &[ScoringClaim],
    assoc: &Association,
    ctx: &ScoreContext,
    q: &QualifyingRules,
) -> Features {
    let scope: Vec<&ScoringClaim> = claims.iter().filter(|c| c.domain_enabled).collect();
    let qual: Vec<&ScoringClaim> = scope.iter().copied().filter(|c| qualifies(c, q)).collect();
    let mut f: BTreeMap<String, f64> = BTreeMap::new();

    for t in ClaimType::ALL {
        let n = scope.iter().filter(|c| c.claim_type == *t).count();
        let g = groups(qual.iter().copied().filter(|c| c.claim_type == *t)).len();
        f.insert(format!("n_{}", t.as_str()), count(n));
        f.insert(format!("g_{}", t.as_str()), count(g));
    }

    let explicit: Vec<&ScoringClaim> = scope.iter().copied().filter(|c| is_explicit(c)).collect();
    f.insert("n_explicit".into(), count(explicit.len()));
    f.insert(
        "g_explicit".into(),
        count(groups(qual.iter().copied().filter(|c| is_explicit(c))).len()),
    );
    f.insert(
        "n_explicit_primary".into(),
        count(
            explicit
                .iter()
                .filter(|c| c.reputation == ReputationTier::Primary)
                .count(),
        ),
    );
    f.insert(
        "max_w_explicit".into(),
        max_weight(explicit.iter().copied()),
    );

    let ties: Vec<&ScoringClaim> = scope.iter().copied().filter(|c| is_tie(c)).collect();
    f.insert("n_tie".into(), count(ties.len()));
    f.insert(
        "g_tie".into(),
        count(groups(qual.iter().copied().filter(|c| is_tie(c))).len()),
    );
    f.insert("max_w_tie".into(), max_weight(ties.iter().copied()));

    let scene: Vec<&ScoringClaim> = scope.iter().copied().filter(|c| is_scene(c)).collect();
    f.insert("n_scene".into(), count(scene.len()));
    f.insert(
        "g_scene".into(),
        count(groups(qual.iter().copied().filter(|c| is_scene(c))).len()),
    );
    let related: BTreeSet<_> = scene.iter().filter_map(|c| c.related_entity_id).collect();
    f.insert("n_scene_distinct_related".into(), count(related.len()));

    // Counter-evidence.
    f.insert(
        "n_refuting_statement".into(),
        count(scope.iter().filter(|c| is_refuting_statement(c)).count()),
    );
    let supporting: Vec<&ScoringClaim> =
        scope.iter().copied().filter(|c| is_supporting(c)).collect();
    let support_dates: Vec<PartialDate> = supporting.iter().filter_map(|c| dated(c)).collect();
    let latest_support = support_dates.iter().map(|d| d.date).max();
    let earliest_support = support_dates.iter().map(|d| d.date).min();
    let latest_disavowal = scope
        .iter()
        .filter(|c| c.claim_type == ClaimType::Disavowal)
        .filter_map(|c| rule_date(c))
        .max_by_key(|d| d.date);
    if let Some(d) = latest_disavowal {
        let contradicted = supporting
            .iter()
            .filter_map(|c| rule_date(c))
            .any(|s| is_after(s, d));
        f.insert(
            "disavowal_after_last_support".into(),
            if contradicted { 0.0 } else { 1.0 },
        );
        f.insert(
            "years_since_disavowal".into(),
            years_between(d.date, ctx.as_of),
        );
    } else {
        f.insert("disavowal_after_last_support".into(), f64::NAN);
        f.insert("years_since_disavowal".into(), f64::NAN);
    }

    // Source quality, over supporting claims.
    let all_groups = groups(supporting.iter().copied());
    let qual_groups = groups(supporting.iter().copied().filter(|c| qualifies(c, q)));
    f.insert("g_total".into(), count(all_groups.len()));
    f.insert("g_qualifying".into(), count(qual_groups.len()));
    let mut best_per_group: BTreeMap<&str, f64> = BTreeMap::new();
    for c in &supporting {
        let w = f64::from(c.weight);
        let e = best_per_group
            .entry(c.independence_group.as_str())
            .or_insert(w);
        if w > *e {
            *e = w;
        }
    }
    f.insert("sum_w".into(), best_per_group.values().sum());
    f.insert("max_w".into(), max_weight(supporting.iter().copied()));
    let n_sup = supporting.len();
    let rep_share = |r: ReputationTier| {
        share(
            supporting.iter().filter(|c| c.reputation == r).count(),
            n_sup,
        )
    };
    f.insert("share_research".into(), rep_share(ReputationTier::Research));
    f.insert(
        "share_journalism".into(),
        rep_share(ReputationTier::Journalism),
    );
    f.insert("share_crowd".into(), rep_share(ReputationTier::Crowd));

    // Recency (concern head only).
    f.insert(
        "years_since_latest_support".into(),
        latest_support.map_or(f64::NAN, |d| years_between(d, ctx.as_of)),
    );
    f.insert(
        "years_since_earliest_support".into(),
        earliest_support.map_or(f64::NAN, |d| years_between(d, ctx.as_of)),
    );
    let last_tie = ties
        .iter()
        .filter_map(|c| dated(c))
        .map(|d| d.date.year())
        .max();
    let active_until = ctx.end_year.unwrap_or_else(|| ctx.as_of.year());
    f.insert(
        "years_active_after_last_tie".into(),
        last_tie.map_or(f64::NAN, |y| f64::from((active_until - y).max(0))),
    );
    f.insert(
        "share_dated".into(),
        share(
            supporting.iter().filter(|c| c.event.is_some()).count(),
            n_sup,
        ),
    );

    // Verification.
    let confs: Vec<f64> = scope
        .iter()
        .filter_map(|c| c.extract_confidence.map(f64::from))
        .collect();
    f.insert("mean_extract_conf".into(), mean(&confs));
    let entails: Vec<f64> = scope
        .iter()
        .filter_map(|c| c.p_entail.map(f64::from))
        .collect();
    f.insert("mean_p_entail".into(), mean(&entails));
    f.insert(
        "share_approved".into(),
        share(scope.iter().filter(|c| c.approved()).count(), scope.len()),
    );
    f.insert(
        "n_rejected_by_reviewer".into(),
        f64::from(ctx.n_rejected_by_reviewer),
    );
    f.insert(
        "share_unsupported_in_runs".into(),
        if ctx.n_verified_total == 0 {
            f64::NAN
        } else {
            f64::from(ctx.n_not_supported) / f64::from(ctx.n_verified_total)
        },
    );

    // Language.
    let langs: BTreeSet<&str> = scope.iter().map(|c| c.quote_lang.as_str()).collect();
    f.insert("n_langs".into(), count(langs.len()));
    f.insert(
        "share_non_english".into(),
        share(
            scope.iter().filter(|c| c.quote_lang != "en").count(),
            scope.len(),
        ),
    );

    // Association.
    f.insert("assoc_1hop".into(), assoc.assoc_1hop);
    f.insert("assoc_2hop".into(), assoc.assoc_2hop);
    f.insert("assoc_score".into(), assoc.assoc_score);
    f.insert("assoc_max_contrib".into(), assoc.max_contrib);
    f.insert(
        "n_flagged_neighbours_1hop".into(),
        f64::from(assoc.n_flagged_1hop),
    );
    f.insert(
        "n_flagged_neighbours_2hop".into(),
        f64::from(assoc.n_flagged_2hop),
    );
    f.insert("n_t4_neighbours_1hop".into(), f64::from(assoc.n_t4_1hop));
    for k in ASSOC_KINDS {
        f.insert(
            format!("c_{k}"),
            assoc.per_kind.get(k).copied().unwrap_or(0.0),
        );
    }
    f.insert(
        "n_releases_on_flagged_labels".into(),
        f64::from(assoc.n_releases_on_flagged_labels),
    );
    f.insert(
        "n_flagged_festival_appearances".into(),
        f64::from(assoc.n_flagged_festival_appearances),
    );
    f.insert(
        "assoc_most_recent_year".into(),
        assoc.most_recent_year.map_or(f64::NAN, f64::from),
    );

    // Crowd.
    f.insert(
        "lastfm_tag_weight".into(),
        ctx.lastfm_tag_weight.unwrap_or(f64::NAN),
    );
    f.insert(
        "n_crowd_mentions".into(),
        count(
            scope
                .iter()
                .filter(|c| c.reputation == ReputationTier::Crowd)
                .count(),
        ),
    );

    // Coverage.
    f.insert("n_docs_checked".into(), f64::from(ctx.n_docs_checked));
    f.insert(
        "n_connectors_checked".into(),
        f64::from(ctx.n_connectors_checked),
    );
    f.insert(
        "has_profile_doc".into(),
        if ctx.has_profile_doc { 1.0 } else { 0.0 },
    );
    f.insert(
        "short_circuit".into(),
        if ctx.short_circuit { 1.0 } else { 0.0 },
    );

    // Entity.
    for k in EntityKind::ALL {
        f.insert(
            format!("kind_{}", k.as_str()),
            if *k == ctx.entity_kind { 1.0 } else { 0.0 },
        );
    }
    f.insert("n_same_name_entities".into(), f64::from(ctx.n_same_name));
    f.insert(
        "active_years".into(),
        ctx.begin_year
            .map_or(f64::NAN, |b| f64::from((active_until - b).max(0))),
    );

    let names = schema();
    let values = names
        .iter()
        .map(|n| f.get(n).copied().unwrap_or(f64::NAN))
        .collect();
    Features { names, values }
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        f64::NAN
    } else {
        values.iter().sum::<f64>() / count(values.len())
    }
}

#[cfg(test)]
pub(crate) mod testkit {
    //! Claim builders shared by the unit tests of the scoring modules.

    use bb_core::enums::{ClaimPolarity, ClaimType, EffectiveSource, ReputationTier, ReviewStatus};
    use bb_core::ids::{ClaimId, DocId};
    use bb_core::time::PartialDate;
    use time::macros::datetime;
    use uuid::Uuid;

    use super::ScoringClaim;

    /// A supported, pending claim of `claim_type` from `domain` (which is
    /// also its independence group), numbered `n` for a stable ID.
    pub(crate) fn claim(
        n: u128,
        claim_type: ClaimType,
        domain: &str,
        reputation: ReputationTier,
    ) -> ScoringClaim {
        let polarity = match claim_type {
            ClaimType::Disavowal | ClaimType::Denial => ClaimPolarity::Refutes,
            _ => ClaimPolarity::Supports,
        };
        ScoringClaim {
            id: ClaimId(Uuid::from_u128(n)),
            claim_type,
            polarity,
            quote: "quote text".to_owned(),
            quote_lang: "en".to_owned(),
            translation: None,
            event: None,
            effective: None,
            effective_source: EffectiveSource::Published,
            doc_id: DocId(Uuid::from_u128(1000 + n)),
            doc_published_at: None,
            doc_first_seen_at: datetime!(2026-01-01 00:00 UTC),
            connector: "news".to_owned(),
            domain: domain.to_owned(),
            reputation,
            weight: match reputation {
                ReputationTier::Crowd | ReputationTier::Unknown => 0.2,
                _ => 0.8,
            },
            independence_group: domain.to_owned(),
            domain_enabled: true,
            attributed_to: None,
            related_entity_id: None,
            related_entity_name: None,
            extract_confidence: Some(0.9),
            p_entail: Some(0.95),
            review_status: ReviewStatus::Pending,
            human_authored: false,
            model_versions: serde_json::json!({"s3": "s3@test"}),
            created_at: datetime!(2026-06-01 00:00 UTC),
        }
    }

    /// Sets an event year (and the matching effective date).
    pub(crate) fn in_year(mut c: ScoringClaim, year: i32) -> ScoringClaim {
        c.event = PartialDate::year(year);
        c.effective = c.event;
        c.effective_source = EffectiveSource::Event;
        c
    }

    /// Marks a claim approved.
    pub(crate) fn approved(mut c: ScoringClaim) -> ScoringClaim {
        c.review_status = ReviewStatus::Approved;
        c
    }
}

#[cfg(test)]
mod tests {
    use bb_core::enums::{ClaimType, ReputationTier};
    use time::macros::date;

    use super::testkit::{claim, in_year};
    use super::*;
    use crate::rules::Ruleset;

    #[test]
    fn schema_is_unique_and_stable_in_size() {
        let s = schema();
        let unique: BTreeSet<&String> = s.iter().collect();
        assert_eq!(unique.len(), s.len());
        assert!(s.contains(&"n_conviction".to_owned()));
        assert!(s.contains(&"c_shared_member".to_owned()));
        assert!(s.contains(&"kind_band".to_owned()));
        for r in RECENCY_FEATURES {
            assert!(s.iter().any(|n| n == r));
        }
    }

    #[test]
    fn counts_groups_and_missing_values() {
        let rs = Ruleset::builtin().unwrap();
        let claims = vec![
            in_year(
                claim(
                    1,
                    ClaimType::Conviction,
                    "news.example",
                    ReputationTier::Journalism,
                ),
                2004,
            ),
            claim(
                2,
                ClaimType::Conviction,
                "news.example",
                ReputationTier::Journalism,
            ),
            claim(
                3,
                ClaimType::AccusationOnly,
                "forum.example",
                ReputationTier::Crowd,
            ),
        ];
        let ctx = ScoreContext::empty(date!(2026 - 12 - 01));
        let f = build(&claims, &Association::default(), &ctx, &rs.qualifying);
        assert!((f.get("n_conviction") - 2.0).abs() < 1e-9);
        assert!((f.get("g_conviction") - 1.0).abs() < 1e-9);
        assert!((f.get("n_tie") - 2.0).abs() < 1e-9);
        assert!((f.get("g_total") - 2.0).abs() < 1e-9);
        assert!((f.get("g_qualifying") - 1.0).abs() < 1e-9);
        assert!((f.get("n_crowd_mentions") - 1.0).abs() < 1e-9);
        assert!(f.get("years_since_disavowal").is_nan());
        assert!(f.get("years_since_latest_support") > 22.0);
        assert!(f.get("no_such_feature").is_nan());
        let json = f.to_json();
        assert!(json.get("years_since_disavowal").unwrap().is_null());
        assert_eq!(json.as_object().unwrap().len(), schema().len());
    }

    #[test]
    fn vector_is_by_name_and_rejects_unknown_columns() {
        let rs = Ruleset::builtin().unwrap();
        let ctx = ScoreContext::empty(date!(2026 - 12 - 01));
        let f = build(&[], &Association::default(), &ctx, &rs.qualifying);
        let v = f
            .vector(&["kind_band".to_owned(), "n_tie".to_owned()])
            .unwrap();
        assert_eq!(v.len(), 2);
        assert!((v[0] - 1.0).abs() < 1e-6);
        assert!(f.vector(&["made_up".to_owned()]).is_err());
    }

    #[test]
    fn disabled_domains_are_out_of_scope() {
        let rs = Ruleset::builtin().unwrap();
        let mut c = claim(
            1,
            ClaimType::Lyrics,
            "news.example",
            ReputationTier::Journalism,
        );
        c.domain_enabled = false;
        let ctx = ScoreContext::empty(date!(2026 - 12 - 01));
        let f = build(&[c], &Association::default(), &ctx, &rs.qualifying);
        assert!(f.get("n_lyrics").abs() < 1e-9);
    }

    #[test]
    fn coarser_precision_comparison() {
        let y2010 = PartialDate::year(2010).unwrap();
        let d2010 = PartialDate::day(date!(2010 - 06 - 01));
        let d2011 = PartialDate::day(date!(2011 - 01 - 02));
        assert!(!is_after(d2010, y2010));
        assert!(is_after(d2011, y2010));
        assert!(!is_after(y2010, d2011));
    }
}
