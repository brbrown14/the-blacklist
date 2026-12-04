# Ingestion architecture

## Components

```mermaid
flowchart TB
  subgraph sched["Scheduler (worker tick, 60 s)"]
    fr["Frontier planner<br/>crawl_state, crawl_feed"]
    pr["Priority calculator<br/>entity.crawl_priority"]
  end
  subgraph handlers["Job handlers"]
    hd["crawl.discover"]
    hf["crawl.fetch"]
    hp["doc.parse"]
  end
  subgraph conn["Connectors (no network access)"]
    reg["Connector registry"]
    c1["musicbrainz"] 
    c2["wikidata"]
    c3["wikipedia"]
    c4["discogs"]
    c5["metal_archives"]
    c6["…six more"]
  end
  subgraph fetch["Fetch layer (the only egress)"]
    canon["URL canonicaliser + SSRF guard"]
    gate["Access gate<br/>robots / API surface"]
    rl["Rate limiter<br/>per-domain bucket"]
    br["Circuit breaker"]
    tx["Transport<br/>reqwest, limits"]
    snap["Snapshotter<br/>hash, zstd, PUT"]
  end
  pg[("postgres")]
  obj[("objstore")]
  net(("sources"))

  fr --> hd & hf
  pr --> fr
  hd --> reg
  hf --> reg
  hp --> reg
  reg --> c1 & c2 & c3 & c4 & c5 & c6
  hd -->|"FetchRequest"| canon
  hf -->|"FetchRequest"| canon
  canon --> gate --> rl --> br --> tx --> net
  tx --> snap --> obj
  snap --> pg
  hp --> obj
  hp --> pg
```

The dependency inside the crate points one way: `sources::*` → `connector` (trait and record types) and nothing else. `fetch::*` knows nothing about any source. The handlers join the two.

## The three handlers

| Kind | Queue | Does | Idempotence |
|---|---|---|---|
| `crawl.discover` | `fetch` | Asks a connector to expand a seed (a dump file, a genre listing, a label roster, a search query, a feed) into fetch references; for dumps, streams the file and writes records directly (F-10) | Upserts by external ID; dump offset checkpointed in the job payload |
| `crawl.fetch` | `fetch` | Gets the connector's request plan for one reference, runs each request through the fetch layer, writes `source_doc`, enqueues `doc.parse` | `(url_canonical, content_hash)` unique; unchanged body or `304` writes nothing new |
| `doc.parse` | `cpu` | Loads the snapshot, calls `Connector::parse`, upserts structured records, writes parsed text blocks, enqueues `er.resolve` and `doc.chunk` | Pure function of the snapshot; upserts; `parse_status` guards re-entry |

## Sequence of one fetch

```mermaid
sequenceDiagram
  autonumber
  participant H as crawl.fetch handler
  participant C as Connector
  participant G as Access gate
  participant L as Limiter + breaker
  participant T as Transport
  participant O as objstore
  participant DB as postgres
  H->>C: plan(ref)
  C-->>H: [FetchRequest]
  loop each request
    H->>G: permit(url)
    alt denied
      G-->>H: Denied(reason)
      H->>DB: crawl_state.last_status = robots_denied
    else permitted
      G-->>H: Permit
      H->>DB: latest source_doc for url (etag, last_modified, hash)
      H->>L: acquire(domain)
      L-->>H: slot after delay
      H->>T: send(Permit, request + conditional headers)
      alt 304 or same hash
        T-->>H: NotModified
        H->>DB: touch crawl_state
      else 200
        T-->>H: body (≤ cap)
        H->>O: PUT sha256/<hash>.zst if absent
        H->>DB: tx: insert source_doc, mark old is_latest=false, enqueue doc.parse
      else block signal
        T-->>H: Blocked
        H->>L: trip breaker(domain)
        H->>DB: source_domain.blocked_until
      end
    end
  end
```

No database transaction is open during steps that touch the network or the object store (rule in `../01-foundation-data-model/architecture.md`). The object is written first; if the transaction then fails, the orphan object is removed by snapshot garbage collection.

## Sequence of a parse

```mermaid
sequenceDiagram
  participant P as doc.parse handler
  participant O as objstore
  participant C as Connector
  participant DB as postgres
  P->>DB: load source_doc (parse_status = pending)
  P->>O: GET snapshot, verify sha256
  P->>C: parse(RawDoc)
  C-->>P: ParsedRecords
  P->>O: PUT parsed/<doc_id>.json.zst (text blocks)
  P->>DB: tx: upsert entities, aliases, external IDs, edges, doc_entity
  P->>DB: same tx: parse_status = parsed, enqueue er.resolve (new entities), doc.chunk (if text), crawl.fetch (follow-up refs)
```

## Bulk imports

Dump-based sources do not go through `crawl.fetch` per record. One `crawl.discover` job per dump file:

1. Downloads the file to the `worker-tmp` volume through the fetch layer (same gate, limiter and transport; size cap lifted for registered dump URLs; resumable with `Range`).
2. Verifies the upstream checksum where one is published.
3. Writes one `source_doc` row for the dump whose snapshot is a small **manifest** (file name, size, SHA-256, upstream URL, dump date), not the dump itself.
4. Streams the file, filters to the scope set, and writes with `COPY` into staging tables, merging in batches of 10k records. Every edge carries `source_doc_id` of the manifest row.
5. Checkpoints `{file, byte_offset, records_done}` into its own payload every batch, so a retry resumes.
6. Deletes the file from `worker-tmp` on success.

## Concurrency

| Limit | Value | Where |
|---|---|---|
| Concurrent fetches, whole process | 8 | `fetch` queue concurrency |
| Concurrent requests per registrable domain | 1 | limiter |
| Dump imports at once | 1 | `dedup_key = crawl.discover:dump` family + a Postgres advisory lock |
| `doc.parse` | 2 | `cpu` queue |

`fetch` jobs for a domain whose bucket is far from ready are not held in a consumer slot: the handler returns `Retry { after }` with the time the limiter reports, so eight slow domains cannot starve the fast ones.

## Failure behaviour

| Failure | Result |
|---|---|
| robots.txt unreachable (5xx, timeout) | Treated as "disallow all" for that origin until it can be read; jobs retry later |
| Domain breaker open | Jobs for that domain return `Retry { after: blocked_until }` without consuming an attempt beyond the first |
| Body over the size cap | Aborted, nothing stored, `crawl_state.last_status = too_large`, job `Dead` |
| Object store down | `Retry`; nothing is parsed without a stored snapshot |
| Parser error | `source_doc.parse_status = failed`, job `Dead`, snapshot kept so the parser can be fixed and `bb-cli crawl reparse` re-run |
| Upstream layout change (selector finds nothing) | Parser returns `ParseError::Drift`; counted in `bb_parse_drift_total{connector}`; alert when above 5% of a connector's parses in an hour |

## Metrics

`bb_fetch_requests_total{domain,status_class}`, `bb_fetch_not_modified_total{domain}`, `bb_fetch_denied_total{domain,reason}`, `bb_fetch_bytes_total{domain}`, `bb_fetch_duration_seconds{domain}`, `bb_fetch_breaker_open{domain}`, `bb_fetch_wait_seconds{domain}`, `bb_parse_records_total{connector,kind}`, `bb_parse_failures_total{connector}`, `bb_parse_drift_total{connector}`, `bb_crawl_due{connector}`, `bb_dump_import_records_total{connector}`, `bb_snapshot_bytes`, `bb_snapshot_evicted_total`.
