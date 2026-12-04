# Metal Archives (Encyclopaedia Metallum)

The most complete catalogue of metal bands: line-ups with dates, labels, discographies with splits, members' other bands, and a "lyrical themes" field that is a strong signal on its own.

It has no API and sits behind Cloudflare. This is the most fragile source and the one handled most conservatively. The system must work without it (risk R-04).

## Preconditions

The connector ships **disabled**. It is enabled only after a person has read, and recorded in this file with a date:

1. `https://www.metal-archives.com/robots.txt` — which paths are allowed for our token or for `*`, and any `Crawl-delay`.
2. The site's rules / terms pages — whether automated access is forbidden outright.

If either forbids what is described below, the connector stays off and Metal Archives is used only as an **identifier** (band IDs asserted by Wikidata `P1952` and MusicBrainz URL relations, shown as outbound links). No outreach to the site is planned (personal project), so there is no path to an exception.

*Unverified:* both documents, at the time of writing.

## Access

| Item | Value |
|---|---|
| Basis | `robots` |
| Domain row | `metal-archives.com`, **strict** (breaker opens on the first block signal) |
| Delay | Uniform random 5–10 s between requests (configured as `min_delay_ms = 5000`, jitter +0–100%), 1 concurrent |
| Daily cap | 5,000 requests to start; raised towards ~11,500 only after 30 days with no block signal |
| Hours | No restriction, but the cap spreads requests evenly over 24 h |
| Conditional requests | Sent; many pages do not return validators, so hash comparison is the fallback |
| Headless browser | **Never** |
| Challenge pages | Never answered. A Cloudflare interstitial (`cf-mitigated: challenge`, or HTTP 403/503 with the interstitial body) opens the breaker for 24 h. Three trips disable the domain until an operator re-enables it. |

## Pages

URL shapes are from observation of the public site and are *unverified* against its current markup; fixtures recorded in Phase 2 are the reference.

| Page | URL shape | Requests per band | Content |
|---|---|---|---|
| Band profile | `/bands/<name>/<id>` | 1 | Name, country, location, status, formed, years active, genre, **lyrical themes**, current label, line-up tabs (current, past, live) with roles, years and each member's other bands |
| Discography | `/band/discography/id/<id>/tab/all` (HTML fragment) | 1 | Releases with type (Full-length, Demo, **Split**, …) and year |
| Band comment ("read more") | `/band/read-more/id/<id>` (HTML fragment) | 1, only when the profile shows a truncated comment | Free-text history |
| Release | `/albums/<band>/<title>/<id>` | Only for splits and for releases of bands at priority ≥ 40 | Label, catalogue number, all bands on a split, line-up |
| Label | `/labels/<name>/<id>` + roster fragment | Per label, not per band | Label country, status, roster (current and past) |
| Listings (discovery) | Browse-by-genre and browse-by-letter JSON endpoints | A few thousand in total, re-run quarterly | Band IDs and names |
| Lyrics | per-song fragment | See policy below | |

About three requests per band on average, so the starting cap covers roughly 1,600 bands per day.

### Lyrics policy

Lyrics are copyrighted third-party text and fetching them multiplies the request count by the number of songs. They are fetched **only** for bands with a published or draft tier ≥ 2, or on a reviewer's request, capped at 30 songs per band, and used solely to locate short quotable passages. Elsewhere the "lyrical themes" field is the signal.

## Field mapping

| Metal Archives | Target |
|---|---|
| Band ID (numeric, from the URL) | `entity_external_id` (`source = ma`) |
| Band name | `entity_alias`; `canonical_name` only if no higher-ranked source has one |
| Country, formed-in year, years active (may list several ranges and earlier names: "1991–1994 (as X), 1994–present") | `country`, `begin_year`, `end_year`; earlier names as aliases of kind `former_name` |
| Status (Active, Split-up, On hold, Changed name, Unknown) | `TextBlock` `Field`; "Changed name" produces a follow-up ref to the successor band |
| Genre | `TextBlock` `Field`; sets `in_scope` |
| **Lyrical themes** | `TextBlock` `Field` with label "Lyrical themes" |
| Current label / last label | `edge` `released_on` (band → label, no release), label as stub with its MA label ID (`source = ma`, ID prefixed `l`) |
| Line-up rows (member, role, years; "See also: ex-Band A, Band B") | Person entity (MA artist ID, prefixed `p`), `edge` `member_of` with dates (precision `year`) and `attrs.role`, `attrs.lineup = current|past|live`; each "see also" band as a stub band with a `member_of` edge for that person |
| Discography rows of type Split | Follow-up ref to the release page |
| Release page for a split | `edge` `split_with` between every pair of bands on it, `via_release_id`; `released_on` with label |
| Band comment text | `TextBlock` `Prose` |
| Label roster | `released_on` edges (band → label) with `attrs.roster = current|past` |
| User reviews, forum, similar-artist votes | Not fetched |

Members' "see also" lists are the fastest way to find the shared-member neighbourhood of a flagged band, which is why the profile page alone is worth the request.

**Weak signals (G-16).** Two fields also feed the low-trust `weak_label` table, used only for teacher sampling, hard-negative discovery and provisional metrics (`../../07-evaluation-gold-set/continuous-learning.md`), never to set a tier: **lyrical themes** ("National Socialism", "Racism", "White pride" → positive prior; "Paganism", "War", "Satanism", "History" with no positive prior → hard-negative candidate), and **label rosters**, matched against the curated list of known NSBM/RAC labels (association prior).

## Licence and display

Content is contributed by users and the site's terms govern reuse (*unverified*). We store facts (names, dates, roles, label relations), which are not protected expression, plus short field values and comment excerpts as private evidence. Publicly we show the fact, a short quote where a claim cites it, and a link to the page. No public copy of the page.

## Failure modes

| Failure | Handling |
|---|---|
| Cloudflare challenge, 403, 429 | Breaker opens for 24 h on the first signal; alert; trip counter; disabled at 3 |
| Markup change | `ParseError::Drift`; drift canary on two stable band pages daily |
| Band ID deleted or merged | 404 → three strikes then retire; external ID kept but marked stale |
| Name in URL differs from current name | Canonical URL uses the ID only (`/bands/_/<id>`, *unverified* that this form resolves); otherwise the stored name form |
| Loss of access for good | Connector off. Graph continues from MusicBrainz + Discogs + Wikidata. Already-fetched snapshots remain valid evidence. Coverage note on band pages lists Metal Archives as "not checked". |

## Fixtures and tests

Recorded once, by hand, at one request per 10 s: eight band profiles (active, split-up, changed name, same-name pair, Cyrillic name, a band with 20+ past members, one with an explicit lyrical-themes field, one with none), their discography fragments, two split release pages, two label pages with rosters, one listing page, one interstitial page (for the breaker test).

Tests: parse snapshots; breaker opens on the interstitial fixture and no second request is made (mock server asserts request count); daily cap is honoured across a simulated day.

## Verify before enabling

- [ ] robots.txt read; result and date recorded here.
- [ ] Site rules / terms read; result and date recorded here.
- [ ] Every URL shape above confirmed.
- [ ] Whether the fragment endpoints are covered by a robots `Disallow`.
