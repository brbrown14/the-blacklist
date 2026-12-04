# Connector trait and record types

Module `bb_connectors::connector`. The source plan sketched `discover`, `fetch`, `parse`. The design keeps `discover` and `parse` and replaces `fetch` with `plan`: a connector says *what* to request, and the fetch layer does the requesting (ADR I-01).

## Trait

```rust
#[async_trait]
pub trait Connector: Send + Sync {
    /// Stable name: "musicbrainz", "metal_archives", … Used in job payloads,
    /// `source_doc.connector`, `crawl_state.connector`, config and metrics.
    fn name(&self) -> &'static str;

    /// Compiled-in list of API and dump URL prefixes this connector may use
    /// on the `api_terms` / `dump_licence` basis. Empty for page crawlers.
    fn api_surface(&self) -> &'static [ApiEndpoint];

    /// Which entity kinds this connector can fetch a profile for.
    fn applies_to(&self, kind: EntityKind) -> bool;

    fn snapshot_policy(&self) -> SnapshotPolicy { SnapshotPolicy::Keep }

    /// Expand a seed into references. May issue requests through `ctx.fetch`
    /// (listing pages, search APIs). Dump connectors stream and write here.
    async fn discover(&self, ctx: &DiscoverCtx, seed: Seed) -> Result<Discovery>;

    /// Requests needed to fetch one reference. Pure: no I/O.
    fn plan(&self, r: &FetchRef, known: &KnownIds) -> Result<Vec<FetchRequest>>;

    /// Turn one stored body into records. Pure: no I/O, no clock, no randomness.
    fn parse(&self, doc: &RawDoc) -> Result<ParsedRecords, ParseError>;
}
```

`ctx.fetch` is the fetch layer's public façade (`Fetcher::get(FetchRequest) -> FetchOutcome`). It is the only way a connector reaches the network, and it applies the whole gate → limiter → breaker → transport → snapshot chain.

## Types

| Type | Fields | Notes |
|---|---|---|
| `Seed` | `Dump { file }`, `Listing { key }`, `Query { text, lang }`, `Feed { url }`, `Entity { entity_id }` | Payload of `crawl.discover` |
| `FetchRef` | `kind: EntityKind`, `external_id: Option<String>`, `url: Option<Url>`, `hint: Option<String>` | Payload `ref` of `crawl.fetch` |
| `KnownIds` | External IDs already stored for the entity, by source | Lets `plan` build API URLs from IDs asserted by another source (e.g. a Discogs ID from Wikidata) |
| `FetchRequest` | `url`, `accept`, `role: Primary \| Supplement`, `basis_hint` | No headers beyond `Accept`; no body; GET only |
| `RawDoc` | `doc_id`, `url_canonical`, `content_type`, `body: Bytes`, `fetched_at`, `role` | What `parse` sees |
| `Discovery` | `refs: Vec<(FetchRef, PriorityHint)>`, `next: Option<Seed>` | `next` continues a paginated listing as a new job |
| `SnapshotPolicy` | `Keep`, `Ephemeral` | See fetch layer |

### `ParsedRecords`

```rust
pub struct ParsedRecords {
    pub entities: Vec<EntityRecord>,
    pub edges: Vec<EdgeRecord>,
    pub id_assertions: Vec<IdAssertion>,
    pub text: TextOutput,
    pub about: Vec<ExtRef>,          // entities this document is a profile of
    pub follow: Vec<(FetchRef, PriorityHint)>,
    pub leads: Vec<LeadRecord>,      // lead-only connectors
    pub doc_meta: DocMeta,           // title, published_at, language hint
}
```

| Record | Fields | Written to |
|---|---|---|
| `EntityRecord` | `ext: ExtRef { source, external_id }`, `kind`, `name`, `aliases: Vec<AliasRecord>`, `country`, `begin_year`, `end_year`, `disambiguation`, `url`, `in_scope_hint: bool` | `entity`, `entity_external_id`, `entity_alias` |
| `AliasRecord` | `alias`, `kind`, `lang`, `script` | `entity_alias` (the handler computes `alias_norm`) |
| `EdgeRecord` | `src: ExtRef`, `dst: ExtRef`, `kind: EdgeKind`, dates + precisions, `via_release: Option<ExtRef>`, `attrs` | `edge` |
| `IdAssertion` | `subject: ExtRef`, `other: ExtRef` | `entity_external_id` with `asserted_by = connector` (e.g. Wikidata says Q123 has MusicBrainz ID X) |
| `TextOutput` | `None`, `Blocks(Vec<TextBlock>)`, `MainContent` | Object `parsed/<doc_id>.json.zst` |
| `TextBlock` | `heading_path`, `text`, `lang_hint`, `kind: Prose \| Field \| Lyrics \| Post \| Tags`, `label` | same |
| `LeadRecord` | `url`, `title`, `entity_hint: Option<ExtRef>` | `tip` (status `new`, note `lead:<connector>`) |

`TextOutput::MainContent` means "this is a generic HTML article; extract the main content from the snapshot". The connector does not do that extraction itself. `03` does it with its readability step when it handles `doc.chunk` (see `../03-processing-rag-prep/normalization.md`). Connectors for structured pages (Metal Archives, Wikipedia, Bandcamp) and for JSON APIs return `Blocks`, because they know which parts of the page are prose and which are navigation.

`TextBlock.kind = Field` carries a labelled field as a sentence-like string, for example label "Lyrical themes", text "Lyrical themes: Paganism, War, National Socialism". That keeps short, high-signal fields retrievable by the same pipeline as prose.

## How `doc.parse` writes records

```mermaid
flowchart TB
  a["ParsedRecords"] --> b{"for each EntityRecord:<br/>(source, external_id) exists?"}
  b -->|yes| c["update fields this source owns<br/>add new aliases"]
  b -->|no| d["insert entity + external ID + aliases<br/>enqueue er.resolve"]
  c --> e["edges: resolve both ExtRefs to entity IDs"]
  d --> e
  e --> f{"an endpoint is unknown?"}
  f -->|yes| g["create stub entity from the ExtRef<br/>(name + kind only), enqueue crawl.fetch at low priority"]
  f -->|no| h["upsert edge"]
  g --> h
  h --> i["id_assertions: add external ID to subject's entity,<br/>or create merge_candidate if the ID already belongs to another entity"]
  i --> j["doc_entity rows from about (relation = about)"]
  j --> k["write parsed text object, enqueue doc.chunk"]
```

Rules:

- **Connectors never merge.** A new `(source, external_id)` always creates a new entity. Joining it to an existing band is `er.resolve`'s job (`03`). The one deterministic shortcut is an `IdAssertion` whose target ID is not yet attached to any entity: it is attached to the subject directly.
- **An ID conflict is a merge candidate, not an overwrite.** If Wikidata says Q1 has Discogs ID 42 and ID 42 already belongs to a different entity, a `merge_candidate` row is written with `features = {"reason": "id_assertion", …}` and nothing is moved.
- **Field ownership.** Each source may set `canonical_name`, `country`, years and `disambiguation` only when the entity has no value from a higher-ranked source. Rank: `mb` > `wikidata` > `discogs` > `ma` > others. Aliases are always additive.
- **`in_scope`** is set to true when a record carries `in_scope_hint` (a metal genre tag from MusicBrainz, Wikidata or Discogs, or any Metal Archives band). It is never set back to false by a connector.
- **Stubs.** An edge endpoint we have not seen yet becomes a minimal entity with its external ID, so the edge is not lost. Stubs are fetched later at backfill priority.
- Everything in one transaction per document; for dump imports, one transaction per batch.

## Registry

```rust
pub struct ConnectorRegistry { /* name -> Arc<dyn Connector> */ }
```

Built at worker start from `[connectors.<name>] enabled = true`. A job for a disabled or unknown connector is `Dead` with a clear reason. `bb-cli crawl connectors` lists each connector with its enabled state, API surface and current breaker state per domain.

## Connector inventory

| Name | Kind | `discover` seeds | Snapshot policy | Phase |
|---|---|---|---|---|
| `musicbrainz` | dump + API | `Dump`, `Entity` | Keep (manifest for dumps) | 1 |
| `wikidata` | SPARQL + entity API | `Query`, `Entity` | Keep | 1 |
| `discogs` | dump + API | `Dump`, `Entity` | Keep (manifest for dumps) | 1 |
| `wikipedia` | API | `Entity` | Keep | 2 |
| `metal_archives` | page crawl | `Listing`, `Entity` | Keep | 2 |
| `news` | search API + RSS + page crawl | `Query`, `Feed` | Keep | 2 |
| `watchdog` | page crawl + manual upload | `Listing`, `Feed` | Keep | 2 |
| `lastfm` | API | `Entity` | Keep | 7 |
| `bandcamp` | page crawl | `Entity`, `Listing` | Keep | 7 |
| `bluesky` | API | `Entity` | Keep | 7 |
| `reddit` | API | `Query` | **Ephemeral** | 7 |
| `generic_html` | page crawl | — | Keep | 2 (used by `news`, `watchdog`, triaged tips) |

## Testing a connector

Every connector ships:

1. **Fixtures**: at least five recorded responses per page or endpoint type, including one edge case each for non-Latin names, a disbanded band, a name shared by several bands, and an empty or error page.
2. **Parse snapshot tests** (`insta`): `parse(fixture)` → `ParsedRecords` as YAML. A layout change upstream shows as a reviewed diff.
3. **Plan tests**: `plan(ref)` URLs all fall inside the API surface or are plain page URLs.
4. **Drift canary** (production): a daily job fetches two fixed, stable pages per page-crawl connector and alerts if `parse` yields fewer records than the stored baseline.
