//! Stage 3 of entity resolution: features, score, guards and the decision
//! (`docs/03-processing-rag-prep/entity-resolution.md`). Pure functions.

use std::collections::HashSet;

use bb_core::config::ErConfig;
use bb_core::enums::EntityKind;
use bb_core::version::ER_RULESET_VERSION;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::translit;

/// Offset of the logistic: `p = 1 / (1 + exp(-(s - 4.75)))`.
pub const SCORE_OFFSET: f64 = 4.75;

/// Jaro-Winkler similarity from which two names count as close.
pub const NAME_CLOSE_MIN: f64 = 0.92;

/// Trigram similarity below which the name guard fails.
pub const NAME_GUARD_MIN: f64 = 0.5;

/// Sources in which one entity holds exactly one ID.
pub const ONE_TO_ONE_SOURCES: &[&str] = &["mb", "wikidata", "discogs", "ma"];

/// Connectors whose free-text links are not trusted as the only assertion.
pub const LOW_TRUST_ASSERTERS: &[&str] = &["discogs", "ma", "metal_archives"];

/// An alias as the scorer sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideAlias {
    /// Matching form.
    pub norm: String,
    /// Flagged ambiguous in the gazetteer.
    pub ambiguous: bool,
    /// Alias of kind `transliteration`.
    pub translit: bool,
}

/// One entity of a pair.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Side {
    /// Entity ID.
    pub id: Uuid,
    /// Kind, when known.
    pub kind: Option<EntityKind>,
    /// ISO country.
    pub country: Option<String>,
    /// First active year.
    pub begin_year: Option<i16>,
    /// Last active year.
    pub end_year: Option<i16>,
    /// Aliases.
    pub aliases: Vec<SideAlias>,
    /// Members: `(person id, name matching form)`.
    pub members: Vec<(Uuid, String)>,
    /// Labels: `(label id, bands on the label)`.
    pub labels: Vec<(Uuid, i64)>,
    /// Releases: `(title matching form, year)`.
    pub releases: Vec<(String, Option<i16>)>,
    /// `(source, external_id)`.
    pub external_ids: Vec<(String, String)>,
    /// Published tier 1/3/4 assessment or an approved claim.
    pub protected: bool,
}

/// How two entities' names match.
#[derive(Debug, Clone, PartialEq)]
pub enum NameMatch {
    /// Equal matching forms of two real aliases.
    Exact {
        /// The shared form.
        norm: String,
        /// Either alias is flagged ambiguous.
        ambiguous: bool,
    },
    /// Jaro-Winkler at or above [`NAME_CLOSE_MIN`].
    Close {
        /// The similarity.
        similarity: f64,
        /// The first entity's form.
        norm: String,
    },
    /// Only through a transliteration key.
    Translit {
        /// The key.
        norm: String,
    },
    /// No match.
    None,
}

impl NameMatch {
    /// The matching form whose rarity is looked up.
    #[must_use]
    pub fn norm(&self) -> Option<&str> {
        match self {
            Self::Exact { norm, .. } | Self::Close { norm, .. } | Self::Translit { norm } => {
                Some(norm)
            }
            Self::None => None,
        }
    }
}

/// Best name match between two entities.
#[must_use]
pub fn name_match(a: &Side, b: &Side) -> NameMatch {
    let real = |s: &Side| {
        s.aliases
            .iter()
            .filter(|x| !x.translit && !x.norm.is_empty())
            .cloned()
            .collect::<Vec<_>>()
    };
    let (ra, rb) = (real(a), real(b));
    for x in &ra {
        if let Some(y) = rb.iter().find(|y| y.norm == x.norm) {
            return NameMatch::Exact {
                norm: x.norm.clone(),
                ambiguous: x.ambiguous || y.ambiguous,
            };
        }
    }
    let mut best: Option<(f64, &str)> = None;
    for x in &ra {
        for y in &rb {
            let sim = strsim::jaro_winkler(&x.norm, &y.norm);
            if sim >= NAME_CLOSE_MIN && best.is_none_or(|(s, _)| sim > s) {
                best = Some((sim, x.norm.as_str()));
            }
        }
    }
    if let Some((similarity, norm)) = best {
        return NameMatch::Close {
            similarity,
            norm: norm.to_owned(),
        };
    }
    // Transliteration: a generated or stored Latin key of one side equals a form of the other.
    let keys = |s: &Side| -> HashSet<String> {
        s.aliases
            .iter()
            .flat_map(|x| [x.norm.clone(), translit::fold(&x.norm)])
            .filter(|k| !k.is_empty())
            .collect()
    };
    let (ka, kb) = (keys(a), keys(b));
    let mut shared: Vec<&String> = ka.intersection(&kb).collect();
    shared.sort();
    match shared.first() {
        Some(k) => NameMatch::Translit { norm: (*k).clone() },
        None => NameMatch::None,
    }
}

/// pg_trgm-style similarity of two matching forms.
#[must_use]
pub fn trigram_similarity(a: &str, b: &str) -> f64 {
    fn grams(s: &str) -> HashSet<[char; 3]> {
        let mut out = HashSet::new();
        for word in s
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
        {
            let padded: Vec<char> = "  "
                .chars()
                .chain(word.chars())
                .chain(" ".chars())
                .collect();
            for w in padded.windows(3) {
                out.insert([w[0], w[1], w[2]]);
            }
        }
        out
    }
    let (ga, gb) = (grams(a), grams(b));
    if ga.is_empty() || gb.is_empty() {
        return 0.0;
    }
    let inter = ga.intersection(&gb).count();
    let union = ga.len() + gb.len() - inter;
    inter as f64 / union as f64
}

/// One feature of a pair.
#[derive(Debug, Clone, PartialEq)]
pub struct Feature {
    /// Name from the feature table.
    pub name: &'static str,
    /// Observed value.
    pub value: Value,
    /// Points added to `s`.
    pub points: f64,
}

/// A scored pair.
#[derive(Debug, Clone, PartialEq)]
pub struct Score {
    /// Features that fired (zero-point features are listed when informative).
    pub features: Vec<Feature>,
    /// Sum of points.
    pub s: f64,
    /// Match probability.
    pub p: f64,
    /// A strong feature is present (`shared_members ≥ 2`,
    /// `shared_releases ≥ 2` or `cross_link`).
    pub strong: bool,
    /// A feature with negative points fired.
    pub negative: bool,
}

impl Score {
    /// `merge_candidate.features`.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        for f in &self.features {
            m.insert(
                f.name.to_owned(),
                json!({ "value": f.value, "points": f.points }),
            );
        }
        m.insert("s".to_owned(), json!(self.s));
        m.insert("p".to_owned(), json!(self.p));
        m.insert("er_ruleset_version".to_owned(), json!(ER_RULESET_VERSION));
        Value::Object(m)
    }
}

/// `p` for a point sum.
#[must_use]
pub fn probability(s: f64) -> f64 {
    1.0 / (1.0 + (-(s - SCORE_OFFSET)).exp())
}

fn shared_member_count(a: &Side, b: &Side) -> usize {
    let ids: HashSet<Uuid> = b.members.iter().map(|m| m.0).collect();
    let names: HashSet<&str> = b
        .members
        .iter()
        .map(|m| m.1.as_str())
        .filter(|n| !n.is_empty())
        .collect();
    a.members
        .iter()
        .filter(|m| ids.contains(&m.0) || names.contains(m.1.as_str()))
        .count()
}

fn shared_release_count(a: &Side, b: &Side) -> usize {
    let mut used: HashSet<usize> = HashSet::new();
    let mut n = 0usize;
    for (title, year) in &a.releases {
        if title.is_empty() {
            continue;
        }
        let hit = b.releases.iter().enumerate().find(|(i, (t, y))| {
            !used.contains(i)
                && t == title
                && match (year, y) {
                    (Some(p), Some(q)) => (i32::from(*p) - i32::from(*q)).abs() <= 1,
                    _ => true,
                }
        });
        if let Some((i, _)) = hit {
            used.insert(i);
            n += 1;
        }
    }
    n
}

/// Scores a pair. `rarity` is the number of active entities of the kind
/// that share the matched alias form; `cross_link` whether one entity's
/// profile links to the other's page.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn score(a: &Side, b: &Side, name: &NameMatch, rarity: Option<i64>, cross_link: bool) -> Score {
    let mut features: Vec<Feature> = Vec::new();
    let mut add = |name: &'static str, value: Value, points: f64| {
        features.push(Feature {
            name,
            value,
            points,
        });
    };

    match name {
        NameMatch::Exact { norm, ambiguous } => {
            add("name_exact", json!(norm), 1.5);
            if *ambiguous {
                add("name_common_word", json!(true), -0.5);
            }
        }
        NameMatch::Close { similarity, .. } => add("name_close", json!(similarity), 0.8),
        NameMatch::Translit { norm } => add("name_translit", json!(norm), 0.4),
        NameMatch::None => {}
    }
    if !matches!(name, NameMatch::None) {
        if let Some(n) = rarity {
            let points = if n <= 2 {
                1.0
            } else if n <= 4 {
                0.0
            } else {
                -1.0
            };
            add("name_rarity", json!(n), points);
        }
    }
    if let (Some(x), Some(y)) = (&a.country, &b.country) {
        let same = x.eq_ignore_ascii_case(y);
        add("country", json!(same), if same { 1.0 } else { -3.0 });
    }
    if let (Some(x), Some(y)) = (a.begin_year, b.begin_year) {
        let delta = (i32::from(x) - i32::from(y)).abs();
        let points = if delta <= 1 {
            1.0
        } else if delta <= 3 {
            0.3
        } else if delta > 5 {
            -2.0
        } else {
            0.0
        };
        add("begin_year", json!(delta), points);
    }
    let disjoint =
        |end: Option<i16>, begin: Option<i16>| matches!((end, begin), (Some(e), Some(s)) if e < s);
    if disjoint(a.end_year, b.begin_year) || disjoint(b.end_year, a.begin_year) {
        add("years_disjoint", json!(true), -3.0);
    }
    let members = shared_member_count(a, b);
    if members >= 2 {
        add("shared_members", json!(members), 4.0);
    } else if members == 1 {
        add("shared_members", json!(members), 2.0);
    } else if a.members.len() >= 3 && b.members.len() >= 3 {
        add("members_disjoint", json!(true), -2.5);
    }
    let shared_labels: Vec<&(Uuid, i64)> = a
        .labels
        .iter()
        .filter(|l| b.labels.iter().any(|m| m.0 == l.0))
        .collect();
    if !shared_labels.is_empty() {
        let small = shared_labels.iter().any(|l| l.1 < 50);
        add(
            "shared_label",
            json!(shared_labels.len()),
            if small { 1.5 } else { 1.0 },
        );
    }
    let releases = shared_release_count(a, b);
    if releases >= 2 {
        add("shared_releases", json!(releases), 4.0);
    } else if releases == 1 {
        add("shared_releases", json!(releases), 2.0);
    } else if a.releases.len() >= 3 && b.releases.len() >= 3 {
        add("releases_disjoint", json!(true), -3.0);
    }
    if cross_link {
        add("cross_link", json!(true), 2.0);
    }

    let s: f64 = features.iter().map(|f| f.points).sum();
    let strong = members >= 2 || releases >= 2 || cross_link;
    let negative = features.iter().any(|f| f.points < 0.0);
    Score {
        features,
        s,
        p: probability(s),
        strong,
        negative,
    }
}

/// Guards on merges that happen without a person (Stage 1 table). Returns
/// the names of the guards that fail. `asserted_by` is the connector behind
/// an ID assertion, when the pair comes from one.
#[must_use]
pub fn failed_guards(a: &Side, b: &Side, asserted_by: Option<&str>) -> Vec<&'static str> {
    let mut failed: Vec<&'static str> = Vec::new();
    if a.kind != b.kind {
        failed.push("kind");
    }
    if let (Some(x), Some(y)) = (&a.country, &b.country) {
        if !x.eq_ignore_ascii_case(y) {
            failed.push("country");
        }
    }
    if let (Some(x), Some(y)) = (a.begin_year, b.begin_year) {
        if (i32::from(x) - i32::from(y)).abs() > 3 {
            failed.push("years");
        }
    }
    let name_ok = a.aliases.iter().any(|x| {
        b.aliases
            .iter()
            .any(|y| trigram_similarity(&x.norm, &y.norm) >= NAME_GUARD_MIN)
    });
    if !name_ok {
        failed.push("name");
    }
    if !one_to_one_ok(a, b) {
        failed.push("one_to_one");
    }
    if a.protected || b.protected {
        failed.push("protected");
    }
    if asserted_by.is_some_and(|c| LOW_TRUST_ASSERTERS.contains(&c)) {
        failed.push("assertion_count");
    }
    failed
}

/// Whether merging would leave one ID per one-to-one source.
#[must_use]
pub fn one_to_one_ok(a: &Side, b: &Side) -> bool {
    ONE_TO_ONE_SOURCES.iter().all(|source| {
        fn ids<'a>(s: &'a Side, source: &str) -> HashSet<&'a str> {
            s.external_ids
                .iter()
                .filter(|(src, _)| src == source)
                .map(|(_, id)| id.as_str())
                .collect()
        }
        let (ia, ib) = (ids(a, source), ids(b, source));
        ia.is_empty() || ib.is_empty() || ia == ib
    })
}

/// What to do with a scored pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Merge now, actor `system:er`, reason `auto:fuzzy`.
    AutoMerge,
    /// Store a pending `merge_candidate` for a reviewer.
    Queue,
    /// Store nothing.
    Distinct,
}

/// The threshold table.
#[must_use]
pub fn decide(score: &Score, a: &Side, b: &Side, cfg: &ErConfig) -> Decision {
    if score.p >= cfg.auto_merge_p {
        let allowed = score.strong
            && !score.negative
            && !a.protected
            && !b.protected
            && one_to_one_ok(a, b)
            && a.kind == b.kind;
        return if allowed {
            Decision::AutoMerge
        } else {
            Decision::Queue
        };
    }
    if score.p >= cfg.queue_p {
        Decision::Queue
    } else {
        Decision::Distinct
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alias(norm: &str) -> SideAlias {
        SideAlias {
            norm: norm.to_owned(),
            ambiguous: false,
            translit: false,
        }
    }

    fn side(n: u128, name: &str) -> Side {
        Side {
            id: Uuid::from_u128(n),
            kind: Some(EntityKind::Band),
            aliases: vec![alias(name)],
            ..Side::default()
        }
    }

    fn members(names: &[&str]) -> Vec<(Uuid, String)> {
        names
            .iter()
            .map(|n| (Uuid::now_v7(), (*n).to_owned()))
            .collect()
    }

    fn releases(titles: &[(&str, i16)]) -> Vec<(String, Option<i16>)> {
        titles
            .iter()
            .map(|(t, y)| ((*t).to_owned(), Some(*y)))
            .collect()
    }

    fn cfg() -> ErConfig {
        ErConfig {
            auto_merge_p: 0.90,
            queue_p: 0.10,
            ..ErConfig::default()
        }
    }

    fn run(a: &Side, b: &Side, rarity: i64) -> (Score, Decision) {
        let name = name_match(a, b);
        let s = score(a, b, &name, Some(rarity), false);
        let d = decide(&s, a, b, &cfg());
        (s, d)
    }

    #[test]
    fn worked_example_auto_merge() {
        let mut a = side(1, "band x");
        let mut b = side(2, "band x");
        for s in [&mut a, &mut b] {
            s.country = Some("NO".to_owned());
            s.begin_year = Some(1991);
            s.members = members(&["a", "b", "c"]);
            s.releases = releases(&[
                ("one", 1992),
                ("two", 1994),
                ("three", 1996),
                ("four", 1999),
            ]);
        }
        let (s, d) = run(&a, &b, 2);
        assert!((s.s - 12.5).abs() < 1e-9, "s = {}", s.s);
        assert_eq!(d, Decision::AutoMerge);
        // A protected entity is never merged without a person.
        a.protected = true;
        assert_eq!(run(&a, &b, 2).1, Decision::Queue);
    }

    #[test]
    fn worked_example_common_name_is_distinct_for_now() {
        let mut a = side(1, "band x");
        let mut b = side(2, "band x");
        a.country = Some("PL".to_owned());
        b.country = Some("PL".to_owned());
        let (s, d) = run(&a, &b, 6);
        assert!((s.s - 1.5).abs() < 1e-9);
        assert_eq!(d, Decision::Distinct);
    }

    #[test]
    fn worked_example_different_country() {
        let mut a = side(1, "band x");
        let mut b = side(2, "band x");
        a.country = Some("PL".to_owned());
        b.country = Some("BR".to_owned());
        a.members = members(&["a", "b", "c"]);
        b.members = members(&["d", "e", "f"]);
        let (s, d) = run(&a, &b, 3);
        assert!((s.s + 4.0).abs() < 1e-9);
        assert_eq!(d, Decision::Distinct);
        assert!(s.negative);
    }

    #[test]
    fn worked_example_human_queue() {
        let mut a = side(1, "band x");
        let mut b = side(2, "band x");
        a.country = Some("FI".to_owned());
        b.country = Some("FI".to_owned());
        a.begin_year = Some(1990);
        b.begin_year = Some(1992);
        a.members = members(&["a"]);
        b.members = members(&["a"]);
        let (s, d) = run(&a, &b, 2);
        assert!((s.s - 5.8).abs() < 1e-9, "s = {}", s.s);
        assert_eq!(d, Decision::Queue);
    }

    #[test]
    fn worked_example_transliteration() {
        let mut a = side(1, "темнозорь");
        let mut b = side(2, "temnozor");
        let label = Uuid::from_u128(77);
        for s in [&mut a, &mut b] {
            s.country = Some("RU".to_owned());
            s.releases = releases(&[("one", 2003), ("two", 2005)]);
            s.labels = vec![(label, 400)];
        }
        let name = name_match(&a, &b);
        assert!(matches!(name, NameMatch::Translit { .. }));
        let s = score(&a, &b, &name, Some(2), false);
        assert!((s.s - 7.4).abs() < 1e-9, "s = {}", s.s);
        assert_eq!(decide(&s, &a, &b, &cfg()), Decision::AutoMerge);
    }

    #[test]
    fn guards() {
        let mut a = side(1, "band x");
        let mut b = side(2, "band x");
        assert!(failed_guards(&a, &b, None).is_empty());
        a.external_ids = vec![("mb".to_owned(), "m1".to_owned())];
        b.external_ids = vec![("mb".to_owned(), "m2".to_owned())];
        assert_eq!(failed_guards(&a, &b, None), vec!["one_to_one"]);
        b.external_ids = vec![("discogs".to_owned(), "a1".to_owned())];
        b.kind = Some(EntityKind::Label);
        b.country = Some("SE".to_owned());
        a.country = Some("NO".to_owned());
        b.aliases = vec![alias("something else")];
        assert_eq!(
            failed_guards(&a, &b, Some("discogs")),
            vec!["kind", "country", "name", "assertion_count"]
        );
    }

    #[test]
    fn similarity_measures() {
        assert!((trigram_similarity("darkthrone", "darkthrone") - 1.0).abs() < 1e-9);
        assert!(trigram_similarity("darkthrone", "dark throne") >= 0.5);
        assert!(trigram_similarity("darkthrone", "mayhem") < 0.1);
        assert!((probability(SCORE_OFFSET) - 0.5).abs() < 1e-9);
        assert!(probability(7.0) >= 0.90);
        assert!(probability(2.5) < 0.11);
        let a = side(1, "nokturnal mortum");
        let b = side(2, "nocturnal mortum");
        assert!(matches!(name_match(&a, &b), NameMatch::Close { .. }));
    }
}
