# End-to-end data flow

## From seed to published rating

```mermaid
sequenceDiagram
  autonumber
  participant S as Scheduler
  participant Q as Job queue
  participant F as Fetch layer
  participant O as Object store
  participant P as Pipeline
  participant DB as Postgres
  participant E as embed (CPU)
  participant A as Analysis
  participant R as rerank (CPU)
  participant M as chain (ort, in-process: GPU FP32 or CPU INT8)
  participant H as Reviewer
  participant W as Public site

  S->>Q: crawl.fetch(entity_ref, source)
  Q->>F: lease job
  F->>F: robots check, token bucket
  F->>O: PUT snapshot (zstd)
  F->>DB: insert source_doc
  F->>Q: doc.parse(doc_id)
  Q->>P: lease
  P->>DB: upsert entity, alias, edge (structured records)
  P->>Q: er.resolve(entity_id) and doc.chunk(doc_id)
  P->>DB: insert chunk + chunk_mention
  P->>Q: chunk.embed(batch)
  Q->>E: POST /v1/embeddings
  E-->>DB: update chunk.embedding
  P->>M: S1 relevance on new chunks that mention an entity
  Note over S,Q: analysis.run is enqueued by new relevant evidence (S1), demand, schedule or a model promotion
  Q->>A: lease analysis.run(entity_id)
  A->>DB: hybrid retrieve (kNN + FTS + mentions)
  A->>R: POST /v1/rerank
  A->>M: S1 relevance → S2 span tagger (byte offsets) → S3 claim type → S4 subject
  A->>A: verbatim quote check (invariant)
  A->>M: S5 NLI verify each candidate; S6 translate non-English quotes
  A->>DB: insert claim rows (verdict, verify_scores, model_versions, effective_date)
  A->>DB: graph features, rules, scorer, temporal block -> assessment(draft)
  A->>A: template summary from usable claims (inside assessment.score)
  A->>A: resolve every citation marker
  alt tier in T1, T3, T4
    A->>DB: assessment.status = in_review
    H->>DB: approve / reject claims, publish
  else tier in T0, T2
    A->>DB: assessment.status = published
  end
  W->>DB: read published assessment + claims
```

## Job chain

Each box is a job kind (see [cross-cutting-contracts.md](cross-cutting-contracts.md) for the envelope). The queue name is in brackets.

```mermaid
flowchart LR
  d["crawl.discover [fetch]"] --> f["crawl.fetch [fetch]"]
  f --> p["doc.parse [cpu]"]
  p --> er["er.resolve [cpu]"]
  p --> c["doc.chunk [cpu]"]
  c --> e["chunk.embed [embed]"]
  e --> t{"new evidence for an entity?"}
  er --> t
  t -->|"yes (S1 relevant)"| a["analysis.run [analysis]"]
  dem["public request, scheduler,<br/>or re-extract after promotion"] --> a
  a --> sc["assessment.score [cpu]<br/>incl. template summary"]
  rs["rescore after rule/scorer change"] --> sc
  sc --> pb["assessment.publish_or_queue [cpu]"]
```

`assessment.score` is separate from `analysis.run` on purpose. Changing a rule or the scorer re-scores every band from stored claims on the CPU in minutes. There is no model step after scoring: the summary is a template built inside `assessment.score` (`../04-analysis-engine/summary-generation.md`; `assessment.summarise` is retired).

`analysis.run` is **incremental**: only chunks newer than the last run's watermark, or whose stage-model version has changed, go through the chain; scoring always uses all usable claims (`../04-analysis-engine/temporal-tracking.md`). Bands with no candidate evidence at all skip the chain: retrieval finds nothing, and the run goes straight to a T0 assessment with a coverage note (A-12).

The teacher and training jobs (`teacher.*`, `model.*`) sit outside this chain. They read chunks and clicks and write `train_label` and `model_version`; a promotion feeds back in as `analysis.run` re-extraction (`../07-evaluation-gold-set/continuous-learning.md`).

## What triggers an analysis

| Trigger | Priority | Source |
|---|---|---|
| Public `request-analysis` for a band with no assessment | 80 | `06` API |
| Reviewer "re-run" | 90 | `05` admin API |
| Claim about another entity found during a run (`cross_reference`) | 50 | analysis |
| New chunk mentioning the entity that passes S1 (`new_evidence`), any tier | 45 | pipeline (`chunk.embed`) |
| Scheduled refresh (T1/T3/T4 weekly, T2 and T0 monthly; no GPU quota) | 30 | scheduler (`maint.refresh_plan`) |
| Backfill by graph proximity and search demand | 10–40 | scheduler |
| Stage model promoted (`version_change`, re-extract) | 15 | `maint.reextract_plan` |

Priority is an integer 0–100, higher first. Within a priority, older `run_at` first. The exact formula for backfill is in `../02-ingestion-connectors/crawl-scheduler.md` (crawl) and `../04-analysis-engine/assessment-lifecycle.md` (analysis).

## Data at rest

| Data | Store | Size estimate | Retention |
|---|---|---|---|
| Entities, aliases, edges | Postgres | about 5 GB for ~200k bands plus related persons, labels, releases | permanent |
| Source documents (metadata) | Postgres | about 10 GB | permanent |
| Parsed text hand-over | Garage bucket `derived` | small | rebuildable from snapshots; not backed up |
| Raw snapshots | Garage bucket `snapshots` | cap 1 TB, zstd | cited snapshots pinned forever; uncited ones evicted oldest-first above the cap |
| Chunks + text search vectors | Postgres | about 15 GB at 2M chunks | follows the document |
| Embeddings `halfvec(1024)` | Postgres | about 4 GB + ~6 GB HNSW at 2M chunks | follows the chunk |
| Claims, assessments, audit | Postgres | under 5 GB | permanent; audit is append-only |
| Models: GGUF (teacher, embed, rerank) and base checkpoints | host volume `models` | about 30 GB | manual |
| Trained chain models (ONNX FP32 + INT8, per version) | Garage, `models/<role>/<version>/` | ~1.4 GB per stage version (estimate) | active and retired versions kept for rollback |
| Teacher labels, weak labels, model registry | Postgres (`train_label`, `weak_label`, `model_version`) | a few GB (estimate) | permanent; training manifests reference them |
| Backups staging | host volume `backup-staging` | up to 200 GB | 7 daily, 4 weekly, 6 monthly off-box |

## Scope of "metal band"

The crawl frontier starts from artists that MusicBrainz or Wikidata tag with a metal genre, plus Metal Archives listings, and expands along edges (members, labels, splits, festivals). Non-metal entities reached along an edge (a label, a festival, a person, an RAC band) are stored and can be assessed, since they matter for association. Estimated universe: about 200k bands. With the transformer chain (G-15) analysis takes seconds per band (estimate), so the whole known corpus can be analysed and re-analysed; how fresh and complete the coverage is depends on crawl politeness, not model time. Coverage is always shown on the band page.
