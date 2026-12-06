//! The `Connector` trait, the record types a parser returns, and the
//! connector registry (`docs/02-ingestion-connectors/connector-trait.md`).
//!
//! A connector has no HTTP client (ADR I-01). It says *what* to request
//! ([`Connector::plan`]) and turns a stored body into records
//! ([`Connector::parse`]); the fetch layer does the requesting. `discover`
//! reaches the network only through [`DiscoverCtx::get`].

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use bb_core::config::{Config, ConnectorConfig};
use bb_core::enums::{AccessBasis, EdgeKind, EntityKind};
use bb_core::ids::{DocId, EntityId};
use bb_core::text::{match_form, TextBlock};
use bb_core::time::PartialDate;
use bb_core::{Error, Result};
use bb_db::queue::JobCtx;
use bb_db::repo;
use bb_db::Conn;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use url::Url;

pub use bb_core::jobs::{FetchRef, Seed};

use crate::fetch::{canon, FetchOutcome};
use crate::terms::TermSet;
use crate::Ingest;

/// `Accept` value for HTML pages.
pub const ACCEPT_HTML: &str = "text/html,application/xhtml+xml;q=0.9";
/// `Accept` value for JSON APIs.
pub const ACCEPT_JSON: &str = "application/json";
/// `Accept` value for feeds.
pub const ACCEPT_FEED: &str =
    "application/atom+xml,application/rss+xml,application/xml;q=0.9,text/xml;q=0.8";
/// `Accept` value for pages that may be HTML or PDF.
pub const ACCEPT_DOCUMENT: &str =
    "text/html,application/xhtml+xml;q=0.9,application/pdf;q=0.8,text/plain;q=0.5";
/// `Accept` value for SPARQL JSON results.
pub const ACCEPT_SPARQL: &str = "application/sparql-results+json,application/json;q=0.9";

/// Whether a registered endpoint is an API or a dump location.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointKind {
    /// Used on the `api_terms` basis.
    Api,
    /// Used on the `dump_licence` basis; the body size cap is lifted.
    Dump,
}

/// One entry of a connector's compiled-in API surface: a host and a path
/// prefix. A connector cannot extend its surface at run time (ADR I-02).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ApiEndpoint {
    /// Exact host name, or a suffix starting with `.` (`.wikipedia.org`).
    pub host: &'static str,
    /// Path prefix.
    pub path_prefix: &'static str,
    /// API or dump.
    pub kind: EndpointKind,
}

impl ApiEndpoint {
    /// An API endpoint.
    #[must_use]
    pub const fn api(host: &'static str, path_prefix: &'static str) -> Self {
        Self {
            host,
            path_prefix,
            kind: EndpointKind::Api,
        }
    }

    /// A dump location.
    #[must_use]
    pub const fn dump(host: &'static str, path_prefix: &'static str) -> Self {
        Self {
            host,
            path_prefix,
            kind: EndpointKind::Dump,
        }
    }

    /// Whether `url` falls inside this endpoint.
    #[must_use]
    pub fn matches(&self, url: &Url) -> bool {
        let Some(host) = url.host_str() else {
            return false;
        };
        let host_ok = if let Some(suffix) = self.host.strip_prefix('.') {
            host == suffix || host.ends_with(self.host)
        } else {
            host == self.host
        };
        host_ok && url.path().starts_with(self.path_prefix)
    }
}

/// Whether fetched bodies are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotPolicy {
    /// Snapshot, `source_doc`, parse from the store.
    Keep,
    /// Parse in memory and discard; no `source_doc` (Reddit, ADR I-08).
    Ephemeral,
}

/// Which entities the scheduler's backfill top-up may enqueue for a
/// connector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backfill {
    /// Only on demand or through discovery.
    None,
    /// Any entity of an applicable kind.
    AnyEntity,
    /// Entities that have an external ID of this source.
    WithExternalId(&'static str),
}

/// How a document fetched for an entity relates to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocRelation {
    /// The document is a profile of the entity.
    About,
    /// The document mentions the entity (articles).
    Mentions,
}

/// What is already stored about the entity a fetch is for. Lets `plan` build
/// API URLs from IDs asserted by another source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownIds {
    /// The entity, when the fetch is for one.
    pub entity_id: Option<EntityId>,
    /// Its kind.
    pub kind: Option<EntityKind>,
    /// Its display name.
    pub name: Option<String>,
    /// More than one active entity of that kind has the same matching-form
    /// name, so a lookup by name is unsafe.
    pub name_shared: bool,
    /// External IDs by source key.
    pub ids: BTreeMap<String, Vec<String>>,
}

impl KnownIds {
    /// The first ID of a source.
    #[must_use]
    pub fn first(&self, source: &str) -> Option<&str> {
        self.ids
            .get(source)
            .and_then(|v| v.first())
            .map(String::as_str)
    }

    /// Every ID of a source.
    #[must_use]
    pub fn all(&self, source: &str) -> &[String] {
        match self.ids.get(source) {
            Some(v) => v.as_slice(),
            None => &[],
        }
    }

    /// Loads the known facts of an entity.
    pub async fn load(conn: &mut Conn, entity_id: EntityId) -> Result<Self> {
        let entity = repo::entity::require(conn, entity_id).await?;
        let mut ids: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for x in repo::entity::external_ids(conn, entity_id).await? {
            ids.entry(x.source).or_default().push(x.external_id);
        }
        let same =
            repo::entity::find_by_name_norm(conn, Some(entity.kind), &entity.name_norm, 2).await?;
        Ok(Self {
            entity_id: Some(entity_id),
            kind: Some(entity.kind),
            name: Some(entity.canonical_name),
            name_shared: same.len() > 1,
            ids,
        })
    }
}

/// Role of a request within a plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestRole {
    /// The document the reference is about.
    #[default]
    Primary,
    /// An extra request (index, revision check, fragment).
    Supplement,
}

/// One request a connector wants made. GET only; no headers beyond `Accept`;
/// no body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRequest {
    /// URL to request.
    pub url: Url,
    /// `Accept` header value.
    pub accept: &'static str,
    /// Role within the plan.
    pub role: RequestRole,
    /// Basis the connector expects; the gate decides.
    pub basis_hint: Option<AccessBasis>,
    /// Connector-private page type, handed back to `parse` in [`RawDoc::tag`].
    pub tag: Option<String>,
    /// `source_doc.url` to store instead of the requested URL (e.g. a
    /// Wikipedia revision permalink).
    pub store_url: Option<String>,
    /// `source_doc.url_canonical` to store instead of the canonical form of
    /// the requested URL.
    pub store_canonical: Option<String>,
    /// Send `If-None-Match` / `If-Modified-Since` from the stored version.
    pub conditional: bool,
    /// When the body is unchanged, still run `parse` for its follow-up
    /// references (index documents such as a sitelink list).
    pub follow_unchanged: bool,
}

impl FetchRequest {
    /// A primary, conditional HTML request.
    #[must_use]
    pub fn new(url: Url) -> Self {
        Self {
            url,
            accept: ACCEPT_HTML,
            role: RequestRole::Primary,
            basis_hint: None,
            tag: None,
            store_url: None,
            store_canonical: None,
            conditional: true,
            follow_unchanged: false,
        }
    }

    /// A JSON API request.
    #[must_use]
    pub fn json(url: Url) -> Self {
        Self {
            accept: ACCEPT_JSON,
            basis_hint: Some(AccessBasis::ApiTerms),
            ..Self::new(url)
        }
    }

    /// Sets the `Accept` value.
    #[must_use]
    pub fn accept(mut self, accept: &'static str) -> Self {
        self.accept = accept;
        self
    }

    /// Sets the page-type tag.
    #[must_use]
    pub fn tag(mut self, tag: &str) -> Self {
        self.tag = Some(tag.to_owned());
        self
    }

    /// Marks the request as a supplement.
    #[must_use]
    pub fn supplement(mut self) -> Self {
        self.role = RequestRole::Supplement;
        self
    }

    /// Stores the document under another URL and canonical URL.
    #[must_use]
    pub fn store_as(mut self, url: impl Into<String>, canonical: impl Into<String>) -> Self {
        self.store_url = Some(url.into());
        self.store_canonical = Some(canonical.into());
        self
    }

    /// Marks the request as an index: no conditional headers, and follow-up
    /// references are produced even when the body is unchanged.
    #[must_use]
    pub fn index(mut self) -> Self {
        self.conditional = false;
        self.follow_unchanged = true;
        self
    }
}

/// What `parse` sees: one stored body.
#[derive(Debug, Clone)]
pub struct RawDoc {
    /// The document.
    pub doc_id: DocId,
    /// `source_doc.url`.
    pub url: String,
    /// `source_doc.url_canonical`.
    pub url_canonical: String,
    /// `Content-Type` without parameters.
    pub content_type: Option<String>,
    /// The body exactly as fetched.
    pub body: Bytes,
    /// Fetch time.
    pub fetched_at: OffsetDateTime,
    /// Role of the request that fetched it.
    pub role: RequestRole,
    /// Page-type tag from the request.
    pub tag: Option<String>,
    /// The reference the fetch job was for.
    pub fetch_ref: Option<FetchRef>,
}

impl RawDoc {
    /// The body as text (invalid UTF-8 replaced).
    #[must_use]
    pub fn text(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.body)
    }

    /// The body as JSON.
    pub fn json(&self) -> std::result::Result<Value, ParseError> {
        serde_json::from_slice(&self.body).map_err(|e| ParseError::Malformed(format!("json: {e}")))
    }

    /// Whether the request tag equals `tag`.
    #[must_use]
    pub fn tag_is(&self, tag: &str) -> bool {
        self.tag.as_deref() == Some(tag)
    }

    /// The hint of the reference the fetch was for.
    #[must_use]
    pub fn hint(&self) -> Option<&str> {
        self.fetch_ref.as_ref().and_then(|r| r.hint.as_deref())
    }

    /// Whether the body is a PDF.
    #[must_use]
    pub fn is_pdf(&self) -> bool {
        self.content_type.as_deref() == Some("application/pdf") || self.body.starts_with(b"%PDF-")
    }
}

/// A reference found by discovery or by a parser, with the connector that
/// should fetch it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredRef {
    /// Connector that fetches the reference.
    pub connector: String,
    /// The reference.
    pub fetch_ref: FetchRef,
    /// Job priority.
    pub priority: i16,
    /// Entity the fetch is for, when discovery knows it.
    pub entity_id: Option<EntityId>,
}

/// Result of `discover`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Discovery {
    /// References to fetch.
    pub refs: Vec<DiscoveredRef>,
    /// Continuation, enqueued as a new `crawl.discover` job.
    pub next: Option<Seed>,
    /// Leads found by an ephemeral connector.
    pub leads: Vec<LeadRecord>,
    /// Records written directly (dump imports), for the job log.
    pub records_written: u64,
}

/// An identifier at a source: `(entity_external_id.source, external_id)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ExtRef {
    /// Source key: `mb`, `wikidata`, `discogs`, `ma`, `lastfm`, `bandcamp`,
    /// `bluesky`.
    pub source: String,
    /// ID at that source.
    pub external_id: String,
}

impl ExtRef {
    /// Builds a reference.
    #[must_use]
    pub fn new(source: &str, external_id: impl Into<String>) -> Self {
        Self {
            source: source.to_owned(),
            external_id: external_id.into(),
        }
    }

    /// `source:external_id`, the form used in suppression entries.
    #[must_use]
    pub fn key(&self) -> String {
        format!("{}:{}", self.source, self.external_id)
    }
}

/// Kind of an alias; maps to `entity_alias.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AliasKind {
    /// The source's main name.
    Primary,
    /// Any other name.
    Alias,
    /// A transliteration.
    Transliteration,
    /// An earlier name.
    FormerName,
    /// A person's legal name (personal data, G-12).
    LegalName,
    /// An abbreviation.
    Abbreviation,
}

impl AliasKind {
    /// The database string.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Alias => "alias",
            Self::Transliteration => "transliteration",
            Self::FormerName => "former_name",
            Self::LegalName => "legal_name",
            Self::Abbreviation => "abbreviation",
        }
    }
}

/// One alias of an entity record. The writer computes `alias_norm` and the
/// script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AliasRecord {
    /// As written.
    pub alias: String,
    /// Kind.
    pub kind: AliasKind,
    /// BCP 47 language, when the source gives one.
    pub lang: Option<String>,
}

impl AliasRecord {
    /// A plain alias.
    #[must_use]
    pub fn new(alias: impl Into<String>) -> Self {
        Self {
            alias: alias.into(),
            kind: AliasKind::Alias,
            lang: None,
        }
    }

    /// An alias of a given kind.
    #[must_use]
    pub fn of_kind(alias: impl Into<String>, kind: AliasKind) -> Self {
        Self {
            alias: alias.into(),
            kind,
            lang: None,
        }
    }

    /// Sets the language.
    #[must_use]
    pub fn lang(mut self, lang: Option<&str>) -> Self {
        self.lang = lang.map(str::to_owned).filter(|l| !l.is_empty());
        self
    }
}

/// An entity as one source describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityRecord {
    /// The source's identifier.
    pub ext: ExtRef,
    /// Kind.
    pub kind: EntityKind,
    /// Main name at the source.
    pub name: String,
    /// Other names.
    pub aliases: Vec<AliasRecord>,
    /// ISO 3166-1 alpha-2.
    pub country: Option<String>,
    /// First active year.
    pub begin_year: Option<i16>,
    /// Last active year.
    pub end_year: Option<i16>,
    /// Disambiguation text.
    pub disambiguation: Option<String>,
    /// Canonical page of the ID.
    pub url: Option<String>,
    /// The record carries a metal scope signal. Never unsets `in_scope`.
    pub in_scope_hint: bool,
}

impl EntityRecord {
    /// A record with only the mandatory fields.
    #[must_use]
    pub fn new(ext: ExtRef, kind: EntityKind, name: impl Into<String>) -> Self {
        Self {
            ext,
            kind,
            name: name.into(),
            aliases: Vec::new(),
            country: None,
            begin_year: None,
            end_year: None,
            disambiguation: None,
            url: None,
            in_scope_hint: false,
        }
    }
}

/// One end of an edge. When the reference is not stored yet and a name is
/// given, the writer creates a stub entity (name + kind only) so the edge is
/// not lost; without a name the edge waits for the endpoint to appear.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeEnd {
    /// The endpoint's identifier.
    pub ext: ExtRef,
    /// Kind of a stub, should one be needed.
    pub kind: EntityKind,
    /// Name of a stub, should one be needed.
    pub name: Option<String>,
}

impl EdgeEnd {
    /// An endpoint that may be created as a stub.
    #[must_use]
    pub fn named(ext: ExtRef, kind: EntityKind, name: impl Into<String>) -> Self {
        let name: String = name.into();
        Self {
            ext,
            kind,
            name: (!name.trim().is_empty()).then_some(name),
        }
    }

    /// An endpoint that must already exist.
    #[must_use]
    pub fn known(ext: ExtRef, kind: EntityKind) -> Self {
        Self {
            ext,
            kind,
            name: None,
        }
    }
}

/// A fact from a structured source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EdgeRecord {
    /// Source end (direction by kind; see `bb_core::enums::EdgeKind`).
    pub src: EdgeEnd,
    /// Destination end.
    pub dst: EdgeEnd,
    /// Kind.
    pub kind: EdgeKind,
    /// Start, when known.
    pub start: Option<PartialDate>,
    /// End, when known.
    pub end: Option<PartialDate>,
    /// Release that evidences the edge.
    pub via_release: Option<EdgeEnd>,
    /// Free attributes (`role`, `catno`, `lineup`, `roster`, `active`).
    pub attrs: Value,
    /// For `member_of_org` candidates from Wikidata `P463`: write `member_of`
    /// instead when the destination turns out to be a band.
    pub kind_by_dst: bool,
}

impl EdgeRecord {
    /// An edge with no dates or attributes.
    #[must_use]
    pub fn new(src: EdgeEnd, dst: EdgeEnd, kind: EdgeKind) -> Self {
        Self {
            src,
            dst,
            kind,
            start: None,
            end: None,
            via_release: None,
            attrs: Value::Object(serde_json::Map::new()),
            kind_by_dst: false,
        }
    }

    /// Adds one attribute.
    #[must_use]
    pub fn attr(mut self, key: &str, value: impl Into<Value>) -> Self {
        if let Value::Object(map) = &mut self.attrs {
            map.insert(key.to_owned(), value.into());
        }
        self
    }
}

/// "The entity with ID `subject` also has ID `other`" (e.g. Wikidata says
/// Q123 has `MusicBrainz` ID X).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdAssertion {
    /// The entity the statement is about.
    pub subject: ExtRef,
    /// The asserted identifier.
    pub other: ExtRef,
    /// Canonical page of the asserted identifier.
    pub url: Option<String>,
}

/// Text produced by a parser.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub enum TextOutput {
    /// No text.
    #[default]
    None,
    /// Typed blocks; the connector knows which parts are prose.
    Blocks(Vec<TextBlock>),
    /// A generic article (or a PDF): main-content extraction is done later.
    MainContent,
}

impl TextOutput {
    /// Number of blocks (`MainContent` counts as one).
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            Self::None => 0,
            Self::Blocks(b) => b.len(),
            Self::MainContent => 1,
        }
    }

    /// Whether there is no text.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A lead from a lead-only connector; becomes a `tip`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeadRecord {
    /// The URL a reviewer should look at.
    pub url: String,
    /// Where the lead was found (a permalink), never content.
    pub found_at: Option<String>,
    /// Entity the lead seems to concern.
    pub entity_id: Option<EntityId>,
}

/// Document metadata found by a parser.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocMeta {
    /// Title.
    pub title: Option<String>,
    /// Publication time.
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub published_at: Option<OffsetDateTime>,
    /// Language hint (BCP 47 primary subtag).
    pub lang: Option<String>,
    /// `<link rel="canonical">` when it points at another URL.
    pub canonical_url: Option<String>,
}

/// A follow-up reference produced by a parser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowUp {
    /// Connector that fetches it.
    pub connector: String,
    /// The reference.
    pub fetch_ref: FetchRef,
    /// Job priority.
    pub priority: i16,
    /// Entity the follow-up is for, by identifier.
    pub about: Option<ExtRef>,
    /// The follow-up is for the same entity as the parsed document.
    pub same_entity: bool,
    /// Enqueue only when the parse produced at least one new sub-document
    /// (feed pagination that stops at the newest stored item).
    pub only_if_new: bool,
}

impl FollowUp {
    /// A follow-up for the parsed document's own entity.
    #[must_use]
    pub fn same_entity(connector: &str, fetch_ref: FetchRef, priority: i16) -> Self {
        Self {
            connector: connector.to_owned(),
            fetch_ref,
            priority,
            about: None,
            same_entity: true,
            only_if_new: false,
        }
    }

    /// A follow-up not tied to the document's entity.
    #[must_use]
    pub fn other(connector: &str, fetch_ref: FetchRef, priority: i16) -> Self {
        Self {
            connector: connector.to_owned(),
            fetch_ref,
            priority,
            about: None,
            same_entity: false,
            only_if_new: false,
        }
    }
}

/// A document carved out of a larger response (one Bluesky post out of a
/// feed page). It is snapshotted and parsed like a fetched body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubDoc {
    /// `source_doc.url` and canonical URL.
    pub url: String,
    /// Content type of `body`.
    pub content_type: String,
    /// The body.
    pub body: Vec<u8>,
    /// Page-type tag for `parse`.
    pub tag: String,
    /// Publication time.
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub published_at: Option<OffsetDateTime>,
}

/// An entity-level weak signal (G-16) for `weak_label`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeakSignal {
    /// The entity, by identifier; `None` = the document's own entity.
    pub subject: Option<ExtRef>,
    /// `weak_label.source`.
    pub source: String,
    /// `weak_label.signal`.
    pub signal: String,
    /// `weak_label.value`.
    pub value: f32,
}

/// Everything a parser found in one document.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ParsedRecords {
    /// Entities described by the document.
    pub entities: Vec<EntityRecord>,
    /// Edges.
    pub edges: Vec<EdgeRecord>,
    /// Cross-source identifier statements.
    pub id_assertions: Vec<IdAssertion>,
    /// Identifiers of the document's own entity (the entity the fetch job
    /// was for), e.g. the Last.fm slug found in a tag response.
    pub self_ids: Vec<ExtRef>,
    /// Text.
    pub text: TextOutput,
    /// Entities this document is a profile of.
    pub about: Vec<ExtRef>,
    /// Follow-up references.
    pub follow: Vec<FollowUp>,
    /// Leads (lead-only connectors).
    pub leads: Vec<LeadRecord>,
    /// Title, publication time, language.
    pub doc_meta: DocMeta,
    /// Documents carved out of this one.
    pub sub_docs: Vec<SubDoc>,
    /// Weak signals.
    pub weak: Vec<WeakSignal>,
    /// List items whose text should be matched against known aliases to
    /// write a weak signal `(source, signal)` for each entity named.
    pub weak_names: Vec<String>,
}

impl ParsedRecords {
    /// Number of structured records (entities, edges, assertions).
    #[must_use]
    pub fn record_count(&self) -> usize {
        self.entities.len() + self.edges.len() + self.id_assertions.len() + self.self_ids.len()
    }

    /// Whether the parse produced nothing at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.record_count() == 0
            && self.text.is_empty()
            && self.sub_docs.is_empty()
            && self.leads.is_empty()
    }
}

/// Why a body could not be parsed.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ParseError {
    /// The upstream layout changed: a selector or field that must exist was
    /// not found. Counted in `bb_parse_drift_total{connector}`.
    #[error("layout drift: {0}")]
    Drift(String),
    /// The body is not what its type says (broken JSON, truncated XML).
    #[error("malformed document: {0}")]
    Malformed(String),
    /// The connector has no parser for this kind of document.
    #[error("unsupported document: {0}")]
    Unsupported(String),
}

/// A source connector.
#[async_trait]
pub trait Connector: Send + Sync {
    /// Stable name: `musicbrainz`, `metal_archives`, … Used in job payloads,
    /// `source_doc.connector`, `crawl_state.connector`, config and metrics.
    fn name(&self) -> &'static str;

    /// Compiled-in API and dump URL prefixes this connector may use on the
    /// `api_terms` / `dump_licence` basis. Empty for page crawlers.
    fn api_surface(&self) -> &'static [ApiEndpoint] {
        &[]
    }

    /// Which entity kinds this connector can fetch a profile for.
    fn applies_to(&self, kind: EntityKind) -> bool;

    /// Whether bodies are kept.
    fn snapshot_policy(&self) -> SnapshotPolicy {
        SnapshotPolicy::Keep
    }

    /// Which entities the backfill top-up may enqueue.
    fn backfill(&self) -> Backfill {
        Backfill::None
    }

    /// Registrable domain whose budget bounds the backfill top-up.
    fn primary_domain(&self) -> Option<&'static str> {
        None
    }

    /// Multiplier on the tier's base re-crawl interval for an entity with
    /// the given published tier. `None` = this connector is not re-crawled
    /// per entity.
    fn interval_multiplier(&self, _tier: Option<i16>) -> Option<f64> {
        Some(1.0)
    }

    /// Hard ceiling on the re-crawl interval in days for an entity with the
    /// given published tier (ADR I-15).
    fn interval_cap_days(&self, _tier: Option<i16>) -> Option<f64> {
        None
    }

    /// How a document fetched for an entity relates to it.
    fn doc_relation(&self) -> DocRelation {
        DocRelation::About
    }

    /// Whether a reference should be fetched at all, given the published
    /// tier of the entity it is for (e.g. Wikipedia language editions).
    fn accept_ref(&self, _r: &FetchRef, _tier: Option<i16>) -> bool {
        true
    }

    /// Name of the secret this connector cannot work without.
    fn required_secret(&self) -> Option<&'static str> {
        None
    }

    /// Expands a seed into references. May issue requests through
    /// [`DiscoverCtx::get`]. Dump connectors stream and write here.
    async fn discover(&self, _ctx: &DiscoverCtx, seed: Seed) -> Result<Discovery> {
        Err(Error::Invalid(format!(
            "connector {} has no discovery for seed {seed:?}",
            self.name()
        )))
    }

    /// Requests needed to fetch one reference. Pure: no I/O.
    fn plan(&self, r: &FetchRef, known: &KnownIds) -> Result<Vec<FetchRequest>>;

    /// Turns one stored body into records. Pure: no I/O, no clock, no
    /// randomness.
    fn parse(&self, doc: &RawDoc) -> std::result::Result<ParsedRecords, ParseError>;
}

/// What `discover` may use.
#[derive(Clone)]
pub struct DiscoverCtx {
    pub(crate) ingest: Arc<Ingest>,
    /// Name of the connector the job is for.
    pub connector: String,
    /// The running job, when discovery runs inside one.
    pub job: Option<JobCtx>,
}

impl std::fmt::Debug for DiscoverCtx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscoverCtx")
            .field("connector", &self.connector)
            .finish_non_exhaustive()
    }
}

impl DiscoverCtx {
    /// Issues one request through the fetch layer (gate → limiter → breaker →
    /// transport). The body is returned in memory and not stored: listing
    /// pages, search results and feeds are indexes, not evidence.
    pub async fn get(&self, req: &FetchRequest) -> Result<FetchOutcome> {
        self.ingest.fetcher.get(&self.connector, req, None).await
    }

    /// Current time from the injected clock.
    #[must_use]
    pub fn now(&self) -> OffsetDateTime {
        self.ingest.env.clock.now()
    }

    /// Whether the worker is shutting down.
    #[must_use]
    pub fn shutting_down(&self) -> bool {
        self.job.as_ref().is_some_and(JobCtx::shutting_down)
    }

    /// Known identifiers of an entity.
    pub async fn known(&self, entity_id: EntityId) -> Result<KnownIds> {
        let mut conn = bb_db::acquire(&self.ingest.env.pool).await?;
        KnownIds::load(&mut conn, entity_id).await
    }

    /// External IDs of one source already stored, as a filter set for dump
    /// passes.
    pub async fn external_ids(
        &self,
        source: &str,
        kind: Option<EntityKind>,
        in_scope_only: bool,
    ) -> Result<HashSet<String>> {
        let mut conn = bb_db::acquire(&self.ingest.env.pool).await?;
        let ids =
            repo::source::external_ids_of_source(&mut conn, source, kind, in_scope_only).await?;
        Ok(ids.into_iter().collect())
    }

    /// For each text (an article title plus its URL, say), the in-scope
    /// entity one of whose unambiguous aliases occurs in it, if any. Only
    /// aliases of two or more words or eight or more characters count
    /// (`sources/news.md`: short or common-word names give noise).
    pub async fn match_entities(&self, texts: &[String]) -> Result<Vec<Option<EntityId>>> {
        let mut conn = bb_db::acquire(&self.ingest.env.pool).await?;
        match_entities(&mut conn, texts).await
    }

    /// Whether a text hits the lexicon.
    #[must_use]
    pub fn lexicon_hit(&self, text: &str) -> bool {
        self.ingest.terms.hits(text)
    }

    /// Drops URLs that already are documents, that are suppressed, or whose
    /// domain is switched off or on the excluded list. Returns canonical
    /// URLs in input order, without duplicates.
    pub async fn new_urls(&self, urls: &[String]) -> Result<Vec<String>> {
        let mut seen = HashSet::new();
        let mut canon_urls = Vec::new();
        let mut domains = Vec::new();
        for raw in urls {
            let Ok(url) = canon::canonicalize(raw) else {
                continue;
            };
            let domain = canon::registrable_domain(&url);
            if canon::is_excluded_domain(&domain) || !seen.insert(url.as_str().to_owned()) {
                continue;
            }
            canon_urls.push(url.as_str().to_owned());
            domains.push(domain);
        }
        let mut conn = bb_db::acquire(&self.ingest.env.pool).await?;
        let known: HashSet<String> = repo::source::known_urls(&mut conn, &canon_urls)
            .await?
            .into_iter()
            .collect();
        let mut uniq_domains = domains.clone();
        uniq_domains.sort();
        uniq_domains.dedup();
        let off: HashSet<String> = repo::source::disabled_domains(&mut conn, &uniq_domains)
            .await?
            .into_iter()
            .collect();
        let suppressed_urls: HashSet<String> = repo::source::suppressed_values(&mut conn, "url")
            .await?
            .into_iter()
            .collect();
        let suppressed_domains: HashSet<String> =
            repo::source::suppressed_values(&mut conn, "domain")
                .await?
                .into_iter()
                .collect();
        Ok(canon_urls
            .into_iter()
            .zip(domains)
            .filter(|(u, d)| {
                !known.contains(u)
                    && !off.contains(d)
                    && !suppressed_urls.contains(u)
                    && !suppressed_domains.contains(d)
            })
            .map(|(u, _)| u)
            .collect())
    }

    /// The connector's settings.
    #[must_use]
    pub fn config(&self) -> ConnectorConfig {
        self.ingest
            .env
            .cfg
            .connectors
            .get(&self.connector)
            .cloned()
            .unwrap_or_default()
    }
}

/// Word n-grams (one to four words) of the matching form of `text` that are
/// long enough to be a safe alias match: two or more words, or eight or more
/// characters.
#[must_use]
pub fn alias_ngrams(text: &str) -> Vec<String> {
    let norm = match_form(text);
    let words: Vec<&str> = norm
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let mut out = Vec::new();
    for n in 1..=4usize {
        if words.len() < n {
            break;
        }
        for window in words.windows(n) {
            let gram = window.join(" ");
            if n >= 2 || gram.chars().count() >= 8 {
                out.push(gram);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// See [`DiscoverCtx::match_entities`].
pub async fn match_entities(conn: &mut Conn, texts: &[String]) -> Result<Vec<Option<EntityId>>> {
    let grams: Vec<Vec<String>> = texts.iter().map(|t| alias_ngrams(t)).collect();
    let mut all: Vec<String> = grams.iter().flatten().cloned().collect();
    all.sort();
    all.dedup();
    let mut by_norm: HashMap<String, EntityId> = HashMap::new();
    for chunk in all.chunks(5000) {
        for (norm, id) in repo::source::match_aliases(conn, chunk).await? {
            by_norm.entry(norm).or_insert(EntityId(id));
        }
    }
    Ok(grams
        .iter()
        .map(|g| {
            // Prefer the longest matching n-gram: it is the most specific.
            g.iter()
                .filter(|gram| by_norm.contains_key(*gram))
                .max_by_key(|gram| gram.len())
                .and_then(|gram| by_norm.get(gram).copied())
        })
        .collect())
}

/// Connectors by name. Built once at start from `[connectors.<name>]`; every
/// connector is constructed, and the `enabled` flag decides whether jobs for
/// it run.
#[derive(Clone, Default)]
pub struct ConnectorRegistry {
    connectors: BTreeMap<&'static str, Arc<dyn Connector>>,
    enabled: HashSet<&'static str>,
}

impl std::fmt::Debug for ConnectorRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectorRegistry")
            .field("names", &self.names())
            .finish()
    }
}

impl ConnectorRegistry {
    /// Builds every connector from the config.
    #[must_use]
    pub fn build(cfg: &Config, terms: &TermSet) -> Self {
        let mut reg = Self::default();
        for connector in crate::sources::all(cfg, terms) {
            let name = connector.name();
            if cfg.connectors.get(name).is_some_and(|c| c.enabled) {
                reg.enabled.insert(name);
            }
            reg.connectors.insert(name, connector);
        }
        reg
    }

    /// A connector, whether enabled or not.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<dyn Connector>> {
        self.connectors.get(name).cloned()
    }

    /// An enabled connector, or the reason a job for it is dead.
    pub fn enabled(&self, name: &str) -> Result<Arc<dyn Connector>> {
        let connector = self
            .get(name)
            .ok_or_else(|| Error::Invalid(format!("unknown connector {name}")))?;
        if self.enabled.contains(connector.name()) {
            Ok(connector)
        } else {
            Err(Error::Forbidden(format!(
                "connector {name} is disabled ([connectors.{name}] enabled = false)"
            )))
        }
    }

    /// Whether a connector is enabled.
    #[must_use]
    pub fn is_enabled(&self, name: &str) -> bool {
        self.enabled.contains(name)
    }

    /// Every connector name.
    #[must_use]
    pub fn names(&self) -> Vec<&'static str> {
        self.connectors.keys().copied().collect()
    }

    /// Every connector.
    #[must_use]
    pub fn all(&self) -> Vec<Arc<dyn Connector>> {
        self.connectors.values().cloned().collect()
    }

    /// Enabled connectors.
    #[must_use]
    pub fn all_enabled(&self) -> Vec<Arc<dyn Connector>> {
        self.connectors
            .values()
            .filter(|c| self.enabled.contains(c.name()))
            .cloned()
            .collect()
    }

    /// The connector that owns an external-ID source key, for stub fetches.
    #[must_use]
    pub fn for_id_source(source: &str) -> Option<&'static str> {
        match source {
            "mb" => Some("musicbrainz"),
            "wikidata" => Some("wikidata"),
            "discogs" => Some("discogs"),
            "ma" => Some("metal_archives"),
            "bandcamp" => Some("bandcamp"),
            "bluesky" => Some("bluesky"),
            "lastfm" => Some("lastfm"),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_matching() {
        let ep = ApiEndpoint::api("musicbrainz.org", "/ws/2/");
        assert!(ep.matches(&Url::parse("https://musicbrainz.org/ws/2/artist/x?fmt=json").unwrap()));
        assert!(!ep.matches(&Url::parse("https://musicbrainz.org/artist/x").unwrap()));
        assert!(!ep.matches(&Url::parse("https://evil-musicbrainz.org/ws/2/artist/x").unwrap()));
        let wiki = ApiEndpoint::api(".wikipedia.org", "/w/");
        assert!(wiki.matches(&Url::parse("https://de.wikipedia.org/w/api.php").unwrap()));
        assert!(!wiki.matches(&Url::parse("https://dewikipedia.org/w/api.php").unwrap()));
    }

    #[test]
    fn ngrams_respect_the_length_rule() {
        let grams = alias_ngrams("Burzum cancels Oslo show");
        assert!(
            !grams.contains(&"burzum".to_owned()),
            "six letters, one word: too short"
        );
        assert!(grams.contains(&"burzum cancels".to_owned()));
        let grams = alias_ngrams("Darkthrone interview");
        assert!(grams.contains(&"darkthrone".to_owned()));
    }

    #[test]
    fn empty_records_are_empty() {
        let r = ParsedRecords::default();
        assert!(r.is_empty());
        assert_eq!(r.record_count(), 0);
    }

    #[test]
    fn stub_end_needs_a_name() {
        let e = EdgeEnd::named(ExtRef::new("ma", "1"), EntityKind::Band, "  ");
        assert!(e.name.is_none());
    }
}
