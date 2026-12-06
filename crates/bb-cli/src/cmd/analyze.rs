//! `bb-cli analyze`, `rescore`, `explain`, `assessments withdraw`: section 04.

use anyhow::Context as _;
use bb_core::enums::EntityKind;
use bb_core::ids::{AssessmentId, EntityId};
use bb_core::jobs::AnalysisTrigger;
use bb_core::jobs::{priority, AnalysisRun, AssessmentScore};
use bb_db::queue::EnqueueOpts;
use bb_db::repo::{assessment, entity, settings};
use bb_db::Env;
use clap::{Args, Subcommand};
use serde_json::json;

use super::{print_json, Ctx};

/// `analyze` arguments.
#[derive(Debug, Args)]
pub struct AnalyzeArgs {
    /// Band: an entity ID or an exact name.
    #[arg(long)]
    pub band: String,
    /// Queue the run for the worker instead of running it in this process.
    #[arg(long)]
    pub enqueue: bool,
    /// Also compute the assessment in this process after the run.
    #[arg(long)]
    pub score: bool,
}

/// `rescore` arguments.
#[derive(Debug, Args)]
pub struct RescoreArgs {
    /// One entity, scored in this process.
    #[arg(long, conflicts_with = "all")]
    pub entity: Option<uuid::Uuid>,
    /// Queue a re-score of every assessed entity (after a ruleset, wording or
    /// scorer change).
    #[arg(long)]
    pub all: bool,
}

/// `assessments` sub-commands.
#[derive(Debug, Subcommand)]
pub enum AssessmentsCmd {
    /// Withdraw published assessments (emergency unpublish).
    Withdraw {
        /// The entity whose published assessment is withdrawn.
        #[arg(long, conflicts_with = "pipeline_version")]
        entity: Option<uuid::Uuid>,
        /// Every published assessment produced by this pipeline version.
        #[arg(long)]
        pipeline_version: Option<String>,
        /// `wrong_subject`, `quote_invalid`, `legal`, `safety`, `privacy`,
        /// `tamper` or `system_fault`.
        #[arg(long)]
        reason: String,
        /// Free text recorded with the reason.
        #[arg(long)]
        note: Option<String>,
    },
}

async fn find_band(env: &Env, band: &str) -> anyhow::Result<EntityId> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    if let Ok(id) = band.parse::<uuid::Uuid>() {
        return Ok(entity::resolve(&mut conn, EntityId(id)).await?);
    }
    let found = entity::find_by_name_norm(
        &mut conn,
        Some(EntityKind::Band),
        &bb_core::text::match_form(band),
        5,
    )
    .await?;
    match found.as_slice() {
        [one] => Ok(one.id),
        [] => anyhow::bail!("no band named {band:?}; pass its entity ID"),
        many => {
            for e in many {
                eprintln!("  {}  {}", e.id, e.canonical_name);
            }
            anyhow::bail!("{} bands are named {band:?}; pass an entity ID", many.len())
        }
    }
}

/// Runs `analyze`.
pub async fn run_analyze(args: AnalyzeArgs, ctx: &Ctx) -> anyhow::Result<()> {
    let env = ctx.env().await?;
    let entity_id = find_band(&env, &args.band).await?;
    if args.enqueue {
        let mut conn = bb_db::acquire(&env.pool).await?;
        let job = bb_db::queue::enqueue(
            &mut conn,
            &AnalysisRun::new(entity_id, AnalysisTrigger::Staff),
            EnqueueOpts::priority(priority::STAFF),
        )
        .await?;
        return print_json(
            &json!({ "entity_id": entity_id, "job_id": job, "already_queued": job.is_none() }),
        );
    }
    // In-process: uses the fake chain in dev/eval; in a live profile the CLI
    // has no chain models loaded, so queue the run for the worker instead.
    anyhow::ensure!(
        env.chain.current().extraction_ready(),
        "this process has no chain models loaded (they live in the worker); use --enqueue"
    );
    let summary = bb_analysis::run::run_once(&env, entity_id, AnalysisTrigger::Staff).await?;
    if args.score {
        let score = bb_analysis::lifecycle::score_once(&env, entity_id).await?;
        return print_json(&json!({ "run": summary, "score": score }));
    }
    print_json(&summary)
}

/// Runs `rescore`.
pub async fn run_rescore(args: RescoreArgs, ctx: &Ctx) -> anyhow::Result<()> {
    let env = ctx.env().await?;
    if let Some(id) = args.entity {
        return print_json(&bb_analysis::lifecycle::score_once(&env, EntityId(id)).await?);
    }
    anyhow::ensure!(args.all, "give --entity <id> or --all");
    let mut conn = bb_db::acquire(&env.pool).await?;
    let ids = settings::assessed_entities(&mut conn).await?;
    let mut queued = 0usize;
    for id in &ids {
        let mut job = AssessmentScore::new(EntityId(*id));
        job.reason = Some("version_change".to_owned());
        if bb_db::queue::enqueue(
            &mut conn,
            &job,
            EnqueueOpts::priority(priority::VERSION_CHANGE),
        )
        .await?
        .is_some()
        {
            queued += 1;
        }
    }
    println!(
        "{queued} re-score job(s) queued for {} assessed entities",
        ids.len()
    );
    Ok(())
}

/// Runs `explain <assessment id>`: the stored rule trace, features and
/// coverage of one assessment.
pub async fn run_explain(id: uuid::Uuid, ctx: &Ctx) -> anyhow::Result<()> {
    let env = ctx.env().await?;
    let mut conn = bb_db::acquire(&env.pool).await?;
    let a = match assessment::get(&mut conn, AssessmentId(id)).await? {
        Some(a) => a,
        // Accept an entity ID too: explain its published assessment.
        None => assessment::published_for(&mut conn, EntityId(id))
            .await?
            .with_context(|| {
                format!("{id} is neither an assessment nor an entity with a published assessment")
            })?,
    };
    print_json(&json!({
        "id": a.id, "entity_id": a.entity_id, "tier": a.tier.value(), "status": a.status.as_str(),
        "summary": a.summary, "rule_trace": a.rule_trace,
    }))
}

/// Runs an `assessments` command.
pub async fn run_assessments(cmd: AssessmentsCmd, ctx: &Ctx) -> anyhow::Result<()> {
    const REASONS: &[&str] = &[
        "wrong_subject",
        "quote_invalid",
        "legal",
        "safety",
        "privacy",
        "tamper",
        "system_fault",
    ];
    let env = ctx.env().await?;
    let mut conn = bb_db::acquire(&env.pool).await?;
    match cmd {
        AssessmentsCmd::Withdraw {
            entity,
            pipeline_version,
            reason,
            note,
        } => {
            anyhow::ensure!(
                REASONS.contains(&reason.as_str()),
                "--reason must be one of {}",
                REASONS.join(", ")
            );
            let ids: Vec<AssessmentId> = match (entity, pipeline_version) {
                (Some(e), _) => assessment::published_for(&mut conn, EntityId(e))
                    .await?
                    .map(|a| a.id)
                    .into_iter()
                    .collect(),
                (None, Some(v)) => settings::published_with_pipeline_version(&mut conn, &v)
                    .await?
                    .into_iter()
                    .map(AssessmentId)
                    .collect(),
                (None, None) => anyhow::bail!("give --entity <id> or --pipeline-version <v>"),
            };
            let actor = bb_db::repo::audit::actor::system("cli");
            for id in &ids {
                assessment::withdraw(&mut conn, *id, &actor, &reason, env.clock.now()).await?;
            }
            if let Some(note) = note {
                bb_db::repo::audit::append(
                    &mut conn,
                    &bb_db::repo::audit::AuditEntry::new(actor, "assessment.withdraw_note")
                        .payload(json!({ "reason": reason, "note": note, "assessments": ids })),
                )
                .await?;
            }
            println!("{} assessment(s) withdrawn ({reason})", ids.len());
        }
    }
    Ok(())
}
