# Retrieval

Goal: for one entity *E*, find the ≤ 20 chunks most likely to hold evidence for or against extremist ties, without missing a relevant chunk that exists in the store, and record exactly what was searched.

## 1. Candidate universe

Retrieval is **bounded to chunks connected to E**. It never searches the whole corpus for "nazi" and then guesses which band a hit is about; that would be the name-collision failure in its purest form.

`U(E)` is the union of:

| Part | Definition |
|---|---|
| Mention chunks | `chunk_mention.entity_id = E` (after `entity_resolved`), `confidence ≥ 0.5` |
| Profile chunks | all chunks of documents with `doc_entity (E, relation = 'about')` |
| Neighbours | `seq ± 1` of every mention chunk in the same document (pronoun and "the band" continuations) |

Filtered by `source_doc.is_latest OR source_doc.pinned`, `source_domain.enabled`, and `chunk.embedding IS NOT NULL` for the dense ranker (chunks not yet embedded still take part in the other two).

If `|U| > 5,000` (a few very well-known bands), the universe is cut to the 5,000 chunks with the highest `(lexicon_hits, source_domain.weight, fetched_at)`; the cut is recorded in coverage.

## 2. Three rankers

Each ranker produces an ordered list over `U`.

### 2a. Mention / lexicon ranker

Order by `lexicon_hits DESC, mention_count DESC, source_domain.weight DESC`. Cheap, and it guarantees that a chunk naming the band next to a lexicon term is seen even when the other two rankers miss it. Only chunks with `lexicon_hits > 0` enter this list.

### 2b. Dense ranker

Concept queries, embedded once per `(lexicon_version, embed_model)` and cached in memory (they do not contain the band name, so they are shared by all runs):

| # | Concept query (English; bge-m3 is cross-lingual) |
|---|---|
| D1 | band members are neo-Nazis or belong to a far-right extremist organisation |
| D2 | National Socialist black metal, NSBM, Rock Against Communism, white power music |
| D3 | lyrics or album artwork with Nazi, fascist, antisemitic or racist content, swastika, SS symbols |
| D4 | concert cancelled or band banned because of far-right or racist accusations |
| D5 | band released music on a neo-Nazi label or played at a neo-Nazi festival |
| D6 | member convicted of a hate crime, racist violence or incitement |
| D7 | band denies being Nazi or racist; band distances itself from its far-right past; apology |
| D8 | interview statement about race, Jews, immigration, Hitler, the Third Reich, Aryan identity |

D1–D8 are also stored in German, Polish and Russian (24 vectors in total), since same-language similarity is a little higher than cross-lingual.

Score of a chunk = `max` cosine similarity over all concept vectors. SQL: for `|U| ≤ 5,000` an exact scan inside the universe (`ORDER BY embedding <=> $q` with `chunk.id = ANY($universe)`), one query per concept vector, top 50 each, merged by max. The HNSW index is not needed at this size and exact search has perfect recall. (The HNSW index serves corpus-wide uses: lead discovery in the scheduler and the eval harness.)

### 2c. Lexical ranker

A `tsquery` built from `lexicon_term` (active terms) for these languages: `en, de, pl, ru, uk, fi, sv, no, fr, es, pt, it, el` (13; Czech and Hungarian are next). Text search configuration `simple` + `unaccent` (ADR F-02).

| Term kind | tsquery form |
|---|---|
| Single word | `'neonazi'` |
| Inflecting stem (flag in `notes`: `prefix`) | `'nazist':*` |
| Phrase | `'white' <-> 'power'` |
| Number code (`88`, `14`, `1488`, `18`) | exact token only |

One query per language group, OR-ed, with `ts_rank_cd(tsv, q, 32)`. Each term's lexicon `weight` is applied by building four sub-queries by weight band (`≥ 0.8`, `0.5–0.8`, `0.3–0.5`, ambiguous) and combining the ranks with factors 1.0, 0.6, 0.3 and 0.15.

Starter term list per category (English shown; each has translations and transliterations in the seed file `deploy/seed/lexicon.toml`):

| Category | Examples | `ambiguous` |
|---|---|---|
| `ideology` | nazi, neo-nazi, national socialist, fascist, white power, white supremacist, antisemitic, racist, far-right, right-wing extremist, Holocaust denial | no |
| `scene_label` | NSBM, RAC, Rock Against Communism, Rechtsrock, hatecore, pagan front | no |
| `org` | Blood & Honour, Combat 18, Hammerskins, plus national organisations per language | no |
| `symbol` | swastika, Hakenkreuz, Totenkopf, SS runes, Black Sun, Schwarze Sonne, Wolfsangel, Celtic cross, Kolovrat | Black Sun, Wolfsangel, Celtic cross, Kolovrat: yes |
| `number_code` | 88, 14, 1488, 18, 28, HH | all yes |
| `slur` | per language | no |
| `disavowal_marker` | distanced themselves, apologised, denies, "not a Nazi band", antifascist statement | no |
| (ambiguous context words) | Aryan, Wotan, Odin, pagan, heathen, Thule, blood and soil, Reich, Hitler (as a subject of history), Burzum | yes |

## 3. Why a lexicon hit is a retrieval signal and never a claim

- Many terms are innocent in metal: "88" is a year and a track length, "14" is a number, pagan and Norse imagery is a mainstream genre, "Black Sun" is a common album title, and a history-themed band sings about the Third Reich without endorsing it. These are exactly the false positives the hard-negative streams of the reference set and the teacher sampler are built to catch (07).
- So lexicon terms do three things only: raise a chunk's retrieval rank, raise analysis priority, and appear in the **teacher's** extraction prompt as a short glossary so the teacher recognises coded language (A-14). The chain learns coded language from those labels; it never sees the lexicon.
- `ambiguous = true` terms get the lowest lexical weight. Only S1 opens the way to extraction (section 6); a lexicon hit, ambiguous or not, cannot.
- No row in `claim` is ever created from a lexicon match. A claim needs a span extracted by the chain (S2–S4), a verbatim quote and a supporting S5 verdict.
- `chunk.lexicon_hits` counts non-ambiguous terms only; ambiguous hits are counted separately in `run_chunk` stats.

## 4. Fusion

Reciprocal rank fusion over the three lists:

```
score(c) = Σ_r  w_r / (k + rank_r(c))        k = 60
w_dense = 1.0   w_lexical = 1.0   w_mention = 0.5
```

A chunk absent from a list contributes 0 for that list. Take the top **100**. If `|U| ≤ 100`, fusion is skipped and all of `U` goes to the reranker. If `|U| ≤ 20`, the reranker is used for ordering and gating only; nothing is cut.

RRF is used because the three scores are on unrelated scales and RRF needs no normalisation or training. `k` and the weights are tuned in 07 against retrieval recall@20 on the reference set (target ≥ 0.95 of the chunks that hold approved claims; provisional until the reference set is large enough).

## 5. Rerank

`POST rerank /v1/rerank` with bge-reranker-v2-m3 on CPU, one query, up to 100 documents (chunk text truncated to 512 tokens):

> Evidence that the music group "{canonical_name}" ({disambiguation}) has, had, denies or has renounced ties to Nazism, fascism, white-supremacist or other far-right extremist ideology, organisations, labels or events.

Keep the top **20** by rerank score. Diversity rule: at most 6 chunks from one document and at most 10 from one `independence_group`, so one long article cannot crowd out a second source. Reserved slots: up to 4 of the 20 go to the highest-ranked chunks from `reputation IN ('primary', 'research')` documents if they would otherwise be cut and have `lexicon_hits > 0`.

Expected cost: 100 pairs at 5–10 pairs/s → 10–20 s (*unverified*, measured in Phase 0).

## 6. S1 relevance gate and the T0 short-circuit

The loose hand-set evidence gate of the LLM design (former A-12: rerank score, lexicon hits, dense similarity, watchdog profile) is replaced by **S1**, the relevance classifier of the chain ([claim-extraction.md](claim-extraction.md), A-17). A kept chunk goes on to S2–S5 only if `p_relevant ≥ θ₁`.

| | |
|---|---|
| Threshold | `θ₁`, set for recall ≥ 0.98 on the reviewed validation set (provisional: teacher labels) |
| When S1 runs | Already at `doc.chunk` → `chunk.embed` for new chunks (that result drives the `new_evidence` trigger, [temporal-tracking.md](temporal-tracking.md)); otherwise in the run. Results are cached per `(stage, model_version, card_hash, chunk_id)`, so a chunk is scored once per S1 version |
| Watchdog profiles | No longer bypass the gate. A watchdog profile that S1 scores below `θ₁` is a recall miss and shows up in the drift and spot-check streams (07) |

If **no** kept chunk passes, the run ends with `stats.short_circuit = true`: no further stages, no claims. `assessment.score` then yields T0 (or T2 from association features). This is still the common case for most of the ~200k bands. It is no longer what makes throughput reachable (with the chain a full run costs seconds; G-15); it keeps runs small and stops irrelevant text reaching S2–S5.

The gate is deliberately recall-oriented: its job is to skip chunks with plainly nothing, not to pre-judge. The eval harness reports "reviewed-positive bands short-circuited" and that number must be 0.

**Incremental runs.** A run that is not the first for E applies S1 onward only to kept chunks that are new since the last run's watermark, or whose stage-model version changed; the others' stage results come from the cache (A-19).

## 7. What is recorded

`run_chunk` gets one row per fused candidate (≤ 100): `retrieval_score` (RRF), `rerank_score`, `sources` (`knn`, `fts`, `mention`), `extracted`, and for kept chunks the per-stage outputs (`p_relevant`, gated-out reason) and `provider` (`cuda` or `cpu`).

`analysis_run.stats.retrieval`:

```json
{
  "universe": 412, "universe_cut": false,
  "by_part": {"mention": 265, "profile": 131, "neighbour": 16},
  "not_embedded": 3,
  "fused": 100, "kept": 20, "gated_in": 9, "new_chunks": 4, "short_circuit": false,
  "docs": 37,
  "by_connector": {"wikipedia": 14, "metal_archives": 2, "news": 11, "watchdog": 3, "discogs": 7},
  "by_lang": {"en": 19, "de": 12, "pl": 6},
  "oldest_fetch": "2026-08-02T…", "newest_fetch": "2026-11-17T…",
  "lexicon_version": 7
}
```

`assessment.coverage` is built from this plus `crawl_state` (which connectors have been tried for E and when, including those that returned nothing). The public coverage note ("Checked: Wikipedia in 4 languages, Metal Archives, 11 news articles, 3 research profiles; last refreshed 17 Nov 2026; not checked: Bandcamp") comes from that object. A T0 without a coverage object cannot be stored (`NOT NULL`).

## 8. Queries in `bb-db`

Dynamic SQL is allowed for retrieval (ADR F-09). Three functions in `repo::retrieve`: `universe(entity_id, cap)`, `rank_dense(universe_ids, query_vec, k)`, `rank_lexical(universe_ids, tsqueries)`. All run with `statement_timeout = 10s`. Target: retrieval without rerank under 500 ms for `|U| ≤ 1,000`.

## 9. Known limits

- A page that discusses the band without naming it and is not linked by `doc_entity` is invisible. Mitigation is upstream (03 mention tagging with aliases and transliterations).
- Text inside images (cover art, flyers) is not read. Imagery claims come only from text that describes the imagery.
- Concept queries are fixed. New coded language has to be added to the lexicon by a reviewer; that bumps `lexicon_version` and re-runs retrieval for affected languages.
