# Sources

One doc per connector. *Unverified* marks a fact that could not be confirmed against the source's own current documentation while writing; each doc lists what to check before the connector is enabled. **A connector is not enabled in production until its "verify before enabling" list is ticked off and the date is written in its doc.**

## Access and terms matrix

| Source | Doc | Access basis | Our limit | Licence / terms in short | Stored as | Role | Phase |
|---|---|---|---|---|---|---|---|
| MusicBrainz | [musicbrainz.md](musicbrainz.md) | `dump_licence`, `api_terms` | dumps monthly; API 1 req / 1.1 s | Core data CC0; tags, genres and ratings CC BY-NC-SA (*unverified*) | Graph records | Spine | 1 |
| Wikidata | [wikidata.md](wikidata.md) | `api_terms` | SPARQL 1 query / 5 s; entity API 1 req/s | CC0 | Graph records, ID links | Cross-ID resolution | 1 |
| Discogs | [discogs.md](discogs.md) | `dump_licence`, `api_terms` | dumps monthly; API 50 req/min | Dumps CC0; API has a CC0 / Restricted split | Graph records | Labels, credits, splits | 1 |
| Wikipedia | [wikipedia.md](wikipedia.md) | `api_terms` | 1 req/s across all languages, ≤ 2 concurrent | CC BY-SA 4.0, attribution | Text | Prose on controversies | 2 |
| Metal Archives | [metal-archives.md](metal-archives.md) | `robots` | 1 req / 5–10 s, 5,000/day to start | No API; site rules to be read (*unverified*) | Graph records + text | Lineups, themes, labels, splits | 2 |
| News | [news.md](news.md) | `api_terms` (GDELT), `robots` (publishers) | GDELT 1 req / 10 s; publishers 1 req / 5 s per domain | Publisher copyright; short quotes + link | Text | Investigative articles | 2 |
| Watchdog research | [watchdog.md](watchdog.md) | `robots`, `manual_upload` | 1 req / 10 s per domain | Publisher copyright; short quotes + link | Text | Highest-value secondary research | 2 |
| Last.fm | [lastfm.md](lastfm.md) | `api_terms` | 1 req/s | Non-commercial only; storage limits (*unverified*) | Text (tag list) | Weak crowd signal | 7 |
| Bandcamp | [bandcamp.md](bandcamp.md) | `robots` | 1 req / 10 s | No API; terms to be read (*unverified*) | Graph records + text | Label rosters, tags, release text | 7 |
| Bluesky | [bluesky.md](bluesky.md) | `api_terms` | 1 req/s | Open protocol; posts are personal data | Text | Statements by bands and members | 7 |
| Reddit | [reddit.md](reddit.md) | `api_terms` | 30 req/min | Data API terms; approval may be required (*unverified*) | **Nothing kept**; leads only | Leads for reviewers | 7 |

## Excluded

| Source | Why | What we do instead |
|---|---|---|
| X (Twitter) | API pricing; terms forbid scraping | A user or reviewer may submit a post URL as a tip. A reviewer who has saved the post can add it by manual upload. No automated access. |
| Instagram, Facebook | Terms forbid automated collection; no suitable API | Same as X |
| RateYourMusic | robots.txt and terms forbid it | Genre and tag needs are covered by MusicBrainz, Discogs and Last.fm |
| Spotify, Apple Music, YouTube | Not evidence sources; terms restrict data use | Not planned |
| Any source behind a login or paywall | We do not authenticate as a user or bypass paywalls | Manual upload by a reviewer with legitimate access, where the licence allows keeping a private copy |

The fetch layer has a compiled-in deny-list of registrable domains for the excluded sources. A URL on one of them is refused at the gate whatever its robots.txt says, so a tip URL cannot trigger a fetch by accident.

## Reputation and independence seeds

`deploy/seed/source_domains.toml` sets, per domain, `reputation`, `weight`, `independence_group`, `min_delay_ms` and strictness. Starting values:

| Domain class | `reputation` | `weight` | `independence_group` |
|---|---|---|---|
| A band's own site, Bandcamp page, Bluesky account | `primary` | 0.9 | the entity (one group per band) |
| musicbrainz.org, discogs.com, wikidata.org, metal-archives.com | `reference` | 0.6 | own domain |
| `*.wikipedia.org` | `reference` | 0.6 | `wikipedia` (all languages count once) |
| Established news publishers | `journalism` | 0.8 | publisher group (syndicated copies count once) |
| Curated watchdog sites | `research` | 0.7 | own domain, or a shared group for sites that republish each other |
| last.fm tags, forums, reddit | `crowd` | 0.1 | own domain |
| Anything else | `unknown` | 0.3 | own domain |

The values are used by `04` and tuned there; this section only ships the seed file and keeps it reviewed.

## Shared rules for per-source docs

- Field mappings name the target as `table.column`.
- "External ID source key" is the value of `entity_external_id.source`.
- Quotas given as "ours" are what the limiter is configured to; they are always at or below the documented limit.
- Text taken from a source is stored privately as evidence. What is shown publicly is a short verbatim quote with a link, plus a snapshot only where the licence allows (see `../snapshot-storage.md`).
