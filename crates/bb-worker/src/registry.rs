//! Wires every crate's job handlers and periodic jobs into one registry.

use std::time::Duration;

use bb_core::config::Config;
use bb_core::jobs::kind;
use bb_core::Result;
use bb_db::queue::{HandlerRegistry, Periodic};
use bb_db::Env;

/// Registers the handlers of all sections plus the worker's own housekeeping.
pub fn build(env: &Env) -> Result<HandlerRegistry> {
    let mut reg = HandlerRegistry::new();
    bb_connectors::register_handlers(&mut reg, env)?;
    bb_pipeline::register_handlers(&mut reg, env)?;
    bb_analysis::register_handlers(&mut reg, env)?;
    crate::maint::register(&mut reg, env);
    Ok(reg)
}

/// Every periodic job, for the scheduler tick.
pub fn periodic(cfg: &Config) -> Vec<Periodic> {
    let mut jobs = bb_connectors::periodic_jobs(cfg);
    jobs.extend(bb_pipeline::periodic_jobs(cfg));
    jobs.extend(bb_analysis::periodic_jobs(cfg));
    jobs.extend([
        Periodic::maint(kind::MAINT_SESSION_GC, Duration::from_secs(3600)),
        Periodic::maint(kind::MAINT_SITE_STATS, Duration::from_secs(3600)),
        Periodic::maint(kind::MAINT_JOURNAL_EXPORT, Duration::from_secs(3600)),
        Periodic::maint(kind::MAINT_DISK_GUARD, Duration::from_secs(300)),
        Periodic::maint(kind::MAINT_QUEUE_VACUUM, Duration::from_secs(6 * 3600)),
        Periodic::maint(kind::MAINT_AUDIT_VERIFY, Duration::from_secs(24 * 3600)),
    ]);
    // A kind listed twice would only ever fire once (singleton dedup), but
    // keep the list clean so the log is truthful.
    let mut seen = std::collections::BTreeSet::new();
    jobs.retain(|p| seen.insert(p.kind));
    jobs
}
