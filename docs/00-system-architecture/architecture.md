# Architecture overview

## Layers

```mermaid
flowchart TB
  subgraph ingest["Ingestion — 02"]
    sched["Crawl scheduler"]
    fetch["Fetch layer<br/>robots, rate limit, snapshot"]
    conn["Connectors<br/>one module per source"]
  end
  subgraph process["Processing — 03"]
    norm["Normalize"]
    er["Entity resolution"]
    chunk["Chunk + mention tag"]
    emb["Embed"]
  end
  subgraph analyse["Analysis — 04"]
    ret["Retrieve + rerank"]
    ext["Claim extraction<br/>S1–S4 chain, S6 translate"]
    ver["Verification<br/>S5 NLI"]
    gp["Graph propagation"]
    score["Rules + scorer<br/>+ temporal block"]
    summ["Template summary"]
  end
  subgraph human["Review — 05"]
    rq["Review queues"]
    pub["Publish"]
  end
  subgraph serve["Serving — 06"]
    papi["Public API"]
    web["Web app"]
  end
  store[("Postgres + object store — 01")]
  queue[["Job queue — 01"]]
  evalh["Eval harness — 07"]
  learn["Continuous learning — 07<br/>teacher, trainer, promotion gate"]
  ops["Ops, security, legal — 08"]

  sched --> queue
  queue --> fetch --> conn --> norm --> er --> chunk --> emb
  emb --> ret --> ext --> ver --> gp --> score --> summ --> rq --> pub --> papi --> web
  ingest <--> store
  process <--> store
  analyse <--> store
  human <--> store
  serve --> store
  evalh -.->|"runs the same analysis code on the reference set"| analyse
  store -.->|"chunks, review clicks"| learn
  learn -.->|"promoted stage models (model_version)"| analyse
  ops -.-> ingest & process & analyse & human & serve
```

Every arrow between stages is a **job in the queue**, not a function call. A stage finishes by committing its rows and enqueueing the next job in the same transaction. That gives restart safety and backpressure for free, and means each stage can be re-run alone.

## Crates and what runs where

| Crate | Kind | Runs in | Depends on | Owner section |
|---|---|---|---|---|
| `bb-core` | lib | everywhere | — | 01 |
| `bb-db` | lib | api, worker, cli | `bb-core` | 01 |
| `bb-connectors` | lib | worker, cli | `bb-core`, `bb-db` | 02 |
| `bb-pipeline` | lib | worker, cli | `bb-core`, `bb-db` | 03 |
| `bb-analysis` | lib | worker, cli, eval | `bb-core`, `bb-db` | 04 |
| `bb-api` | bin | `api` container | `bb-core`, `bb-db` | 05, 06 |
| `bb-worker` | bin | `worker` container | all libs | 01 (runtime), 02–04 (handlers) |
| `bb-cli` | bin | operator shell, CI | all libs | 01 |
| `train/` (Python, not a crate) | scripts | `trainer` container | reads Postgres and the object store; writes ONNX + `model_version` rows | 07 |

Dependency rules (enforced in CI with `cargo-deny` bans plus a workspace check, see `../01-foundation-data-model/workspace-layout.md`):

- `bb-api` does **not** depend on `bb-connectors`, `bb-pipeline` or `bb-analysis`. The API never fetches, parses or runs a model. It reads published state and enqueues jobs.
- `bb-connectors`, `bb-pipeline` and `bb-analysis` do not depend on each other. They communicate through tables and jobs.
- Only `bb-db` contains SQL.
- Only `bb-connectors` makes third-party HTTP requests. Only `bb-analysis` and `bb-pipeline` use models, through one shared module, `bb-core::inference`: in-process `ort` sessions for the chain (and S1 in the pipeline), HTTP clients for `embed`, `rerank` and, for `teacher.*` jobs only, `teacher`.

## Trust boundaries

```mermaid
flowchart LR
  subgraph untrusted["Untrusted input"]
    pubreq["Public HTTP requests"]
    pages["Fetched pages and API responses"]
    modelout["Model output<br/>(chain spans and scores; teacher JSON)"]
  end
  subgraph checks["Validation points"]
    v1["api: schema validation, rate limit, captcha"]
    v2["fetch layer: size cap, content-type allow-list, robots"]
    v3["analysis: byte-offset bounds and verbatim match, calibrated thresholds, citation resolution; teacher: JSON schema + locator"]
  end
  subgraph trusted["Trusted state"]
    db[("Postgres")]
  end
  pubreq --> v1 --> db
  pages --> v2 --> db
  modelout --> v3 --> db
```

Fetched text is **data, never instructions**. The run-time chain is made of encoders that cannot follow instructions: they only tag spans and output probabilities, and S2 quotes are byte-offset slices of the stored chunk, so a quote cannot contain text that is not on the page (G-15). The remaining run-time risk is adversarial text aimed at a classifier, which at worst produces a wrong candidate that S5 and the reviewer see as-is. The offline **teacher** (Qwen3-8B) is still an LLM: it reads chunks only inside a delimited block, its output is schema-constrained, its spans must pass the verbatim locator, and it writes only training labels (`train_label`), never claims; chunks flagged by the injection regex are not sampled for it. Details in `../04-analysis-engine/claim-extraction.md` and `../08-ops-legal-trust/security.md`.

## Concurrency model on one host

| Resource | Limit | Enforced by |
|---|---|---|
| GPU | one **GPU mode** at a time (`inference`, `teacher`, `training`) | advisory lock `bb_gpu_exclusive`, held by the worker's GPU scheduler; `gpu` queue concurrency 1 for `teacher.label`, `model.train`, `model.evaluate` (see [model-serving.md](model-serving.md)) |
| Run-time chain | 1 analysis stream | `analysis` queue concurrency 1; `ort` CUDA provider in `inference` mode, CPU INT8 in the other modes |
| Embedding CPU | 4 threads | `embed` container `--threads 4`, `embed` queue concurrency 1 |
| Rerank CPU | 4 threads, shared window with embedding | `rerank` container `--threads 4`; reranks happen inside `analysis`-queue jobs, embedding backfill yields while a rerank is running |
| Outbound fetch | per-domain token bucket, global cap 8 concurrent | fetch layer |
| Postgres connections | api 10, worker 20, cli 5 | sqlx pool sizes; `max_connections = 60` |
| CPU parse/chunk | 2 concurrent jobs | `cpu` queue concurrency 2 |

The i7-6800K has 12 threads. Budget: embed 4, rerank 4 (bursty), Postgres about 2, worker/api about 2. Embedding and reranking do not run flat out at the same time; see `../03-processing-rag-prep/embedding-pipeline.md`. While the GPU is in `teacher` or `training` mode (overnight) the chain runs CPU INT8 (4 threads, estimate) and competes with embedding for cores; overnight embedding backfill yields to it.
