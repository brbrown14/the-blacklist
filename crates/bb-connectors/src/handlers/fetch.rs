//! `crawl.fetch`: plan → fetch → snapshot → `source_doc` → `doc.parse`
//! (`docs/02-ingestion-connectors/README.md`, job flow).
//!
//! Idempotent: the snapshot key is the content hash, `source_doc` is unique
//! on `(url_canonical, content_hash)`, and `doc.parse` is de-duplicated by
//! document.

use std::sync::Arc;

use async_trait::async_trait;
use bb_core::enums::AccessBasis;
use bb_core::ids::{DocId, EntityId};
use bb_core::jobs::{CrawlFetch, DocParse, JobOutcome};
use bb_core::{Error, Result};
use bb_db::queue::{JobCtx, JobHandler};
use bb_db::repo;
use bb_db::repo::crawl::CrawlState;
use bb_db::repo::source::{DocInsert, NewDoc, SourceDoc};
use serde::Serialize;

use crate::connector::{
    Connector, DocRelation, FetchRequest, KnownIds, RawDoc, RequestRole, SnapshotPolicy,
};
use crate::fetch::snapshot::{self, Sidecar};
use crate::fetch::{canon, Conditional, FetchOutcome, Fetched};
use crate::handlers::{outcome_of, parse};
use crate::scheduler;
use crate::Ingest;

/// 404/410 answers in a row after which a pair is retired.
const GONE_RETIRE_AFTER: i16 = 3;

/// Handler of `crawl.fetch`.
#[derive(Debug, Clone)]
pub struct FetchHandler {
    ingest: Arc<Ingest>,
}

/// What one fetch job did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct FetchSummary {
    /// Requests planned.
    pub planned: usize,
    /// New document versions stored.
    pub stored: Vec<DocId>,
    /// Requests answered 304 or with an unchanged body.
    pub unchanged: usize,
    /// The primary request answered 404/410.
    pub gone: bool,
    /// Requests the gate refused, by reason.
    pub denied: Vec<String>,
    /// Leads written (ephemeral connectors).
    pub leads: usize,
}

impl FetchHandler {
    /// Builds the handler.
    #[must_use]
    pub fn new(ingest: Arc<Ingest>) -> Self {
        Self { ingest }
    }
}

#[async_trait]
impl JobHandler for FetchHandler {
    type Payload = CrawlFetch;

    async fn handle(&self, ctx: &JobCtx, payload: CrawlFetch) -> JobOutcome {
        match run(&self.ingest, &payload, ctx.priority, Some(ctx)).await {
            Ok(summary) => {
                tracing::debug!(connector = %payload.connector, stored = summary.stored.len(), unchanged = summary.unchanged, "fetch done");
                JobOutcome::Done
            }
            Err(e) => outcome_of(ctx, &e).await,
        }
    }
}

/// Runs one fetch. Also used by `bb-cli crawl url` / `crawl fetch --now`.
pub async fn run(
    ingest: &Arc<Ingest>,
    p: &CrawlFetch,
    priority: i16,
    ctx: Option<&JobCtx>,
) -> Result<FetchSummary> {
    let env = &ingest.env;
    let connector = ingest.registry.enabled(&p.connector)?;
    let (known, tier) = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        match p.entity_id {
            Some(id) => (
                KnownIds::load(&mut conn, id).await?,
                repo::crawl::published_tier(&mut conn, id).await?,
            ),
            None => (KnownIds::default(), None),
        }
    };
    if let Some(kind) = known.kind {
        if p.fetch_ref.external_id.is_none()
            && p.fetch_ref.url.is_none()
            && !connector.applies_to(kind)
        {
            return Err(Error::invalid(format!(
                "connector {} does not apply to a {kind}",
                connector.name()
            )));
        }
    }
    let requests = connector.plan(&p.fetch_ref, &known)?;
    let mut summary = FetchSummary {
        planned: requests.len(),
        ..FetchSummary::default()
    };
    if requests.is_empty() {
        // Nothing to ask this source about this entity (no usable ID).
        record_state(
            ingest,
            connector.as_ref(),
            p.entity_id,
            tier,
            "no_request",
            false,
        )
        .await?;
        return Ok(summary);
    }
    let mut result: Result<()> = Ok(());
    for req in &requests {
        if ctx.is_some_and(JobCtx::shutting_down) {
            result = Err(Error::upstream("worker", "shutting down"));
            break;
        }
        if let Err(e) = one_request(
            ingest,
            connector.as_ref(),
            p,
            req,
            priority,
            tier,
            &mut summary,
        )
        .await
        {
            result = Err(e);
            break;
        }
    }
    match result {
        Ok(()) => {
            let status = if summary.gone {
                "gone"
            } else if !summary.stored.is_empty() {
                "ok"
            } else if !summary.denied.is_empty() {
                "denied"
            } else {
                "unchanged"
            };
            record_state(
                ingest,
                connector.as_ref(),
                p.entity_id,
                tier,
                status,
                summary.gone,
            )
            .await?;
            Ok(summary)
        }
        Err(e) => {
            // Waiting is not a failure; everything else backs the pair off.
            if !matches!(e, Error::RateLimited { .. }) {
                record_failure(ingest, connector.as_ref(), p.entity_id, tier).await?;
            }
            Err(e)
        }
    }
}

async fn one_request(
    ingest: &Arc<Ingest>,
    connector: &dyn Connector,
    p: &CrawlFetch,
    req: &FetchRequest,
    priority: i16,
    tier: Option<i16>,
    summary: &mut FetchSummary,
) -> Result<()> {
    let env = &ingest.env;
    let canonical = match &req.store_canonical {
        Some(c) => c.clone(),
        None => canon::canonicalize(req.url.as_str())?.as_str().to_owned(),
    };
    let latest = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        repo::source::latest_for_url(&mut conn, &canonical).await?
    };
    let cond = match (&latest, req.conditional) {
        (Some(doc), true) if doc.etag.is_some() || doc.last_modified.is_some() => {
            Some(Conditional {
                etag: doc.etag.clone(),
                last_modified: doc.last_modified.clone(),
            })
        }
        _ => None,
    };
    match ingest
        .fetcher
        .get(connector.name(), req, cond.as_ref())
        .await?
    {
        FetchOutcome::Fetched(fetched) => {
            if connector.snapshot_policy() == SnapshotPolicy::Ephemeral {
                summary.leads += ephemeral(ingest, connector, p, req, &fetched).await?;
                return Ok(());
            }
            store(
                ingest,
                connector,
                p,
                req,
                *fetched,
                latest.as_ref(),
                priority,
                tier,
                summary,
            )
            .await
        }
        FetchOutcome::NotModified => {
            summary.unchanged += 1;
            if req.follow_unchanged {
                if let Some(doc) = &latest {
                    follow_stored(ingest, connector, p, req, doc, priority, tier).await?;
                }
            }
            Ok(())
        }
        FetchOutcome::Gone { .. } => {
            if req.role == RequestRole::Primary {
                summary.gone = true;
            }
            Ok(())
        }
        FetchOutcome::Denied { reason } => {
            summary.denied.push(reason.as_str().to_owned());
            Ok(())
        }
    }
}

/// Ephemeral connectors: parse in memory, keep only leads (ADR I-08).
async fn ephemeral(
    ingest: &Arc<Ingest>,
    connector: &dyn Connector,
    p: &CrawlFetch,
    req: &FetchRequest,
    fetched: &Fetched,
) -> Result<usize> {
    let raw = RawDoc {
        doc_id: DocId::new(),
        url: fetched.final_url.as_str().to_owned(),
        url_canonical: fetched.canonical.clone(),
        content_type: fetched.content_type.clone(),
        body: fetched.body.clone(),
        fetched_at: fetched.fetched_at,
        role: req.role,
        tag: req.tag.clone(),
        fetch_ref: Some(p.fetch_ref.clone()),
    };
    let recs = connector
        .parse(&raw)
        .map_err(|e| Error::upstream_fatal(connector.name(), e))?;
    let mut conn = bb_db::acquire(&ingest.env.pool).await?;
    parse::write_leads(&mut conn, connector.name(), &recs.leads, p.entity_id).await
}

#[allow(clippy::too_many_arguments)]
async fn store(
    ingest: &Arc<Ingest>,
    connector: &dyn Connector,
    p: &CrawlFetch,
    req: &FetchRequest,
    fetched: Fetched,
    latest: Option<&SourceDoc>,
    priority: i16,
    tier: Option<i16>,
    summary: &mut FetchSummary,
) -> Result<()> {
    let env = &ingest.env;
    let doc_id = DocId::new();
    let sidecar = Sidecar {
        requested_url: fetched.requested_url.clone(),
        final_url: fetched.final_url.as_str().to_owned(),
        redirects: fetched.redirects.clone(),
        status: fetched.status,
        headers: fetched.headers.clone(),
        basis: Some(fetched.basis),
        robots_hash: fetched.robots_hash.clone(),
        rendered: false,
        uploaded_by: None,
        reference: None,
        connector: connector.name().to_owned(),
        role: req.role,
        tag: req.tag.clone(),
        fetch_ref: Some(p.fetch_ref.clone()),
        entity_id: p.entity_id,
        priority: Some(priority),
    };
    if sidecar.noarchive() {
        // `X-Robots-Tag: noarchive`: the publisher asks for no stored copy.
        summary.denied.push("noarchive".to_owned());
        return Ok(());
    }
    let stored = snapshot::store(env.buckets.snapshots.as_ref(), &fetched.body).await?;
    if latest.is_some_and(|d| d.content_hash == stored.hash) {
        summary.unchanged += 1;
        if req.follow_unchanged {
            if let Some(doc) = latest {
                follow_body(
                    ingest,
                    connector,
                    p,
                    req,
                    doc,
                    fetched.body.clone(),
                    priority,
                    tier,
                )
                .await?;
            }
        }
        return Ok(());
    }
    // Objects first, rows second: a crash in between leaves an orphan
    // object for `maint.snapshot_gc`, never a row without its object.
    snapshot::put_sidecar(env.buckets.snapshots.as_ref(), doc_id, &sidecar).await?;
    let new = NewDoc {
        id: doc_id,
        url: req
            .store_url
            .clone()
            .unwrap_or_else(|| fetched.final_url.as_str().to_owned()),
        url_canonical: req
            .store_canonical
            .clone()
            .unwrap_or_else(|| fetched.canonical.clone()),
        domain: fetched.domain.clone(),
        connector: connector.name().to_owned(),
        fetched_at: fetched.fetched_at,
        http_status: i16::try_from(fetched.status).unwrap_or(200),
        content_type: fetched.content_type.clone(),
        content_hash: stored.hash.clone(),
        snapshot_key: stored.key.clone(),
        snapshot_bytes: stored.compressed_bytes,
        etag: fetched.header("etag").map(str::to_owned),
        last_modified: fetched.header("last-modified").map(str::to_owned),
        robots_ok: fetched.basis == AccessBasis::Robots,
        access_basis: fetched.basis,
        uploaded_by: None,
        title: None,
        published_at: None,
    };
    let default_delay = i32::try_from(env.cfg.fetch.default_delay_ms).unwrap_or(i32::MAX);
    let mut tx = bb_db::begin(&env.pool).await?;
    repo::source::ensure_domain(&mut tx, &new.domain, default_delay).await?;
    let inserted = repo::source::insert_doc(&mut tx, &new).await?;
    let id = inserted.doc_id();
    if let Some(entity) = p.entity_id {
        repo::source::link_doc_entity(
            &mut tx,
            id,
            entity,
            connector.doc_relation() == DocRelation::About,
        )
        .await?;
    }
    match inserted {
        DocInsert::Inserted(_) | DocInsert::Reverted(_) => {
            let opts = bb_db::queue::EnqueueOpts::priority(priority);
            bb_db::queue::enqueue(&mut tx, &DocParse { v: 1, doc_id: id }, opts).await?;
            summary.stored.push(id);
        }
        DocInsert::Unchanged(_) => summary.unchanged += 1,
    }
    bb_db::commit(tx).await?;
    metrics::counter!("bb_docs_stored_total", "connector" => connector.name()).increment(1);
    Ok(())
}

/// Follow-ups of an index document whose stored body is current (304).
async fn follow_stored(
    ingest: &Arc<Ingest>,
    connector: &dyn Connector,
    p: &CrawlFetch,
    req: &FetchRequest,
    doc: &SourceDoc,
    priority: i16,
    tier: Option<i16>,
) -> Result<()> {
    let body = snapshot::load(
        ingest.env.buckets.snapshots.as_ref(),
        &doc.snapshot_key,
        &doc.content_hash,
    )
    .await?;
    follow_body(ingest, connector, p, req, doc, body, priority, tier).await
}

#[allow(clippy::too_many_arguments)]
async fn follow_body(
    ingest: &Arc<Ingest>,
    connector: &dyn Connector,
    p: &CrawlFetch,
    req: &FetchRequest,
    doc: &SourceDoc,
    body: bytes::Bytes,
    priority: i16,
    tier: Option<i16>,
) -> Result<()> {
    let raw = RawDoc {
        doc_id: doc.id,
        url: doc.url.clone(),
        url_canonical: doc.url_canonical.clone(),
        content_type: doc.content_type.clone(),
        body,
        fetched_at: doc.fetched_at,
        role: req.role,
        tag: req.tag.clone(),
        fetch_ref: Some(p.fetch_ref.clone()),
    };
    let recs = match connector.parse(&raw) {
        Ok(r) => r,
        Err(e) => {
            tracing::debug!(connector = connector.name(), error = %e, "unchanged index document does not parse");
            return Ok(());
        }
    };
    let mut tx = bb_db::begin(&ingest.env.pool).await?;
    parse::enqueue_follow_ups(
        &mut tx,
        ingest,
        &recs.follow,
        p.entity_id,
        tier,
        priority,
        false,
    )
    .await?;
    bb_db::commit(tx).await
}

fn fresh_state(entity: EntityId, connector: &str) -> CrawlState {
    CrawlState {
        entity_id: entity.0,
        connector: connector.to_owned(),
        last_fetched_at: None,
        next_due_at: None,
        last_status: None,
        consecutive_failures: 0,
        gone: false,
    }
}

/// Updates `crawl_state` after a fetch that completed.
async fn record_state(
    ingest: &Arc<Ingest>,
    connector: &dyn Connector,
    entity: Option<EntityId>,
    tier: Option<i16>,
    status: &str,
    gone_now: bool,
) -> Result<()> {
    let Some(entity) = entity else {
        return Ok(());
    };
    let env = &ingest.env;
    let now = env.clock.now();
    let interval = scheduler::recrawl_interval(connector, tier);
    let mut conn = bb_db::acquire(&env.pool).await?;
    let mut state = repo::crawl::get_state(&mut conn, entity, connector.name())
        .await?
        .unwrap_or_else(|| fresh_state(entity, connector.name()));
    state.last_fetched_at = Some(now);
    state.last_status = Some(status.to_owned());
    if gone_now {
        state.consecutive_failures = state.consecutive_failures.saturating_add(1);
        if state.consecutive_failures >= GONE_RETIRE_AFTER {
            state.gone = true;
            state.next_due_at = None;
        } else {
            state.next_due_at =
                interval.map(|i| now + scheduler::failure_backoff(i, state.consecutive_failures));
        }
    } else {
        state.consecutive_failures = 0;
        state.gone = false;
        state.next_due_at = interval.map(|i| now + scheduler::jittered(i, fastrand::f64()));
    }
    repo::crawl::upsert_state(&mut conn, &state).await?;
    repo::entity::touch_crawled(&mut conn, entity, now).await
}

/// Backs a pair off after a failed fetch.
async fn record_failure(
    ingest: &Arc<Ingest>,
    connector: &dyn Connector,
    entity: Option<EntityId>,
    tier: Option<i16>,
) -> Result<()> {
    let Some(entity) = entity else {
        return Ok(());
    };
    let env = &ingest.env;
    let now = env.clock.now();
    let mut conn = bb_db::acquire(&env.pool).await?;
    let mut state = repo::crawl::get_state(&mut conn, entity, connector.name())
        .await?
        .unwrap_or_else(|| fresh_state(entity, connector.name()));
    state.consecutive_failures = state.consecutive_failures.saturating_add(1);
    state.last_status = Some("error".to_owned());
    if let Some(interval) = scheduler::recrawl_interval(connector, tier) {
        state.next_due_at =
            Some(now + scheduler::failure_backoff(interval, state.consecutive_failures));
    }
    repo::crawl::upsert_state(&mut conn, &state).await
}
