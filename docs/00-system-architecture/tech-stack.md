# Tech stack — master registry

One row per tool. The "line" column is the major/minor line the design assumes. **Exact versions are pinned in Phase 0** by `cargo add` / `npm install` at that time and then held by `Cargo.lock` / `package-lock.json`; this table is updated with the pinned versions in the same commit. Lines marked † could not be confirmed against upstream while writing and must be checked first.

## Runtime and infrastructure

| Tool | Line | Purpose | Owner | Rejected alternative |
|---|---|---|---|---|
| Docker Engine + Compose v2 | current | Single-host orchestration | 01 | Kubernetes/k3s: overhead with no benefit on one node |
| PostgreSQL | 16 | Primary store, queue, vectors, full-text search | 01 | Separate vector DB (Qdrant): a second store to back up and keep consistent |
| pgvector | ≥ 0.8 | `halfvec(1024)`, HNSW, iterative scans | 01 | — |
| pg_trgm, unaccent | bundled | Fuzzy name search | 01 | — |
| Garage | 2.x † | S3-compatible snapshot store | 01 | MinIO (archived upstream), SeaweedFS |
| Caddy | 2.x | TLS, static files, reverse proxy | 08 | nginx + certbot: more parts |
| Authelia | 4.x † | Staff OIDC provider | 05 | Keycloak, Authentik: heavy for this host |
| ONNX Runtime (via `ort`), CUDA 12 build | bundled with the pinned `ort` † (sm_61 kernels *unverified*, Phase 0) | Run-time chain S1–S6 and the scorer, in-process in `bb-worker`; FP32 on GPU, INT8 on CPU, never FP16 | 00, 04 | **Run-time generative LLM (Qwen3-8B via llama.cpp)**: 1–3 GPU minutes per band, could paraphrase quotes, one model's bias shared by extraction and verification (G-15). Also vLLM, TEI GPU: no Pascal support |
| llama.cpp `llama-server` | pinned tag | Offline teacher (Qwen3-8B, GPU, overnight only), embeddings and reranking (CPU). No longer on the run-time analysis path | 00 | vLLM, TEI GPU: no Pascal support |
| NVIDIA driver / CUDA | 580 / 12.x | GPU runtime for `worker` (ONNX Runtime), `teacher` and `trainer` | 00 | 590+/13: no Pascal |
| Model registry | own table `model_version` + object store `models/<role>/<version>/` | Versions, hashes, status (candidate / active / retired / rejected), metrics and data manifest of every trained model | 07, 01 | MLflow or similar: another service to run for one user |
| Prometheus, Grafana | current | Metrics, dashboards, alerts | 08 | — |
| Loki + Alloy | current, optional profile | Log search | 08 | Tempo: left out until traces are needed |
| restic | current | Encrypted off-box backups | 08 | plain rsync: no encryption or dedup |
| sops + age | current | Secrets at rest in the repo | 08 | Vault: too heavy |

## Rust (workspace)

| Crate | Line | Purpose | Owner |
|---|---|---|---|
| tokio | 1 | Async runtime | 01 |
| axum | 0.8 | HTTP server | 06 |
| tower, tower-http | 0.5 / 0.6 | Middleware (trace, compression, timeout, CORS) | 06 |
| tower_governor | current † | Rate limiting | 06 |
| sqlx | 0.8 | Postgres access, compile-time checked queries, migrations | 01 |
| pgvector (crate) | current † with `halfvec` + `sqlx` features | Vector types | 01 |
| serde, serde_json | 1 | Serialisation | 01 |
| schemars | 1 † | JSON Schema from Rust types (teacher output schemas) | 04 |
| uuid | 1 (`v7`) | IDs | 01 |
| time or chrono | pick one in Phase 0: **`time`** | Timestamps | 01 |
| figment | 0.10 | Config layering | 01 |
| thiserror / anyhow | 2 / 1 | Errors | 01 |
| tracing, tracing-subscriber, tracing-opentelemetry | current | Logs and traces | 08 |
| metrics + metrics-exporter-prometheus | current | Metrics | 08 |
| reqwest | 0.12 † (rustls) | HTTP client | 02 |
| governor | 0.10 † | Per-domain token buckets | 02 |
| texting_robots | 0.2 | robots.txt parsing | 02 |
| object_store | current † | S3 and filesystem object access | 01 |
| zstd | current | Snapshot compression | 02 |
| scraper | current | HTML parsing with CSS selectors | 02 |
| quick-xml | current | Discogs and RSS XML | 02 |
| chromiumoxide | current, feature-gated | Headless fallback | 02 |
| dom_smoothie or readability port | choose in 03 † | Main-content extraction | 03 |
| lingua | 1 † | Language detection | 03 |
| unicode-normalization, unicode-segmentation | current | NFC/NFKC, sentence and word boundaries | 03 |
| aho-corasick | 1 | Alias gazetteer | 03 |
| tokenizers | current | Token counting with the bge-m3 tokenizer; tokenisation and offset mapping for the chain (XLM-R, mDeBERTa, Marian) | 03, 04 |
| strsim | current | String similarity features | 03 |
| async-openai | current † | Chat completions client for the teacher (`teacher.*` jobs only) | 04, 07 |
| ort | 2 † | ONNX Runtime: run-time chain S1–S6 (CUDA or CPU provider by GPU mode) and the scorer | 04 |
| jsonschema | current | Validate teacher output against the schema | 04 |
| utoipa, utoipa-axum | 5 † | OpenAPI generation | 06 |
| openidconnect | 4 † | OIDC relying party | 05 |
| tower-sessions | current † | Staff sessions (Postgres store) | 05 |
| clap | 4 | CLI | 01 |
| insta, wiremock, testcontainers | current | Snapshot tests, HTTP mocks, real Postgres in tests | all |

## Models

| Model | Purpose | Runs where | Owner |
|---|---|---|---|
| `FacebookAI/xlm-roberta-base` (MIT), fine-tuned | S1 relevance, S2 span tagger, S3 claim classifier, S4 subject attribution | `worker`, `ort` | 04, 07 |
| `MoritzLaurer/mDeBERTa-v3-base-xnli-multilingual-nli-2mil7` (MIT †), fine-tuned | S5 NLI verifier | `worker`, `ort` | 04, 07 |
| `Helsinki-NLP/opus-mt-<lang>-en`, `opus-mt-mul-en` (CC-BY 4.0) | S6 translation, display only | `worker`, `ort` (generation loop in Rust *unverified*) | 04 |
| BAAI/bge-m3, bge-reranker-v2-m3 | Embeddings, reranking (unchanged) | `embed`, `rerank`, CPU | 03, 04 |
| Qwen3-8B Q5_K_M GGUF | Offline teacher only (G-16) | `teacher`, GPU, overnight | 04, 07 |

Base weights are pinned with SHA-256 in `deploy/models.lock`; trained versions are in the model registry. Details in [model-serving.md](model-serving.md).

## Web

| Package | Line | Purpose | Owner |
|---|---|---|---|
| React | 19 | UI | 06 |
| TypeScript | 5.x | Types | 06 |
| Vite | current | Build | 06 |
| TanStack Router, TanStack Query | 1 / 5 | Routing, server state | 06 |
| Tailwind CSS | 4 | Styling | 06 |
| shadcn/ui (Radix) | current | Components | 06 |
| Cytoscape.js | 3 | Association graph | 06 |
| openapi-typescript + openapi-fetch | current | Typed API client | 06 |
| Vitest, Testing Library, Playwright | current | Tests | 06 |

## Offline / eval / training (Python is allowed only under `eval/` and `train/`)

| Tool | Purpose | Owner |
|---|---|---|
| Python 3.12, uv | Environment (`eval/`, `train/`, `bb-trainer` image) | 07 |
| PyTorch (CUDA 12.x wheel with sm_61 kernels †) | Fine-tuning the chain models, FP32 only | 07 |
| Hugging Face transformers | Base checkpoints and training loops for XLM-R, mDeBERTa-v3, opus-mt | 07 |
| Hugging Face optimum | ONNX export and INT8 dynamic quantisation | 07 |
| LightGBM | Scorer training | 07 |
| onnxmltools / skl2onnx | Export to ONNX | 07 |
| scikit-learn | Isotonic calibration, metrics | 07 |
| pandas, pyarrow | Feature tables | 07 |
| k6 | Load test | 08 |

## Package installation note

This workstation routes package installs through an Artifactory setup that is not yet working. Phase 0 starts by fixing that, or by building inside containers that use public registries, before any `cargo`, `npm`, `pip` or `docker pull` is run. See [implementation-plan.md](implementation-plan.md).
