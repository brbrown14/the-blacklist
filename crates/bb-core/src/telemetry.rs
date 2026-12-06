//! Logging and metrics initialisation (observability contract in
//! `cross-cutting-contracts.md`; catalogue in
//! `docs/08-ops-legal-trust/observability.md`).
//!
//! - Logs are JSON to stdout. No personal data beyond entity IDs; never log
//!   fetched page bodies, contact e-mails or raw IP addresses.
//! - Metrics are Prometheus text, rendered by the binary on `GET /metrics`.

use std::time::Duration;

use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use tracing_subscriber::EnvFilter;

use crate::config::{LogFormat, TelemetryConfig};
use crate::error::{Error, Result};

/// Handle returned by [`init`].
#[derive(Clone)]
pub struct Telemetry {
    metrics: PrometheusHandle,
}

impl std::fmt::Debug for Telemetry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Telemetry")
    }
}

impl Telemetry {
    /// Prometheus exposition text for `GET /metrics`.
    #[must_use]
    pub fn render_metrics(&self) -> String {
        self.metrics.render()
    }

    /// Spawns the periodic upkeep task that keeps histogram memory bounded.
    /// Call once from inside the Tokio runtime.
    pub fn spawn_upkeep(&self) {
        let handle = self.metrics.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(30));
            loop {
                tick.tick().await;
                handle.run_upkeep();
            }
        });
    }
}

/// Installs the global tracing subscriber and the metrics recorder. Call once
/// at process start.
pub fn init(service: &'static str, cfg: &TelemetryConfig) -> Result<Telemetry> {
    init_to(service, cfg, false)
}

/// As [`init`], with logs on stderr: for the CLI, whose stdout is its output
/// (`--json` promises that the last stdout line is one JSON value).
pub fn init_stderr(service: &'static str, cfg: &TelemetryConfig) -> Result<Telemetry> {
    init_to(service, cfg, true)
}

fn init_to(service: &'static str, cfg: &TelemetryConfig, stderr: bool) -> Result<Telemetry> {
    let filter = EnvFilter::try_new(&cfg.log_level).unwrap_or_else(|_| EnvFilter::new("info"));
    let res = match (cfg.log_format, stderr) {
        (LogFormat::Json, false) => tracing_subscriber::fmt()
            .json()
            .with_current_span(true)
            .with_span_list(false)
            .with_env_filter(filter)
            .try_init(),
        (LogFormat::Json, true) => tracing_subscriber::fmt()
            .json()
            .with_current_span(true)
            .with_span_list(false)
            .with_writer(std::io::stderr)
            .with_env_filter(filter)
            .try_init(),
        (LogFormat::Pretty, false) => tracing_subscriber::fmt().with_env_filter(filter).try_init(),
        (LogFormat::Pretty, true) => tracing_subscriber::fmt()
            .with_writer(std::io::stderr)
            .with_env_filter(filter)
            .try_init(),
    };
    if let Err(e) = res {
        return Err(Error::Internal(format!("tracing init: {e}")));
    }

    let metrics = PrometheusBuilder::new()
        .add_global_label("service", service)
        .install_recorder()
        .map_err(|e| Error::Internal(format!("metrics init: {e}")))?;

    metrics::gauge!("bb_build_info", "version" => crate::PIPELINE_VERSION).set(1.0);

    if let Some(endpoint) = &cfg.otlp_endpoint {
        tracing::warn!(
            endpoint,
            "telemetry.otlp_endpoint is set but OTLP export is not compiled into this build; traces stay in the logs"
        );
    }
    tracing::info!(
        service,
        version = crate::PIPELINE_VERSION,
        "telemetry initialised"
    );
    Ok(Telemetry { metrics })
}

/// A W3C `traceparent` value for a new root, carried in `job.trace_parent`
/// so a trace follows a document from fetch to assessment.
#[must_use]
pub fn new_trace_parent() -> String {
    // UUIDv7: the low 16 hex characters are random, which is what a span ID
    // needs; the full value is unique enough for a trace ID.
    let trace = uuid::Uuid::now_v7().simple().to_string();
    let span = uuid::Uuid::now_v7().simple().to_string();
    format!(
        "00-{trace}-{}-01",
        span.get(16..32).unwrap_or("0000000000000001")
    )
}

/// The trace ID part of a `traceparent`, for log correlation.
#[must_use]
pub fn trace_id(trace_parent: &str) -> Option<&str> {
    let mut parts = trace_parent.split('-');
    let _version = parts.next()?;
    let trace = parts.next()?;
    (trace.len() == 32).then_some(trace)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_parent_shape() {
        let tp = new_trace_parent();
        assert_eq!(tp.len(), 55);
        assert_eq!(trace_id(&tp).map(str::len), Some(32));
        assert!(trace_id("garbage").is_none());
    }
}
