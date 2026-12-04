# Processing architecture

## Components

```mermaid
flowchart TB
  subgraph in["From 02"]
    rec["Structured records<br/>entity, alias, external ID, edge"]
    pt["Parsed-text artefact<br/>derived/parsed/&lt;doc_id&gt;.json.zst"]
  end
  subgraph er["Entity resolution — src/er/"]
    det["Deterministic linker<br/>shared external IDs"]
    blk["Blocking<br/>pg_trgm + exact alias + transliteration keys"]
    feat["Feature extractor"]
    sc["Scorer + thresholds"]
    mrg["Merge / undo / split executor"]
  end
  subgraph tx["Text path — doc.chunk"]
    norm["normalize.rs<br/>extract, clean, NFC"]
    lang["langdetect.rs"]
    chk["chunk.rs"]
    men["mention.rs<br/>gazetteer + context rules"]
    lex["lexicon counter"]
  end
  subgraph em["Embedding — chunk.embed"]
    bat["Batcher"]
    gate["CPU model gate<br/>yields to rerank"]
    wr["Vector writer<br/>L2 normalise, f16"]
  end
  gaz[("Alias automaton<br/>in worker memory")]
  db[("Postgres")]
  emb["embed server<br/>bge-m3, CPU"]

  rec --> det --> blk --> feat --> sc --> mrg --> db
  pt --> norm --> lang --> chk --> men --> lex --> db
  gaz --> men
  db -->|"entity_alias"| gaz
  db --> bat --> gate --> emb --> wr --> db
```

## Job flow

```mermaid
sequenceDiagram
  autonumber
  participant C as doc.parse (02)
  participant O as objstore
  participant Q as Job queue
  participant E as er.resolve
  participant K as doc.chunk
  participant B as chunk.embed
  participant S as embed server
  participant DB as Postgres

  C->>DB: upsert entity / alias / external ID / edge
  C->>O: PUT derived/parsed/{doc_id}.json.zst
  C->>Q: er.resolve + doc.chunk (same transaction as the upserts)
  Q->>E: lease
  E->>DB: link by external ID, find candidates, score
  alt score ≥ auto threshold and guards pass
    E->>DB: merge + entity_merge_log
  else in the review band
    E->>DB: insert merge_candidate (pending)
  end
  Q->>K: lease
  K->>O: GET parsed text
  K->>K: normalise, detect language, chunk, tag mentions, count lexicon hits
  K->>DB: insert chunk, chunk_mention, doc_entity; set chunk_version
  K->>Q: chunk.embed (batches of ≤64)
  Q->>B: lease
  B->>S: POST /v1/embeddings (sub-batches of 16)
  B->>B: S1 relevance per (new chunk, mentioned entity), in-process ort
  B->>DB: update embedding, embed_model, embed_status; insert chunk_relevance
  B->>Q: analysis.run (new_evidence) for entities over θ₁ (debounced 30 min)
```

`er.resolve` and `doc.chunk` for the same document run independently. Mention tagging works on whatever entity rows exist at that moment; if a merge happens later, `chunk_mention` rows are re-pointed by the merge itself, so order does not matter.

## What runs in one transaction

| Handler | Network calls (outside any transaction) | One transaction containing |
|---|---|---|
| `er.resolve` | none | per candidate pair: lock both entities, merge or insert candidate, log, enqueue |
| `doc.chunk` | GET parsed text from the object store | insert all chunks, mentions, `doc_entity` rows, set `chunk_version`, enqueue `chunk.embed` |
| `chunk.embed` | POST to `embed`; S1 inference (in-process, no network) | update the batch's vectors, insert `chunk_relevance`, enqueue `analysis.run` |

All CPU work for a document (normalise, chunk, tag) happens in memory before the transaction opens, per the rule in `../01-foundation-data-model/architecture.md`.

## Idempotency

Every handler may run twice (at-least-once queue).

| Handler | How a second run is harmless |
|---|---|
| `er.resolve` | External-ID links are upserts on PK `(source, external_id)`. A pair is locked in ID order and re-checked: if one side is already `merged`, the pair is skipped. `merge_candidate` has a unique pair with `a_id < b_id`; insert is `ON CONFLICT DO NOTHING`, and a pair already decided `distinct` is never reopened by the same `er_ruleset_version`. |
| `doc.chunk` | First statement: `SELECT chunk_version FROM source_doc WHERE id = $1 FOR UPDATE`. If it equals the current chunker version, return `Done`. Otherwise insert with `ON CONFLICT (doc_id, seq) DO NOTHING`. Chunking is deterministic for a given artefact and chunker version. |
| `chunk.embed` | `UPDATE chunk SET embedding = … WHERE id = $1 AND (embed_status = 'pending' OR embed_model <> $2)`. Already-embedded chunks are skipped before the HTTP call. |
| `maint.alias_automaton_rebuild` | Builds a new immutable automaton and swaps a pointer; building twice gives the same result. |
| `maint.mention_backfill` | Inserts on PK `(chunk_id, entity_id, start_byte)` with `DO NOTHING`; advances its watermark only on commit. |
| `maint.embed_backfill` | `chunk.embed` jobs carry `dedup_key = chunk.embed:<first chunk id>:<count>`; batches are cut deterministically by ID order. |
| `maint.lexicon_recount` | Recomputes an absolute count; no increments. |

## Worker memory used by this section

Budget is the 3 GB `worker` limit (`../01-foundation-data-model/compose-topology.md`).

| Item | Estimate | Note |
|---|---|---|
| Alias automaton (about 1.5M patterns, releases excluded) | 300–600 MB | Peak is double during a rebuild, while old and new both exist. Measure in Phase 2. |
| Delta automaton (aliases newer than the last full build) | under 10 MB | |
| Lexicon automaton | under 1 MB | |
| Language detector models (restricted language set) | 150–400 MB *unverified* | Depends on the detector's accuracy mode; measured in M2 |
| bge-m3 tokenizer | about 20 MB | |
| Per-document working set | under 50 MB | Document text is capped at 2 MB |

If the rebuild peak does not fit, the fallback is to build the new automaton in a short-lived child process and load it from a serialised file (see [mention-tagging.md](mention-tagging.md)).

## Configuration (`[pipeline]`)

| Key | Default | Meaning |
|---|---|---|
| `chunk.target_tokens` / `max_tokens` / `min_tokens` / `overlap_tokens` | 480 / 512 / 64 / 64 | See [chunking.md](chunking.md) |
| `chunk.max_doc_bytes` / `max_chunks_per_doc` | 2 MiB / 400 | Larger documents are truncated and flagged |
| `lang.allow` | `en de pl ru uk fi sv no da fr es pt it el cs hu nl ja` | Detector candidate set |
| `lang.min_chars` / `min_confidence` | 40 / 0.70 | Below these a chunk inherits the document language |
| `er.auto_merge_p` / `er.queue_p` | 0.90 / 0.10 | See [entity-resolution.md](entity-resolution.md) |
| `er.trgm_threshold` / `er.max_candidates` | 0.55 / 50 | Blocking |
| `mention.min_store_confidence` | 0.50 | Lower-confidence matches are discarded |
| `mention.rebuild_interval` / `delta_interval` | 6 h / 5 min | Automaton refresh |
| `embed.http_batch` / `job_batch` | 16 / 64 | Inputs per HTTP request / chunk IDs per job |
| `embed.filter` / `embed.filter_threshold` | `auto` / 5,000,000 | Volume filter |
| `embed.max_ready_jobs` | 200 | Backfill keeps at most this many `chunk.embed` jobs ready |
| `trigger.debounce` | 30 min | Delay before `analysis.run` after new evidence |

## Metrics

`bb_pipeline_docs_chunked_total{connector}`, `bb_pipeline_chunks_created_total{lang}`, `bb_pipeline_chunk_tokens` (histogram), `bb_pipeline_extract_fallback_total{reason}`, `bb_pipeline_lang_inherited_total`, `bb_pipeline_mentions_total{kind="link|unambiguous|context"}`, `bb_pipeline_mentions_dropped_total{reason}`, `bb_pipeline_automaton_patterns`, `bb_pipeline_automaton_bytes`, `bb_pipeline_automaton_build_seconds`, `bb_embed_chunks_total`, `bb_embed_chunks_per_second`, `bb_embed_backlog{status}`, `bb_embed_gate_wait_seconds`, `bb_er_links_total{source}`, `bb_er_candidates_total{outcome="auto|queue|distinct"}`, `bb_er_merges_total{actor="auto|staff"}`, `bb_er_undo_total`.

## Failure behaviour

| Failure | Behaviour |
|---|---|
| Parsed-text artefact missing | `Retry` three times (the object store may lag), then `Dead` with reason `parsed_text_missing`; `bb-cli pipeline reparse` re-enqueues `doc.parse` |
| Extraction yields under 200 characters | Document gets `chunk_version` set and zero chunks; counted in `bb_pipeline_extract_fallback_total{reason="empty"}` |
| Tokenizer or automaton not loaded | Handler returns `Retry { after: 30 s }`; the `cpu` queue keeps serving `er.resolve` |
| `embed` server down or slow | `chunk.embed` returns `Retry`; chunks stay `pending`; FTS and mention recall still work for them |
| Embedding with wrong dimension, NaN or zero norm | That chunk is skipped and logged; after three such failures it is set to `deferred` with a reason, never stored |
| Merge transaction conflicts (serialization or deadlock) | `Retry { after: 5 s }`; locks are always taken in ascending entity ID order to avoid deadlock |
