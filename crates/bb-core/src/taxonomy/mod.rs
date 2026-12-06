//! The five-tier taxonomy and the public wording contract.
//!
//! Tiers are stored as `smallint` 0–4 and never by name. Tier order is **not**
//! a severity scale: T1 means "was T3/T4, then disavowed". Code must go
//! through [`Tier::severity`] instead of comparing tiers with `<`.
//!
//! The wording (labels, lead sentences, forbidden phrases, fixed texts) lives
//! in `config/wording.toml`, owned by `docs/06-public-api-web/pages.md`.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// A rating tier, 0–4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "i16", into = "i16")]
pub struct Tier(u8);

impl Tier {
    /// T0 — No evidence found.
    pub const T0: Self = Self(0);
    /// T1 — Past ties, disavowed.
    pub const T1: Self = Self(1);
    /// T2 — Associations / concerns.
    pub const T2: Self = Self(2);
    /// T3 — Documented ties.
    pub const T3: Self = Self(3);
    /// T4 — Explicit.
    pub const T4: Self = Self(4);

    /// All tiers, T0 first.
    pub const ALL: [Self; 5] = [Self::T0, Self::T1, Self::T2, Self::T3, Self::T4];

    /// Builds a tier from its stored value.
    pub fn new(value: i16) -> Result<Self> {
        match value {
            0..=4 => Ok(Self(u8::try_from(value).unwrap_or(0))),
            other => Err(Error::Invalid(format!("tier out of range: {other}"))),
        }
    }

    /// The stored `smallint` value.
    #[must_use]
    pub const fn value(&self) -> i16 {
        self.0 as i16
    }

    /// Badge label. Fixed by the source plan; the same strings are in
    /// `wording.toml` and a test keeps them equal.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self.0 {
            4 => "Explicit",
            3 => "Documented ties",
            2 => "Associations / concerns",
            1 => "Past ties, disavowed",
            _ => "No evidence found",
        }
    }

    /// Whether a human must review before publication when
    /// `review.mode = "before"` (T1, T3, T4).
    #[must_use]
    pub const fn requires_review(&self) -> bool {
        matches!(self.0, 1 | 3 | 4)
    }

    /// Whether this is one of the two serious tiers (T3, T4).
    #[must_use]
    pub const fn is_serious(&self) -> bool {
        self.0 >= 3
    }

    /// How serious the *current* public statement is, for ordering queues and
    /// crawl priority: T4 > T3 > T2 > T1 > T0. T1 sits below T2 because its
    /// ties are past and disavowed, although it once was T3/T4.
    #[must_use]
    pub const fn severity(&self) -> u8 {
        match self.0 {
            4 => 4,
            3 => 3,
            2 => 2,
            1 => 1,
            _ => 0,
        }
    }

    /// How much scrutiny the tier deserves (re-crawl cadence, review order):
    /// T1 is treated like T3 because a relapse must be caught quickly.
    #[must_use]
    pub const fn scrutiny(&self) -> u8 {
        match self.0 {
            4 => 4,
            3 | 1 => 3,
            2 => 2,
            _ => 0,
        }
    }
}

impl TryFrom<i16> for Tier {
    type Error = Error;
    fn try_from(v: i16) -> Result<Self> {
        Self::new(v)
    }
}

impl From<Tier> for i16 {
    fn from(t: Tier) -> Self {
        t.value()
    }
}

impl fmt::Display for Tier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "T{}", self.0)
    }
}

/// Confidence band shown by the UI: `low` < 0.5 ≤ `medium` < 0.75 ≤ `high`.
#[must_use]
pub fn confidence_band(confidence: f32) -> &'static str {
    if confidence < 0.5 {
        "low"
    } else if confidence < 0.75 {
        "medium"
    } else {
        "high"
    }
}

/// Compiled-in copy of `config/wording.toml`.
pub const DEFAULT_WORDING_TOML: &str = include_str!("../../../../config/wording.toml");

/// Wording for one tier.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TierWording {
    /// Stored tier value.
    pub tier: i16,
    /// Badge label.
    pub label: String,
    /// One-line meaning shown under the badge.
    pub meaning: String,
    /// Lead sentence template for the summary.
    pub lead: String,
    /// Whether review gates publication in `before` mode.
    pub requires_review: bool,
    /// Lower-case phrases the summary validator rejects for this tier.
    #[serde(default)]
    pub forbidden: Vec<String>,
}

/// Labels for the two non-tier public states.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateWording {
    /// Label when there is no assessment.
    pub none_label: String,
    /// Meaning when there is no assessment.
    pub none_meaning: String,
    /// Label while an analysis is pending.
    pub pending_label: String,
    /// Meaning while an analysis is pending.
    pub pending_meaning: String,
}

/// A list of lower-case patterns.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatternList {
    /// Lower-case phrases.
    pub patterns: Vec<String>,
}

/// The whole wording contract.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wording {
    /// Bumped on any change; stamped on assessments as `wording_version`.
    pub wording_version: u32,
    /// Per-tier wording.
    pub tier: Vec<TierWording>,
    /// Non-tier states.
    pub states: StateWording,
    /// Phrases forbidden for every tier.
    pub forbidden_all: PatternList,
    /// Phrases the dormancy note must never contain.
    pub forbidden_dormancy: PatternList,
    /// Fixed texts by key (`association_disclaimer`, `coverage_full`, …).
    pub fixed: BTreeMap<String, String>,
    /// Effective-date wording by `effective_source`.
    pub effective_date: BTreeMap<String, String>,
    /// Association sentence patterns by edge kind.
    pub association: BTreeMap<String, String>,
    /// Tier-history labels by `change_cause`.
    pub change_causes: BTreeMap<String, String>,
}

impl Wording {
    /// Parses a wording file and checks it covers all five tiers.
    pub fn from_toml(text: &str) -> Result<Self> {
        let w: Self =
            toml::from_str(text).map_err(|e| Error::Invalid(format!("wording.toml: {e}")))?;
        for t in Tier::ALL {
            if !w.tier.iter().any(|tw| tw.tier == t.value()) {
                return Err(Error::Invalid(format!("wording.toml: no entry for {t}")));
            }
        }
        Ok(w)
    }

    /// The compiled-in contract.
    pub fn builtin() -> Result<Self> {
        Self::from_toml(DEFAULT_WORDING_TOML)
    }

    /// Loads `<config_dir>/wording.toml`, falling back to the built-in copy
    /// when the file does not exist.
    pub fn load(config_dir: &std::path::Path) -> Result<Self> {
        let path = config_dir.join("wording.toml");
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::from_toml(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::builtin(),
            Err(e) => Err(Error::Invalid(format!("{}: {e}", path.display()))),
        }
    }

    /// Wording for one tier.
    pub fn for_tier(&self, tier: Tier) -> Result<&TierWording> {
        self.tier
            .iter()
            .find(|tw| tw.tier == tier.value())
            .ok_or_else(|| Error::Internal(format!("no wording for {tier}")))
    }

    /// A fixed text by key, or an empty string when the key is missing.
    #[must_use]
    pub fn fixed(&self, key: &str) -> &str {
        self.fixed.get(key).map_or("", String::as_str)
    }

    /// Lower-case forbidden phrases that apply to a summary at `tier`:
    /// the all-tier list plus the tier's own.
    pub fn forbidden_for(&self, tier: Tier) -> Vec<&str> {
        let mut out: Vec<&str> = self
            .forbidden_all
            .patterns
            .iter()
            .map(String::as_str)
            .collect();
        if let Ok(tw) = self.for_tier(tier) {
            out.extend(tw.forbidden.iter().map(String::as_str));
        }
        out
    }
}

/// Replaces `{key}` placeholders in a wording template. Unknown placeholders
/// are left in place so that a missing value is visible in tests.
#[must_use]
pub fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = template.to_owned();
    for (k, v) in values {
        out = out.replace(&format!("{{{k}}}"), v);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_wording_parses_and_matches_labels() {
        let w = Wording::builtin().unwrap();
        for t in Tier::ALL {
            let tw = w.for_tier(t).unwrap();
            assert_eq!(tw.label, t.label());
            assert_eq!(tw.requires_review, t.requires_review());
        }
        assert!(w.wording_version >= 1);
        assert!(!w.fixed("association_disclaimer").is_empty());
    }

    #[test]
    fn tier_bounds() {
        assert!(Tier::new(5).is_err());
        assert!(Tier::new(-1).is_err());
        assert_eq!(Tier::new(3).unwrap(), Tier::T3);
    }

    #[test]
    fn t1_is_less_severe_but_highly_scrutinised() {
        assert!(Tier::T1.severity() < Tier::T2.severity());
        assert_eq!(Tier::T1.scrutiny(), Tier::T3.scrutiny());
    }

    #[test]
    fn fill_replaces_placeholders() {
        assert_eq!(fill("in {date}", &[("date", "2009")]), "in 2009");
    }

    #[test]
    fn bands() {
        assert_eq!(confidence_band(0.2), "low");
        assert_eq!(confidence_band(0.5), "medium");
        assert_eq!(confidence_band(0.75), "high");
    }
}
