//! The environment of an eval run: a fixed clock and a pinned model set
//! (harness.md, "Model versions" and "Determinism").
//!
//! Nothing here falls back silently: a pinned stage that does not load with
//! exactly the pinned version, a scorer whose assets are unreadable, or a GPU
//! that is not free ends the command.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context as _;
use bb_analysis::chain::{s5_verify, Thresholds};
use bb_analysis::lifecycle::ScoreDeps;
use bb_core::config::ScorerMode;
use bb_core::enums::{Provider, StageRole};
use bb_core::inference::load::{load_chain, load_scorer, StageArtefact};
use bb_core::inference::onnx::cuda_compiled_in;
use bb_core::inference::scorer::OnnxTabularModel;
use bb_core::inference::TabularModel;
use bb_core::time::FixedClock;
use bb_core::version::{summary_template_stamp, RULESET_VERSION, SCORER_RULES_ONLY};
use bb_db::queue::GpuLock;
use bb_db::repo::models::{self, ModelVersion};
use bb_db::repo::settings;
use bb_db::Env;
use serde_json::{json, Map, Value};
use time::OffsetDateTime;

use super::{num, read_json};
use crate::cmd::Ctx;

/// The chain stages, in order.
pub const CHAIN_STAGES: [StageRole; 6] = [
    StageRole::S1,
    StageRole::S2,
    StageRole::S3,
    StageRole::S4,
    StageRole::S5,
    StageRole::S6,
];

/// Which model versions a run uses.
#[derive(Debug, Clone)]
pub enum ModelSet {
    /// The registry's active versions.
    Active,
    /// A `models.json` object (`s1` … `s6`, `scorer_version`).
    Pinned(Map<String, Value>),
}

impl ModelSet {
    /// `active`, or the path of a `models.json` file.
    pub fn parse(arg: &str) -> anyhow::Result<Self> {
        if arg == "active" {
            return Ok(Self::Active);
        }
        match read_json(Path::new(arg))? {
            Value::Object(map) => Ok(Self::Pinned(map)),
            _ => anyhow::bail!("{arg}: models.json must be a JSON object"),
        }
    }
}

/// What to load.
#[derive(Debug, Clone)]
pub struct Plan<'a> {
    /// The model set.
    pub models: ModelSet,
    /// `gpu-fp32` or `cpu-int8`.
    pub provider: &'a str,
    /// A candidate version that replaces its stage.
    pub candidate: Option<&'a str>,
    /// The fixed clock.
    pub clock: OffsetDateTime,
    /// Load the chain stages (false for score-only work, which runs on CPU
    /// in seconds and reads stored claims).
    pub chain: bool,
    /// Load the scorer.
    pub scorer: bool,
}

/// A connected environment with the pinned models installed.
pub struct Pinned {
    /// The environment (fixed clock, pinned chain and scorer).
    pub env: Env,
    /// Ruleset and summary templates.
    pub deps: ScoreDeps,
    /// The `models` object of `run.json`.
    pub models: Value,
    /// The `thresholds` object of `run.json`.
    pub thresholds: Value,
    /// The scorer version every assessment of the run must carry.
    pub scorer_version: String,
    /// The candidate, as stamped in `run.json`.
    pub candidate: Option<String>,
    /// S4 threshold, for reporting the subject decision of a span.
    pub theta_subject: f32,
    /// Held for the whole run when the provider is the GPU.
    gpu: Option<GpuLock>,
}

impl std::fmt::Debug for Pinned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pinned")
            .field("models", &self.models)
            .field("candidate", &self.candidate)
            .finish_non_exhaustive()
    }
}

impl Pinned {
    /// Releases the GPU lock, if one is held.
    pub async fn release(self) -> anyhow::Result<()> {
        if let Some(lock) = self.gpu {
            lock.release().await?;
        }
        Ok(())
    }
}

/// `gpu-fp32` → CUDA (FP32 graphs), `cpu-int8` → CPU (INT8 graphs).
pub fn parse_provider(provider: &str) -> anyhow::Result<Provider> {
    match provider {
        "gpu-fp32" => Ok(Provider::Cuda),
        "cpu-int8" => Ok(Provider::Cpu),
        other => anyhow::bail!("--provider must be gpu-fp32 or cpu-int8, not {other:?}"),
    }
}

/// A registry row by the version given on the command line: the exact
/// `model_version.version`, or `<stage>@<version>` when a stage is known.
pub async fn find_version(
    conn: &mut bb_db::Conn,
    version: &str,
    stage: Option<&str>,
) -> anyhow::Result<ModelVersion> {
    if let Some(mv) = models::get_by_version(conn, version).await? {
        return Ok(mv);
    }
    if let Some(stage) = stage {
        if let Some(mv) = models::get_by_version(conn, &format!("{stage}@{version}")).await? {
            return Ok(mv);
        }
    }
    anyhow::bail!("model version {version:?} is not in the registry (model_version.version)")
}

/// Takes `bb_gpu_exclusive` for a GPU run and checks that this build can use
/// the card.
pub async fn take_gpu(env: &Env) -> anyhow::Result<GpuLock> {
    anyhow::ensure!(
        cuda_compiled_in(),
        "this build has no CUDA execution provider; use --provider cpu-int8"
    );
    GpuLock::try_acquire(&env.pool).await?.context(
        "the advisory lock bb_gpu_exclusive is held elsewhere; the GPU is not free for an eval run",
    )
}

fn scorer_assets_dir(env: &Env, version: &str) -> PathBuf {
    match env.cfg.scorer.path.as_deref() {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => Path::new(&env.cfg.chain.cache_dir)
            .join("scorer")
            .join(bb_analysis::scorer::safe_version(version)),
    }
}

/// Connects with the fixed clock and installs the planned models.
#[allow(clippy::too_many_lines)]
pub async fn build(ctx: &Ctx, plan: &Plan<'_>) -> anyhow::Result<Pinned> {
    let provider = parse_provider(plan.provider)?;
    let mut cfg = ctx.cfg.clone();
    cfg.database.max_connections = cfg.database.max_connections.clamp(1, 5);
    let mut env = Env::connect(cfg, "bb-cli-eval")
        .await
        .context("connecting (role bb_worker)")?
        .with_clock(Arc::new(FixedClock::new(plan.clock)));

    // --- Which versions -----------------------------------------------------
    let pinned_map = match &plan.models {
        ModelSet::Active => None,
        ModelSet::Pinned(map) => Some(map),
    };
    let mut wanted: Vec<ModelVersion> = Vec::new();
    let mut pinned_rules_only = false;
    let (candidate, lexicon_version) = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        match pinned_map {
            None => wanted = models::active(&mut conn).await?,
            Some(map) => {
                for role in CHAIN_STAGES {
                    if let Some(v) = map.get(role.as_str()) {
                        let v = v.as_str().with_context(|| {
                            format!("models.json: {} must be a string", role.as_str())
                        })?;
                        let mv = find_version(&mut conn, v, None).await?;
                        anyhow::ensure!(
                            mv.role == role,
                            "models.json: {v} is a {} model, not {}",
                            mv.role,
                            role.as_str()
                        );
                        wanted.push(mv);
                    }
                }
                match map
                    .get("scorer_version")
                    .or_else(|| map.get("scorer"))
                    .and_then(Value::as_str)
                {
                    Some(v) if v == SCORER_RULES_ONLY => pinned_rules_only = true,
                    Some(v) => {
                        let mv = find_version(&mut conn, v, None).await?;
                        anyhow::ensure!(
                            mv.role == StageRole::Scorer,
                            "models.json: {v} is not a scorer"
                        );
                        wanted.push(mv);
                    }
                    None => {}
                }
            }
        }
        let candidate = match plan.candidate {
            Some(c) => {
                let mv = find_version(&mut conn, c, None).await?;
                wanted.retain(|w| w.role != mv.role);
                wanted.push(mv.clone());
                Some(mv)
            }
            None => None,
        };
        (candidate, settings::lexicon_version(&mut conn).await?)
    };
    let candidate_is_scorer = candidate
        .as_ref()
        .is_some_and(|c| c.role == StageRole::Scorer);
    let wanted_scorer: Option<ModelVersion> =
        wanted.iter().find(|w| w.role == StageRole::Scorer).cloned();

    // The scorer mode follows the pinned set; `active` follows the config, as
    // the worker does. A scorer candidate needs model mode.
    {
        let mut cfg = (*env.cfg).clone();
        if candidate_is_scorer || (pinned_map.is_some() && wanted_scorer.is_some()) {
            cfg.scorer.mode = ScorerMode::Model;
            cfg.scorer.path = None;
        } else if pinned_rules_only {
            cfg.scorer.mode = ScorerMode::RulesOnly;
        }
        env.cfg = Arc::new(cfg);
    }

    // --- Chain ----------------------------------------------------------------
    let mut gpu = None;
    let chain_wanted: Vec<&ModelVersion> = wanted
        .iter()
        .filter(|w| w.role != StageRole::Scorer)
        .collect();
    if plan.chain {
        if env.cfg.chain.fake {
            anyhow::ensure!(
                pinned_map.is_none() && candidate.as_ref().is_none_or(|c| c.role == StageRole::Scorer),
                "[chain] fake = true: the fake chain cannot honour pinned or candidate stage versions; \
                 set BB_CHAIN__FAKE=false for a real eval run"
            );
            eprintln!(
                "warning: [chain] fake = true; this run uses the deterministic fake stage models"
            );
        } else {
            anyhow::ensure!(
                !chain_wanted.is_empty(),
                "the model set names no chain stage (no active model_version rows?)"
            );
            if provider == Provider::Cuda {
                gpu = Some(take_gpu(&env).await?);
            }
            let artefacts: Vec<StageArtefact> = chain_wanted.iter().map(|w| w.artefact()).collect();
            let loaded = load_chain(
                env.buckets.models.as_ref(),
                &artefacts,
                provider,
                &env.cfg.chain,
            )
            .await;
            let versions = loaded.versions();
            let missing: Vec<String> = chain_wanted
                .iter()
                .filter(|w| versions.get(w.role) != Some(w.version.as_str()))
                .map(|w| w.version.clone())
                .collect();
            anyhow::ensure!(
                missing.is_empty(),
                "these pinned stage models did not load for provider {}: {} (see the log above)",
                plan.provider,
                missing.join(", ")
            );
            env.chain.swap(loaded);
        }
        anyhow::ensure!(
            env.chain.current().extraction_ready(),
            "the model set does not cover S1-S5; extraction cannot run (versions loaded: {})",
            env.chain.current().versions().to_json()
        );
    }

    // --- Scorer -----------------------------------------------------------------
    let deps = ScoreDeps::load(&env)?;
    let mut scorer_version = SCORER_RULES_ONLY.to_owned();
    if plan.scorer && env.cfg.scorer.mode == ScorerMode::Model {
        let local = env.cfg.scorer.path.clone().filter(|p| !p.is_empty());
        let model: Option<Arc<dyn TabularModel>> = match (&local, &wanted_scorer) {
            (Some(path), _) => {
                // As the worker does for `[scorer] path`.
                let dir = PathBuf::from(path);
                let version = format!(
                    "scorer-local@{}",
                    bb_core::version::short_hash(&bb_core::version::sha256_hex(
                        format!("path:{path}").as_bytes()
                    ))
                );
                let loaded =
                    tokio::task::spawn_blocking(move || OnnxTabularModel::load(&dir, &version))
                        .await
                        .context("scorer load task")??;
                let loaded: Arc<dyn TabularModel> = Arc::new(loaded);
                Some(loaded)
            }
            (None, Some(mv)) => Some(
                load_scorer(env.buckets.models.as_ref(), &mv.artefact(), &env.cfg.chain).await?,
            ),
            (None, None) => None,
        };
        if let Some(model) = model {
            let version = model.version().to_owned();
            // Scoring falls back to rules-only when the assets are unreadable;
            // an eval run must not.
            let dir = scorer_assets_dir(&env, &version);
            bb_analysis::scorer::load_assets(&dir, &version, &deps.ruleset.model)
                .with_context(|| format!("scorer assets of {version} in {}", dir.display()))?;
            env.scorer.swap(Some(model));
            scorer_version = version;
        } else {
            eprintln!("note: [scorer] mode = \"model\" but no scorer version is active; scoring is rules-only");
            env.scorer.swap(None);
        }
    } else {
        env.scorer.swap(None);
    }
    anyhow::ensure!(
        !candidate_is_scorer || scorer_version != SCORER_RULES_ONLY,
        "the scorer candidate was not loaded (score stage not part of this command?)"
    );

    // --- Stamps -----------------------------------------------------------------
    let chain = env.chain.current();
    let versions = chain.versions();
    let mut stamps = Map::new();
    for role in CHAIN_STAGES {
        let stamp = if plan.chain {
            versions.get(role).map(str::to_owned)
        } else {
            // Score-only work reads stored claims: the stage stamps say which
            // models wrote them, as far as the model set tells.
            wanted
                .iter()
                .find(|w| w.role == role)
                .map(|w| w.version.clone())
        };
        if let Some(stamp) = stamp {
            stamps.insert(role.as_str().to_owned(), Value::String(stamp));
        }
    }
    stamps.insert("scorer_version".to_owned(), json!(scorer_version));
    stamps.insert("ruleset_version".to_owned(), json!(RULESET_VERSION));
    stamps.insert(
        "hypotheses_version".to_owned(),
        json!(s5_verify::hypotheses_stamp()),
    );
    stamps.insert(
        "summary_version".to_owned(),
        json!(summary_template_stamp(deps.templates.template_version)),
    );
    stamps.insert("lexicon_version".to_owned(), json!(lexicon_version));
    stamps.insert("embed_model".to_owned(), json!(env.embedder.model_stamp()));
    stamps.insert(
        "pipeline_version".to_owned(),
        json!(bb_core::PIPELINE_VERSION),
    );
    if let Some(map) = pinned_map {
        for key in [
            "ruleset_version",
            "hypotheses_version",
            "summary_version",
            "lexicon_version",
            "embed_model",
            "pipeline_version",
        ] {
            if let (Some(pinned), Some(actual)) = (map.get(key), stamps.get(key)) {
                if pinned != actual {
                    eprintln!("warning: models.json pins {key} = {pinned}, this build and database have {actual}");
                }
            }
        }
    }

    let th = Thresholds::from_chain(&chain, &env.cfg.chain.thresholds);
    let thresholds = json!({
        "theta_1": num(th.theta_1),
        "theta_type": num(th.theta_type),
        "theta_subject": num(th.theta_subject),
        "theta_sup": num(th.theta_sup),
        "theta_uns": num(th.theta_uns),
        "theta_con": num(th.theta_con),
        "theta_tr": num(th.theta_tr),
        "top_n": env.cfg.analysis.retrieve.top_n,
        "k_candidates": env.cfg.analysis.retrieve.rerank_k,
    });

    Ok(Pinned {
        env,
        deps,
        models: Value::Object(stamps),
        thresholds,
        scorer_version,
        candidate: candidate.map(|c| c.version),
        theta_subject: th.theta_subject,
        gpu,
    })
}
