//! Thin wrapper over ONNX Runtime (`ort`). **The only file that names `ort`
//! types**, so that a change in the `ort` release-candidate API is contained
//! here.
//!
//! *Unverified until Phase 0* (`docs/00-system-architecture/implementation-plan.md`,
//! tasks 0.5a/0.5b/0.7): this file was written against the `ort` 2.0 RC API
//! without a compiler at hand. If the pinned `ort` differs, fix
//! [`OnnxSession::load`] and [`OnnxSession::run_blocking`]; nothing else in
//! the workspace needs to change.
//!
//! Precision: FP32 graphs on the CUDA provider, INT8 graphs on the CPU
//! provider. There is no FP16 path (Pascal runs FP16 at 1/64 of FP32).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ort::session::builder::GraphOptimizationLevel;
use ort::session::{Session, SessionInputValue};
use ort::value::Tensor;
use sha2::{Digest, Sha256};

use crate::enums::Provider;
use crate::error::{Error, Result};

const SERVICE: &str = "onnxruntime";

fn onnx_err(e: impl std::fmt::Display) -> Error {
    Error::upstream_fatal(SERVICE, e)
}

/// File names inside one `models/<stage>/<version>/` prefix.
pub mod files {
    /// FP32 graph, for the CUDA provider.
    pub const FP32: &str = "model.fp32.onnx";
    /// INT8 dynamically quantised graph, for the CPU provider.
    pub const INT8: &str = "model.int8.onnx";
    /// Hugging Face fast tokenizer.
    pub const TOKENIZER: &str = "tokenizer.json";
    /// Heads, labels, thresholds ([`crate::inference::Calibration`]).
    pub const CALIBRATION: &str = "calibration.json";
    /// Training metrics.
    pub const METRICS: &str = "metrics.json";
    /// Data manifest.
    pub const MANIFEST: &str = "manifest.json";
    /// Scorer graph.
    pub const SCORER: &str = "scorer.onnx";
    /// Scorer feature order.
    pub const FEATURE_SPEC: &str = "feature_spec.json";

    /// The graph file for a provider.
    #[must_use]
    pub fn graph_for(provider: crate::enums::Provider) -> &'static str {
        match provider {
            crate::enums::Provider::Cuda => FP32,
            crate::enums::Provider::Cpu => INT8,
        }
    }
}

/// An owned output tensor.
#[derive(Debug, Clone, PartialEq)]
pub struct OutTensor {
    /// Output name.
    pub name: String,
    /// Dimensions.
    pub shape: Vec<usize>,
    /// Row-major data.
    pub data: Vec<f32>,
}

impl OutTensor {
    /// Row `i` of a `[batch, n]` tensor.
    #[must_use]
    pub fn row(&self, i: usize) -> &[f32] {
        let n = self.shape.last().copied().unwrap_or(0);
        let start = i * n;
        self.data.get(start..start + n).unwrap_or(&[])
    }

    /// Element `[i, j, ..]` slice of a `[batch, seq, n]` tensor.
    #[must_use]
    pub fn row2(&self, i: usize, j: usize) -> &[f32] {
        if self.shape.len() != 3 {
            return &[];
        }
        let (seq, n) = (self.shape[1], self.shape[2]);
        let start = (i * seq + j) * n;
        self.data.get(start..start + n).unwrap_or(&[])
    }
}

/// An input tensor fed to a session.
#[derive(Debug, Clone)]
pub enum Feed {
    /// `int64` tensor (token IDs, masks).
    I64 {
        /// Input name.
        name: String,
        /// Dimensions.
        shape: Vec<usize>,
        /// Row-major data.
        data: Vec<i64>,
    },
    /// `float32` tensor (features, encoder states).
    F32 {
        /// Input name.
        name: String,
        /// Dimensions.
        shape: Vec<usize>,
        /// Row-major data.
        data: Vec<f32>,
    },
}

impl Feed {
    /// An `int64` feed.
    pub fn i64(name: impl Into<String>, shape: Vec<usize>, data: Vec<i64>) -> Self {
        Self::I64 {
            name: name.into(),
            shape,
            data,
        }
    }

    /// A `float32` feed.
    pub fn f32(name: impl Into<String>, shape: Vec<usize>, data: Vec<f32>) -> Self {
        Self::F32 {
            name: name.into(),
            shape,
            data,
        }
    }
}

/// One loaded ONNX graph on one execution provider.
#[derive(Clone)]
pub struct OnnxSession {
    session: Arc<Mutex<Session>>,
    provider: Provider,
    path: PathBuf,
}

impl std::fmt::Debug for OnnxSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnnxSession")
            .field("path", &self.path)
            .field("provider", &self.provider)
            .finish()
    }
}

/// Whether this build can use the CUDA execution provider at all.
#[must_use]
pub const fn cuda_compiled_in() -> bool {
    cfg!(feature = "cuda")
}

/// The process-wide ONNX Runtime environment. The runtime allows one per
/// process, so it is built on first use and kept for the process lifetime.
fn environment() -> Result<&'static ort::environment::Environment> {
    static ENV: std::sync::OnceLock<ort::environment::Environment> = std::sync::OnceLock::new();
    static BUILD: std::sync::Mutex<()> = std::sync::Mutex::new(());
    if let Some(env) = ENV.get() {
        return Ok(env);
    }
    let _guard = BUILD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(env) = ENV.get() {
        return Ok(env);
    }
    let env = ort::init()
        .with_name("blacklist")
        .build()
        .map_err(onnx_err)?;
    Ok(ENV.get_or_init(|| env))
}

impl OnnxSession {
    /// Loads a graph. With `Provider::Cuda` the CUDA provider is required
    /// (no silent CPU fallback, so `run_chunk.provider` stays truthful);
    /// with `Provider::Cpu` the default CPU provider is used with
    /// `cpu_threads` intra-op threads.
    pub fn load(path: &Path, provider: Provider, cpu_threads: usize) -> Result<Self> {
        if !path.exists() {
            return Err(Error::NotFound(format!("model file {}", path.display())));
        }
        if is_fp16_name(path) {
            return Err(Error::Invalid(format!(
                "{}: FP16 graphs are refused on this hardware",
                path.display()
            )));
        }
        let builder = Session::builder(environment()?).map_err(onnx_err)?;
        let builder = builder
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(onnx_err)?;
        let mut builder = match provider {
            Provider::Cpu => builder
                .with_intra_threads(cpu_threads.max(1))
                .map_err(onnx_err)?,
            Provider::Cuda => with_cuda(builder)?,
        };
        let session = builder.commit_from_file(path).map_err(onnx_err)?;
        Ok(Self {
            session: Arc::new(Mutex::new(session)),
            provider,
            path: path.to_path_buf(),
        })
    }

    /// Provider the session runs on.
    #[must_use]
    pub const fn provider(&self) -> Provider {
        self.provider
    }

    /// Runs the graph on the calling thread and copies out the named
    /// `float32` outputs. Blocking: call through [`OnnxSession::run`] from
    /// async code.
    pub fn run_blocking(&self, feeds: Vec<Feed>, outputs: &[String]) -> Result<Vec<OutTensor>> {
        let mut inputs: Vec<(String, SessionInputValue<'_>)> = Vec::with_capacity(feeds.len());
        for feed in feeds {
            match feed {
                Feed::I64 { name, shape, data } => {
                    let dims: Vec<i64> = shape
                        .iter()
                        .map(|d| i64::try_from(*d).unwrap_or(0))
                        .collect();
                    let t = Tensor::from_array((dims, data)).map_err(onnx_err)?;
                    inputs.push((name, t.into()));
                }
                Feed::F32 { name, shape, data } => {
                    let dims: Vec<i64> = shape
                        .iter()
                        .map(|d| i64::try_from(*d).unwrap_or(0))
                        .collect();
                    let t = Tensor::from_array((dims, data)).map_err(onnx_err)?;
                    inputs.push((name, t.into()));
                }
            }
        }
        let mut guard = self
            .session
            .lock()
            .map_err(|_| Error::Internal("onnx session mutex poisoned".into()))?;
        let result = guard.run(inputs).map_err(|e| Error::upstream(SERVICE, e))?;
        let mut out = Vec::with_capacity(outputs.len());
        for name in outputs {
            let value = result.get(name.as_str()).ok_or_else(|| {
                onnx_err(format!("{}: no output named {name}", self.path.display()))
            })?;
            let (shape, data) = value.try_extract_tensor::<f32>().map_err(onnx_err)?;
            out.push(OutTensor {
                name: name.clone(),
                shape: shape
                    .iter()
                    .map(|d| usize::try_from(*d).unwrap_or(0))
                    .collect(),
                data: data.to_vec(),
            });
        }
        Ok(out)
    }

    /// Runs the graph on the blocking thread pool.
    pub async fn run(&self, feeds: Vec<Feed>, outputs: Vec<String>) -> Result<Vec<OutTensor>> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.run_blocking(feeds, &outputs))
            .await
            .map_err(|e| Error::Internal(format!("onnx task: {e}")))?
    }
}

#[cfg(feature = "cuda")]
fn with_cuda(
    builder: ort::session::builder::SessionBuilder,
) -> Result<ort::session::builder::SessionBuilder> {
    use ort::execution_providers::CUDAExecutionProvider;
    builder
        .with_execution_providers([CUDAExecutionProvider::default().build().error_on_failure()])
        .map_err(onnx_err)
}

#[cfg(not(feature = "cuda"))]
fn with_cuda(
    _builder: ort::session::builder::SessionBuilder,
) -> Result<ort::session::builder::SessionBuilder> {
    Err(Error::upstream_fatal(
        SERVICE,
        "this build has no CUDA execution provider (compile bb-core with the `cuda` feature)",
    ))
}

/// Rejects graph files that announce FP16 in their name. The CI check on the
/// graph contents is in `train/` (Phase 0 task 0.5b).
fn is_fp16_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.to_ascii_lowercase().contains("fp16"))
}

/// Lower-case hex SHA-256 of a file, streamed.
pub fn sha256_file(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Checks a model file against its expected hash. The worker refuses to load
/// a file whose hash is in neither `model_version.sha256` nor
/// `deploy/models.lock`.
pub fn verify_sha256(path: &Path, expected_hex: &str) -> Result<()> {
    let actual = sha256_file(path)?;
    if actual.eq_ignore_ascii_case(expected_hex.trim()) {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "{}: SHA-256 mismatch (expected {expected_hex}, got {actual})",
            path.display()
        )))
    }
}

/// One entry of `deploy/models.lock` (third-party model files).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LockedModel {
    /// Logical name (`bge-m3`, `xlm-roberta-base`, `qwen3-8b-q5_k_m`, …).
    pub name: String,
    /// Upstream repository.
    pub repo: String,
    /// File within the repository.
    pub file: String,
    /// Lower-case hex SHA-256.
    pub sha256: String,
    /// Licence identifier.
    #[serde(default)]
    pub licence: String,
}

/// `deploy/models.lock`: TOML with a `[[model]]` array.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModelsLock {
    /// Locked files.
    #[serde(default)]
    pub model: Vec<LockedModel>,
}

impl ModelsLock {
    /// Reads the lock file. A missing file is an empty lock.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text)
                .map_err(|e| Error::Invalid(format!("{}: {e}", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Whether a hash is listed.
    #[must_use]
    pub fn contains_hash(&self, sha256_hex: &str) -> bool {
        self.model
            .iter()
            .any(|m| m.sha256.eq_ignore_ascii_case(sha256_hex))
    }

    /// Entry by logical name.
    #[must_use]
    pub fn by_name(&self, name: &str) -> Option<&LockedModel> {
        self.model.iter().find(|m| m.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_tensor_rows() {
        let t = OutTensor {
            name: "logits".into(),
            shape: vec![2, 3],
            data: vec![1., 2., 3., 4., 5., 6.],
        };
        assert_eq!(t.row(1), &[4., 5., 6.]);
        let t3 = OutTensor {
            name: "l".into(),
            shape: vec![1, 2, 2],
            data: vec![1., 2., 3., 4.],
        };
        assert_eq!(t3.row2(0, 1), &[3., 4.]);
    }

    #[test]
    fn fp16_names_are_refused() {
        assert!(is_fp16_name(Path::new("/m/model.fp16.onnx")));
        assert!(!is_fp16_name(Path::new("/m/model.fp32.onnx")));
    }

    #[test]
    fn missing_lock_is_empty() {
        let l = ModelsLock::load(Path::new("/definitely/not/here.lock")).unwrap();
        assert!(l.model.is_empty());
    }
}
