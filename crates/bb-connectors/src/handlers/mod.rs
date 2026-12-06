//! Job handlers of the ingestion section and the enqueue helpers they share
//! with the scheduler and the CLI operations.

pub mod discover;
pub mod fetch;
pub mod maint;
pub mod parse;

use bb_core::ids::EntityId;
use bb_core::jobs::{
    kind, queue, CrawlDiscover, CrawlFetch, FetchRef, JobOutcome, JobPayload, Seed,
};
use bb_core::{Error, Result};
use bb_db::queue::{JobCtx, NewJob};
use bb_db::repo;
use bb_db::Conn;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

/// Priority of periodic feed discovery.
pub const PRIORITY_FEED: i16 = 35;
/// Priority of dump imports.
pub const PRIORITY_DUMP: i16 = 45;
/// Priority of follow-ups of documents about entities at tier 3 or 4.
pub const PRIORITY_FOLLOW_FLAGGED: i16 = 60;
/// Priority of fetches that fill in a stub entity.
pub const PRIORITY_STUB: i16 = 10;

/// De-duplication key of a fetch job. A reference with an external ID or a
/// URL uses the payload's own key; an entity-only reference (the scheduler's
/// "re-crawl this entity with this connector") is keyed by the entity, since
/// the payload key would be the same for every entity of a kind.
#[must_use]
pub fn fetch_dedup_key(
    connector: &str,
    fetch_ref: &FetchRef,
    entity_id: Option<EntityId>,
) -> String {
    match (
        fetch_ref.external_id.is_none() && fetch_ref.url.is_none(),
        entity_id,
    ) {
        (true, Some(id)) => format!("{}:{connector}:{id}", kind::CRAWL_FETCH),
        _ => format!("{}:{connector}:{}", kind::CRAWL_FETCH, fetch_ref.key()),
    }
}

/// De-duplication key of a discovery job.
#[must_use]
pub fn discover_dedup_key(connector: &str, seed: &Seed) -> String {
    match seed {
        Seed::Dump { file, .. } => format!("{}:dump:{connector}:{file}", kind::CRAWL_DISCOVER),
        other => {
            let json = serde_json::to_vec(other).unwrap_or_default();
            let digest = Sha256::digest(&json);
            format!(
                "{}:{connector}:{}",
                kind::CRAWL_DISCOVER,
                hex::encode(&digest[..12])
            )
        }
    }
}

/// Enqueues a `crawl.fetch` job. Returns `false` when a live job with the
/// same key exists.
pub async fn enqueue_fetch(
    conn: &mut Conn,
    connector: &str,
    fetch_ref: &FetchRef,
    entity_id: Option<EntityId>,
    priority: i16,
    run_at: Option<OffsetDateTime>,
) -> Result<bool> {
    let payload = CrawlFetch {
        v: 1,
        connector: connector.to_owned(),
        fetch_ref: fetch_ref.clone(),
        entity_id,
    };
    let job = NewJob {
        queue: queue::FETCH.to_owned(),
        kind: kind::CRAWL_FETCH.to_owned(),
        payload: serde_json::to_value(&payload)?,
        priority,
        run_at,
        dedup_key: Some(fetch_dedup_key(connector, fetch_ref, entity_id)),
        max_attempts: CrawlFetch::MAX_ATTEMPTS,
        trace_parent: None,
    };
    Ok(bb_db::queue::enqueue_raw(conn, job).await?.is_some())
}

/// Enqueues a `crawl.discover` job. Returns `false` when a live job with the
/// same key exists.
pub async fn enqueue_discover(
    conn: &mut Conn,
    connector: &str,
    seed: &Seed,
    priority: i16,
) -> Result<bool> {
    let payload = CrawlDiscover {
        v: 1,
        connector: connector.to_owned(),
        seed: seed.clone(),
    };
    let job = NewJob {
        queue: queue::FETCH.to_owned(),
        kind: kind::CRAWL_DISCOVER.to_owned(),
        payload: serde_json::to_value(&payload)?,
        priority,
        run_at: None,
        dedup_key: Some(discover_dedup_key(connector, seed)),
        max_attempts: CrawlDiscover::MAX_ATTEMPTS,
        trace_parent: None,
    };
    Ok(bb_db::queue::enqueue_raw(conn, job).await?.is_some())
}

/// Turns a handler error into a job outcome. A `RateLimited` error means
/// "wait": the job is put back at the time given without using up an
/// attempt, and the handler reports `Done` (the queue's `finish` then finds
/// nothing to update, because the row is no longer held).
pub async fn outcome_of(ctx: &JobCtx, err: &Error) -> JobOutcome {
    if let Error::RateLimited {
        retry_after_secs, ..
    } = err
    {
        let secs = retry_after_secs.unwrap_or(300).clamp(5, 86_400);
        // A little spread so that deferred jobs do not all wake together.
        let spread = fastrand::u64(0..=secs / 10 + 5);
        let run_at = ctx.clock.now()
            + time::Duration::seconds(i64::try_from(secs + spread).unwrap_or(86_400));
        let deferred = match bb_db::acquire(&ctx.pool).await {
            Ok(mut conn) => {
                repo::crawl::defer_job(&mut conn, ctx.job_id, &ctx.worker, run_at).await
            }
            Err(e) => Err(e),
        };
        match deferred {
            Ok(true) => {
                metrics::counter!("bb_fetch_deferred_total", "kind" => ctx.kind.clone())
                    .increment(1);
                return JobOutcome::Done;
            }
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, "could not defer job; falling back to a retry"),
        }
    }
    JobOutcome::from_error(err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bb_core::enums::EntityKind;

    #[test]
    fn dedup_keys() {
        let id = EntityId::new();
        let bare = FetchRef {
            kind: EntityKind::Band,
            external_id: None,
            url: None,
            hint: None,
        };
        assert_eq!(
            fetch_dedup_key("lastfm", &bare, Some(id)),
            format!("crawl.fetch:lastfm:{id}")
        );
        let with_id = FetchRef {
            kind: EntityKind::Band,
            external_id: Some("x".into()),
            url: None,
            hint: None,
        };
        assert_eq!(
            fetch_dedup_key("musicbrainz", &with_id, Some(id)),
            "crawl.fetch:musicbrainz:band:x:"
        );
        let a = discover_dedup_key(
            "news",
            &Seed::Feed {
                url: "https://a.example/feed".into(),
            },
        );
        let b = discover_dedup_key(
            "news",
            &Seed::Feed {
                url: "https://b.example/feed".into(),
            },
        );
        assert_ne!(a, b);
        let d = discover_dedup_key(
            "discogs",
            &Seed::Dump {
                file: "artists.xml.gz".into(),
                checkpoint: Some(serde_json::json!({"n": 1})),
            },
        );
        assert_eq!(d, "crawl.discover:dump:discogs:artists.xml.gz");
    }
}
