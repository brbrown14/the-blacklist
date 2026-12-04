# 02 — Ingestion and connectors (P2)

Crate `bb-connectors`, plus the `crawl.discover`, `crawl.fetch` and `doc.parse` job handlers and the crawl scheduler that run inside `bb-worker`.

## Responsibilities

- The **only** code path that makes HTTP requests to third parties (the fetch layer).
- robots.txt enforcement, per-domain rate limiting, circuit breaking, conditional requests.
- Snapshotting every fetched body to the object store before anything parses it.
- One connector per source: what to request, and how to turn a response into entity, alias, edge and text records.
- Bulk dump imports (MusicBrainz, Discogs, Wikidata subsets).
- The crawl frontier: what to fetch next, at what priority, and when to re-fetch.
- Snapshot retention: the 1 TB cap and the pinned-if-cited rule.

## Not in this section

- Deciding that two records are the same band (entity resolution, `03`).
- Turning prose into chunks, mentions or embeddings (`03`).
- Judging anything. Connectors record what a source says and where; they attach no tier, weight or opinion. Source reputation values live in `source_domain` and are used by `04`.
- The object store service and the `source_*` tables themselves (`01`).

## Inputs and outputs

| Consumes | From |
|---|---|
| `job` rows of kind `crawl.discover`, `crawl.fetch`, `doc.parse` | queue (`01`) |
| `entity.crawl_priority` inputs: published tiers, `search_demand`, edges | `04`, `06`, `01` |
| Reviewer-submitted URLs and triaged tips | `05` |

| Produces | For |
|---|---|
| `source_doc` rows + snapshot objects | `03`, `04`, `05` (snapshot view) |
| `entity`, `entity_alias`, `entity_external_id`, `edge`, `doc_entity` rows from structured sources | `03` |
| Parsed text blocks per document (object `parsed/<doc_id>.json.zst`) | `03` `doc.chunk` |
| `er.resolve` and `doc.chunk` jobs | `03` |
| `tip` rows from lead-only sources (Reddit) | `05` |

## Docs

| Doc | Content |
|---|---|
| [architecture.md](architecture.md) | Components, the three job handlers, sequence of a fetch |
| [fetch-layer.md](fetch-layer.md) | Robots gate, rate limiter, breaker, transport limits, replay mode, headless fallback |
| [connector-trait.md](connector-trait.md) | The trait, record types, how parsed records are written |
| [crawl-scheduler.md](crawl-scheduler.md) | Frontier, priority formula, re-crawl intervals, budgets |
| [snapshot-storage.md](snapshot-storage.md) | Object layout, compression, pinning, eviction, garbage collection |
| [sources/README.md](sources/README.md) | Access and terms matrix; excluded sources |
| `sources/<name>.md` | One doc per source (11) |
| [tech-stack.md](tech-stack.md) | Crates owned by this section |
| [decisions.md](decisions.md) | ADRs I-01 … |
| [implementation-plan.md](implementation-plan.md) | Milestones, acceptance, tests |

## Rules that bind every connector

1. A connector has **no HTTP client**. It describes requests; the fetch layer executes them.
2. No request leaves without a permit from the access gate (robots.txt for web pages, registered API surface for APIs).
3. The body is stored and hashed before `parse` sees it. `parse` is a pure function of the stored body.
4. A block signal (403, 429, bot challenge) is obeyed at once. Nothing in this crate solves challenges, rotates addresses or disguises the client.
5. A source can be turned off with one config key and the rest of the system keeps working.
