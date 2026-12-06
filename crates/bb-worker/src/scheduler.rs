//! The scheduler tick (leader only): due crawls, periodic jobs, age
//! promotion (`docs/01-foundation-data-model/job-queue.md`).

use std::sync::Arc;
use std::time::Duration;

use bb_core::jobs::priority;
use bb_db::queue::Periodic;
use serde_json::json;

use crate::supervisor::Shared;

const STATE_AGE_PROMOTION: &str = "worker.age_promotion_at";

/// Runs until shutdown.
pub async fn run(shared: Arc<Shared>, periodic: Vec<Periodic>) {
    let every = Duration::from_secs(shared.env.cfg.queue.scheduler_tick_secs.max(5));
    tracing::info!(
        periodic = periodic.len(),
        tick_secs = every.as_secs(),
        "scheduler started"
    );
    loop {
        if shared.sleep_or_stop(every).await {
            return;
        }
        tick(&shared, &periodic).await;
    }
}

async fn tick(shared: &Shared, periodic: &[Periodic]) {
    let env = &shared.env;

    // 1. Entities and feeds whose next crawl is due.
    match bb_connectors::scheduler::tick(env).await {
        Ok(n) if n > 0 => tracing::debug!(enqueued = n, "due crawls enqueued"),
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "crawl scheduler tick failed"),
    }

    // 2. Periodic jobs, and 3. age promotion once per period.
    let result: bb_core::Result<()> = async {
        let mut conn = bb_db::acquire(&env.pool).await?;
        let fired = bb_db::queue::enqueue_due_periodic(&mut conn, periodic).await?;
        if !fired.is_empty() {
            tracing::debug!(kinds = ?fired, "periodic jobs enqueued");
        }

        let hours = env.cfg.queue.age_promotion_hours.max(1);
        let now = env.clock.now().unix_timestamp();
        let last = bb_db::repo::settings::get_state(&mut conn, STATE_AGE_PROMOTION)
            .await?
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        if now - last >= i64::from(hours) * 3600 {
            let promoted =
                bb_db::queue::promote_aged(&mut conn, hours, priority::AGE_PROMOTION_CAP).await?;
            bb_db::repo::settings::set_state(&mut conn, STATE_AGE_PROMOTION, &json!(now)).await?;
            if promoted > 0 {
                tracing::info!(promoted, "old ready jobs gained priority");
            }
        }
        Ok(())
    }
    .await;
    if let Err(e) = result {
        tracing::warn!(error = %e, "scheduler tick failed");
    }
}
