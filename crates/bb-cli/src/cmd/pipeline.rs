//! `bb-cli pipeline …`, `bb-cli er …`, `bb-cli entities …`: operator entry
//! points into section 03 (`bb_pipeline::ops`).

use std::path::PathBuf;

use anyhow::Context as _;
use bb_core::ids::{DocId, EntityId};
use bb_pipeline::ops;
use clap::Subcommand;

use super::{print_json, Ctx};

const ACTOR: &str = "system:cli";

/// `pipeline` sub-commands.
#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Re-parse one stored document from its snapshot.
    Reparse {
        /// Document ID.
        doc: uuid::Uuid,
    },
    /// Re-chunk documents chunked with an older chunker version.
    Rechunk {
        /// Chunk version to migrate from.
        #[arg(long)]
        from_version: i16,
        /// Most documents to enqueue.
        #[arg(long)]
        limit: Option<u64>,
    },
    /// Re-tag mentions in every chunk (after large alias changes).
    Retag {
        /// Required; the job touches every chunk.
        #[arg(long)]
        all: bool,
    },
    /// Embedding backlog and model state.
    EmbedStatus,
    /// Run the embedding backfill sweep now instead of at its next period.
    EmbedBackfill {
        /// Accepted for compatibility with the runbooks.
        #[arg(long)]
        now: bool,
    },
    /// Start, resume or abort a re-embed into the `next` column (new model).
    Reembed {
        /// Resume an interrupted re-embed.
        #[arg(long)]
        resume: bool,
        /// Abort and clear the `next` column state.
        #[arg(long, conflicts_with = "resume")]
        abort: bool,
        /// Accepted for compatibility with the runbooks (`--target next`).
        #[arg(long)]
        target: Option<String>,
    },
    /// Re-embed a sample and compare with the stored vectors.
    EmbedCheck {
        /// Chunks to sample.
        #[arg(long, default_value_t = 200)]
        sample: usize,
    },
    /// Rebuild the alias automaton used for mention tagging.
    RebuildAutomaton,
    /// Apply the seed lexicon file.
    SeedLexicon {
        /// Path of the TOML file.
        #[arg(long, default_value = "deploy/seed/lexicon.toml")]
        file: PathBuf,
    },
}

/// `er` sub-commands.
#[derive(Debug, Subcommand)]
pub enum ErCmd {
    /// The merge-review queue.
    Candidates {
        /// Most rows.
        #[arg(long, default_value_t = 50)]
        limit: i64,
    },
    /// Two entities side by side with their match features.
    Show {
        /// First entity.
        a: uuid::Uuid,
        /// Second entity.
        b: uuid::Uuid,
    },
    /// Merge `merged` into `survivor`.
    Merge {
        /// Entity that stays.
        #[arg(long)]
        survivor: uuid::Uuid,
        /// Entity that is folded in.
        #[arg(long)]
        merged: uuid::Uuid,
    },
    /// Undo a merge by its `entity_merge_log` ID.
    Undo {
        /// Merge-log ID.
        log: uuid::Uuid,
    },
    /// Split an entity; the assignment is a JSON file (`SplitAssignment`).
    Split {
        /// Entity to split.
        entity: uuid::Uuid,
        /// JSON file describing the new entity and the rows that move.
        #[arg(long)]
        assignment: PathBuf,
    },
    /// A random sample of automatic merges for a precision audit.
    AuditSample {
        /// Sample size.
        #[arg(long, default_value_t = 100)]
        n: usize,
        /// Seed, for a repeatable sample.
        #[arg(long, default_value_t = 1)]
        seed: u64,
    },
}

/// `entities` sub-commands.
#[derive(Debug, Subcommand)]
pub enum EntitiesCmd {
    /// Undo a merge (same as `er undo`).
    Unmerge {
        /// `entity_merge_log` ID.
        #[arg(long)]
        log: uuid::Uuid,
    },
}

/// Runs a `pipeline` command.
pub async fn run(cmd: Cmd, ctx: &Ctx) -> anyhow::Result<()> {
    let env = ctx.env().await?;
    match cmd {
        Cmd::Reparse { doc } => print_json(&ops::reparse(&env, DocId(doc)).await?),
        Cmd::Rechunk {
            from_version,
            limit,
        } => print_json(&ops::rechunk(&env, from_version, limit).await?),
        Cmd::Retag { all } => {
            anyhow::ensure!(all, "pass --all: this re-tags every chunk");
            print_json(&ops::retag_all(&env).await?)
        }
        Cmd::EmbedStatus => print_json(&ops::embed_status(&env).await?),
        Cmd::EmbedBackfill { now: _ } => print_json(&ops::embed_backfill_now(&env).await?),
        Cmd::Reembed { abort: true, .. } => print_json(&ops::reembed_abort(&env).await?),
        Cmd::Reembed { resume, .. } => print_json(&ops::reembed(&env, resume).await?),
        Cmd::EmbedCheck { sample } => print_json(&ops::embed_check(&env, sample).await?),
        Cmd::RebuildAutomaton => print_json(&ops::rebuild_automaton(&env).await?),
        Cmd::SeedLexicon { file } => {
            print_json(&bb_pipeline::seed::apply_lexicon(&env, &file).await?)
        }
    }
}

/// Runs an `er` command.
pub async fn run_er(cmd: ErCmd, ctx: &Ctx) -> anyhow::Result<()> {
    let env = ctx.env().await?;
    match cmd {
        ErCmd::Candidates { limit } => print_json(&ops::er_candidates(&env, limit).await?),
        ErCmd::Show { a, b } => print_json(&ops::er_show(&env, EntityId(a), EntityId(b)).await?),
        ErCmd::Merge { survivor, merged } => {
            print_json(&ops::er_merge(&env, EntityId(survivor), EntityId(merged), ACTOR).await?)
        }
        ErCmd::Undo { log } => print_json(&ops::er_undo(&env, log, ACTOR).await?),
        ErCmd::Split { entity, assignment } => {
            let text = std::fs::read_to_string(&assignment)
                .with_context(|| assignment.display().to_string())?;
            let assignment = serde_json::from_str(&text).context("assignment file")?;
            print_json(&ops::er_split(&env, EntityId(entity), assignment, ACTOR).await?)
        }
        ErCmd::AuditSample { n, seed } => print_json(&ops::er_audit_sample(&env, n, seed).await?),
    }
}

/// Runs an `entities` command.
pub async fn run_entities(cmd: EntitiesCmd, ctx: &Ctx) -> anyhow::Result<()> {
    match cmd {
        EntitiesCmd::Unmerge { log } => run_er(ErCmd::Undo { log }, ctx).await,
    }
}
