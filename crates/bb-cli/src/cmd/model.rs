//! `bb-cli model …` and `bb-cli train …`: the model registry and retraining
//! (`bb_analysis::registry`, section 07).

use bb_analysis::registry;
use bb_core::enums::{ModelStatus, StageRole};
use bb_core::ids::StaffId;
use clap::Subcommand;

use super::{print_json, Ctx};

/// `model` sub-commands.
#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// List registry rows.
    List {
        /// Only this stage (`s1`…`s6`, `scorer`).
        #[arg(long)]
        stage: Option<String>,
        /// Only this status.
        #[arg(long)]
        status: Option<String>,
        /// Most rows.
        #[arg(long, default_value_t = 50)]
        limit: i64,
    },
    /// One version with metrics, gate report and data manifest.
    Show {
        /// `model_version.version`.
        version: String,
    },
    /// Make a version the active one for its stage (also used for a manual
    /// roll-forward after a restore). The worker reloads on the notification.
    Activate {
        /// `model_version.version`.
        version: String,
        /// Why (goes to the audit log).
        #[arg(long, default_value = "activated from the CLI")]
        reason: String,
        /// Staff ID to record as approver.
        #[arg(long)]
        staff: Option<uuid::Uuid>,
    },
    /// Approve a candidate that is awaiting approval.
    Approve {
        /// `model_version.version`.
        version: String,
        /// Approving staff ID.
        #[arg(long)]
        staff: uuid::Uuid,
        /// Why.
        #[arg(long, default_value = "approved from the CLI")]
        reason: String,
    },
    /// Reject a candidate.
    Reject {
        /// `model_version.version`.
        version: String,
        /// Why.
        #[arg(long)]
        reason: String,
    },
    /// Return a stage to its previous active version.
    Rollback {
        /// Stage.
        stage: String,
        /// Why.
        #[arg(long)]
        reason: String,
    },
    /// Queue the promotion gate (`model.evaluate`) for a version.
    Evaluate {
        /// `model_version.version`.
        version: String,
    },
    /// Check every active version: the registry row exists, its artefact
    /// files are in the `models` bucket and their combined hash matches.
    Verify,
}

/// `train` arguments.
#[derive(Debug, clap::Args)]
pub struct TrainArgs {
    /// Stage to retrain now (`s1`…`s5`, `scorer`). Without it: run the
    /// retrain planner, which queues whatever is due.
    pub stage: Option<String>,
    /// List recent training runs instead of queueing one.
    #[arg(long)]
    pub runs: bool,
    /// Accepted for compatibility with the docs; the base checkpoint is
    /// fixed per stage in `deploy/models.lock` and the trainer's config.
    #[arg(long)]
    pub base: Option<String>,
}

/// Runs a `model` command.
pub async fn run(cmd: Cmd, ctx: &Ctx) -> anyhow::Result<()> {
    let env = ctx.env().await?;
    match cmd {
        Cmd::List {
            stage,
            status,
            limit,
        } => {
            let stage = stage.map(|s| s.parse::<StageRole>()).transpose()?;
            let status = status.map(|s| s.parse::<ModelStatus>()).transpose()?;
            print_json(&registry::list(&env, stage, status, limit).await?)
        }
        Cmd::Show { version } => print_json(&registry::show(&env, &version).await?),
        Cmd::Activate {
            version,
            reason,
            staff,
        } => print_json(&registry::activate(&env, &version, staff.map(StaffId), &reason).await?),
        Cmd::Approve {
            version,
            staff,
            reason,
        } => print_json(&registry::approve(&env, &version, StaffId(staff), &reason).await?),
        Cmd::Reject { version, reason } => {
            print_json(&registry::reject(&env, &version, None, &reason).await?)
        }
        Cmd::Rollback { stage, reason } => {
            print_json(&registry::rollback(&env, stage.parse::<StageRole>()?, None, &reason).await?)
        }
        Cmd::Evaluate { version } => print_json(&registry::evaluate_now(&env, &version).await?),
        Cmd::Verify => verify(&env).await,
    }
}

async fn verify(env: &bb_db::Env) -> anyhow::Result<()> {
    use bb_core::inference::load::fetch_artefact;
    let arts = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        bb_db::repo::models::active_artefacts(&mut conn).await?
    };
    if arts.is_empty() {
        println!("no active model versions in the registry (the chain is not loaded; scoring is rules-only)");
        return Ok(());
    }
    let cache = std::path::PathBuf::from(&env.cfg.chain.cache_dir);
    let mut failed = 0usize;
    for art in &arts {
        // Downloads what is missing locally and checks the combined hash.
        match fetch_artefact(env.buckets.models.as_ref(), art, &cache).await {
            Ok(dir) if art.sha256.is_empty() => {
                println!(
                    "{:<7} {:<28} files present, NO HASH in the registry  ({})",
                    art.role,
                    art.version,
                    dir.display()
                );
            }
            Ok(dir) => println!(
                "{:<7} {:<28} ok  ({})",
                art.role,
                art.version,
                dir.display()
            ),
            Err(e) => {
                failed += 1;
                println!("{:<7} {:<28} FAILED: {e}", art.role, art.version);
            }
        }
    }
    anyhow::ensure!(
        failed == 0,
        "{failed} active model version(s) failed verification"
    );
    Ok(())
}

/// Runs `train`.
pub async fn run_train(args: TrainArgs, ctx: &Ctx) -> anyhow::Result<()> {
    let env = ctx.env().await?;
    if args.runs {
        return print_json(&registry::train_runs(&env, 20).await?);
    }
    if args.base.is_some() {
        eprintln!("note: --base is ignored; base checkpoints come from deploy/models.lock");
    }
    match args.stage {
        Some(stage) => print_json(&registry::train_now(&env, stage.parse::<StageRole>()?).await?),
        None => print_json(&registry::plan_retrain(&env, None).await?),
    }
}
