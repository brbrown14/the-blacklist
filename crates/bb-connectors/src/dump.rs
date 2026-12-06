//! Dump import (`docs/02-ingestion-connectors/sources/musicbrainz.md`,
//! `discogs.md`; F-10): download with resume, checksum, a manifest
//! `source_doc`, a blocking reader thread that maps records, batched writes
//! through the record writer, and a checkpoint in the job payload after
//! every batch so that a retry resumes.
//!
//! One import runs at a time (advisory lock), since two would compete for
//! the same rows.

// DEVIATION: the docs describe a `COPY` into staging tables followed by a
// set-based merge. Staging tables are not in the schema, and the writer's
// rules (field ownership, suppression, stubs) live in Rust, so batches of
// about 2 000 records go through the writer, one transaction per batch.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use bb_core::enums::AccessBasis;
use bb_core::ids::DocId;
use bb_core::jobs::{CrawlDiscover, ErResolve, Seed};
use bb_core::{Error, Result};
use bb_db::queue::EnqueueOpts;
use bb_db::repo;
use bb_db::repo::crawl::{AdvisoryLock, DUMP_IMPORT_LOCK};
use bb_db::repo::source::NewDoc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use url::Url;

use crate::connector::{DiscoverCtx, ParsedRecords};
use crate::fetch::{canon, snapshot};
use crate::writer::{self, WriteCtx, WriteReport};
use crate::xml::{self, XmlNode};

/// Mapped records per transaction.
const BATCH_RECORDS: usize = 2000;
/// Batches the reader may run ahead of the writer.
const CHANNEL_DEPTH: usize = 2;

/// How a dump file is laid out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DumpFormat {
    /// A `.tar.xz` holding one JSON-lines member (`MusicBrainz` JSON dumps).
    TarXzJsonLines {
        /// Path of the member inside the archive, e.g. `mbdump/artist`.
        member: String,
    },
    /// A gzip-compressed XML file whose root holds record elements
    /// (Discogs).
    GzXml {
        /// Name of the record element.
        record: String,
    },
    /// Plain JSON lines (fixtures and tests).
    JsonLines,
}

/// One record as read from a dump.
#[derive(Debug, Clone, PartialEq)]
pub enum DumpRecord {
    /// A JSON line.
    Json(Value),
    /// An XML record element.
    Xml(XmlNode),
}

/// What to import.
#[derive(Debug, Clone)]
pub struct DumpSpec {
    /// Connector name.
    pub connector: &'static str,
    /// The `Seed::Dump::file` value; also the import ID handed to entity
    /// resolution.
    pub file: String,
    /// Where the file is.
    pub url: Url,
    /// Layout.
    pub format: DumpFormat,
    /// Expected SHA-256 (hex) of the downloaded file, when the source
    /// publishes one.
    pub sha256: Option<String>,
}

/// Resume state kept in the job payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// Records of the file already handled (mapped or skipped).
    #[serde(default)]
    pub records_done: u64,
    /// Manifest document of this import.
    #[serde(default)]
    pub doc_id: Option<DocId>,
}

impl Checkpoint {
    /// Reads the checkpoint of a seed; anything unreadable starts over.
    #[must_use]
    pub fn from_seed(checkpoint: Option<&Value>) -> Self {
        checkpoint
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }
}

/// Result of an import.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DumpOutcome {
    /// Records read from the file.
    pub records_read: u64,
    /// What the writer did.
    pub report: WriteReport,
}

struct Batch {
    records: Vec<ParsedRecords>,
    /// Records of the file handled once this batch is written.
    upto: u64,
}

fn file_name_for(connector: &str, file: &str) -> String {
    let safe: String = file
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{connector}-{safe}")
}

fn sha256_file(path: &Path) -> Result<String> {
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

/// Feeds JSON lines to `on_record`; returns `false` from the callback to
/// stop.
fn read_json_lines<R: Read>(
    input: R,
    on_record: &mut dyn FnMut(DumpRecord) -> Result<bool>,
) -> Result<()> {
    for line in BufReader::with_capacity(1 << 20, input).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let value: Value =
            serde_json::from_str(&line).map_err(|e| Error::invalid(format!("dump line: {e}")))?;
        if !on_record(DumpRecord::Json(value))? {
            break;
        }
    }
    Ok(())
}

// UNVERIFIED: tar 0.4 (`Archive::new`, `entries()`, `Entry::path()`, `Entry:
// Read`), xz2 0.1 (`xz2::read::XzDecoder::new`) and flate2 1
// (`flate2::read::GzDecoder::new`).
fn read_file(
    path: &Path,
    format: &DumpFormat,
    on_record: &mut dyn FnMut(DumpRecord) -> Result<bool>,
) -> Result<()> {
    let file = std::fs::File::open(path)?;
    match format {
        DumpFormat::JsonLines => read_json_lines(file, on_record),
        DumpFormat::TarXzJsonLines { member } => {
            let mut archive = tar::Archive::new(xz2::read::XzDecoder::new(BufReader::new(file)));
            for entry in archive.entries()? {
                let entry = entry?;
                let is_member = entry.path()?.to_string_lossy() == member.as_str();
                if is_member {
                    return read_json_lines(entry, on_record);
                }
            }
            Err(Error::invalid(format!("archive has no member {member}")))
        }
        DumpFormat::GzXml { record } => {
            let reader = BufReader::with_capacity(
                1 << 20,
                flate2::read::GzDecoder::new(BufReader::new(file)),
            );
            xml::read_records(reader, record, |node| on_record(DumpRecord::Xml(node))).map(|_| ())
        }
    }
}

/// The blocking reader: skips `skip` records, maps the rest and sends them
/// on in batches. Returns the number of records read.
fn reader_thread<F>(
    path: PathBuf,
    format: DumpFormat,
    skip: u64,
    mut map: F,
    tx: mpsc::Sender<Batch>,
) -> Result<u64>
where
    F: FnMut(DumpRecord) -> Option<ParsedRecords>,
{
    let mut seen: u64 = 0;
    let mut batch: Vec<ParsedRecords> = Vec::with_capacity(BATCH_RECORDS);
    let mut receiver_gone = false;
    let mut on_record = |rec: DumpRecord| -> Result<bool> {
        seen += 1;
        if seen <= skip {
            return Ok(true);
        }
        if let Some(mapped) = map(rec) {
            batch.push(mapped);
        }
        // Flush on size, and every 200 000 records read even when few
        // mapped, so that the checkpoint moves through sparse stretches.
        if batch.len() >= BATCH_RECORDS || (seen.is_multiple_of(200_000) && !batch.is_empty()) {
            let records = std::mem::take(&mut batch);
            if tx
                .blocking_send(Batch {
                    records,
                    upto: seen,
                })
                .is_err()
            {
                receiver_gone = true;
                return Ok(false);
            }
        }
        Ok(true)
    };
    read_file(&path, &format, &mut on_record)?;
    if !receiver_gone {
        let records = std::mem::take(&mut batch);
        // The last batch may be empty; it still carries the final count.
        let _ = tx.blocking_send(Batch {
            records,
            upto: seen,
        });
    }
    Ok(seen)
}

/// Imports one dump file. `map` turns a record into writer input (or `None`
/// to skip it); it runs on a blocking thread.
pub async fn import<F>(
    ctx: &DiscoverCtx,
    spec: DumpSpec,
    checkpoint: Checkpoint,
    map: F,
) -> Result<DumpOutcome>
where
    F: FnMut(DumpRecord) -> Option<ParsedRecords> + Send + 'static,
{
    let pool = &ctx.ingest.env.pool;
    let Some(lock) = AdvisoryLock::try_acquire(pool, DUMP_IMPORT_LOCK).await? else {
        return Err(Error::rate_limited(
            "another dump import is running",
            Some(1800),
        ));
    };
    let result = import_locked(ctx, spec, checkpoint, map).await;
    if let Err(e) = lock.release().await {
        tracing::warn!(error = %e, "could not release the dump import lock");
    }
    result
}

async fn import_locked<F>(
    ctx: &DiscoverCtx,
    spec: DumpSpec,
    mut checkpoint: Checkpoint,
    map: F,
) -> Result<DumpOutcome>
where
    F: FnMut(DumpRecord) -> Option<ParsedRecords> + Send + 'static,
{
    let env = &ctx.ingest.env;
    let path = Path::new(&env.cfg.worker.tmp_dir).join(file_name_for(spec.connector, &spec.file));
    let bytes = ctx
        .ingest
        .fetcher
        .download(spec.connector, &spec.url, &path)
        .await?;
    tracing::info!(connector = spec.connector, file = %spec.file, bytes, "dump downloaded");

    let hash_path = path.clone();
    let actual = tokio::task::spawn_blocking(move || sha256_file(&hash_path))
        .await
        .map_err(|e| Error::internal(format!("checksum task: {e}")))??;
    if let Some(expected) = &spec.sha256 {
        if !expected.eq_ignore_ascii_case(&actual) {
            let _ = tokio::fs::remove_file(&path).await;
            return Err(Error::upstream(
                spec.connector,
                format!("checksum mismatch for {}", spec.file),
            ));
        }
    }

    // Manifest document: what was imported, from where, with which hash.
    let doc_id = if let Some(id) = checkpoint.doc_id {
        id
    } else {
        let manifest = serde_json::json!({ "file": spec.file, "url": spec.url.as_str(), "bytes": bytes, "sha256": actual });
        let body = serde_json::to_vec(&manifest)?;
        let stored = snapshot::store(env.buckets.snapshots.as_ref(), &body).await?;
        let canonical = canon::canonicalize(spec.url.as_str())?;
        let domain = canon::registrable_domain(&canonical);
        let new = NewDoc {
            id: DocId::new(),
            url: spec.url.as_str().to_owned(),
            url_canonical: canonical.as_str().to_owned(),
            domain: domain.clone(),
            connector: spec.connector.to_owned(),
            fetched_at: env.clock.now(),
            http_status: 200,
            content_type: Some("application/json".to_owned()),
            content_hash: stored.hash,
            snapshot_key: stored.key,
            snapshot_bytes: stored.compressed_bytes,
            etag: None,
            last_modified: None,
            robots_ok: false,
            access_basis: AccessBasis::DumpLicence,
            uploaded_by: None,
            title: Some(format!("{} dump {}", spec.connector, spec.file)),
            published_at: None,
        };
        let mut tx = bb_db::begin(pool_of(ctx)).await?;
        let default_delay = i32::try_from(env.cfg.fetch.default_delay_ms).unwrap_or(i32::MAX);
        repo::source::ensure_domain(&mut tx, &domain, default_delay).await?;
        let id = repo::source::insert_doc(&mut tx, &new).await?.doc_id();
        // The manifest carries no text and no records of its own.
        repo::source::set_parse_status(&mut tx, id, "skipped").await?;
        bb_db::commit(tx).await?;
        id
    };
    checkpoint.doc_id = Some(doc_id);
    save_checkpoint(ctx, &spec, &checkpoint).await?;

    let (tx, mut rx) = mpsc::channel::<Batch>(CHANNEL_DEPTH);
    let reader_path = path.clone();
    let format = spec.format.clone();
    let skip = checkpoint.records_done;
    let reader =
        tokio::task::spawn_blocking(move || reader_thread(reader_path, format, skip, map, tx));

    let wctx = {
        let mut conn = bb_db::acquire(pool_of(ctx)).await?;
        WriteCtx::load(&mut conn).await?
    };
    let mut outcome = DumpOutcome::default();
    let mut stopped: Option<Error> = None;
    while let Some(batch) = rx.recv().await {
        let written = write_batch(ctx, &wctx, spec.connector, doc_id, &batch.records).await;
        match written {
            Ok(report) => outcome.report.absorb(report),
            Err(e) => {
                stopped = Some(e);
                break;
            }
        }
        checkpoint.records_done = batch.upto;
        save_checkpoint(ctx, &spec, &checkpoint).await?;
        metrics::counter!("bb_dump_records_total", "connector" => spec.connector)
            .increment(batch.records.len() as u64);
        if ctx.shutting_down() {
            stopped = Some(Error::upstream(
                "worker",
                "shutting down during a dump import; it resumes from the checkpoint",
            ));
            break;
        }
    }
    // Dropping the receiver makes the reader's next send fail, which ends it.
    drop(rx);
    let read = reader
        .await
        .map_err(|e| Error::internal(format!("dump reader: {e}")))?;
    if let Some(e) = stopped {
        return Err(e);
    }
    outcome.records_read = read?;

    let _ = tokio::fs::remove_file(&path).await;
    let mut conn = bb_db::acquire(pool_of(ctx)).await?;
    bb_db::queue::enqueue(
        &mut conn,
        &ErResolve::batch(spec.connector, spec.file.clone()),
        EnqueueOpts::default(),
    )
    .await?;
    tracing::info!(connector = spec.connector, file = %spec.file, records = outcome.records_read, entities = outcome.report.entities, "dump imported");
    Ok(outcome)
}

fn pool_of(ctx: &DiscoverCtx) -> &bb_db::PgPool {
    &ctx.ingest.env.pool
}

async fn write_batch(
    ctx: &DiscoverCtx,
    wctx: &WriteCtx,
    connector: &str,
    doc_id: DocId,
    records: &[ParsedRecords],
) -> Result<WriteReport> {
    let mut report = WriteReport::default();
    if records.is_empty() {
        return Ok(report);
    }
    let mut tx = bb_db::begin(pool_of(ctx)).await?;
    for recs in records {
        let written =
            writer::write_records(&mut tx, wctx, connector, Some(doc_id), None, recs).await?;
        report.absorb(written.report);
    }
    bb_db::commit(tx).await?;
    Ok(report)
}

/// Writes the checkpoint into the running job's payload.
async fn save_checkpoint(
    ctx: &DiscoverCtx,
    spec: &DumpSpec,
    checkpoint: &Checkpoint,
) -> Result<()> {
    let Some(job) = &ctx.job else {
        return Ok(());
    };
    let payload = CrawlDiscover {
        v: 1,
        connector: spec.connector.to_owned(),
        seed: Seed::Dump {
            file: spec.file.clone(),
            checkpoint: Some(serde_json::to_value(checkpoint)?),
        },
    };
    let mut conn = bb_db::acquire(pool_of(ctx)).await?;
    repo::crawl::set_job_payload(&mut conn, job.job_id, &serde_json::to_value(&payload)?).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_round_trip() {
        let cp = Checkpoint {
            records_done: 42,
            doc_id: Some(DocId::new()),
        };
        let v = serde_json::to_value(&cp).unwrap();
        assert_eq!(Checkpoint::from_seed(Some(&v)), cp);
        assert_eq!(
            Checkpoint::from_seed(Some(&serde_json::json!("junk"))),
            Checkpoint::default()
        );
        assert_eq!(Checkpoint::from_seed(None), Checkpoint::default());
    }

    #[test]
    fn json_lines_and_skip() {
        let dir = std::env::temp_dir().join(format!("bb-dump-test-{}", DocId::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lines.json");
        std::fs::write(&path, "{\"n\":1}\n\n{\"n\":2}\n{\"n\":3}\n").unwrap();
        let (tx, mut rx) = mpsc::channel::<Batch>(8);
        let map = |rec: DumpRecord| match rec {
            DumpRecord::Json(_) => Some(ParsedRecords::default()),
            DumpRecord::Xml(_) => None,
        };
        let read = reader_thread_for_test(path, 1, map, tx);
        assert_eq!(read, 3);
        let batch = rx.try_recv().unwrap();
        assert_eq!(batch.records.len(), 2);
        assert_eq!(batch.upto, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn reader_thread_for_test<F>(path: PathBuf, skip: u64, map: F, tx: mpsc::Sender<Batch>) -> u64
    where
        F: FnMut(DumpRecord) -> Option<ParsedRecords> + Send + 'static,
    {
        // `blocking_send` must not run on a runtime thread; a plain thread
        // is what the import uses too.
        std::thread::spawn(move || {
            reader_thread(path, DumpFormat::JsonLines, skip, map, tx).unwrap()
        })
        .join()
        .unwrap()
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(
            file_name_for("musicbrainz", "artist.tar.xz"),
            "musicbrainz-artist.tar.xz"
        );
        assert_eq!(file_name_for("discogs", "../x y"), "discogs-.._x_y");
    }
}
