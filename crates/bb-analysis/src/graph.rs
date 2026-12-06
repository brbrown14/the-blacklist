//! Association features from the entity graph
//! (`docs/04-analysis-engine/graph-propagation.md`).
//!
//! [`load`] reads the neighbourhood; [`compute`] is pure arithmetic:
//! `c = w × τ(F) × ρ × o × δ^(hop−1)`, saturated per (relation, neighbour),
//! combined as `1 − Π(1 − c)`. Association can support T2 at most; the rules
//! enforce that, this module only produces numbers and a trace.

use std::collections::{BTreeMap, BTreeSet};

use bb_core::enums::EntityKind;
use bb_core::ids::{EdgeId, EntityId};
use bb_core::Result;
use bb_db::repo::graph::{self as repo, Link, LinkSpan};
use bb_db::Conn;
use serde::Deserialize;
use serde_json::{json, Value};
use time::Date;

/// Relation weights (`[graph.weights]`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphWeights {
    /// Released on a flagged label.
    pub on_flagged_label: f64,
    /// Played at a flagged festival.
    pub at_flagged_festival: f64,
    /// Split release with a flagged band.
    pub split_with_flagged: f64,
    /// Collaboration with a flagged band.
    pub collab_with_flagged: f64,
    /// Shares a member with a flagged band.
    pub shared_member: f64,
    /// A member belongs to a flagged organisation.
    pub member_in_flagged_org: f64,
    /// Shares an unflagged label with a flagged band (hop 2).
    pub label_mate: f64,
    /// Shares an unflagged festival bill with a flagged band (hop 2).
    pub festival_bill: f64,
}

/// Hub limits (`[graph.hubs]`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphHubs {
    /// Labels with more bands are not intermediates.
    pub label_max: i32,
    /// Festivals with more bands are not intermediates.
    pub festival_max: i32,
    /// Persons in more bands are not intermediates.
    pub person_max: i32,
    /// Bands with more band-to-band links are not intermediates.
    pub band_max: i32,
}

/// The `[graph]` table of the ruleset.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphRules {
    /// Factor per hop beyond the first.
    pub damping: f64,
    /// Cap on the combined contribution of one (relation, neighbour).
    pub kind_cap: f64,
    /// Cap on the hop-2 aggregate.
    pub hop2_cap: f64,
    /// τ for a T4 neighbour.
    pub tau_t4: f64,
    /// τ for a T3 neighbour.
    pub tau_t3: f64,
    /// Half-life of the recency factor, in years.
    pub recency_half_life_years: f64,
    /// Recency factor of an undated link.
    pub recency_unknown: f64,
    /// Tenures this many years apart still count as overlapping.
    pub overlap_years: i64,
    /// Overlap factor when tenures do not overlap.
    pub overlap_none: f64,
    /// Factor for session, live or guest members.
    pub guest_factor: f64,
    /// Factor when the link predates the neighbour's own evidence.
    pub predates_factor: f64,
    /// Most intermediate bands expanded for second-degree links.
    pub max_intermediates: usize,
    /// Relation weights.
    pub weights: GraphWeights,
    /// Hub limits.
    pub hubs: GraphHubs,
}

/// A link E – X – F through an unflagged band X.
#[derive(Debug, Clone, PartialEq)]
pub struct SecondLink {
    /// E → X.
    pub first: Link,
    /// X → F (F flagged).
    pub second: Link,
}

/// The neighbourhood of an entity, as read from the database.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GraphInput {
    /// Hop-1 links of the entity (flagged or not).
    pub direct: Vec<Link>,
    /// Hop-2 links through an unflagged label or festival to a flagged band.
    pub co_listed: Vec<Link>,
    /// Hop-2 links through an unflagged band.
    pub second: Vec<SecondLink>,
}

/// One contribution to the association score (a `rule_trace.association`
/// entry).
#[derive(Debug, Clone, PartialEq)]
pub struct Contribution {
    /// The flagged neighbour.
    pub neighbour: EntityId,
    /// Its name.
    pub name: String,
    /// Its kind.
    pub kind: EntityKind,
    /// Relation name (`on_flagged_label`, `label_mate`, `second_degree`, …).
    pub relation: String,
    /// The edges the link rests on.
    pub edge_ids: Vec<EdgeId>,
    /// Neighbour's tier (3 or 4).
    pub tier: i16,
    /// Relation weight.
    pub w: f64,
    /// Recency factor.
    pub rho: f64,
    /// 1 or 2.
    pub hop: u8,
    /// The contribution after every factor.
    pub contribution: f64,
    /// Year of the link, when dated.
    pub year: Option<i32>,
    /// The neighbour's assessment was published without review.
    pub from_unreviewed: bool,
    /// The link predates the neighbour's own earliest evidence.
    pub predates_evidence: bool,
    /// Tenure-overlap factor (shared members).
    pub overlap: Option<f64>,
    /// Intermediate entity.
    pub via: Option<EntityId>,
}

impl Contribution {
    /// The trace entry.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "neighbour": self.neighbour.to_string(),
            "name": self.name,
            "kind": self.kind.as_str(),
            "relation": self.relation,
            "edge_ids": self.edge_ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "tier": self.tier,
            "w": round3(self.w),
            "rho": round3(self.rho),
            "hop": self.hop,
            "contribution": round3(self.contribution),
            "year": self.year,
            "from_unreviewed": self.from_unreviewed,
            "predates_evidence": self.predates_evidence,
        });
        if let Some(map) = v.as_object_mut() {
            if let Some(o) = self.overlap {
                map.insert("overlap".to_owned(), json!(round3(o)));
            }
            if let Some(via) = self.via {
                map.insert("via".to_owned(), json!(via.to_string()));
            }
        }
        v
    }
}

/// Association features and their trace.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Association {
    /// Hop-1 aggregate.
    pub assoc_1hop: f64,
    /// Hop-2 aggregate (capped).
    pub assoc_2hop: f64,
    /// Both combined.
    pub assoc_score: f64,
    /// Largest single (relation, neighbour) contribution.
    pub max_contrib: f64,
    /// Distinct flagged hop-1 neighbours.
    pub n_flagged_1hop: u32,
    /// Distinct flagged hop-2 neighbours.
    pub n_flagged_2hop: u32,
    /// Distinct T4 hop-1 neighbours.
    pub n_t4_1hop: u32,
    /// Hop-1 aggregate per relation.
    pub per_kind: BTreeMap<String, f64>,
    /// Release links to flagged labels.
    pub n_releases_on_flagged_labels: u32,
    /// Appearance links to flagged festivals.
    pub n_flagged_festival_appearances: u32,
    /// Year of the most recent dated link.
    pub most_recent_year: Option<i32>,
    /// Distinct flagged neighbours reached by a release, festival or split
    /// record (HR-40 (d)).
    pub n_structural: u32,
    /// Hop-1 contribution per neighbour, largest first.
    pub per_neighbour: Vec<(EntityId, f64)>,
    /// Every contribution: hop ascending, contribution descending.
    pub contributions: Vec<Contribution>,
}

impl Association {
    /// Hop-1 neighbours whose combined contribution is at least `min`.
    #[must_use]
    pub fn neighbours_at_least(&self, min: f64) -> usize {
        self.per_neighbour
            .iter()
            .filter(|(_, c)| *c + 1e-9 >= min)
            .count()
    }

    /// The `rule_trace.association` array.
    #[must_use]
    pub fn trace(&self) -> Value {
        Value::Array(
            self.contributions
                .iter()
                .map(Contribution::to_json)
                .collect(),
        )
    }
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn tau(tier: Option<i16>, rules: &GraphRules) -> Option<f64> {
    match tier {
        Some(4) => Some(rules.tau_t4),
        Some(3) => Some(rules.tau_t3),
        _ => None,
    }
}

fn decay(date: Date, as_of: Date, rules: &GraphRules) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let years = ((as_of - date).whole_days() as f64 / 365.25).max(0.0);
    if rules.recency_half_life_years <= 0.0 {
        return 1.0;
    }
    0.5_f64.powf(years / rules.recency_half_life_years)
}

/// Recency of a point relation (release, appearance, split): the edge's end
/// date, else its start date.
fn rho_point(span: &LinkSpan, as_of: Date, rules: &GraphRules) -> (f64, Option<i32>) {
    match span.end.or(span.start) {
        Some(d) => (decay(d, as_of, rules), Some(d.year())),
        None => (rules.recency_unknown, None),
    }
}

/// Recency of a membership: ended → decays from the end; started and not
/// ended → current; undated → unknown.
fn rho_membership(span: &LinkSpan, as_of: Date, rules: &GraphRules) -> (f64, Option<i32>) {
    match (span.start, span.end) {
        (_, Some(end)) => (decay(end, as_of, rules), Some(end.year())),
        (Some(_), None) => (1.0, Some(as_of.year())),
        (None, None) => (rules.recency_unknown, None),
    }
}

fn is_guest(span: &LinkSpan) -> bool {
    span.role.as_deref().is_some_and(|r| {
        let r = r.to_lowercase();
        r.contains("session") || r.contains("live") || r.contains("guest")
    })
}

/// Tenure overlap of one person in two bands.
fn overlap(a: &LinkSpan, b: &LinkSpan, as_of: Date, rules: &GraphRules) -> f64 {
    let interval = |s: &LinkSpan| -> Option<(Date, Date)> {
        match (s.start, s.end) {
            (Some(st), Some(en)) => Some((st, en)),
            (Some(st), None) => Some((st, as_of)),
            (None, Some(en)) => Some((en, en)),
            (None, None) => None,
        }
    };
    let mut o = match (interval(a), interval(b)) {
        (Some((a0, a1)), Some((b0, b1))) => {
            let gap_days = (a0.max(b0) - a1.min(b1)).whole_days();
            #[allow(clippy::cast_precision_loss)]
            let limit = rules.overlap_years as f64 * 365.25;
            #[allow(clippy::cast_precision_loss)]
            if gap_days as f64 <= limit {
                1.0
            } else {
                rules.overlap_none
            }
        }
        _ => 1.0,
    };
    if is_guest(a) || is_guest(b) {
        o *= rules.guest_factor;
    }
    o
}

struct Factors {
    relation: &'static str,
    w: f64,
    rho: f64,
    year: Option<i32>,
    overlap: Option<f64>,
}

/// Weight, recency and overlap of one hop-1 link, by its relation.
fn hop1_factors(link: &Link, as_of: Date, rules: &GraphRules) -> Option<Factors> {
    let w = &rules.weights;
    let f = match link.relation.as_str() {
        "released_on" => {
            let (rho, year) = rho_point(&link.a, as_of, rules);
            Factors {
                relation: "on_flagged_label",
                w: w.on_flagged_label,
                rho,
                year,
                overlap: None,
            }
        }
        "played_at" => {
            let (rho, year) = rho_point(&link.a, as_of, rules);
            Factors {
                relation: "at_flagged_festival",
                w: w.at_flagged_festival,
                rho,
                year,
                overlap: None,
            }
        }
        "split_with" => {
            let (rho, year) = rho_point(&link.a, as_of, rules);
            Factors {
                relation: "split_with_flagged",
                w: w.split_with_flagged,
                rho,
                year,
                overlap: None,
            }
        }
        "collab" => {
            let (rho, year) = rho_point(&link.a, as_of, rules);
            Factors {
                relation: "collab_with_flagged",
                w: w.collab_with_flagged,
                rho,
                year,
                overlap: None,
            }
        }
        "shared_member" => {
            let far = link.b.as_ref().unwrap_or(&link.a);
            let (rho, year) = rho_membership(far, as_of, rules);
            let o = link
                .b
                .as_ref()
                .map_or(1.0, |b| overlap(&link.a, b, as_of, rules));
            Factors {
                relation: "shared_member",
                w: w.shared_member,
                rho,
                year,
                overlap: Some(o),
            }
        }
        "member_in_org" => {
            let far = link.b.as_ref().unwrap_or(&link.a);
            let (rho, year) = rho_membership(far, as_of, rules);
            Factors {
                relation: "member_in_flagged_org",
                w: w.member_in_flagged_org,
                rho,
                year,
                overlap: None,
            }
        }
        _ => return None,
    };
    Some(f)
}

fn predates(year: Option<i32>, link: &Link) -> bool {
    matches!((year, link.to_earliest_support_year), (Some(y), Some(e)) if y < e)
}

fn saturate(values: impl Iterator<Item = f64>) -> f64 {
    1.0 - values.fold(1.0, |acc, c| acc * (1.0 - c.clamp(0.0, 1.0)))
}

/// Computes the association features. `cap` is `analysis.graph.cap`, a final
/// clamp on `assoc_score`.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn compute(input: &GraphInput, rules: &GraphRules, as_of: Date, cap: f64) -> Association {
    let mut contributions: Vec<Contribution> = Vec::new();

    for link in &input.direct {
        let Some(t) = tau(link.to_tier, rules) else {
            continue;
        };
        let Some(f) = hop1_factors(link, as_of, rules) else {
            continue;
        };
        let pre = predates(f.year, link);
        let mut c = f.w * t * f.rho * f.overlap.unwrap_or(1.0);
        if pre {
            c *= rules.predates_factor;
        }
        contributions.push(Contribution {
            neighbour: link.to_id,
            name: link.to_name.clone(),
            kind: link.to_kind,
            relation: f.relation.to_owned(),
            edge_ids: link.edge_ids.clone(),
            tier: link.to_tier.unwrap_or(0),
            w: f.w,
            rho: f.rho,
            hop: 1,
            contribution: c,
            year: f.year,
            from_unreviewed: !link.to_reviewed,
            predates_evidence: pre,
            overlap: f.overlap,
            via: link.via_id,
        });
    }

    for link in &input.co_listed {
        let Some(t) = tau(link.to_tier, rules) else {
            continue;
        };
        let (relation, w) = match link.relation.as_str() {
            "released_on" => ("label_mate", rules.weights.label_mate),
            "played_at" => ("festival_bill", rules.weights.festival_bill),
            _ => continue,
        };
        let (rho_a, year_a) = rho_point(&link.a, as_of, rules);
        let (rho, year) = match link.b.as_ref() {
            Some(b) => {
                let (rho_b, year_b) = rho_point(b, as_of, rules);
                (
                    rho_a.min(rho_b),
                    if rho_b < rho_a { year_b } else { year_a },
                )
            }
            None => (rho_a, year_a),
        };
        let degree = f64::from(link.via_degree.unwrap_or(0).max(0));
        let hub = 1.0 / (2.0 + degree).log2();
        let pre = predates(year, link);
        let mut c = w * t * rho * rules.damping * hub;
        if pre {
            c *= rules.predates_factor;
        }
        contributions.push(Contribution {
            neighbour: link.to_id,
            name: link.to_name.clone(),
            kind: link.to_kind,
            relation: relation.to_owned(),
            edge_ids: link.edge_ids.clone(),
            tier: link.to_tier.unwrap_or(0),
            w,
            rho,
            hop: 2,
            contribution: c,
            year,
            from_unreviewed: !link.to_reviewed,
            predates_evidence: pre,
            overlap: None,
            via: link.via_id,
        });
    }

    for pair in &input.second {
        let Some(t) = tau(pair.second.to_tier, rules) else {
            continue;
        };
        let Some(f1) = hop1_factors(&pair.first, as_of, rules) else {
            continue;
        };
        let Some(f2) = hop1_factors(&pair.second, as_of, rules) else {
            continue;
        };
        let w = f1.w * f2.w;
        let (rho, year) = if f2.rho < f1.rho {
            (f2.rho, f2.year)
        } else {
            (f1.rho, f1.year)
        };
        let o = f1.overlap.unwrap_or(1.0) * f2.overlap.unwrap_or(1.0);
        let pre = predates(f2.year, &pair.second);
        let mut c = w * t * rho * o * rules.damping;
        if pre {
            c *= rules.predates_factor;
        }
        let mut edge_ids = pair.first.edge_ids.clone();
        edge_ids.extend(pair.second.edge_ids.iter().copied());
        contributions.push(Contribution {
            neighbour: pair.second.to_id,
            name: pair.second.to_name.clone(),
            kind: pair.second.to_kind,
            relation: "second_degree".to_owned(),
            edge_ids,
            tier: pair.second.to_tier.unwrap_or(0),
            w,
            rho,
            hop: 2,
            contribution: c,
            year,
            from_unreviewed: !pair.second.to_reviewed,
            predates_evidence: pre,
            overlap: if f1.overlap.is_some() || f2.overlap.is_some() {
                Some(o)
            } else {
                None
            },
            via: Some(pair.first.to_id),
        });
    }

    contributions.sort_by(|a, b| {
        a.hop
            .cmp(&b.hop)
            .then(
                b.contribution
                    .partial_cmp(&a.contribution)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(a.neighbour.cmp(&b.neighbour))
            .then(a.relation.cmp(&b.relation))
    });

    // Saturate per (hop, relation, neighbour).
    let mut groups: BTreeMap<(u8, String, EntityId), Vec<f64>> = BTreeMap::new();
    for c in &contributions {
        groups
            .entry((c.hop, c.relation.clone(), c.neighbour))
            .or_default()
            .push(c.contribution);
    }
    let mut hop1: Vec<f64> = Vec::new();
    let mut hop2: Vec<f64> = Vec::new();
    let mut per_kind_parts: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut per_neighbour_parts: BTreeMap<EntityId, Vec<f64>> = BTreeMap::new();
    let mut max_contrib: f64 = 0.0;
    for ((hop, relation, neighbour), parts) in &groups {
        let g = saturate(parts.iter().copied()).min(rules.kind_cap);
        max_contrib = max_contrib.max(g);
        if *hop == 1 {
            hop1.push(g);
            per_kind_parts.entry(relation.clone()).or_default().push(g);
            per_neighbour_parts.entry(*neighbour).or_default().push(g);
        } else {
            hop2.push(g);
        }
    }
    let assoc_1hop = saturate(hop1.iter().copied());
    let assoc_2hop = saturate(hop2.iter().copied()).min(rules.hop2_cap);
    let assoc_score = (1.0 - (1.0 - assoc_1hop) * (1.0 - assoc_2hop)).min(cap.max(0.0));

    let mut per_neighbour: Vec<(EntityId, f64)> = per_neighbour_parts
        .into_iter()
        .map(|(id, parts)| (id, saturate(parts.into_iter())))
        .collect();
    per_neighbour.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.0.cmp(&b.0))
    });

    let n1: BTreeSet<EntityId> = contributions
        .iter()
        .filter(|c| c.hop == 1)
        .map(|c| c.neighbour)
        .collect();
    let n2: BTreeSet<EntityId> = contributions
        .iter()
        .filter(|c| c.hop == 2 && !n1.contains(&c.neighbour))
        .map(|c| c.neighbour)
        .collect();
    let t4: BTreeSet<EntityId> = contributions
        .iter()
        .filter(|c| c.hop == 1 && c.tier == 4)
        .map(|c| c.neighbour)
        .collect();
    let structural: BTreeSet<EntityId> = contributions
        .iter()
        .filter(|c| {
            c.hop == 1
                && matches!(
                    c.relation.as_str(),
                    "on_flagged_label" | "at_flagged_festival" | "split_with_flagged"
                )
        })
        .map(|c| c.neighbour)
        .collect();
    let count_rel = |r: &str| {
        contributions
            .iter()
            .filter(|c| c.hop == 1 && c.relation == r)
            .count()
    };

    Association {
        assoc_1hop,
        assoc_2hop,
        assoc_score,
        max_contrib,
        n_flagged_1hop: to_u32(n1.len()),
        n_flagged_2hop: to_u32(n2.len()),
        n_t4_1hop: to_u32(t4.len()),
        per_kind: per_kind_parts
            .into_iter()
            .map(|(k, parts)| (k, saturate(parts.into_iter())))
            .collect(),
        n_releases_on_flagged_labels: to_u32(count_rel("on_flagged_label")),
        n_flagged_festival_appearances: to_u32(count_rel("at_flagged_festival")),
        most_recent_year: contributions.iter().filter_map(|c| c.year).max(),
        n_structural: to_u32(structural.len()),
        per_neighbour,
        contributions,
    }
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Reads the neighbourhood of an entity: its hop-1 links, flagged bands that
/// share an unflagged label or festival with it, and flagged bands one
/// unflagged band away. Hubs are left out (`[graph.hubs]`).
pub async fn load(conn: &mut Conn, entity_id: EntityId, rules: &GraphRules) -> Result<GraphInput> {
    let direct = repo::links_from(conn, &[entity_id], repo::FANOUT_HOP1_LIMIT).await?;
    let co_listed = repo::co_listed_flagged(
        conn,
        entity_id,
        rules.hubs.label_max,
        rules.hubs.festival_max,
        repo::FANOUT_HOP2_LIMIT,
    )
    .await?;

    // Unflagged bands one band-to-band link away.
    let candidates: Vec<&Link> = direct
        .iter()
        .filter(|l| {
            !l.is_flagged()
                && l.to_kind == EntityKind::Band
                && matches!(
                    l.relation.as_str(),
                    "split_with" | "collab" | "shared_member"
                )
        })
        .collect();
    let mut ids: BTreeSet<EntityId> = candidates.iter().map(|l| l.to_id).collect();
    ids.extend(candidates.iter().filter_map(|l| l.via_id));
    let id_list: Vec<EntityId> = ids.into_iter().collect();
    let degrees = if id_list.is_empty() {
        Vec::new()
    } else {
        repo::degrees(conn, &id_list).await?
    };
    let mut person_degree: BTreeMap<EntityId, i32> = BTreeMap::new();
    let mut band_degree: BTreeMap<EntityId, i32> = BTreeMap::new();
    for d in &degrees {
        let id = EntityId(d.entity_id);
        if matches!(d.kind.as_str(), "split_with" | "collab" | "member_of") {
            *band_degree.entry(id).or_insert(0) += d.degree;
        }
        if d.kind == "member_of" {
            person_degree.insert(id, d.degree);
        }
    }
    let mut firsts: Vec<&Link> = candidates
        .into_iter()
        .filter(|l| {
            let person_ok = l.via_id.is_none_or(|p| {
                person_degree.get(&p).copied().unwrap_or(0) <= rules.hubs.person_max
            });
            person_ok && band_degree.get(&l.to_id).copied().unwrap_or(0) <= rules.hubs.band_max
        })
        .collect();
    firsts.sort_by_key(|a| a.to_id);
    let mut intermediates: Vec<EntityId> = Vec::new();
    for l in &firsts {
        if !intermediates.contains(&l.to_id) && intermediates.len() < rules.max_intermediates {
            intermediates.push(l.to_id);
        }
    }

    let mut second = Vec::new();
    if !intermediates.is_empty() {
        let onward = repo::links_from(conn, &intermediates, repo::FANOUT_HOP2_LIMIT).await?;
        let direct_flagged: BTreeSet<EntityId> = direct
            .iter()
            .filter(|l| l.is_flagged())
            .map(|l| l.to_id)
            .collect();
        for s in onward {
            if !s.is_flagged()
                || s.to_id == entity_id
                || s.to_kind != EntityKind::Band
                || direct_flagged.contains(&s.to_id)
                || !matches!(
                    s.relation.as_str(),
                    "split_with" | "collab" | "shared_member"
                )
            {
                continue;
            }
            // The strongest first link to this intermediate is enough.
            if let Some(first) = firsts.iter().find(|f| f.to_id == s.from_id) {
                second.push(SecondLink {
                    first: (*first).clone(),
                    second: s,
                });
            }
        }
    }
    Ok(GraphInput {
        direct,
        co_listed,
        second,
    })
}

#[cfg(test)]
pub(crate) mod testkit {
    //! Link builders for tests.

    use bb_core::enums::EntityKind;
    use bb_core::ids::{EdgeId, EntityId};
    use bb_db::repo::graph::{Link, LinkSpan};
    use time::Date;
    use uuid::Uuid;

    /// A hop-1 link from entity 1 to a reviewed neighbour `n` of `tier`.
    pub(crate) fn link(n: u128, relation: &str, tier: i16, date: Option<Date>) -> Link {
        Link {
            from_id: EntityId(Uuid::from_u128(1)),
            to_id: EntityId(Uuid::from_u128(n)),
            relation: relation.to_owned(),
            edge_ids: vec![EdgeId(Uuid::from_u128(5000 + n))],
            via_id: None,
            via_degree: None,
            a: LinkSpan {
                start: date,
                end: None,
                role: None,
            },
            b: None,
            to_name: format!("Neighbour {n}"),
            to_kind: match relation {
                "released_on" => EntityKind::Label,
                "played_at" => EntityKind::Festival,
                "member_in_org" => EntityKind::Org,
                _ => EntityKind::Band,
            },
            to_tier: Some(tier),
            to_reviewed: true,
            to_earliest_support_year: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use time::macros::date;

    use super::testkit::link;
    use super::*;
    use crate::rules::Ruleset;

    const AS_OF: Date = date!(2026 - 06 - 01);

    fn rules() -> GraphRules {
        Ruleset::builtin().unwrap().graph
    }

    fn one(input: GraphInput) -> Association {
        compute(&input, &rules(), AS_OF, 1.0)
    }

    #[test]
    fn split_with_t4_five_years_ago() {
        let a = one(GraphInput {
            direct: vec![link(2, "split_with", 4, Some(date!(2021 - 06 - 01)))],
            ..Default::default()
        });
        assert!((a.assoc_1hop - 0.57).abs() < 0.01, "{}", a.assoc_1hop);
        assert_eq!(a.n_t4_1hop, 1);
        assert_eq!(a.neighbours_at_least(0.30), 1);
    }

    #[test]
    fn split_with_t3_twenty_years_ago() {
        let a = one(GraphInput {
            direct: vec![link(2, "split_with", 3, Some(date!(2006 - 06 - 01)))],
            ..Default::default()
        });
        assert!((a.assoc_1hop - 0.14).abs() < 0.01, "{}", a.assoc_1hop);
    }

    #[test]
    fn former_member_without_overlap_plus_label() {
        let mut m = link(2, "shared_member", 4, None);
        m.via_id = Some(EntityId(uuid::Uuid::from_u128(9)));
        m.a = LinkSpan {
            start: Some(date!(1995 - 01 - 01)),
            end: Some(date!(1998 - 01 - 01)),
            role: None,
        };
        m.b = Some(LinkSpan {
            start: Some(date!(2010 - 01 - 01)),
            end: None,
            role: None,
        });
        let a = one(GraphInput {
            direct: vec![m.clone()],
            ..Default::default()
        });
        assert!((a.assoc_1hop - 0.35).abs() < 0.01, "{}", a.assoc_1hop);

        let label = link(3, "released_on", 3, Some(date!(2024 - 06 - 01)));
        let both = one(GraphInput {
            direct: vec![m, label],
            ..Default::default()
        });
        assert_eq!(both.neighbours_at_least(0.30), 2);
        assert!((both.per_kind["on_flagged_label"] - 0.43).abs() < 0.01);
        assert_eq!(both.n_releases_on_flagged_labels, 1);
        assert_eq!(both.n_structural, 1);
    }

    #[test]
    fn label_mate_on_forty_band_label() {
        let mut l = link(2, "released_on", 4, Some(AS_OF));
        l.to_kind = EntityKind::Band;
        l.via_id = Some(EntityId(uuid::Uuid::from_u128(7)));
        l.via_degree = Some(40);
        l.b = Some(LinkSpan {
            start: Some(AS_OF),
            end: None,
            role: None,
        });
        let a = one(GraphInput {
            co_listed: vec![l],
            ..Default::default()
        });
        assert!((a.assoc_2hop - 0.028).abs() < 0.002, "{}", a.assoc_2hop);
        assert!(a.assoc_1hop.abs() < 1e-12);
        assert_eq!(a.n_flagged_2hop, 1);
    }

    #[test]
    fn unflagged_neighbours_contribute_nothing() {
        let mut l = link(2, "split_with", 2, Some(AS_OF));
        l.to_tier = Some(2);
        let a = one(GraphInput {
            direct: vec![l, link(3, "split_with", 1, Some(AS_OF))],
            ..Default::default()
        });
        assert!(a.assoc_score.abs() < 1e-12);
        assert!(a.contributions.is_empty());
    }

    #[test]
    fn caps_and_bounds() {
        let many: Vec<Link> = (0..20)
            .map(|i| link(2, "split_with", 4, Some(AS_OF)).tap(i))
            .collect();
        let a = one(GraphInput {
            direct: many,
            ..Default::default()
        });
        assert!(a.max_contrib <= 0.9 + 1e-9);
        assert!(a.assoc_score <= 1.0);
        let capped = compute(
            &GraphInput {
                direct: vec![link(2, "split_with", 4, Some(AS_OF))],
                ..Default::default()
            },
            &rules(),
            AS_OF,
            0.5,
        );
        assert!(capped.assoc_score <= 0.5 + 1e-12);
    }

    #[test]
    fn predating_link_is_halved() {
        let mut l = link(2, "split_with", 4, Some(date!(2021 - 06 - 01)));
        l.to_earliest_support_year = Some(2024);
        let a = one(GraphInput {
            direct: vec![l],
            ..Default::default()
        });
        assert!((a.assoc_1hop - 0.283).abs() < 0.01);
        assert!(a.contributions[0].predates_evidence);
    }

    trait Tap {
        fn tap(self, i: u128) -> Self;
    }
    impl Tap for Link {
        fn tap(mut self, i: u128) -> Self {
            self.edge_ids = vec![EdgeId(uuid::Uuid::from_u128(6000 + i))];
            self
        }
    }
}
