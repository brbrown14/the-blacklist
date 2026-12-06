//! Replay mode: recorded fixtures instead of the network
//! (`fetch-layer.md`, "Replay mode").
//!
//! Fixtures live in `<replay_dir>/<connector>/<sha256 of "GET <url>">.meta.json`
//! and `….body`. A request with no fixture fails as a non-retryable upstream
//! error; nothing reaches the network. `bb-cli crawl record` writes fixtures
//! from one real, gated fetch.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use bb_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Directory name for robots.txt fixtures, which belong to no connector.
pub const ROBOTS_DIR: &str = "_robots";

/// The `.meta.json` half of a fixture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixtureMeta {
    /// The requested URL (canonical, without credentials).
    pub url: String,
    /// HTTP status to replay.
    pub status: u16,
    /// Response headers to replay (lower-case names).
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

/// File stem of the fixture for a request.
#[must_use]
pub fn fixture_stem(method: &str, url: &str) -> String {
    let mut h = Sha256::new();
    h.update(method.as_bytes());
    h.update(b" ");
    h.update(url.as_bytes());
    hex::encode(h.finalize())
}

/// A directory of fixtures.
#[derive(Debug, Clone)]
pub struct ReplayStore {
    dir: PathBuf,
}

impl ReplayStore {
    /// A store rooted at `dir` (`[fetch] replay_dir`).
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn paths(&self, connector: &str, url: &str) -> (PathBuf, PathBuf) {
        let stem = fixture_stem("GET", url);
        let base = self.dir.join(connector);
        (
            base.join(format!("{stem}.meta.json")),
            base.join(format!("{stem}.body")),
        )
    }

    /// Loads the fixture for a request, or `None` when there is none.
    pub async fn load(&self, connector: &str, url: &str) -> Result<Option<(FixtureMeta, Vec<u8>)>> {
        let (meta_path, body_path) = self.paths(connector, url);
        let meta_bytes = match tokio::fs::read(&meta_path).await {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(Error::upstream_fatal(
                    "replay",
                    format!("{}: {e}", meta_path.display()),
                ))
            }
        };
        let meta: FixtureMeta = serde_json::from_slice(&meta_bytes)
            .map_err(|e| Error::Invalid(format!("fixture {}: {e}", meta_path.display())))?;
        let body = match tokio::fs::read(&body_path).await {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                return Err(Error::upstream_fatal(
                    "replay",
                    format!("{}: {e}", body_path.display()),
                ))
            }
        };
        Ok(Some((meta, body)))
    }

    /// Writes a fixture and returns the path of its meta file.
    pub async fn save(&self, connector: &str, meta: &FixtureMeta, body: &[u8]) -> Result<PathBuf> {
        let (meta_path, body_path) = self.paths(connector, &meta.url);
        if let Some(parent) = meta_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut json = serde_json::to_vec_pretty(meta)?;
        json.push(b'\n');
        tokio::fs::write(&meta_path, json).await?;
        tokio::fs::write(&body_path, body).await?;
        Ok(meta_path)
    }

    /// The root directory.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems_are_stable_and_distinct() {
        let a = fixture_stem("GET", "https://example.com/a");
        let b = fixture_stem("GET", "https://example.com/b");
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert_eq!(a, fixture_stem("GET", "https://example.com/a"));
    }

    #[tokio::test]
    async fn save_then_load() {
        let dir = std::env::temp_dir().join(format!("bb-replay-{}", uuid::Uuid::now_v7()));
        let store = ReplayStore::new(&dir);
        assert!(store
            .load("generic_html", "https://example.com/a")
            .await
            .unwrap()
            .is_none());
        let meta = FixtureMeta {
            url: "https://example.com/a".into(),
            status: 200,
            headers: BTreeMap::from([("content-type".to_owned(), "text/html".to_owned())]),
        };
        store
            .save("generic_html", &meta, b"<html></html>")
            .await
            .unwrap();
        let (got, body) = store
            .load("generic_html", "https://example.com/a")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got, meta);
        assert_eq!(body, b"<html></html>");
        std::fs::remove_dir_all(&dir).ok();
    }
}
