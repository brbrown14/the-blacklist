# Implementation plan — ingestion

Milestones map to roadmap phases in `../00-system-architecture/roadmap.md`. Each connector also has a "verify before enabling" list in its source doc, which is part of its acceptance.

## M1 — Fetch layer (Phase 1, first)

| Task | Acceptance |
|---|---|
| URL canonicaliser + registrable-domain helper | Table-driven tests incl. IDN, tracking parameters, default ports |
| SSRF guard with pinned resolution | Requests to loopback, RFC 1918, link-local, metadata address and redirects to them are refused (tests) |
| Access gate: robots fetch, cache, RFC 9309 status handling, crawl-delay; API/dump surface registry; deny-list | Property test: zero requests for disallowed paths; 5xx on robots.txt → nothing fetched; 404 on robots.txt → allowed |
| `Permit` type, single client constructor, clippy `disallowed_types`, `xtask` dependency check | A deliberate `reqwest::Client::new()` elsewhere in the crate fails CI |
| Rate limiter (keyed, jitter, `Retry-After`, adaptive slow-down) | Simulated-time test: never two requests to one domain closer than the delay |
| Circuit breaker incl. strict mode, persisted `blocked_until` | State-machine tests; survives a worker restart |
| Transport limits (timeouts, size caps, content types, manual redirects) | Tests with a mock server for each limit |
| Conditional requests; 304 and same-hash handling | No new `source_doc` on unchanged content |
| Snapshotter: stream → hash → zstd → `PUT` if absent → sidecar | Round trip verifies hash; duplicate body stored once |
| Replay mode + `crawl record` | Whole test suite runs with no network; `prod` profile refuses replay |
| `crawl.fetch` and `doc.parse` handlers with `generic_html` | A URL goes from job to `source_doc` to parsed object end to end in the dev stack |
| Metrics listed in `architecture.md` | Visible in Prometheus |

Depends on: `01` M3 (queue), M4 (Compose, object store), M5 (source tables), plus requested schema changes 1–3 and 5.

## M2 — Spine connectors (Phase 1)

| Task | Acceptance |
|---|---|
| Dump-import framework: resumable download, checksum, manifest doc, staging `COPY`, batch merge, checkpointing | Killing the worker mid-import and restarting resumes without duplicates |
| `musicbrainz` dump passes 1–5 + API gap path | ≥ 50k in-scope bands with members, labels, releases; sample import is idempotent; spot-check 50 bands against the site |
| `wikidata` discovery queries + entity API | ID assertions for ≥ 60% of in-scope bands that have a Wikidata item; conflicting assertions appear as `merge_candidate` rows, never as overwrites |
| `discogs` dump passes + API gap path | Labels and split edges present for a hand-picked list of 30 underground releases |
| Record writer (`doc.parse` upsert rules: field ownership, stubs, assertions) | Unit + integration tests for each rule in `connector-trait.md` |
| `bb-cli crawl seed / status / connectors` | Manual check |

Exit: roadmap Phase 1 criteria (no duplicate `(source, external_id)`; ≥ 50k bands with edges).

## M3 — Scheduler (Phase 1 → 2)

| Task | Acceptance |
|---|---|
| `crawl_state`, `crawl_feed` handling; scheduler tick | Due rows become jobs once (dedup) |
| `maint.crawl_priority` with P, D, S, C; `--explain` | Fixture graph: scores match hand-computed values; large-label cap works |
| `maint.demand_decay` | Half-life 14 days verified in a simulated-clock test |
| Re-crawl intervals by tier × connector; recompute on tier change | Tier change to T3 brings `next_due_at` within 7 days |
| Backfill top-up limited to one hour of budget per domain | `job` table stays under 50k `ready` fetch jobs |
| Daily caps per domain | Simulated day never exceeds the cap |

## M4 — Text connectors (Phase 2)

| Task | Acceptance |
|---|---|
| `wikipedia`: revision check, HTML fetch, section blocks, reference following | Six fixture languages parse; a changed revision yields a new document, an unchanged one yields no content request |
| `metal_archives` (only after its preconditions are recorded) | Fixture parses; breaker test with the interstitial fixture; 7 days of live crawling at the starting cap with zero block signals |
| `news`: GDELT queries, feed polling, article fetch, canonical-link handling | Daily topic queries run inside the budget; alias-or-lexicon pre-filter keeps publisher requests under 2,000/day |
| `watchdog`: seed file format, entry-point polling, selectors, manual upload path (API route is `05`'s) | A manually uploaded PDF becomes a `source_doc` with basis `manual_upload` and an audit entry |
| Drift canary job | Alert fires when a fixture selector is deliberately broken in staging |
| Robots compliance suite (roadmap Phase 2 exit) | All gate tests + a recorded live check per enabled domain |

Exit: roadmap Phase 2 criteria (a cited page can be opened from its snapshot; robots suite green).

## M5 — Snapshot retention (Phase 2)

| Task | Acceptance |
|---|---|
| `maint.snapshot_evict` with order, guards, high/low-water marks | Test with a tiny cap: pinned and T1–T4 documents survive; superseded versions go first; in-flight run guard holds |
| `maint.snapshot_gc` | Orphans removed after 48 h; a deliberately corrupted object raises the integrity alert |
| Admin snapshot streaming contract for `05` (inert rendering headers) | Documented and covered by an API test in `05` |

## M6 — Remaining connectors (Phase 7)

| Task | Acceptance |
|---|---|
| `lastfm` | Tag blocks for 1,000 bands; name-collision rule test |
| `bluesky` | Posts as documents; deleted-post handling test; no posts from unlinked accounts |
| `bandcamp` (after preconditions) | Release text and label roster edges for fixture pages |
| `reddit` (only if access is granted) | Tips created; test asserts no `source_doc`, no object written |

## Test strategy

| Level | What | Tool |
|---|---|---|
| Unit | Canonicalisation, robots matching, limiter maths, breaker states, priority formula, every `parse` and `plan` | `cargo nextest`, `insta`, `proptest` |
| Integration | Handlers against real Postgres + in-memory object store + `wiremock` sources | testcontainers |
| Replay end-to-end | Seed → fetch → parse for each connector from fixtures | dev Compose profile |
| Live smoke (manual, rate-limited) | One real request per enabled connector after deploy | `bb-cli crawl smoke` |
| Canary (production) | Daily drift check per page connector | `maint.drift_canary` |

Fixture hygiene: no real allegations about named people in the repository; watchdog and social fixtures are synthetic.

## Risks for this section

| Risk | Mitigation |
|---|---|
| Metal Archives or Bandcamp forbid automated access when their terms are read | Connectors stay off; identifiers still link out; coverage notes say "not checked" |
| Upstream limits or endpoints differ from what is written here | Every such fact is marked *unverified* with a checklist; limits are data (`source_domain`), not code |
| Dump sizes exceed `worker-tmp` | Streamed decompression needs only the compressed file; measured in M2 before the first full import |
| Parser drift goes unnoticed | Drift metric + canary + snapshot tests on refreshed fixtures each quarter |
| Requested schema changes not accepted as proposed | Listed in `decisions.md`; M1 is blocked only by changes 1–3 and 5 |
