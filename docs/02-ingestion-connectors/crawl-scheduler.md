# Crawl scheduler

Runs on the worker's 60-second scheduler tick plus two `maint` jobs. It decides which `crawl.fetch` and `crawl.discover` jobs exist and at what priority. It never fetches anything itself.

## State

| Table | Role |
|---|---|
| `entity.crawl_priority` (0–1), `search_demand`, `last_crawled_at` | Per-entity inputs and the computed score |
| `crawl_state (entity_id, connector)` | `last_fetched_at`, `next_due_at`, `last_status`, `consecutive_failures` |
| `crawl_feed` (requested addition, see below) | Recurring targets that are not an entity: dump files, RSS feeds, watchdog list pages, GDELT queries, genre listings |
| `job` | The frontier itself: `ready` jobs on the `fetch` queue |

`crawl_feed`: `id`, `connector`, `seed jsonb`, `interval`, `next_due_at`, `last_run_at`, `last_status`, `enabled`. The schema in `01` has no table for this yet.

## Expansion strategy

```mermaid
flowchart LR
  s1["MusicBrainz + Discogs dumps<br/>Wikidata query"] --> u["Seed universe<br/>in_scope bands"]
  s2["Metal Archives genre and letter listings"] --> u
  u --> e1["members → their other bands"]
  u --> e2["labels → rosters"]
  u --> e3["splits → partner bands"]
  u --> e4["festivals → bills"]
  e1 & e2 & e3 & e4 --> n["Neighbours<br/>may be out of scope, still stored"]
  n -->|"only if within 2 hops of a flagged entity"| t["Text fetch<br/>(Wikipedia, MA, news)"]
  u -->|"by priority"| t
```

The dumps give most of the graph at once, so breadth-first expansion over the network is needed mainly for (a) sources with no dump (Metal Archives, Bandcamp) and (b) **text** about each entity. Structured expansion is cheap and is done for everything reachable; text fetching is the scarce resource and is ordered by priority.

Out-of-scope neighbours (a non-metal label, an RAC band, a festival) get structured records always, and text fetches only when they are within two hops of an entity with a published tier of 2 or more.

## Priority

`entity.crawl_priority` is recomputed by `maint.crawl_priority` (hourly, incremental: entities whose inputs changed, plus a full pass nightly).

```
score = 0.40·P + 0.30·D + 0.20·S + 0.10·C
```

| Term | Meaning | Formula |
|---|---|---|
| **P** proximity | Closeness to entities already flagged | `max` over flagged entities *f* at graph distance *h* ≤ 2 of `w(tier_f) · 0.5^h`; `w(T4)=1.0`, `w(T3)=0.8`, `w(T1)=0.5`, `w(T2)=0.4`. An entity that is itself flagged has `h = 0`. |
| **D** demand | Public interest | `min(1, ln(1 + search_demand) / ln(501))`. `search_demand` adds 1 per band-page view (de-duplicated per client per day) and 5 per analysis request, and halves every 14 days (daily factor 0.9517, applied by `maint.demand_decay`). |
| **S** staleness | How overdue it is | `1` if never crawled, else `min(1, age / interval)` using the oldest applicable connector |
| **C** coverage gap | Sources not yet tried | `1 − fetched_connectors / applicable_connectors` |

Distance *h* uses edges of kind `member_of` (band–person–band counts as one hop), `split_with`, `released_on` (label-mates count as one hop only for labels with ≤ 200 bands on the roster, so one large mainstream label does not make thousands of bands "close"), and `played_at` (same cap for festivals, ≤ 100 acts per edition).

Job priority on the `fetch` queue (bands from `01/job-queue.md`):

| Reason | Priority |
|---|---|
| Reviewer "fetch now", reviewer-submitted URL | 90 |
| Public analysis request for a band with no documents | 80 |
| Follow-up of a just-parsed page of a T3/T4 entity (e.g. its label page) | 60 |
| Due re-crawl of a T3/T4 entity | 50 |
| Due re-crawl of a T1/T2 entity | 40 |
| Backfill and T0/unassessed re-crawl | `10 + round(29 · score)` → 10–39 |
| Recurring feeds (RSS, GDELT, listings) | 35 |
| Dump imports | 45 |
| robots refresh, drift canary | 5 |

`dedup_key = "crawl.fetch:<connector>:<entity_id or sha(url)>"`. A duplicate enqueue raises the priority (queue contract), which is how a public request promotes a pending backfill fetch.

## Re-crawl intervals

Base interval by the entity's effective published tier:

| Tier | Interval |
|---|---|
| T4, T3 | 7 days |
| T1, T2 | 30 days |
| T0 | 90 days |
| No assessment | 180 days, and only when `score ≥ 0.15` |

Multiplied per connector, since sources differ in cost and volatility:

| Connector | Multiplier | Note |
|---|---|---|
| `wikipedia` | ×1 | Cheap; revision ID check first, body only on change |
| `metal_archives` | ×2 (so 14 / 60 / 180 days) | Scarce budget |
| `bandcamp` | ×2 | |
| `bluesky` | ×1 for T3/T4, ×3 otherwise; **capped at 7 days for any entity with a published T1–T4 result** (I-15) | Statements and disavowals appear here |
| `lastfm` | ×4 | Tags move slowly |
| `news` per entity | not scheduled per entity | Covered by recurring queries; the weekly flagged-entity query covers every entity with a published T1–T4 result (I-15, `sources/news.md`) |
| dumps | fixed: MusicBrainz monthly, Discogs monthly, Wikidata query weekly | Through `crawl_feed` |

After a fetch: `next_due_at = now + interval × multiplier × jitter(0.9–1.1)`. After a failure: `consecutive_failures + 1` and `next_due_at = now + min(interval, 1 h × 4^failures)`. Three consecutive 404/410 responses retire the pair (`next_due_at = NULL`).

`next_due_at` is recomputed when an entity's tier changes, so a band that becomes T3 is re-crawled within a week, not at its old quarterly date.

### Statement-carrying connectors and freshness (G-18)

A rating should follow a band when it changes, for better or worse. The sources where a band changes its own record are the ones that carry **statements**: news (interviews, court reporting, cancelled concerts) and Bluesky (the band's own posts, including disavowals). For any entity with a published T1–T4 result, these two are re-checked at least weekly, whatever the tier's base interval (ADR I-15). All other connectors keep the intervals above; they are bounded by politeness.

What happens after the fetch is section 04's job, not the scheduler's: a new chunk that mentions an entity and passes the S1 relevance gate enqueues that entity's `analysis.run` at once (`trigger = "new_evidence"`, priority 45; `../04-analysis-engine/temporal-tracking.md`). So for the sources above, a disavowal or a relapse reaches the rating within about one crawl cycle of that source. The crawl interval, not model time, is the limit on how fresh a rating is.

## Scheduler tick

Every 60 s:

1. **Due entity fetches.** `SELECT … FROM crawl_state WHERE next_due_at <= now() ORDER BY next_due_at LIMIT 500`, enqueue each with the priority above.
2. **Due feeds.** Same for `crawl_feed`.
3. **Backfill top-up.** For each page-crawl connector, keep at most *N* `ready` backfill jobs (N = one hour of that domain's budget). Pick the highest-`crawl_priority` in-scope entities that the connector applies to and that have no `crawl_state` row for it.
4. **Age promotion** is done by the queue itself.

Keeping only an hour of backfill in the queue means a change in priorities takes effect within the hour, and the `job` table stays small.

## Budgets

Requests per day that the configured delays allow, and what that buys:

| Domain | Delay | Requests/day | Pages per band | Bands/day |
|---|---|---|---|---|
| Metal Archives | 7.5 s average (5–10 s) | ~11,500 | ~3 (profile, discography, extra) | ~3,800 |
| Wikipedia (all languages share one bucket) | 1 s | ~86,000 | ~1–4 language versions | ~30,000 |
| Discogs API | 1.2 s | ~72,000 | gaps only | — |
| MusicBrainz API | 1.1 s | ~78,000 | gaps only | — |
| GDELT | 10 s | ~8,600 queries | — | — |
| Bandcamp | 10 s | ~8,600 | ~2 | ~4,300 |
| Any other single domain | 5 s | ~17,000 | — | — |

A first pass over ~200k bands on Metal Archives takes about two months at this rate, which is acceptable: priority ordering puts flagged neighbourhoods and requested bands first. Since the run-time LLM was replaced by a chain of small transformers (G-15), analysis takes seconds per band (estimate), so **crawl politeness is the bottleneck**, not analysis. Priority ordering therefore decides how fresh each band's data is.

A daily cap per domain (`source_domain` seed value, default = the theoretical maximum above) can be set lower; Metal Archives starts at 5,000 requests per day and is raised only if no block signal has been seen for 30 days.

## Operator controls

| Command | Effect |
|---|---|
| `bb-cli crawl seed --source <connector> [--limit N]` | Enqueue discovery for a source |
| `bb-cli crawl fetch --entity <id> [--connector c] [--now]` | Enqueue fetches at priority 90 |
| `bb-cli crawl url <url>` | Fetch one URL with `generic_html` (same gate) |
| `bb-cli crawl pause --domain <d> [--until t]` / `resume` | Set or clear `blocked_until` |
| `bb-cli crawl status` | Per domain: delay, breaker state, requests today, due count |
| `bb-cli crawl reparse --connector <c> [--since t]` | Re-run `doc.parse` from stored snapshots |
| `bb-cli crawl priority --entity <id> --explain` | Print P, D, S, C and the resulting score |
