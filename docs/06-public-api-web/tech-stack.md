# Tech stack — public API and web

Versions are pinned in Phase 0 (see `../00-system-architecture/tech-stack.md` for the † convention).

## API (Rust)

| Tool | Line | Used for | Why this one | Rejected |
|---|---|---|---|---|
| axum | 0.8 | Routers, extractors | Source plan | actix-web |
| tower-http | 0.6 | Trace, timeout, body limit, compression, request ID, set-header | Standard middleware | hand-written |
| tower_governor | † | Per-route GCRA rate limits with a custom key extractor | Source plan; in-process, no Redis | Redis-based limiter (extra service) |
| utoipa + utoipa-axum | 5 † | OpenAPI 3.1 from handler annotations | Types are the source of truth | Hand-written OpenAPI YAML |
| moka | † | In-process TTL cache | Async, bounded, simple invalidation | Custom Caddy build with a cache module; Redis |
| askama | † | HTML shell and sitemap templates | Compile-time templates, auto-escaping | String formatting |
| hmac, sha2 | current | Challenge MAC and verification, client hash | — | — |
| chacha20poly1305 | † | Encrypt `contact_enc` | Shared with 05 | pgcrypto |
| url | 2 | URL validation | — | regex |
| validator or garde | † | Field validation on request structs | Declarative | manual checks |
| sqlx | 0.8 | Through `bb-db` only | — | — |

## Web

| Package | Line | Used for | Why this one | Rejected |
|---|---|---|---|---|
| React | 19 | UI | Source plan | — |
| TypeScript | 5.x, `strict` | Types | — | — |
| Vite | current | Build, dev server, two entry points | — | Next.js (needs a Node server) |
| TanStack Router | 1 | Typed routes and search params | Source plan | React Router v7 framework mode (see W-03) |
| TanStack Query | 5 | Server state, infinite queries | Source plan | SWR, hand-rolled fetch state |
| Tailwind CSS | 4 | Styling | Source plan; compiles to a static CSS file, CSP-friendly | CSS-in-JS (needs inline styles) |
| shadcn/ui (Radix) | current | Accessible primitives, owned in-repo | Source plan | MUI (weight, inline styles) |
| Cytoscape.js | 3 | Association graph on canvas | Source plan | D3 force layout (more code), vis-network |
| openapi-typescript + openapi-fetch | current | Generated types and thin client | No runtime codegen, tiny | orval (heavier, generates hooks we do not need) |
| react-hook-form | 7 | Forms | Small, uncontrolled inputs | Formik |
| Lingui (default) | † | Message catalogue | Compile-time extraction; *choice open until Phase 6* | react-i18next |
| Vitest, Testing Library | current | Unit and component tests | — | Jest |
| Playwright + axe-core | current | End-to-end and accessibility | — | Cypress |
| Lighthouse CI | current | Performance and accessibility budgets | — | — |
| ESLint, Prettier | current | Lint, format; rule banning `dangerouslySetInnerHTML` | — | — |

## Not used, on purpose

| Thing | Reason |
|---|---|
| Third-party analytics, tag managers, CDNs, web fonts | CSP `default-src 'none'`; privacy; no data to third parties |
| Third-party captcha | Default is the self-hosted proof-of-work (OD-3) |
| Service worker / offline cache | Stale ratings must not be served from a device cache |
| Node at runtime | No SSR server on the host |
| Global state library | URL + Query cache are enough |
