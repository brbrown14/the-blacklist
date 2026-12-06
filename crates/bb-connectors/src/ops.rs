//! Operations behind `bb-cli crawl …` (`docs/09-admin-ops`). Each takes the
//! environment and plain arguments and returns a serialisable report; the
//! CLI only parses arguments and prints.

use std::path::Path;

use bb_core::enums::{AccessBasis, EntityKind};
use bb_core::ids::{DocId, EntityId};
use bb_core::jobs::{priority, CrawlFetch, DocParse, FetchRef, Seed};
use bb_core::{Error, Result};
use bb_db::queue::EnqueueOpts;
use bb_db::repo;
use bb_db::repo::audit::{actor, AuditEntry};
use bb_db::repo::source::NewDoc;
use bb_db::Env;
use serde::Serialize;
use time::OffsetDateTime;
use url::Url;
use uuid::Uuid;

use crate::connector::{FetchRequest, RequestRole, SnapshotPolicy, ACCEPT_DOCUMENT};
use crate::fetch::replay::{FixtureMeta, ReplayStore};
use crate::fetch::snapshot::{self, Sidecar};
use crate::fetch::{breaker, canon, FetchOutcome};
use crate::handlers::maint::{self, ScoreExplain};
use crate::handlers::{discover, enqueue_discover, enqueue_fetch, fetch as fetch_handler};
use crate::scheduler::entity_ref;
use crate::seed::SeedReport;
use crate::sources::news;
use crate::Ingest;

/// Connector name recorded for manual uploads.
pub const MANUAL_CONNECTOR: &str = "manual";
/// Placeholder domain of uploads that have no URL.
pub const MANUAL_DOMAIN: &str = "manual-upload.invalid";
/// Largest manual upload accepted.
const MANUAL_MAX_BYTES: usize = 50 * 1024 * 1024;

/// A job that was (or was not) enqueued.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Enqueued {
    /// Connector.
    pub connector: String,
    /// What the job is for.
    pub target: String,
    /// `false` when a live job with the same key already existed.
    pub enqueued: bool,
}

/// `crawl seed --apply`: loads `source_domains.toml` and `crawl_feeds.toml`
/// from `dir` (default `fetch.seed_dir`).
pub async fn seed_apply(env: &Env, dir: Option<&Path>) -> Result<SeedReport> {
    let default = env.cfg.fetch.seed_dir.clone();
    let dir = dir.unwrap_or_else(|| Path::new(&default));
    crate::seed::apply(env, dir).await
}

/// `crawl seed <connector> …`: enqueues one discovery job at staff priority.
pub async fn seed(env: &Env, connector: &str, seed: Seed) -> Result<Enqueued> {
    let ingest = Ingest::shared(env)?;
    ingest.registry.enabled(connector)?;
    let mut conn = bb_db::acquire(&env.pool).await?;
    let enqueued = enqueue_discover(&mut conn, connector, &seed, priority::STAFF).await?;
    Ok(Enqueued {
        connector: connector.to_owned(),
        target: format!("{seed:?}"),
        enqueued,
    })
}

/// `crawl seed <connector> … --now`: runs the discovery in this process.
pub async fn seed_now(env: &Env, connector: &str, seed: Seed) -> Result<discover::DiscoverSummary> {
    let ingest = Ingest::shared(env)?;
    discover::run(&ingest, connector, seed, priority::STAFF, None).await
}

/// `crawl fetch --entity <id> [--connector <name>]`: enqueues a fetch of the
/// entity with one connector, or with every enabled connector that applies.
pub async fn fetch_entity(
    env: &Env,
    entity_id: EntityId,
    connector: Option<&str>,
) -> Result<Vec<Enqueued>> {
    let ingest = Ingest::shared(env)?;
    let mut conn = bb_db::acquire(&env.pool).await?;
    let entity = repo::entity::require(&mut conn, entity_id).await?;
    let targets = match connector {
        Some(name) => vec![ingest.registry.enabled(name)?],
        None => ingest
            .registry
            .all_enabled()
            .into_iter()
            .filter(|c| c.applies_to(entity.kind) && c.snapshot_policy() == SnapshotPolicy::Keep)
            .collect(),
    };
    let mut out = Vec::new();
    for c in targets {
        if !c.applies_to(entity.kind) {
            return Err(Error::invalid(format!(
                "connector {} does not apply to a {}",
                c.name(),
                entity.kind
            )));
        }
        let enqueued = enqueue_fetch(
            &mut conn,
            c.name(),
            &entity_ref(entity.kind),
            Some(entity_id),
            priority::STAFF,
            None,
        )
        .await?;
        out.push(Enqueued {
            connector: c.name().to_owned(),
            target: entity_id.to_string(),
            enqueued,
        });
    }
    Ok(out)
}

fn url_ref(url: &str, kind: EntityKind) -> Result<FetchRef> {
    let canonical = canon::canonicalize(url)?;
    if canon::is_excluded(&canonical) {
        return Err(Error::forbidden(format!(
            "{} is on the excluded list",
            canon::registrable_domain(&canonical)
        )));
    }
    Ok(FetchRef {
        kind,
        external_id: None,
        url: Some(canonical),
        hint: None,
    })
}

/// `crawl url <url> [--entity <id>] [--connector <name>]`: enqueues a fetch
/// of one page (connector `generic_html` unless given).
pub async fn url(
    env: &Env,
    url: &str,
    entity_id: Option<EntityId>,
    connector: Option<&str>,
) -> Result<Enqueued> {
    let ingest = Ingest::shared(env)?;
    let name = connector.unwrap_or("generic_html");
    ingest.registry.enabled(name)?;
    let mut conn = bb_db::acquire(&env.pool).await?;
    let kind = match entity_id {
        Some(id) => repo::entity::require(&mut conn, id).await?.kind,
        None => EntityKind::Band,
    };
    let fetch_ref = url_ref(url, kind)?;
    let enqueued = enqueue_fetch(
        &mut conn,
        name,
        &fetch_ref,
        entity_id,
        priority::STAFF,
        None,
    )
    .await?;
    Ok(Enqueued {
        connector: name.to_owned(),
        target: fetch_ref.key(),
        enqueued,
    })
}

/// `crawl url <url> --now`: fetches and stores the page in this process
/// (parsing still happens in the worker).
pub async fn url_now(
    env: &Env,
    url: &str,
    entity_id: Option<EntityId>,
    connector: Option<&str>,
) -> Result<fetch_handler::FetchSummary> {
    let ingest = Ingest::shared(env)?;
    let name = connector.unwrap_or("generic_html");
    let kind = match entity_id {
        Some(id) => {
            let mut conn = bb_db::acquire(&env.pool).await?;
            repo::entity::require(&mut conn, id).await?.kind
        }
        None => EntityKind::Band,
    };
    let payload = CrawlFetch {
        v: 1,
        connector: name.to_owned(),
        fetch_ref: url_ref(url, kind)?,
        entity_id,
    };
    fetch_handler::run(&ingest, &payload, priority::STAFF, None).await
}

/// One `source_domain` row with its breaker state.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DomainStatus {
    /// Registrable domain.
    pub domain: String,
    /// `closed`, `open`, `half_open` or `disabled`.
    pub state: String,
    /// Paused until.
    #[serde(with = "time::serde::rfc3339::option")]
    pub blocked_until: Option<OffsetDateTime>,
    /// Breaker trips so far.
    pub breaker_trips: i16,
    /// Floor between requests.
    pub min_delay_ms: i32,
    /// Daily cap.
    pub daily_cap: Option<i32>,
    /// Requests counted today.
    pub used_today: i32,
    /// Documents stored in the last 24 hours.
    pub docs_24h: i64,
}

fn normalise_domain(domain: &str) -> Result<String> {
    let d = domain.trim().to_ascii_lowercase();
    if d.is_empty() || d.contains('/') || d.contains(':') {
        return Err(Error::invalid(format!("{domain:?} is not a domain")));
    }
    Ok(canon::registrable_domain_of_host(&d))
}

async fn domain_status(
    conn: &mut bb_db::Conn,
    domain: &str,
    now: OffsetDateTime,
) -> Result<DomainStatus> {
    let row = repo::source::get_domain(conn, domain)
        .await?
        .ok_or_else(|| Error::not_found(format!("source_domain {domain}")))?;
    Ok(DomainStatus {
        state: breaker::state_name(row.enabled, row.blocked_until, row.breaker_trips, now)
            .to_owned(),
        domain: row.domain,
        blocked_until: row.blocked_until,
        breaker_trips: row.breaker_trips,
        min_delay_ms: row.min_delay_ms,
        daily_cap: row.daily_cap,
        used_today: 0,
        docs_24h: 0,
    })
}

/// `crawl pause <domain> [--hours N]`: with hours, holds the domain until
/// then; without, switches it off until `crawl resume`.
pub async fn pause(
    env: &Env,
    domain: &str,
    hours: Option<u32>,
    reason: &str,
) -> Result<DomainStatus> {
    let domain = normalise_domain(domain)?;
    let now = env.clock.now();
    let default_delay = i32::try_from(env.cfg.fetch.default_delay_ms).unwrap_or(i32::MAX);
    let mut tx = bb_db::begin(&env.pool).await?;
    let row = repo::source::ensure_domain(&mut tx, &domain, default_delay).await?;
    match hours {
        Some(h) => {
            let until = now + time::Duration::hours(i64::from(h.clamp(1, 24 * 365)));
            repo::source::set_block(
                &mut tx,
                &domain,
                Some(until),
                row.breaker_trips,
                row.enabled,
            )
            .await?;
        }
        None => {
            repo::source::set_block(
                &mut tx,
                &domain,
                row.blocked_until,
                row.breaker_trips,
                false,
            )
            .await?;
        }
    }
    let entry = AuditEntry::new(actor::system("cli"), "source_domain.pause")
        .target("source_domain", &domain)
        .payload(serde_json::json!({ "hours": hours, "reason": reason }));
    repo::audit::append(&mut tx, &entry).await?;
    let status = domain_status(&mut tx, &domain, now).await?;
    bb_db::commit(tx).await?;
    Ok(status)
}

/// `crawl resume <domain>`: switches the domain on and closes its breaker.
pub async fn resume(env: &Env, domain: &str) -> Result<DomainStatus> {
    let domain = normalise_domain(domain)?;
    let now = env.clock.now();
    let mut tx = bb_db::begin(&env.pool).await?;
    if !repo::source::resume_domain(&mut tx, &domain).await? {
        return Err(Error::not_found(format!("source_domain {domain}")));
    }
    let entry = AuditEntry::new(actor::system("cli"), "source_domain.resume")
        .target("source_domain", &domain);
    repo::audit::append(&mut tx, &entry).await?;
    let status = domain_status(&mut tx, &domain, now).await?;
    bb_db::commit(tx).await?;
    Ok(status)
}

/// One feed in the status report.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FeedStatus {
    /// Connector.
    pub connector: String,
    /// The seed.
    pub seed: serde_json::Value,
    /// Hours between runs.
    pub interval_hours: f64,
    /// Next run.
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_due_at: Option<OffsetDateTime>,
    /// Outcome of the last run.
    pub last_status: Option<String>,
    /// Switch.
    pub enabled: bool,
}

/// `crawl status`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CrawlStatus {
    /// Whether the fetch layer replays fixtures.
    pub replay: bool,
    /// Due `(entity, connector)` pairs per connector.
    pub due: Vec<(String, i64)>,
    /// Domains that are not simply `closed`, plus every domain that has a
    /// cap or was used today.
    pub domains: Vec<DomainStatus>,
    /// Connector budgets used today.
    pub connector_budgets: Vec<(String, i32)>,
    /// Feeds.
    pub feeds: Vec<FeedStatus>,
    /// Bytes in the snapshot store, by the database's count.
    pub snapshot_bytes: i64,
    /// The cap on that.
    pub snapshot_cap_bytes: u64,
}

/// `crawl status`: breaker states, budgets, due counts, feeds, storage.
pub async fn status(env: &Env) -> Result<CrawlStatus> {
    let ingest = Ingest::shared(env)?;
    let now = env.clock.now();
    let mut conn = bb_db::acquire(&env.pool).await?;
    let used = repo::crawl::budget_used_all(&mut conn, env.clock.today()).await?;
    let docs =
        repo::source::docs_per_domain_since(&mut conn, now - time::Duration::hours(24)).await?;
    let mut domains = Vec::new();
    for row in repo::source::list_domains(&mut conn).await? {
        let used_today = used
            .iter()
            .find(|(scope, _)| scope.strip_prefix("domain:") == Some(row.domain.as_str()))
            .map_or(0, |(_, n)| *n);
        let docs_24h = docs
            .iter()
            .find(|(d, _)| *d == row.domain)
            .map_or(0, |(_, n)| *n);
        let state = breaker::state_name(row.enabled, row.blocked_until, row.breaker_trips, now);
        if state == "closed" && used_today == 0 && docs_24h == 0 && row.daily_cap.is_none() {
            continue;
        }
        domains.push(DomainStatus {
            domain: row.domain,
            state: state.to_owned(),
            blocked_until: row.blocked_until,
            breaker_trips: row.breaker_trips,
            min_delay_ms: row.min_delay_ms,
            daily_cap: row.daily_cap,
            used_today,
            docs_24h,
        });
    }
    let connector_budgets = used
        .iter()
        .filter_map(|(scope, n)| scope.strip_prefix("connector:").map(|c| (c.to_owned(), *n)))
        .collect();
    let feeds = repo::crawl::list_feeds(&mut conn, None)
        .await?
        .into_iter()
        .map(|f| FeedStatus {
            connector: f.connector,
            seed: f.seed,
            interval_hours: f.interval_secs / 3600.0,
            next_due_at: f.next_due_at,
            last_status: f.last_status,
            enabled: f.enabled,
        })
        .collect();
    Ok(CrawlStatus {
        replay: ingest.fetcher.is_replay(),
        due: repo::crawl::count_due(&mut conn, now).await?,
        domains,
        connector_budgets,
        feeds,
        snapshot_bytes: repo::source::snapshot_bytes_used(&mut conn).await?,
        snapshot_cap_bytes: env.cfg.object_store.snapshot_cap_bytes,
    })
}

/// Result of `crawl reparse`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ReparseReport {
    /// Documents reset to `pending`.
    pub documents: u64,
    /// `doc.parse` jobs enqueued.
    pub enqueued: u64,
}

/// `crawl reparse --connector <name> [--since <time>] [--limit N]`: re-runs
/// the parser over stored bodies (after a parser fix). Nothing is fetched.
pub async fn reparse(
    env: &Env,
    connector: &str,
    since: Option<OffsetDateTime>,
    limit: Option<u64>,
) -> Result<ReparseReport> {
    let ingest = Ingest::shared(env)?;
    if ingest.registry.get(connector).is_none() && connector != MANUAL_CONNECTOR {
        return Err(Error::invalid(format!("unknown connector {connector}")));
    }
    let mut report = ReparseReport::default();
    let max = limit.unwrap_or(u64::MAX);
    let mut after: Option<DocId> = None;
    while report.documents < max {
        let page_size = i64::try_from((max - report.documents).min(500)).unwrap_or(500);
        let mut tx = bb_db::begin(&env.pool).await?;
        let ids =
            repo::source::docs_for_reparse(&mut tx, connector, since, after, page_size).await?;
        let Some(last) = ids.last() else {
            break;
        };
        after = Some(*last);
        report.documents += repo::source::reset_parse_pending(&mut tx, &ids).await?;
        for id in &ids {
            let opts = EnqueueOpts::priority(priority::BACKFILL_MAX);
            if bb_db::queue::enqueue(&mut tx, &DocParse { v: 1, doc_id: *id }, opts)
                .await?
                .is_some()
            {
                report.enqueued += 1;
            }
        }
        bb_db::commit(tx).await?;
        if ids.len() < usize::try_from(page_size).unwrap_or(500) {
            break;
        }
    }
    Ok(report)
}

/// `crawl priority --explain <entity>`: the score and its four terms.
pub async fn priority_explain(env: &Env, entity_id: EntityId) -> Result<ScoreExplain> {
    let ingest = Ingest::shared(env)?;
    maint::explain(&ingest, entity_id).await
}

/// `crawl priority --recompute [--full]`: runs `maint.crawl_priority` now.
/// Returns the number of entities whose score changed.
pub async fn priority_recompute(env: &Env, full: bool) -> Result<u64> {
    let ingest = Ingest::shared(env)?;
    maint::recompute_priorities(&ingest, full).await
}

/// One connector in `crawl connectors`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConnectorInfo {
    /// Name.
    pub name: String,
    /// `[connectors.<name>] enabled`.
    pub enabled: bool,
    /// Its required secret is configured (or it needs none).
    pub has_credentials: bool,
    /// Secret it needs.
    pub required_secret: Option<String>,
    /// Daily cap from the config.
    pub daily_cap: Option<u32>,
    /// Registered API / dump prefixes.
    pub api_surface: Vec<String>,
    /// Entity kinds it fetches profiles for.
    pub applies_to: Vec<String>,
    /// Bodies are kept.
    pub keeps_snapshots: bool,
}

/// `crawl connectors`: every connector with its switch and surface.
#[allow(clippy::unused_async)] // async like every other operation in this module
pub async fn connectors(env: &Env) -> Result<Vec<ConnectorInfo>> {
    let ingest = Ingest::shared(env)?;
    Ok(ingest
        .registry
        .all()
        .iter()
        .map(|c| {
            let access = ingest.fetcher.gate().access(c.name());
            ConnectorInfo {
                name: c.name().to_owned(),
                enabled: ingest.registry.is_enabled(c.name()),
                has_credentials: access.is_some_and(|a| a.has_credentials),
                required_secret: c.required_secret().map(str::to_owned),
                daily_cap: access.and_then(|a| a.daily_cap),
                api_surface: c
                    .api_surface()
                    .iter()
                    .map(|e| format!("{}{} ({:?})", e.host, e.path_prefix, e.kind))
                    .collect(),
                applies_to: EntityKind::ALL
                    .iter()
                    .filter(|k| c.applies_to(**k))
                    .map(|k| k.as_str().to_owned())
                    .collect(),
                keeps_snapshots: c.snapshot_policy() == SnapshotPolicy::Keep,
            }
        })
        .collect())
}

/// Result of `crawl record`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecordReport {
    /// Path of the fixture's meta file.
    pub fixture: String,
    /// HTTP status recorded.
    pub status: u16,
    /// Body bytes.
    pub bytes: usize,
    /// Whether the connector's parser accepts the body.
    pub parses: bool,
}

/// `crawl record <connector> <url> [--tag T] [--dir D]`: fetches one URL
/// live — through the gate, the limiter and the breaker like any other
/// request — and writes it as a replay fixture. Refused in replay mode.
pub async fn record(
    env: &Env,
    connector: &str,
    url: &str,
    tag: Option<&str>,
    dir: Option<&Path>,
) -> Result<RecordReport> {
    let ingest = Ingest::shared(env)?;
    if ingest.fetcher.is_replay() {
        return Err(Error::forbidden(
            "crawl record needs a live fetch layer (fetch.replay = false)",
        ));
    }
    let c = ingest.registry.enabled(connector)?;
    let parsed = Url::parse(url).map_err(|e| Error::invalid(format!("url {url}: {e}")))?;
    let mut req = FetchRequest::new(parsed.clone())
        .accept(ACCEPT_DOCUMENT)
        .index();
    req.tag = tag.map(str::to_owned);
    let fetched = match ingest.fetcher.get(c.name(), &req, None).await? {
        FetchOutcome::Fetched(f) => f,
        other => {
            return Err(Error::upstream_fatal(
                c.name(),
                format!("nothing to record: {other:?}"),
            ))
        }
    };
    // Only headers a parser or the fetch layer reads are kept; cookies and
    // server internals stay out of the repository.
    let mut headers = std::collections::BTreeMap::new();
    for name in ["content-type", "etag", "last-modified", "x-robots-tag"] {
        if let Some(v) = fetched.header(name) {
            headers.insert(name.to_owned(), v.to_owned());
        }
    }
    let default_dir = env.cfg.fetch.replay_dir.clone();
    let store = ReplayStore::new(
        dir.map_or_else(|| Path::new(&default_dir).to_path_buf(), Path::to_path_buf),
    );
    let meta = FixtureMeta {
        url: parsed.as_str().to_owned(),
        status: fetched.status,
        headers,
    };
    let path = store.save(c.name(), &meta, &fetched.body).await?;
    let raw = crate::connector::RawDoc {
        doc_id: DocId::new(),
        url: fetched.final_url.as_str().to_owned(),
        url_canonical: fetched.canonical.clone(),
        content_type: fetched.content_type.clone(),
        body: fetched.body.clone(),
        fetched_at: fetched.fetched_at,
        role: RequestRole::Primary,
        tag: tag.map(str::to_owned),
        fetch_ref: None,
    };
    Ok(RecordReport {
        fixture: path.display().to_string(),
        status: fetched.status,
        bytes: fetched.body.len(),
        parses: c.parse(&raw).is_ok(),
    })
}

/// One recurring news query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewsQuery {
    /// Entity the query is for.
    pub entity_id: EntityId,
    /// Its name.
    pub name: String,
    /// The query text (`Seed::Query::text`).
    pub query: String,
    /// `true` when the `crawl_feed` row was created by this call.
    pub created: bool,
}

/// `crawl news-queries [--apply]`: the weekly news query of every entity
/// published at tier 3 or above whose name is distinctive enough to search
/// for. With `apply`, the queries are written to `crawl_feed`.
pub async fn news_queries(env: &Env, apply: bool) -> Result<Vec<NewsQuery>> {
    let kinds: Vec<String> = [
        EntityKind::Band,
        EntityKind::Label,
        EntityKind::Festival,
        EntityKind::Org,
    ]
    .iter()
    .map(|k| k.as_str().to_owned())
    .collect();
    let mut tx = bb_db::begin(&env.pool).await?;
    let mut out = Vec::new();
    for (id, _kind, name, _tier) in repo::crawl::flagged_names(&mut tx, 3, &kinds).await? {
        let Some(query) = news::query_for_name(&name) else {
            continue;
        };
        let mut created = false;
        if apply {
            let seed = serde_json::to_value(Seed::Query {
                text: query.clone(),
                lang: None,
            })?;
            created =
                repo::crawl::upsert_feed(&mut tx, "news", &seed, news::QUERY_INTERVAL_SECS, true)
                    .await?;
        }
        out.push(NewsQuery {
            entity_id: EntityId(id),
            name,
            query,
            created,
        });
    }
    bb_db::commit(tx).await?;
    Ok(out)
}

/// Result of a manual upload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UploadReport {
    /// The document (new, or the existing one with the same content).
    pub doc_id: DocId,
    /// `false` when the same content was already stored under the URL.
    pub created: bool,
    /// Snapshot key.
    pub snapshot_key: String,
}

/// `crawl upload`: stores a document a staff member obtained by hand (a PDF
/// report, a page saved from a browser) on the `manual_upload` basis. The
/// body is snapshotted and parsed like a fetched one. `source_url` is where
/// it came from, when it has a URL; `reference` is a free-text citation.
pub async fn manual_upload(
    env: &Env,
    source_url: Option<&str>,
    content_type: &str,
    body: Vec<u8>,
    entity_id: Option<EntityId>,
    uploaded_by: Uuid,
    reference: Option<&str>,
) -> Result<UploadReport> {
    if body.is_empty() {
        return Err(Error::invalid("empty upload"));
    }
    if body.len() > MANUAL_MAX_BYTES {
        return Err(Error::invalid(format!(
            "upload larger than {MANUAL_MAX_BYTES} bytes"
        )));
    }
    let media = crate::fetch::client::media_type(content_type);
    if !crate::fetch::client::accepted_content_type(&media) || media.is_empty() {
        return Err(Error::invalid(format!(
            "content type {content_type:?} is not stored"
        )));
    }
    let snapshots = env.buckets.snapshots.as_ref();
    let stored = snapshot::store(snapshots, &body).await?;
    let (url, canonical, domain) = if let Some(u) = source_url {
        let c = canon::canonicalize(u)?;
        if canon::is_excluded(&c) {
            return Err(Error::forbidden(format!(
                "{} is on the excluded list",
                canon::registrable_domain(&c)
            )));
        }
        (
            u.trim().to_owned(),
            c.as_str().to_owned(),
            canon::registrable_domain(&c),
        )
    } else {
        let u = format!("https://{MANUAL_DOMAIN}/{}", hex::encode(&stored.hash));
        (u.clone(), u, MANUAL_DOMAIN.to_owned())
    };
    {
        let mut conn = bb_db::acquire(&env.pool).await?;
        if repo::source::is_suppressed(&mut conn, "url", std::slice::from_ref(&canonical)).await?
            || repo::source::is_suppressed(&mut conn, "domain", std::slice::from_ref(&domain))
                .await?
        {
            return Err(Error::forbidden("the URL or its domain is suppressed"));
        }
    }
    let now = env.clock.now();
    let doc_id = DocId::new();
    let sidecar = Sidecar {
        requested_url: url.clone(),
        final_url: url.clone(),
        redirects: Vec::new(),
        status: 200,
        headers: std::collections::BTreeMap::new(),
        basis: Some(AccessBasis::ManualUpload),
        robots_hash: None,
        rendered: false,
        uploaded_by: Some(uploaded_by.to_string()),
        reference: reference.map(str::to_owned),
        connector: MANUAL_CONNECTOR.to_owned(),
        role: RequestRole::Primary,
        tag: None,
        fetch_ref: None,
        entity_id,
        priority: Some(priority::STAFF),
    };
    snapshot::put_sidecar(snapshots, doc_id, &sidecar).await?;
    let new = NewDoc {
        id: doc_id,
        url,
        url_canonical: canonical,
        domain: domain.clone(),
        connector: MANUAL_CONNECTOR.to_owned(),
        fetched_at: now,
        http_status: 200,
        content_type: Some(media),
        content_hash: stored.hash.clone(),
        snapshot_key: stored.key.clone(),
        snapshot_bytes: stored.compressed_bytes,
        etag: None,
        last_modified: None,
        robots_ok: false,
        access_basis: AccessBasis::ManualUpload,
        uploaded_by: Some(uploaded_by),
        title: None,
        published_at: None,
    };
    let default_delay = i32::try_from(env.cfg.fetch.default_delay_ms).unwrap_or(i32::MAX);
    let mut tx = bb_db::begin(&env.pool).await?;
    repo::source::ensure_domain(&mut tx, &domain, default_delay).await?;
    let inserted = repo::source::insert_doc(&mut tx, &new).await?;
    let id = inserted.doc_id();
    if let Some(entity) = entity_id {
        repo::entity::require(&mut tx, entity).await?;
        repo::source::link_doc_entity(&mut tx, id, entity, false).await?;
    }
    let created = !matches!(inserted, repo::source::DocInsert::Unchanged(_));
    if created {
        bb_db::queue::enqueue(
            &mut tx,
            &DocParse { v: 1, doc_id: id },
            EnqueueOpts::priority(priority::STAFF),
        )
        .await?;
    }
    let entry = AuditEntry::new(actor::system("cli"), "source_doc.manual_upload")
        .target("source_doc", id)
        .payload(serde_json::json!({ "uploaded_by": uploaded_by, "reference": reference, "bytes": body.len() }));
    repo::audit::append(&mut tx, &entry).await?;
    bb_db::commit(tx).await?;
    Ok(UploadReport {
        doc_id: id,
        created,
        snapshot_key: stored.key,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_are_normalised() {
        assert_eq!(
            normalise_domain(" WWW.Example.org ").unwrap(),
            "example.org"
        );
        assert!(normalise_domain("https://example.org/").is_err());
        assert!(normalise_domain("").is_err());
    }

    #[test]
    fn excluded_urls_are_refused() {
        assert!(url_ref("not a url", EntityKind::Band).is_err());
        let ok = url_ref("https://example.org/a?utm_source=x", EntityKind::Band).unwrap();
        assert_eq!(ok.url.unwrap().as_str(), "https://example.org/a");
    }
}
