# 06 — Public API and web front end (P6)

Public routes of `bb-api` (`/api/v1/*`) and the `web/` project.

## Responsibilities

- The public, read-mostly HTTP API and its OpenAPI document.
- The three public write paths: disputes, tips, analysis requests, with abuse protection.
- Name search.
- The React application: public site, plus the build set-up that the admin console (05) shares.
- The **wording contract**: the exact public language for each tier, the dormancy note, effective-date and tier-history labels, used by the web app and by 04's summary templates and validator.
- SEO behaviour: what is indexable, metadata, sitemap.

## Not in this section

- Admin routes and console screens (05).
- How assessments, claims and graph edges are produced (02–04).
- TLS, Caddy hardening, captcha provider choice beyond the default (08, OD-3).

## Inputs and outputs

| Reads (role `bb_api_public`) | Writes |
|---|---|
| `entity`, `entity_alias`, `entity_external_id` | `dispute`, `tip`, `analysis_request` |
| `public_assessment`, `public_claim` views | `job` (`analysis.run`, priority 80) |
| public edge and document views (see requests in [decisions.md](decisions.md)) | search-demand counters |
| snapshots (excerpts only) | — |

## Docs

| Doc | Content |
|---|---|
| [architecture.md](architecture.md) | Components, request path, caching, performance budget |
| [api-spec.md](api-spec.md) | Endpoints with examples |
| [search.md](search.md) | Name search design |
| [abuse-protection.md](abuse-protection.md) | Rate limits, proof-of-work challenge, validation |
| [frontend-architecture.md](frontend-architecture.md) | Project structure, data layer, CSP, accessibility |
| [pages.md](pages.md) | Per-page data and the wording contract |
| [seo-prerender.md](seo-prerender.md) | Indexing policy, metadata, sitemap |
| [tech-stack.md](tech-stack.md) | Tools |
| [decisions.md](decisions.md) | ADRs W-01 … |
| [implementation-plan.md](implementation-plan.md) | Milestones |
