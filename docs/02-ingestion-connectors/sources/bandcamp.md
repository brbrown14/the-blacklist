# Bandcamp

Label rosters, release descriptions written by the band or label, and tags. Useful because small labels that do not appear in Discogs yet often sell here, and because release text is a primary source.

## Preconditions

Ships **disabled**. Bandcamp has no public API for this data. Before enabling, a person reads and records here:

1. robots.txt of `bandcamp.com` and of a sample of artist subdomains (each subdomain serves its own).
2. The Terms of Use, for any clause on automated access (*unverified*).

If automated access is forbidden, the connector stays off and Bandcamp pages reach the system only as reviewer-submitted URLs or manual uploads.

## Access

| Item | Value |
|---|---|
| Basis | `robots` |
| Domain row | `bandcamp.com`, **strict**; all `*.bandcamp.com` subdomains share one bucket (registrable domain). Custom domains pointing at Bandcamp are separate rows with the default 5 s delay. |
| Our limit | 1 request per 10 s, 1 concurrent, 4,000 requests/day cap |
| Headless | Never |
| Audio, images, embedded player endpoints | Never requested |

Which pages: only those of entities that already have a Bandcamp identifier asserted by MusicBrainz, Wikidata or Discogs. The connector does not search Bandcamp or crawl its tag or discover pages.

| Page | URL shape | Content |
|---|---|---|
| Artist or label home / music grid | `https://<sub>.bandcamp.com/music` | Release list |
| Release | `https://<sub>.bandcamp.com/album/<slug>` | Title, date, description ("about"), credits, tags, label link |
| Label roster | `https://<sub>.bandcamp.com/artists` | Artists on the label |

Release pages embed structured data as JSON-LD (`<script type="application/ld+json">`), which is parsed in preference to the markup (*unverified* that this is still present).

Per band: the music grid plus at most the 10 most recent releases; all releases for entities with tier ≥ 2.

## Field mapping

| Bandcamp | Target |
|---|---|
| Subdomain (or custom domain) | `entity_external_id` (`source = bandcamp`) |
| Release `name`, `datePublished` | `entity` (release) stub, `released` edge |
| Release description, credits | `TextBlock` `Prose`, `heading_path` = release title |
| Tags (`keywords`) | `TextBlock` `Tags` |
| Publisher / label link on a release | `edge` `released_on` to the label's Bandcamp entity, `via_release_id` |
| Label roster entries | `edge` `released_on` (band → label), `attrs.roster = current` |
| Supporter lists, comments, prices, fan accounts | Not parsed, not stored as records (present in the private snapshot only) |

Text here is `primary` reputation (the band's or label's own words) for `self_identification` and `statement` claims. Attribution matters: a label's blurb about a band is the label speaking, so blocks from a label-owned page carry `label = "label description"` and `04` sets `attributed_to` accordingly.

## Failure modes

| Failure | Handling |
|---|---|
| 403 / 429 / challenge | Strict breaker: 24 h on first signal |
| Subdomain gone or repointed to a different artist | Name on the page is compared with the entity's aliases; a mismatch marks the external ID stale and stops parsing |
| Markup or JSON-LD change | Drift error; canary |

## Fixtures

Three release pages (with description, with tags only, a split), one music grid, one label roster, one custom-domain page.

## Verify before enabling

- [ ] robots.txt (main domain and subdomains), recorded with date.
- [ ] Terms of Use on automated access, recorded with date.
- [ ] JSON-LD presence and shape.
