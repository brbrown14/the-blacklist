//! `doc.parse`: stored body → records, parsed text and follow-up jobs.
//!
//! The body is read back from the snapshot store and its hash is checked, so
//! a parse always works on exactly what was fetched (F-13). Everything the
//! parse writes to the database, and every job it enqueues, goes into one
//! transaction; the parsed-text object is written before it (an object
//! without a row is harmless, a `doc.chunk` job without its object is not).

use std::sync::Arc;

use async_trait::async_trait;
use bb_core::ids::{DocId, EntityId};
use bb_core::jobs::{kind, queue, DocChunk, DocParse, ErResolve, FetchRef, JobOutcome, JobPayload};
use bb_core::text::{BlockKind, ParsedText, TextBlock};
use bb_core::{Error, Result};
use bb_db::queue::{EnqueueOpts, JobCtx, JobHandler, NewJob};
use bb_db::repo;
use bb_db::repo::source::{DocInsert, NewDoc, SourceDoc};
use bb_db::Conn;
use bytes::Bytes;
use serde::{Deserialize, Serialize};

use crate::connector::{
    match_entities, Connector, ConnectorRegistry, DocRelation, FollowUp, LeadRecord, ParseError,
    ParsedRecords, RawDoc, RequestRole, SubDoc, TextOutput,
};
use crate::fetch::canon;
use crate::fetch::snapshot::{self, Sidecar, Stored};
use crate::handlers::{enqueue_fetch, outcome_of, PRIORITY_FOLLOW_FLAGGED, PRIORITY_STUB};
use crate::writer::{self, WriteCtx};
use crate::Ingest;

/// Leads accepted per entity per week from one connector.
const LEAD_WEEKLY_CAP: i64 = 20;
/// Delay before the one re-parse that retries edges whose endpoint was not
/// stored yet.
const DEFERRED_EDGE_RETRY_HOURS: i64 = 12;
/// Connector whose parser handles documents of unknown connectors (manual
/// uploads).
const FALLBACK_CONNECTOR: &str = "generic_html";

/// Payload of `doc.parse`. Reads the foundation's `DocParse` JSON; the two
/// extra fields are this crate's own and default to "first, normal pass".
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsePayload {
    /// The document.
    pub doc_id: DocId,
    /// 0 = first pass; 1 = the retry for deferred edges.
    #[serde(default)]
    pub pass: u8,
    /// Parse even when the document is not `pending`.
    #[serde(default)]
    pub force: bool,
}

/// What one parse did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ParseSummary {
    /// `parsed`, `skipped` or `failed`.
    pub status: String,
    /// Entity records applied.
    pub entities: u64,
    /// Edges written.
    pub edges: u64,
    /// Edges waiting for an endpoint.
    pub deferred_edges: u64,
    /// Text blocks written.
    pub blocks: usize,
    /// Sub-documents stored.
    pub sub_docs: usize,
    /// Follow-up fetches enqueued.
    pub follow_ups: u64,
    /// Leads written as tips.
    pub leads: usize,
}

/// Handler of `doc.parse`.
#[derive(Debug, Clone)]
pub struct ParseHandler {
    ingest: Arc<Ingest>,
}

impl ParseHandler {
    /// Builds the handler.
    #[must_use]
    pub fn new(ingest: Arc<Ingest>) -> Self {
        Self { ingest }
    }
}

#[async_trait]
impl JobHandler for ParseHandler {
    type Payload = ParsePayload;

    async fn handle(&self, ctx: &JobCtx, payload: ParsePayload) -> JobOutcome {
        match run(&self.ingest, &payload, ctx.priority).await {
            Ok(_) => JobOutcome::Done,
            Err(e) => outcome_of(ctx, &e).await,
        }
    }
}

/// Builds the `RawDoc` a parser sees for a stored document.
#[must_use]
pub fn raw_doc(doc: &SourceDoc, body: Bytes, sidecar: Option<&Sidecar>) -> RawDoc {
    RawDoc {
        doc_id: doc.id,
        url: doc.url.clone(),
        url_canonical: doc.url_canonical.clone(),
        content_type: doc.content_type.clone(),
        body,
        fetched_at: doc.fetched_at,
        role: sidecar.map_or(RequestRole::Primary, |s| s.role),
        tag: sidecar.and_then(|s| s.tag.clone()),
        fetch_ref: sidecar.and_then(|s| s.fetch_ref.clone()),
    }
}

// UNVERIFIED: lopdf 0.34 — `Document::load_mem(&[u8])`, `get_pages()`
// returning a map keyed by page number, and `extract_text(&[u32])`.
fn pdf_pages(body: &[u8]) -> std::result::Result<Vec<(u32, String)>, String> {
    let doc = lopdf::Document::load_mem(body).map_err(|e| e.to_string())?;
    let mut pages = Vec::new();
    for number in doc.get_pages().keys() {
        // A page whose text cannot be extracted (scanned image, odd
        // encoding) is skipped; the others are kept.
        if let Ok(text) = doc.extract_text(&[*number]) {
            pages.push((*number, text));
        }
    }
    Ok(pages)
}

/// Turns extracted PDF pages into blocks: a heading per page, a paragraph
/// per blank-line-separated run of text.
#[must_use]
pub fn pdf_blocks(pages: &[(u32, String)]) -> Vec<TextBlock> {
    let mut blocks = Vec::new();
    for (number, text) in pages {
        let paragraphs: Vec<String> = text
            .split("\n\n")
            .map(|p| bb_core::text::squash_whitespace(p).trim().to_owned())
            .filter(|p| !p.is_empty())
            .collect();
        if paragraphs.is_empty() {
            continue;
        }
        blocks.push(TextBlock::heading(2, format!("Page {number}")));
        for p in paragraphs {
            blocks.push(TextBlock::new(BlockKind::Paragraph, p));
        }
    }
    blocks
}

async fn text_blocks(raw: &RawDoc, text: &TextOutput) -> Result<Vec<TextBlock>> {
    match text {
        TextOutput::None => Ok(Vec::new()),
        TextOutput::Blocks(blocks) => Ok(blocks
            .iter()
            .filter(|b| !b.text.trim().is_empty() || b.rows.is_some())
            .cloned()
            .collect()),
        TextOutput::MainContent => {
            if raw.is_pdf() {
                let body = raw.body.clone();
                let pages = tokio::task::spawn_blocking(move || pdf_pages(&body))
                    .await
                    .map_err(|e| Error::internal(format!("pdf task: {e}")))?;
                match pages {
                    Ok(p) => Ok(pdf_blocks(&p)),
                    Err(e) => {
                        tracing::info!(doc_id = %raw.doc_id, error = %e, "pdf has no usable text layer");
                        Ok(Vec::new())
                    }
                }
            } else {
                // Main-content extraction belongs to `doc.chunk` (section
                // 03); the page is handed over whole.
                let html = raw.text();
                if html.trim().is_empty() {
                    Ok(Vec::new())
                } else {
                    Ok(vec![TextBlock::new(BlockKind::RawHtml, html.into_owned())])
                }
            }
        }
    }
}

fn pick_connector(registry: &ConnectorRegistry, name: &str) -> Result<Arc<dyn Connector>> {
    registry
        .get(name)
        .or_else(|| registry.get(FALLBACK_CONNECTOR))
        .ok_or_else(|| Error::invalid(format!("no parser for connector {name}")))
}

/// Writes leads as tips. Returns how many rows were written.
pub async fn write_leads(
    conn: &mut Conn,
    connector: &str,
    leads: &[LeadRecord],
    default_entity: Option<EntityId>,
) -> Result<usize> {
    let prefix = format!("lead:{connector}");
    let mut written = 0;
    for lead in leads {
        let Ok(url) = canon::canonicalize(&lead.url) else {
            continue;
        };
        if canon::is_excluded(&url) {
            continue;
        }
        let note = match &lead.found_at {
            Some(at) => format!("{prefix} found at {at}"),
            None => prefix.clone(),
        };
        let entity = lead.entity_id.or(default_entity);
        if repo::source::insert_lead_tip(
            conn,
            entity,
            url.as_str(),
            &note,
            &prefix,
            LEAD_WEEKLY_CAP,
        )
        .await?
        {
            written += 1;
        }
    }
    Ok(written)
}

/// Enqueues follow-up fetches. `doc_entity` / `tier` describe the entity the
/// parsed document is about. Returns the number of jobs enqueued.
pub async fn enqueue_follow_ups(
    conn: &mut Conn,
    ingest: &Ingest,
    follow: &[FollowUp],
    doc_entity: Option<EntityId>,
    tier: Option<i16>,
    base_priority: i16,
    new_sub_docs: bool,
) -> Result<u64> {
    let mut n = 0;
    for f in follow {
        if f.only_if_new && !new_sub_docs {
            continue;
        }
        if !ingest.registry.is_enabled(&f.connector) {
            continue;
        }
        let Some(target) = ingest.registry.get(&f.connector) else {
            continue;
        };
        let (entity, entity_tier) = if f.same_entity {
            (doc_entity, tier)
        } else if let Some(ext) = &f.about {
            match repo::entity::find_by_external_id(conn, &ext.source, &ext.external_id).await? {
                Some(id) => (Some(id), repo::crawl::published_tier(conn, id).await?),
                None => (None, None),
            }
        } else {
            (None, None)
        };
        if !target.accept_ref(&f.fetch_ref, entity_tier) {
            continue;
        }
        let mut priority = f.priority.max(1);
        if tier.is_some_and(|t| t >= 3) {
            priority = priority.max(PRIORITY_FOLLOW_FLAGGED);
        }
        // A follow-up never outranks the job that produced it by more than
        // the flagged-entity boost.
        priority = priority.min(base_priority.max(PRIORITY_FOLLOW_FLAGGED));
        if enqueue_fetch(conn, &f.connector, &f.fetch_ref, entity, priority, None).await? {
            n += 1;
        }
    }
    Ok(n)
}

struct PreparedSub {
    id: DocId,
    sub: SubDoc,
    stored: Stored,
    canonical: String,
}

/// Runs one parse. Also used by `bb-cli crawl reparse` / `crawl record`.
pub async fn run(ingest: &Arc<Ingest>, p: &ParsePayload, priority: i16) -> Result<ParseSummary> {
    let env = &ingest.env;
    let snapshots = env.buckets.snapshots.as_ref();
    let (doc, linked) = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        let doc = repo::source::get_doc(&mut conn, p.doc_id)
            .await?
            .ok_or_else(|| Error::not_found(format!("source_doc {}", p.doc_id)))?;
        let linked = repo::source::doc_entities(&mut conn, p.doc_id).await?;
        (doc, linked)
    };
    if doc.parse_status != "pending" && !p.force && p.pass == 0 {
        return Ok(ParseSummary {
            status: doc.parse_status,
            ..ParseSummary::default()
        });
    }
    let connector = pick_connector(&ingest.registry, &doc.connector)?;
    let name = doc.connector.clone();
    let body = snapshot::load(snapshots, &doc.snapshot_key, &doc.content_hash).await?;
    let sidecar = snapshot::get_sidecar(snapshots, doc.id).await?;
    let raw = raw_doc(&doc, body, sidecar.as_ref());

    let recs: ParsedRecords = match connector.parse(&raw) {
        Ok(r) => r,
        Err(e) => {
            if matches!(e, ParseError::Drift(_)) {
                metrics::counter!("bb_parse_drift_total", "connector" => name.clone()).increment(1);
            }
            let mut conn = bb_db::acquire(&env.pool).await?;
            repo::source::set_parse_status(&mut conn, doc.id, "failed").await?;
            tracing::warn!(doc_id = %doc.id, connector = %name, error = %e, "parse failed");
            // Retrying the same bytes gives the same answer.
            return Err(Error::invalid(format!("{name}: {e}")));
        }
    };

    let doc_entity = sidecar
        .as_ref()
        .and_then(|s| s.entity_id)
        .or_else(|| {
            linked
                .iter()
                .find(|(_, about)| *about)
                .map(|(id, _)| EntityId(*id))
        })
        .or_else(|| linked.first().map(|(id, _)| EntityId(*id)));

    let blocks = text_blocks(&raw, &recs.text).await?;
    let has_text = !blocks.is_empty();
    let mut summary = ParseSummary {
        blocks: blocks.len(),
        ..ParseSummary::default()
    };
    if has_text {
        let mut parsed = ParsedText::new(doc.id);
        parsed.title = recs.doc_meta.title.clone().or_else(|| doc.title.clone());
        parsed.lang_hint = recs.doc_meta.lang.clone().or_else(|| doc.language.clone());
        parsed.published_at = recs.doc_meta.published_at.or(doc.published_at);
        parsed.blocks = blocks;
        env.buckets
            .derived
            .put(
                &ParsedText::object_key(doc.id),
                Bytes::from(parsed.encode()?),
            )
            .await?;
    }

    // Sub-documents: objects before rows.
    let mut subs: Vec<PreparedSub> = Vec::new();
    for sub in &recs.sub_docs {
        let Ok(canonical) = canon::canonicalize(&sub.url) else {
            continue;
        };
        let stored = snapshot::store(snapshots, &sub.body).await?;
        let id = DocId::new();
        let side = Sidecar {
            requested_url: doc.url.clone(),
            final_url: sub.url.clone(),
            redirects: Vec::new(),
            status: 200,
            headers: std::collections::BTreeMap::new(),
            basis: Some(doc.access_basis),
            robots_hash: None,
            rendered: false,
            uploaded_by: None,
            reference: Some(format!("carved from {}", doc.id)),
            connector: name.clone(),
            role: RequestRole::Primary,
            tag: Some(sub.tag.clone()),
            fetch_ref: sidecar.as_ref().and_then(|s| s.fetch_ref.clone()),
            entity_id: doc_entity,
            priority: Some(priority),
        };
        snapshot::put_sidecar(snapshots, id, &side).await?;
        subs.push(PreparedSub {
            id,
            sub: sub.clone(),
            stored,
            canonical: canonical.as_str().to_owned(),
        });
    }

    let mut tx = bb_db::begin(&env.pool).await?;
    let tier = match doc_entity {
        Some(id) => repo::crawl::published_tier(&mut tx, id).await?,
        None => None,
    };
    let wctx = WriteCtx::load(&mut tx).await?;
    let written =
        writer::write_records(&mut tx, &wctx, &name, Some(doc.id), doc_entity, &recs).await?;
    let report = &written.report;
    summary.entities = report.entities;
    summary.edges = report.edges;
    summary.deferred_edges = report.deferred_edges;

    for about in &written.about {
        repo::source::link_doc_entity(&mut tx, doc.id, *about, true).await?;
    }
    if let Some(canonical) = &recs.doc_meta.canonical_url {
        if let Ok(c) = canon::canonicalize(canonical) {
            if c.as_str() != doc.url_canonical && !canon::is_excluded(&c) {
                repo::source::set_canonical_if_free(&mut tx, doc.id, c.as_str()).await?;
            }
        }
    }

    let mut new_sub_docs = false;
    for prepared in &subs {
        let new = NewDoc {
            id: prepared.id,
            url: prepared.sub.url.clone(),
            url_canonical: prepared.canonical.clone(),
            domain: doc.domain.clone(),
            connector: name.clone(),
            fetched_at: doc.fetched_at,
            http_status: 200,
            content_type: Some(prepared.sub.content_type.clone()),
            content_hash: prepared.stored.hash.clone(),
            snapshot_key: prepared.stored.key.clone(),
            snapshot_bytes: prepared.stored.compressed_bytes,
            etag: None,
            last_modified: None,
            robots_ok: doc.robots_ok,
            access_basis: doc.access_basis,
            uploaded_by: doc.uploaded_by,
            title: None,
            published_at: prepared.sub.published_at,
        };
        let inserted = repo::source::insert_doc(&mut tx, &new).await?;
        if let Some(entity) = doc_entity {
            repo::source::link_doc_entity(
                &mut tx,
                inserted.doc_id(),
                entity,
                connector.doc_relation() == DocRelation::About,
            )
            .await?;
        }
        if matches!(inserted, DocInsert::Inserted(_) | DocInsert::Reverted(_)) {
            new_sub_docs = true;
            summary.sub_docs += 1;
            bb_db::queue::enqueue(
                &mut tx,
                &DocParse {
                    v: 1,
                    doc_id: inserted.doc_id(),
                },
                EnqueueOpts::priority(priority),
            )
            .await?;
        }
    }

    summary.follow_ups = enqueue_follow_ups(
        &mut tx,
        ingest,
        &recs.follow,
        doc_entity,
        tier,
        priority,
        new_sub_docs,
    )
    .await?;

    // Stubs created for edge endpoints get one low-priority fetch each.
    for stub in &report.stubs {
        let Some(target) = ConnectorRegistry::for_id_source(&stub.ext.source) else {
            continue;
        };
        if !ingest.registry.is_enabled(target) {
            continue;
        }
        let r = FetchRef {
            kind: stub.kind,
            external_id: Some(stub.ext.external_id.clone()),
            url: None,
            hint: None,
        };
        enqueue_fetch(
            &mut tx,
            target,
            &r,
            Some(stub.entity_id),
            PRIORITY_STUB,
            None,
        )
        .await?;
    }

    summary.leads = write_leads(&mut tx, &name, &recs.leads, doc_entity).await?;

    for w in &recs.weak {
        let subject = match &w.subject {
            Some(ext) => {
                repo::entity::find_by_external_id(&mut tx, &ext.source, &ext.external_id).await?
            }
            None => doc_entity,
        };
        if let Some(id) = subject {
            if !wctx.entity_suppressed(id) {
                repo::source::upsert_weak_label(&mut tx, id, &w.source, &w.signal, w.value).await?;
            }
        }
    }
    if !recs.weak_names.is_empty() {
        for id in match_entities(&mut tx, &recs.weak_names)
            .await?
            .into_iter()
            .flatten()
        {
            if !wctx.entity_suppressed(id) {
                repo::source::upsert_weak_label(&mut tx, id, &name, "named_in_list", 1.0).await?;
                repo::source::link_doc_entity(&mut tx, doc.id, id, false).await?;
            }
        }
    }

    for id in &report.changed {
        bb_db::queue::enqueue(&mut tx, &ErResolve::entity(*id), EnqueueOpts::default()).await?;
    }
    if has_text {
        bb_db::queue::enqueue(
            &mut tx,
            &DocChunk {
                v: 1,
                doc_id: doc.id,
            },
            EnqueueOpts::priority(priority),
        )
        .await?;
    }

    if report.deferred_edges > 0 && p.pass == 0 {
        // The endpoint may arrive with a later document of the same crawl.
        let retry = ParsePayload {
            doc_id: doc.id,
            pass: 1,
            force: true,
        };
        let job = NewJob {
            queue: queue::CPU.to_owned(),
            kind: kind::DOC_PARSE.to_owned(),
            payload: serde_json::to_value(&retry)?,
            priority: PRIORITY_STUB,
            run_at: Some(env.clock.now() + time::Duration::hours(DEFERRED_EDGE_RETRY_HOURS)),
            dedup_key: Some(format!("{}:{}:pass1", kind::DOC_PARSE, doc.id)),
            max_attempts: DocParse::MAX_ATTEMPTS,
            trace_parent: None,
        };
        bb_db::queue::enqueue_raw(&mut tx, job).await?;
    }

    let status = if has_text
        || recs.record_count() > 0
        || !recs.sub_docs.is_empty()
        || !recs.leads.is_empty()
        || !recs.follow.is_empty()
    {
        "parsed"
    } else {
        "skipped"
    };
    repo::source::set_parse_result(
        &mut tx,
        doc.id,
        status,
        recs.doc_meta.title.as_deref(),
        recs.doc_meta.lang.as_deref(),
        recs.doc_meta.published_at,
    )
    .await?;
    bb_db::commit(tx).await?;
    summary.status = status.to_owned();
    metrics::counter!("bb_docs_parsed_total", "connector" => name, "status" => status).increment(1);
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_reads_the_foundation_json() {
        let id = DocId::new();
        let json = serde_json::to_value(DocParse { v: 1, doc_id: id }).unwrap();
        let p: ParsePayload = serde_json::from_value(json).unwrap();
        assert_eq!(p.doc_id, id);
        assert_eq!(p.pass, 0);
        assert!(!p.force);
    }

    #[test]
    fn pdf_pages_become_blocks() {
        let pages = vec![
            (1, "First  para\nstill first\n\nSecond".to_owned()),
            (2, "   ".to_owned()),
        ];
        let blocks = pdf_blocks(&pages);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].kind, BlockKind::Heading);
        assert_eq!(blocks[1].text, "First para still first");
        assert_eq!(blocks[2].text, "Second");
    }
}
