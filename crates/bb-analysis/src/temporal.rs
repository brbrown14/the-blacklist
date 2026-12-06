//! Temporal analysis (`docs/04-analysis-engine/temporal-tracking.md`): when
//! the evidence dates from, whether ties are dormant, and why a published
//! assessment changed.
//!
//! Dormancy is a note. It never changes tier, floor, ceiling or confidence
//! (A-20); it adds the `dormant_ties` review reason and a sentence.

use std::collections::{BTreeMap, BTreeSet};

use bb_core::enums::{ChangeCause, ClaimRole, ClaimType, EffectiveSource};
use bb_core::ids::{ClaimId, EntityId};
use bb_core::text::match_form;
use bb_core::time::PartialDate;
use bb_core::Tier;
use bb_db::repo::assessment::{Assessment, CitedClaim};
use bb_db::repo::graph::Member;
use serde_json::{json, Value};
use time::Date;

use crate::features::{dated, is_counter, is_supporting, ScoringClaim};
use crate::rules::Disavowal;

/// A date with the claim it comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DatedRef {
    /// The date.
    pub date: PartialDate,
    /// The claim.
    pub claim_id: ClaimId,
}

impl DatedRef {
    fn to_json(self) -> Value {
        json!({"date": self.date.display(), "precision": self.date.precision.as_str(), "claim_id": self.claim_id.to_string()})
    }
}

/// A band member named by a decisive member-level claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplicatedMember {
    /// The person.
    pub person_id: EntityId,
    /// Year the person left, when every tenure has ended.
    pub left_year: Option<i32>,
    /// The claims that name the person.
    pub claim_ids: Vec<ClaimId>,
}

/// The temporal block of an assessment.
#[derive(Debug, Clone, PartialEq)]
pub struct TemporalBlock {
    /// Most recent dated supporting claim.
    pub latest_support: Option<DatedRef>,
    /// Earliest dated supporting claim.
    pub earliest_support: Option<DatedRef>,
    /// Most recent dated counter-evidence.
    pub latest_refute: Option<DatedRef>,
    /// Year → (supporting, refuting) claim counts.
    pub by_year: BTreeMap<i32, (u32, u32)>,
    /// Documents about the entity published in the last 24 months.
    pub docs_last_24m: i64,
    /// Releases in the last 24 months.
    pub releases_last_24m: i64,
    /// Members named by decisive member-level claims.
    pub implicated_members: Vec<ImplicatedMember>,
    /// Every implicated member has left.
    pub members_departed: bool,
    /// The ties are dormant.
    pub dormant: bool,
    /// One label; see the spec for the order.
    pub trajectory: &'static str,
}

impl TemporalBlock {
    /// `rule_trace.temporal`: public-safe (no person data, G-12). The public
    /// API serves this object as the band page's `temporal`.
    #[must_use]
    pub fn public_json(&self) -> Value {
        json!({
            "latest_support_year": self.latest_support.map(|d| d.date.date.year()),
            "latest_refute_year": self.latest_refute.map(|d| d.date.date.year()),
            "earliest_support_year": self.earliest_support.map(|d| d.date.date.year()),
            "dormant": self.dormant,
            "members_departed": self.members_departed,
            "trajectory": self.trajectory,
            "latest_support": self.latest_support.map(DatedRef::to_json),
            "earliest_support": self.earliest_support.map(DatedRef::to_json),
            "latest_refute": self.latest_refute.map(DatedRef::to_json),
            "by_year": self.by_year.iter()
                .map(|(y, (s, r))| json!({"year": y, "supports": s, "refutes": r}))
                .collect::<Vec<_>>(),
            "recent_activity": {"docs_last_24m": self.docs_last_24m, "releases_last_24m": self.releases_last_24m},
        })
    }

    /// `rule_trace.temporal_internal`: the part that names persons; console
    /// only.
    #[must_use]
    pub fn internal_json(&self) -> Value {
        json!({"implicated_members": self.implicated_members.iter().map(|m| json!({
            "person_id": m.person_id.to_string(),
            "left_year": m.left_year,
            "claim_ids": m.claim_ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
        })).collect::<Vec<_>>()})
    }
}

/// Inputs of [`compute`].
#[derive(Debug, Clone)]
pub struct TemporalInput<'a> {
    /// Usable claims about the entity.
    pub claims: &'a [ScoringClaim],
    /// Claims cited as decisive.
    pub decisive: &'a [ClaimId],
    /// The tier the rules decided.
    pub tier: Tier,
    /// HR-90 result.
    pub disavowal: Disavowal,
    /// The tier has direct evidence (not association only).
    pub direct_evidence: bool,
    /// Members of the entity.
    pub members: &'a [Member],
    /// Documents published in the last 24 months.
    pub docs_last_24m: i64,
    /// Releases in the last 24 months.
    pub releases_last_24m: i64,
    /// "Today".
    pub as_of: Date,
    /// `rules.temporal.dormancy_years`.
    pub dormancy_years: u32,
}

fn pick(refs: &[DatedRef], latest: bool) -> Option<DatedRef> {
    let mut best: Option<DatedRef> = None;
    for r in refs {
        let better = match best {
            None => true,
            Some(b) => {
                if latest {
                    (r.date.date, b.claim_id) > (b.date.date, r.claim_id)
                } else {
                    (r.date.date, r.claim_id) < (b.date.date, b.claim_id)
                }
            }
        };
        if better {
            best = Some(*r);
        }
    }
    best
}

/// Computes the temporal block.
#[must_use]
pub fn compute(input: &TemporalInput<'_>) -> TemporalBlock {
    let scope: Vec<&ScoringClaim> = input.claims.iter().filter(|c| c.domain_enabled).collect();
    let supporting: Vec<&ScoringClaim> =
        scope.iter().copied().filter(|c| is_supporting(c)).collect();
    let refuting: Vec<&ScoringClaim> = scope.iter().copied().filter(|c| is_counter(c)).collect();
    let refs = |claims: &[&ScoringClaim]| -> Vec<DatedRef> {
        claims
            .iter()
            .filter_map(|c| {
                dated(c).map(|date| DatedRef {
                    date,
                    claim_id: c.id,
                })
            })
            .collect()
    };
    let support_refs = refs(&supporting);
    let refute_refs = refs(&refuting);
    let latest_support = pick(&support_refs, true);
    let earliest_support = pick(&support_refs, false);
    let latest_refute = pick(&refute_refs, true);

    let mut by_year: BTreeMap<i32, (u32, u32)> = BTreeMap::new();
    for r in &support_refs {
        by_year.entry(r.date.date.year()).or_insert((0, 0)).0 += 1;
    }
    for r in &refute_refs {
        by_year.entry(r.date.date.year()).or_insert((0, 0)).1 += 1;
    }

    // Implicated members.
    let mut implicated: Vec<ImplicatedMember> = Vec::new();
    let mut unmatched = false;
    for c in scope.iter().filter(|c| {
        input.decisive.contains(&c.id)
            && matches!(
                c.claim_type,
                ClaimType::MemberOrgMembership | ClaimType::Conviction | ClaimType::Statement
            )
    }) {
        let person = c
            .attributed_to
            .as_deref()
            .map(match_form)
            .filter(|n| !n.is_empty())
            .and_then(|needle| {
                input.members.iter().find(|m| {
                    match_form(&m.name) == needle
                        || m.alias_norms.iter().any(|a| match_form(a) == needle)
                })
            });
        match person {
            Some(m) => {
                if let Some(existing) = implicated.iter_mut().find(|i| i.person_id == m.person_id) {
                    existing.claim_ids.push(c.id);
                } else {
                    implicated.push(ImplicatedMember {
                        person_id: m.person_id,
                        left_year: if m.has_open_tenure {
                            None
                        } else {
                            m.last_end.map(time::Date::year)
                        },
                        claim_ids: vec![c.id],
                    });
                }
            }
            None => unmatched = true,
        }
    }
    let members_departed =
        !implicated.is_empty() && !unmatched && implicated.iter().all(|m| m.left_year.is_some());

    // Dormancy.
    let window_start =
        input.as_of.year() - i32::try_from(input.dormancy_years).unwrap_or(i32::MAX / 2);
    let recent_undated = supporting.iter().any(|c| {
        (c.effective_source == EffectiveSource::FirstSeen || dated(c).is_none())
            && c.doc_first_seen_at.date().year() > window_start
    });
    let dormant = matches!(input.tier.value(), 2..=4)
        && input.direct_evidence
        && latest_support.is_some_and(|d| d.date.date.year() <= window_start)
        && !recent_undated
        && (input.docs_last_24m >= 3 || input.releases_last_24m >= 1);

    let new_cutoff = input.as_of - time::Duration::days(730);
    let trajectory = if input.disavowal == Disavowal::Contradicted {
        "contradicted_disavowal"
    } else if input.disavowal == Disavowal::Applied {
        "disavowed"
    } else if dormant {
        "dormant"
    } else if input.tier.value() >= 2
        && input.direct_evidence
        && earliest_support.is_some_and(|d| d.date.date >= new_cutoff)
    {
        "new"
    } else if input.tier.value() >= 2 && input.direct_evidence {
        "active"
    } else {
        "none"
    };

    TemporalBlock {
        latest_support,
        earliest_support,
        latest_refute,
        by_year,
        docs_last_24m: input.docs_last_24m,
        releases_last_24m: input.releases_last_24m,
        implicated_members: implicated,
        members_departed,
        dormant,
        trajectory,
    }
}

// ---------------------------------------------------------------------------
// Why an assessment changed
// ---------------------------------------------------------------------------

fn evidence_ids(cited: &[CitedClaim]) -> BTreeSet<ClaimId> {
    cited
        .iter()
        .filter(|c| matches!(c.role, ClaimRole::Decisive | ClaimRole::Supporting))
        .map(|c| c.claim_id)
        .collect()
}

fn association_keys(trace: &Value) -> BTreeSet<(String, String)> {
    trace
        .get("association")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|e| {
                    Some((
                        e.get("neighbour")?.as_str()?.to_owned(),
                        e.get("relation")?.as_str()?.to_owned(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn trace_str<'a>(a: &'a Assessment, path: &[&str]) -> Option<&'a str> {
    let mut cur = &a.rule_trace;
    for p in path {
        cur = cur.get(p)?;
    }
    cur.as_str()
}

fn trace_dormant(a: &Assessment) -> bool {
    a.rule_trace
        .get("temporal")
        .and_then(|t| t.get("dormant"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn method_note(old: &Assessment, new: &Assessment) -> Option<String> {
    let suffix = "no change in the evidence";
    if old.ruleset_version != new.ruleset_version {
        return Some(format!(
            "Rating rules updated (version {}); {suffix}",
            new.ruleset_version.as_deref().unwrap_or("unknown")
        ));
    }
    if old.scorer_version != new.scorer_version {
        return Some(format!(
            "Scoring model updated ({}); {suffix}",
            new.scorer_version.as_deref().unwrap_or("unknown")
        ));
    }
    if old.model_versions != new.model_versions {
        let changed = new
            .model_versions
            .as_object()
            .and_then(|m| {
                m.iter()
                    .find(|(k, v)| old.model_versions.get(k.as_str()) != Some(*v))
            })
            .map(|(k, v)| format!("{k}: {}", v.as_str().unwrap_or("updated")));
        return Some(match changed {
            Some(c) => format!("Analysis models updated ({c}); {suffix}"),
            None => format!("Analysis models updated; {suffix}"),
        });
    }
    if old.summary_version != new.summary_version
        || old.rule_trace.get("wording_version") != new.rule_trace.get("wording_version")
    {
        return Some(format!("Wording updated; {suffix}"));
    }
    None
}

/// Derives `change_cause` and `change_note` for a new assessment that
/// replaces a published one. First match wins; `(None, None)` when no listed
/// cause applies.
#[must_use]
pub fn change_cause(
    old: &Assessment,
    old_cited: &[CitedClaim],
    new: &Assessment,
    new_cited: &[CitedClaim],
) -> (Option<ChangeCause>, Option<String>) {
    let trigger = trace_str(new, &["trigger_reason"]).unwrap_or("");
    if matches!(trigger, "claim_review" | "override" | "dispute")
        || (new.override_tier.is_some() && old.override_tier != new.override_tier)
    {
        return (Some(ChangeCause::ReviewDecision), None);
    }
    let old_traj = trace_str(old, &["temporal", "trajectory"]).unwrap_or("");
    let new_traj = trace_str(new, &["temporal", "trajectory"]).unwrap_or("");
    if new.tier == Tier::T1 && old.effective_tier() != Tier::T1 {
        return (Some(ChangeCause::Disavowal), None);
    }
    if new_traj == "contradicted_disavowal" && old_traj != "contradicted_disavowal" {
        return (Some(ChangeCause::DisavowalContradicted), None);
    }
    let method = method_note(old, new);
    let old_ids = evidence_ids(old_cited);
    let new_ids = evidence_ids(new_cited);
    let gained = new_cited.iter().any(|c| {
        new_ids.contains(&c.claim_id)
            && !old_ids.contains(&c.claim_id)
            && c.created_at > old.created_at
    });
    let gained_any = new_ids.difference(&old_ids).next().is_some();
    let lost = old_ids.difference(&new_ids).next().is_some();
    let version_run = trace_str(new, &["run_trigger"]) == Some("version_change");
    if (gained || gained_any) && method.is_some() && (version_run || !gained) {
        return (Some(ChangeCause::MethodChange), method);
    }
    if gained {
        return (Some(ChangeCause::NewEvidence), None);
    }
    if lost {
        return (Some(ChangeCause::EvidenceRemoved), None);
    }
    if association_keys(&old.rule_trace) != association_keys(&new.rule_trace) {
        return (Some(ChangeCause::AssociationChange), None);
    }
    if method.is_some() {
        return (Some(ChangeCause::MethodChange), method);
    }
    if trace_dormant(new) && !trace_dormant(old) {
        return (Some(ChangeCause::DormancyNoted), None);
    }
    (None, None)
}

#[cfg(test)]
mod tests {
    use bb_core::enums::{AssessmentStatus, ClaimType as T, ReputationTier as R, ReviewStatus};
    use bb_core::ids::AssessmentId;
    use time::macros::{date, datetime};
    use uuid::Uuid;

    use super::*;
    use crate::features::testkit::{claim, in_year};

    fn input<'a>(
        claims: &'a [ScoringClaim],
        decisive: &'a [ClaimId],
        members: &'a [Member],
    ) -> TemporalInput<'a> {
        TemporalInput {
            claims,
            decisive,
            tier: Tier::T3,
            disavowal: Disavowal::None,
            direct_evidence: true,
            members,
            docs_last_24m: 5,
            releases_last_24m: 0,
            as_of: date!(2026 - 12 - 01),
            dormancy_years: 8,
        }
    }

    #[test]
    fn dormant_needs_old_evidence_and_recent_activity() {
        let claims = [in_year(
            claim(1, T::Conviction, "a.example", R::Journalism),
            2004,
        )];
        let t = compute(&input(&claims, &[], &[]));
        assert!(t.dormant);
        assert_eq!(t.trajectory, "dormant");
        assert_eq!(t.public_json()["latest_support_year"], 2004);

        let mut quiet = input(&claims, &[], &[]);
        quiet.docs_last_24m = 1;
        assert!(!compute(&quiet).dormant);

        let recent = [in_year(
            claim(1, T::Conviction, "a.example", R::Journalism),
            2022,
        )];
        let t = compute(&input(&recent, &[], &[]));
        assert!(!t.dormant);
        assert_eq!(t.trajectory, "active");

        let mut t0 = input(&claims, &[], &[]);
        t0.tier = Tier::T0;
        assert!(!compute(&t0).dormant);
    }

    #[test]
    fn undated_recent_claim_blocks_dormancy() {
        let mut undated = claim(2, T::Festival, "b.example", R::Journalism);
        undated.effective_source = EffectiveSource::FirstSeen;
        let claims = [
            in_year(claim(1, T::Conviction, "a.example", R::Journalism), 2004),
            undated,
        ];
        assert!(!compute(&input(&claims, &[], &[])).dormant);
    }

    #[test]
    fn trajectory_order() {
        let claims = [in_year(
            claim(1, T::Conviction, "a.example", R::Journalism),
            2004,
        )];
        let mut i = input(&claims, &[], &[]);
        i.disavowal = Disavowal::Contradicted;
        assert_eq!(compute(&i).trajectory, "contradicted_disavowal");
        i.disavowal = Disavowal::Applied;
        i.tier = Tier::T1;
        let t = compute(&i);
        assert_eq!(t.trajectory, "disavowed");
        assert!(!t.dormant);

        let fresh = [in_year(
            claim(1, T::Conviction, "a.example", R::Journalism),
            2026,
        )];
        assert_eq!(compute(&input(&fresh, &[], &[])).trajectory, "new");
        let mut none = input(&[], &[], &[]);
        none.tier = Tier::T0;
        assert_eq!(compute(&none).trajectory, "none");
    }

    #[test]
    fn departed_members() {
        let mut c = in_year(claim(1, T::Conviction, "a.example", R::Journalism), 2004);
        c.attributed_to = Some("Jan Novak".to_owned());
        let decisive = [c.id];
        let mut m = Member {
            person_id: EntityId(Uuid::from_u128(77)),
            name: "Jan Novák".to_owned(),
            alias_norms: vec!["jan novak".to_owned()],
            has_open_tenure: false,
            last_end: Some(date!(2012 - 01 - 01)),
        };
        let claims = [c];
        let members = [m.clone()];
        let t = compute(&input(&claims, &decisive, &members));
        assert!(t.members_departed);
        assert_eq!(t.implicated_members[0].left_year, Some(2012));
        assert!(t.public_json().get("implicated_members").is_none());
        assert_eq!(
            t.internal_json()["implicated_members"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        m.has_open_tenure = true;
        let members = [m];
        assert!(!compute(&input(&claims, &decisive, &members)).members_departed);
        assert!(!compute(&input(&claims, &decisive, &[])).members_departed);
    }

    fn assessment(n: u128, tier: Tier, trace: Value) -> Assessment {
        Assessment {
            id: AssessmentId(Uuid::from_u128(n)),
            entity_id: EntityId(Uuid::from_u128(1)),
            run_id: None,
            tier,
            model_tier: None,
            score: None,
            confidence: 0.5,
            features: json!({}),
            rule_trace: trace,
            summary: None,
            coverage: json!({}),
            status: AssessmentStatus::Draft,
            override_tier: None,
            override_reason: None,
            ruleset_version: Some("1".into()),
            scorer_version: Some("rules-only".into()),
            summary_version: Some("template@1".into()),
            model_versions: json!({"s3": "s3@aaa"}),
            change_cause: None,
            change_note: None,
            publish_hold: false,
            withdrawn_reason: None,
            reviewed_by: None,
            second_reviewed_by: None,
            published_at: None,
            superseded_at: None,
            created_at: datetime!(2026-06-01 00:00 UTC),
            updated_at: datetime!(2026-06-01 00:00 UTC),
        }
    }

    fn cited(n: u128, created: time::OffsetDateTime) -> CitedClaim {
        CitedClaim {
            claim_id: ClaimId(Uuid::from_u128(n)),
            role: ClaimRole::Decisive,
            review_status: ReviewStatus::Pending,
            created_at: created,
            usable: true,
        }
    }

    #[test]
    fn change_causes() {
        let old = assessment(1, Tier::T2, json!({}));
        let early = datetime!(2026-01-01 00:00 UTC);
        let late = datetime!(2026-09-01 00:00 UTC);

        let new = assessment(2, Tier::T3, json!({}));
        let (c, _) = change_cause(
            &old,
            &[cited(1, early)],
            &new,
            &[cited(1, early), cited(2, late)],
        );
        assert_eq!(c, Some(ChangeCause::NewEvidence));

        let (c, _) = change_cause(
            &old,
            &[cited(1, early), cited(2, early)],
            &new,
            &[cited(1, early)],
        );
        assert_eq!(c, Some(ChangeCause::EvidenceRemoved));

        let t1 = assessment(2, Tier::T1, json!({}));
        assert_eq!(
            change_cause(&old, &[], &t1, &[]).0,
            Some(ChangeCause::Disavowal)
        );

        let mut method = assessment(2, Tier::T2, json!({}));
        method.model_versions = json!({"s3": "s3@bbb"});
        let (c, note) = change_cause(&old, &[cited(1, early)], &method, &[cited(1, early)]);
        assert_eq!(c, Some(ChangeCause::MethodChange));
        assert!(note.unwrap().contains("s3@bbb"));

        let dormant = assessment(
            2,
            Tier::T2,
            json!({"temporal": {"dormant": true, "trajectory": "dormant"}}),
        );
        assert_eq!(
            change_cause(&old, &[], &dormant, &[]).0,
            Some(ChangeCause::DormancyNoted)
        );

        let assoc = assessment(
            2,
            Tier::T2,
            json!({"association": [{"neighbour": "n", "relation": "split_with_flagged"}]}),
        );
        assert_eq!(
            change_cause(&old, &[], &assoc, &[]).0,
            Some(ChangeCause::AssociationChange)
        );

        let review = assessment(2, Tier::T2, json!({"trigger_reason": "claim_review"}));
        assert_eq!(
            change_cause(&old, &[], &review, &[]).0,
            Some(ChangeCause::ReviewDecision)
        );
        assert_eq!(
            change_cause(&old, &[], &assessment(2, Tier::T2, json!({})), &[]).0,
            None
        );
    }
}
