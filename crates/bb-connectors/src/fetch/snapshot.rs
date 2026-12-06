//! Snapshot storage (`snapshot-storage.md`).
//!
//! | Key | Content |
//! |---|---|
//! | `sha256/<h[0:2]>/<h[2:4]>/<h>.zst` | Raw body, zstd level 9. `h` is the hex SHA-256 of the uncompressed body. |
//! | `meta/<doc_id>.json` | Sidecar: request, redirect chain, selected headers, access basis. |
//!
//! Content-addressed (the same body is stored once), verifiable (every reader
//! compares the hash) and immutable.

use std::collections::BTreeMap;
use std::io::Read;

use bb_core::enums::AccessBasis;
use bb_core::ids::{DocId, EntityId};
use bb_core::jobs::FetchRef;
use bb_core::objects::{snapshot_key, BlobStore};
use bb_core::{Error, Result};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::connector::RequestRole;

/// zstd level for snapshots.
const ZSTD_LEVEL: i32 = 9;
/// Largest body a snapshot may decompress to.
const MAX_DECOMPRESSED: u64 = 64 * 1024 * 1024;

/// SHA-256 of a body.
#[must_use]
pub fn sha256(body: &[u8]) -> [u8; 32] {
    Sha256::digest(body).into()
}

/// A stored snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    /// SHA-256 of the uncompressed body (`source_doc.content_hash`).
    pub hash: Vec<u8>,
    /// Object key (`source_doc.snapshot_key`).
    pub key: String,
    /// Compressed size (`source_doc.snapshot_bytes`).
    pub compressed_bytes: i64,
    /// Whether this call wrote the object (`false` = it already existed).
    pub newly_written: bool,
}

/// Compresses a body with the snapshot settings.
pub fn compress(body: &[u8]) -> Result<Vec<u8>> {
    zstd::encode_all(body, ZSTD_LEVEL).map_err(|e| Error::Internal(format!("zstd encode: {e}")))
}

/// Decompresses a snapshot object, refusing bodies over 64 MiB.
pub fn decompress(compressed: &[u8]) -> Result<Vec<u8>> {
    let decoder =
        zstd::Decoder::new(compressed).map_err(|e| Error::Invalid(format!("zstd decode: {e}")))?;
    let mut out = Vec::new();
    decoder
        .take(MAX_DECOMPRESSED + 1)
        .read_to_end(&mut out)
        .map_err(|e| Error::Invalid(format!("zstd decode: {e}")))?;
    if out.len() as u64 > MAX_DECOMPRESSED {
        return Err(Error::Invalid(
            "snapshot decompresses to more than 64 MiB".into(),
        ));
    }
    Ok(out)
}

/// Hashes, compresses and stores a body under its content address. The
/// object is written only when the key does not exist yet.
pub async fn store(snapshots: &dyn BlobStore, body: &[u8]) -> Result<Stored> {
    let hash = sha256(body);
    let key = snapshot_key(&hex::encode(hash));
    let compressed = compress(body)?;
    let compressed_bytes = i64::try_from(compressed.len()).unwrap_or(i64::MAX);
    let newly_written = snapshots
        .put_if_absent(&key, Bytes::from(compressed))
        .await?;
    if !body.is_empty() {
        #[allow(clippy::cast_precision_loss)]
        let ratio = body.len() as f64 / compressed_bytes.max(1) as f64;
        metrics::histogram!("bb_snapshot_ratio").record(ratio);
    }
    Ok(Stored {
        hash: hash.to_vec(),
        key,
        compressed_bytes,
        newly_written,
    })
}

/// Reads a snapshot and verifies it against `expected_hash`. A mismatch is
/// an integrity failure: the document must not be used.
pub async fn load(snapshots: &dyn BlobStore, key: &str, expected_hash: &[u8]) -> Result<Bytes> {
    let compressed = snapshots.get(key).await?;
    let body = decompress(&compressed)?;
    if sha256(&body).as_slice() != expected_hash {
        metrics::counter!("bb_snapshot_integrity_failures_total").increment(1);
        return Err(Error::upstream_fatal(
            "objstore",
            format!("snapshot {key} does not match its content hash"),
        ));
    }
    Ok(Bytes::from(body))
}

/// The sidecar object of a document.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sidecar {
    /// URL that was requested.
    pub requested_url: String,
    /// URL that answered, after redirects.
    pub final_url: String,
    /// Redirect chain, first hop first.
    #[serde(default)]
    pub redirects: Vec<String>,
    /// HTTP status.
    pub status: u16,
    /// Selected response headers (lower-case names): `date`, `content-type`,
    /// `etag`, `last-modified`, `x-robots-tag`, `content-language`.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Access basis the gate granted.
    pub basis: Option<AccessBasis>,
    /// SHA-256 (hex) of the robots.txt in force, for the `robots` basis.
    #[serde(default)]
    pub robots_hash: Option<String>,
    /// The body is a rendered DOM (headless fallback).
    #[serde(default)]
    pub rendered: bool,
    /// Staff member who uploaded the body (manual uploads).
    #[serde(default)]
    pub uploaded_by: Option<String>,
    /// Bibliographic reference given with a manual upload.
    #[serde(default)]
    pub reference: Option<String>,
    /// Connector.
    pub connector: String,
    /// Role of the request within its plan.
    #[serde(default)]
    pub role: RequestRole,
    /// Connector-private page-type tag.
    #[serde(default)]
    pub tag: Option<String>,
    /// The reference the fetch job was for.
    #[serde(default)]
    pub fetch_ref: Option<FetchRef>,
    /// The entity the fetch job was for.
    #[serde(default)]
    pub entity_id: Option<EntityId>,
    /// Priority of the fetch job, inherited by the parse job's follow-ups.
    #[serde(default)]
    pub priority: Option<i16>,
}

impl Sidecar {
    /// Whether the response asked not to be archived or indexed
    /// (`X-Robots-Tag: noarchive` / `noindex`). The body is still kept as a
    /// private evidence copy; the public site never serves it.
    #[must_use]
    pub fn noarchive(&self) -> bool {
        self.headers.get("x-robots-tag").is_some_and(|v| {
            let v = v.to_ascii_lowercase();
            v.contains("noarchive") || v.contains("noindex") || v.contains("none")
        })
    }
}

/// Object key of a document's sidecar.
#[must_use]
pub fn sidecar_key(doc_id: DocId) -> String {
    format!("meta/{doc_id}.json")
}

/// Writes a sidecar.
pub async fn put_sidecar(
    snapshots: &dyn BlobStore,
    doc_id: DocId,
    sidecar: &Sidecar,
) -> Result<()> {
    let json = serde_json::to_vec(sidecar)?;
    snapshots.put(&sidecar_key(doc_id), Bytes::from(json)).await
}

/// Reads a sidecar; `None` when the object is missing or unreadable (older
/// documents, a failed write). Parsing then falls back to defaults.
pub async fn get_sidecar(snapshots: &dyn BlobStore, doc_id: DocId) -> Result<Option<Sidecar>> {
    match snapshots.get(&sidecar_key(doc_id)).await {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
        Err(Error::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bb_core::objects::ObjectStoreBlob;

    #[tokio::test]
    async fn round_trip_verifies_the_hash_and_stores_once() {
        let bucket = ObjectStoreBlob::memory();
        let body = b"<html><body>hello hello hello hello</body></html>".repeat(20);
        let first = store(&bucket, &body).await.unwrap();
        assert!(first.newly_written);
        assert_eq!(first.hash.len(), 32);
        assert!(first.key.starts_with("sha256/"));
        assert!(first.compressed_bytes < i64::try_from(body.len()).unwrap());
        let second = store(&bucket, &body).await.unwrap();
        assert!(!second.newly_written);
        assert_eq!(first.key, second.key);
        let back = load(&bucket, &first.key, &first.hash).await.unwrap();
        assert_eq!(back.as_ref(), body.as_slice());
        // A wrong expected hash is an integrity failure.
        assert!(load(&bucket, &first.key, &[0u8; 32]).await.is_err());
    }

    #[tokio::test]
    async fn sidecar_round_trip() {
        let bucket = ObjectStoreBlob::memory();
        let id = DocId::new();
        assert!(get_sidecar(&bucket, id).await.unwrap().is_none());
        let mut s = Sidecar {
            requested_url: "https://example.com/a".into(),
            status: 200,
            connector: "generic_html".into(),
            ..Sidecar::default()
        };
        s.headers.insert("x-robots-tag".into(), "noarchive".into());
        put_sidecar(&bucket, id, &s).await.unwrap();
        let back = get_sidecar(&bucket, id).await.unwrap().unwrap();
        assert_eq!(back, s);
        assert!(back.noarchive());
    }
}
