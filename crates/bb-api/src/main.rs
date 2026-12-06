//! The Blacklist HTTP server: public `/api/v1` and admin `/admin/api/v1`.
//!
//! One process, two routers, two database roles (`state.rs`). Unless
//! `api.single_host` is set, each router answers on its own hostname only.
//!
//! `bb-api --openapi` prints the public `OpenAPI` document and exits without
//! reading the configuration or connecting to anything.

#![forbid(unsafe_code)]

mod admin;
mod auth;
mod clientip;
mod contact;
mod entropy;
mod error;
mod middleware;
mod openapi;
mod public;
mod state;

use std::net::SocketAddr;

use anyhow::Context;
use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;
use tower_http::compression::CompressionLayer;

use crate::middleware::GlobalCtx;
use crate::state::AppState;

/// `GET /healthz`: the process is alive.
async fn healthz() -> Response {
    no_store((StatusCode::OK, Json(json!({"status": "ok"}))).into_response())
}

/// `GET /readyz`: Postgres is reachable with both roles and the schema is at
/// the version this binary expects. A failure names the check, not the cause.
async fn readyz(State(state): State<AppState>) -> Response {
    let failing = if let Err(e) = bb_db::pool::ping(&state.public_pool).await {
        tracing::warn!(error = %e, "readiness: public pool");
        Some("postgres_public")
    } else if let Err(e) = bb_db::pool::ping(&state.admin_pool).await {
        tracing::warn!(error = %e, "readiness: admin pool");
        Some("postgres_admin")
    } else if state.cfg.database.skip_migration_check {
        None
    } else if let Err(e) = bb_db::pool::check_migrations(&state.admin_pool).await {
        tracing::warn!(error = %e, "readiness: migrations");
        Some("migrations")
    } else {
        None
    };
    let resp = match failing {
        None => (StatusCode::OK, Json(json!({"status": "ok"}))).into_response(),
        Some(check) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"status": "unavailable", "check": check})),
        )
            .into_response(),
    };
    no_store(resp)
}

/// `GET /metrics`: Prometheus exposition text. The host gate keeps it off
/// the public and admin hostnames.
async fn metrics_text(State(state): State<AppState>) -> Response {
    let mut resp = state.telemetry.render_metrics().into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
    );
    no_store(resp)
}

fn no_store(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// The whole application: both routers, the operational endpoints and the
/// global middleware.
fn app(state: &AppState, public_state: public::PublicState) -> Router {
    let ctx = GlobalCtx {
        cfg: state.cfg.clone(),
    };
    let ops = Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/metrics", get(metrics_text))
        .with_state(state.clone());
    // Layers run outermost-last: request context, compression, problem
    // documents, security headers, host gate, then the routes. The public
    // router carries its own timeout, rate limits and body limit; the admin
    // router sets its own.
    Router::new()
        .merge(public::router(public_state))
        .merge(crate::admin::router(state.clone()))
        .merge(ops)
        .fallback(middleware::not_found)
        .layer(from_fn_with_state(ctx.clone(), middleware::host_gate))
        .layer(from_fn_with_state(ctx.clone(), middleware::security_headers))
        .layer(from_fn_with_state(ctx, middleware::problem_type_layer))
        // UNVERIFIED: tower-http 0.6 `CompressionLayer::new()` enables every
        // algorithm compiled in; the workspace enables gzip only.
        .layer(CompressionLayer::new())
        .layer(from_fn(middleware::request_context))
}

/// Resolves on SIGTERM or ctrl-c.
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            tracing::warn!(error = %e, "cannot listen for ctrl-c");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(e) => {
                tracing::warn!(error = %e, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
    tracing::info!("shutdown signal received; draining connections");
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    if std::env::args().skip(1).any(|a| a == "--openapi") {
        let doc = serde_json::to_string_pretty(&openapi::document(""))
            .context("serialising the OpenAPI document")?;
        println!("{doc}");
        return Ok(());
    }

    let cfg = bb_core::Config::load().context("loading configuration")?;
    // `Config::load` leaves `[api]`, `[oidc]` and `[admin]` unchecked so that
    // the worker and the CLI do not need those secrets; the API does.
    cfg.validate_api()
        .context("validating the API configuration")?;
    let telemetry =
        bb_core::telemetry::init("bb-api", &cfg.telemetry).context("initialising telemetry")?;
    let bind = cfg.api.bind.clone();
    let state = AppState::connect(cfg, telemetry)
        .await
        .context("connecting to the database and object store")?;
    state.telemetry.spawn_upkeep();

    let public_state = public::PublicState::new(state.clone());
    public::spawn_background(&public_state);
    let router = app(&state, public_state);

    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .with_context(|| format!("binding {bind}"))?;
    tracing::info!(
        bind = %bind,
        public_host = %state.cfg.api.public_host,
        admin_host = %state.cfg.api.admin_host,
        single_host = state.cfg.api.single_host,
        trusted_proxies = state.cfg.api.trusted_proxies,
        "bb-api listening"
    );
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .context("serving HTTP")?;
    tracing::info!("bb-api stopped");
    Ok(())
}
