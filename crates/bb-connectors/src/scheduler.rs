//! The crawl scheduler (`docs/02-ingestion-connectors/crawl-scheduler.md`):
//! re-crawl intervals, the crawl-priority score, and the tick that turns due
//! `crawl_state` rows, due `crawl_feed` rows and backfill candidates into
//! jobs.

use bb_core::enums::EntityKind;
use bb_core::ids::EntityId;
use bb_core::jobs::{priority, FetchRef, Seed};
use bb_core::{Error, Result};
use bb_db::repo;
use bb_db::Env;
use time::{Duration, OffsetDateTime};

use crate::connector::{Backfill, Connector};
use crate::handlers::{enqueue_discover, enqueue_fetch, PRIORITY_FEED};
use crate::Ingest;

/// Due rows looked at per tick.
const DUE_LIMIT: i64 = 500;
/// How long a queued pair is held back from the next ticks.
const QUEUED_HOLD_HOURS: i64 = 6;
/// Unassessed entities below this score are not re-crawled on schedule.
pub const MIN_RECRAWL_SCORE: f32 = 0.15;
/// Days such a re-crawl is postponed by.
const POSTPONE_DAYS: i32 = 30;
/// Out-of-scope entities are backfilled only at or above this score.
// DEVIATION: the doc ties out-of-scope backfill to "one hop from a flagged
// entity"; the proximity term of the score (0.40 × ≥ 0.4 × 0.5 = 0.08 … 0.4)
// is used as the stand-in, with this floor.
pub const OUT_OF_SCOPE_MIN_SCORE: f32 = 0.25;
/// Highest priority of the backfill band.
const BACKFILL_BAND_MAX: i16 = 39;

/// Base re-crawl interval in days for a published tier.
#[must_use]
pub fn base_interval_days(tier: Option<i16>) -> f64 {
    match tier {
        Some(t) if t >= 3 => 7.0,
        Some(1 | 2) => 30.0,
        Some(_) => 90.0,
        None => 180.0,
    }
}

/// Re-crawl interval of a connector for an entity of the given tier, or
/// `None` when the connector is not re-crawled per entity.
#[must_use]
pub fn recrawl_interval(connector: &dyn Connector, tier: Option<i16>) -> Option<Duration> {
    let mult = connector.interval_multiplier(tier)?;
    let mut days = base_interval_days(tier) * mult;
    if let Some(cap) = connector.interval_cap_days(tier) {
        days = days.min(cap);
    }
    Some(Duration::seconds_f64(days.max(0.25) * 86_400.0))
}

/// Interval with ±10 % jitter; `roll` is uniform in `[0, 1)`.
#[must_use]
pub fn jittered(interval: Duration, roll: f64) -> Duration {
    Duration::seconds_f64(interval.as_seconds_f64() * (0.9 + 0.2 * roll.clamp(0.0, 1.0)))
}

/// Delay before the next try after `failures` failures in a row:
/// `min(interval, 1 h × 4^failures)`.
#[must_use]
pub fn failure_backoff(interval: Duration, failures: i16) -> Duration {
    let exp = u32::try_from(failures.clamp(0, 8)).unwrap_or(0);
    let secs = 3600.0 * 4f64.powi(i32::try_from(exp).unwrap_or(8));
    Duration::seconds_f64(secs.min(interval.as_seconds_f64()))
}

/// Job priority of a scheduled re-crawl.
#[must_use]
pub fn due_priority(tier: Option<i16>) -> i16 {
    match tier {
        Some(t) if t >= 3 => 50,
        Some(1 | 2) => 40,
        _ => priority::SCHEDULED,
    }
}

/// Job priority of a backfill fetch: `10 + round(29 × score)`.
#[must_use]
pub fn backfill_priority(score: f32) -> i16 {
    let s = f64::from(score.clamp(0.0, 1.0));
    priority::BACKFILL_MIN + i16::try_from((29.0 * s).round() as i64).unwrap_or(0)
}

/// Weight of a flagged entity in the proximity term.
#[must_use]
pub fn tier_weight(tier: i16) -> f32 {
    match tier {
        4 => 1.0,
        3 => 0.8,
        1 => 0.5,
        2 => 0.4,
        _ => 0.0,
    }
}

/// Demand term: `min(1, ln(1 + demand) / ln(501))`.
#[must_use]
pub fn demand_term(search_demand: i32) -> f32 {
    let d = f64::from(search_demand.max(0));
    ((1.0 + d).ln() / 501f64.ln()).min(1.0) as f32
}

/// Staleness term: 1 when never crawled, else `min(1, age / interval)`.
#[must_use]
pub fn staleness_term(
    oldest_fetch: Option<OffsetDateTime>,
    now: OffsetDateTime,
    interval_days: f64,
) -> f32 {
    match oldest_fetch {
        None => 1.0,
        Some(at) => {
            let age_days = (now - at).as_seconds_f64() / 86_400.0;
            (age_days / interval_days.max(0.01)).clamp(0.0, 1.0) as f32
        }
    }
}

/// Coverage term: share of applicable connectors never fetched.
#[must_use]
pub fn coverage_term(fetched: i64, applicable: usize) -> f32 {
    if applicable == 0 {
        return 0.0;
    }
    let done = (fetched.max(0) as f64).min(applicable as f64);
    (1.0 - done / applicable as f64) as f32
}

/// `0.40·P + 0.30·D + 0.20·S + 0.10·C`.
#[must_use]
pub fn priority_score(proximity: f32, demand: f32, staleness: f32, coverage: f32) -> f32 {
    (0.40 * proximity + 0.30 * demand + 0.20 * staleness + 0.10 * coverage).clamp(0.0, 1.0)
}

/// The entity-only reference used for scheduled and backfill fetches.
#[must_use]
pub fn entity_ref(kind: EntityKind) -> FetchRef {
    FetchRef {
        kind,
        external_id: None,
        url: None,
        hint: None,
    }
}

/// Requests per hour the backfill of one connector may add.
async fn hourly_budget(
    ingest: &Ingest,
    conn: &mut bb_db::Conn,
    connector: &dyn Connector,
) -> Result<i64> {
    let cfg = &ingest.env.cfg;
    let mut per_hour: i64 = match connector.primary_domain() {
        Some(domain) => match repo::source::get_domain(conn, domain).await? {
            Some(d) => {
                if !d.enabled || d.blocked_until.is_some_and(|u| u > ingest.env.clock.now()) {
                    return Ok(0);
                }
                let by_delay = 3_600_000 / i64::from(d.min_delay_ms.max(1));
                match d.daily_cap {
                    Some(cap) => by_delay.min(i64::from(cap) / 24),
                    None => by_delay,
                }
            }
            None => 3_600_000 / i64::try_from(cfg.fetch.default_delay_ms.max(1)).unwrap_or(1000),
        },
        None => 60,
    };
    if let Some(cap) = cfg
        .connectors
        .get(connector.name())
        .and_then(|c| c.daily_cap)
    {
        per_hour = per_hour.min(i64::from(cap) / 24);
    }
    Ok(per_hour.clamp(0, 5000))
}

/// One scheduler tick: enqueues due re-crawls, due feeds and the backfill
/// top-up. Returns the number of jobs enqueued. Safe to call from several
/// processes: every enqueue is de-duplicated and every row is pushed forward
/// in the same transaction as its job.
pub async fn tick(env: &Env) -> Result<u64> {
    let ingest = Ingest::shared(env)?;
    let now = env.clock.now();
    let mut enqueued: u64 = 0;
    let mut conn = bb_db::acquire(&env.pool).await?;

    repo::crawl::postpone_low_priority(&mut conn, now, MIN_RECRAWL_SCORE, POSTPONE_DAYS).await?;

    // 1. Due re-crawls.
    let hold = now + Duration::hours(QUEUED_HOLD_HOURS);
    for due in repo::crawl::due_states(&mut conn, now, DUE_LIMIT).await? {
        let entity = EntityId(due.entity_id);
        let kind: EntityKind = match due.kind.parse() {
            Ok(k) => k,
            Err(e) => {
                let e: Error = e;
                tracing::warn!(error = %e, "crawl_state row with an unknown entity kind");
                continue;
            }
        };
        let usable = ingest
            .registry
            .get(&due.connector)
            .is_some_and(|c| c.applies_to(kind))
            && ingest.registry.is_enabled(&due.connector);
        let mut tx = bb_db::begin(&env.pool).await?;
        if usable
            && enqueue_fetch(
                &mut tx,
                &due.connector,
                &entity_ref(kind),
                Some(entity),
                due_priority(due.tier),
                None,
            )
            .await?
        {
            enqueued += 1;
        }
        // Disabled connectors are held back too, so they do not fill every
        // tick's window.
        repo::crawl::mark_queued(&mut tx, entity, &due.connector, hold).await?;
        bb_db::commit(tx).await?;
    }

    // 2. Due feeds.
    for feed in repo::crawl::due_feeds(&mut conn, now, 200).await? {
        if !ingest.registry.is_enabled(&feed.connector) {
            continue;
        }
        let seed: Seed = match serde_json::from_value(feed.seed.clone()) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(feed = %feed.id, error = %e, "crawl_feed seed does not parse");
                continue;
            }
        };
        let prio = if matches!(seed, Seed::Dump { .. }) {
            crate::handlers::PRIORITY_DUMP
        } else {
            PRIORITY_FEED
        };
        let mut tx = bb_db::begin(&env.pool).await?;
        if enqueue_discover(&mut tx, &feed.connector, &seed, prio).await? {
            enqueued += 1;
        }
        repo::crawl::feed_enqueued(&mut tx, feed.id, now).await?;
        bb_db::commit(tx).await?;
    }

    // 3. Backfill top-up: keep about one hour of work per connector queued.
    for connector in ingest.registry.all_enabled() {
        let id_source = match connector.backfill() {
            Backfill::None => continue,
            Backfill::AnyEntity => None,
            Backfill::WithExternalId(source) => Some(source),
        };
        let budget = hourly_budget(&ingest, &mut conn, connector.as_ref()).await?;
        let waiting =
            repo::crawl::count_ready_fetch(&mut conn, connector.name(), BACKFILL_BAND_MAX).await?;
        let room = budget - waiting;
        if room <= 0 {
            continue;
        }
        let kinds: Vec<String> = EntityKind::ALL
            .iter()
            .filter(|k| connector.applies_to(**k))
            .map(|k| k.as_str().to_owned())
            .collect();
        let candidates = repo::crawl::backfill_candidates(
            &mut conn,
            connector.name(),
            &kinds,
            id_source,
            OUT_OF_SCOPE_MIN_SCORE,
            room,
        )
        .await?;
        for c in candidates {
            let Ok(kind) = c.kind.parse::<EntityKind>() else {
                continue;
            };
            let entity = EntityId(c.entity_id);
            let mut tx = bb_db::begin(&env.pool).await?;
            if enqueue_fetch(
                &mut tx,
                connector.name(),
                &entity_ref(kind),
                Some(entity),
                backfill_priority(c.crawl_priority),
                None,
            )
            .await?
            {
                enqueued += 1;
            }
            repo::crawl::mark_queued(&mut tx, entity, connector.name(), hold).await?;
            bb_db::commit(tx).await?;
        }
    }

    metrics::counter!("bb_crawl_scheduled_total").increment(enqueued);
    Ok(enqueued)
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn intervals() {
        assert!((base_interval_days(Some(4)) - 7.0).abs() < f64::EPSILON);
        assert!((base_interval_days(Some(2)) - 30.0).abs() < f64::EPSILON);
        assert!((base_interval_days(Some(0)) - 90.0).abs() < f64::EPSILON);
        assert!((base_interval_days(None) - 180.0).abs() < f64::EPSILON);
    }

    #[test]
    fn backoff_is_capped_by_the_interval() {
        let week = Duration::days(7);
        assert_eq!(failure_backoff(week, 0), Duration::hours(1));
        assert_eq!(failure_backoff(week, 1), Duration::hours(4));
        assert_eq!(failure_backoff(week, 2), Duration::hours(16));
        assert_eq!(failure_backoff(week, 6), week);
    }

    #[test]
    fn jitter_stays_in_band() {
        let d = Duration::days(10);
        assert_eq!(jittered(d, 0.0), Duration::days(9));
        assert!(jittered(d, 0.999) < Duration::days(11) + Duration::seconds(1));
    }

    #[test]
    fn priorities() {
        assert_eq!(backfill_priority(0.0), 10);
        assert_eq!(backfill_priority(1.0), 39);
        assert_eq!(due_priority(Some(4)), 50);
        assert_eq!(due_priority(Some(1)), 40);
        assert_eq!(due_priority(None), 30);
    }

    #[test]
    fn score_terms() {
        assert!((demand_term(500) - 1.0).abs() < 1e-6);
        assert!(demand_term(0).abs() < 1e-6);
        let now = datetime!(2026-06-01 00:00:00 UTC);
        assert!((staleness_term(None, now, 30.0) - 1.0).abs() < 1e-6);
        assert!((staleness_term(Some(now - Duration::days(15)), now, 30.0) - 0.5).abs() < 1e-6);
        assert!((coverage_term(1, 4) - 0.75).abs() < 1e-6);
        assert!((priority_score(1.0, 1.0, 1.0, 1.0) - 1.0).abs() < 1e-6);
        assert!((priority_score(1.0, 0.0, 0.0, 0.0) - 0.40).abs() < 1e-6);
    }
}
