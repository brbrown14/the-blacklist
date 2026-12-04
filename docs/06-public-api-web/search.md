# Search

Name search over bands, on Postgres only (`pg_trgm`, aliases). No semantic search in v1.

## Requirements

| Requirement | Target |
|---|---|
| Find a band by any known name, in any script | Aliases and transliterations from `entity_alias` |
| Tolerate typos and missing diacritics | Trigram similarity on normalised forms |
| Make same-name bands distinguishable | Disambiguation data in every result |
| Scope | `kind = 'band'`, `in_scope`, `status = 'active'` only |
| Latency | p95 < 80 ms in the database, < 150 ms end to end, at ~3M alias rows |
| No ranking by tier | A rating never pushes a band up or down the list |

## Normalisation

The query goes through the same function that produced `alias_norm` and `name_norm` (`bb_core::text::match_form`): NFKC, case fold, strip diacritics (the application-side equivalent of `unaccent`), collapse whitespace, strip punctuation except inside tokens. Query and index therefore always agree, and the database does not call `unaccent()` at query time.

Extra query-side steps:

- Leading article removed for matching when present in a small per-language list ("the", "die", "les" …), and the original kept as a second variant.
- Length after normalisation: 2–100 characters. One-character queries are refused with 422.

## Query plan

Two candidate sources, merged:

```sql
-- $1 = normalised query, $2 = limit, $3 = optional country
WITH cand AS (
  -- prefix matches: uses btree (alias_norm text_pattern_ops)
  SELECT a.entity_id, a.alias, a.alias_norm, 1.0::real AS sim, true AS is_prefix
  FROM entity_alias a
  WHERE a.alias_norm LIKE $1 || '%'
  LIMIT 500
  UNION ALL
  -- fuzzy matches: uses GIN (alias_norm gin_trgm_ops)
  SELECT a.entity_id, a.alias, a.alias_norm, similarity(a.alias_norm, $1) AS sim, false
  FROM entity_alias a
  WHERE a.alias_norm % $1
  LIMIT 500
),
best AS (
  SELECT DISTINCT ON (entity_id) entity_id, alias, alias_norm, sim, is_prefix
  FROM cand
  ORDER BY entity_id, (alias_norm = $1) DESC, is_prefix DESC, sim DESC
)
SELECT e.id, e.canonical_name, e.disambiguation, e.country, e.begin_year, e.end_year,
       b.alias AS matched_alias, <score> AS score
FROM best b
JOIN entity e ON e.id = b.entity_id
WHERE e.kind = 'band' AND e.in_scope AND e.status = 'active'
  AND ($3::char(2) IS NULL OR e.country = $3)
ORDER BY score DESC, e.canonical_name, e.id
LIMIT $2;
```

Session settings for the query: `pg_trgm.similarity_threshold = 0.35` (0.45 for queries of 2–3 characters, where only the prefix branch is run), `statement_timeout = 2s`.

Queries of 2–3 characters skip the fuzzy branch: trigram matching on very short strings returns noise and is slow.

## Ranking

```
score = 0.50 × sim
      + 0.20 × exact          -- alias_norm = query
      + 0.15 × is_prefix
      + 0.05 × primary_name   -- match is on the canonical name, not an alias
      + 0.10 × demand         -- min(1, ln(1 + search_demand) / ln(1 + 500))
```

- Demand has a small weight so that, among several bands with the same name, the one people look for most comes first, without burying the others.
- Tier is **not** an input.
- Ties: canonical name, then ID, so that paging is stable.

## Result content

Every item carries `disambiguation`, `country`, `begin_year`/`end_year`, `matched_alias` when the hit was not on the canonical name, and `same_name_count`. The UI shows these on every row. Name collisions are the main false-positive risk (R-03), so a result list must never look like "one band called X".

`analysis_state` and, if published, `tier` and `tier_label` are added by a second query over the result IDs against `public_assessment` (one indexed lookup for ≤ 50 IDs).

## Indexes used

| Index | From schema | Used by |
|---|---|---|
| GIN `entity_alias (alias_norm gin_trgm_ops)` | yes | fuzzy branch |
| btree `entity_alias (alias_norm)` | yes, but must be declared `text_pattern_ops` (or the column must use `COLLATE "C"`) for `LIKE 'x%'` to use it | prefix branch |
| `entity` primary key | yes | join |

The `text_pattern_ops` point is a request to 01 (see [decisions.md](decisions.md)).

## Paging and caching

Offset-based inside an opaque cursor (`{q_norm, offset}` signed), capped at 200 results. Results are cached in process for 30 s by `(q_norm, country, limit, offset)`. The front end debounces typing by 250 ms, cancels superseded requests, and does not search below 2 characters.

## Demand signal

`entity.search_demand` is a decayed counter. The API counts band-page views and analysis requests in memory per entity and flushes increments every 60 s; a nightly `maint` job multiplies all counters by 0.97. Search result impressions are not counted, only page views, so appearing in a list does not feed back into ranking. Bots are excluded by user-agent class and by the rate limiter's verdict.

## Abuse

Search is the cheapest way to load the database. Controls: 60 requests per minute per client (burst 20), query length cap, 2 s statement timeout, the 500-row candidate limits, and the 30 s cache. Details in [abuse-protection.md](abuse-protection.md).

## Tests

| Test | Expectation |
|---|---|
| Exact name, Latin | First result |
| Name without diacritics ("Motorhead" → "Motörhead") | Found |
| Cyrillic alias → band with Latin canonical name | Found, `matched_alias` set |
| One-letter typo in an 8+ character name | In top 5 |
| Three bands with the same name | All three returned with distinct disambiguation; order by demand |
| Hidden, merged, out-of-scope, non-band entities | Never returned |
| 2-character query | Prefix results only, under 50 ms |
| Latency on a 3M-alias fixture | p95 < 80 ms |

## Later

Semantic search over evidence ("bands with ties to label X") is in the backlog. It would attach `api` to the model network and use the embedding server; nothing here blocks it.
