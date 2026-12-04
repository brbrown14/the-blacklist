# Front-end architecture

One project, `web/`, with two entry points: the public site and the admin console (05). They share the design system and tooling and are built into separate bundles, so no admin code is ever served on the public hostname.

## Stack

React 19, TypeScript (strict), Vite, TanStack Router (file-based, type-safe routes), TanStack Query, Tailwind CSS 4, shadcn/ui (Radix primitives, copied into the repo), Cytoscape.js for the graph, `openapi-typescript` + `openapi-fetch` for the API client.

## Project layout

```
web/
  index.html                 public entry
  admin.html                 admin entry
  vite.config.ts             two inputs, manualChunks for cytoscape
  src/
    shared/
      api/public.d.ts        generated from /api/v1/openapi.json
      api/admin.d.ts         generated from /admin/api/v1/openapi.json
      api/client.ts          openapi-fetch instances, problem+json handling
      ui/                    shadcn components, TierBadge, Quote, SourceLine, Disambiguation
      wording/               tier labels and sentences (generated from pages.md table, see below)
      i18n/                  message catalogue, en only in v1
      lib/                   citation parsing, date-precision formatting, pow worker
    public/
      main.tsx  router.tsx
      routes/                __root, index, search, band.$id.$slug, source.$docId,
                             methodology, dispute.new, dispute.$ref, tip.new, about, privacy, corrections
      features/              band/, evidence/, graph/, forms/
    admin/
      main.tsx  router.tsx
      routes/                see ../05-review-moderation/console-ux.md
  tests/                     vitest unit, playwright e2e
```

```mermaid
flowchart TB
  subgraph build["vite build"]
    pe["index.html → dist/public"]
    ae["admin.html → dist/admin"]
  end
  subgraph caddy["bb-caddy image"]
    ph["public host: dist/public + proxy /api/v1, /band/*"]
    ah["admin host: dist/admin + proxy /admin/api/v1, /auth"]
  end
  pe --> ph
  ae --> ah
  shared["src/shared"] --> pe & ae
```

The admin console is its own route tree and its own bundle. Within each app, routes are lazy-loaded per page; Cytoscape (about 400 kB) is a separate chunk loaded only when the graph tab opens.

## Routes (public)

| Route | Page | Data |
|---|---|---|
| `/` | Home: search box, what the site is and is not, tier legend, coverage stats | `/meta` |
| `/search?q=` | Results | `/bands?q=` |
| `/band/$id/$slug` | Band profile | bootstrap JSON, then `/bands/{id}/evidence`, `/graph` |
| `/source/$docId` | Source record and cited excerpts | `/sources/{doc_id}` |
| `/methodology` | Methodology and FAQ | static + `/meta` |
| `/dispute/new?band=` | Dispute form | band summary |
| `/dispute/$ref` | Dispute status | `/disputes/{public_ref}` |
| `/tip/new?band=` | Tip form | — |
| `/about`, `/privacy`, `/corrections` | Static policy pages | — |

Search params are typed and validated by the router (`q`, `country`, `cursor`; evidence filters on the band page).

## Data layer

- **Generated client.** `npm run gen:api` runs `openapi-typescript` against the OpenAPI JSON exported by `bb-cli openapi export` (no running server needed). CI fails if the generated files differ from the committed ones. No hand-written response types.
- **TanStack Query** owns server state. Defaults: `staleTime` 60 s (matches the API cache), `gcTime` 5 min, `retry` 1 for GET and 0 for POST, no refetch on window focus for band data.
- **Query keys**: `['band', id]`, `['evidence', id, filters]` (infinite query on the cursor), `['graph', id, depth]`, `['search', q, country]`, `['meta']`.
- **Bootstrap.** The band HTML shell embeds `<script type="application/json" id="bb-bootstrap">` with the `/bands/{id}` payload. `main.tsx` seeds the query cache from it before render, so the first paint needs no API call.
- **Errors.** One `ProblemError` class from problem+json. 404 → not-found page; 429 → inline "too many requests, retry in N s" using `Retry-After`; 503 → retry banner.
- **Client state** is minimal (open tab, filters) and lives in the URL where it should be shareable. No global store library.

## Key components

```mermaid
flowchart TB
  bp["BandPage"] --> hd["BandHeader<br/>name, Disambiguation, external links"]
  bp --> tb["TierBadge + ConfidenceBand + ReviewedMark + DisputeNotice"]
  bp --> sm["Summary<br/>citation markers → links"]
  bp --> bs["Basis list (why this tier)"]
  bp --> tabs["Tabs"]
  tabs --> ev["EvidenceTimeline<br/>ClaimCard × n, filters, infinite scroll"]
  tabs --> gr["AssociationGraph (lazy)<br/>+ accessible table view"]
  tabs --> cv["Coverage<br/>sources checked, freshness, not checked"]
  tabs --> th["TierHistory<br/>periods + change cause; table view"]
  bp --> act["Actions: Dispute this · Send a tip · Request analysis"]
  ev --> cc["ClaimCard<br/>Quote, translation, SourceLine, EffectiveDate, role"]
```

- `TierBadge` takes a tier number and reads label, colour token and icon from `shared/wording`. Tier is never conveyed by colour alone: label text and a distinct icon shape are always present.
- `Quote` renders the original in a `<blockquote lang="…">` with the machine translation (S6, opus-mt) beneath, labelled as such; no translation is shown when the API returns null.
- `EffectiveDate` renders a date with its kind ("in 2009", "reported in 2015", "found 2027") and precision, from `shared/wording`.
- `TierHistory` (`/history`) draws tier periods as a horizontal strip with labelled badges and cause labels from `/meta.change_causes`; `method_change` entries are styled differently and show their note. Same data as a table for screen readers and narrow screens. The dormancy note is part of the summary text, not a separate component.
- `Disambiguation` (country, years, "N other bands share this name" with links) is rendered at the top of the band page and in every search row.
- `AssociationGraph`: Cytoscape with a concentric layout by hop, node shape by kind, edge style by kind, tier shown as a labelled ring. Hard limits from the API (60 / 150 nodes). Always paired with a table of the same edges, which is the accessible and the mobile default view. The graph is static (pan, zoom, select); selecting a node shows its edge facts and a link to its page if it is a band.
- Forms use `react-hook-form` with a schema derived from the OpenAPI types; the proof-of-work runs in a Web Worker started when the user focuses the form, so the token is ready by submit.

## Wording source of truth

Labels and sentences per tier are defined in [pages.md](pages.md). To keep one source, the table there is mirrored in `crates/bb-core/src/taxonomy/wording.toml`; `bb-core` reads it at build time, the API serves it in `/meta`, and a build script writes `web/src/shared/wording/generated.ts` from the same file. A CI check compares the TOML with the table in `pages.md`.

## Internationalisation

English only in v1, but i18n-ready:

- All UI strings go through a message catalogue (`@lingui/core` or `react-i18next`; pick in Phase 6 — *undecided*, default Lingui for compile-time extraction).
- No string concatenation for sentences; ICU plurals.
- Evidence is multilingual already: every quote carries `lang`, which sets the `lang` attribute and font fallback. Right-to-left quotes get `dir="auto"`.
- Dates use `Intl.DateTimeFormat` with the precision from the API (a `year`-precision date renders as "2004", never "1 Jan 2004").

## Accessibility

Target: WCAG 2.2 AA, Lighthouse accessibility ≥ 95 (roadmap exit criterion), checked with `axe` in Playwright on every page.

| Area | Rule |
|---|---|
| Structure | One `h1` per page, landmark regions, skip link |
| Keyboard | Everything reachable; visible focus; tabs and dialogs from Radix |
| Colour | Contrast ≥ 4.5:1; tier never by colour alone |
| Graph | Table alternative with the same information; graph marked `aria-hidden` with a described-by summary |
| Motion | Respects `prefers-reduced-motion`; no auto-playing animation |
| Forms | Labels, inline errors tied with `aria-describedby`, error summary on submit; proof-of-work progress announced politely |
| Language | `lang` on quotes; translations labelled |

## Security headers (public host)

```
Content-Security-Policy:
  default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:;
  font-src 'self'; connect-src 'self'; worker-src 'self'; manifest-src 'self';
  frame-ancestors 'none'; base-uri 'none'; form-action 'self'
Strict-Transport-Security: max-age=63072000; includeSubDomains
X-Content-Type-Options: nosniff
Referrer-Policy: strict-origin-when-cross-origin
Permissions-Policy: geolocation=(), camera=(), microphone=(), interest-cohort=()
Cross-Origin-Opener-Policy: same-origin
```

Consequences designed in:

- **No third-party requests at all**: no analytics script, no web fonts from a CDN, no embedded media, no band logos or photos. Fonts are self-hosted; usage numbers come from server-side metrics.
- No inline scripts or styles. The bootstrap block is `type="application/json"`, which CSP does not treat as script. Cytoscape draws on canvas and needs no inline styles.
- Outbound links to sources use `rel="noopener noreferrer nofollow"`.
- Quotes and all API text are rendered as text nodes. `dangerouslySetInnerHTML` is banned by an ESLint rule.

## Performance

| Budget | Target |
|---|---|
| JS for the band page (gzip), excluding the graph chunk | ≤ 150 kB |
| LCP on a mid-range phone, 4G | ≤ 2.5 s |
| CLS | ≤ 0.05 |
| Graph chunk | Loaded on demand only |

Checked by Lighthouse CI on the home, search and band pages.

## Testing

| Level | Tool | Scope |
|---|---|---|
| Unit | Vitest + Testing Library | Citation parsing, date precision, wording lookup, components |
| Contract | Generated types | Compile fails when the API shape changes |
| End to end | Playwright against the dev Compose stack with fixtures | Search → band → evidence → source; dispute submit → status page; tip; request analysis; 404, merged redirect, pending state |
| Accessibility | axe in Playwright | Every route |
| Visual | Playwright screenshots of tier badges and band header per tier | Wording and badge regressions |
