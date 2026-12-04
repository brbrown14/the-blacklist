# Abuse protection

The site makes serious statements about named groups and will attract scraping, brigading, harassment through the forms and attempts to exhaust the crawl budget. Controls are layered: edge limits, per-route limits, a proof-of-work challenge on writes, validation, and budgets on what a public request may cause.

## Client identity

There are no accounts. A client is identified by network address only:

- Caddy sets `X-Forwarded-For`; `bb-api` trusts it only from the Caddy container's address.
- IPv4: the full address. IPv6: the /64 prefix.
- For storage (`analysis_request.client_hash`) the key is `sha256(daily_salt || address_key)`. The salt is random, held in memory, rotated at 00:00 UTC and never written to disk, so stored hashes cannot be linked across days or reversed.
- Raw addresses are never logged (contract in `../00-system-architecture/cross-cutting-contracts.md`).

## Rate limits

`tower_governor` (GCRA) with the key above, state in memory. Limits are config (`[api.rate_limits]`); these are the defaults.

| Route group | Sustained | Burst | Extra rule |
|---|---|---|---|
| All routes (global per client) | 300 / min | 60 | — |
| `GET /bands?q=` | 60 / min | 20 | — |
| `GET /bands/{id}`, band HTML shell | 120 / min | 40 | — |
| `GET /bands/{id}/evidence`, `/sources/{doc_id}` | 60 / min | 20 | — |
| `GET /bands/{id}/graph` | 30 / min | 10 | depth 2: 10 / min |
| `GET /challenge` | 30 / min | 10 | — |
| `POST /bands/{id}/request-analysis` | 10 / hour | 3 | 30 / day per client |
| `POST /tips` | 5 / hour | 2 | 15 / day per client |
| `POST /disputes` | 3 / hour | 1 | 5 / day per client; 3 open disputes per entity per client-day |
| `GET /disputes/{public_ref}` | 10 / min | 5 | 20 misses per hour → 1 h block for that client |
| `GET /meta`, `/openapi.json` | 30 / min | 10 | — |
| Server-wide ceiling (all clients) | 500 RPS | — | beyond it: 503 with `Retry-After` |

Responses carry `RateLimit-Limit`, `RateLimit-Remaining`, `RateLimit-Reset`; a 429 adds `Retry-After`.

Caddy adds a coarse connection-level guard in front (max concurrent connections per address, request header and body size caps, slow-request timeouts). Details in `../08-ops-legal-trust/security.md`.

Rate-limit state is per process. With one `api` container that is exact. A restart resets it, which is acceptable.

## Proof-of-work challenge (default captcha, OD-3)

All three public POST routes require a solved challenge. Self-hosted, no third party, no cookies, no tracking.

```mermaid
sequenceDiagram
  autonumber
  participant B as Browser (Web Worker)
  participant A as bb-api
  B->>A: GET /api/v1/challenge
  A-->>B: challenge = v1.<issued_at>.<difficulty>.<salt>.<mac>
  B->>B: find nonce: SHA-256(salt || nonce) has ≥ difficulty leading zero bits
  B->>A: POST … with X-BB-Challenge: <challenge>.<nonce>
  A->>A: verify MAC, age ≤ 5 min, difficulty ≥ current, hash condition, not seen before
  A-->>B: 2xx, or 428 challenge-required / 422 challenge-invalid
```

| Parameter | Value |
|---|---|
| MAC | HMAC-SHA-256 over `version, issued_at, difficulty, salt` with a server secret; the server keeps no per-challenge state |
| Salt | 16 random bytes |
| Validity | 5 minutes |
| Base difficulty | 20 bits (about 1M hashes; 1–3 s on a laptop, 3–10 s on a phone, in a Web Worker using WebCrypto) — *unverified*, to be measured on real devices |
| Adaptive difficulty | +2 bits when POST volume over the last 10 min exceeds 3× the 7-day median; +4 bits at 10×; capped at 26 |
| Per-route difficulty | Disputes +2 bits over tips and analysis requests |
| Replay protection | Solved challenges remembered in an in-memory set until they expire (bounded: at most 5 min of solves) |
| No JavaScript | The forms need JavaScript. The page states this and gives the project contact address as the alternative |

Proof of work does not stop a determined attacker; it makes bulk submission cost CPU and makes the cost adjustable under attack. If it proves insufficient, OD-3 allows swapping in a third-party captcha behind the same header and verifier trait; that would add `api` to the egress network (see `../01-foundation-data-model/compose-topology.md`).

Additional cheap signals on the forms: a hidden honeypot field (non-empty → accepted with 202 and dropped), and a minimum fill time of 3 s between challenge issue and submit.

## Analysis-request throttling and de-duplication

Analysis itself is cheap since G-15 (seconds per band on a chain of small models, estimate). What a public click can still cost is crawl budget: a band with no documents is fetched at priority 80 (02), which competes with polite per-domain limits. Controls, in order:

| Step | Rule |
|---|---|
| 1. Eligibility | Entity is an in-scope, active band. Otherwise 404 |
| 2. Freshness | Published assessment younger than 30 days → 409 with the date. No job |
| 3. Record | Insert `analysis_request (entity_id, client_hash)` |
| 4. Per-entity de-duplication | The job's `dedup_key = analysis.run:<entity_id>`; a second request raises priority at most to 80 and adds nothing |
| 5. Per-client fairness | The first 10 requests per client-day enqueue at priority 80; later ones at 40 |
| 6. Global daily budget | At most **200** public-triggered analyses per day at priority 80 (a crowd-steering limit, not a capacity limit; W-10 as amended). Beyond it, requests enqueue at priority 40 and join the backfill order |
| 7. Demand, not votes | Priority among backfill uses the count of **distinct client hashes per day**, capped at 5 per entity per day, so one group cannot buy the front of the queue by repetition |
| 8. Response | Always the same 202 body (see [api-spec.md](api-spec.md)) |

A band with no retrievable evidence costs almost no model time (T0 with a coverage note needs nothing past the S1 relevance gate), so mass requests for obscure bands cost only their fetches, which the per-domain limits already bound.

Requesting analysis never changes what is published without the normal rules: a resulting T1/T3/T4 still waits for review.

## Input validation

| Input | Rule |
|---|---|
| Path IDs | Must parse as UUID; else 404 (not 400, to avoid an oracle) |
| Query strings | Unknown parameters rejected with 400; lengths capped; `limit` clamped |
| JSON bodies | `Content-Type: application/json` required (415 otherwise); ≤ 16 kB (413); `deny_unknown_fields`; UTF-8; NFC-normalised before storage |
| Free text (`body`, `note`) | Length limits; control characters stripped; stored and rendered as plain text; never interpreted as HTML or Markdown |
| URLs | `http`/`https` only; ≤ 500 chars; parsed with the `url` crate; host must be a public DNS name (no IP literals, no `localhost`, no internal suffixes). The URL is **not fetched** by the API. Any later fetch goes through the fetch layer with its own SSRF guards |
| Email | Syntax check only; no verification mail in v1 |
| Excluded domains | Tips pointing at X, Instagram, Facebook, RateYourMusic are refused with an explanation |

## Content abuse through the forms

- Nothing submitted by the public is ever displayed publicly. Tips and dispute text are visible to staff only.
- Dispute and tip text is shown to reviewers as plain text; URLs are shown as text, not links.
- Volume alerts: `bb_public_posts_total{route}` rate anomalies raise an alert; an admin can set `api.forms.disputes_enabled` / `tips_enabled` / `requests_enabled` to false, which makes the route return 503 with an explanatory message while reads continue.
- Per-entity flood: more than 20 tips or 10 disputes for one entity in 24 h switches that entity's forms to a higher difficulty (+4 bits) and flags it on the dashboard.

## Scraping

The data is public and scraping cannot be prevented; the aim is to keep it from hurting service.

- Rate limits above; search paging capped at 200 results; no "list all bands by tier" endpoint.
- `robots.txt` allows band pages and static pages, disallows `/api/` and `/search`.
- No bulk export in v1. A dated, reviewed data export may be offered later as a deliberate decision.

## Metrics and alerts

`bb_http_requests_total{route,status}`, `bb_ratelimit_rejected_total{route}`, `bb_challenge_issued_total`, `bb_challenge_failed_total{reason}`, `bb_challenge_difficulty_bits`, `bb_public_posts_total{route}`, `bb_analysis_requests_total{outcome}`, `bb_analysis_public_budget_remaining`.

Alerts: 429 share above 20% for 10 min; challenge failures above 50% for 10 min; public budget exhausted before 12:00 UTC three days running (capacity signal).

## Tests

| Test | Expectation |
|---|---|
| Limit per route | N+1th request in the window → 429 with headers |
| IPv6 /64 grouping | Two addresses in one /64 share a bucket |
| Spoofed `X-Forwarded-For` from a non-proxy peer | Ignored |
| Challenge: missing, expired, wrong MAC, low difficulty, replay | 428 or 422 respectively |
| Request-analysis: duplicate, fresh assessment, over budget | One job; 409; priority 40 |
| Oversized body, wrong content type, unknown field | 413, 415, 422 |
| URL with IP literal or `localhost` | 422 |
| Honeypot filled | 202, no row written |
