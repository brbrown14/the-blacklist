# Discogs

Labels, catalogues, credits and split releases. Label affiliation is one of the strongest association signals, and Discogs has the best label coverage for small underground pressings.

## Access

| Method | Use | Basis |
|---|---|---|
| **Monthly data dumps** (gzip XML: `artists`, `labels`, `masters`, `releases`) | Spine import | `dump_licence` (CC0) |
| **API** `https://api.discogs.com` | Gaps and on-demand lookups | `api_terms` |

### Dumps

| File | Filter | Produces |
|---|---|---|
| `releases` (largest; tens of GB uncompressed, *unverified* size) | `genres` contains "Rock" **and** `styles` intersects the metal style list in `deploy/seed/discogs_styles.toml` (Black Metal, Death Metal, Thrash, Doom Metal, Heavy Metal, Viking Metal, Grindcore and the other metal styles in the Discogs vocabulary, plus Oi, which is where RAC releases are usually filed), **or** any credited artist is already known to us by Discogs ID | `entity` (release), `released_on` edges with catalogue number in `attrs.catno`, `split_with` edges, artist and label ID sets for the next passes |
| `artists` | ID seen in the releases pass, or already known | `entity` (band or person), `aliases` from `namevariations` and `aliases`, `member_of` edges from `members` / `groups` |
| `labels` | ID seen in the releases pass | `entity` (label), aliases; parent and sub-label links (see "Label hierarchy") |
| `masters` | Not imported | — |

Order: `releases` → `artists` → `labels`. Streamed with `quick-xml` (pull parser, constant memory). One `source_doc` manifest row per file.

**Label hierarchy.** Parent/sub-label relations matter (a sub-label of a flagged label). The schema's `edge_kind` has no value for label → parent label. Until one is added (requested: `sublabel_of`), the relation is kept in the parsed-records object and not written.

Discogs does not type an artist as group or person. Rule: an artist with `members` is a `band`; one that appears in another artist's `members` is a `person`; otherwise `band` when it has releases under its own name, pending resolution against MusicBrainz.

### API

| Item | Value |
|---|---|
| Endpoints | `/artists/{id}`, `/artists/{id}/releases?per_page=100`, `/labels/{id}`, `/labels/{id}/releases?per_page=100`, `/releases/{id}`, `/database/search?type=artist&q=…` |
| Auth | Personal access token in the `Authorization: Discogs token=…` header (attached by the transport) |
| Documented limit | 60 requests/minute authenticated, 25 unauthenticated, per IP, moving 60-second window; `X-Discogs-Ratelimit-Remaining` header; 429 on excess |
| Our limit | 50/min (1 per 1.2 s), 1 concurrent; the limiter also reads the remaining-quota header and pauses when it reaches 5 |
| User-Agent | Required to be unique and descriptive; ours is |

## Field mapping

| Discogs | Target |
|---|---|
| artist / label / release `id` | `entity_external_id` (`source = discogs`), with a type prefix in the ID: `a123`, `l456`, `r789` (the three ID spaces overlap) |
| artist `name` (with the "(2)" numeric suffix stripped into `disambiguation`) | `canonical_name` if empty; else alias |
| `realname` | Alias kind `legal_name` for **persons that are members of an in-scope band only**; see privacy note |
| `namevariations`, `aliases` | `entity_alias` |
| `members[]` / `groups[]` (`active` flag) | `edge` `member_of`; no dates available → precision `unknown`; `attrs.active` |
| release `labels[]` (`id`, `catno`) | `edge` `released_on`, `via_release_id`, `attrs.catno` |
| release `artists[]` with two or more primary artists | `edge` `split_with` |
| release `extraartists[]` (credits) | `edge` `collab` with `attrs.role`, only between entities already in the graph |
| release `released` (partial date) | Edge `start_date` with precision |
| release `notes` | `TextBlock` (`kind = Prose`) only when the note hits the lexicon; otherwise not stored as text |
| artist `profile`, label `profile` | `TextBlock` (`kind = Prose`) from dumps; see licence |
| `urls[]` | `IdAssertion`s for Bandcamp, Metal Archives, Wikipedia; other URLs ignored |
| images, marketplace data, user lists, ratings, "have/want" counts | **Not fetched, not stored** |

The Discogs "(2)", "(3)" suffixes exist precisely because several artists share a name. The suffix is kept in `disambiguation` and shown to reviewers on merge candidates.

## Licence and terms

- **Dumps: CC0.** Everything in them may be stored and shown.
- **API:** the terms split content into *CC0 data* (release titles, notes, dates, formats, track lists, identifiers, credits, versions, links) and *Restricted Data* (everything else, under a limited, revocable licence, with conditions on display and a ban on use with advertising platforms).

Rules we apply:

1. Prefer the dump. Whatever is in the dump is used on the `dump_licence` basis.
2. From the API, store only fields that are in the CC0 list or that also appear in the dumps. Images and marketplace or user data are never requested.
3. API responses are snapshotted (private evidence copy). The public site shows facts and short quotes with a link to the Discogs page, not a copy of the API response.
4. *Unverified*: whether artist and label `profile` text counts as CC0 when read from the API (it is in the dumps, so the dump copy is used); whether the terms require an attribution line or logo wherever Discogs-derived data is displayed.

## Privacy note

`realname` is personal data. It is imported only for persons who are members of in-scope bands, used for matching (an article may name a member by legal name), and is **not displayed** unless a cited source itself uses it. See ADR G-12.

## Failure modes

| Failure | Handling |
|---|---|
| 429 | Block signal; honours `Retry-After` |
| Dump schema change | Fail fast on unknown required elements; unknown optional elements are ignored and counted |
| Artist merged or ID invalidated | API 404 → external ID marked stale in `crawl_state`; next dump decides |
| Style vocabulary changes | The metal style list is seed data, reviewed at each monthly import against the set of distinct styles seen |

## Fixtures and tests

500-record samples of each dump file (including a split 7", a label with sub-labels, an artist with "(2)", Cyrillic and Greek names). Five API responses per endpoint. Idempotence test as for MusicBrainz.

## Verify before enabling

- [ ] Dump location, naming, and compressed/uncompressed sizes.
- [ ] Current API Terms of Use text: CC0 list, Restricted Data conditions, attribution requirements.
- [ ] Exact style vocabulary for the scope filter.
- [ ] Authentication header format for personal tokens.
