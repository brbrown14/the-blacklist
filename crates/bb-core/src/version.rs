//! Version stamps (`cross-cutting-contracts.md`, "Version stamps").
//!
//! Every `analysis_run`, `claim`, `assessment` and `train_label` row records
//! what produced it, so any result can be traced, re-derived or rolled back.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::enums::StageRole;

/// Current chunking rules version (`source_doc.chunk_version`). Bump when the
/// cleaning or chunk-cutting rules change (03).
pub const CHUNKER_VERSION: i16 = 1;

/// Current entity-resolution ruleset version (03).
pub const ER_RULESET_VERSION: i32 = 1;

/// Current hard-rules version (`assessment.ruleset_version`, 04).
pub const RULESET_VERSION: i32 = 1;

/// Embedding input format suffix: `i1` = title + heading path + text.
pub const EMBED_INPUT_FORMAT: &str = "i1";

/// `scorer_version` when no ONNX scorer is active.
pub const SCORER_RULES_ONLY: &str = "rules-only";

/// Lower-case hex SHA-256 of some bytes.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// First 12 hex characters of a SHA-256, the short form used in stamps.
#[must_use]
pub fn short_hash(full_hex: &str) -> &str {
    full_hex.get(..12).unwrap_or(full_hex)
}

/// `<stage>@<sha256[:12]>`, e.g. `s3@1a2b3c4d5e6f`.
#[must_use]
pub fn model_version_stamp(role: StageRole, combined_sha256_hex: &str) -> String {
    format!("{}@{}", role.as_str(), short_hash(combined_sha256_hex))
}

/// `bge-m3@<sha256[:12]>#i<n>`.
#[must_use]
pub fn embed_model_stamp(model_name: &str, sha256_hex: &str) -> String {
    format!(
        "{model_name}@{}#{EMBED_INPUT_FORMAT}",
        short_hash(sha256_hex)
    )
}

/// `<teacher model>@<sha256[:12]>/<family>@<n>`, e.g.
/// `qwen3-8b-q5_k_m@abcdef012345/extract@3`.
#[must_use]
pub fn teacher_version_stamp(
    model_name: &str,
    sha256_hex: &str,
    family: &str,
    prompt_version: u32,
) -> String {
    format!(
        "{model_name}@{}/{family}@{prompt_version}",
        short_hash(sha256_hex)
    )
}

/// `template@<n>`.
#[must_use]
pub fn summary_template_stamp(n: u32) -> String {
    format!("template@{n}")
}

/// `human@<staff id short>` after a reviewer edited the summary.
#[must_use]
pub fn summary_human_stamp(staff_short: &str) -> String {
    format!("human@{staff_short}")
}

/// The `model_versions` jsonb stored on runs, claims and assessments:
/// `{"s1": …, "s6": …, "hyp": …}`. A reviewer-authored claim has
/// `{"author": "human"}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModelVersions(pub BTreeMap<String, String>);

impl ModelVersions {
    /// An empty map.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The stamp for a reviewer-authored claim.
    #[must_use]
    pub fn human() -> Self {
        let mut m = BTreeMap::new();
        m.insert("author".to_owned(), "human".to_owned());
        Self(m)
    }

    /// Whether a human wrote the row.
    #[must_use]
    pub fn is_human(&self) -> bool {
        self.0.get("author").is_some_and(|a| a == "human")
    }

    /// Sets the version for a stage.
    pub fn set(&mut self, role: StageRole, version: impl Into<String>) {
        self.0.insert(role.as_str().to_owned(), version.into());
    }

    /// Sets the S5 hypothesis-template version (`hyp`).
    pub fn set_hypotheses(&mut self, version: impl Into<String>) {
        self.0.insert("hyp".to_owned(), version.into());
    }

    /// Version for a stage, if recorded.
    #[must_use]
    pub fn get(&self, role: StageRole) -> Option<&str> {
        self.0.get(role.as_str()).map(String::as_str)
    }

    /// The earliest chain stage (`s1` … `s6`) whose version differs between
    /// `self` and `other`. A re-extraction re-runs that stage and those after
    /// it (G-17).
    #[must_use]
    pub fn first_changed_stage(&self, other: &Self) -> Option<StageRole> {
        StageRole::CHAIN
            .iter()
            .copied()
            .find(|r| self.get(*r) != other.get(*r))
    }

    /// As a JSON value for binding.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(&self.0).unwrap_or(serde_json::Value::Null)
    }

    /// From a stored JSON value. Non-string members are ignored.
    #[must_use]
    pub fn from_json(v: &serde_json::Value) -> Self {
        let mut m = BTreeMap::new();
        if let Some(obj) = v.as_object() {
            for (k, val) in obj {
                if let Some(s) = val.as_str() {
                    m.insert(k.clone(), s.to_owned());
                }
            }
        }
        Self(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps() {
        let h = sha256_hex(b"x");
        assert_eq!(h.len(), 64);
        assert_eq!(
            model_version_stamp(StageRole::S3, &h).len(),
            "s3@".len() + 12
        );
        assert!(embed_model_stamp("bge-m3", &h).ends_with("#i1"));
        assert_eq!(summary_template_stamp(2), "template@2");
    }

    #[test]
    fn first_changed_stage() {
        let mut a = ModelVersions::new();
        let mut b = ModelVersions::new();
        for r in StageRole::CHAIN {
            a.set(*r, "v1");
            b.set(*r, "v1");
        }
        assert_eq!(a.first_changed_stage(&b), None);
        b.set(StageRole::S3, "v2");
        assert_eq!(a.first_changed_stage(&b), Some(StageRole::S3));
        assert!(ModelVersions::human().is_human());
    }
}
