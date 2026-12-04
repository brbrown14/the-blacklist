# MusicBrainz

Spine of the entity graph: canonical bands, persons, labels, releases, and the relationships between them.

## Access

| Method | Use | Basis |
|---|---|---|
| **JSON data dumps** | Bulk import, monthly | `dump_licence` |
| **Web service v2** (`/ws/2`, JSON) | Gaps: an entity requested on demand that is newer than the last dump | `api_terms` |

### Why JSON dumps and not a local mirror database

The source plan budgeted ~100 GB for a MusicBrainz mirror. A mirror (the PostgreSQL dump plus replication) is the right tool when you need arbitrary SQL over all of MusicBrainz or hourly freshness. We need neither: we need the metal subset of artists, their relationships, release groups, releases with labels, and labels. The JSON dumps hold one self-contained document per entity, with relationships, aliases, tags and URL links already embedded, and can be read in a single streaming pass.

| | JSON dumps (chosen) | Mirror database |
|---|---|---|
| Disk | Download ~30–40 GB compressed in `worker-tmp`, deleted after import (*unverified sizes*) | ~100 GB permanently, second schema in Postgres |
| RAM / CPU | One streaming pass per file | Competes with our own Postgres for `shared_buffers` |
| Freshness | As often as we import (monthly) | Hourly with replication packets |
| Moving parts | One job | Import tooling, replication cron, schema upgrades twice a year |

Revisit only if on-demand freshness through the API turns out to be too slow in practice (ADR I-03).

## Dump import

Published about twice a week (*unverified*: confirm cadence and the exact path under the MetaBrainz data server, and that each dump directory carries `SHA256SUMS`). We import on the first dump of each month through a `crawl_feed` row.

Files and passes (each a `.tar.xz` containing a JSON-lines file):

| Pass | File | Filter | Produces |
|---|---|---|---|
| 1 | `artist` | Scope rule below | `entity` (band, person), aliases, external IDs from URL relations, `member_of` edges, `collab` edges |
| 2 | `label` | Labels referenced by pass 4, plus labels with a metal genre tag | `entity` (label), aliases, IDs |
| 3 | `release-group` | Artist credit contains an in-scope artist | `entity` (release), `released` / `appears_on` edges |
| 4 | `release` | Release group kept in pass 3 | `released_on` edges (band → label, `via_release_id`), `split_with` edges when the artist credit has two or more distinct bands |
| 5 | `event` (*unverified* that the file carries performer relations) | Has an in-scope performer | `entity` (festival), `played_at` edges |

Passes 2 and 4 depend on each other; the job runs 1 → 3 → 4 → 2 → 5, collecting the label IDs seen in pass 4 into a temp table.

**Scope rule (pass 1).** An artist is `in_scope` when any tag or genre name, after normalisation, matches the metal genre list in `deploy/seed/metal_genres.toml` ("metal" as a word, "black metal", "death metal", "nsbm", "rac", "pagan metal", "grindcore", "metalcore", "nu metal" and so on). The list errs on the side of inclusion: a wrongly included band costs a few rows, a wrongly excluded one is invisible. Persons are imported when they have a `member of band` relation to an in-scope band. Every other band those persons belong to is imported as a neighbour (not in scope).

MusicBrainz has no relationship type for membership in a political organisation, so `member_of_org` edges do not come from here.

### Field mapping

| MusicBrainz | Target |
|---|---|
| `id` (MBID) | `entity_external_id` (`source = mb`) |
| `name`, `sort-name` | `entity.canonical_name`; sort name as alias kind `alias` |
| `aliases[]` (`name`, `locale`, `type`) | `entity_alias` (`lang` from locale; kind `legal_name` for type "Legal name", else `alias`) |
| `type` Group / Person / Orchestra… | `entity.kind` (`band` for Group, `person` for Person) |
| `country` / `area.iso-3166-1-codes` | `entity.country` |
| `life-span.begin`, `.end` | `begin_year`, `end_year` |
| `disambiguation` | `entity.disambiguation` |
| `relations[type = "member of band"]` with `begin`, `end`, `attributes` | `edge` `member_of` (person → band), dates with precision, `attrs.role` |
| `relations[type in ("collaboration", "supporting musician")]` | `edge` `collab` |
| `relations[target-type = url]` to Discogs, Wikidata, Bandcamp, Last.fm, Metal Archives ("other databases" link to metal-archives.com), Bluesky | `IdAssertion` → `entity_external_id` with `asserted_by = musicbrainz` |
| `tags[]`, `genres[]` (name, count) | Scope decision only; **not stored** as rows (licence, below). |
| release `label-info[].label.id` | `edge` `released_on` |
| release `artist-credit[]` with ≥ 2 group artists and a title or secondary type indicating a split | `edge` `split_with`, `via_release_id` |

## Web service (gaps)

| Item | Value |
|---|---|
| Base | `https://musicbrainz.org/ws/2/` |
| Endpoints used | `artist/<mbid>?inc=aliases+tags+genres+url-rels+artist-rels&fmt=json`, `label/<mbid>?inc=aliases+url-rels&fmt=json`, `release-group?artist=<mbid>&limit=100&fmt=json`, `release?artist=<mbid>&inc=labels+artist-credits&limit=100&fmt=json`, `artist?query=…` (search, for on-demand requests by name) |
| Auth | None for reads |
| Documented limit | 1 request per second per IP on average; a meaningful User-Agent is required; violations return 503 |
| Our limit | 1 request per 1.1 s, 1 concurrent |
| Conditional requests | Not relied on; an entity is re-fetched from the API only on demand, and otherwise refreshed by the next dump |

API responses are snapshotted like any document and parsed by the same mapping code as dump records (one parser, two entry points).

## Licence

- Core data (artists, labels, releases, relationships, aliases): **CC0**.
- Supplementary data (tags, genres as user votes, ratings, annotations): **CC BY-NC-SA 3.0** (*unverified*: confirm which of `tags` and `genres` fall in which class today).

Consequence: tags and genres are used at import time to decide scope and are not copied into our tables or shown. If the project ever takes money, this use must be re-checked. Annotations are not imported.

## Failure modes

| Failure | Handling |
|---|---|
| Dump layout or file names change | Import fails fast on the first record that does not deserialize; alert; previous import remains in force |
| MBID merged upstream (old MBID redirects) | API follows the redirect and reports the new ID; both IDs are kept on the entity. Dumps list only the surviving MBID; an entity whose only MBID vanished from two consecutive dumps is flagged for `er.resolve` |
| 503 from the API | Counts as a block signal; delay doubles |
| Checksum mismatch on a dump file | File deleted, job retried once, then `Dead` |

## Fixtures and tests

- A 2,000-line sample of each dump file (hand-picked to include non-Latin names, same-name bands, a band with 30+ members over time, a split release, a label with sub-labels).
- Five API responses of each endpoint.
- Test: import the sample twice → identical row counts (idempotence). Test: every `member_of` edge points person → band.

## Verify before enabling

- [ ] Dump URL, cadence, file list, checksum files.
- [ ] Whether `event` dumps carry performer relations; if not, festival bills come from Wikidata and Metal Archives only.
- [ ] Licence class of `tags` and `genres`.
- [ ] Compressed and uncompressed sizes, to size `worker-tmp` (150 GB budget).
