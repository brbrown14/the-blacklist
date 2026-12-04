# SEO and prerendering

## Decision

**SPA first, with a server-rendered HTML shell for band pages produced by `bb-api`.** No Node process at runtime, no full prerender in v1. Recorded as ADR W-03 in [decisions.md](decisions.md).

The source plan chose TanStack Router and named two prerender options (React Router v7 framework mode, or a static prerender step) while allowing a start as an SPA. The options compared:

| Option | For | Against | Verdict |
|---|---|---|---|
| React Router v7 framework mode (SSR) | Full HTML for crawlers and no-JS users | Replaces TanStack Router; needs a Node server container (RAM and one more service on a 32 GB host); two rendering paths to test | Rejected |
| Static prerender step (render every band page to HTML at build or publish time) | No runtime Node; full HTML | ~200k pages that change on publish, re-score and dispute events; needs a Node render worker and an invalidation pipeline; stale-page risk on a site where a stale rating is a legal problem | Deferred |
| SPA only | Simplest | Empty HTML: no title, description, canonical or robots directive per band without JavaScript; link previews are blank | Insufficient |
| **SPA + HTML shell from `bb-api`** | Correct per-page `<head>` (title, description, canonical, robots), bootstrap data for a fast first paint, one rendering path, always as fresh as the 60 s cache | Body content still needs JavaScript; crawlers that do not run JS see metadata and a `<noscript>` summary only | **Chosen** |

Major search crawlers execute JavaScript. Those that do not still get accurate metadata and the fallback text. If indexing results after launch show that body content is not picked up, the static prerender step is the next move and nothing here blocks it.

## The HTML shell

`GET /band/{id}/{slug}` is proxied to `bb-api`, which fills a template built from the Vite `index.html` (the template is generated at image build time, so asset hashes match).

```html
<title>{name} ({country}, {years}) — evidence record | The Blacklist</title>
<meta name="description" content="Evidence record for {name}, {disambiguation}. {neutral_description}">
<link rel="canonical" href="https://{host}/band/{id}/{slug}">
<meta name="robots" content="{robots}">
<meta property="og:title" content="{name} — evidence record">
<meta property="og:description" content="{neutral_description}">
<meta property="og:type" content="website">
<script type="application/json" id="bb-bootstrap">{…/bands/{id} payload…}</script>
<noscript>{name}. {tier meaning line}. {coverage note short}. This page needs JavaScript to show the evidence.</noscript>
```

Rules:

- **The tier is not in `<title>` or in Open Graph text.** A search result or link preview shows a headline without the evidence, the disambiguation or the disclaimers. The title is neutral; the rating is read on the page, in context.
- `neutral_description` by state: published and indexable → "Sourced evidence and rating, with {n} cited documents."; otherwise → "No published rating."
- The bootstrap JSON is escaped for embedding (`<`, `>`, `&`, U+2028/2029 as `\u` escapes).
- No Open Graph image per band. One static site image.
- 308 to the canonical slug; 308 from merged entities; 404 with `noindex` for unknown or hidden.

## Indexing policy

| Page | `robots` | In sitemap | Reason |
|---|---|---|---|
| Home, methodology, about, privacy, corrections | `index, follow` | yes | — |
| Band, published **and human-reviewed** (T1, T3, T4, reviewed T2) | `index, follow` | yes | A person has checked it |
| Band, published T2 **not reviewed** | `noindex, follow` | no | Automated association findings should not be what a search engine shows for a band's name |
| Band, published T0 | `noindex, follow` | no | "No evidence found" pages for ~200k bands are thin content and invite the "clean" misreading |
| Band, `none` or `pending` | `noindex, follow` | no | Nothing to say |
| Band with `under_dispute` | `noindex, follow` while the dispute is investigated | no | Do not amplify a contested rating |
| Search results, forms, dispute status | `noindex, nofollow` | no | — |
| Source records | `noindex, follow` | no | Contain third-party text excerpts |
| `/api/*` | disallowed in `robots.txt` and `X-Robots-Tag: noindex` | — | — |

The `robots` value is computed in one function, `seo::robots_for(state, tier, reviewed, under_dispute)`, with a table-driven test equal to this table.

When a page changes from indexable to `noindex` (withdrawal, dispute), it stays crawlable so that crawlers see the directive; it is not blocked in `robots.txt`.

## `robots.txt`

```
User-agent: *
Allow: /band/
Allow: /methodology
Disallow: /api/
Disallow: /search
Disallow: /dispute/
Disallow: /tip/
Disallow: /source/
Sitemap: https://{host}/sitemap.xml
```

AI-training crawlers: an explicit `Disallow: /` block for the commonly published AI crawler user agents. A model trained on the pages would reproduce ratings without evidence, dates or corrections. The list is maintained in `deploy/caddy/robots.txt`.

## Sitemap

- `GET /sitemap.xml` → sitemap index; `GET /sitemap-{n}.xml` → up to 10,000 URLs each.
- Contains static pages and indexable band pages only, with `lastmod` = `published_at`.
- Generated by `bb-api` from `public_assessment`, cached in process for 1 h. At launch this is a few hundred to a few thousand URLs.

## Structured data

Cautious by design:

| Type | Use |
|---|---|
| `WebSite` with `SearchAction` on the home page | yes |
| `Organization` on about | yes, once OD-5 settles the publisher |
| `BreadcrumbList` on band pages | yes |
| `MusicGroup` on band pages (name, `foundingLocation`, `sameAs` links to MusicBrainz/Wikidata) | yes; identity only |
| `ClaimReview`, `Review`, `Rating`, `AggregateRating` | **no**. They would turn a tier into a machine-readable verdict or star-like score shown in search results without context, and `ClaimReview` is meant for fact-checks of a specific public claim |
| `Person` | **no** (G-12) |

## Social previews

Generic: site name, neutral title, neutral description, static image. No tier, no quote. A shared link should make people open the page, where the evidence and disclaimers are.

## Canonical URLs

`https://{host}/band/{id}/{slug}` with the current slug. The slug is derived from `canonical_name` (ASCII transliteration, lower case, hyphens, max 60 characters, empty → `band`). The ID is authoritative; the slug is never looked up.

## Corrections and removal from search engines

When a rating is withdrawn or lowered after a dispute, the page becomes `noindex` or changes at once (cache ≤ 60 s). The runbook in `../08-ops-legal-trust/runbooks.md` covers requesting removal of cached copies from the main search engines' removal tools.

## Measures and tests

| Check | Tool |
|---|---|
| `robots_for` table test | unit |
| Shell output for each state: title, canonical, robots, escaped bootstrap | integration snapshot (`insta`) |
| Bootstrap JSON escaping against a fixture with `</script>` in a quote | integration |
| Sitemap contains only indexable pages | integration |
| Rendered-page check with a headless browser: body content present after JS | Playwright |
| After launch: search console coverage of reviewed band pages | manual, monthly |
