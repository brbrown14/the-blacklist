//! The Rust side of the continuous-learning loop (section 07).
//!
//! | Job kind | Module | What it does |
//! |---|---|---|
//! | `teacher.sample` | [`crate::teacher::sample`] | Picks tonight's chunks for the teacher |
//! | `teacher.label` | [`crate::teacher::label`] | Teacher extraction + verification, locator, per-stage targets |
//! | `maint.retrain_plan` | [`plan`], [`refset`] | Refreshes the reference set; weekly, enqueues `model.train` per stage with enough new data |
//! | `model.train` | [`train`] | Hands the run to the trainer container and waits for its result |
//! | `model.evaluate` | [`gate`] | Promotion gate P1–P6; promotes, asks for approval or rejects |
//! | `maint.reextract_plan` | [`plan`] | Re-runs analysis for entities affected by a new active model |
//! | `maint.drift_report` | [`drift`] | Student–teacher agreement against the four-week median |
//! | `maint.spot_check_plan` | [`plan`] | Issues and expires the weekly spot checks |
//!
//! Python is never run from here: training happens in the `trainer`
//! container (`train/CONTRACT.md`), started by `bb-gpu-agent`.

pub mod drift;
pub mod gate;
pub mod plan;
pub mod refset;
pub mod train;

use std::time::Duration;

use async_trait::async_trait;
use bb_core::config::Config;
use bb_core::jobs::{
    kind, priority, JobOutcome, MaintPayload, ModelEvaluate, ModelTrain, TeacherLabel,
};
use bb_core::Result;
use bb_db::queue::{run_to_outcome, HandlerRegistry, JobCtx, JobHandler, Periodic};
use bb_db::Env;

const HOUR: u64 = 3600;

struct TeacherSampleHandler(Env);

#[async_trait]
impl JobHandler for TeacherSampleHandler {
    // The periodic scheduler enqueues `{"v": 1}`; a `night` argument is optional.
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, payload: Self::Payload) -> JobOutcome {
        run_to_outcome(async {
            crate::teacher::sample::run(&self.0, ctx, &payload)
                .await
                .map(|_| ())
        })
        .await
    }
}

struct TeacherLabelHandler(Env);

#[async_trait]
impl JobHandler for TeacherLabelHandler {
    type Payload = TeacherLabel;

    async fn handle(&self, ctx: &JobCtx, payload: Self::Payload) -> JobOutcome {
        run_to_outcome(async {
            crate::teacher::label::run(&self.0, ctx, &payload)
                .await
                .map(|_| ())
        })
        .await
    }
}

struct ModelTrainHandler(Env);

#[async_trait]
impl JobHandler for ModelTrainHandler {
    type Payload = ModelTrain;

    async fn handle(&self, ctx: &JobCtx, payload: Self::Payload) -> JobOutcome {
        train::run(&self.0, ctx, payload.stage).await
    }
}

struct ModelEvaluateHandler(Env);

#[async_trait]
impl JobHandler for ModelEvaluateHandler {
    type Payload = ModelEvaluate;

    async fn handle(&self, ctx: &JobCtx, payload: Self::Payload) -> JobOutcome {
        run_to_outcome(async {
            gate::evaluate(&self.0, ctx, &payload.model_version)
                .await
                .map(|_| ())
        })
        .await
    }
}

struct RetrainPlanHandler(Env);

#[async_trait]
impl JobHandler for RetrainPlanHandler {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, payload: Self::Payload) -> JobOutcome {
        run_to_outcome(async { plan::retrain_plan(&self.0, ctx, &payload).await.map(|_| ()) }).await
    }
}

struct ReextractPlanHandler(Env);

#[async_trait]
impl JobHandler for ReextractPlanHandler {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, payload: Self::Payload) -> JobOutcome {
        run_to_outcome(async {
            plan::reextract_plan(&self.0, ctx, &payload)
                .await
                .map(|_| ())
        })
        .await
    }
}

struct DriftReportHandler(Env);

#[async_trait]
impl JobHandler for DriftReportHandler {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, payload: Self::Payload) -> JobOutcome {
        run_to_outcome(async {
            drift::drift_report(&self.0, ctx, &payload)
                .await
                .map(|_| ())
        })
        .await
    }
}

struct SpotCheckPlanHandler(Env);

#[async_trait]
impl JobHandler for SpotCheckPlanHandler {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, payload: Self::Payload) -> JobOutcome {
        run_to_outcome(async {
            plan::spot_check_plan(&self.0, ctx, &payload)
                .await
                .map(|_| ())
        })
        .await
    }
}

/// Registers the learning-loop job handlers.
pub fn register(reg: &mut HandlerRegistry, env: &Env) -> Result<()> {
    // Fail at start-up, not at night, when the configured prompts are not in this build.
    crate::teacher::prompt_template(
        crate::teacher::Pass::Extract,
        env.cfg.teacher.extract.prompt_version,
    )?;
    crate::teacher::prompt_template(
        crate::teacher::Pass::Verify,
        env.cfg.teacher.verify.prompt_version,
    )?;
    crate::teacher::schema(crate::teacher::Pass::Extract)?;
    crate::teacher::schema(crate::teacher::Pass::Verify)?;

    reg.register(kind::TEACHER_SAMPLE, TeacherSampleHandler(env.clone()));
    reg.register(kind::TEACHER_LABEL, TeacherLabelHandler(env.clone()));
    reg.register(kind::MODEL_TRAIN, ModelTrainHandler(env.clone()));
    reg.register(kind::MODEL_EVALUATE, ModelEvaluateHandler(env.clone()));
    reg.register(kind::MAINT_RETRAIN_PLAN, RetrainPlanHandler(env.clone()));
    reg.register(
        kind::MAINT_REEXTRACT_PLAN,
        ReextractPlanHandler(env.clone()),
    );
    reg.register(kind::MAINT_DRIFT_REPORT, DriftReportHandler(env.clone()));
    reg.register(
        kind::MAINT_SPOT_CHECK_PLAN,
        SpotCheckPlanHandler(env.clone()),
    );
    Ok(())
}

/// Periodic jobs of the learning loop. Each handler decides itself whether
/// there is anything to do (night, weekday, quotas), so the periods only set
/// how soon it notices.
#[must_use]
pub fn periodic(cfg: &Config) -> Vec<Periodic> {
    // The schedule itself lives in `[gpu.schedule]`, `[train]` and
    // `[review.spot_checks]`, which the handlers read at run time.
    let _ = cfg;
    vec![
        Periodic::maint(kind::TEACHER_SAMPLE, Duration::from_secs(HOUR)),
        Periodic::maint(kind::MAINT_RETRAIN_PLAN, Duration::from_secs(6 * HOUR)),
        Periodic::maint(kind::MAINT_REEXTRACT_PLAN, Duration::from_secs(6 * HOUR))
            .with_priority(priority::VERSION_CHANGE),
        Periodic::maint(kind::MAINT_DRIFT_REPORT, Duration::from_secs(24 * HOUR)),
        Periodic::maint(kind::MAINT_SPOT_CHECK_PLAN, Duration::from_secs(24 * HOUR)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periodic_kinds_are_ours() {
        let jobs = periodic(&Config::default());
        let kinds: Vec<&str> = jobs.iter().map(|j| j.kind).collect();
        assert_eq!(
            kinds,
            vec![
                kind::TEACHER_SAMPLE,
                kind::MAINT_RETRAIN_PLAN,
                kind::MAINT_REEXTRACT_PLAN,
                kind::MAINT_DRIFT_REPORT,
                kind::MAINT_SPOT_CHECK_PLAN
            ]
        );
        assert!(jobs.iter().all(|j| j.queue == bb_core::jobs::queue::MAINT));
    }
}
