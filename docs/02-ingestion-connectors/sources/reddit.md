# Reddit

Discussion threads where someone points at a band, label or festival. Low reliability, sometimes useful for finding the primary source a commenter links to. **Leads only: nothing from Reddit is stored as evidence, quoted, or scored.**

## Status

Lowest priority connector, Phase 7, ships **disabled**, and may never be enabled. Access for new non-commercial clients appears to need prior approval, and the sources checked disagree on whether a self-serve free tier still exists (*unverified*). The Data API terms also restrict retention of content and its use with machine-learning systems (*unverified* exact wording), which is the reason for the design below.

## Design: ephemeral, link-harvesting only

```mermaid
flowchart LR
  q["Search query<br/>band alias + lexicon term"] --> api["Reddit API"]
  api --> m["In memory only:<br/>submission title, permalink, outbound URLs"]
  m --> f{"outbound URL on an enabled<br/>or reviewable domain?"}
  f -->|yes| t["tip row: url = outbound URL,<br/>note = lead:reddit + permalink"]
  f -->|"no, but thread matches"| t2["tip row: url = permalink"]
  m --> x["response discarded"]
```

| Property | Value |
|---|---|
| `snapshot_policy` | `Ephemeral`: no snapshot, no `source_doc`, no chunks, no text sent to any model |
| What is kept | A `tip` row per lead: the outbound URL (or the thread permalink), the entity it seems to concern, `status = new`. No usernames, no comment text, no post body. |
| What happens next | A reviewer triages the tip. If the outbound link is a real source, it is fetched by `generic_html` under that site's robots.txt and becomes a normal document. Reddit itself is never cited. |

Since nothing is retained, deletion requests and retention clauses have nothing to act on, and no Reddit content reaches any model: not the run-time chain, not the offline teacher, and not the training data.

## Access

| Item | Value |
|---|---|
| Basis | `api_terms` |
| Auth | OAuth2 client-credentials ("script"/application-only) with a registered app; token from `https://www.reddit.com/api/v1/access_token`; calls to `https://oauth.reddit.com` |
| Endpoints | `/search?q=<q>&sort=new&limit=100&type=link`, `/r/<sub>/search?q=<q>&restrict_sr=1&sort=new&limit=100` for a short list of subreddits in config |
| Documented limit | About 100 queries per minute with OAuth, averaged over 10 minutes; unauthenticated calls rejected (*unverified*) |
| Our limit | 30/min, 1 concurrent, ≤ 1,000 queries/day; honours `X-Ratelimit-Remaining` / `-Reset` |
| User-Agent | Reddit asks for the form `<platform>:<app id>:<version> (by /u/<account>)`; the transport sends our standard string extended to satisfy that (*unverified* current requirement) |

## Queries

Weekly, for entities with tier ≥ 2 and for bands with pending public analysis requests: `"<band name>" (nazi OR nsbm OR fascist OR "sketchy")`, names quoted, same length rule as the news connector. Topic queries without a band name are not run.

## Abuse considerations

Reddit threads can be seeded to smear a band. Because a lead is only a URL in the triage queue, brigading produces reviewer workload, not ratings. Tips from this connector are capped at 20 per entity per week and de-duplicated by URL.

## Failure modes

| Failure | Handling |
|---|---|
| 401/403 (access not approved or revoked) | Connector disables itself and alerts; nothing else depends on it |
| 429 | Block signal |
| Terms change | Turn off by config; no stored data to purge |

## Fixtures

Two synthetic search responses.

## Verify before enabling

- [ ] Whether access is available to this project at all, and under which terms.
- [ ] That harvesting outbound links without retaining content is permitted.
- [ ] User-Agent format and rate limits.
