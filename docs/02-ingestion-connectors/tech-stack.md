# Tech stack — ingestion

Exact versions are pinned in Phase 0/1 (see `../00-system-architecture/tech-stack.md` for the † convention: not confirmed against upstream while writing).

| Tool | Line | Used for | Why this one | Rejected |
|---|---|---|---|---|
| reqwest (rustls, gzip, brotli, zstd, stream) | 0.12 † | The one HTTP client, inside `fetch::transport` | Async, streaming bodies, manual redirect policy, custom DNS resolver hook for the SSRF guard | hyper directly (more code for no gain); ureq (blocking) |
| hickory-resolver | current † | DNS resolution with address pinning and private-range refusal | Lets the guard see the address before connecting | System resolver through reqwest (cannot pin) |
| governor | 0.10 † | Keyed per-domain rate limiting | Named in the source plan; GCRA, async wait | Hand-rolled timestamps (fine, but governor is tested) |
| texting_robots | 0.2 | robots.txt parsing and matching | Follows the RFC 9309 matching rules, exposes crawl-delay, well fuzzed | `robotstxt` (port of Google's parser; no crawl-delay) |
| url, publicsuffix (or `psl`) | 2 / current † | Canonicalisation; registrable domain for the limiter key | Standard | Regex |
| object_store | current † | Snapshot reads and writes (Garage S3 or filesystem) | Shared with `01`; backend is a URL | aws-sdk-s3 |
| zstd | current | Snapshot compression | Good ratio and speed; streaming | gzip (worse on both) |
| sha2 | 0.10 | Content hashes | — | blake3 (faster, but SHA-256 is the conventional evidential hash) |
| scraper (html5ever + selectors) | current | HTML parsing with CSS selectors in page connectors | Tolerant HTML5 parsing | Regex on HTML; `lol_html` (streaming rewriter, wrong shape for extraction) |
| quick-xml (serde feature) | current | Discogs dump XML, RSS/Atom | Pull parser, constant memory on multi-GB files | `xml-rs` (slower), `roxmltree` (needs the whole file in memory) |
| feed-rs | current † | RSS/Atom/JSON Feed normalisation | One model for all feed dialects | Hand parsing each dialect |
| serde_json (`StreamDeserializer`) + xz2 + tar | 1 / current | MusicBrainz JSON-lines dumps inside `.tar.xz` | Streaming, no temp extraction | Extract to disk first (needs 3× the space) |
| flate2 | 1 | Discogs `.gz` | — | — |
| oauth2 | 5 † | Reddit client-credentials token | Small, standard | Hand-rolled token call |
| chromiumoxide | current, feature `headless` | Rendered-DOM fallback | Named in the source plan; request interception lets sub-requests be gated | Playwright (needs Node); `headless_chrome` (sync) |
| async-trait | 0.1 | `Connector` trait objects | Object-safe async | Native async fn in traits (not object-safe for `dyn`) |
| bytes, tokio-util | 1 / 0.7 | Streaming bodies to disk and hasher | — | — |
| wiremock | current | Mock servers in fetch-layer and connector tests | Asserts request counts (needed for the robots and breaker tests) | httpmock |
| insta | current | Parse snapshot tests | Reviewable diffs on layout drift | Hand-written assertions |
| proptest | 1 | Robots gate property test | — | — |

## External services and data

| Service | Used how | Credential |
|---|---|---|
| MusicBrainz dumps + `/ws/2` | Monthly import; gap lookups | none |
| Wikidata SPARQL + entity API | Weekly discovery; lookups | none (identified by User-Agent) |
| Wikipedia Action + REST APIs | Revision checks; HTML | none |
| Discogs dumps + API | Monthly import; gap lookups | personal access token |
| GDELT DOC 2.0 | Recurring queries | none |
| Last.fm API | Tag lookups | API key |
| Bluesky public AppView | Author feeds | none (app password only if required) |
| Reddit Data API | Lead search | OAuth client ID + secret |
| Metal Archives, Bandcamp, publishers, watchdog sites | Page fetches under robots.txt | none |

Secrets are listed in `../01-foundation-data-model/config-and-secrets.md` and attached by the transport by connector name.

## Not used, on purpose

| Thing | Reason |
|---|---|
| Proxy pools, residential proxies, address rotation | We obey blocks; we do not route around them |
| Browser-fingerprint or TLS-fingerprint imitation | Same |
| Captcha or challenge solvers | Same |
| Third-party scraping APIs | They do the above on our behalf, and send our queries to an outside party |
| Cookie jars, logged-in sessions | No source is accessed as a user |
| Scrapy/Python crawlers | One language for the service; the fetch-layer guarantees rely on Rust visibility rules |
