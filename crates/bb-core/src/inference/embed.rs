//! HTTP client for the CPU `embed` server (bge-m3 through llama.cpp,
//! OpenAI-compatible `/v1/embeddings`).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use super::{Embedder, ModelHttp};
use crate::config::ModelServerConfig;
use crate::error::{Error, Result};
use crate::version::embed_model_stamp;

const SERVICE: &str = "embed";

#[derive(Serialize)]
struct EmbedRequest<'a> {
    model: &'a str,
    input: &'a [String],
    encoding_format: &'static str,
}

#[derive(Deserialize)]
struct EmbedResponse {
    data: Vec<EmbedItem>,
}

#[derive(Deserialize)]
struct EmbedItem {
    index: usize,
    embedding: Vec<f32>,
}

/// bge-m3 over HTTP.
#[derive(Debug, Clone)]
pub struct HttpEmbedder {
    http: ModelHttp,
    base_url: String,
    model: String,
    stamp: String,
    dim: usize,
    batch: usize,
}

impl HttpEmbedder {
    /// A client for the server described by `[inference.embed]`.
    #[must_use]
    pub fn new(http: ModelHttp, cfg: &ModelServerConfig, dim: usize) -> Self {
        Self {
            http,
            base_url: cfg.base_url.clone(),
            model: cfg.model.clone(),
            stamp: embed_model_stamp(&cfg.model, &cfg.sha256),
            dim,
            batch: cfg.batch.max(1),
        }
    }

    /// Whether the server answers `/health`.
    pub async fn healthy(&self) -> bool {
        self.http.healthy(&self.base_url).await
    }
}

#[async_trait]
impl Embedder for HttpEmbedder {
    fn model_stamp(&self) -> &str {
        &self.stamp
    }

    fn dim(&self) -> usize {
        self.dim
    }

    async fn embed(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
        let mut out: Vec<Vec<f32>> = Vec::with_capacity(inputs.len());
        for group in inputs.chunks(self.batch) {
            let req = EmbedRequest {
                model: &self.model,
                input: group,
                encoding_format: "float",
            };
            let resp: EmbedResponse = self
                .http
                .post_json(SERVICE, &self.base_url, "/v1/embeddings", &req)
                .await?;
            if resp.data.len() != group.len() {
                return Err(Error::upstream(
                    SERVICE,
                    format!("asked for {} vectors, got {}", group.len(), resp.data.len()),
                ));
            }
            let mut items = resp.data;
            items.sort_by_key(|i| i.index);
            for item in items {
                if item.embedding.len() != self.dim {
                    return Err(Error::upstream_fatal(
                        SERVICE,
                        format!(
                            "vector has {} dimensions, expected {}",
                            item.embedding.len(),
                            self.dim
                        ),
                    ));
                }
                out.push(item.embedding);
            }
        }
        Ok(out)
    }
}

/// L2-normalises a vector in place. Returns `false` (and leaves the vector
/// untouched) when it is all zeros or not finite.
pub fn l2_normalise(v: &mut [f32]) -> bool {
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if !norm.is_finite() || norm <= f32::EPSILON {
        return false;
    }
    for x in v.iter_mut() {
        *x /= norm;
    }
    true
}

/// Cosine similarity of two vectors of equal length (0.0 otherwise).
#[must_use]
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if na <= f32::EPSILON || nb <= f32::EPSILON {
        0.0
    } else {
        dot / (na * nb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalise_and_cosine() {
        let mut v = vec![3.0, 4.0];
        assert!(l2_normalise(&mut v));
        assert!((v[0] - 0.6).abs() < 1e-6);
        assert!(!l2_normalise(&mut [0.0, 0.0]));
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert!(cosine(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
    }
}
