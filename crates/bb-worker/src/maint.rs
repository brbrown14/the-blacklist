//! The worker's own housekeeping jobs: `maint.queue_vacuum`,
//! `maint.session_gc`, `maint.site_stats`, `maint.audit_verify`,
//! `maint.disk_guard` and `maint.journal_export`.

use std::path::Path;

use async_trait::async_trait;
use bb_core::jobs::{kind, queue, JobOutcome, MaintPayload};
use bb_core::time::rfc3339;
use bb_core::Error;
use bb_db::queue::{run_to_outcome, HandlerRegistry, JobCtx, JobHandler};
use bb_db::repo::{audit, settings};
use bb_db::Env;
use bytes::Bytes;
use serde_json::{json, Value};
use time::OffsetDateTime;

const STATE_AUDIT_VERIFIED: &str = "audit.last_verified_id";
const STATE_JOURNAL_AT: &str = "journal.last_export_at";
const STATE_JOURNAL_HEAD: &str = "journal.last_head";
/// Days a closed dispute keeps its contact address.
const DISPUTE_CONTACT_DAYS: i32 = 90;
const DISK_PAUSE_REASON: &str = "disk_guard";
/// Pause `fetch` at this share of a volume.
const DISK_HIGH: f64 = 0.90;
/// Resume once back under this share.
const DISK_LOW: f64 = 0.85;

/// Registers the handlers.
pub fn register(reg: &mut HandlerRegistry, env: &Env) {
    reg.register(kind::MAINT_QUEUE_VACUUM, QueueVacuum(env.clone()));
    reg.register(kind::MAINT_SESSION_GC, SessionGc);
    reg.register(kind::MAINT_SITE_STATS, SiteStats);
    reg.register(kind::MAINT_AUDIT_VERIFY, AuditVerify);
    reg.register(kind::MAINT_DISK_GUARD, DiskGuard(env.clone()));
    reg.register(kind::MAINT_JOURNAL_EXPORT, JournalExport(env.clone()));
}

// ---------------------------------------------------------------------------

/// Deletes old `done` rows (the sweeper does the same on every pass; this is
/// the explicit, logged run).
struct QueueVacuum(Env);

#[async_trait]
impl JobHandler for QueueVacuum {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, _payload: MaintPayload) -> JobOutcome {
        run_to_outcome(async {
            let mut conn = bb_db::acquire(&ctx.pool).await?;
            let report =
                bb_db::queue::sweep(&mut conn, self.0.cfg.queue.done_retention_days).await?;
            tracing::info!(
                vacuumed = report.vacuumed,
                requeued = report.requeued,
                dead = report.dead,
                "queue vacuumed"
            );
            Ok(())
        })
        .await
    }
}

/// Deletes expired staff sessions and over-age dispute contact addresses.
struct SessionGc;

#[async_trait]
impl JobHandler for SessionGc {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, _payload: MaintPayload) -> JobOutcome {
        run_to_outcome(async {
            let mut conn = bb_db::acquire(&ctx.pool).await?;
            let n = settings::delete_expired_sessions(&mut conn).await?;
            if n > 0 {
                tracing::info!(deleted = n, "expired sessions removed");
            }
            // Same hourly pass: contact addresses of disputes closed more
            // than 90 days ago are deleted (privacy policy retention).
            let purged = bb_db::repo::dispute::purge_contacts(
                &mut conn,
                ctx.clock.now(),
                DISPUTE_CONTACT_DAYS,
            )
            .await?;
            for id in &purged {
                audit::append(
                    &mut conn,
                    &audit::AuditEntry::new(
                        audit::actor::system("retention"),
                        "dispute.contact_purged",
                    )
                    .target("dispute", id),
                )
                .await?;
            }
            Ok(())
        })
        .await
    }
}

/// Recomputes the `site_stats` row behind `GET /api/v1/stats`.
struct SiteStats;

#[async_trait]
impl JobHandler for SiteStats {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, _payload: MaintPayload) -> JobOutcome {
        run_to_outcome(async {
            let mut conn = bb_db::acquire(&ctx.pool).await?;
            settings::refresh_site_stats(&mut conn).await?;
            Ok(())
        })
        .await
    }
}

// ---------------------------------------------------------------------------

/// Recomputes the audit hash chain: incrementally from the last verified
/// row, in full on Sundays or with `{"full": true}`. Also checks that the
/// last exported chain head is still what the table says.
struct AuditVerify;

#[async_trait]
impl JobHandler for AuditVerify {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, payload: MaintPayload) -> JobOutcome {
        run_to_outcome(async {
            let mut conn = bb_db::acquire(&ctx.pool).await?;
            let full = payload.args.get("full").and_then(Value::as_bool).unwrap_or(false)
                || ctx.clock.now().weekday() == time::Weekday::Sunday;
            let from = if full {
                0
            } else {
                settings::get_state(&mut conn, STATE_AUDIT_VERIFIED)
                    .await?
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0)
            };
            let report = audit::verify(&mut conn, from, u64::MAX).await?;

            // The exported head is the anchor a host-level attacker cannot
            // rewrite; the row it names must still carry that hash.
            let mut anchor_ok = true;
            if let Some(head) = settings::get_state(&mut conn, STATE_JOURNAL_HEAD).await? {
                let id = head.get("id").and_then(Value::as_i64).unwrap_or(0);
                let hash = head.get("hash").and_then(Value::as_str).unwrap_or("");
                if id > 0 {
                    let row = audit::page(&mut conn, id - 1, 1).await?;
                    anchor_ok = row.first().is_some_and(|r| r.id == id && hex_of(&r.hash) == hash);
                }
            }

            let ok = report.ok() && anchor_ok;
            metrics::gauge!("bb_audit_chain_ok").set(if ok { 1.0 } else { 0.0 });
            if ok {
                metrics::gauge!("bb_audit_last_verified_id").set(report.last_id as f64);
                settings::set_state(&mut conn, STATE_AUDIT_VERIFIED, &json!(report.last_id)).await?;
                tracing::info!(rows = report.rows, last_id = report.last_id, full, "audit chain verified");
            } else {
                tracing::error!(first_bad_id = ?report.first_bad_id, anchor_ok, full,
                    "AUDIT CHAIN BROKEN: see docs/08-ops-legal-trust/runbooks.md, 'audit chain mismatch'");
            }
            Ok(())
        })
        .await
    }
}

fn hex_of(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

// ---------------------------------------------------------------------------

/// Pauses the `fetch` queue above 90% disk usage on any volume the worker
/// can see, and resumes it below 85%.
struct DiskGuard(Env);

/// Share of the volume holding `path` that is used, from `df -P`.
fn disk_used(path: &Path) -> Option<f64> {
    let out = std::process::Command::new("df")
        .arg("-P")
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    // Filesystem 1024-blocks Used Available Capacity Mounted on
    let line = text.lines().nth(1)?;
    let cap = line.split_whitespace().find(|f| f.ends_with('%'))?;
    let pct: f64 = cap.trim_end_matches('%').parse().ok()?;
    Some(pct / 100.0)
}

#[async_trait]
impl JobHandler for DiskGuard {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, _payload: MaintPayload) -> JobOutcome {
        run_to_outcome(async {
            let cfg = &self.0.cfg;
            let mut paths = vec![cfg.worker.tmp_dir.clone(), cfg.chain.cache_dir.clone()];
            if let Some(dir) = cfg.object_store.url.strip_prefix("file://") {
                paths.push(dir.to_owned());
            }
            let measured = tokio::task::spawn_blocking(move || {
                paths
                    .into_iter()
                    .filter_map(|p| disk_used(Path::new(&p)).map(|u| (p, u)))
                    .collect::<Vec<_>>()
            })
            .await
            .map_err(|e| Error::Internal(format!("df task: {e}")))?;

            let mut conn = bb_db::acquire(&ctx.pool).await?;
            if let Ok(bytes) = settings::snapshot_bytes_total(&mut conn).await {
                metrics::gauge!("bb_snapshot_bytes_total").set(bytes as f64);
            }
            if measured.is_empty() {
                tracing::warn!("disk usage could not be measured (is `df` in the image?); fetch is not guarded");
                return Ok(());
            }
            let mut worst = 0f64;
            for (path, used) in &measured {
                metrics::gauge!("bb_disk_used_ratio", "path" => path.clone()).set(*used);
                worst = worst.max(*used);
            }
            if worst >= DISK_HIGH {
                let already = bb_db::queue::paused_reason(&mut conn, queue::FETCH).await?;
                if already.is_none() {
                    bb_db::queue::pause(&mut conn, queue::FETCH, DISK_PAUSE_REASON).await?;
                    audit::append(
                        &mut conn,
                        &audit::AuditEntry::new(audit::actor::system("disk_guard"), "queue.pause")
                            .target("queue", queue::FETCH)
                            .payload(json!({ "used": worst })),
                    )
                    .await?;
                    tracing::error!(used = worst, "disk above 90%: fetch queue paused");
                }
                metrics::gauge!("bb_fetch_paused_by_disk_guard").set(1.0);
            } else if worst < DISK_LOW {
                if bb_db::queue::resume(&mut conn, queue::FETCH, Some(DISK_PAUSE_REASON)).await? {
                    audit::append(
                        &mut conn,
                        &audit::AuditEntry::new(audit::actor::system("disk_guard"), "queue.resume")
                            .target("queue", queue::FETCH)
                            .payload(json!({ "used": worst })),
                    )
                    .await?;
                    tracing::info!(used = worst, "disk back under 85%: fetch queue resumed");
                }
                metrics::gauge!("bb_fetch_paused_by_disk_guard").set(0.0);
            }
            Ok(())
        })
        .await
    }
}

// ---------------------------------------------------------------------------

/// Writes the hourly journal of human decisions and the audit chain head to
/// the `exports` bucket (`docs/08-ops-legal-trust/backup-dr.md`). The backup
/// timer on the host carries the files off the machine.
struct JournalExport(Env);

#[async_trait]
impl JobHandler for JournalExport {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, _payload: MaintPayload) -> JobOutcome {
        run_to_outcome(async {
            let mut conn = bb_db::acquire(&ctx.pool).await?;
            let since = settings::get_state(&mut conn, STATE_JOURNAL_AT)
                .await?
                .and_then(|v| v.as_i64())
                .and_then(|s| OffsetDateTime::from_unix_timestamp(s).ok())
                .unwrap_or(OffsetDateTime::UNIX_EPOCH);
            // Wall-clock time: the rows carry database timestamps. A few
            // seconds of margin keep a transaction that is still committing
            // for the next export.
            let until = OffsetDateTime::now_utc() - time::Duration::seconds(5);
            if until <= since {
                return Ok(());
            }
            let rows = settings::journal_rows(&mut conn, since, until).await?;
            let head = audit::head(&mut conn).await?;
            let head_json = match &head {
                Some((id, hash)) => {
                    let at = audit::page(&mut conn, id - 1, 1).await?.first().map(|r| rfc3339(r.at));
                    json!({ "id": id, "hash": hex_of(hash), "at": at })
                }
                None => json!({ "id": 0, "hash": hex_of(&audit::GENESIS), "at": null }),
            };

            let mut body = Vec::with_capacity(rows.len() * 256 + 256);
            let header = json!({
                "table": "_export",
                "row": { "v": 1, "since": rfc3339(since), "until": rfc3339(until), "rows": rows.len() }
            });
            body.extend_from_slice(header.to_string().as_bytes());
            body.push(b'\n');
            for (table, row) in &rows {
                body.extend_from_slice(json!({ "table": table, "row": row }).to_string().as_bytes());
                body.push(b'\n');
            }
            body.extend_from_slice(json!({ "table": "_audit_head", "row": head_json }).to_string().as_bytes());
            body.push(b'\n');

            let compressed = tokio::task::spawn_blocking(move || zstd::encode_all(&body[..], 3))
                .await
                .map_err(|e| Error::Internal(format!("compress task: {e}")))??;
            let key = journal_key(until);
            self.0.buckets.exports.put(&key, Bytes::from(compressed)).await?;

            settings::set_state(&mut conn, STATE_JOURNAL_AT, &json!(until.unix_timestamp())).await?;
            settings::set_state(&mut conn, STATE_JOURNAL_HEAD, &head_json).await?;
            metrics::gauge!("bb_journal_last_export_timestamp").set(until.unix_timestamp() as f64);
            tracing::info!(key = %key, rows = rows.len(), "journal exported");
            Ok(())
        })
        .await
    }
}

/// `journal/<yyyy>/<mm>/<dd>/journal-<unix seconds>.jsonl.zst`
fn journal_key(until: OffsetDateTime) -> String {
    format!(
        "journal/{:04}/{:02}/{:02}/journal-{}.jsonl.zst",
        until.year(),
        u8::from(until.month()),
        until.day(),
        until.unix_timestamp()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_keys_sort_by_time() {
        let a = journal_key(OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap());
        let b = journal_key(OffsetDateTime::from_unix_timestamp(1_800_003_600).unwrap());
        assert!(a < b);
        assert!(a.starts_with("journal/2027/01/15/"));
    }

    #[test]
    fn hex() {
        assert_eq!(hex_of(&[0, 255, 16]), "00ff10");
    }
}
