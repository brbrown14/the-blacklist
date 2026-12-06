//! `bb-cli eval …`: the Rust side of the evaluation harness
//! (`docs/07-evaluation-gold-set/harness.md`, `eval/README.md`).
//!
//! The pipeline runs here, with the real `bb-analysis` entry points; the
//! Python package `eval/blacklist_eval` only reads the files written here.
//! Every command prints exactly one JSON object as the last line of stdout
//! (compact, one line); everything else goes to stderr.
//!
//! | Command | State |
//! |---|---|
//! | `run`, `rescore`, `export-features` | [`pipeline`] |
//! | `parity`, `churn` | [`gates`] (`churn`: scorer candidates only) |
//! | `teacher` | [`teacher`] |
//! | `import-reference`, `er`, `export-schema` | [`misc`] |
//! | `export-reference`, `freeze`, `restore` | defined, fail with `not implemented` |

mod gates;
mod misc;
mod pipeline;
mod reference;
mod setup;
mod teacher;

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use clap::{Args, Subcommand};
use serde_json::Value;

use super::Ctx;

/// `eval run` arguments.
#[derive(Debug, Args)]
pub struct RunArgs {
    /// Reference snapshot: a directory, or a name under `eval/reference/`.
    #[arg(long = "ref")]
    pub reference: PathBuf,
    /// `val`, `train`, `test`, `ci` or `all` (or a comma-separated list of
    /// the first three).
    #[arg(long)]
    pub split: String,
    /// `active` (the registry's active versions) or a `models.json` file.
    #[arg(long, default_value = "active")]
    pub models: String,
    /// `gpu-fp32` or `cpu-int8`.
    #[arg(long, default_value = "cpu-int8")]
    pub provider: String,
    /// `all`, `retrieve`, `chain` or `score`.
    #[arg(long, default_value = "all")]
    pub stages: String,
    /// Swap one stage: the `model_version.version` of a candidate
    /// (`s3@…`, `gbm@…`).
    #[arg(long)]
    pub candidate: Option<String>,
    /// Continue a run that stopped: finished bands are skipped.
    #[arg(long)]
    pub resume: Option<String>,
    /// Run ID of the baseline this run will be compared with (stamped only).
    #[arg(long)]
    pub baseline: Option<String>,
    /// The fixed clock (RFC 3339 or `YYYY-MM-DD`). Default: the snapshot
    /// manifest's `clock`, else the date in the snapshot name.
    #[arg(long, env = "BB_EVAL_CLOCK")]
    pub clock: Option<String>,
    /// Frozen-corpus ID to stamp in `run.json`.
    #[arg(long, env = "BB_EVAL_CORPUS_ID")]
    pub corpus_id: Option<String>,
}

/// `eval` sub-commands.
#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Run the pipeline on a split with pinned model versions and write a
    /// run directory.
    Run(RunArgs),
    /// INT8 vs FP32 agreement of one stage version (P4).
    Parity {
        /// Stage (`s1` … `s5`).
        #[arg(long)]
        stage: String,
        /// `model_version.version`.
        #[arg(long)]
        version: String,
        /// Also take items from the validation claims of this snapshot.
        #[arg(long = "ref")]
        reference: Option<PathBuf>,
        /// Most items compared.
        #[arg(long, default_value_t = 2000)]
        limit: usize,
    },
    /// Dry-run re-score on the connected database, read-only (P5).
    Churn {
        /// The `model_version.version` of the candidate.
        #[arg(long)]
        candidate: String,
    },
    /// Run the teacher on a fixed chunk set.
    Teacher {
        /// Set name: `eval/<set>/chunks.jsonl`.
        #[arg(long, default_value = "teacher-ci")]
        set: String,
        /// `recorded`, `record` or `live`.
        #[arg(long, default_value = "recorded")]
        mode: String,
        /// Snapshot whose claim items give the click labels of the set.
        #[arg(long = "ref")]
        reference: Option<PathBuf>,
    },
    /// Export the reference set into an immutable snapshot.
    ExportReference {
        /// Snapshot directory to write.
        #[arg(long)]
        out: PathBuf,
    },
    /// Validate a snapshot against the connected database: resolve external
    /// IDs, find the chunks of claim items, compare quotes.
    ImportReference {
        /// Reference snapshot.
        #[arg(long = "ref")]
        reference: PathBuf,
        /// Exit non-zero when anything is unresolved or mismatching.
        #[arg(long)]
        check: bool,
    },
    /// Build the frozen corpus from the main database.
    Freeze {
        /// Reference snapshot.
        #[arg(long = "ref")]
        reference: PathBuf,
        /// Edge hops around the reference bands.
        #[arg(long, default_value_t = 2)]
        hops: u32,
        /// Corpus directory to write.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Write the feature schema (`eval/features.schema.json`).
    ExportSchema {
        /// Output file.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Write `features.jsonl` of a stored run for scorer training.
    ExportFeatures {
        /// Run ID or run directory.
        #[arg(long)]
        run: String,
    },
    /// Re-run rules and scorer on the stored claims of a run.
    Rescore {
        /// Run ID or run directory.
        #[arg(long)]
        run: String,
        /// Scorer version to use instead of the run's.
        #[arg(long)]
        scorer: Option<String>,
    },
    /// Load a frozen corpus into the eval database.
    Restore {
        /// Corpus ID.
        #[arg(long)]
        corpus: String,
    },
    /// Score the entity-resolution pairs of a snapshot.
    Er {
        /// Reference snapshot.
        #[arg(long = "ref")]
        reference: PathBuf,
    },
}

/// Runs an `eval` command.
pub async fn run(cmd: Cmd, ctx: &Ctx) -> anyhow::Result<()> {
    match cmd {
        Cmd::Run(args) => pipeline::run(args, ctx).await,
        Cmd::Rescore { run, scorer } => pipeline::rescore(&run, scorer.as_deref(), ctx).await,
        Cmd::ExportFeatures { run } => pipeline::export_features(&run),
        Cmd::Parity { stage, version, reference, limit } => gates::parity(&stage, &version, reference.as_deref(), limit, ctx).await,
        Cmd::Churn { candidate } => gates::churn(&candidate, ctx).await,
        Cmd::Teacher { set, mode, reference } => teacher::run(&set, &mode, reference.as_deref(), ctx).await,
        Cmd::ImportReference { reference, check } => misc::import_reference(&reference, check, ctx).await,
        Cmd::Er { reference } => misc::er(&reference, ctx).await,
        Cmd::ExportSchema { out } => misc::export_schema(out),
        Cmd::ExportReference { out } => anyhow::bail!(
            "not implemented: eval export-reference --out {}: the snapshot needs the hard-negative category, the \
             review_action_id, the tier basis, the values shown to the reviewer and superseded clicks of every item; \
             ref_band / ref_example keep none of these and no repo query reads them from review_action and spot_check",
            out.display()
        ),
        Cmd::Freeze { reference, hops, out } => anyhow::bail!(
            "not implemented: eval freeze --ref {} --hops {hops}{}: copying the reference bands' neighbourhood from the \
             main database into bb_eval and dumping it (pg_dump, manifest.json, neighbour_tiers.json, pinning the \
             documents) has no library support; bb-cli holds one database connection and may not carry SQL",
            reference.display(),
            out.map(|o| format!(" --out {}", o.display())).unwrap_or_default()
        ),
        Cmd::Restore { corpus } => anyhow::bail!(
            "not implemented: eval restore --corpus {corpus}: loading a pg_dump of a frozen corpus into bb_eval and \
             building the HNSW index with fixed settings has no library support (eval freeze does not exist either)"
        ),
    }
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Prints the command's result: one compact JSON object on one line.
fn emit(value: &Value) -> anyhow::Result<()> {
    let line = serde_json::to_string(value)?;
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()?;
    Ok(())
}

/// The `eval/` directory (`BB_EVAL_DIR`, default `eval`).
fn eval_root() -> PathBuf {
    PathBuf::from(std::env::var("BB_EVAL_DIR").unwrap_or_else(|_| "eval".to_owned()))
}

/// `path` made absolute against the current directory when that is known.
fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    std::env::current_dir().map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path))
}

/// A run directory from a run ID (under `eval/runs/`) or a path.
fn run_dir_of(run: &str) -> anyhow::Result<PathBuf> {
    let as_path = PathBuf::from(run);
    if as_path.join("run.json").is_file() {
        return Ok(as_path);
    }
    let under_root = eval_root().join("runs").join(run);
    anyhow::ensure!(
        under_root.join("run.json").is_file(),
        "no run directory for {run:?}: neither {} nor {} holds run.json",
        as_path.display(),
        under_root.display()
    );
    Ok(under_root)
}

fn read_json(path: &Path) -> anyhow::Result<Value> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("{}: not valid JSON", path.display()))
}

fn write_json(path: &Path, value: &Value) -> anyhow::Result<()> {
    let mut text = serde_json::to_string_pretty(value)?;
    text.push('\n');
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

/// Reads a JSON-lines file; blank lines are skipped.
fn read_jsonl(path: &Path) -> anyhow::Result<Vec<Value>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut rows = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let row: Value = serde_json::from_str(line)
            .with_context(|| format!("{}:{}: not valid JSON", path.display(), i + 1))?;
        rows.push(row);
    }
    Ok(rows)
}

/// As [`read_jsonl`]; an absent file is an empty list.
fn read_jsonl_optional(path: &Path) -> anyhow::Result<Vec<Value>> {
    if path.is_file() {
        read_jsonl(path)
    } else {
        Ok(Vec::new())
    }
}

/// Replaces a JSON-lines file with `rows`.
fn write_jsonl(path: &Path, rows: &[Value]) -> anyhow::Result<()> {
    let mut text = String::new();
    for row in rows {
        text.push_str(&serde_json::to_string(row)?);
        text.push('\n');
    }
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

/// Appends rows to a JSON-lines file (created when absent).
fn append_jsonl(path: &Path, rows: &[Value]) -> anyhow::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let mut text = String::new();
    for row in rows {
        text.push_str(&serde_json::to_string(row)?);
        text.push('\n');
    }
    file.write_all(text.as_bytes())
        .with_context(|| format!("writing {}", path.display()))?;
    file.flush()?;
    Ok(())
}

/// Compact JSON with sorted keys and no insignificant whitespace, as
/// `blacklist_eval.jsonio.canonical_json` writes it (non-ASCII text is not
/// escaped). Used for cassette keys and the label file.
fn canonical_json(value: &Value) -> String {
    fn write(value: &Value, out: &mut String) {
        match value {
            Value::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(item, out);
                }
                out.push(']');
            }
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                out.push('{');
                for (i, key) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::String(key.clone()).to_string());
                    out.push(':');
                    if let Some(v) = map.get(key) {
                        write(v, out);
                    }
                }
                out.push('}');
            }
            scalar => out.push_str(&scalar.to_string()),
        }
    }
    let mut out = String::new();
    write(value, &mut out);
    out
}

/// A probability or score as JSON, rounded to six decimals so that an `f32`
/// does not print its widening noise. Non-finite values become `null`.
fn num(x: f32) -> Value {
    if !x.is_finite() {
        return Value::Null;
    }
    let rounded = (f64::from(x) * 1_000_000.0).round() / 1_000_000.0;
    serde_json::Number::from_f64(rounded).map_or(Value::Null, Value::Number)
}

fn opt_num(x: Option<f32>) -> Value {
    x.map_or(Value::Null, num)
}

/// Wall-clock "now" as RFC 3339 (run start and end; the pipeline itself uses
/// the fixed clock).
fn wall_now() -> String {
    bb_core::time::rfc3339(time::OffsetDateTime::now_utc())
}

fn millis(started: std::time::Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// The commit of the working tree: `BB_GIT_COMMIT`, `GITHUB_SHA`, or what
/// `.git/HEAD` points at. `None` when none of them is readable.
fn git_commit() -> Option<String> {
    for var in ["BB_GIT_COMMIT", "GITHUB_SHA"] {
        if let Ok(v) = std::env::var(var) {
            if !v.trim().is_empty() {
                return Some(v.trim().to_owned());
            }
        }
    }
    let mut dir = std::env::current_dir().ok()?;
    loop {
        let git = dir.join(".git");
        if git.is_dir() {
            let head = std::fs::read_to_string(git.join("HEAD")).ok()?;
            let head = head.trim();
            let Some(reference) = head.strip_prefix("ref: ") else {
                return Some(head.to_owned());
            };
            if let Ok(sha) = std::fs::read_to_string(git.join(reference)) {
                return Some(sha.trim().to_owned());
            }
            let packed = std::fs::read_to_string(git.join("packed-refs")).ok()?;
            return packed
                .lines()
                .find_map(|l| l.strip_suffix(reference).map(|sha| sha.trim().to_owned()))
                .filter(|sha| !sha.is_empty());
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// SHA-256 over the resolved configuration without its secrets.
fn config_hash(cfg: &bb_core::config::Config) -> anyhow::Result<String> {
    let mut value = serde_json::to_value(cfg)?;
    if let Some(map) = value.as_object_mut() {
        map.remove("secrets");
    }
    Ok(bb_core::version::sha256_hex(
        canonical_json(&value).as_bytes(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_json_sorts_keys_and_keeps_unicode() {
        let v = json!({"b": [1, {"z": null, "a": "ż\n\"q\""}], "a": 0.0, "c": true});
        assert_eq!(
            canonical_json(&v),
            "{\"a\":0.0,\"b\":[1,{\"a\":\"ż\\n\\\"q\\\"\",\"z\":null}],\"c\":true}"
        );
    }

    #[test]
    fn numbers_are_rounded() {
        assert_eq!(num(0.9), json!(0.9));
        assert_eq!(num(f32::NAN), Value::Null);
        assert_eq!(opt_num(None), Value::Null);
    }
}
