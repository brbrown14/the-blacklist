//! `bb-cli audit …`: the append-only audit chain
//! (`docs/05-review-moderation/audit-log.md`).

use std::io::{BufRead as _, Write as _};
use std::path::PathBuf;

use anyhow::Context as _;
use bb_core::jobs::{kind, priority, queue as queues};
use bb_db::repo::audit;
use clap::Subcommand;
use serde_json::{json, Value};

use super::{parse_ts, print_json, Ctx};

/// `audit` sub-commands.
#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Recompute the hash chain. Exits non-zero when it is broken.
    Verify {
        /// Start after this row (its hash is trusted). Default: the genesis.
        #[arg(long, default_value_t = 0)]
        from_id: i64,
        /// A JSONL file of exported heads (`{"id":…,"hash":"…"}` per line,
        /// e.g. collected from the hourly journal); each must still match.
        #[arg(long)]
        anchors: Option<PathBuf>,
        /// Print the first broken row.
        #[arg(long)]
        verbose: bool,
    },
    /// Print audit rows in a time range as JSONL.
    Export {
        /// Start (RFC 3339 or YYYY-MM-DD), inclusive.
        #[arg(long)]
        from: String,
        /// End, exclusive. Default: now.
        #[arg(long)]
        to: Option<String>,
    },
    /// Print the chain head `(id, hash)`.
    Head,
    /// Append an operator note to the audit log.
    Note {
        /// The note.
        text: String,
    },
    /// Re-slice every claim's quote from its chunk and report mismatches
    /// (the same check as the nightly `maint.quote_audit`).
    Quotes {
        /// Queue it for the worker instead of running it here.
        #[arg(long)]
        enqueue: bool,
    },
}

/// Runs an `audit` command.
pub async fn run(cmd: Cmd, ctx: &Ctx) -> anyhow::Result<()> {
    let env = ctx.env().await?;
    let mut conn = bb_db::acquire(&env.pool).await?;
    match cmd {
        Cmd::Verify {
            from_id,
            anchors,
            verbose,
        } => {
            let report = audit::verify(&mut conn, from_id, u64::MAX).await?;
            let mut bad_anchors = Vec::new();
            if let Some(path) = anchors {
                let file =
                    std::fs::File::open(&path).with_context(|| path.display().to_string())?;
                for line in std::io::BufReader::new(file).lines() {
                    let line = line?;
                    if line.trim().is_empty() {
                        continue;
                    }
                    let v: Value = serde_json::from_str(&line)
                        .with_context(|| format!("anchor line: {line}"))?;
                    // Accept both a bare head and a journal `_audit_head` line.
                    let head = v.get("row").unwrap_or(&v);
                    let id = head.get("id").and_then(Value::as_i64).unwrap_or(0);
                    let hash = head.get("hash").and_then(Value::as_str).unwrap_or("");
                    if id <= 0 {
                        continue;
                    }
                    let row = audit::page(&mut conn, id - 1, 1).await?;
                    let ok = row
                        .first()
                        .is_some_and(|r| r.id == id && hex(&r.hash) == hash);
                    if !ok {
                        bad_anchors.push(id);
                    }
                }
            }
            let ok = report.ok() && bad_anchors.is_empty();
            if ctx.json {
                print_json(
                    &json!({ "ok": ok, "rows": report.rows, "last_id": report.last_id,
                    "first_bad_id": report.first_bad_id, "bad_anchors": bad_anchors }),
                )?;
            } else {
                println!("rows checked: {}, last id: {}", report.rows, report.last_id);
                if let Some(bad) = report.first_bad_id {
                    println!("CHAIN BROKEN at id {bad}");
                    if verbose {
                        if let Some(row) = audit::page(&mut conn, bad - 1, 1).await?.first() {
                            println!("{}", serde_json::to_string_pretty(row)?);
                        }
                    }
                }
                if !bad_anchors.is_empty() {
                    println!("exported heads that no longer match: {bad_anchors:?}");
                }
                if ok {
                    println!("audit chain OK");
                }
            }
            anyhow::ensure!(
                ok,
                "audit chain verification failed (runbook: 'audit chain mismatch')"
            );
        }
        Cmd::Export { from, to } => {
            let from = parse_ts(&from)?;
            let to = to
                .as_deref()
                .map(parse_ts)
                .transpose()?
                .unwrap_or_else(time::OffsetDateTime::now_utc);
            let stdout = std::io::stdout();
            let mut out = stdout.lock();
            let mut after = 0i64;
            loop {
                let rows = audit::in_range(&mut conn, from, to, after, 1000).await?;
                let Some(last) = rows.last() else { break };
                after = last.id;
                for row in &rows {
                    writeln!(out, "{}", serde_json::to_string(row)?)?;
                }
                if rows.len() < 1000 {
                    break;
                }
            }
        }
        Cmd::Head => {
            let head = audit::head(&mut conn).await?;
            let v = match head {
                Some((id, hash)) => json!({ "id": id, "hash": hex(&hash) }),
                None => json!({ "id": 0, "hash": hex(&audit::GENESIS) }),
            };
            println!("{v}");
        }
        Cmd::Note { text } => {
            anyhow::ensure!(!text.trim().is_empty(), "the note is empty");
            let id = audit::append(
                &mut conn,
                &audit::AuditEntry::new(audit::actor::system("cli"), "ops.note")
                    .payload(json!({ "note": text })),
            )
            .await?;
            println!("audit row {id} written");
        }
        Cmd::Quotes { enqueue } => {
            if enqueue {
                let id = bb_db::queue::enqueue_singleton(
                    &mut conn,
                    queues::MAINT,
                    kind::MAINT_QUOTE_AUDIT,
                    json!({ "v": 1 }),
                    priority::STAFF,
                )
                .await?;
                match id {
                    Some(id) => println!("maint.quote_audit queued as job {id}"),
                    None => println!("maint.quote_audit is already queued or running"),
                }
            } else {
                drop(conn);
                return print_json(&bb_analysis::run::audit_quotes(&env).await?);
            }
        }
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}
