//! Maintenance jobs of the ingestion section: crawl priority, demand decay,
//! robots refresh, drift canary, snapshot eviction and snapshot garbage
//! collection (`crawl-scheduler.md`, `snapshot-storage.md`).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use bb_core::ids::{DocId, EntityId};
use bb_core::jobs::{JobOutcome, MaintPayload};
use bb_core::objects::BlobStore;
use bb_core::{Error, Result};
use bb_db::queue::{JobCtx, JobHandler};
use bb_db::repo;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};
use url::Url;
use uuid::Uuid;

use crate::connector::{Connector, FetchRequest, RawDoc, RequestRole, ACCEPT_DOCUMENT};
use crate::fetch::snapshot;
use crate::fetch::FetchOutcome;
use crate::scheduler;
use crate::Ingest;

/// Daily factor that halves `search_demand` in 14 days: `0.5^(1/14)`.
pub const DEMAND_DECAY_FACTOR: f64 = 0.9517;
/// Labels with more bands than this do not spread proximity.
const LABEL_CAP: i64 = 200;
/// Festivals with more acts than this do not spread proximity.
const FESTIVAL_CAP: i64 = 100;
/// Entities scored per page.
const PRIORITY_PAGE: i64 = 5000;
/// Eviction starts at this share of the cap …
const EVICT_HIGH_WATER: f64 = 0.90;
/// … and stops at this one.
const EVICT_LOW_WATER: f64 = 0.85;
/// Candidates per eviction batch.
const EVICT_BATCH: i64 = 1000;
/// Objects younger than this are never collected (a fetch may be between
/// its object write and its row).
const GC_MIN_AGE_HOURS: i64 = 48;
/// Documents whose snapshot is verified per GC run.
const GC_VERIFY_SAMPLE: i64 = 1000;
/// Where the GC keeps its place between runs (`derived` bucket).
const GC_CURSOR_KEY: &str = "gc/snapshot_cursor.json";

fn done_or(ctx: &JobCtx, result: Result<()>) -> JobOutcome {
    match result {
        Ok(()) => JobOutcome::Done,
        Err(e) => {
            tracing::warn!(kind = %ctx.kind, error = %e, "maintenance job failed");
            JobOutcome::from_error(&e)
        }
    }
}

// ---------------------------------------------------------------------------
// maint.crawl_priority
// ---------------------------------------------------------------------------

/// Handler of `maint.crawl_priority`.
#[derive(Debug, Clone)]
pub struct CrawlPriority {
    ingest: Arc<Ingest>,
}

impl CrawlPriority {
    /// Builds the handler.
    #[must_use]
    pub fn new(ingest: Arc<Ingest>) -> Self {
        Self { ingest }
    }
}

#[async_trait]
impl JobHandler for CrawlPriority {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, payload: MaintPayload) -> JobOutcome {
        let full = payload
            .args
            .get("full")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
            || ctx.clock.now().hour() == 3;
        done_or(
            ctx,
            recompute_priorities(&self.ingest, full).await.map(|_| ()),
        )
    }
}

/// Proximity term per entity: flagged entities weigh `w(tier)`, their
/// neighbours half of that, neighbours of neighbours a quarter.
pub async fn proximity_map(conn: &mut bb_db::Conn) -> Result<HashMap<Uuid, f32>> {
    let flagged = repo::crawl::flagged_entities(conn, 1).await?;
    let mut map: HashMap<Uuid, f32> = HashMap::new();
    let mut by_tier: HashMap<i16, Vec<Uuid>> = HashMap::new();
    for (id, tier) in flagged {
        let w = scheduler::tier_weight(tier);
        if w > 0.0 {
            map.insert(id, w);
            by_tier.entry(tier).or_default().push(id);
        }
    }
    for (tier, ids) in by_tier {
        let w = scheduler::tier_weight(tier);
        let hop1 = repo::crawl::one_hop(conn, &ids, LABEL_CAP, FESTIVAL_CAP).await?;
        for id in &hop1 {
            let e = map.entry(*id).or_insert(0.0);
            *e = e.max(w * 0.5);
        }
        // The second hop is bounded: hubs were cut by the caps already.
        let hop2 = repo::crawl::one_hop(conn, &hop1, LABEL_CAP, FESTIVAL_CAP).await?;
        for id in hop2 {
            let e = map.entry(id).or_insert(0.0);
            *e = e.max(w * 0.25);
        }
    }
    Ok(map)
}

/// Number of enabled connectors that would re-crawl an entity of this kind.
fn applicable_connectors(ingest: &Ingest, kind: &str, tier: Option<i16>) -> usize {
    let Ok(kind) = kind.parse::<bb_core::enums::EntityKind>() else {
        return 0;
    };
    ingest
        .registry
        .all_enabled()
        .iter()
        .filter(|c| c.applies_to(kind) && c.interval_multiplier(tier).is_some())
        .count()
}

/// Score of one entity.
#[must_use]
pub fn score_of(
    ingest: &Ingest,
    input: &repo::crawl::PriorityInput,
    proximity: f32,
    now: OffsetDateTime,
) -> f32 {
    let d = scheduler::demand_term(input.search_demand);
    let s = scheduler::staleness_term(
        input.oldest_fetch,
        now,
        scheduler::base_interval_days(input.tier),
    );
    let c = scheduler::coverage_term(
        input.fetched_connectors,
        applicable_connectors(ingest, &input.kind, input.tier),
    );
    scheduler::priority_score(proximity, d, s, c)
}

/// Recomputes `entity.crawl_priority` (all entities when `full`, otherwise
/// those touched lately, in demand, or near a flagged entity), pulls due
/// dates of flagged entities forward to their tier's interval, and refreshes
/// the trigger terms from the lexicon. Returns the number of rows updated.
pub async fn recompute_priorities(ingest: &Arc<Ingest>, full: bool) -> Result<u64> {
    let env = &ingest.env;
    let now = env.clock.now();
    let mut conn = bb_db::acquire(&env.pool).await?;

    // Trigger terms for the news filter and the Wikipedia reference filter.
    let terms = repo::source::lexicon_terms(&mut conn, None).await?;
    let disavowal: Vec<String> = terms
        .iter()
        .filter(|t| t.category == "disavowal_marker")
        .map(|t| t.term_norm.clone())
        .collect();
    let all: Vec<String> = terms
        .iter()
        .filter(|t| t.category != "disavowal_marker")
        .map(|t| t.term_norm.clone())
        .collect();
    ingest.terms.refresh(all, disavowal);

    let proximity = proximity_map(&mut conn).await?;
    let near: Vec<Uuid> = proximity.keys().copied().collect();
    let since = now - Duration::hours(26);
    let mut after: Option<Uuid> = None;
    let mut updated = 0;
    loop {
        let page =
            repo::crawl::priority_inputs_page(&mut conn, after, PRIORITY_PAGE, full, since, &near)
                .await?;
        let Some(last) = page.last() else {
            break;
        };
        after = Some(last.id);
        let mut ids = Vec::with_capacity(page.len());
        let mut scores = Vec::with_capacity(page.len());
        for input in &page {
            let p = proximity.get(&input.id).copied().unwrap_or(0.0);
            let score = score_of(ingest, input, p, now);
            if (score - input.crawl_priority).abs() > 0.005 {
                ids.push(input.id);
                scores.push(score);
            }
        }
        if !ids.is_empty() {
            updated += repo::crawl::set_priorities(&mut conn, &ids, &scores).await?;
        }
        if page.len() < usize::try_from(PRIORITY_PAGE).unwrap_or(usize::MAX) {
            break;
        }
    }

    // A newly published tier shortens the interval: bring due dates in.
    let flagged = repo::crawl::flagged_entities(&mut conn, 0).await?;
    let tiers: HashMap<Uuid, i16> = flagged.iter().copied().collect();
    let ids: Vec<Uuid> = tiers.keys().copied().collect();
    for chunk in ids.chunks(2000) {
        for state in repo::crawl::states_for_entities(&mut conn, chunk).await? {
            let Some(last) = state.last_fetched_at else {
                continue;
            };
            let Some(connector) = ingest.registry.get(&state.connector) else {
                continue;
            };
            let tier = tiers.get(&state.entity_id).copied();
            if let Some(interval) = scheduler::recrawl_interval(connector.as_ref(), tier) {
                repo::crawl::pull_due_forward(
                    &mut conn,
                    state.entity_id,
                    &state.connector,
                    last + interval,
                )
                .await?;
            }
        }
    }
    metrics::counter!("bb_crawl_priority_updates_total").increment(updated);
    Ok(updated)
}

// ---------------------------------------------------------------------------
// maint.demand_decay
// ---------------------------------------------------------------------------

/// Handler of `maint.demand_decay`.
#[derive(Debug, Clone)]
pub struct DemandDecay {
    ingest: Arc<Ingest>,
}

impl DemandDecay {
    /// Builds the handler.
    #[must_use]
    pub fn new(ingest: Arc<Ingest>) -> Self {
        Self { ingest }
    }
}

#[async_trait]
impl JobHandler for DemandDecay {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, _payload: MaintPayload) -> JobOutcome {
        let env = &self.ingest.env;
        let result = async {
            let mut conn = bb_db::acquire(&env.pool).await?;
            repo::crawl::decay_demand(&mut conn, DEMAND_DECAY_FACTOR).await?;
            // Old budget counters are of no use after a month.
            repo::crawl::budget_vacuum(&mut conn, env.clock.today() - Duration::days(30)).await?;
            Ok::<(), Error>(())
        }
        .await;
        done_or(ctx, result)
    }
}

// ---------------------------------------------------------------------------
// maint.robots_refresh
// ---------------------------------------------------------------------------

/// Handler of `maint.robots_refresh`.
#[derive(Debug, Clone)]
pub struct RobotsRefresh {
    ingest: Arc<Ingest>,
}

impl RobotsRefresh {
    /// Builds the handler.
    #[must_use]
    pub fn new(ingest: Arc<Ingest>) -> Self {
        Self { ingest }
    }
}

#[async_trait]
impl JobHandler for RobotsRefresh {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, _payload: MaintPayload) -> JobOutcome {
        let env = &self.ingest.env;
        let result = async {
            if self.ingest.fetcher.is_replay() {
                return Ok::<(), Error>(());
            }
            // Refresh a little before expiry so that fetch jobs rarely wait
            // on a robots.txt request.
            let ttl = i64::try_from(env.cfg.fetch.robots_ttl_secs).unwrap_or(86_400);
            let before = env.clock.now() - Duration::seconds(ttl * 3 / 4);
            let stale = {
                let mut conn = bb_db::acquire(&env.pool).await?;
                repo::source::robots_stale(&mut conn, before, 200).await?
            };
            for origin in stale {
                if ctx.shutting_down() {
                    break;
                }
                if let Err(e) = self.ingest.fetcher.refresh_robots(&origin).await {
                    tracing::debug!(origin = %origin, error = %e, "robots refresh failed");
                }
            }
            Ok::<(), Error>(())
        }
        .await;
        done_or(ctx, result)
    }
}

// ---------------------------------------------------------------------------
// maint.drift_canary
// ---------------------------------------------------------------------------

/// Handler of `maint.drift_canary`.
#[derive(Debug, Clone)]
pub struct DriftCanary {
    ingest: Arc<Ingest>,
}

/// The shape of a parse result: what kinds of output it had.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Shape {
    /// Entity records.
    pub entities: bool,
    /// Edges.
    pub edges: bool,
    /// Text.
    pub text: bool,
    /// Follow-up references.
    pub follow: bool,
}

impl Shape {
    /// Whether `now` lost something the baseline had.
    #[must_use]
    pub fn lost(&self, now: &Shape) -> bool {
        (self.entities && !now.entities)
            || (self.edges && !now.edges)
            || (self.text && !now.text)
            || (self.follow && !now.follow)
    }
}

impl DriftCanary {
    /// Builds the handler.
    #[must_use]
    pub fn new(ingest: Arc<Ingest>) -> Self {
        Self { ingest }
    }

    /// Fetches one canary page and compares the parse shape with the stored
    /// baseline. Returns `true` on drift.
    async fn check(&self, connector: &Arc<dyn Connector>, entry: &str) -> Result<bool> {
        // An entry is `url` or `tag|url`.
        let (tag, raw_url) = match entry.split_once('|') {
            Some((t, u)) if !t.contains("://") => (Some(t.to_owned()), u),
            _ => (None, entry),
        };
        let url = Url::parse(raw_url)
            .map_err(|e| Error::invalid(format!("canary url {raw_url}: {e}")))?;
        let mut req = FetchRequest::new(url.clone())
            .accept(ACCEPT_DOCUMENT)
            .index();
        req.tag.clone_from(&tag);
        let FetchOutcome::Fetched(fetched) = self
            .ingest
            .fetcher
            .get(connector.name(), &req, None)
            .await?
        else {
            return Ok(false);
        };
        let raw = RawDoc {
            doc_id: DocId::new(),
            url: fetched.final_url.as_str().to_owned(),
            url_canonical: fetched.canonical.clone(),
            content_type: fetched.content_type.clone(),
            body: fetched.body.clone(),
            fetched_at: fetched.fetched_at,
            role: RequestRole::Primary,
            tag,
            fetch_ref: None,
        };
        let shape = match connector.parse(&raw) {
            Ok(r) => Shape {
                entities: !r.entities.is_empty(),
                edges: !r.edges.is_empty(),
                text: !r.text.is_empty(),
                follow: !r.follow.is_empty(),
            },
            Err(e) => {
                tracing::warn!(connector = connector.name(), url = %url, error = %e, "canary page no longer parses");
                return Ok(true);
            }
        };
        let derived = self.ingest.env.buckets.derived.as_ref();
        let key = format!(
            "canary/{}/{}.json",
            connector.name(),
            hex::encode(Sha256::digest(url.as_str().as_bytes()))
        );
        let baseline: Option<Shape> = match derived.head(&key).await? {
            Some(_) => serde_json::from_slice(&derived.get(&key).await?).ok(),
            None => None,
        };
        match baseline {
            Some(b) if b.lost(&shape) => {
                tracing::warn!(connector = connector.name(), url = %url, ?b, ?shape, "canary parse lost output");
                Ok(true)
            }
            Some(b) if b == shape => Ok(false),
            // First run, or the page gained output: (re)write the baseline.
            _ => {
                derived
                    .put(&key, Bytes::from(serde_json::to_vec(&shape)?))
                    .await?;
                Ok(false)
            }
        }
    }
}

#[async_trait]
impl JobHandler for DriftCanary {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, _payload: MaintPayload) -> JobOutcome {
        for connector in self.ingest.registry.all_enabled() {
            let urls = self
                .ingest
                .env
                .cfg
                .connectors
                .get(connector.name())
                .map(|c| c.list_opt("canary_urls"))
                .unwrap_or_default();
            for entry in urls {
                if ctx.shutting_down() {
                    return JobOutcome::Done;
                }
                match self.check(&connector, &entry).await {
                    Ok(true) => {
                        metrics::counter!("bb_parse_drift_total", "connector" => connector.name())
                            .increment(1);
                    }
                    Ok(false) => {}
                    // A canary that cannot be fetched today is not drift.
                    Err(e) => {
                        tracing::debug!(connector = connector.name(), error = %e, "canary check skipped");
                    }
                }
            }
        }
        JobOutcome::Done
    }
}

// ---------------------------------------------------------------------------
// maint.snapshot_evict
// ---------------------------------------------------------------------------

/// Handler of `maint.snapshot_evict`.
#[derive(Debug, Clone)]
pub struct SnapshotEvict {
    ingest: Arc<Ingest>,
}

/// Bytes at which eviction starts and stops for a cap.
#[must_use]
pub fn water_marks(cap_bytes: u64) -> (i64, i64) {
    let cap = cap_bytes as f64;
    (
        (cap * EVICT_HIGH_WATER) as i64,
        (cap * EVICT_LOW_WATER) as i64,
    )
}

impl SnapshotEvict {
    /// Builds the handler.
    #[must_use]
    pub fn new(ingest: Arc<Ingest>) -> Self {
        Self { ingest }
    }

    async fn run(&self, ctx: &JobCtx) -> Result<()> {
        let env = &self.ingest.env;
        let (high, low) = water_marks(env.cfg.object_store.snapshot_cap_bytes);
        let mut conn = bb_db::acquire(&env.pool).await?;
        let mut used = repo::source::snapshot_bytes_used(&mut conn).await?;
        metrics::gauge!("bb_snapshot_bytes").set(used as f64);
        if used < high {
            return Ok(());
        }
        let snapshots = env.buckets.snapshots.as_ref();
        let derived = env.buckets.derived.as_ref();
        let mut evicted: u64 = 0;
        for class in 1..=3u8 {
            loop {
                let candidates =
                    repo::source::evict_candidates(&mut conn, class, EVICT_BATCH).await?;
                let mut progressed = false;
                for c in &candidates {
                    if ctx.shutting_down() {
                        return Ok(());
                    }
                    let mut tx = bb_db::begin(&env.pool).await?;
                    let deleted = repo::source::evict_delete(&mut tx, c.id).await?;
                    bb_db::commit(tx).await?;
                    if !deleted {
                        continue;
                    }
                    progressed = true;
                    evicted += 1;
                    // Another document may share the body (same hash).
                    if repo::source::snapshot_keys_in_use(
                        &mut conn,
                        std::slice::from_ref(&c.snapshot_key),
                    )
                    .await?
                    .is_empty()
                    {
                        snapshots.delete(&c.snapshot_key).await?;
                        used -= c.snapshot_bytes;
                    }
                    let doc_id = DocId(c.id);
                    snapshots.delete(&snapshot::sidecar_key(doc_id)).await?;
                    derived
                        .delete(&bb_core::text::ParsedText::object_key(doc_id))
                        .await?;
                    if used <= low {
                        metrics::counter!("bb_snapshot_evicted_total").increment(evicted);
                        return Ok(());
                    }
                }
                if !progressed {
                    break;
                }
            }
        }
        metrics::counter!("bb_snapshot_evicted_total").increment(evicted);
        // Everything evictable is gone and the store is still too full:
        // pinned and evidence-bearing documents are never evicted (F-13).
        tracing::error!(
            used,
            low,
            "snapshot store above its cap after eviction; raise object_store.snapshot_cap_bytes"
        );
        metrics::counter!("bb_snapshot_cap_exceeded_total").increment(1);
        Ok(())
    }
}

#[async_trait]
impl JobHandler for SnapshotEvict {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, _payload: MaintPayload) -> JobOutcome {
        done_or(ctx, self.run(ctx).await)
    }
}

// ---------------------------------------------------------------------------
// maint.snapshot_gc
// ---------------------------------------------------------------------------

/// Handler of `maint.snapshot_gc`.
#[derive(Debug, Clone)]
pub struct SnapshotGc {
    ingest: Arc<Ingest>,
}

/// The document ID inside a `<prefix><uuid><suffix>` object key.
#[must_use]
pub fn doc_id_in_key(key: &str, prefix: &str, suffix: &str) -> Option<Uuid> {
    key.strip_prefix(prefix)?.strip_suffix(suffix)?.parse().ok()
}

impl SnapshotGc {
    /// Builds the handler.
    #[must_use]
    pub fn new(ingest: Arc<Ingest>) -> Self {
        Self { ingest }
    }

    /// Deletes body objects no `source_doc` row points at.
    async fn orphan_bodies(&self, ctx: &JobCtx, cutoff: OffsetDateTime) -> Result<u64> {
        let env = &self.ingest.env;
        let snapshots = env.buckets.snapshots.as_ref();
        let mut conn = bb_db::acquire(&env.pool).await?;
        let mut after: Option<String> = None;
        let mut deleted = 0;
        loop {
            let page = snapshots
                .list_after("sha256/", after.as_deref(), 1000)
                .await?;
            let Some(last) = page.last() else {
                break;
            };
            after = Some(last.key.clone());
            let old: Vec<String> = page
                .iter()
                .filter(|m| m.last_modified < cutoff)
                .map(|m| m.key.clone())
                .collect();
            if !old.is_empty() {
                let in_use = repo::source::snapshot_keys_in_use(&mut conn, &old).await?;
                for key in old.iter().filter(|k| !in_use.contains(k)) {
                    snapshots.delete(key).await?;
                    deleted += 1;
                }
            }
            if page.len() < 1000 || ctx.shutting_down() {
                break;
            }
        }
        Ok(deleted)
    }

    /// Deletes per-document objects (sidecars, parsed text) whose document
    /// is gone.
    async fn orphan_doc_objects(
        &self,
        ctx: &JobCtx,
        store: &dyn BlobStore,
        prefix: &str,
        suffix: &str,
        cutoff: OffsetDateTime,
    ) -> Result<u64> {
        let mut conn = bb_db::acquire(&self.ingest.env.pool).await?;
        let mut after: Option<String> = None;
        let mut deleted = 0;
        loop {
            let page = store.list_after(prefix, after.as_deref(), 1000).await?;
            let Some(last) = page.last() else {
                break;
            };
            after = Some(last.key.clone());
            let old: Vec<(Uuid, &str)> = page
                .iter()
                .filter(|m| m.last_modified < cutoff)
                .filter_map(|m| {
                    doc_id_in_key(&m.key, prefix, suffix).map(|id| (id, m.key.as_str()))
                })
                .collect();
            if !old.is_empty() {
                let ids: Vec<Uuid> = old.iter().map(|(id, _)| *id).collect();
                let existing = repo::source::existing_doc_ids(&mut conn, &ids).await?;
                for (id, key) in &old {
                    if !existing.contains(id) {
                        store.delete(key).await?;
                        deleted += 1;
                    }
                }
            }
            if page.len() < 1000 || ctx.shutting_down() {
                break;
            }
        }
        Ok(deleted)
    }

    /// Checks a sample of documents: the object exists and its content has
    /// the recorded hash. The place is remembered between runs.
    async fn verify_sample(&self) -> Result<u64> {
        let env = &self.ingest.env;
        let snapshots = env.buckets.snapshots.as_ref();
        let derived = env.buckets.derived.as_ref();
        let cursor: Option<Uuid> = match derived.head(GC_CURSOR_KEY).await? {
            Some(_) => serde_json::from_slice(&derived.get(GC_CURSOR_KEY).await?).ok(),
            None => None,
        };
        let mut conn = bb_db::acquire(&env.pool).await?;
        let page = repo::source::docs_page(&mut conn, cursor, GC_VERIFY_SAMPLE).await?;
        let mut bad = 0;
        for (id, key, hash, pinned) in &page {
            let ok = match snapshots.head(key).await? {
                None => false,
                Some(_) => snapshot::load(snapshots, key, hash).await.is_ok(),
            };
            if !ok {
                bad += 1;
                repo::source::set_parse_status(&mut conn, DocId(*id), "failed").await?;
                tracing::error!(doc_id = %id, key = %key, pinned, "snapshot missing or corrupt");
            }
        }
        // Wrap around at the end of the table.
        let next: Option<Uuid> =
            if page.len() < usize::try_from(GC_VERIFY_SAMPLE).unwrap_or(usize::MAX) {
                None
            } else {
                page.last().map(|r| r.0)
            };
        derived
            .put(GC_CURSOR_KEY, Bytes::from(serde_json::to_vec(&next)?))
            .await?;
        if bad > 0 {
            metrics::counter!("bb_snapshot_integrity_failures_total").increment(bad);
        }
        Ok(bad)
    }

    async fn run(&self, ctx: &JobCtx) -> Result<()> {
        let env = &self.ingest.env;
        let cutoff = env.clock.now() - Duration::hours(GC_MIN_AGE_HOURS);
        let bodies = self.orphan_bodies(ctx, cutoff).await?;
        let sidecars = self
            .orphan_doc_objects(
                ctx,
                env.buckets.snapshots.as_ref(),
                "meta/",
                ".json",
                cutoff,
            )
            .await?;
        let parsed = self
            .orphan_doc_objects(
                ctx,
                env.buckets.derived.as_ref(),
                "parsed/",
                ".json.zst",
                cutoff,
            )
            .await?;
        let bad = self.verify_sample().await?;
        tracing::info!(bodies, sidecars, parsed, bad, "snapshot gc done");
        metrics::counter!("bb_snapshot_gc_deleted_total").increment(bodies + sidecars + parsed);
        Ok(())
    }
}

#[async_trait]
impl JobHandler for SnapshotGc {
    type Payload = MaintPayload;

    async fn handle(&self, ctx: &JobCtx, _payload: MaintPayload) -> JobOutcome {
        done_or(ctx, self.run(ctx).await)
    }
}

/// An entity's score with its terms, for `crawl priority --explain`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ScoreExplain {
    /// The entity.
    pub entity_id: EntityId,
    /// Stored score.
    pub stored: f32,
    /// Score computed now.
    pub computed: f32,
    /// Proximity term (weight 0.40).
    pub proximity: f32,
    /// Demand term (weight 0.30).
    pub demand: f32,
    /// Staleness term (weight 0.20).
    pub staleness: f32,
    /// Coverage term (weight 0.10).
    pub coverage: f32,
    /// Published tier.
    pub tier: Option<i16>,
    /// Base re-crawl interval in days.
    pub base_interval_days: f64,
}

/// Computes the score of one entity with its terms.
pub async fn explain(ingest: &Arc<Ingest>, entity_id: EntityId) -> Result<ScoreExplain> {
    let env = &ingest.env;
    let now = env.clock.now();
    let mut conn = bb_db::acquire(&env.pool).await?;
    let input = repo::crawl::priority_input(&mut conn, entity_id)
        .await?
        .ok_or_else(|| Error::not_found(format!("entity {entity_id}")))?;
    let proximity = proximity_map(&mut conn)
        .await?
        .get(&entity_id.0)
        .copied()
        .unwrap_or(0.0);
    let demand = scheduler::demand_term(input.search_demand);
    let base = scheduler::base_interval_days(input.tier);
    let staleness = scheduler::staleness_term(input.oldest_fetch, now, base);
    let coverage = scheduler::coverage_term(
        input.fetched_connectors,
        applicable_connectors(ingest, &input.kind, input.tier),
    );
    Ok(ScoreExplain {
        entity_id,
        stored: input.crawl_priority,
        computed: scheduler::priority_score(proximity, demand, staleness, coverage),
        proximity,
        demand,
        staleness,
        coverage,
        tier: input.tier,
        base_interval_days: base,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decay_halves_in_two_weeks() {
        assert!((DEMAND_DECAY_FACTOR.powi(14) - 0.5).abs() < 0.005);
    }

    #[test]
    fn marks() {
        assert_eq!(water_marks(1000), (900, 850));
    }

    #[test]
    fn key_parsing() {
        let id = Uuid::nil();
        assert_eq!(
            doc_id_in_key(&format!("meta/{id}.json"), "meta/", ".json"),
            Some(id)
        );
        assert_eq!(
            doc_id_in_key(&format!("parsed/{id}.json.zst"), "parsed/", ".json.zst"),
            Some(id)
        );
        assert_eq!(doc_id_in_key("meta/nope.json", "meta/", ".json"), None);
    }

    #[test]
    fn shape_loss() {
        let base = Shape {
            entities: true,
            edges: false,
            text: true,
            follow: false,
        };
        assert!(base.lost(&Shape {
            entities: false,
            edges: false,
            text: true,
            follow: false
        }));
        assert!(!base.lost(&Shape {
            entities: true,
            edges: true,
            text: true,
            follow: true
        }));
    }
}
