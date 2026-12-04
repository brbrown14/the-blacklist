# Decisions — public API and web

Global decisions G-11 (two routers, two hostnames), G-12 (no person pages) and open decision OD-3 (captcha) are in `../00-system-architecture/decisions.md`.

## W-01 The public API exposes three analysis states only

**Context.** Internally a band can be queued, running, drafted, in review, awaiting second approval or withdrawn. T0 and T2 publish automatically; T1, T3 and T4 wait for review. If the public could see "in review", that alone would say "the system thinks this band is T1, T3 or T4".
**Decision.** Public responses carry `published`, `pending` or `none`. Everything between a request and a publication is `pending`. The analysis-request endpoint returns the same body regardless of what happened internally.
**Consequences.** Users get less progress information. No inference about unpublished drafts is possible.

## W-02 One web project, two entry points

**Context.** The admin console shares components and tooling with the public site but must not ship to public visitors.
**Decision.** `index.html` and `admin.html` in one Vite project, built to `dist/public` and `dist/admin`, served by hostname.
**Consequences.** Shared design system; separate bundles; one toolchain. The admin bundle's route names are not discoverable from the public site.

## W-03 SPA with a server-rendered HTML shell; no SSR framework, no full prerender in v1

**Context.** The source plan chose TanStack Router and listed React Router v7 framework mode or a static prerender step for SEO, allowing an SPA start. Band pages need correct per-page metadata and, above all, a correct `robots` directive.
**Decision.** `bb-api` serves `/band/{id}/{slug}` as the SPA's `index.html` with injected `<head>` metadata, a `<noscript>` line and bootstrap JSON. Everything else is a plain SPA.
**Consequences.** No Node container. One rendering path. Metadata is always as fresh as the API. Body content depends on the crawler running JavaScript.
**Alternatives rejected.** React Router v7 framework mode (replaces the chosen router, adds a Node service); static prerender (invalidation pipeline for ~200k changing pages; stale-rating risk).
**Reverse.** Add a prerender worker later; the shell route stays as the fallback.

## W-04 Only human-reviewed ratings are indexable; the tier never appears in titles or previews

**Context.** A search-engine snippet or link preview shows a name and a few words, without evidence, disambiguation or disclaimers. For same-name bands that is how a wrong band gets labelled.
**Decision.** `index` only for published assessments that a person reviewed. T0, unreviewed T2, pending and disputed pages are `noindex`. Titles and Open Graph text are neutral. No `ClaimReview` or rating structured data.
**Consequences.** Less search traffic. Lower defamation and misreading risk. Reviewed T2 pages become indexable, which gives review a visible effect.

## W-05 In-process cache instead of a proxy cache

**Context.** Target is p95 < 300 ms at 200 RPS on one host. Stock Caddy has no HTTP cache.
**Decision.** `moka` in `bb-api` with 60 s TTL and explicit invalidation by `NOTIFY` on publish/withdraw; `ETag` and `Cache-Control` for browsers.
**Consequences.** No custom Caddy build. Cache dies with the process (cold start is cheap). If a second `api` instance is ever added, invalidation still works, since each listens to Postgres.
**Reverse.** Put a caching proxy in front; headers are already correct.

## W-06 The public sees cited excerpts and a hash, not full archived pages

**Context.** The source plan says every claim links to a source URL and an archived snapshot that we keep. Republishing complete third-party pages raises copyright and privacy questions and would turn the site into a mirror of extremist content.
**Decision.** Public "snapshot view" = source record: URL, dates, SHA-256 of the archived body, and each cited quote with up to 300 characters of context either side. The full snapshot is kept, is available to reviewers, and can be inspected on request.
**Consequences.** Verifiability rests on the original link, the excerpt and the hash, plus inspection on request. This is a narrower reading of the source plan and is flagged for counsel in `../08-ops-legal-trust/legal-and-privacy.md`.
**Reverse.** Add a public rendered-snapshot route reusing 05's sanitiser.

## W-07 Persons never appear as nodes or lookups

**Context.** G-12. Shared membership is one of the strongest association signals and has to be shown somehow.
**Decision.** The graph collapses person-mediated links into band–band `shared_members` edges with a count. Names appear only inside verbatim quotes and `attributed_to`.
**Consequences.** Users cannot see which members are shared from the graph. Evidence cards still name people when the cited source does.

## W-08 Search ranking ignores the tier

**Context.** Ranking by tier would turn search into a list of accused bands and would bias which same-name band is seen first.
**Decision.** Rank by name match and a small demand term. No browse-by-tier, no tier filter, no "all T4" endpoint.
**Consequences.** Researchers wanting lists must ask; a reviewed export may be offered later.

## W-09 Self-hosted proof-of-work on public POSTs

**Context.** OD-3 default. Third-party captchas add tracking, an egress path from `api`, and a dependency.
**Decision.** Stateless HMAC-signed challenge, SHA-256 leading-zero-bits, adaptive difficulty, behind a `ChallengeVerifier` trait.
**Consequences.** Forms require JavaScript. Weak against a well-resourced attacker; combined with rate limits, budgets, and the fact that nothing submitted is published.
**Reverse.** Implement the trait for a third-party provider.

## W-10 Analysis requests are a demand signal with a daily budget (amended 2026-11-24)

**Context.** The GPU does 500–1,000 bands a day. A public button must not let a crowd choose the whole queue.
**Decision.** 200 public-priority analyses per day; per-client and per-entity caps; distinct-client counting; identical 202 response in all cases.
**Consequences.** Under heavy demand, requests wait in backfill order. The budget is config.
**Amended 2026-11-24 (G-15).** The GPU rationale no longer holds: analysis now takes seconds per band (estimate) on a chain of small models. The scarce resource a public request spends is **crawl politeness** (a request for a band with no documents triggers fetches at priority 80 in 02). The budget, caps and identical 202 response stay unchanged for that reason, and because a crowd must still not choose the queue.

## W-11 No third-party resources, no images of bands

**Context.** Privacy, CSP strictness, and the possibility that band artwork is itself hate imagery.
**Decision.** `default-src 'none'`-based CSP; self-hosted fonts; no logos, photos or embeds; server-side metrics only.
**Consequences.** A plainer site. Nothing to consent to; no cookie banner needed on the public host (no cookies are set).

## W-12 Cursor pagination with opaque signed cursors

**Decision.** All lists use `limit` + `cursor`. Search cursors wrap an offset capped at 200; evidence cursors are keyset (`role`, `effective_date`, `claim_id`; was `event_date` before G-18).
**Consequences.** Stable paging for evidence; bounded depth for search.

## W-13 The band page shows the tier history, the dormancy note and dated evidence

**Context.** Ratings now follow a band over time (G-18). Showing only the current tier hides whether a band got worse, disavowed, or merely moved because our models changed (G-17).
**Decision.** `GET /bands/{id}/history` and a tier history tab on the band page, every change labelled with its `change_cause`; `method_change` is labelled "Our method changed, not the evidence". When ties are dormant the summary ends with the fixed dormancy note ("… This does not change the rating."). Every date says what kind of date it is ("in 2009", "reported in 2015", "found 2027"). The wording lives in the wording contract (pages.md) and is consumed by 04's summary templates.
**Consequences.** Superseded published assessments become publicly visible as history entries (tier and dates only, no claims). A band that went quiet is never presented as having changed (OD-10). One more cached endpoint.
**Reverse.** Hide the tab; the endpoint can stay.

## W-14 The public site says when the method is provisional

**Context.** Until enough review clicks exist, model metrics are agreement with the teacher, not accuracy (G-16, `../07-evaluation-gold-set/continuous-learning.md`).
**Decision.** `/meta.method_status` (`provisional` / `reviewed`); the method footer and the methodology page carry a fixed notice while provisional.
**Consequences.** Honest about the state of the method in personal mode. Provisional status is a blocker on the going-public checklist (07), so the notice should be gone before any public launch.

## Schema and contract requests to 01 / 00

> **Status: accepted.** These requests have since been applied; see "Additions accepted from the section designs" in `../01-foundation-data-model/schema.md` and the job and stamp tables in `../00-system-architecture/cross-cutting-contracts.md`.


Needed by this section and **not** yet in `../01-foundation-data-model/schema.md` or the contracts:

| # | Request | Reason |
|---|---|---|
| 1 | Views for the public role: `public_edge` (edges between non-hidden entities, with person-mediated links pre-collapsed to `shared_members` counts or a function that does so), `public_source` (cited `source_doc` columns only: url, domain, title, language, published_at, fetched_at, content_hash, is_latest), and excerpt access to `chunk.text` limited to cited chunks (view or `SECURITY DEFINER` function) | Graph, evidence and source record without granting table access |
| 2 | `public_assessment`: include `under_dispute`, `reviewed` (= `reviewed_by IS NOT NULL`), `coverage`, a public `basis` projection of `rule_trace`, `claim_counts` | Band endpoint |
| 3 | `public_claim`: include `role` from `assessment_claim`, `human_reviewed`, source fields, `related_entity_id` | Evidence endpoint |
| 4 | View `public_dispute_status (public_ref, status, created_at, sla_due_at, resolved_at, resolution_public)`; add `dispute.resolution_public text` and `dispute.claim_ids uuid[]` | Status lookup; role has INSERT only on `dispute` |
| 5 | `SECURITY DEFINER` function `enqueue_public_job(...)` (or `SELECT, UPDATE` on `job` for the dedup upsert) for `bb_api_public` | `ON CONFLICT DO UPDATE` needs more than INSERT |
| 6 | `SELECT` on `analysis_request` for `bb_api_public` (or a counting function) | Per-client and per-entity caps, distinct-client demand |
| 7 | Function `bump_search_demand(entity_ids uuid[], counts int[])` callable by `bb_api_public`; nightly decay job `maint.demand_decay` | Demand signal without UPDATE on `entity` |
| 8 | `entity_alias (alias_norm)` btree declared with `text_pattern_ops` | Prefix search |
| 9 | `entity.slug text` (or computed in the app; then nothing needed) | Canonical URL |
| 10 | Single-row `site_stats` table or materialised view, refreshed hourly by `maint.site_stats` | `/meta` |
| 11 | `NOTIFY bb_public_invalidate` issued by the publish/withdraw/dispute-transition transactions (04/05) | Cache invalidation |
| 12 | Contracts doc: add the public state vocabulary (`published`, `pending`, `none`), the `wording.toml` location, and header name `X-BB-Challenge` | Shared with 04 and 05 |
| 13 | Config secrets: `challenge_hmac_key`, cursor signing key | Abuse protection, pagination |

Requests added 2026-11-24 (W-13, W-14), **not yet applied**:

| # | Request | Reason |
|---|---|---|
| 14 | View `public_assessment_history (entity_id, from, to, tier, change_cause, note)` over published and superseded rows, excluding withdrawn | `/bands/{id}/history` |
| 15 | `public_assessment`: add the public part of `rule_trace.temporal` (`latest_support_year`, `latest_refute_year`, `dormant`, `members_departed`) and `model_versions`, `summary_version` | Band endpoint |
| 16 | `public_claim`: add `effective_date`, `effective_precision`, `effective_source`, and the S6 model version for the translation | Evidence endpoint |
| 17 | `site_stats` (or `/meta` source): current promotion gate mode for `method_status` | W-14 |
