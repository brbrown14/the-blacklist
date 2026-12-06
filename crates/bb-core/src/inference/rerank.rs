//! HTTP client for the CPU `rerank` server (bge-reranker-v2-m3 through
//! llama.cpp, `/v1/rerank`).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use super::{ModelHttp, Reranker};
use crate::config::ModelServerConfig;
use crate::error::{Error, Result};

const SERVICE: &str = "rerank";

#[derive(Serialize)]
struct RerankRequest<'a> {
    model: &'a str,
    query: &'a str,
    documents: &'a [String],
}

#[derive(Deserialize)]
struct RerankResponse {
    results: Vec<RerankItem>,
}

#[derive(Deserialize)]
struct RerankItem {
    index: usize,
    relevance_score: f32,
}

/// bge-reranker-v2-m3 over HTTP.
#[derive(Debug, Clone)]
pub struct HttpReranker {
    http: ModelHttp,
    base_url: String,
    model: String,
    batch: usize,
}

impl HttpReranker {
    /// A client for the server described by `[inference.rerank]`.
    #[must_use]
    pub fn new(http: ModelHttp, cfg: &ModelServerConfig) -> Self {
        Self {
            http,
            base_url: cfg.base_url.clone(),
            model: cfg.model.clone(),
            batch: cfg.batch.max(1),
        }
    }

    /// Whether the server answers `/health`.
    pub async fn healthy(&self) -> bool {
        self.http.healthy(&self.base_url).await
    }
}

#[async_trait]
impl Reranker for HttpReranker {
    fn model(&self) -> &str {
        &self.model
    }

    async fn rerank(&self, query: &str, documents: &[String]) -> Result<Vec<f32>> {
        let mut scores = vec![f32::NEG_INFINITY; documents.len()];
        for (g, group) in documents.chunks(self.batch).enumerate() {
            let req = RerankRequest {
                model: &self.model,
                query,
                documents: group,
            };
            let resp: RerankResponse = self
                .http
                .post_json(SERVICE, &self.base_url, "/v1/rerank", &req)
                .await?;
            if resp.results.len() != group.len() {
                return Err(Error::upstream(
                    SERVICE,
                    format!(
                        "asked for {} scores, got {}",
                        group.len(),
                        resp.results.len()
                    ),
                ));
            }
            for item in resp.results {
                let slot = scores.get_mut(g * self.batch + item.index).ok_or_else(|| {
                    Error::upstream(SERVICE, format!("result index {} out of range", item.index))
                })?;
                *slot = item.relevance_score;
            }
        }
        Ok(scores)
    }
}
