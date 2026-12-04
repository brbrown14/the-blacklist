# Decisions — ingestion

Global decisions that apply here: G-01 (stages talk through queue and tables), G-03 (Garage through `object_store`), G-08 (external IDs table), G-12 (data minimisation for persons); foundation decisions F-04 (new document version = new row) and F-10 (dumps streamed by one job).

## I-01 Connectors plan requests; they do not perform them

**Context.** The source plan's trait had `fetch(ref) -> RawDoc` on the connector. If connectors hold an HTTP client, robots enforcement and rate limiting depend on every connector author calling the right wrapper every time.
**Decision.** The trait has `plan(ref) -> Vec<FetchRequest>` and `parse(RawDoc)`. Only the fetch layer owns a client; `discover` reaches the network solely through the fetch layer's façade.
**Consequences.** Robots, limits, breaker and snapshotting hold for every source by construction. `plan` and `parse` are pure and trivially testable from fixtures. Cost: a connector that needs a multi-step exchange (page 1 → cursor → page 2) expresses it as follow-up references, which is slightly more awkward.
**Reverse.** Not expected.

## I-02 The access gate is a type, with no off switch

**Context.** "Enforced and cannot be bypassed" is a requirement of the source plan. A boolean in config would eventually be flipped "just for a test".
**Decision.** `Transport::send` requires a `Permit` that only the gate can construct. No config, env var, feature or CLI flag disables the gate. Dev and eval use replay mode (no network). API and dump URLs get permits from a compiled-in surface list, reviewed in code review.
**Consequences.** Adding an API endpoint is a code change. Local experiments against a real site go through the same gate as production.
**Reverse.** Would require a code change that is visible in review; that is the point.

## I-03 MusicBrainz from JSON dumps, no mirror database

**Context.** The source plan budgeted a local mirror (~100 GB). We need a filtered subset and monthly freshness.
**Decision.** Stream the JSON dumps in one job; use the web service at 1 req/s for on-demand gaps.
**Consequences.** No second schema, no replication job, ~100 GB of disk and several GB of buffer cache saved. On-demand lookups of very new artists cost one API call. Ad-hoc SQL over all of MusicBrainz is not available.
**Reverse.** Stand up the mirror in its own Postgres database later; the parser's record mapping is reused.

## I-04 Snapshots are raw bodies with a JSON sidecar, not WARC

**Context.** WARC is the archival standard and records the full HTTP exchange.
**Decision.** Store the body content-addressed (`sha256/<hash>.zst`) and a small JSON sidecar with the request, redirect chain and selected response headers.
**Consequences.** Simple random access by hash, natural de-duplication, trivial integrity check, no WARC tooling in Rust to maintain. We lose byte-exact response headers and interoperability with replay tools. For evidential purposes the hash, fetch time, URL and headers that matter are kept.
**Reverse.** A WARC export can be generated from body + sidecar if ever needed.

## I-05 Robots applies to pages; APIs and dumps are governed by their terms

**Context.** robots.txt addresses crawlers of a site's pages. Official APIs often live under paths that robots.txt disallows for crawlers, while their terms explicitly invite programmatic use.
**Decision.** Four access bases: `robots`, `api_terms`, `dump_licence`, `manual_upload`. The basis is recorded per document.
**Consequences.** Each API surface needs a terms review, recorded in its source doc. Needs a column on `source_doc` (requested change).
**Alternative rejected.** Applying robots.txt to API hosts too: would block legitimate, permitted API use and add nothing.

## I-06 In-process rate limiter, single fetch consumer

**Context.** `governor` keeps state in memory. Two worker processes would each allow the full rate.
**Decision.** Exactly one process consumes the `fetch` queue, guarded by a Postgres advisory lock.
**Consequences.** Fits one machine. Fetch throughput is bounded by politeness, not by CPU, so one process is ample.
**Reverse.** Move bucket state to Postgres (`next_allowed_at` per domain, claimed with `UPDATE … RETURNING`) when a second fetcher is wanted.

## I-07 Strict domains: first block signal opens the breaker for 24 h

**Context.** Metal Archives and Bandcamp have no API and no agreement with us. Being blocked permanently would cost a major source.
**Decision.** For domains marked strict: one 403/429/challenge → 24 h pause; third trip → disabled until a human looks. Never headless, never challenge solving.
**Consequences.** Slower crawling after any hiccup, including false alarms. Accepted.

## I-08 Reddit is ephemeral and produces tips only

**Context.** Source plan: "low weight, used as leads only". Reddit's terms restrict retention and ML use, and access may not be granted.
**Decision.** `SnapshotPolicy::Ephemeral`: responses are processed in memory to extract outbound links and permalinks into `tip` rows, then discarded. No Reddit text is stored, embedded, passed to any model (the run-time chain or the offline teacher), used as training data, or cited.
**Consequences.** This is the one exception to "every fetched body is snapshotted", and it is safe because without a `source_doc` there can be no claim. Reddit can be switched off with no data to purge.

## I-09 Tags from Last.fm and MusicBrainz are not graph data

**Context.** User tags are noisy and, for both sources, under non-commercial terms.
**Decision.** MusicBrainz tags decide scope at import and are not stored. Last.fm tags are stored as one text block per band with `crowd` reputation.
**Consequences.** No tag table. Tag evidence can at most produce an `accusation_only` claim at weight 0.1.
**Amended 2026-11-24 (G-16).** Last.fm `nsbm`/`rac` tags are also written as a low-trust **weak signal** to `weak_label` (entity level), used only to sample chunks for the teacher, find hard negatives and compute provisional metrics (`../07-evaluation-gold-set/continuous-learning.md`). That is not graph data and not evidence; it never sets a tier. MusicBrainz tags are still not stored.

## I-10 Text hand-off to processing is an object, not a table

**Context.** `bb-connectors` and `bb-pipeline` may not depend on each other, and `doc.chunk` needs the connector's knowledge of which parts of a page are prose.
**Decision.** `doc.parse` writes `parsed/<doc_id>.json.zst` (list of text blocks, or the marker `MainContent`). `doc.chunk` reads it.
**Consequences.** Derived data stays out of Postgres; it can be rebuilt from snapshots with `crawl reparse`. Needs a `derived` bucket (requested change) and agreement with `03` on the JSON shape, which is defined in `connector-trait.md`.
**Alternative rejected.** A `doc_block` table: more rows and churn for data read exactly once.

## I-11 Connectors never merge entities

**Context.** Name collisions are the top false-positive risk (R-03).
**Decision.** A connector creates or updates entities strictly by `(source, external_id)`. Cross-source identity comes only from explicit ID assertions (attached when unclaimed, otherwise a `merge_candidate`) and from `03`.
**Consequences.** Temporary duplicates between import and resolution. No connector can attach evidence to the wrong band by name.

## I-12 Wikipedia pages are located through Wikidata sitelinks only

**Context.** Searching Wikipedia by band name returns the most famous bearer of the name.
**Decision.** No title search. A Wikipedia fetch requires a sitelink from the entity's Wikidata item.
**Consequences.** Bands without a Wikidata item get no Wikipedia text until one exists or a reviewer supplies the URL. That is the safe direction of error.

## I-13 Lyrics are fetched on need, not in bulk

**Context.** Lyrics are copyrighted and would multiply Metal Archives requests several-fold.
**Decision.** Only for bands at draft or published tier ≥ 2 or on reviewer request, ≤ 30 songs.
**Consequences.** Lyrics cannot be the *first* signal for a band; the "lyrical themes" field, labels and associations are.

## I-14 Excluded domains are refused in code

**Context.** Tip URLs will point at X, Instagram, Facebook and RateYourMusic.
**Decision.** A compiled-in deny-list at the gate.
**Consequences.** No accidental fetch whatever robots.txt says on the day.

## I-15 Statement-carrying connectors re-check published bands weekly

**Context.** Ratings now follow a band over time (G-18), and analysis is no longer the bottleneck (G-15): a new relevant chunk triggers `analysis.run` straight away (`new_evidence`, priority 45, in 04). How quickly a disavowal or a relapse is seen therefore depends on the crawl interval of the source that reports it. Base intervals for T1/T2 are 30 days, and Bluesky runs at ×3 below T3.
**Decision.** For every entity with a published T1–T4 result, `bluesky` is re-crawled at least every 7 days, and the GDELT flagged-entity query (weekly) covers T1 as well as T2–T4. Other connectors keep their intervals.
**Consequences.** More Bluesky requests (still far inside its limit at 1 req/s; re-crawl stops at the newest stored post) and a few hundred more GDELT queries a week (inside the 2,000/day budget, *estimate*). T0 bands are not included: new evidence about them arrives through topic queries, feeds and references, and still triggers analysis.
**Reverse.** Drop the cap in `crawl_state` interval config.

## Requested changes to `00` / `01` (not applied here)

> **Status: accepted.** These requests have since been applied; see "Additions accepted from the section designs" in `../01-foundation-data-model/schema.md` and the job and stamp tables in `../00-system-architecture/cross-cutting-contracts.md`.


| # | Change | Why |
|---|---|---|
| 1 | `source_doc.access_basis` enum (`robots`, `api_terms`, `dump_licence`, `manual_upload`) and `uploaded_by uuid`; relax the CHECK to `access_basis <> 'robots' OR robots_ok` | I-05, manual uploads |
| 2 | Table `robots_cache (origin PK, body, status, fetched_at)` replacing `source_domain.robots_txt` / `robots_fetched_at` | robots.txt is per origin, `source_domain` is per registrable domain |
| 3 | `source_domain`: add `strict boolean`, `breaker_trips smallint`, `daily_cap integer` | Breaker and budgets |
| 4 | Table `crawl_feed (id, connector, seed jsonb, interval, next_due_at, last_run_at, last_status, enabled)` | Recurring non-entity targets |
| 5 | Bucket `derived` (not backed up) for `parsed/<doc_id>.json.zst` | I-10 |
| 6 | `edge_kind` value `sublabel_of` (label → parent label) | Discogs and MusicBrainz label hierarchy |
| 7 | `maint.*` job kinds: `crawl_priority`, `demand_decay`, `snapshot_evict`, `snapshot_gc`, `robots_refresh`, `drift_canary` | Named here; the contracts doc lists `maint.*` generically |
| 8 | `crawl_state`: allow `next_due_at NULL` (retired) and add `gone boolean` | Retirement, deleted posts |
