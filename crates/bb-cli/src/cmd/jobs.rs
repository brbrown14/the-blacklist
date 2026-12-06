//! `bb-cli jobs …`: inspect and steer the queue.

use anyhow::Context as _;
use bb_core::enums::JobStatus;
use bb_core::ids::JobId;
use bb_core::jobs::queue as queues;
use bb_db::queue::{self, Job};
use bb_db::repo::audit;
use clap::Subcommand;
use serde_json::json;

use super::{parse_ts, print_json, Ctx};

/// `jobs` sub-commands.
#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Ready / scheduled / running / dead counts per queue, and pauses.
    Stats,
    /// List jobs in one status.
    List {
        /// `ready`, `running`, `done` or `dead`.
        #[arg(long, default_value = "ready")]
        status: String,
        /// Only this kind.
        #[arg(long)]
        kind: Option<String>,
        /// Most rows to print.
        #[arg(long, default_value_t = 50)]
        limit: i64,
    },
    /// List dead jobs (short for `list --status dead`).
    Dead {
        /// Only this kind.
        #[arg(long)]
        kind: Option<String>,
        /// Most rows to print.
        #[arg(long, default_value_t = 50)]
        limit: i64,
    },
    /// Show one job with its payload.
    Show {
        /// Job ID.
        id: uuid::Uuid,
    },
    /// Put dead jobs back to `ready`: one by ID, or every dead job of a kind.
    Retry {
        /// Job ID.
        id: Option<uuid::Uuid>,
        /// Every dead job of this kind.
        #[arg(long, conflicts_with = "id")]
        kind: Option<String>,
        /// With `--kind`: only jobs that died at or after this time.
        #[arg(long, requires = "kind")]
        since: Option<String>,
    },
    /// Cancel a ready or running job (it becomes `dead` with the reason).
    Cancel {
        /// Job ID.
        id: uuid::Uuid,
        /// Why.
        #[arg(long, default_value = "cancelled by operator")]
        reason: String,
    },
    /// Delete dead jobs of a kind.
    Purge {
        /// Kind.
        #[arg(long)]
        kind: String,
        /// Only jobs whose last error matches this SQL `LIKE` pattern.
        #[arg(long)]
        error_like: Option<String>,
    },
    /// Stop consumers leasing from one or more queues (running jobs finish).
    Pause {
        /// Queue name; may be repeated.
        #[arg(long, required = true)]
        queue: Vec<String>,
        /// Why (shown by `jobs stats`).
        #[arg(long, default_value = "operator")]
        reason: String,
    },
    /// Lift a pause.
    Resume {
        /// Queue name; may be repeated.
        #[arg(long, required = true)]
        queue: Vec<String>,
    },
}

fn job_json(j: &Job, with_payload: bool) -> serde_json::Value {
    let mut v = json!({
        "id": j.id, "queue": j.queue, "kind": j.kind, "status": j.status, "priority": j.priority,
        "attempts": j.attempts, "max_attempts": j.max_attempts,
        "run_at": bb_core::time::rfc3339(j.run_at),
        "created_at": bb_core::time::rfc3339(j.created_at),
        "finished_at": j.finished_at.map(bb_core::time::rfc3339),
        "locked_by": j.locked_by, "last_error": j.last_error, "dedup_key": j.dedup_key,
    });
    if with_payload {
        v["payload"] = j.payload.clone();
    }
    v
}

fn print_jobs(jobs: &[Job], ctx: &Ctx) -> anyhow::Result<()> {
    if ctx.json {
        return print_json(&jobs.iter().map(|j| job_json(j, true)).collect::<Vec<_>>());
    }
    println!(
        "{:<36}  {:<28} {:>3} {:>5}  {:<20}  error",
        "id", "kind", "pri", "try", "run_at"
    );
    for j in jobs {
        let err: String = j
            .last_error
            .as_deref()
            .unwrap_or("")
            .chars()
            .take(80)
            .collect();
        println!(
            "{:<36}  {:<28} {:>3} {:>2}/{:<2}  {:<20}  {}",
            j.id,
            j.kind,
            j.priority,
            j.attempts,
            j.max_attempts,
            bb_core::time::rfc3339(j.run_at),
            err.replace('\n', " ")
        );
    }
    println!("{} job(s)", jobs.len());
    Ok(())
}

fn check_queue(name: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        queues::ALL.contains(&name),
        "unknown queue {name}; one of {}",
        queues::ALL.join(", ")
    );
    Ok(())
}

/// Runs a `jobs` command.
#[allow(clippy::too_many_lines)]
pub async fn run(cmd: Cmd, ctx: &Ctx) -> anyhow::Result<()> {
    let env = ctx.env().await?;
    let mut conn = bb_db::acquire(&env.pool).await?;
    let actor = audit::actor::system("cli");
    match cmd {
        Cmd::Stats => {
            let stats = queue::stats(&mut conn).await?;
            let mut rows = Vec::new();
            for q in queues::ALL {
                let s = stats.iter().find(|s| s.queue == *q);
                let paused = queue::paused_reason(&mut conn, q).await?;
                rows.push(json!({
                    "queue": q,
                    "ready": s.map_or(0, |s| s.ready),
                    "scheduled": s.map_or(0, |s| s.scheduled),
                    "running": s.map_or(0, |s| s.running),
                    "dead": s.map_or(0, |s| s.dead),
                    "oldest_ready_secs": s.map_or(0.0, |s| s.oldest_ready_secs),
                    "paused": paused,
                }));
            }
            if ctx.json {
                print_json(&rows)?;
            } else {
                println!(
                    "{:<9} {:>8} {:>10} {:>8} {:>6} {:>12}  paused",
                    "queue", "ready", "scheduled", "running", "dead", "oldest (s)"
                );
                for r in &rows {
                    println!(
                        "{:<9} {:>8} {:>10} {:>8} {:>6} {:>12.0}  {}",
                        r["queue"].as_str().unwrap_or(""),
                        r["ready"],
                        r["scheduled"],
                        r["running"],
                        r["dead"],
                        r["oldest_ready_secs"].as_f64().unwrap_or(0.0),
                        r["paused"].as_str().unwrap_or("-")
                    );
                }
            }
        }
        Cmd::List {
            status,
            kind,
            limit,
        } => {
            let status: JobStatus = status.parse().context("--status")?;
            let jobs = queue::list_by_status(&mut conn, status, kind.as_deref(), limit).await?;
            print_jobs(&jobs, ctx)?;
        }
        Cmd::Dead { kind, limit } => {
            let jobs =
                queue::list_by_status(&mut conn, JobStatus::Dead, kind.as_deref(), limit).await?;
            print_jobs(&jobs, ctx)?;
        }
        Cmd::Show { id } => {
            let job = queue::get(&mut conn, JobId(id))
                .await?
                .with_context(|| format!("no job {id}"))?;
            print_json(&job_json(&job, true))?;
        }
        Cmd::Retry { id, kind, since } => {
            let mut retried = 0u64;
            match (id, kind) {
                (Some(id), _) => {
                    anyhow::ensure!(
                        queue::retry_dead(&mut conn, JobId(id)).await?,
                        "job {id} is not dead (or does not exist)"
                    );
                    retried = 1;
                }
                (None, Some(kind)) => {
                    let since = since.as_deref().map(parse_ts).transpose()?;
                    // Retried jobs leave the dead list, so each pass sees new rows.
                    loop {
                        let dead =
                            queue::list_by_status(&mut conn, JobStatus::Dead, Some(&kind), 500)
                                .await?;
                        let mut progressed = false;
                        for j in &dead {
                            if since.is_some_and(|s| j.finished_at.is_none_or(|f| f < s)) {
                                continue;
                            }
                            if queue::retry_dead(&mut conn, JobId(j.id)).await? {
                                retried += 1;
                                progressed = true;
                            }
                        }
                        if !progressed || dead.len() < 500 {
                            break;
                        }
                    }
                    audit::append(
                        &mut conn,
                        &audit::AuditEntry::new(actor, "jobs.retry")
                            .target("job_kind", &kind)
                            .payload(json!({ "retried": retried })),
                    )
                    .await?;
                }
                (None, None) => anyhow::bail!("give a job ID or --kind"),
            }
            println!("{retried} job(s) set back to ready");
        }
        Cmd::Cancel { id, reason } => {
            anyhow::ensure!(
                queue::cancel(&mut conn, JobId(id), &reason).await?,
                "job {id} is not ready or running"
            );
            audit::append(
                &mut conn,
                &audit::AuditEntry::new(actor, "jobs.cancel")
                    .target("job", id)
                    .payload(json!({ "reason": reason })),
            )
            .await?;
            println!("job {id} cancelled");
        }
        Cmd::Purge { kind, error_like } => {
            let n = queue::purge_dead(&mut conn, &kind, error_like.as_deref()).await?;
            audit::append(
                &mut conn,
                &audit::AuditEntry::new(actor, "jobs.purge")
                    .target("job_kind", &kind)
                    .payload(json!({ "deleted": n, "error_like": error_like })),
            )
            .await?;
            println!("{n} dead job(s) deleted");
        }
        Cmd::Pause {
            queue: names,
            reason,
        } => {
            for q in &names {
                check_queue(q)?;
                queue::pause(&mut conn, q, &reason).await?;
                audit::append(
                    &mut conn,
                    &audit::AuditEntry::new(actor.clone(), "queue.pause")
                        .target("queue", q)
                        .payload(json!({ "reason": reason })),
                )
                .await?;
                println!("queue {q} paused ({reason})");
            }
        }
        Cmd::Resume { queue: names } => {
            for q in &names {
                check_queue(q)?;
                if queue::resume(&mut conn, q, None).await? {
                    audit::append(
                        &mut conn,
                        &audit::AuditEntry::new(actor.clone(), "queue.resume").target("queue", q),
                    )
                    .await?;
                    println!("queue {q} resumed");
                } else {
                    println!("queue {q} was not paused");
                }
            }
        }
    }
    Ok(())
}
