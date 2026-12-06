//! Loading promoted stage models from the `models` bucket into a
//! [`ChainModels`] set.
//!
//! The registry (`model_version`, read through `bb_db::repo::models`) says
//! which version of each stage is `production`; this module downloads that
//! version's files to the local cache, checks their combined hash and opens
//! the `ort` sessions. A stage that fails to load is left `None` and logged:
//! the worker stays up and the callers fall back as their docs say.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use super::classify::OnnxSeqClassifier;
use super::onnx::{cuda_compiled_in, files, sha256_file};
use super::pair::OnnxPairClassifier;
use super::scorer::OnnxTabularModel;
use super::tag::OnnxTokenTagger;
use super::translate::OnnxTranslator;
use super::{ChainModels, TabularModel};
use crate::config::{ChainConfig, ChainProvider};
use crate::enums::{GpuMode, Provider, StageRole};
use crate::error::{Error, Result};
use crate::objects::{model_prefix, BlobStore};

/// One stage version to load: what the registry row says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageArtefact {
    /// Stage.
    pub role: StageRole,
    /// `model_version.version`.
    pub version: String,
    /// `model_version.artefact_prefix` (key prefix in the `models` bucket).
    /// Empty = derive it with [`model_prefix`].
    pub prefix: String,
    /// `model_version.sha256`: combined hash over the artefact files
    /// ([`combined_sha256`]). Empty = skip the check (dev only).
    pub sha256: String,
}

/// Chooses the execution provider: the GPU only when the build has CUDA, the
/// config allows it and the GPU is in `inference` mode; otherwise CPU/INT8.
#[must_use]
pub fn resolve_provider(cfg: &ChainConfig, gpu_enabled: bool, gpu_mode: GpuMode) -> Provider {
    let gpu_free = gpu_enabled && gpu_mode == GpuMode::Inference && cuda_compiled_in();
    match cfg.provider {
        ChainProvider::Cpu => Provider::Cpu,
        ChainProvider::Cuda | ChainProvider::Auto if gpu_free => Provider::Cuda,
        ChainProvider::Cuda | ChainProvider::Auto => Provider::Cpu,
    }
}

/// Combined hash of an artefact directory: SHA-256 over
/// `"<relative path>\0<file sha256 hex>\n"` for every file, sorted by path.
/// `train/` computes the same value at export time (`blacklist_train.hashing`).
pub fn combined_sha256(dir: &Path) -> Result<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                walk(base, &path, out)?;
            } else {
                let rel = path
                    .strip_prefix(base)
                    .map_err(|e| Error::Internal(e.to_string()))?
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((rel, path));
            }
        }
        Ok(())
    }
    let mut entries = Vec::new();
    walk(dir, dir, &mut entries)?;
    entries.sort();
    let mut hasher = Sha256::new();
    for (rel, path) in entries {
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        hasher.update(sha256_file(&path)?.as_bytes());
        hasher.update(b"\n");
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Downloads every object under the artefact's prefix into
/// `<cache_dir>/<stage>/<version>/` (skipping files already present with the
/// right size) and returns that directory.
pub async fn fetch_artefact(
    models: &dyn BlobStore,
    art: &StageArtefact,
    cache_dir: &Path,
) -> Result<PathBuf> {
    let prefix = if art.prefix.is_empty() {
        model_prefix(art.role.as_str(), &art.version)
    } else {
        art.prefix.clone()
    };
    let prefix = format!("{}/", prefix.trim_end_matches('/'));
    let safe_version: String = art
        .version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dest = cache_dir.join(art.role.as_str()).join(safe_version);
    tokio::fs::create_dir_all(&dest).await?;

    let mut after: Option<String> = None;
    let mut found = 0usize;
    loop {
        let page = models.list_after(&prefix, after.as_deref(), 500).await?;
        if page.is_empty() {
            break;
        }
        for meta in &page {
            let Some(rel) = meta.key.strip_prefix(&prefix) else {
                continue;
            };
            if rel.is_empty() || rel.split('/').any(|p| p == ".." || p.is_empty()) {
                continue;
            }
            let target = dest.join(rel);
            if let Some(parent) = target.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            let have = tokio::fs::metadata(&target).await.ok().map(|m| m.len());
            if have != Some(meta.size) {
                models.get_to_file(&meta.key, &target).await?;
            }
            found += 1;
        }
        after = page.last().map(|m| m.key.clone());
        if page.len() < 500 {
            break;
        }
    }
    if found == 0 {
        return Err(Error::NotFound(format!("no artefact files under {prefix}")));
    }
    if !art.sha256.is_empty() {
        let dir = dest.clone();
        let actual = tokio::task::spawn_blocking(move || combined_sha256(&dir))
            .await
            .map_err(|e| Error::Internal(format!("hash task: {e}")))??;
        if !actual.eq_ignore_ascii_case(&art.sha256) {
            return Err(Error::Invalid(format!(
                "{}: artefact hash mismatch (registry {}, files {actual})",
                art.version, art.sha256
            )));
        }
    }
    Ok(dest)
}

/// Opens one stage from a local directory into `models`.
pub fn load_stage(
    models: &mut ChainModels,
    role: StageRole,
    version: &str,
    dir: &Path,
    provider: Provider,
    cfg: &ChainConfig,
) -> Result<()> {
    // Fail early with a clear message when the graph for this provider was
    // not exported (S6 keeps its graphs in per-language subdirectories).
    let provider_files_ok = role == StageRole::S6 || dir.join(files::graph_for(provider)).exists();
    if !provider_files_ok {
        return Err(Error::NotFound(format!(
            "{version}: {} is missing from the artefact",
            files::graph_for(provider)
        )));
    }
    match role {
        StageRole::S1 => {
            models.s1 = Some(Arc::new(OnnxSeqClassifier::load(
                dir,
                role,
                version,
                provider,
                cfg.cpu_threads,
                cfg.batch_size,
            )?));
        }
        StageRole::S2 => {
            models.s2 = Some(Arc::new(OnnxTokenTagger::load(
                dir,
                version,
                provider,
                cfg.cpu_threads,
                cfg.tag_batch_size,
            )?));
        }
        StageRole::S3 => {
            models.s3 = Some(Arc::new(OnnxSeqClassifier::load(
                dir,
                role,
                version,
                provider,
                cfg.cpu_threads,
                cfg.batch_size,
            )?));
        }
        StageRole::S4 => {
            models.s4 = Some(Arc::new(OnnxPairClassifier::load(
                dir,
                role,
                version,
                provider,
                cfg.cpu_threads,
                cfg.batch_size,
            )?));
        }
        StageRole::S5 => {
            models.s5 = Some(Arc::new(OnnxPairClassifier::load(
                dir,
                role,
                version,
                provider,
                cfg.cpu_threads,
                cfg.batch_size,
            )?));
        }
        StageRole::S6 => {
            models.s6 = Some(Arc::new(OnnxTranslator::load(
                dir,
                version,
                provider,
                cfg.cpu_threads,
            )?));
        }
        StageRole::Scorer => {
            return Err(Error::Invalid(
                "the scorer is not a chain stage; use load_scorer".into(),
            ))
        }
    }
    Ok(())
}

/// Downloads and opens every listed stage. Failures are logged and leave the
/// stage unloaded.
pub async fn load_chain(
    store: &dyn BlobStore,
    artefacts: &[StageArtefact],
    provider: Provider,
    cfg: &ChainConfig,
) -> ChainModels {
    let mut models = ChainModels {
        provider: Some(provider),
        ..ChainModels::default()
    };
    let cache = PathBuf::from(&cfg.cache_dir);
    for art in artefacts.iter().filter(|a| a.role != StageRole::Scorer) {
        let dir = match fetch_artefact(store, art, &cache).await {
            Ok(d) => d,
            Err(e) => {
                tracing::error!(stage = %art.role, version = %art.version, error = %e, "model artefact not available");
                continue;
            }
        };
        // Session creation is blocking and can take seconds.
        let (role, version, cfg2) = (art.role, art.version.clone(), cfg.clone());
        let taken = std::mem::take(&mut models);
        let joined = tokio::task::spawn_blocking(move || {
            let mut m = taken;
            let r = load_stage(&mut m, role, &version, &dir, provider, &cfg2);
            (m, r)
        })
        .await;
        match joined {
            Ok((m, Ok(()))) => {
                models = m;
                tracing::info!(stage = %art.role, version = %art.version, provider = %provider, "model loaded");
            }
            Ok((m, Err(e))) => {
                models = m;
                tracing::error!(stage = %art.role, version = %art.version, error = %e, "model failed to load");
            }
            Err(e) => {
                models = ChainModels {
                    provider: Some(provider),
                    ..ChainModels::default()
                };
                tracing::error!(error = %e, "model load task panicked; chain reset");
            }
        }
    }
    models.provider = Some(provider);
    models
}

/// Downloads and opens the scorer.
pub async fn load_scorer(
    store: &dyn BlobStore,
    art: &StageArtefact,
    cfg: &ChainConfig,
) -> Result<Arc<dyn TabularModel>> {
    let dir = fetch_artefact(store, art, Path::new(&cfg.cache_dir)).await?;
    let version = art.version.clone();
    let model = tokio::task::spawn_blocking(move || OnnxTabularModel::load(&dir, &version))
        .await
        .map_err(|e| Error::Internal(format!("scorer load task: {e}")))??;
    Ok(Arc::new(model))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_resolution() {
        let mut cfg = ChainConfig {
            provider: ChainProvider::Cpu,
            ..ChainConfig::default()
        };
        assert_eq!(
            resolve_provider(&cfg, true, GpuMode::Inference),
            Provider::Cpu
        );
        cfg.provider = ChainProvider::Auto;
        assert_eq!(
            resolve_provider(&cfg, true, GpuMode::Teacher),
            Provider::Cpu
        );
        assert_eq!(
            resolve_provider(&cfg, false, GpuMode::Inference),
            Provider::Cpu
        );
    }
}
