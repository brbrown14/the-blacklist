# Fetch layer

Module `bb_connectors::fetch`. Every outbound request to a third party passes through it, in this order: canonicalise → SSRF guard → access gate → rate limiter → circuit breaker → transport → snapshot.

## Identity

| Item | Value |
|---|---|
| User-Agent | Personal mode (OD-6): `BlacklistBot/<workspace version> (<contact address>)`, where the contact is a dedicated email address created for this purpose. The worker refuses to start any fetch while `[fetch].contact` is empty. With a public site the form becomes `BlacklistBot/<version> (+https://<public host>/about/crawler; <contact address>)` |
| robots.txt product token | `BlacklistBot` (rules for `*` apply when the token has no group) |
| Crawler page | Explains what is fetched and why, the rate limits we apply, and how to ask for exclusion. Page owned by `06`. |
| `From` header | The contact address |

The same string is sent to every host, including APIs. It is never changed to look like a browser. The name follows the project name (open decision OD-1); the token changes with it and a redirect keeps the old crawler page alive.

## URL canonicalisation

Applied before anything else, result stored as `source_doc.url_canonical`:

1. Parse with the `url` crate; reject anything but `https` and `http`. `http` is upgraded to `https`; a plain-`http` fetch happens only when the upgrade fails and the domain row allows it.
2. Lower-case scheme and host; IDNA to punycode; drop default port, fragment and user-info.
3. Remove tracking parameters: `utm_*`, `fbclid`, `gclid`, `mc_cid`, `mc_eid`, `ref`, `ref_src`, `igshid`.
4. Per-connector rules may then normalise further (for example a Wikipedia title to its canonical form, a Metal Archives band URL to the ID-only form).

## SSRF guard

URLs can originate from the public (tips) and from fetched pages. After DNS resolution and before connecting, the transport refuses loopback, private (RFC 1918, RFC 4193), link-local, CGNAT, multicast and metadata (`169.254.169.254`) addresses, and refuses a redirect to any of them. The resolved address is pinned for the connection so a second lookup cannot differ.

## Access gate

A request needs a `Permit`. There are four ways to get one, recorded on the document as its access basis:

| Basis | When | Check |
|---|---|---|
| `robots` | Any web page | robots.txt of the origin allows the path for `BlacklistBot` |
| `api_terms` | A URL inside a connector's registered API surface | Host + path prefix is in the static `ApiSurface` list compiled into the connector, the connector is enabled, and its credentials exist |
| `dump_licence` | A registered dump URL | Same static list, kind `dump` |
| `manual_upload` | A reviewer uploads a file they saved themselves | No request is made; the gate only records who uploaded it |

Official APIs and published dumps are governed by their terms, not by the site's robots.txt, which is written for page crawlers. The API surface is a short, reviewed, compiled-in list per connector (see each `sources/*.md`); a connector cannot extend it at run time.

### robots.txt handling (RFC 9309)

| Aspect | Rule |
|---|---|
| Scope | Per origin (scheme + host + port). `a.bandcamp.com` and `b.bandcamp.com` have separate files. |
| Fetch | `GET /robots.txt` through the same transport and limiter; body cap 500 KiB; up to 5 redirects |
| Cache | Stored with fetch time and status; refreshed after 24 h, or sooner on a `maint.robots_refresh` job |
| 2xx | Parse with `texting_robots`; evaluate for token `BlacklistBot` |
| 4xx (except 429) | No restrictions (RFC 9309 "unavailable") |
| 5xx, 429, timeout, network error | **Disallow everything** for that origin (RFC 9309 "unreachable"); retry the robots fetch with backoff |
| `Crawl-delay` | Honoured: effective delay = max(`source_domain.min_delay_ms`, crawl-delay), capped at 120 s. A larger value disables the domain and raises an alert for a human to look at. |
| Redirect hops | Each hop of a page fetch is gated again against the robots.txt of the hop's origin |
| `X-Robots-Tag` / meta `noindex`, `noarchive` | Recorded in the snapshot's metadata sidecar. The body is still stored (private evidence copy), but `noarchive` documents are never served from our snapshot on the public site; see `snapshot-storage.md` |

### Why it cannot be bypassed

- `Permit` has a private constructor in `fetch::gate`. `Transport::send` takes a `Permit` by value and is `pub(in crate::fetch)`.
- `reqwest::Client` is constructed in exactly one function, in `fetch::transport`. Clippy's `disallowed_types` lists `reqwest::Client` and `reqwest::ClientBuilder` for the rest of the crate, and `xtask check-deps` fails the build if any other workspace crate except `bb-core::inference` depends on `reqwest`.
- There is **no** config key, environment variable, feature flag or CLI option that skips the gate. Dev and eval profiles do not relax it; they use replay mode, which makes no requests at all.
- `source_doc` rows record the basis, and the database rejects a row fetched on the `robots` basis with `robots_ok = false`.
- Test: a property test generates random paths against random robots files on a mock server and asserts that the number of requests received for disallowed paths is zero.

## Rate limiter

`governor` keyed by **registrable domain** (`source_domain.domain`), burst 1.

| Setting | Default | Notes |
|---|---|---|
| `min_delay_ms` | 5000 | Per domain, in `source_domain`; API hosts have their own rows with documented limits |
| Jitter | +0–30% | So requests are not perfectly periodic |
| Concurrent per domain | 1 | |
| Global concurrent | 8 | |
| `Retry-After` | Honoured, minimum 60 s, maximum 24 h | Sets `blocked_until` |
| Adaptive slow-down | Delay ×2 after any 429/503, decays back over 24 h | |

The limiter state is in memory in the one worker process that consumes the `fetch` queue. Running a second fetch consumer needs a shared limiter first (ADR I-06); the worker refuses to start the `fetch` queue if another live worker already holds the advisory lock `bb_fetch_leader`.

## Circuit breaker

Per domain. Block signals: HTTP 403, 429, 451; 503 with a challenge marker (`cf-mitigated: challenge` header, or a body matching a known interstitial); TLS or connection resets three times in a row.

```mermaid
stateDiagram-v2
  [*] --> Closed
  Closed --> Open: 3 block signals in 10 min (1 for strict domains)
  Open --> HalfOpen: blocked_until reached
  HalfOpen --> Closed: probe succeeds
  HalfOpen --> Open: probe blocked, trips + 1
  Open --> Disabled: trips ≥ 5 (3 for strict domains)
  Disabled --> Closed: operator re-enables
```

| Trip | Open for |
|---|---|
| 1 | 1 h |
| 2 | 4 h |
| 3 | 16 h |
| 4 | 64 h |
| 5 | Domain disabled (`enabled = false`), alert, manual review |

"Strict" domains (Metal Archives, Bandcamp, any domain marked so in seed data) open on the **first** signal for 24 h and disable on the third trip. A bot challenge is never answered, retried with a different client, or sent to the headless browser.

## Transport limits

| Limit | Value |
|---|---|
| Connect timeout | 10 s |
| Total timeout | 60 s (dump downloads: none, but a stall of 60 s aborts) |
| Body cap | 10 MiB for HTML, JSON, XML; 25 MiB for PDF; lifted for registered dumps |
| Content types accepted | `text/html`, `application/xhtml+xml`, `application/json`, `application/ld+json`, `application/xml`, `text/xml`, `application/rss+xml`, `application/atom+xml`, `application/pdf`, `text/plain` |
| Redirects | ≤ 5, followed manually so each hop is gated and guarded |
| Compression | `gzip`, `br`, `zstd` accepted |
| TLS | rustls, system roots, no certificate exceptions |
| Cookies | None stored or sent |
| Credentials | API keys are attached by the transport from config, by connector name. Connectors never see secret values. |

## Conditional requests

Before a page fetch, the latest `source_doc` for `url_canonical` supplies `If-None-Match` (`etag`) and `If-Modified-Since` (`last_modified`). Outcomes:

| Response | Action |
|---|---|
| 304 | No new row. `crawl_state.last_fetched_at` and `next_due_at` updated. |
| 200, same SHA-256 as the latest row | Same as 304 (many servers ignore validators) |
| 200, new hash | New `source_doc` row with `supersedes`; old row `is_latest = false` (F-04) |
| 404 / 410 | Recorded in `crawl_state`; the previous snapshot stays. After three consecutive 404s the URL is retired from the frontier. A cited page that disappears keeps its pinned snapshot. |

## Snapshot before parse

The body is streamed to a temp file while hashing, compressed, and stored under its content address (see [snapshot-storage.md](snapshot-storage.md)). Only after the object exists is the `source_doc` row written and `doc.parse` enqueued. Parsers read from the store, never from the wire, so a parser bug can always be fixed and replayed without contacting the source again.

Exception: a connector may declare `SnapshotPolicy::Ephemeral`. The body is then parsed in memory and discarded, and no `source_doc` row is written. Only lead-only sources whose terms restrict retention use this (Reddit; ADR I-08). Ephemeral bodies can never become evidence, since a claim needs a `source_doc`.

## Replay mode

Selected by profile (`dev`, `eval`; `prod` refuses it). The transport is replaced by a fixture store:

- Fixtures live in `crates/bb-connectors/fixtures/<connector>/<sha of method+url>.{meta.json,body}`.
- A request with no fixture fails with `Upstream { retryable: false }`. Nothing reaches the network; in `eval` the container has no egress network attached either.
- `bb-cli crawl record --connector <c> --ref <r>` (run by hand, `prod`-like config, real gate and limiter) fetches once and writes fixtures. Fixtures are reviewed before commit and must not contain third-party personal data beyond what the test needs.

## Headless fallback

Cargo feature `headless` (off by default; not compiled into the production image unless a source needs it).

| Rule | Detail |
|---|---|
| When | Only for domains listed in `[fetch.headless].domains`, and only after a normal fetch returned a page whose main content is empty because it is rendered by script |
| Gate | Same robots check for the page **and** for every sub-resource URL the browser requests; disallowed sub-requests are aborted through request interception |
| Limits | One page at a time; 30 s; images, media and fonts blocked; no cookies kept; same User-Agent string |
| Never | For strict domains, for any page that returned a block signal, or to get past a challenge, login or paywall |
| Snapshot | The serialised DOM after load, flagged `rendered: true` in the sidecar |

No in-scope source needs it at the start. It exists for individual news or label sites found later.

## Configuration

```toml
[fetch]
user_agent_contact = "…"         # required in prod
global_concurrency = 8
default_min_delay_ms = 5000
robots_ttl_hours = 24
body_cap_mib = 10
pdf_cap_mib = 25
mode = "live"                    # "replay" in dev/eval

[fetch.headless]
domains = []
```

Per-domain values (`min_delay_ms`, `enabled`, reputation, strictness) are data in `source_domain`, seeded from `deploy/seed/source_domains.toml`, not config.
