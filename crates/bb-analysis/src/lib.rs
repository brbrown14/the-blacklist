//! Analysis engine: retrieval, the run-time chain S1-S6, verification, graph
//! features, rules and scorer, template summaries, the assessment lifecycle,
//! and the Rust side of the learning loop.
//!
//! | Area | Modules | Job kinds |
//! |---|---|---|
//! | Extraction | [`retrieve`], [`chain`], [`verify`], [`run`] | `analysis.run`, `maint.quote_audit` |
//! | Scoring | [`features`], [`graph`], [`rules`], [`scorer`], [`temporal`], [`summary`], [`lifecycle`] | `assessment.score`, `assessment.publish_or_queue`, `maint.entity_degree`, `maint.assessment_audit`, `maint.refresh_plan` |
//! | Learning | [`teacher`], [`registry`], [`learning`] | `teacher.sample`, `teacher.label`, `model.train`, `model.evaluate`, `maint.retrain_plan`, `maint.reextract_plan`, `maint.drift_report`, `maint.spot_check_plan` |

#![forbid(unsafe_code)]

pub mod chain;
pub mod features;
pub mod graph;
pub mod learning;
pub mod lifecycle;
pub mod registry;
pub mod retrieve;
pub mod rules;
pub mod run;
pub mod scorer;
pub mod summary;
pub mod teacher;
pub mod temporal;
pub mod verify;

use bb_core::config::Config;
use bb_core::Result;
use bb_db::queue::{HandlerRegistry, Periodic};
use bb_db::Env;

/// Registers every job handler of this crate.
pub fn register_handlers(reg: &mut HandlerRegistry, env: &Env) -> Result<()> {
    run::register(reg, env)?;
    lifecycle::register(reg, env)?;
    learning::register(reg, env)?;
    Ok(())
}

/// Periodic jobs of this crate, for the worker's scheduler tick.
#[must_use]
pub fn periodic_jobs(cfg: &Config) -> Vec<Periodic> {
    let mut jobs = run::periodic(cfg);
    jobs.extend(lifecycle::periodic(cfg));
    jobs.extend(learning::periodic(cfg));
    jobs
}
