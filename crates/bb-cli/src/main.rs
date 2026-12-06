//! The Blacklist operator CLI.
//!
//! Runs next to the worker with the same configuration (`BB_PROFILE`,
//! `BB_CONFIG_DIR`, `BB_SECRETS_FILE`). In the Compose deployment:
//! `docker compose run --rm cli <command>`.

#![forbid(unsafe_code)]

mod cmd;

use anyhow::Context as _;
use bb_core::config::Config;
use clap::{Parser, Subcommand};

use crate::cmd::Ctx;

#[derive(Debug, Parser)]
#[command(name = "bb-cli", version, about = "The Blacklist operator CLI")]
struct Cli {
    /// Machine-readable output: the last line on stdout is one JSON value.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Migrations and schema checks.
    #[command(subcommand)]
    Db(cmd::db::Cmd),
    /// Validate and print configuration.
    #[command(subcommand)]
    Config(cmd::config::Cmd),
    /// Apply seed data.
    #[command(subcommand)]
    Seed(cmd::crawl::SeedCmd),
    /// Crawling and connectors.
    #[command(subcommand)]
    Crawl(cmd::crawl::Cmd),
    /// Parsing, chunking, mention tagging and embeddings.
    #[command(subcommand)]
    Pipeline(cmd::pipeline::Cmd),
    /// Entity resolution: candidates, merge, undo, split.
    #[command(subcommand)]
    Er(cmd::pipeline::ErCmd),
    /// Entity maintenance.
    #[command(subcommand)]
    Entities(cmd::pipeline::EntitiesCmd),
    /// Run the analysis chain for one band.
    Analyze(cmd::analyze::AnalyzeArgs),
    /// Recompute assessments from stored claims.
    Rescore(cmd::analyze::RescoreArgs),
    /// Show the rule trace of an assessment (or of an entity's published one).
    Explain {
        /// Assessment ID or entity ID.
        id: uuid::Uuid,
    },
    /// Withdraw published assessments.
    #[command(subcommand, alias = "assessment")]
    Assessments(cmd::analyze::AssessmentsCmd),
    /// The job queue.
    #[command(subcommand)]
    Jobs(cmd::jobs::Cmd),
    /// The GPU mode.
    #[command(subcommand)]
    Gpu(cmd::gpu::Cmd),
    /// The model registry.
    #[command(subcommand)]
    Model(cmd::model::Cmd),
    /// Queue a retrain.
    Train(cmd::model::TrainArgs),
    /// Evaluation runs (driven by `eval/blacklist_eval`).
    #[command(subcommand)]
    Eval(cmd::eval::Cmd),
    /// The audit chain.
    #[command(subcommand)]
    Audit(cmd::audit::Cmd),
    /// The hourly journal of human decisions.
    #[command(subcommand)]
    Journal(cmd::journal::Cmd),
    /// Staff accounts.
    #[command(subcommand)]
    Staff(cmd::staff::Cmd),
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    match Box::pin(run(cli)).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    let (cfg, source) = Config::load_with_source().context("loading configuration")?;
    // Logs go to stderr: stdout is the command's output.
    let _telemetry = bb_core::telemetry::init_stderr("bb-cli", &cfg.telemetry).ok();
    let ctx = Ctx {
        cfg,
        source,
        json: cli.json,
    };
    match cli.command {
        Command::Db(c) => cmd::db::run(c, &ctx).await,
        Command::Config(c) => cmd::config::run(&c, &ctx),
        Command::Seed(c) => cmd::crawl::run_seed(c, &ctx).await,
        Command::Crawl(c) => cmd::crawl::run(c, &ctx).await,
        Command::Pipeline(c) => cmd::pipeline::run(c, &ctx).await,
        Command::Er(c) => cmd::pipeline::run_er(c, &ctx).await,
        Command::Entities(c) => cmd::pipeline::run_entities(c, &ctx).await,
        Command::Analyze(a) => cmd::analyze::run_analyze(a, &ctx).await,
        Command::Rescore(a) => cmd::analyze::run_rescore(a, &ctx).await,
        Command::Explain { id } => cmd::analyze::run_explain(id, &ctx).await,
        Command::Assessments(c) => cmd::analyze::run_assessments(c, &ctx).await,
        Command::Jobs(c) => cmd::jobs::run(c, &ctx).await,
        Command::Gpu(c) => cmd::gpu::run(c, &ctx).await,
        Command::Model(c) => cmd::model::run(c, &ctx).await,
        Command::Train(a) => cmd::model::run_train(a, &ctx).await,
        Command::Eval(c) => cmd::eval::run(c, &ctx).await,
        Command::Audit(c) => cmd::audit::run(c, &ctx).await,
        Command::Journal(c) => cmd::journal::run(c, &ctx).await,
        Command::Staff(c) => cmd::staff::run(c, &ctx).await,
    }
}
