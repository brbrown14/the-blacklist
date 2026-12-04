# Wikipedia (all languages)

Prose about bands, members, labels and festivals, including "Controversy" sections and the references behind them. Non-English editions often say more about a local scene than the English one.

## Access

| Item | Value |
|---|---|
| Basis | `api_terms` |
| Change check | Action API: `https://<lang>.wikipedia.org/w/api.php?action=query&prop=revisions|pageprops&rvprop=ids|timestamp&titles=<T1>|<T2>…&redirects=1&format=json&maxlag=5` (up to 50 titles) |
| Content | MediaWiki REST: `https://<lang>.wikipedia.org/w/rest.php/v1/page/<title>/html` (*unverified*: confirm this is the supported HTML endpoint now that the older REST service is being retired) |
| Fallback content | `action=parse&page=<title>&prop=text|sections&format=json` |
| Auth | None. A compliant User-Agent with contact details is mandatory. |
| Documented limits | Wikimedia introduced global rate limits in 2026, enforced per client across all sites, with tiers by identification; ≤ 3 concurrent requests recommended (*unverified* exact numbers; they were described as experimental) |
| Our limit | 1 req/s and 2 concurrent for the whole `wikimedia` group (all `*.wikipedia.org` and `wikidata.org` share one bucket, because the upstream limit is per client across sites) |

Titles come from Wikidata sitelinks, so the connector never searches Wikipedia by name. That avoids fetching the article of a different band with the same name.

## Languages

Fetched when a sitelink exists: `en`, `de`, `pl`, `ru`, `uk`, `fi`, `el`, `fr`, `pt`, `es`, `sv`, `no`, `it`, `cs`, `hu`, `nl`. For entities with a published tier ≥ 2, or within one hop of one, **every** language with a sitelink is fetched. The list is config (`[connectors.wikipedia].languages`).

## Plan for one entity

1. One Action API call per language batch to get the current revision ID of each title.
2. Compare with the revision ID stored in the last sidecar. Unchanged → no content request.
3. Changed or new → one REST HTML request per page.

Most re-crawls therefore cost one cheap request for up to 50 pages.

## Parsing

Input is Parsoid HTML, which has stable section structure.

| Element | Output |
|---|---|
| Lead and each section | One `TextBlock` (`kind = Prose`) per section, `heading_path` from the heading hierarchy ("History > Controversy") |
| Infobox | `TextBlock`s of `kind = Field` for genre, labels, members, past members, years active |
| References (`<ol class="references">`) | External URLs become follow-up `FetchRef`s for `generic_html` (basis `robots` on the target), at priority 60 when the reference is cited from a section whose heading or text hits the lexicon, otherwise not followed |
| Navboxes, categories, "See also", tables of discography, edit links, hidden metadata | Dropped. Category names are kept as one `Field` block ("Categories: …"), since some editions categorise NSBM or RAC bands explicitly |
| `lang` | From the wiki's language code |

Structured records: none except `doc_entity (relation = about)`. Wikipedia infobox data is not trusted for graph edges; the graph comes from MusicBrainz, Wikidata and Discogs.

Following references is how a large share of news evidence is found: the article that a Wikipedia controversy section cites is the primary source we want, and it is fetched under its own domain's robots rules.

## Document identity

| Field | Value |
|---|---|
| `source_doc.url` | `https://<lang>.wikipedia.org/wiki/<title>?oldid=<revid>` (permalink to the exact revision) |
| `url_canonical` | `https://<lang>.wikipedia.org/wiki/<title>` |
| `domain` | `wikipedia.org`; `independence_group = wikipedia` |
| External ID source key | none of its own; linked through `wikidata` sitelinks |

A claim quoting Wikipedia therefore cites a permanent revision URL as well as our snapshot.

## Licence

CC BY-SA 4.0. We quote short passages with attribution and a link to the revision, and the snapshot may be shown publicly with the licence notice. Translations of quotes are marked as ours.

Wikipedia is a tertiary source. For scoring it counts once across all languages (independence group) and is weighted as `reference`; a claim that exists only on Wikipedia with no followed reference cannot carry a T4 on its own under the two-independent-sources rule in `04`.

## Failure modes

| Failure | Handling |
|---|---|
| `maxlag` error | `Retry` after the advised wait; not a block signal |
| 429 | Block signal for the Wikimedia bucket |
| Page moved | `redirects=1` gives the new title; canonical URL updated, old kept as superseded |
| Page deleted | 404 path in the fetch layer; previous snapshot kept |
| Vandalised revision | Possible. Mitigations: the verification pass, the cited-reference follow-up, review for T1/T3/T4, and re-crawl replacing the latest version (the old revision remains only if a claim cited it, in which case the reviewer sees the permalink and can reject) |

## Fixtures and tests

HTML for six articles: English with a controversy section, German, Polish, Russian (Cyrillic), Greek, and a disambiguation page (must yield no text and `parse_status = skipped`). One Action API batch response.

## Verify before enabling

- [ ] Supported HTML endpoint and its stability.
- [ ] Current rate-limit tiers, and whether registering the client (bot password / OAuth) is advisable for our volume (~30k pages on first pass, a few thousand per week after).
- [ ] User-Agent policy wording, so our string complies.
