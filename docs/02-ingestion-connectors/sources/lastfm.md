# Last.fm

User tags such as "nsbm" or "rac" on an artist. A weak crowd signal: it tells reviewers and the retrieval step where to look, and carries almost no weight as evidence.

## Access

| Item | Value |
|---|---|
| Basis | `api_terms` |
| Base | `https://ws.audioscrobbler.com/2.0/` |
| Methods | `artist.getTopTags` (by `mbid`, else by `artist` name with `autocorrect=0`), `artist.getInfo` only when no MBID match exists, to read the MBID Last.fm holds |
| Auth | API key as a query parameter (attached by the transport; redacted from stored URLs and logs) |
| Documented limit | No number is published. The docs warn against "several calls per second"; error 29 means rate limit exceeded. A figure of 5 req/s averaged over 5 minutes circulates in secondary sources (*unverified*). |
| Our limit | 1 req/s, 1 concurrent |
| Format | `format=json` |

One request per band. Lookups are by MBID wherever we have one, because name lookups on Last.fm merge every artist that shares a name into one page. **A name-only lookup result is marked `name_collision_risk` and is not used when more than one of our entities has that normalised name.**

## Field mapping

| Last.fm | Target |
|---|---|
| Artist URL slug | `entity_external_id` (`source = lastfm`) |
| `toptags.tag[]` (`name`, `count` 0–100 relative weight) | One `TextBlock` of `kind = Tags`: "Last.fm user tags for <name>: black metal (100), pagan metal (45), nsbm (12) …", top 30 tags |
| Listener and play counts, similar artists, bio | Not requested / not stored |

No entities or edges. The tag block is chunked like any text, so a lexicon hit ("nsbm", "rac", "nazi") raises retrieval priority for that band. A claim built from it has type `accusation_only`, source reputation `crowd` (weight 0.1), and cannot move a tier by itself under the rules in `04`.

The `nsbm` and `rac` tags are also written to `weak_label` as a weak crowd prior (I-09, G-16). That row is used only to pick chunks for the offline teacher and for provisional metrics, never as evidence or as a tier input.

## Terms

- The API terms permit **non-commercial** use only; commercial or research use needs prior contact.
- The terms restrict storing Last.fm data; secondary sources mention a cap on stored data volume (*unverified*). Our footprint is one short tag list per in-scope band, well under any plausible cap, but the clause must be read.
- An attribution/link-back requirement is reported (*unverified*). The public site links to the artist's Last.fm page wherever a tag is shown.

If the project's status changes (donations, sponsorship), this connector must be re-assessed or turned off.

## Failure modes

| Failure | Handling |
|---|---|
| Error 29 | Block signal |
| Error 6 (artist not found) | Recorded; re-tried at the normal interval ×4 |
| Tag spam or brigading (a campaign tags a band "nazi") | Expected. That is why the weight is 0.1 and why tag claims are leads. A sudden jump in a lexicon tag's count between two fetches is logged as `tag_spike` for reviewers. |

## Fixtures

Four `getTopTags` responses (with lexicon tags, without, not found, name-collision artist).

## Verify before enabling

- [ ] API Terms of Service: non-commercial clause, storage clause, attribution.
- [ ] Current rate-limit guidance.
