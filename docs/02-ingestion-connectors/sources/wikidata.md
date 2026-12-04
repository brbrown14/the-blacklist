# Wikidata

The cross-reference hub. Its main value is linking one band's identifiers across MusicBrainz, Discogs, Metal Archives, Last.fm, Bandcamp and Wikipedia, which feeds deterministic entity resolution.

## Access

| Method | Use | Basis |
|---|---|---|
| **SPARQL** (`https://query.wikidata.org/sparql`) | Weekly discovery query for the metal universe, paged | `api_terms` |
| **Entity API** (`https://www.wikidata.org/w/api.php?action=wbgetentities&ids=Q1|Q2…&format=json`, up to 50 IDs per call) | Details for discovered or on-demand entities | `api_terms` |
| Full JSON dump | **Not used.** Over 100 GB compressed for a subset reachable in a few thousand API calls. | — |

### Limits

| | Documented | Ours |
|---|---|---|
| SPARQL | 60 s per query; a per-client budget of processing time per minute; a small number of parallel queries per client (*unverified* exact figures) | 1 query / 5 s, 1 concurrent, each query paged to finish in under 30 s |
| Entity API | Wikimedia-wide rate limits introduced in 2026, tiered by identification; ≤ 3 concurrent requests recommended; compliant User-Agent required | 1 req/s, shares the Wikimedia bucket with Wikipedia (see [wikipedia.md](wikipedia.md)) |
| `maxlag` | Send `maxlag=5`; on a lag error wait as told | Implemented in the connector's request plan; a lag response is a `Retry`, not a block signal |

## Discovery query

Bands whose genre is heavy metal or any subclass, paged by item ID range to keep each query short:

```sparql
SELECT ?band WHERE {
  ?band wdt:P31/wdt:P279* wd:Q215380 ;          # instance of musical group (or subclass)
        wdt:P136/wdt:P279* wd:Q38848 .           # genre: heavy metal or sub-genre
}
```

A second query finds items that have a Metal Archives band ID (`P1952`) whatever their genre statement, since many metal bands on Wikidata lack a genre. A third finds record labels (`P31/P279* wd:Q18127`) with a MusicBrainz label ID that we already hold. Only the item IDs come from SPARQL; all properties come from the entity API, which is cheaper for the service and gives labels and sitelinks in one call.

## Field mapping

| Wikidata | Target |
|---|---|
| Q-ID | `entity_external_id` (`source = wikidata`) |
| `labels`, `aliases` in all languages | `entity_alias` with `lang`, `script` detected; the English (else any) label only sets `canonical_name` when MusicBrainz has none |
| `P434` MusicBrainz artist ID, `P966` MusicBrainz label ID | `IdAssertion` → `mb` |
| `P1953` Discogs artist ID, `P1955` Discogs label ID | `IdAssertion` → `discogs` |
| `P1952` Encyclopaedia Metallum band ID | `IdAssertion` → `ma` |
| `P3192` Last.fm ID | `IdAssertion` → `lastfm` |
| `P3283` Bandcamp ID | `IdAssertion` → `bandcamp` |
| Bluesky handle or DID property (*unverified* property number) | `IdAssertion` → `bluesky` |
| `sitelinks` (`dewiki`, `plwiki`, …) | Follow-up `FetchRef`s for the `wikipedia` connector: exact titles per language, so no langlinks call is needed |
| `P495` country of origin, `P571` inception, `P576` dissolved | `country`, `begin_year`, `end_year` (only if empty) |
| `P527` has part / `P463` member of (person ↔ band) | `edge` `member_of` |
| `P264` record label | `edge` `released_on` (no `via_release_id`) |
| `P463` member of, where the object is an organisation (not a band) | `edge` `member_of_org` (person → org); the org is stored as `entity.kind = org` |
| `P136` genre | Scope hint only |

Property numbers are from memory of long-stable properties; the connector's unit tests pin them against fixtures, and the "verify" list below re-checks each.

`member_of_org` from Wikidata is a structured fact with a reference. It still becomes evidence only through a claim extracted from a cited document; the edge alone contributes association features, never a tier above T2.

## Why ID assertions matter

Wikidata is where "MusicBrainz artist X = Discogs artist Y = Metal Archives band Z" is stated. Each assertion either attaches a new external ID to an entity or, when the ID already belongs to a different entity of ours, creates a `merge_candidate` with reason `id_assertion` (see [../connector-trait.md](../connector-trait.md)). Wikidata is user-edited and sometimes wrong, particularly for same-name bands, so an assertion is strong evidence for a merge, scored by `03`, and not an automatic merge.

## Licence

CC0. No attribution required; we still cite the item URL.

## Failure modes

| Failure | Handling |
|---|---|
| SPARQL timeout | Halve the ID range and retry; three failures on a minimal range → `Dead` and alert |
| 429 / rate-limit response | Block signal for the Wikimedia bucket; honours `Retry-After` |
| Property deleted or repurposed | Fixture test fails in CI when fixtures are refreshed (quarterly) |
| Item merged (redirect) | `wbgetentities` returns the target with a `redirects` note; both Q-IDs kept |

## Fixtures and tests

Ten entity JSON documents (bands with and without MusicBrainz IDs, a person in several bands, a label, an organisation, a redirect). One SPARQL result page.

## Verify before enabling

- [ ] Current WDQS limits and whether the query service endpoint or graph split affects these queries.
- [ ] Each property number above.
- [ ] Whether a Bluesky identifier property exists and its number.
- [ ] Current Wikimedia API rate-limit tiers and what identification gives the higher tier.
