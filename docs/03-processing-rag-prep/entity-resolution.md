# Entity resolution

Decides when two `entity` rows are the same real-world band, person, label, festival, release or organisation.

**The guiding rule: a wrong merge is far worse than a missed one.** A missed merge leaves two pages for one band and splits its evidence, which a reviewer can fix. A wrong merge attaches one band's evidence to a different band with the same name, which is the top false-positive risk in the whole system (R-03). So automatic merging needs strong, independent agreement, and everything in between goes to a person.

## Stages

```mermaid
flowchart TB
  n["New or changed entity"] --> s0["Stage 0<br/>Upsert by own external ID<br/>(done by the connector)"]
  s0 --> s1["Stage 1<br/>Deterministic linking by<br/>asserted external IDs"]
  s1 --> g1{"guards pass?"}
  g1 -->|yes| m["Merge"]
  g1 -->|no| q["merge_candidate<br/>flag id_conflict"]
  s1 --> s2["Stage 2<br/>Blocking: candidate generation"]
  s2 --> s3["Stage 3<br/>Features + score"]
  s3 --> t{"p"}
  t -->|"≥ 0.90 and strong evidence<br/>and no veto"| m
  t -->|"0.10 – 0.90"| q2["merge_candidate (pending)"]
  t -->|"&lt; 0.10"| x["No row; treated as distinct"]
```

## Stage 0 — identity within one source

Connectors upsert on `entity_external_id (source, external_id)`. A MusicBrainz artist is one row no matter how often it is fetched. MusicBrainz and Discogs publish their own merges (redirected IDs); the connector passes these as extra `(source, external_id)` rows for the surviving entity. This stage is section 02's; it is listed because everything else builds on it.

## Stage 1 — deterministic linking across sources

Sources assert each other's IDs:

| Asserting source | What it asserts | Notes |
|---|---|---|
| Wikidata | MusicBrainz artist/label IDs, Discogs artist/label IDs, Metal Archives band/artist/label IDs, Last.fm and Bandcamp IDs | The hub. Property numbers are confirmed in Phase 1 (*unverified* here: P434 MusicBrainz artist, P966 MusicBrainz label, P1953 Discogs artist, P1955 Discogs label, P1952 Metal Archives band, P1989 Metal Archives artist). |
| MusicBrainz | URL relationships to Discogs, Wikidata, Bandcamp, Last.fm, and "other databases" (includes Metal Archives; *unverified*, check the relationship whitelist) | Parsed from URLs with the pattern table in [mention-tagging.md](mention-tagging.md) |
| Discogs | Profile URLs (free text) | Low trust: used as a fuzzy feature, not as a deterministic link |
| Metal Archives | Links on the band page | Same: feature only |

Each assertion is stored as an `entity_external_id` row with `asserted_by` set to the asserting connector. Links are **transitive**: Wikidata item Q says "MB = M and Discogs = D", so the entities holding `(mb, M)` and `(discogs, D)` are the same as the entity holding `(wikidata, Q)`.

Procedure when entity A asserts `(source, X)` and that key already belongs to entity B ≠ A:

1. Check the guards below.
2. If all pass → merge A and B, actor `auto:id`.
3. If any fails → do not merge, do not move the key; insert `merge_candidate` with `features.id_conflict = true` and the failing guard. These are shown first in the review queue: an ID conflict means an upstream database is wrong, or two of ours are.

### Guards on deterministic merges

Crowd-edited assertions are sometimes wrong, and a wrong one typically links two same-named bands.

| Guard | Fails when |
|---|---|
| Kind | `kind` differs (band vs person vs label) |
| Country | Both known and different |
| Years | Both `begin_year` known and differing by more than 3 |
| Name | No pair of aliases across the two entities with trigram similarity ≥ 0.5 on the match form (catches IDs pasted onto the wrong item) |
| One-to-one | The merged entity would hold two different IDs from the **same** source that the source itself has not merged (for example two distinct MBIDs). Upstream duplicates exist, so this is a queue item, not an error. |
| Protected | Either entity has a published assessment of tier 1, 3 or 4, or any claim with `review_status = 'approved'`. Such merges are always human. |
| Assertion count | The link rests on a single assertion from a low-trust source (Discogs/Metal Archives free-text links) |

## Stage 2 — blocking (candidate generation)

For an entity that still lacks a counterpart in some major source, find up to 50 candidates of the **same kind** (`er.max_candidates`):

```sql
-- per alias of the new entity; pg_trgm.similarity_threshold = 0.55 set for the transaction
SELECT DISTINCT a.entity_id
FROM entity_alias a
JOIN entity e ON e.id = a.entity_id AND e.kind = $kind AND e.status = 'active'
WHERE a.alias_norm % $alias_norm          -- GIN trigram index
   OR a.alias_norm = ANY($translit_keys)  -- B-tree
LIMIT 50;
```

- `alias_norm` is the match form (NFKC, case-folded, unaccented).
- **Transliteration keys**: for non-Latin aliases, generated Latin forms (see [mention-tagging.md](mention-tagging.md), "Multi-script"). They widen blocking only; a transliteration match alone never scores as an exact name match.
- Pairs already in `merge_candidate` with status `distinct` or `merged` are removed, as are pairs that already share an entity.
- Names under 3 characters use exact match only.

Scope restrictions by kind:

| Kind | Blocking scope |
|---|---|
| band, label, festival, org | Global, as above |
| **person** | **Only among members of the same band** (two person rows with a `member_of` edge to the same resolved band). Persons are never fuzzy-matched globally: stage names repeat endlessly, and a wrong person merge moves an extremist-organisation membership onto a stranger. |
| release | Only among releases of the same resolved band (`released` / `appears_on` edges) |

## Stage 3 — features and score

Features are computed for each candidate pair from both entities' rows and their one-hop edges. Each contributes points to a log-odds-style sum `s`.

| Feature | Definition | Points |
|---|---|---|
| `name_exact` | Any primary/alias pair with equal match form | +1.5 |
| `name_close` | Else best Jaro-Winkler ≥ 0.92 on match form | +0.8 |
| `name_translit` | Match only through a transliteration key | +0.4 |
| `name_rarity` | Number of active entities of this kind sharing the matched `alias_norm`: 2 (just this pair) → +1.0; 3–4 → 0; ≥ 5 → −1.0 | |
| `name_common_word` | Matched alias is flagged `ambiguous` (dictionary word, ≤ 3 characters, numeric) | −0.5 |
| `country` | Same → +1.0; different → −3.0; either unknown → 0 | |
| `begin_year` | Both known: Δ ≤ 1 → +1.0; Δ ≤ 3 → +0.3; Δ > 5 → −2.0 | |
| `years_disjoint` | Both ranges known and not overlapping (one ended before the other began) | −3.0 |
| `shared_members` | Persons linked by `member_of` to both, matched by shared person ID or equal person match form: ≥ 2 → +4.0; 1 → +2.0 | |
| `members_disjoint` | Both have ≥ 3 known members and none in common | −2.5 |
| `shared_label` | ≥ 1 label in common by resolved ID → +1.0; +0.5 extra when that label has under 50 bands | |
| `shared_releases` | Releases matched by title match form and year ± 1: ≥ 2 → +4.0; 1 → +2.0 | |
| `releases_disjoint` | Both have ≥ 3 releases and none match | −3.0 |
| `cross_link` | One entity's free-text profile links to the other's page | +2.0 |
| `location_text` | Same city or region string in both (when sources give one) | +0.5 |

`p = 1 / (1 + exp(−(s − 4.75)))` is stored in `merge_candidate.score`; all feature values and points go in `merge_candidate.features`, together with `er_ruleset_version`.

### Thresholds

| Outcome | Condition |
|---|---|
| **Auto-merge** | `p ≥ 0.90` (s ≥ 7.0) **and** at least one strong feature (`shared_members ≥ 2`, `shared_releases ≥ 2`, or `cross_link`) **and** no negative feature fired **and** the "Protected" and "One-to-one" guards from Stage 1 pass |
| **Human queue** | `0.10 ≤ p < 0.90` (2.5 ≤ s < 7.0), or `p ≥ 0.90` with any auto-merge condition unmet |
| **Distinct** | `p < 0.10`. No row is stored; the pair may be re-evaluated when either entity gains edges. |

Worked examples:

| Pair | Features | s | Result |
|---|---|---|---|
| Same name, same country, same year, 3 shared members, 4 shared releases, rare name | 1.5 + 1.0 + 1.0 + 1.0 + 4.0 + 4.0 | 12.5 | auto-merge |
| Same name (shared by 6 bands), same country, years unknown, no member or release data on one side | 1.5 − 1.0 + 1.0 | 1.5 | distinct for now; re-evaluated when data arrives |
| Same name, different country, disjoint members | 1.5 − 3.0 − 2.5 | −4.0 | distinct |
| Same name, same country, begin years 2 apart, 1 shared member, no release data | 1.5 + 1.0 + 1.0 + 0.3 + 2.0 | 5.8 | human queue |
| Cyrillic vs Latin name, same country, 2 shared releases, 1 shared label | 0.4 + 1.0 + 1.0 + 4.0 + 1.0 | 7.4 | auto-merge (strong feature present, no negatives) |

Why hand-set weights and not a trained model: there is no labelled pair data in Phase 1, the rules must be explainable to a reviewer, and the cost asymmetry is known. The weights are tuned once against the 200-pair hand-checked sample required by the Phase 1 exit criterion (precision ≥ 99%), and the decisions accumulated in `merge_candidate` become training data if a learned matcher is ever wanted (ADR P-04). Each merge-queue decision is also exported as an entity pair into the click-built reference set (`../07-evaluation-gold-set/continuous-learning.md`), so ER precision is tracked from review clicks without a separate labelling session.

### Re-evaluation

`er.resolve` runs for an entity when it is created, when it gains an external ID, alias or edge, and for both neighbours when a merge changes shared-member or shared-release counts. Bulk imports enqueue one batch job per import (change C5) that walks the import's entities in ID order with a checkpoint.

## Merge execution

`bb_pipeline::er::merge(tx, a, b, actor, reason) -> MergeId`. One transaction, both entity rows locked `FOR UPDATE` in ascending ID order.

**Survivor choice** (deterministic): the entity with a published assessment; else more external IDs; else more edges; else the lower (older) ID.

| Step | Rows | Action | Recorded in `entity_merge_log.moved` |
|---|---|---|---|
| 1 | `entity_external_id` | `UPDATE … SET entity_id = survivor` | list of `(source, external_id)` |
| 2 | `entity_alias` | Re-point; where `(survivor, alias_norm)` already exists, delete the loser's row | re-pointed alias IDs; **full row** of each deleted duplicate |
| 3 | `edge` | Re-point `src_id` / `dst_id`; delete rows that become exact duplicates under the unique key or self-loops | edge IDs with old `src`/`dst`; full row of each deleted edge |
| 4 | `doc_entity` | Re-point; on PK conflict keep the stronger relation (`about` over `mentions`) | old rows |
| 5 | `chunk_mention` | Re-point `entity_id` (and `alias_id` where an alias was deduplicated); on PK conflict delete the loser's row | `(chunk_id, start_byte)` list with old entity and alias IDs; full rows deleted |
| 6 | `claim` | Re-point `subject_entity_id` and `related_entity_id` | claim IDs with which column changed |
| 7 | `assessment` | See below | assessment IDs with old `entity_id` / `status` |
| 8 | `merge_candidate` | Rows involving the merged entity: re-point to the survivor, drop pairs that collapse to (survivor, survivor), set this pair to `merged` | old rows |
| 9 | `crawl_state`, `dispute`, `tip`, `analysis_request` | Re-point (`crawl_state` on PK conflict keeps the earlier `next_due_at`) | old rows |
| 10 | `entity` (merged) | `status = 'merged'`, `merged_into = survivor` | previous column values |
| 11 | `entity` (survivor) | Fill NULL `country`, `begin_year`, `end_year`, `disambiguation` from the merged row; `in_scope = a.in_scope OR b.in_scope`; `search_demand` summed | previous column values |
| 12 | `entity_merge_log` | Insert `(survivor_id, merged_id, moved, actor, at)` | — |
| 13 | `audit_log`, `job` | Audit entry; enqueue `er.resolve` for the survivor's neighbours; enqueue `assessment.score` (and `analysis.run` if either side had chunks the other's runs never saw) | — |

No row is destroyed without its full content being in `moved`. `dedup_key` of re-pointed claims is **not** recomputed (it would break uniqueness history); it stays as issued, and the unique index still prevents re-extraction duplicates because new claims hash with the survivor ID. If a re-pointed claim collides logically with a survivor claim (same document, same quote, same type), both are kept and flagged `review_note = 'duplicate after merge'` for the reviewer.

### Assessments on merge

| Situation | Action |
|---|---|
| Neither has a published assessment | Draft/in-review assessments of the merged entity → `superseded`. Re-score the survivor. |
| Only the survivor has one | Keep it. Merged entity's drafts → `superseded`. Re-score; a changed tier follows the normal review rules. |
| Only the merged entity has one | (Survivor choice makes this entity the survivor, so this does not occur.) |
| Both have one | Human merges only (guard). The survivor's stays published; the other → `superseded`. Re-score with the union of claims. If the new tier is 1, 3 or 4 it goes to review while the existing one remains public. |

A merge never publishes anything by itself and never raises a public tier without review.

### Effect on downstream data

| Data | Effect |
|---|---|
| Chunks, embeddings | None. Chunks belong to documents, not entities. |
| Mentions | Re-pointed; "all chunks mentioning the survivor" now includes both sets at once. |
| Claims | Now count toward the survivor. Reviewer decisions are kept. |
| Public URLs | `/band/{merged_id}/…` resolves through `entity_resolved` and redirects (301) to the survivor (section 06). |
| Alias automaton | The merged entity's patterns map to the survivor after the next delta rebuild (≤ 5 min); until then the tagger resolves pattern → entity through `entity_resolved` at write time, so no stale IDs are written. |

## Undo

`bb_pipeline::er::undo_merge(tx, merge_id, actor, reason)`. Allowed while `undone_at IS NULL`.

1. Lock both entities.
2. Replay `moved` in reverse step order: restore `entity` columns, re-point every listed row back by primary key, re-insert every deleted duplicate from its stored full row.
3. Rows **created after the merge** are not in the log. They are assigned as follows:

| Row created after the merge | Assignment |
|---|---|
| `chunk_mention` | Follows its `alias_id`: the alias went back to one entity, so the mention goes with it. Mentions through an alias both entities had (the deduplicated ones) are deleted and re-tagged by `maint.mention_backfill` for the affected documents. |
| `doc_entity` | Recomputed from mentions for affected documents |
| `claim` | Subject set to the entity whose mention covers the claim's chunk. If both or neither do, the claim stays on the survivor with `review_status = 'pending'` and note `needs subject check after unmerge`. |
| `edge`, `entity_alias`, `entity_external_id` added by connectors | Follow the external ID of the source record they came from; otherwise stay on the survivor and are listed in the undo report |
| `assessment` created after the merge | → `superseded`. Assessments that the merge superseded are **not** resurrected automatically; both entities are re-scored. |

4. Set `undone_at`; set the pair's `merge_candidate` to `distinct` (so it is not proposed again); audit entry; enqueue `assessment.score` for both at priority 90.
5. If the survivor has a **published** assessment built on the merged claim set, it is set to `in_review` when its tier is 1, 3 or 4 (it disappears from the public site until re-scored and reviewed) and re-scored immediately otherwise. An undo means the public page may have shown another band's evidence; that is treated as an incident and recorded as such in the audit log.

The undo returns a report (rows restored, rows reassigned, rows needing manual attention) that the admin console shows.

## Split

For an entity that was never two rows of ours but is really two things: an upstream record that conflates two same-named bands, or a merge whose log is older than later changes can be untangled from.

`bb_pipeline::er::split(tx, entity_id, assignment, actor, reason)` where `assignment` lists which aliases, external IDs, edges and `doc_entity (about)` rows go to the new entity.

1. Create entity B with a new ID, same `kind`, and the reviewer-supplied `disambiguation`, `country`, years.
2. Move the listed rows. Mentions follow their alias; mentions through an alias that stays shared are re-resolved by the ambiguity rules in [mention-tagging.md](mention-tagging.md) for the affected documents.
3. Claims: each claim on the original is listed for the reviewer with its quote and source; the reviewer assigns each to A, B or "reject". Until assigned, claims stay on A with `review_status = 'pending'`.
4. All assessments of the original → `superseded`; any published T1/T3/T4 → `in_review`. Both entities are re-scored after claim assignment.
5. Log with `op = 'split'` (change C4), `moved` holding every re-pointed row; a split is undone by a merge of B into A.
6. Insert `merge_candidate (A, B)` as `distinct`.

## Review queue ordering

`merge_candidate` rows with `status = 'pending'` are ordered by: `id_conflict` first; then pairs where either entity has claims or a T2+ assessment; then `score` descending; then `search_demand`. `deferred` hides a pair for 30 days.

## Audit sample

`bb-cli er audit-sample --n 200 --seed <n>` draws a stratified sample of auto-merged pairs (by score band and by merge actor `auto:id` / `auto:fuzzy`) and writes a review sheet. Precision on this sample is the Phase 1 exit number and is re-measured after any change to weights or thresholds (which bumps `er_ruleset_version`).

## Tests

| Test | Checks |
|---|---|
| Guard table | Each guard blocks a deterministic merge and produces an `id_conflict` candidate |
| Scoring fixtures | The worked examples above, plus 40 real-world collision cases (same-named bands from different countries) that must **not** auto-merge |
| Merge → undo round trip | Property test on generated graphs: after `merge` then `undo_merge`, every table is row-for-row identical to the state before (excluding the log and audit rows) |
| Undo with later activity | New mentions, claims and edges after the merge are assigned as specified |
| Concurrency | Two workers resolving overlapping pairs never deadlock and never merge into an already-merged entity |
| Person scope | Two same-named persons in different bands are never candidates |
| Transitive links | Wikidata item linking MB and Discogs IDs joins three rows into one |
