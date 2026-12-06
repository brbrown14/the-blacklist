//! The learned scorer (`docs/04-analysis-engine/scoring.md`, "Scorer").
//!
//! The model only *proposes* a tier; the hard rules clamp it (HR-80). Any
//! failure here (no active model, missing artefact files, a feature the build
//! does not produce, an inference error) falls back to `rules-only`.
//!
//! DEVIATION: `bb_core::inference::TabularModel` exposes neither the feature
//! order nor the calibration, so both are read from `feature_spec.json` and
//! `calibration.json` in the scorer's artefact directory: `[scorer] path`
//! when set, else `<chain.cache_dir>/scorer/<version>/`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bb_core::config::ScorerMode;
use bb_core::inference::scorer::FeatureSpec;
use bb_core::{Error, Result};
use bb_db::Env;
use serde_json::Value;

use crate::features::Features;
use crate::rules::ModelRules;

/// Calibration of the scorer heads.
#[derive(Debug, Clone, PartialEq)]
pub struct ScorerCalibration {
    /// Isotonic table of the `serious` head: `(raw, calibrated)` points,
    /// ascending in `raw`. Empty = identity.
    pub serious_isotonic: Vec<(f64, f64)>,
    /// Threshold on calibrated `p_serious` for T3/T4.
    pub p_hi: f64,
    /// Threshold on `p_explicit` for T4.
    pub theta_explicit: f64,
    /// Threshold on `p_concern` for T2.
    pub p_lo: f64,
}

fn num(v: &Value, path: &[&str]) -> Option<f64> {
    let mut cur = v;
    for p in path {
        cur = cur.get(p)?;
    }
    cur.as_f64()
}

impl ScorerCalibration {
    /// Parses `calibration.json`. Accepts the form of
    /// `docs/07-evaluation-learning` (`{"serious": {"isotonic": [[x, y], …],
    /// "threshold": …}, "explicit": {"threshold": …}, "concern":
    /// {"threshold": …}}`), the same under `extra`, and a `thresholds` map
    /// with `p_hi`, `theta_explicit`, `p_lo`. Missing values take the
    /// ruleset defaults.
    pub fn from_json(bytes: &[u8], defaults: &ModelRules) -> Result<Self> {
        let v: Value = serde_json::from_slice(bytes)
            .map_err(|e| Error::Invalid(format!("scorer calibration.json: {e}")))?;
        let extra = v.get("extra").cloned().unwrap_or(Value::Null);
        let table = v
            .get("serious")
            .and_then(|s| s.get("isotonic"))
            .or_else(|| extra.get("serious").and_then(|s| s.get("isotonic")))
            .and_then(Value::as_array);
        let mut serious_isotonic: Vec<(f64, f64)> = Vec::new();
        if let Some(points) = table {
            for p in points {
                let pair = p
                    .as_array()
                    .and_then(|a| Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?)));
                match pair {
                    Some(xy) => serious_isotonic.push(xy),
                    None => {
                        return Err(Error::Invalid(
                            "scorer calibration.json: bad isotonic point".into(),
                        ))
                    }
                }
            }
        }
        serious_isotonic.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let pick = |name: &str, head: &str, default: f64| {
            num(&v, &["thresholds", name])
                .or_else(|| num(&v, &[head, "threshold"]))
                .or_else(|| num(&extra, &[head, "threshold"]))
                .unwrap_or(default)
        };
        Ok(Self {
            serious_isotonic,
            p_hi: pick("p_hi", "serious", defaults.p_hi_default),
            theta_explicit: pick(
                "theta_explicit",
                "explicit",
                defaults.theta_explicit_default,
            ),
            p_lo: pick("p_lo", "concern", defaults.p_lo_default),
        })
    }
}

/// Piecewise-linear interpolation through the isotonic points, clipped at
/// both ends. An empty table is the identity.
#[must_use]
pub fn isotonic(points: &[(f64, f64)], x: f64) -> f64 {
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return x.clamp(0.0, 1.0);
    };
    if x <= first.0 {
        return first.1;
    }
    if x >= last.0 {
        return last.1;
    }
    for w in points.windows(2) {
        let (x0, y0) = w[0];
        let (x1, y1) = w[1];
        if x <= x1 {
            if (x1 - x0).abs() < f64::EPSILON {
                return y1;
            }
            return y0 + (y1 - y0) * (x - x0) / (x1 - x0);
        }
    }
    last.1
}

/// What the scorer needs besides the graph itself.
#[derive(Debug, Clone, PartialEq)]
pub struct ScorerAssets {
    /// `scorer_version` the assets belong to.
    pub version: String,
    /// Input columns, in model order.
    pub feature_names: Vec<String>,
    /// Output head names, in model order.
    pub outputs: Vec<String>,
    /// Calibration.
    pub calibration: ScorerCalibration,
}

/// The model's proposal for one entity.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelOutput {
    /// `scorer_version`.
    pub version: String,
    /// Calibrated `p_serious` (stored in `assessment.score`).
    pub p: f64,
    /// Raw `p_serious`.
    pub p_raw: f64,
    /// `p_explicit`.
    pub p_explicit: f64,
    /// `p_concern`.
    pub p_concern: f64,
    /// Threshold for T3/T4.
    pub p_hi: f64,
    /// Threshold for T4.
    pub theta_explicit: f64,
    /// Threshold for T2.
    pub p_lo: f64,
}

/// The tier the model proposes: T3/T4 when `p ≥ p_hi` (T4 only with
/// `p_explicit ≥ θ_explicit` and HR-30 eligibility), T2 when
/// `p_concern ≥ p_lo`, else T0. The model never proposes T1.
#[must_use]
pub fn model_tier(out: &ModelOutput, hr30_fired: bool) -> u8 {
    if out.p >= out.p_hi {
        if out.p_explicit >= out.theta_explicit && hr30_fired {
            4
        } else {
            3
        }
    } else if out.p_concern >= out.p_lo {
        2
    } else {
        0
    }
}

/// Assets of the scorer version last used, shared between handler calls.
#[derive(Debug, Clone, Default)]
pub struct AssetsCache(Arc<Mutex<Option<Arc<ScorerAssets>>>>);

impl AssetsCache {
    /// An empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn get(&self, version: &str) -> Option<Arc<ScorerAssets>> {
        let guard = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref().filter(|a| a.version == version).cloned()
    }

    fn put(&self, assets: Arc<ScorerAssets>) {
        let mut guard = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(assets);
    }
}

/// Directory name used for a version in the artefact cache.
#[must_use]
pub fn safe_version(version: &str) -> String {
    version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.@".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn assets_dir(env: &Env, version: &str) -> PathBuf {
    match env.cfg.scorer.path.as_deref() {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => Path::new(&env.cfg.chain.cache_dir)
            .join("scorer")
            .join(safe_version(version)),
    }
}

/// Reads `feature_spec.json` and `calibration.json` from a directory.
pub fn load_assets(dir: &Path, version: &str, defaults: &ModelRules) -> Result<ScorerAssets> {
    let spec = FeatureSpec::from_json(&std::fs::read(dir.join("feature_spec.json"))?)?;
    let calibration =
        ScorerCalibration::from_json(&std::fs::read(dir.join("calibration.json"))?, defaults)?;
    Ok(ScorerAssets {
        version: version.to_owned(),
        feature_names: spec.features,
        outputs: spec.outputs,
        calibration,
    })
}

fn head(outputs: &[String], values: &[f32], name: &str) -> Result<f64> {
    outputs
        .iter()
        .position(|o| o == name)
        .and_then(|i| values.get(i))
        .map(|v| f64::from(*v).clamp(0.0, 1.0))
        .ok_or_else(|| Error::Invalid(format!("scorer output {name} is missing")))
}

async fn try_propose(
    env: &Env,
    cache: &AssetsCache,
    features: &Features,
    defaults: &ModelRules,
) -> Result<ModelOutput> {
    let model = env
        .scorer
        .current()
        .ok_or_else(|| Error::NotFound("no active scorer model".into()))?;
    let version = model.version().to_owned();
    let assets = if let Some(a) = cache.get(&version) {
        a
    } else {
        let a = Arc::new(load_assets(&assets_dir(env, &version), &version, defaults)?);
        cache.put(Arc::clone(&a));
        a
    };
    let row = features.vector(&assets.feature_names)?;
    let values = model.predict(&row).await?;
    if values.iter().any(|v| !v.is_finite()) {
        return Err(Error::Invalid("scorer returned a non-finite value".into()));
    }
    let p_raw = head(&assets.outputs, &values, "p_serious")?;
    Ok(ModelOutput {
        version,
        p: isotonic(&assets.calibration.serious_isotonic, p_raw).clamp(0.0, 1.0),
        p_raw,
        p_explicit: head(&assets.outputs, &values, "p_explicit")?,
        p_concern: head(&assets.outputs, &values, "p_concern")?,
        p_hi: assets.calibration.p_hi,
        theta_explicit: assets.calibration.theta_explicit,
        p_lo: assets.calibration.p_lo,
    })
}

/// The model's proposal, or `None` in `rules-only` mode and on any failure
/// (logged, counted in `bb_score_scorer_fallback_total`).
pub async fn propose(
    env: &Env,
    cache: &AssetsCache,
    features: &Features,
    defaults: &ModelRules,
) -> Option<ModelOutput> {
    if env.cfg.scorer.mode != ScorerMode::Model {
        return None;
    }
    match try_propose(env, cache, features, defaults).await {
        Ok(out) => Some(out),
        Err(e) => {
            tracing::error!(error = %e, "scorer unavailable; scoring with rules only");
            metrics::counter!("bb_score_scorer_fallback_total").increment(1);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> ModelRules {
        ModelRules {
            p_hi_default: 0.72,
            theta_explicit_default: 0.60,
            p_lo_default: 0.15,
        }
    }

    fn out(p: f64, p_explicit: f64, p_concern: f64) -> ModelOutput {
        ModelOutput {
            version: "gbm@test".into(),
            p,
            p_raw: p,
            p_explicit,
            p_concern,
            p_hi: 0.72,
            theta_explicit: 0.60,
            p_lo: 0.15,
        }
    }

    #[test]
    fn isotonic_interpolates_and_clips() {
        let pts = [(0.2, 0.1), (0.6, 0.5), (0.9, 0.95)];
        assert!((isotonic(&pts, 0.0) - 0.1).abs() < 1e-12);
        assert!((isotonic(&pts, 0.4) - 0.3).abs() < 1e-12);
        assert!((isotonic(&pts, 1.0) - 0.95).abs() < 1e-12);
        assert!((isotonic(&[], 0.4) - 0.4).abs() < 1e-12);
    }

    #[test]
    fn model_tier_thresholds() {
        assert_eq!(model_tier(&out(0.9, 0.9, 0.9), true), 4);
        assert_eq!(model_tier(&out(0.9, 0.9, 0.9), false), 3);
        assert_eq!(model_tier(&out(0.9, 0.1, 0.9), true), 3);
        assert_eq!(model_tier(&out(0.5, 0.9, 0.2), true), 2);
        assert_eq!(model_tier(&out(0.5, 0.9, 0.1), true), 0);
    }

    #[test]
    fn calibration_forms() {
        let doc = br#"{"version":1,"serious":{"isotonic":[[0.5,0.4],[0.1,0.05]],"threshold":0.7},"explicit":{"threshold":0.55},"concern":{"threshold":0.4}}"#;
        let c = ScorerCalibration::from_json(doc, &defaults()).unwrap();
        assert_eq!(c.serious_isotonic, vec![(0.1, 0.05), (0.5, 0.4)]);
        assert!((c.p_hi - 0.7).abs() < 1e-12);
        assert!((c.theta_explicit - 0.55).abs() < 1e-12);
        assert!((c.p_lo - 0.4).abs() < 1e-12);

        let c =
            ScorerCalibration::from_json(br#"{"thresholds":{"p_lo":0.2}}"#, &defaults()).unwrap();
        assert!((c.p_hi - 0.72).abs() < 1e-12);
        assert!((c.p_lo - 0.2).abs() < 1e-12);
        assert!(ScorerCalibration::from_json(b"not json", &defaults()).is_err());
    }

    #[test]
    fn safe_version_keeps_stamp_characters() {
        assert_eq!(safe_version("gbm@a1b2/c3"), "gbm@a1b2_c3");
    }
}
