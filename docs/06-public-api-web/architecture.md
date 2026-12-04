# Public API and web architecture

## Components

```mermaid
flowchart LR
  v["Visitor browser"] -->|"public hostname, TLS"| caddy["caddy"]
  caddy -->|"/assets/*, static files"| st["web/dist/public"]
  caddy -->|"/api/v1/*"| pub["bb-api public router"]
  caddy -->|"/band/*, /sitemap*.xml, /robots.txt"| shell["bb-api HTML shell + sitemap"]
  caddy -->|"other paths"| idx["index.html (SPA)"]
  subgraph api["bb-api process"]
    pub --> mw["request ID · timeout · rate limit · body limit · compression"]
    mw --> h["handlers"]
    h --> cache["in-process cache (moka)"]
    h --> pow["challenge verifier"]
    shell --> cache
  end
  h -->|"pool: bb_api_public"| pg[("postgres")]
  h -->|"excerpt source"| pg
```

Three kinds of response leave the public hostname:

| Kind | Served by | Cache policy |
|---|---|---|
| Hashed static assets (`/assets/*.js`, `.css`, fonts) | Caddy from the image | `public, max-age=31536000, immutable` |
| HTML entry (`/`, `/search`, `/methodology`, …) | Caddy, `index.html` | `no-cache` (revalidate, tiny file) |
| Band page HTML shell (`/band/{id}/{slug}`) | `bb-api`: `index.html` with injected head metadata and bootstrap JSON | `public, max-age=60, stale-while-revalidate=300` + ETag |
| API JSON | `bb-api` | per endpoint, see [api-spec.md](api-spec.md) |

## Read path for a band page

```mermaid
sequenceDiagram
  autonumber
  participant B as Browser
  participant C as caddy
  participant A as bb-api
  participant M as moka cache
  participant DB as Postgres
  B->>C: GET /band/{id}/{slug}
  C->>A: proxy
  A->>M: get band:{id}
  alt miss
    A->>DB: entity + public_assessment + counts (3 indexed queries, 1 round trip)
    A->>M: put (TTL 60 s)
  end
  A-->>B: HTML shell: title, meta, robots, canonical, bootstrap JSON
  B->>C: GET /assets/*.js (cached)
  B->>B: hydrate from bootstrap JSON (no second request for the band)
  B->>C: GET /api/v1/bands/{id}/evidence (on scroll or tab)
  B->>C: GET /api/v1/bands/{id}/graph (when the graph tab opens)
```

A merged entity's URL answers 308 to the survivor. A wrong or missing slug answers 308 to the canonical slug.

## Caching

- **In process**: `moka` cache keyed by `band:{id}`, `evidence:{id}:{cursor}:{filter}`, `graph:{id}:{depth}`, `history:{id}`, `search:{q_norm}:{limit}`. TTL 60 s (search 30 s), max 50k entries, about 200 MB ceiling. Invalidated early on publish/withdraw: the publish transaction issues `pg_notify('bb_public_invalidate', entity_id)`, and `bb-api` listens and drops that entity's keys.
- **HTTP**: every GET returns a strong `ETag` (hash of the published assessment ID, its `published_at`, the dispute flag and the response shape version) and honours `If-None-Match` with 304. `Cache-Control` per endpoint.
- **No shared proxy cache in v1.** Stock Caddy has no cache module; adding one means a custom Caddy build. The in-process cache meets the load target on its own (ADR W-05).

## Performance budget

Target from the source plan: p95 < 300 ms for band pages at 200 RPS.

| Component | Budget (p95) |
|---|---|
| Caddy TLS + proxy | 10 ms |
| Middleware | 2 ms |
| Cache hit | 1 ms |
| Cache miss: DB round trip (primary-key reads on `entity`, partial-unique index on `assessment`) | 15 ms |
| Serialisation + compression (zstd/gzip/br by `Accept-Encoding`) | 5 ms |
| Evidence page (25 claims, index on `assessment_claim`) | 30 ms |
| Graph depth 2 (bounded, see [api-spec.md](api-spec.md)) | 120 ms |
| Search | 80 ms DB, 150 ms total |

At 200 RPS with a 60 s TTL nearly all band reads are cache hits. The API pool for the public role is 10 connections with a 5 s statement timeout; a slow query fails fast with 503 and `Retry-After` and cannot pile up.

## Information that must not leak

| Item | Rule |
|---|---|
| Draft or in-review assessments | The public role has no access to `assessment`; only `public_assessment`. Responses distinguish only `published`, `pending` and `none` |
| Whether a pending analysis is queued or in review | Both are `pending`. Otherwise "in review" would itself insinuate a T1/T3/T4 draft |
| Persons | No person pages or person lookups (G-12). Person names appear only inside verbatim quotes and as `attributed_to` of a cited claim |
| Internal scores | `features`, `rule_trace` internals, `model_tier`, `extract_confidence` are not exposed. A simplified rule explanation is (see [pages.md](pages.md)) |
| Tips and disputes | Never listed. A dispute's state is visible only to the holder of its `public_ref` |
| Hidden entities (`status = 'hidden'`) | 404 everywhere, absent from search and graph |

## Surfaces

The public router is mounted for the public hostname only (G-11). `/healthz` and `/readyz` are served on both; `/metrics` is on a separate internal port and never proxied by Caddy.

## Failure behaviour

| Failure | Behaviour |
|---|---|
| Postgres down | 503 problem JSON with `Retry-After: 30`; cached entries keep being served until TTL; the SPA shows a "temporarily unavailable" state |
| Queue insert fails on request-analysis | 503; nothing recorded |
| Challenge secret rotated | Outstanding challenges fail once; client fetches a new one automatically |
| Cache invalidation notification missed | Stale for at most the TTL (60 s) |
