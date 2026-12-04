# Foundation architecture

## Runtime view

```mermaid
flowchart TB
  subgraph bin["Binaries"]
    api["bb-api"]
    worker["bb-worker"]
    cli["bb-cli"]
  end
  subgraph libs["Foundation libraries"]
    core["bb-core<br/>types, config, errors, inference traits"]
    db["bb-db<br/>repos, queue, migrations"]
  end
  subgraph stores["Stores"]
    pg[("postgres")]
    obj[("objstore")]
  end
  api --> db
  worker --> db
  cli --> db
  db --> core
  db --> pg
  worker -->|"object_store crate"| obj
  api -->|"read snapshots, admin router only"| obj
```

## Process start-up (api and worker)

```mermaid
sequenceDiagram
  participant M as main
  participant C as Config
  participant T as Telemetry
  participant P as PgPool
  participant O as ObjectStore
  participant R as Registry / Router
  M->>C: load + validate (figment)
  M->>T: init tracing, metrics exporter
  M->>P: connect, check migration version == expected
  M->>O: connect, HEAD bucket
  M->>M: worker only: load the active model_version per stage from objstore (verify SHA-256), open ort sessions on the provider the GPU mode allows
  M->>R: build handlers / routes with shared state
  M->>M: serve until SIGTERM, then graceful shutdown
```

Both binaries refuse to start if the database's migration version differs from the version compiled in (`sqlx::migrate!` embedded list). That turns "forgot to migrate" into an immediate, obvious failure.

## Shared state

```rust
pub struct AppState {
    pub cfg: Arc<Config>,
    pub db: PgPool,                 // api holds two: public and admin
    pub objects: Arc<dyn ObjectStore>,
    pub clock: Arc<dyn Clock>,
    pub chain: Arc<Chain>,          // worker only: S1–S6 handles (SeqClassifier, TokenTagger,
                                    // PairClassifier, Translator), each with its model_version stamp;
                                    // swapped atomically on NOTIFY model_promoted or a GPU-mode change
    pub teacher: Option<Arc<dyn TeacherModel>>, // worker only, used by teacher.* jobs
    pub embedder: Arc<dyn Embedder>,
    pub reranker: Arc<dyn Reranker>,
}
```

Everything with I/O is behind a trait object so that tests and the eval harness can substitute fakes (fixed clock, tiny fixture models or fake classifiers, recorded teacher responses, in-memory object store).

## Transaction pattern

Every stage follows the same shape, provided as a helper in `bb-db`:

```rust
let mut tx = pool.begin().await?;
repo::source::insert_doc(&mut tx, &doc).await?;
queue::enqueue(&mut tx, Job::new("doc.parse", &ParsePayload { doc_id })).await?;
tx.commit().await?;
```

Rules: no network call (fetch, model, object store) while a transaction is open; statement timeout 30 s for worker connections and 5 s for API connections; `idle_in_transaction_session_timeout = 60s`.

## Object store layout

One bucket per purpose, all through the `object_store` crate:

| Bucket | Key scheme | Writer | Reader |
|---|---|---|---|
| `snapshots` | `sha256/<first 2 hex>/<next 2 hex>/<full hex>.zst` (content-addressed raw body) | worker | worker, api (admin router only; the public site shows cited excerpts, not snapshots — W-06, O-11) |
| `derived` | `parsed/<doc_id>.json.zst` (`bb_core::text::ParsedText`: the text blocks handed from `doc.parse` in 02 to `doc.chunk` in 03). Rebuildable, not backed up | worker | worker |
| `exports` | `eval/<run id>/…`, `reports/…` | cli | cli |
| `models` | `models/<stage>/<version>/{model.fp32.onnx, model.int8.onnx, tokenizer.json, calibration.json, metrics.json, manifest.json}` (G-17). One prefix per `model_version` row; never overwritten | trainer | worker (read-only), cli |

Content addressing means the same body fetched twice is stored once, and a snapshot can be verified against `source_doc.content_hash` at any time. Details in `../02-ingestion-connectors/snapshot-storage.md`.

## Postgres configuration

Set in `deploy/postgres/postgresql.conf`:

| Setting | Value | Why |
|---|---|---|
| `shared_buffers` | 4GB | Source plan budget |
| `effective_cache_size` | 12GB | Planner hint; matches page cache available |
| `work_mem` | 32MB | Hybrid retrieval sorts; 60 connections × a few nodes stays within the limit |
| `maintenance_work_mem` | 2GB | Index builds |
| `max_connections` | 60 | api 10+5, worker 20, cli 5, exporters, headroom |
| `random_page_cost` | 1.1 | SSD |
| `effective_io_concurrency` | 200 | SSD |
| `wal_compression` | zstd | Less WAL from wide rows |
| `max_wal_size` | 8GB | Dump imports |
| `checkpoint_timeout` | 15min | |
| `shared_preload_libraries` | `pg_stat_statements` | Query monitoring |
| `default_toast_compression` | lz4 | Faster chunk text reads |
| `jit` | off | Short queries dominate; JIT hurts kNN latency |

## Failure behaviour

| Failure | Behaviour |
|---|---|
| Postgres down | api returns 503 on `/readyz` and on requests; worker consumers pause and retry the connection with backoff |
| Object store down | fetch jobs return `Retry`; analysis is unaffected (chunks are in Postgres); snapshot views in the UI show "temporarily unavailable" |
| Model server down (`embed`, `rerank`) | That queue idles; jobs stay `ready`; alert after 15 min |
| GPU or CUDA provider unavailable | The chain runs on the CPU (INT8); `analysis` keeps working, slower; `gpu` queue idles; alert |
| `teacher` or `trainer` fails to start in its window | The scheduler returns to `inference` mode; the night's `teacher.label` or `model.train` jobs stay `ready` for the next window; alert |
| Model artefact missing or hash mismatch at load | That stage keeps its previous version loaded (or the worker refuses to start if there is none); alert |
| Worker killed mid-job | Lease expires, job is leased again (see [job-queue.md](job-queue.md)) |
| Disk above 90% | `maint.disk_guard` pauses the `fetch` queue and raises an alert |
