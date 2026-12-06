//! `bb-cli journal …`: the hourly journal of human decisions
//! (`docs/08-ops-legal-trust/backup-dr.md`).

use std::io::Read as _;
use std::path::PathBuf;

use anyhow::Context as _;
use clap::Subcommand;
use serde_json::Value;

use super::{parse_ts, Ctx};

/// `journal` sub-commands.
#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// List journal files in the `exports` bucket.
    List,
    /// Re-apply journal files after a restore, oldest first. Reads from the
    /// `exports` bucket, or from `--dir` (files carried back from the off-box
    /// repository). Connects as `bb_owner`. Never overwrites newer rows.
    Replay {
        /// Only files exported at or after this time (the dump's timestamp).
        #[arg(long)]
        from: Option<String>,
        /// A local directory of `journal-*.jsonl.zst` files.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Parse and count only.
        #[arg(long)]
        dry_run: bool,
    },
}

fn parse(compressed: &[u8]) -> anyhow::Result<Vec<(String, Value)>> {
    let mut raw = Vec::new();
    zstd::Decoder::new(compressed)?.read_to_end(&mut raw)?;
    let mut out = Vec::new();
    for line in raw.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let v: Value = serde_json::from_slice(line)?;
        let table = v
            .get("table")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        out.push((table, v.get("row").cloned().unwrap_or(Value::Null)));
    }
    Ok(out)
}

/// Unix seconds in a `journal-<secs>.jsonl.zst` name.
fn file_time(name: &str) -> Option<i64> {
    name.rsplit('/')
        .next()?
        .strip_prefix("journal-")?
        .strip_suffix(".jsonl.zst")?
        .parse()
        .ok()
}

/// Runs a `journal` command.
pub async fn run(cmd: Cmd, ctx: &Ctx) -> anyhow::Result<()> {
    let env = ctx.env().await?;
    let list_bucket = || async {
        let mut keys = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let page = env
                .buckets
                .exports
                .list_after("journal/", after.as_deref(), 500)
                .await?;
            let Some(last) = page.last() else { break };
            after = Some(last.key.clone());
            let n = page.len();
            keys.extend(page.into_iter().map(|m| m.key));
            if n < 500 {
                break;
            }
        }
        anyhow::Ok(keys)
    };
    match cmd {
        Cmd::List => {
            for key in list_bucket().await? {
                println!("{key}");
            }
        }
        Cmd::Replay { from, dir, dry_run } => {
            let from = from
                .as_deref()
                .map(parse_ts)
                .transpose()?
                .map(time::OffsetDateTime::unix_timestamp);
            // (sort key, name, bytes)
            let mut files: Vec<(i64, String, Vec<u8>)> = Vec::new();
            if let Some(dir) = dir {
                for entry in std::fs::read_dir(&dir).with_context(|| dir.display().to_string())? {
                    let path = entry?.path();
                    let name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or_default()
                        .to_owned();
                    if let Some(t) = file_time(&name) {
                        files.push((t, name, std::fs::read(&path)?));
                    }
                }
            } else {
                for key in list_bucket().await? {
                    if let Some(t) = file_time(&key) {
                        if from.is_none_or(|f| t >= f) {
                            let bytes = env.buckets.exports.get(&key).await?;
                            files.push((t, key, bytes.to_vec()));
                        }
                    }
                }
            }
            files.retain(|(t, _, _)| from.is_none_or(|f| *t >= f));
            files.sort();
            let owner = if dry_run {
                None
            } else {
                Some(ctx.owner_pool().await?)
            };
            let (mut rows, mut applied) = (0u64, 0u64);
            for (_, name, bytes) in &files {
                let parsed = parse(bytes).with_context(|| name.clone())?;
                // Parents before children: staff, then actions, then the rest.
                let order = [
                    "staff_user",
                    "review_action",
                    "dispute",
                    "tip",
                    "claim",
                    "assessment",
                    "audit_log",
                ];
                for table in order {
                    for (_, row) in parsed.iter().filter(|(t, _)| t == table) {
                        rows += 1;
                        if let Some(pool) = &owner {
                            let mut conn = bb_db::acquire(pool).await?;
                            if bb_db::repo::settings::journal_apply(&mut conn, table, row).await? {
                                applied += 1;
                            }
                        }
                    }
                }
            }
            println!(
                "{} file(s), {rows} row(s) read, {applied} applied{}",
                files.len(),
                if dry_run { " (dry run)" } else { "" }
            );
            if !dry_run {
                println!("now run `bb-cli audit verify` and `bb-cli rescore --all`");
            }
        }
    }
    Ok(())
}
