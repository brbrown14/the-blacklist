# Bluesky (AT Protocol)

Public statements by bands and members on accounts they control: self-identification, denials, disavowals. A primary source, and one of the few places a disavowal with a date can be found.

## Scope

Only accounts **linked to an entity** by an identifier from MusicBrainz, Wikidata, the band's own site or a reviewer. The connector does not search the network, follow graphs, or read replies and mentions by other people. Third-party chatter about a band is not collected here.

## Access

| Item | Value |
|---|---|
| Basis | `api_terms` |
| Host | Public AppView `https://public.api.bsky.app` (unauthenticated reads) (*unverified* that the endpoints below remain open without a session) |
| Endpoints | `com.atproto.identity.resolveHandle?handle=…` (handle → DID), `app.bsky.actor.getProfile?actor=<did>`, `app.bsky.feed.getAuthorFeed?actor=<did>&filter=posts_no_replies&limit=100&cursor=…` |
| Auth | None for these. If a session becomes necessary, an app password for a dedicated account (in secrets); no user data is written. |
| Documented limit | Per-IP limits in the low thousands of requests per 5 minutes (*unverified*) |
| Our limit | 1 req/s, 1 concurrent |
| Depth | First fetch: up to 500 most recent posts. Re-crawl: until the newest post already stored. |
| Interval | Per `../crawl-scheduler.md`, but at most 7 days for any entity with a published T1–T4 result (I-15). A new post that passes the S1 relevance gate triggers re-analysis at once (`new_evidence`, 04) |

Identity is the **DID**, not the handle; handles change. `entity_external_id` holds the DID (`source = bluesky`), and the handle at fetch time is kept in the sidecar.

## Document model

One `source_doc` per **post**, so a claim cites one post, not a whole feed.

| Field | Value |
|---|---|
| `url` / `url_canonical` | `https://bsky.app/profile/<did>/post/<rkey>` |
| Snapshot | The post record JSON as returned (text, facets, created time, embed metadata, labels), plus the author's DID and handle |
| `published_at` | Post `createdAt` |
| `domain` | `bsky.app`; `independence_group` = the entity (a band's posts are one voice however many there are) |
| Parse output | One `TextBlock` `kind = Post` with the post text, link targets from facets appended in brackets; quoted-post text included under a "Quoting:" label with its author; `doc_entity (relation = about)` to the account's entity |
| Profile | One further document for the profile description |

To keep volume sane, a post becomes a document only if it is ≥ 80 characters **or** hits the lexicon **or** contains a disavowal marker (lexicon category `disavowal_marker`). Other posts are seen and dropped. Images are never fetched; alt text, if present, is included.

Reposts are skipped. A repost of extremist content by a band account is a signal, but it is the other author's post; it is recorded as a `Field` block "Reposted: <uri> by <did>" on a per-account "reposts" document, without the reposted text.

## Privacy and deletion

Posts are personal data and can be deleted by their author.

| Rule | Detail |
|---|---|
| Accounts | Only those of in-scope bands and their members, where the link to the entity is asserted by a structured source or a reviewer |
| Persons | A member's personal account is fetched only if the account identifies itself with the band (profile mentions the band or links to it), checked at fetch time |
| Deleted posts | On re-crawl, a stored post that no longer resolves is marked `gone` in `crawl_state`. If **not cited**, its document and snapshot are deleted at once (not left for eviction). If **cited**, it stays pinned and the citing claim is flagged for reviewer attention: whether a deleted statement may still be shown is a legal and editorial call (`08`). |
| Labels / takedowns | Posts carrying network moderation labels that hide content are not stored |

## Failure modes

| Failure | Handling |
|---|---|
| 429 | Block signal |
| Handle no longer resolves or resolves to a different DID | DID is authoritative; a handle now pointing elsewhere is ignored |
| Account deleted or deactivated | All uncited documents removed; cited ones flagged as above |
| Impersonation account | Links come only from structured sources or reviewers; a tip with a Bluesky URL goes to triage, not straight to the connector |

## Fixtures

Synthetic feed pages (written for tests, not real accounts): plain posts, a post with facets and a quote, a repost, a deleted-post error, a profile.

## Verify before enabling

- [ ] Which read endpoints work unauthenticated today; current rate limits.
- [ ] Bluesky developer terms on storing and displaying post content.
- [ ] Wikidata property for Bluesky identifiers; MusicBrainz URL relation type for Bluesky.
- [ ] `08` decision on showing deleted statements.
