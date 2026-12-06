//! `/healthz`, `/readyz` and `/metrics` on `worker.health_bind`.

use std::sync::Arc;

use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;

use crate::supervisor::Shared;

/// Serves until shutdown. A bind failure is logged and does not stop the
/// worker (the queue still drains; only probes and scraping are lost).
pub async fn serve(shared: Arc<Shared>) {
    let bind = shared.env.cfg.worker.health_bind.clone();
    let app = Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/metrics", get(metrics_text))
        .with_state(shared.clone());
    let listener = match tokio::net::TcpListener::bind(&bind).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(bind = %bind, error = %e, "cannot bind the health endpoint");
            return;
        }
    };
    tracing::info!(bind = %bind, "health endpoint listening");
    let stop = shared.clone();
    if let Err(e) = axum::serve(listener, app)
        .with_graceful_shutdown(async move { stop.stopped().await })
        .await
    {
        tracing::error!(error = %e, "health endpoint stopped");
    }
}

async fn healthz() -> &'static str {
    "ok"
}

/// Ready = the database answers. Model servers are deliberately not part of
/// readiness: a missing model leaves a queue idle, it does not stop the
/// worker.
async fn readyz(State(shared): State<Arc<Shared>>) -> impl IntoResponse {
    if shared.stopping() {
        return (StatusCode::SERVICE_UNAVAILABLE, "stopping".to_owned());
    }
    match bb_db::pool::ping(&shared.env.pool).await {
        Ok(()) => (StatusCode::OK, "ready".to_owned()),
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, format!("database: {e}")),
    }
}

async fn metrics_text(State(shared): State<Arc<Shared>>) -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        shared.telemetry.render_metrics(),
    )
}
