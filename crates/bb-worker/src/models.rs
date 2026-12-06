//! Loads the promoted chain models and the scorer into the shared handles,
//! and reloads them when a model is promoted or the GPU changes hands.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bb_core::config::ScorerMode;
use bb_core::enums::{GpuMode, Provider, StageRole};
use bb_core::inference::load::{load_chain, load_scorer, resolve_provider, StageArtefact};
use bb_core::inference::scorer::OnnxTabularModel;
use bb_core::inference::{ChainModels, TabularModel};

use crate::supervisor::Shared;

/// What is loaded right now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Loaded {
    /// Provider of the chain (`None` before the first load).
    pub provider: Option<Provider>,
    /// Chain stage → version.
    pub chain: BTreeMap<String, String>,
    /// Scorer version or local path.
    pub scorer: Option<String>,
}

/// Which provider to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Follow `[chain] provider` and the `gpu_mode` row.
    Auto,
    /// The CPU, whatever the row says (the GPU is about to be handed over).
    ForceCpu,
}

/// Reloads with [`Target::Auto`]. Errors are logged; the previous models
/// stay in place.
pub async fn reload(shared: &Arc<Shared>) {
    if let Err(e) = load(shared, Target::Auto).await {
        tracing::error!(error = %e, "model reload failed; keeping the models already loaded");
    }
}

/// Loads whatever differs from what is loaded.
pub async fn load(shared: &Arc<Shared>, target: Target) -> bb_core::Result<()> {
    let _guard = shared.load_lock.lock().await;
    let env = &shared.env;
    let cfg = &env.cfg;

    let (artefacts, gpu_row) = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        let arts = bb_db::repo::models::active_artefacts(&mut conn).await?;
        let row = bb_db::queue::gpu_mode(&mut conn).await?;
        (arts, row)
    };
    let before = shared.loaded.lock().map(|l| l.clone()).unwrap_or_default();
    let mut after = before.clone();

    // --- chain --------------------------------------------------------
    if cfg.chain.fake {
        // `Env::connect` installed the fake chain; nothing to load.
        after.provider = Some(Provider::Cpu);
    } else {
        // The card is ours only when inference is both wanted and confirmed.
        let gpu_free =
            gpu_row.desired == GpuMode::Inference && gpu_row.actual == GpuMode::Inference;
        let provider = match target {
            Target::ForceCpu => Provider::Cpu,
            Target::Auto if gpu_free => {
                resolve_provider(&cfg.chain, cfg.gpu.enabled, GpuMode::Inference)
            }
            Target::Auto => Provider::Cpu,
        };
        let chain_arts: Vec<StageArtefact> = artefacts
            .iter()
            .filter(|a| a.role != StageRole::Scorer)
            .cloned()
            .collect();
        let wanted: BTreeMap<String, String> = chain_arts
            .iter()
            .map(|a| (a.role.as_str().to_owned(), a.version.clone()))
            .collect();

        if before.provider != Some(provider) || before.chain != wanted {
            let models = load_chain(
                env.buckets.models.as_ref(),
                &chain_arts,
                provider,
                &cfg.chain,
            )
            .await;
            let loaded = loaded_stages(&models);
            for (stage, version) in &before.chain {
                if loaded.get(stage) != Some(version) {
                    metrics::gauge!("bb_model_active_info", "stage" => stage.clone(), "version" => version.clone()).set(0.0);
                }
            }
            for (stage, version) in &loaded {
                metrics::gauge!("bb_model_active_info", "stage" => stage.clone(), "version" => version.clone()).set(1.0);
            }
            if loaded.len() < wanted.len() {
                metrics::counter!("bb_model_load_failed_total")
                    .increment((wanted.len() - loaded.len()) as u64);
            }
            tracing::info!(provider = %provider, stages = ?loaded, extraction_ready = models.extraction_ready(), "chain loaded");
            let old = env.chain.current();
            env.chain.swap(models);
            if before.provider == Some(Provider::Cuda) && provider == Provider::Cpu {
                // Leaving the GPU: wait until running batches have let go of
                // the CUDA sessions so the memory is really free.
                wait_released(
                    old,
                    Duration::from_secs(cfg.queue.analysis.lease_secs.min(300)),
                )
                .await;
            }
            after.provider = Some(provider);
            // Record what was wanted, not what loaded: a stage that failed
            // is retried on the next promotion or mode change, not in a loop.
            after.chain = wanted;
        }
    }

    // --- scorer -------------------------------------------------------
    let wanted_scorer: Option<(String, Option<StageArtefact>)> =
        match (cfg.scorer.mode, cfg.scorer.path.as_deref()) {
            (ScorerMode::RulesOnly, _) => None,
            (ScorerMode::Model, Some(path)) => Some((format!("path:{path}"), None)),
            (ScorerMode::Model, None) => artefacts
                .iter()
                .find(|a| a.role == StageRole::Scorer)
                .map(|a| (a.version.clone(), Some(a.clone()))),
        };
    let wanted_key = wanted_scorer.as_ref().map(|(k, _)| k.clone());
    if wanted_key != before.scorer {
        match wanted_scorer {
            None => {
                env.scorer.swap(None);
                after.scorer = None;
                tracing::info!("scorer unloaded (rules-only, or no active scorer version)");
            }
            Some((key, art)) => {
                let model: bb_core::Result<Arc<dyn TabularModel>> = if let Some(a) = art {
                    load_scorer(env.buckets.models.as_ref(), &a, &cfg.chain).await
                } else {
                    let dir = PathBuf::from(cfg.scorer.path.clone().unwrap_or_default());
                    let version = format!(
                        "scorer-local@{}",
                        bb_core::version::short_hash(&bb_core::version::sha256_hex(key.as_bytes()))
                    );
                    match tokio::task::spawn_blocking(move || {
                        OnnxTabularModel::load(&dir, &version)
                    })
                    .await
                    {
                        Ok(Ok(m)) => Ok(Arc::new(m) as Arc<dyn TabularModel>),
                        Ok(Err(e)) => Err(e),
                        Err(e) => Err(bb_core::Error::Internal(format!("scorer load task: {e}"))),
                    }
                };
                match model {
                    Ok(m) => {
                        env.scorer.swap(Some(m));
                        metrics::gauge!("bb_model_active_info", "stage" => "scorer", "version" => key.clone()).set(1.0);
                        if let Some(prev) = &before.scorer {
                            metrics::gauge!("bb_model_active_info", "stage" => "scorer", "version" => prev.clone()).set(0.0);
                        }
                        tracing::info!(version = %key, "scorer loaded");
                    }
                    Err(e) => {
                        // Scoring falls back to rules-only, as its doc says.
                        env.scorer.swap(None);
                        tracing::error!(version = %key, error = %e, "scorer failed to load; scoring is rules-only");
                    }
                }
                after.scorer = Some(key);
            }
        }
    }

    if let Ok(mut l) = shared.loaded.lock() {
        *l = after;
    }
    Ok(())
}

fn loaded_stages(models: &ChainModels) -> BTreeMap<String, String> {
    models.versions().0
}

/// Waits until nobody else holds the previous model set (or the timeout).
async fn wait_released(old: Arc<ChainModels>, timeout: Duration) {
    fn busy(m: &Arc<ChainModels>) -> bool {
        Arc::strong_count(m) > 1
            || m.s1.as_ref().is_some_and(|x| Arc::strong_count(x) > 1)
            || m.s2.as_ref().is_some_and(|x| Arc::strong_count(x) > 1)
            || m.s3.as_ref().is_some_and(|x| Arc::strong_count(x) > 1)
            || m.s4.as_ref().is_some_and(|x| Arc::strong_count(x) > 1)
            || m.s5.as_ref().is_some_and(|x| Arc::strong_count(x) > 1)
            || m.s6.as_ref().is_some_and(|x| Arc::strong_count(x) > 1)
    }
    let started = Instant::now();
    while busy(&old) && started.elapsed() < timeout {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    if busy(&old) {
        tracing::warn!(
            "CUDA sessions still in use after {}s; handing the GPU over anyway",
            timeout.as_secs()
        );
    }
    drop(old);
}

/// Reloads on `model_promoted` / `bb_gpu_mode` notifications and every ten
/// minutes as a safety net for a lost notification.
pub async fn watch(shared: Arc<Shared>) {
    loop {
        tokio::select! {
            () = shared.models_changed.notified() => {}
            () = tokio::time::sleep(Duration::from_secs(600)) => {}
            () = shared.stopped() => return,
        }
        // While the leader's GPU scheduler is mid-switch it loads explicitly
        // (ForceCpu before the hand-over); `Auto` agrees with it because the
        // row is not settled on `inference` during that time.
        reload(&shared).await;
    }
}
