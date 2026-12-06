//! Object storage behind one small trait.
//!
//! All object access goes through [`BlobStore`], implemented over the
//! `object_store` crate (S3-compatible Garage, local filesystem, or memory;
//! G-03). One store per bucket: `snapshots`, `derived`, `exports`, `models`
//! (`docs/01-foundation-data-model/architecture.md`, "Object store layout").
//!
//! This is the only file that names `object_store`, so a version change in
//! that crate is contained here.

use std::fmt::Debug;
use std::path::Path as FsPath;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use object_store::aws::AmazonS3Builder;
use object_store::local::LocalFileSystem;
use object_store::memory::InMemory;
use object_store::path::Path;
#[allow(unused_imports)]
use object_store::ObjectStoreExt;
use object_store::{GetOptions, ObjectStore, PutMode, PutOptions, PutPayload};
use time::OffsetDateTime;
use tokio::io::AsyncWriteExt;

use crate::config::{ObjectStoreConfig, Secrets};
use crate::error::{Error, Result};

const SERVICE: &str = "objstore";

/// Metadata of one stored object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobMeta {
    /// Object key.
    pub key: String,
    /// Size in bytes.
    pub size: u64,
    /// Last modification time.
    pub last_modified: OffsetDateTime,
}

/// A bucket.
#[async_trait]
pub trait BlobStore: Send + Sync + Debug {
    /// Writes (overwrites) an object.
    async fn put(&self, key: &str, bytes: Bytes) -> Result<()>;

    /// Writes an object only when the key does not exist yet. Returns `true`
    /// when it was written. Content-addressed snapshots use this so the same
    /// body is stored once.
    async fn put_if_absent(&self, key: &str, bytes: Bytes) -> Result<bool>;

    /// Reads a whole object. `NotFound` when the key does not exist.
    async fn get(&self, key: &str) -> Result<Bytes>;

    /// Metadata, or `None` when the key does not exist.
    async fn head(&self, key: &str) -> Result<Option<BlobMeta>>;

    /// Deletes an object. Deleting a missing key is not an error.
    async fn delete(&self, key: &str) -> Result<()>;

    /// Lists up to `limit` objects under `prefix` whose key sorts after
    /// `after`, in key order where the backend provides one.
    async fn list_after(
        &self,
        prefix: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<BlobMeta>>;

    /// Streams an object to a local file (model artefacts are too large to
    /// buffer). Returns the number of bytes written.
    async fn get_to_file(&self, key: &str, dest: &FsPath) -> Result<u64>;
}

fn map_err(e: object_store::Error) -> Error {
    match e {
        object_store::Error::NotFound { path, .. } => Error::NotFound(format!("object {path}")),
        object_store::Error::AlreadyExists { path, .. } => {
            Error::Conflict(format!("object exists: {path}"))
        }
        other => Error::upstream(SERVICE, other),
    }
}

fn to_time(t: impl Into<std::time::SystemTime>) -> OffsetDateTime {
    OffsetDateTime::from(t.into())
}

/// [`BlobStore`] over any `object_store` backend.
#[derive(Debug)]
pub struct ObjectStoreBlob {
    inner: Arc<dyn ObjectStore>,
    /// Whether the backend supports conditional create (`PutMode::Create`).
    /// Garage does not implement `If-None-Match`, so S3 falls back to
    /// head-then-put, which is safe for content-addressed keys.
    conditional_create: bool,
}

impl ObjectStoreBlob {
    /// Wraps a backend.
    #[must_use]
    pub fn new(inner: Arc<dyn ObjectStore>, conditional_create: bool) -> Self {
        Self {
            inner,
            conditional_create,
        }
    }

    /// An in-memory bucket for tests and the `eval` profile.
    #[must_use]
    pub fn memory() -> Self {
        Self::new(Arc::new(InMemory::new()), true)
    }

    fn meta(m: &object_store::ObjectMeta) -> BlobMeta {
        BlobMeta {
            key: m.location.to_string(),
            size: m.size,
            last_modified: to_time(m.last_modified),
        }
    }
}

#[async_trait]
impl BlobStore for ObjectStoreBlob {
    async fn put(&self, key: &str, bytes: Bytes) -> Result<()> {
        self.inner
            .put(&Path::from(key), PutPayload::from(bytes))
            .await
            .map(|_| ())
            .map_err(map_err)
    }

    async fn put_if_absent(&self, key: &str, bytes: Bytes) -> Result<bool> {
        let path = Path::from(key);
        if self.conditional_create {
            let opts = PutOptions {
                mode: PutMode::Create,
                ..PutOptions::default()
            };
            return match self
                .inner
                .put_opts(&path, PutPayload::from(bytes), opts)
                .await
            {
                Ok(_) => Ok(true),
                Err(object_store::Error::AlreadyExists { .. }) => Ok(false),
                Err(e) => Err(map_err(e)),
            };
        }
        if self.head(key).await?.is_some() {
            return Ok(false);
        }
        self.put(key, bytes).await.map(|()| true)
    }

    async fn get(&self, key: &str) -> Result<Bytes> {
        let res = self.inner.get(&Path::from(key)).await.map_err(map_err)?;
        res.bytes().await.map_err(map_err)
    }

    async fn head(&self, key: &str) -> Result<Option<BlobMeta>> {
        match self.inner.head(&Path::from(key)).await {
            Ok(m) => Ok(Some(Self::meta(&m))),
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(e) => Err(map_err(e)),
        }
    }

    async fn delete(&self, key: &str) -> Result<()> {
        match self.inner.delete(&Path::from(key)).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(e) => Err(map_err(e)),
        }
    }

    async fn list_after(
        &self,
        prefix: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<BlobMeta>> {
        let prefix_path = (!prefix.is_empty()).then(|| Path::from(prefix));
        let mut stream = match after {
            Some(a) => self
                .inner
                .list_with_offset(prefix_path.as_ref(), &Path::from(a)),
            None => self.inner.list(prefix_path.as_ref()),
        };
        let mut out = Vec::new();
        while let Some(item) = stream.next().await {
            let m = item.map_err(map_err)?;
            out.push(Self::meta(&m));
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }

    async fn get_to_file(&self, key: &str, dest: &FsPath) -> Result<u64> {
        let res = self
            .inner
            .get_opts(&Path::from(key), GetOptions::default())
            .await
            .map_err(map_err)?;
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let tmp = dest.with_extension("part");
        let mut file = tokio::fs::File::create(&tmp).await?;
        let mut stream = res.into_stream();
        let mut written = 0u64;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(map_err)?;
            written += chunk.len() as u64;
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        drop(file);
        tokio::fs::rename(&tmp, dest).await?;
        Ok(written)
    }
}

/// The four buckets.
#[derive(Debug, Clone)]
pub struct Buckets {
    /// Content-addressed raw bodies: `sha256/<2>/<2>/<hex>.zst`.
    pub snapshots: Arc<dyn BlobStore>,
    /// Rebuildable hand-overs: `parsed/<doc_id>.json.zst`.
    pub derived: Arc<dyn BlobStore>,
    /// Eval runs and reports.
    pub exports: Arc<dyn BlobStore>,
    /// Trained model artefacts: `models/<stage>/<version>/…`.
    pub models: Arc<dyn BlobStore>,
}

impl Buckets {
    /// Four independent in-memory buckets.
    #[must_use]
    pub fn memory() -> Self {
        Self {
            snapshots: Arc::new(ObjectStoreBlob::memory()),
            derived: Arc::new(ObjectStoreBlob::memory()),
            exports: Arc::new(ObjectStoreBlob::memory()),
            models: Arc::new(ObjectStoreBlob::memory()),
        }
    }

    /// Opens the buckets named in the config. The URL scheme picks the
    /// backend: `s3://` (Garage; needs `endpoint` and the S3 keys),
    /// `file:///dir` (one sub-directory per bucket) or `memory://`.
    pub fn from_config(cfg: &ObjectStoreConfig, secrets: &Secrets) -> Result<Self> {
        let open =
            |bucket: &str| -> Result<Arc<dyn BlobStore>> { open_bucket(cfg, secrets, bucket) };
        Ok(Self {
            snapshots: open(&cfg.buckets.snapshots)?,
            derived: open(&cfg.buckets.derived)?,
            exports: open(&cfg.buckets.exports)?,
            models: open(&cfg.buckets.models)?,
        })
    }

    /// Checks that every bucket answers (start-up "HEAD bucket").
    pub async fn check(&self) -> Result<()> {
        for b in [&self.snapshots, &self.derived, &self.exports, &self.models] {
            b.list_after("", None, 1).await?;
        }
        Ok(())
    }
}

fn open_bucket(
    cfg: &ObjectStoreConfig,
    secrets: &Secrets,
    bucket: &str,
) -> Result<Arc<dyn BlobStore>> {
    let url = cfg.url.trim();
    if url.starts_with("memory://") {
        return Ok(Arc::new(ObjectStoreBlob::memory()));
    }
    if let Some(dir) = url.strip_prefix("file://") {
        let root = FsPath::new(dir).join(bucket);
        std::fs::create_dir_all(&root)
            .map_err(|e| Error::upstream_fatal(SERVICE, format!("{}: {e}", root.display())))?;
        let fs = LocalFileSystem::new_with_prefix(&root).map_err(map_err)?;
        return Ok(Arc::new(ObjectStoreBlob::new(Arc::new(fs), true)));
    }
    if url.starts_with("s3://") {
        let endpoint = cfg
            .endpoint
            .as_deref()
            .ok_or_else(|| Error::Invalid("object_store.endpoint is required for s3://".into()))?;
        let s3 = AmazonS3Builder::new()
            .with_endpoint(endpoint)
            .with_region(cfg.region.as_str())
            .with_bucket_name(bucket)
            .with_access_key_id(secrets.s3_access_key.expose())
            .with_secret_access_key(secrets.s3_secret_key.expose())
            .with_allow_http(endpoint.starts_with("http://"))
            .with_virtual_hosted_style_request(!cfg.path_style)
            .build()
            .map_err(map_err)?;
        return Ok(Arc::new(ObjectStoreBlob::new(Arc::new(s3), false)));
    }
    Err(Error::Invalid(format!(
        "object_store.url must start with s3://, file:// or memory://: {url}"
    )))
}

/// Object key of a content-addressed snapshot:
/// `sha256/<first 2 hex>/<next 2 hex>/<full hex>.zst`.
#[must_use]
pub fn snapshot_key(sha256_hex: &str) -> String {
    let a = sha256_hex.get(0..2).unwrap_or("00");
    let b = sha256_hex.get(2..4).unwrap_or("00");
    format!("sha256/{a}/{b}/{sha256_hex}.zst")
}

/// Object-key prefix of one model version: `models/<stage>/<version>/`.
#[must_use]
pub fn model_prefix(stage: &str, version: &str) -> String {
    format!("models/{stage}/{version}/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn memory_round_trip() {
        let b = ObjectStoreBlob::memory();
        assert!(b.head("a/b").await.unwrap().is_none());
        assert!(b
            .put_if_absent("a/b", Bytes::from_static(b"x"))
            .await
            .unwrap());
        assert!(!b
            .put_if_absent("a/b", Bytes::from_static(b"y"))
            .await
            .unwrap());
        assert_eq!(b.get("a/b").await.unwrap(), Bytes::from_static(b"x"));
        assert_eq!(b.list_after("a", None, 10).await.unwrap().len(), 1);
        b.delete("a/b").await.unwrap();
        b.delete("a/b").await.unwrap();
        assert!(matches!(b.get("a/b").await, Err(Error::NotFound(_))));
    }

    #[test]
    fn keys() {
        let h = "ab".repeat(32);
        assert_eq!(snapshot_key(&h), format!("sha256/ab/ab/{h}.zst"));
        assert_eq!(model_prefix("s3", "s3@1a2b"), "models/s3/s3@1a2b/");
    }
}
