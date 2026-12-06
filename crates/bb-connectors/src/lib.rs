//! Ingestion: the fetch layer, one connector module per source, and the crawl
//! scheduler.

#![forbid(unsafe_code)]

pub mod connector;
pub mod dump;
pub mod fetch;
pub mod handlers;
pub mod html;
pub mod ops;
pub mod scheduler;
pub mod seed;
pub mod sources;
pub mod terms;
pub mod writer;
pub mod xml;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bb_core::config::Config;
use bb_core::jobs::kind;
use bb_core::Result;
use bb_db::queue::{HandlerRegistry, Periodic};
use bb_db::Env;

use crate::connector::ConnectorRegistry;
use crate::fetch::{ConnectorAccess, Fetcher};
use crate::terms::TermSet;

/// Everything the ingestion handlers share: the environment, the connector
/// registry, the one fetch layer (its rate-limit state is per process, which
/// is why the `fetch` queue has one consumer, ADR I-06) and the trigger
/// terms.
#[derive(Debug)]
pub struct Ingest {
    /// Process environment.
    pub env: Env,
    /// Connectors by name.
    pub registry: ConnectorRegistry,
    /// The fetch layer.
    pub fetcher: Arc<Fetcher>,
    /// Lexicon trigger terms, refreshed by `maint.crawl_priority`.
    pub terms: TermSet,
}

static SHARED: Mutex<Option<Arc<Ingest>>> = Mutex::new(None);

/// Whether a connector's required secret is configured.
fn has_credentials(cfg: &Config, secret: Option<&'static str>) -> bool {
    let s = &cfg.secrets;
    match secret {
        None => true,
        Some("discogs_token") => !s.discogs_token.is_placeholder(),
        Some("lastfm_key") => !s.lastfm_key.is_placeholder(),
        Some("reddit") => {
            !s.reddit_client_id.is_placeholder() && !s.reddit_client_secret.is_placeholder()
        }
        Some("bluesky") => {
            !s.bluesky_handle.is_placeholder() && !s.bluesky_app_password.is_placeholder()
        }
        Some(_) => false,
    }
}

impl Ingest {
    /// Builds the shared state.
    pub fn build(env: &Env) -> Result<Self> {
        let terms = TermSet::builtin();
        let registry = ConnectorRegistry::build(&env.cfg, &terms);
        let access: Vec<ConnectorAccess> = registry
            .all()
            .iter()
            .map(|c| ConnectorAccess {
                name: c.name(),
                surface: c.api_surface(),
                enabled: registry.is_enabled(c.name()),
                has_credentials: has_credentials(&env.cfg, c.required_secret()),
                daily_cap: env.cfg.connectors.get(c.name()).and_then(|cc| cc.daily_cap),
            })
            .collect();
        let fetcher = Arc::new(Fetcher::new(env, access)?);
        Ok(Self {
            env: env.clone(),
            registry,
            fetcher,
            terms,
        })
    }

    /// The process-wide instance, built on first use. Handlers, the
    /// scheduler and the CLI operations must share one fetch layer.
    pub fn shared(env: &Env) -> Result<Arc<Self>> {
        let mut guard = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = guard.as_ref() {
            return Ok(Arc::clone(existing));
        }
        let built = Arc::new(Self::build(env)?);
        *guard = Some(Arc::clone(&built));
        Ok(built)
    }
}

/// Registers the handlers of every job kind this crate owns.
pub fn register_handlers(reg: &mut HandlerRegistry, env: &Env) -> Result<()> {
    let ingest = Ingest::shared(env)?;
    reg.register(
        kind::CRAWL_DISCOVER,
        handlers::discover::DiscoverHandler::new(Arc::clone(&ingest)),
    );
    reg.register(
        kind::CRAWL_FETCH,
        handlers::fetch::FetchHandler::new(Arc::clone(&ingest)),
    );
    reg.register(
        kind::DOC_PARSE,
        handlers::parse::ParseHandler::new(Arc::clone(&ingest)),
    );
    reg.register(
        kind::MAINT_CRAWL_PRIORITY,
        handlers::maint::CrawlPriority::new(Arc::clone(&ingest)),
    );
    reg.register(
        kind::MAINT_DEMAND_DECAY,
        handlers::maint::DemandDecay::new(Arc::clone(&ingest)),
    );
    reg.register(
        kind::MAINT_ROBOTS_REFRESH,
        handlers::maint::RobotsRefresh::new(Arc::clone(&ingest)),
    );
    reg.register(
        kind::MAINT_DRIFT_CANARY,
        handlers::maint::DriftCanary::new(Arc::clone(&ingest)),
    );
    reg.register(
        kind::MAINT_SNAPSHOT_EVICT,
        handlers::maint::SnapshotEvict::new(Arc::clone(&ingest)),
    );
    reg.register(
        kind::MAINT_SNAPSHOT_GC,
        handlers::maint::SnapshotGc::new(ingest),
    );
    Ok(())
}

/// The periodic maintenance jobs of this crate.
#[must_use]
pub fn periodic_jobs(_cfg: &Config) -> Vec<Periodic> {
    const HOUR: u64 = 3600;
    vec![
        Periodic::maint(kind::MAINT_CRAWL_PRIORITY, Duration::from_secs(HOUR)),
        Periodic::maint(kind::MAINT_DEMAND_DECAY, Duration::from_secs(24 * HOUR)),
        Periodic::maint(kind::MAINT_ROBOTS_REFRESH, Duration::from_secs(6 * HOUR)),
        Periodic::maint(kind::MAINT_DRIFT_CANARY, Duration::from_secs(24 * HOUR)),
        Periodic::maint(kind::MAINT_SNAPSHOT_EVICT, Duration::from_secs(HOUR)),
        Periodic::maint(kind::MAINT_SNAPSHOT_GC, Duration::from_secs(7 * 24 * HOUR)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periodic_kinds_are_unique() {
        let jobs = periodic_jobs(&Config::default());
        let mut kinds: Vec<&str> = jobs.iter().map(|p| p.kind).collect();
        kinds.sort_unstable();
        kinds.dedup();
        assert_eq!(kinds.len(), 6);
    }
}
