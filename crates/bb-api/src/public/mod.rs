//! The public router: `/api/v1/*`, the band HTML shell, `robots.txt` and the
//! sitemaps (`docs/06-public-api-web/`). It uses only the pool of role
//! `bb_api_public`.

pub mod bands;
pub mod cache;
pub mod challenge;
pub mod crypto;
pub mod cursor;
pub mod demand;
pub mod forms;
pub mod graph;
pub mod http;
pub mod identity;
pub mod meta;
pub mod ratelimit;
pub mod search;
pub mod seo;
pub mod sources;
pub mod validate;

use std::sync::Arc;
use std::time::Duration;

use axum::middleware::from_fn_with_state;
use axum::routing::{get, post};
use axum::Router;
use bb_db::repo::public::SearchHit;
use moka::future::Cache;

use crate::contact::ContactKey;
use crate::state::AppState;

/// State of the public router. Cheap to clone.
#[derive(Clone)]
pub struct PublicState {
    /// The shared core state (config, pools, clock, wording).
    pub app: AppState,
    /// Response cache.
    pub cache: Arc<cache::ResponseCache>,
    /// Ranked candidate lists of recent searches (30 s).
    pub search_hits: Cache<String, Arc<Vec<SearchHit>>>,
    /// Rate limiters.
    pub limits: Arc<ratelimit::Limits>,
    /// Proof-of-work challenge issuer and verifier.
    pub challenge: Arc<challenge::PowChallenge>,
    /// Cursor signer.
    pub cursors: Arc<cursor::CursorSigner>,
    /// Daily salt of the client hash.
    pub salt: Arc<identity::DailySalt>,
    /// Demand counters.
    pub demand: Arc<demand::DemandCounter>,
    /// Data key for dispute contact addresses.
    pub contact_key: Arc<ContactKey>,
    /// The SPA's `index.html`, the template of the band shell.
    pub shell: Arc<String>,
}

impl std::fmt::Debug for PublicState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PublicState").finish_non_exhaustive()
    }
}

impl PublicState {
    /// Builds the public state from the core state.
    #[must_use]
    pub fn new(app: AppState) -> Self {
        let api = &app.cfg.api;
        let secrets = &app.cfg.secrets;

        Self {
            cache: Arc::new(cache::ResponseCache::new(api)),
            search_hits: Cache::builder()
                .max_capacity(10_000)
                .time_to_live(Duration::from_secs(30))
                .build(),
            limits: Arc::new(ratelimit::Limits::from_config(&api.rate)),
            challenge: Arc::new(challenge::PowChallenge::new(
                api,
                &secrets.challenge_hmac_key,
            )),
            cursors: Arc::new(cursor::CursorSigner::from_secret(&secrets.cursor_key)),
            salt: Arc::new(identity::DailySalt::from_secret(&secrets.client_hash_key)),
            demand: Arc::new(demand::DemandCounter::new()),
            contact_key: Arc::new(ContactKey::from_secret(&secrets.contact_enc_key)),
            shell: Arc::new(seo::load_shell(&api.web_shell_dir)),
            app: app.clone(),
        }
    }

    /// Absolute origin of the public site.
    #[must_use]
    pub fn origin(&self) -> String {
        self.app.cfg.api.public_origin()
    }
}

/// The public router with its state and middleware applied. Paths are
/// absolute; mount it with `Router::merge`. It sets no fallback.
pub fn router(state: PublicState) -> Router {
    let api = Router::new()
        .route("/bands", get(search::search))
        .route("/bands/{id}", get(bands::band))
        .route("/bands/{id}/evidence", get(bands::evidence))
        .route("/bands/{id}/graph", get(graph::graph))
        .route("/bands/{id}/history", get(bands::history))
        .route(
            "/bands/{id}/request-analysis",
            post(forms::request_analysis),
        )
        .route("/disputes", post(forms::create_dispute))
        .route("/disputes/{public_ref}", get(forms::dispute_status))
        .route("/tips", post(forms::create_tip))
        .route("/sources/{doc_id}", get(sources::source))
        .route("/challenge", get(meta::challenge))
        .route("/meta", get(meta::meta))
        .route("/openapi.json", get(meta::openapi));
    let timeout_secs = state.app.cfg.api.request_timeout_secs;
    Router::new()
        .nest("/api/v1", api)
        .route("/band/{id}", get(seo::band_shell_bare))
        .route("/band/{id}/{slug}", get(seo::band_shell))
        .route("/robots.txt", get(seo::robots_txt))
        .route("/sitemap.xml", get(seo::sitemap_index))
        // `/sitemap-{n}.xml`: matched as one segment and parsed by the handler.
        .route("/{file}", get(seo::sitemap_chunk))
        .layer(from_fn_with_state(timeout_secs, crate::middleware::timeout))
        .layer(from_fn_with_state(state.clone(), ratelimit::rate_limit))
        .layer(from_fn_with_state(state.clone(), identity::identify))
        .with_state(state)
}

/// Starts the background tasks of the public router: the
/// `bb_public_invalidate` listener, the demand flusher and the limiter
/// pruner. Call once, inside the runtime.
pub fn spawn_background(state: &PublicState) {
    let s = state.clone();
    tokio::spawn(async move {
        loop {
            match bb_db::queue::Listener::connect(
                &s.app.public_pool,
                &[bb_db::channels::PUBLIC_INVALIDATE],
            )
            .await
            {
                Ok(mut listener) => {
                    // Notifications sent while disconnected are lost.
                    s.cache.invalidate_all();
                    loop {
                        match listener.recv().await {
                            Ok(n) => s.cache.apply_notification(&n.payload),
                            Err(e) => {
                                tracing::warn!(error = %e, "invalidation listener lost its connection");
                                break;
                            }
                        }
                    }
                }
                Err(e) => tracing::warn!(error = %e, "invalidation listener could not connect"),
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });

    let s = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(demand::FLUSH_SECS));
        loop {
            tick.tick().await;
            s.limits.prune();
            let (ids, counts) = s.demand.drain();
            if ids.is_empty() {
                continue;
            }
            let result = async {
                let mut conn = bb_db::acquire(&s.app.public_pool).await?;
                bb_db::repo::public::bump_search_demand(&mut conn, &ids, &counts).await
            }
            .await;
            if let Err(e) = result {
                tracing::warn!(error = %e, "demand flush failed; counts of this window are dropped");
            }
        }
    });
}
