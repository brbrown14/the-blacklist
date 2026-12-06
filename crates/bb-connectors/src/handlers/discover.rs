//! `crawl.discover`: expands a seed (dump, listing, query, feed, entity)
//! into fetch jobs. The connector does the expanding; this handler enqueues
//! what it returns, in one transaction.

use std::sync::Arc;

use async_trait::async_trait;
use bb_core::jobs::{CrawlDiscover, JobOutcome, Seed};
use bb_core::Result;
use bb_db::queue::{JobCtx, JobHandler};
use bb_db::repo;
use serde::Serialize;

use crate::connector::DiscoverCtx;
use crate::handlers::{enqueue_discover, enqueue_fetch, outcome_of, parse};
use crate::Ingest;

/// Handler of `crawl.discover`.
#[derive(Debug, Clone)]
pub struct DiscoverHandler {
    ingest: Arc<Ingest>,
}

/// What one discovery did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DiscoverSummary {
    /// References returned by the connector.
    pub refs: usize,
    /// Fetch jobs enqueued (new ones only).
    pub enqueued: u64,
    /// Leads written as tips.
    pub leads: usize,
    /// Records written directly (dump imports).
    pub records_written: u64,
    /// A continuation job was enqueued.
    pub continued: bool,
}

impl DiscoverHandler {
    /// Builds the handler.
    #[must_use]
    pub fn new(ingest: Arc<Ingest>) -> Self {
        Self { ingest }
    }
}

#[async_trait]
impl JobHandler for DiscoverHandler {
    type Payload = CrawlDiscover;

    async fn handle(&self, ctx: &JobCtx, payload: CrawlDiscover) -> JobOutcome {
        match run(
            &self.ingest,
            &payload.connector,
            payload.seed,
            ctx.priority,
            Some(ctx),
        )
        .await
        {
            Ok(summary) => {
                tracing::info!(connector = %payload.connector, refs = summary.refs, enqueued = summary.enqueued, "discovery done");
                JobOutcome::Done
            }
            Err(e) => outcome_of(ctx, &e).await,
        }
    }
}

/// Seed as stored in `crawl_feed.seed`: a dump seed without its checkpoint.
fn feed_seed_json(seed: &Seed) -> Result<serde_json::Value> {
    let plain = match seed {
        Seed::Dump { file, .. } => Seed::Dump {
            file: file.clone(),
            checkpoint: None,
        },
        other => other.clone(),
    };
    Ok(serde_json::to_value(&plain)?)
}

/// Runs one discovery. Also used by `bb-cli crawl seed --now`.
pub async fn run(
    ingest: &Arc<Ingest>,
    connector_name: &str,
    seed: Seed,
    priority: i16,
    job: Option<&JobCtx>,
) -> Result<DiscoverSummary> {
    let env = &ingest.env;
    let connector = ingest.registry.enabled(connector_name)?;
    let ctx = DiscoverCtx {
        ingest: Arc::clone(ingest),
        connector: connector.name().to_owned(),
        job: job.cloned(),
    };
    let seed_json = feed_seed_json(&seed)?;
    let discovery = match connector.discover(&ctx, seed).await {
        Ok(d) => d,
        Err(e) => {
            if !matches!(e, bb_core::Error::RateLimited { .. }) {
                let mut conn = bb_db::acquire(&env.pool).await?;
                let status: String = format!("error: {e}").chars().take(200).collect();
                repo::crawl::feed_result(&mut conn, connector.name(), &seed_json, &status).await?;
            }
            return Err(e);
        }
    };
    let mut summary = DiscoverSummary {
        refs: discovery.refs.len(),
        records_written: discovery.records_written,
        ..DiscoverSummary::default()
    };
    let mut tx = bb_db::begin(&env.pool).await?;
    for r in &discovery.refs {
        if !ingest.registry.is_enabled(&r.connector) {
            continue;
        }
        let Some(target) = ingest.registry.get(&r.connector) else {
            continue;
        };
        let tier = match r.entity_id {
            Some(id) => repo::crawl::published_tier(&mut tx, id).await?,
            None => None,
        };
        if !target.accept_ref(&r.fetch_ref, tier) {
            continue;
        }
        if enqueue_fetch(
            &mut tx,
            &r.connector,
            &r.fetch_ref,
            r.entity_id,
            r.priority,
            None,
        )
        .await?
        {
            summary.enqueued += 1;
        }
    }
    summary.leads = parse::write_leads(&mut tx, connector.name(), &discovery.leads, None).await?;
    if let Some(next) = &discovery.next {
        summary.continued = enqueue_discover(&mut tx, connector.name(), next, priority).await?;
    }
    repo::crawl::feed_result(&mut tx, connector.name(), &seed_json, "ok").await?;
    bb_db::commit(tx).await?;
    metrics::counter!("bb_discover_refs_total", "connector" => connector.name())
        .increment(summary.enqueued);
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dump_seed_is_stored_without_checkpoint() {
        let with = Seed::Dump {
            file: "artist.tar.xz".into(),
            checkpoint: Some(serde_json::json!({"records_done": 5})),
        };
        let without = Seed::Dump {
            file: "artist.tar.xz".into(),
            checkpoint: None,
        };
        assert_eq!(
            feed_seed_json(&with).unwrap(),
            feed_seed_json(&without).unwrap()
        );
    }
}
