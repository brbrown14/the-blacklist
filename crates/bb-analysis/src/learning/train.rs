//! `model.train`: the hand-off to the trainer container.
//!
//! **The handler never starts the trainer and never runs Python.** The worker
//! leases `model.train` only while the GPU is confirmed in `training` mode.
//! The handler then
//!
//! 1. opens a `train_run` row (ID = job ID) with the resolved parameters;
//! 2. writes `gpu_mode.note = 'train:<stage>'` and issues
//!    `NOTIFY bb_gpu_mode, 'train'`. **`bb-gpu-agent` reads `gpu_mode` and,
//!    when `desired = actual = 'training'` and the note is `train:<stage>`
//!    with a stage from its fixed list, runs
//!    `docker compose --profile train run --rm trainer <stage>`;**
//! 3. waits for the trainer to close the `train_run` row (`succeeded` with
//!    the candidate's `model_version`, `failed`, or `skipped`);
//! 4. on success enqueues `model.evaluate` for the candidate, and in every
//!    case resets the note to `train:idle`.
//!
//! The full protocol is in `train/CONTRACT.md`.

use std::time::Duration;

use bb_core::enums::{GpuMode, StageRole};
use bb_core::jobs::{JobOutcome, ModelEvaluate};
use bb_core::Result;
use bb_db::queue::{self, EnqueueOpts, JobCtx};
use bb_db::repo::{learning as repo, models};
use bb_db::Env;
use serde_json::{json, Value};

/// How often the handler looks at the `train_run` row.
const POLL: Duration = Duration::from_secs(15);
/// Minutes allowed on top of `[gpu.schedule] training_max_minutes` before the
/// run is declared lost.
const GRACE_MINUTES: i64 = 15;
/// Note that tells the agent that no training is wanted.
pub const NOTE_IDLE: &str = "train:idle";

/// The note that asks the agent to train `stage`.
#[must_use]
pub fn note_for(stage: StageRole) -> String {
    format!("train:{stage}")
}

/// Stages the trainer can train (S6 is a fixed third-party translation model).
#[must_use]
pub fn trainable(stage: StageRole) -> bool {
    stage != StageRole::S6
}

/// The parameters the trainer reads from `train_run.params`.
#[must_use]
pub fn run_params(env: &Env, stage: StageRole) -> Value {
    let cfg = &env.cfg;
    json!({
        "v": 1,
        "stage": stage.as_str(),
        "seed": cfg.train.seed,
        "click_weight": cfg.train.click_weight,
        "teacher_version": crate::teacher::teacher_version(cfg),
        "input_format": crate::teacher::inputs::INPUT_FORMAT,
        "max_minutes": cfg.gpu.schedule.training_max_minutes,
        "artefact_prefix": format!("models/{stage}/"),
    })
}

async fn reset_note(env: &Env) {
    let res = async {
        let mut conn = bb_db::acquire(&env.pool).await?;
        repo::set_training_note(&mut conn, NOTE_IDLE).await
    }
    .await;
    if let Err(e) = res {
        tracing::warn!(error = %e, "could not reset the training note");
    }
}

async fn wait_for_trainer(env: &Env, ctx: &JobCtx, stage: StageRole) -> Result<JobOutcome> {
    let mut conn = bb_db::acquire(&env.pool).await?;
    let mode = queue::gpu_mode(&mut conn).await?;
    if mode.desired != GpuMode::Training || mode.actual != GpuMode::Training {
        return Ok(JobOutcome::retry_after(
            Duration::from_secs(60),
            "the GPU is not in training mode",
        ));
    }
    let run = repo::open_train_run(
        &mut conn,
        ctx.job_id.0,
        stage,
        &run_params(env, stage),
        ctx.clock.now(),
    )
    .await?;
    if matches!(run.status.as_str(), "requested" | "running")
        && !repo::set_training_note(&mut conn, &note_for(stage)).await?
    {
        return Ok(JobOutcome::retry_after(
            Duration::from_secs(60),
            "the GPU left training mode",
        ));
    }
    drop(conn);
    let limit = time::Duration::minutes(
        i64::from(env.cfg.gpu.schedule.training_max_minutes) + GRACE_MINUTES,
    );
    tracing::info!(stage = %stage, run = %run.id, "waiting for the trainer");

    loop {
        let mut conn = bb_db::acquire(&env.pool).await?;
        let Some(current) = repo::get_train_run(&mut conn, run.id).await? else {
            return Ok(JobOutcome::dead(format!(
                "train_run {} disappeared",
                run.id
            )));
        };
        match current.status.as_str() {
            "succeeded" => {
                let Some(version) = current.model_version.clone() else {
                    return Ok(JobOutcome::dead(
                        "the trainer reported success without a model_version",
                    ));
                };
                if models::get_by_version(&mut conn, &version).await?.is_none() {
                    return Ok(JobOutcome::dead(format!(
                        "the trainer reported {version} but did not register it"
                    )));
                }
                drop(conn);
                let mut tx = bb_db::begin(&env.pool).await?;
                queue::enqueue(
                    &mut tx,
                    &ModelEvaluate {
                        v: 1,
                        model_version: version.clone(),
                    },
                    EnqueueOpts::default(),
                )
                .await?;
                bb_db::commit(tx).await?;
                metrics::counter!("bb_model_train_total", "stage" => stage.as_str(), "outcome" => "succeeded").increment(1);
                tracing::info!(stage = %stage, version = %version, "candidate trained; evaluation enqueued");
                return Ok(JobOutcome::Done);
            }
            "skipped" => {
                metrics::counter!("bb_model_train_total", "stage" => stage.as_str(), "outcome" => "skipped").increment(1);
                tracing::info!(stage = %stage, reason = current.error.as_deref().unwrap_or(""), "trainer skipped the run");
                return Ok(JobOutcome::Done);
            }
            "failed" => {
                metrics::counter!("bb_model_train_total", "stage" => stage.as_str(), "outcome" => "failed").increment(1);
                return Ok(JobOutcome::dead(format!(
                    "trainer failed for {stage}: {}",
                    current.error.as_deref().unwrap_or("no error recorded")
                )));
            }
            _ => {
                let now = ctx.clock.now();
                if now - current.requested_at > limit {
                    repo::close_train_run(
                        &mut conn,
                        run.id,
                        "failed",
                        Some("timed out waiting for the trainer"),
                        now,
                    )
                    .await?;
                    metrics::counter!("bb_model_train_total", "stage" => stage.as_str(), "outcome" => "timeout").increment(1);
                    return Ok(JobOutcome::dead(format!(
                        "trainer for {stage} did not finish in time"
                    )));
                }
            }
        }
        drop(conn);
        if ctx.shutting_down() {
            // The run stays open; the next attempt (same job ID, same run) resumes waiting.
            return Ok(JobOutcome::retry_after(
                Duration::from_secs(30),
                "worker shutting down while the trainer runs",
            ));
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Runs `model.train` for one stage.
pub async fn run(env: &Env, ctx: &JobCtx, stage: StageRole) -> JobOutcome {
    if !trainable(stage) {
        return JobOutcome::dead(format!("{stage} is not trained here"));
    }
    let outcome = match wait_for_trainer(env, ctx, stage).await {
        Ok(o) => o,
        Err(e) => JobOutcome::from_error(&e),
    };
    // Keep the note while a resumed attempt will wait for the same run.
    let resuming =
        matches!(&outcome, JobOutcome::Retry { reason, .. } if reason.contains("shutting down"));
    if !resuming {
        reset_note(env).await;
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_and_stages() {
        assert_eq!(note_for(StageRole::S3), "train:s3");
        assert_eq!(note_for(StageRole::Scorer), "train:scorer");
        assert!(trainable(StageRole::Scorer));
        assert!(!trainable(StageRole::S6));
    }
}
