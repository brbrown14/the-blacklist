//! `ort`-backed tabular model: the gradient-boosted scorer.
//!
//! `train/` exports one graph (`scorer.onnx`) plus `feature_spec.json`:
//!
//! ```json
//! {
//!   "format": 1,
//!   "input": "features",
//!   "features": ["n_claims_supported", "max_severity", "…"],
//!   "outputs": ["p_serious", "p_explicit", "p_concern"]
//! }
//! ```
//!
//! The feature order is the contract: `bb-analysis` builds its vector from
//! [`FeatureSpec::features`] by name, so a scorer trained on an older feature
//! list keeps working, and an unknown feature name is a load-time error there.

use std::path::Path;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use super::onnx::{files, Feed, OnnxSession};
use super::TabularModel;
use crate::enums::Provider;
use crate::error::{Error, Result};

fn default_input() -> String {
    "features".to_owned()
}

/// `feature_spec.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeatureSpec {
    /// File format version, currently 1.
    #[serde(default = "one")]
    pub format: u32,
    /// Name of the graph's `float32 [batch, n_features]` input.
    #[serde(default = "default_input")]
    pub input: String,
    /// Feature names in column order.
    pub features: Vec<String>,
    /// Output names; each is a `float32 [batch]` or `[batch, 1]` probability.
    pub outputs: Vec<String>,
}

fn one() -> u32 {
    1
}

impl FeatureSpec {
    /// Parses `feature_spec.json`.
    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        let s: Self = serde_json::from_slice(bytes)
            .map_err(|e| Error::Invalid(format!("feature_spec.json: {e}")))?;
        if s.features.is_empty() || s.outputs.is_empty() {
            return Err(Error::Invalid(
                "feature_spec.json: features and outputs must not be empty".into(),
            ));
        }
        Ok(s)
    }
}

/// The scorer graph. Always runs on the CPU provider (it is tiny).
#[derive(Debug)]
pub struct OnnxTabularModel {
    version: String,
    spec: FeatureSpec,
    session: OnnxSession,
}

impl OnnxTabularModel {
    /// Loads `scorer.onnx` and `feature_spec.json` from a directory.
    pub fn load(dir: &Path, version: &str) -> Result<Self> {
        let spec = FeatureSpec::from_json(&std::fs::read(dir.join(files::FEATURE_SPEC))?)?;
        let session = OnnxSession::load(&dir.join(files::SCORER), Provider::Cpu, 1)?;
        Ok(Self {
            version: version.to_owned(),
            spec,
            session,
        })
    }

    /// The feature order and output names.
    #[must_use]
    pub const fn spec(&self) -> &FeatureSpec {
        &self.spec
    }
}

#[async_trait]
impl TabularModel for OnnxTabularModel {
    fn version(&self) -> &str {
        &self.version
    }

    async fn predict(&self, features: &[f32]) -> Result<Vec<f32>> {
        if features.len() != self.spec.features.len() {
            return Err(Error::Invalid(format!(
                "{}: expected {} features, got {}",
                self.version,
                self.spec.features.len(),
                features.len()
            )));
        }
        let feed = Feed::f32(
            self.spec.input.clone(),
            vec![1, features.len()],
            features.to_vec(),
        );
        let tensors = self
            .session
            .run(vec![feed], self.spec.outputs.clone())
            .await?;
        Ok(tensors
            .iter()
            .map(|t| t.data.first().copied().unwrap_or(0.0))
            .collect())
    }
}
