# Implementation plan — public API and web

Roadmap phase 6 (weeks 12–15), after the review console. Depends on: 01 M7 (schema and public views), 04 producing published assessments, 05 for publish/withdraw and dispute handling. The web project skeleton (M3) can start earlier and is shared with 05.

## M1 — API foundation

| Task | Acceptance |
|---|---|
| Public router, surface check by host, middleware stack (request ID, timeout 10 s, body limit 16 kB, compression, security headers) | Admin path on the public host → 404; oversize body → 413 |
| Problem+json error mapping from `bb_core::Error` | Snapshot tests for each problem type |
| `utoipa` setup; `bb-cli openapi export`; CI check that the committed OpenAPI file is current | CI fails on drift |
| Public views and functions requested in [decisions.md](decisions.md) agreed with 01 and migrated | Integration test: role `bb_api_public` can read the views and cannot read `assessment`, `claim`, `chunk`, `dispute` directly |
| `/healthz`, `/readyz`, `/meta` | — |

## M2 — Read endpoints

| Task | Acceptance |
|---|---|
| Search with normalisation, two-branch query, ranking, cursor | The tests in [search.md](search.md); p95 < 80 ms on a 3M-alias fixture |
| `GET /bands/{id}` with states, merged redirect, hidden → 404 | Fixture per state; no field from an unpublished assessment ever appears (test seeds a draft T4 beside a published T0) |
| `GET /bands/{id}/evidence` with keyset paging and filters | Only claims of the published assessment |
| `GET /bands/{id}/graph` with caps, person collapsing, depth-2 rule | No person node in any response (property test over fixtures); caps honoured; `truncated` set |
| `GET /sources/{doc_id}` with server-cut excerpts | Multi-byte fixtures; uncited document → 404 |
| moka cache, ETag/304, `NOTIFY` invalidation | Publish in a test invalidates within 1 s |

## M3 — Web skeleton (shared with 05)

| Task | Acceptance |
|---|---|
| Vite project with two entry points, Tailwind, shadcn/ui, ESLint rules, Vitest, Playwright | `npm run build` gives `dist/public` and `dist/admin` |
| Generated API types and client; `gen:api` drift check in CI | — |
| `wording.toml` → `/meta` and `generated.ts`; CI check against the table in [pages.md](pages.md) | Changing the table without the TOML fails CI |
| `bb-caddy` image and Caddyfile routes per host; CSP and headers | Header tests with `curl` in CI; CSP has no violations in Playwright runs |

## M4 — Public pages

| Task | Acceptance |
|---|---|
| Home, search with debounce and same-name grouping | Playwright |
| Band page: header, disambiguation, tier badge, required elements per tier, summary with citation links, basis, evidence timeline, coverage | Visual snapshot per tier and per state; required-elements table verified by tests |
| Tier history tab and `GET /bands/{id}/history`; dormancy note; effective-date wording; machine-translation label; provisional notice (W-13, W-14) | Fixtures: a dormant band (note present, tier unchanged), a band with a `method_change` entry (labelled as a method change), one claim per `effective_source` (correct wording) |
| Association table + lazy graph | Graph chunk not loaded until the tab opens; table equals graph data |
| Source record page | — |
| Methodology and static pages (content from 08) | — |
| Accessibility pass | axe clean on all routes; Lighthouse accessibility ≥ 95 |

## M5 — Write paths and abuse protection

| Task | Acceptance |
|---|---|
| Client key extraction (trusted proxy, IPv6 /64), daily-salted hash | Tests in [abuse-protection.md](abuse-protection.md) |
| tower_governor limits per route group, headers | Limit tests |
| Challenge issue/verify, replay set, adaptive difficulty; Web Worker solver | Verifier tests; measured solve time on a laptop and a mid-range phone recorded (closes the *unverified* difficulty) |
| `POST /disputes` (encrypt contact, `public_ref`), `GET /disputes/{ref}` | Row appears in the admin queue; contact not readable by the public role |
| `POST /tips` | Row appears in the admin queue; excluded domain refused |
| `POST /bands/{id}/request-analysis` with budget, caps, dedup, uniform response | One job for N requests; priority 40 beyond budget; response bodies identical |
| Forms in the web app, honeypot, status page | Playwright: dispute end to end to the admin console |
| Kill switches for each form | Flag off → 503 with message; reads unaffected |

## M6 — SEO shell

| Task | Acceptance |
|---|---|
| Askama template generated from built `index.html`; shell route with bootstrap JSON | Snapshot per state; `</script>` escaping test |
| `robots_for` and indexing policy | Table test equals [seo-prerender.md](seo-prerender.md) |
| `robots.txt`, sitemap index and chunks | Only indexable pages listed |
| Structured data (WebSite, BreadcrumbList, MusicGroup identity) | Validates; no rating types present |

## M7 — Beta hardening

| Task | Acceptance |
|---|---|
| k6 load test: band pages 200 RPS, search 30 RPS mixed | p95 < 300 ms band pages; no 5xx; pool not exhausted |
| Lighthouse CI budgets | JS ≤ 150 kB gzip on the band page; LCP ≤ 2.5 s |
| Closed beta behind basic auth in Caddy, `noindex` site-wide | Testers can use all flows |
| Wording review of every static string against [pages.md](pages.md) | Sign-off recorded |

## Test strategy

| Level | Scope | Tool |
|---|---|---|
| Unit | Ranking formula, robots policy, challenge maths, cursor signing, slug | `cargo nextest`, Vitest |
| Integration | Each endpoint against real Postgres with fixtures for every band state; role isolation | testcontainers |
| Leak tests | Draft/in-review data never in any public response; no person nodes; hidden entities absent | integration, property tests |
| End to end | Visitor journeys and form flows across public site and admin console | Playwright on the dev stack |
| Load | Band and search mix | k6 |
| Accessibility / performance | All routes | axe, Lighthouse CI |

## Exit criteria (from the roadmap)

Closed beta behind basic auth; a dispute reaches the admin queue; Lighthouse accessibility ≥ 95; wording rules enforced.

## Risks

| Risk | Mitigation |
|---|---|
| Public views drift from what the API needs | Views are specified with 01 in M1 before endpoint work; leak tests guard them |
| Proof-of-work too slow on phones or too weak | Measure in M5; difficulty is config; verifier is swappable |
| Graph unreadable for well-connected labels | Caps, table-first, depth-2 only through rated neighbours |
| Crawlers not rendering body content | Shell gives metadata; prerender step is the planned follow-up |
| Wording drifts from the contract | Single TOML source, CI check, visual snapshots per tier |
