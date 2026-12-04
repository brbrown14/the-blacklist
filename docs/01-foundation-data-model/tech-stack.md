# Tech stack — foundation

Exact versions are pinned in Phase 0 (see `../00-system-architecture/tech-stack.md` for the † convention).

| Tool | Line | Used for | Why this one | Rejected |
|---|---|---|---|---|
| PostgreSQL | 16 | Everything stateful | One store to operate, back up and reason about; transactional queue + data | SQLite (no pgvector, single writer); a separate queue broker (Redis, NATS) |
| pgvector | ≥ 0.8 | `halfvec(1024)`, HNSW, iterative scans for filtered kNN | In-database vectors, no sync problem | Qdrant, Milvus: second system on a 32 GB host |
| pg_trgm + unaccent | bundled | Name search, fuzzy candidate generation | Good enough for names; no extra service | Elasticsearch/Meilisearch |
| sqlx | 0.8 | Queries, pool, migrations | Compile-time checked SQL without an ORM; async | Diesel (sync core), SeaORM (hides SQL we want to see) |
| pgvector crate | † | `HalfVector` binding for sqlx | — | hand-written codec |
| tokio | 1 | Runtime | Ecosystem default | — |
| figment | 0.10 | Layered config | Typed, layered, env support | `config` crate (weaker typing) |
| serde / serde_json | 1 | Serialisation | — | — |
| uuid | 1 | UUIDv7 | — | ULID crate (non-native PG type) |
| time | 0.3 | Timestamps and dates | Smaller and stricter than chrono; sqlx supports it | chrono |
| thiserror / anyhow | 2 / 1 | Errors | — | — |
| secrecy | † | `Secret<T>` wrapper | Prevents accidental logging | — |
| object_store | † | S3 + filesystem behind one trait | Lets Garage be replaced by a directory | aws-sdk-s3 directly |
| Garage | 2.x † | Snapshot store | Light single-node S3; maintained | MinIO (archived), SeaweedFS |
| clap | 4 | CLI | — | — |
| tracing (+ opentelemetry optional) | current | Logs, spans | — | — |
| metrics + exporter-prometheus | current | Metrics | Simple macros, pull model | prometheus crate directly |
| testcontainers | current | Real Postgres in tests | Queue and SQL must be tested against the real thing | mocks |
| cargo-chef, cargo-deny, cargo-nextest, sqlx-cli | current | Build cache, policy, test runner, migrations | — | — |
| Docker Compose v2 | current | Orchestration | Fits one host | k3s, Nomad |
| sops + age | current | Secret file encryption | No server needed | Vault |
| nvidia-container-toolkit | current | GPU passthrough to `worker`, `teacher`, `trainer` | Only supported way to give Compose containers the GPU; host driver held at branch 580 (G-05) | — |
| ort (ONNX Runtime) | † | In-process run-time chain S1–S6 and the scorer, in `bb-core::inference` | Already used for the scorer; CUDA 12 provider for GPU FP32, CPU provider for INT8. *unverified*: sm_61 kernels in the pinned build (Phase 0) | a separate model-server container (extra hop, no gain on one host) |
| tokenizers | current | Tokenisation and offset mapping for the chain (byte offsets for S2 spans) | Same tokenizer files the models were trained with | — |
| Python 3.12 + uv, PyTorch, transformers, optimum | † | Training and ONNX export under `train/`, in the `trainer` container only (G-16, G-17) | Training ecosystem; Python is allowed under `eval/` and `train/` only. *unverified*: a PyTorch CUDA 12.x wheel with sm_61 kernels | Training in Rust (immature) |
