# Workspace layout

```
blacklist/
  Cargo.toml                 workspace, shared dependency versions, lints
  rust-toolchain.toml        pinned stable toolchain
  deny.toml                  cargo-deny: licences, advisories, bans
  .sqlx/                     offline query metadata (committed)
  config/
    default.toml  dev.toml  prod.toml  eval.toml  personal.toml
    hypotheses.v<n>.toml     S5 hypothesis templates per claim_type (new file per version)
    summary_templates.v<n>.toml   summary sentence templates (summary_version = template@<n>)
    wording.toml             per-tier wording contract (shared with web)
    secrets.enc.yaml         sops-encrypted
  crates/
    bb-core/
      src/{lib,config,error,ids,taxonomy,time,text,telemetry}.rs
      src/inference/{mod,onnx,classify,tag,pair,translate,embed,rerank,teacher}.rs
                             ort sessions (CUDA/CPU provider by GPU mode), embed/rerank HTTP clients, teacher client
    bb-db/
      migrations/            sqlx migrations, forward-only
      src/{lib,pool,queue}.rs
      src/repo/{entity,alias,edge,source,chunk,claim,assessment,review,audit}.rs
    bb-connectors/
      src/fetch/             robots, rate limit, snapshot, client
      src/sources/           one module per source
      src/scheduler.rs
    bb-pipeline/
      src/{normalize,langdetect,chunk,mention,embed}.rs
      src/er/                entity resolution
    bb-analysis/
      prompts/<family>/<n>.md   teacher prompts only (extract, verify); no run-time prompts
      schemas/               teacher JSON schemas generated from Rust types (checked in, diffed in CI)
      src/{retrieve,graph,features,rules,scorer,lifecycle,temporal}.rs
      src/chain/{mod,card,s1_relevance,s2_spans,s3_claim,s4_subject,s5_verify,s6_translate,dates}.rs
                             run-time chain (G-15); each stage wraps a bb-core::inference trait
      src/verify.rs          Gate 1 locator (invariant check; near-miss repair for teacher quotes)
      src/summary.rs         template assembly + validator (called from assessment.score)
      src/teacher/{sample,label}.rs   teacher.sample / teacher.label handlers
      src/registry.rs        model_version loading, promotion, NOTIFY model_promoted
    bb-api/
      src/{main,state,error,openapi}.rs
      src/public/            routers and handlers for /api/v1
      src/admin/             routers and handlers for /admin/api/v1
      src/auth/              OIDC, sessions, permissions
    bb-worker/
      src/{main,registry,supervisor}.rs
    bb-cli/
      src/{main}.rs  src/cmd/{seed,crawl,analyze,rescore,jobs,eval,config,audit,gpu,train,model}.rs
  web/                       React app (public site and /admin)
  eval/                      reference-set export (from review clicks), eval harness, reports (Python allowed)
  train/                     Python (uv): teacher sampling helpers, weak-signal vote (weak.py),
                             fine-tuning per stage, ONNX export (FP32 + INT8), calibration;
                             runs in the trainer container, never in the run-time path
  deploy/
    docker-compose.yml  docker-compose.dev.yml
    images/{llama-cuda,llama-cpu,api,worker,trainer,caddy}/Dockerfile
    gpu-agent/               host systemd unit that starts/stops teacher and trainer (compose-topology.md)
    models.lock              repository, file and SHA-256 of every third-party model file (base checkpoints, GGUF)
    caddy/Caddyfile  authelia/  prometheus/  grafana/  garage/
    backup/
  docs/                      this tree
```

## Dependency rules

```mermaid
flowchart BT
  core["bb-core"]
  db["bb-db"] --> core
  conn["bb-connectors"] --> db
  pipe["bb-pipeline"] --> db
  ana["bb-analysis"] --> db
  api["bb-api"] --> db
  worker["bb-worker"] --> conn & pipe & ana
  cli["bb-cli"] --> conn & pipe & ana
```

| Rule | Check |
|---|---|
| `bb-core` depends on no other workspace crate | `cargo metadata` script in CI (`xtask check-deps`) |
| `bb-connectors`, `bb-pipeline`, `bb-analysis` do not depend on each other | same |
| `bb-api` depends only on `bb-core` and `bb-db` | same |
| SQL appears only in `bb-db` | `sqlx` is a dependency of `bb-db` only; other crates cannot name it |
| `reqwest` to third parties only in `bb-connectors` | `reqwest` is a dependency of `bb-connectors` and `bb-core::inference` only; `bb-core`'s client refuses any host not listed in `[inference.*].base_url` or `[teacher].base_url` |
| No `unsafe` | `#![forbid(unsafe_code)]` in every crate |
| Python only under `eval/` and `train/` | CI checks that no `*.py` exists elsewhere and that no Rust crate shells out to Python (the S6 Python sidecar fallback in `model-serving.md`, if ever needed, would be an explicit exception recorded as an ADR) |
| `ort` only in `bb-core::inference` | same `cargo metadata` check; other crates use the inference traits |

## What goes in `bb-core`

Types that more than one crate needs and that have no I/O: IDs (`EntityId`, `DocId`, … newtypes over `Uuid`), enums that mirror the Postgres enums, `Tier` and the taxonomy functions, `VersionStamp`, `Config`, `Error`, the `Clock` trait, text normalisation (`nfc`, `match_form`), and the inference traits and HTTP clients.

## What goes in `bb-db`

- One `repo` module per aggregate, exposing functions that take `&mut PgConnection` (so callers choose pool or transaction).
- Row structs with `sqlx::FromRow`; conversion to `bb-core` domain types happens here.
- All queries use `sqlx::query!`/`query_as!` (checked at compile time against `.sqlx/`). Dynamic SQL is allowed only in `repo::search` and the retrieval query builder, with `QueryBuilder` and bound parameters.
- The queue.

## Build artefacts

| Image | Contents | Base |
|---|---|---|
| `bb-api` | `bb-api` binary | distroless `cc` |
| `bb-worker` | `bb-worker` binary, bge-m3 `tokenizer.json`, ONNX Runtime shared library with the CUDA 12 provider (sm_61 kernels, *unverified*), scorer model. Chain models are fetched from the `models` bucket at start-up, not baked in | `nvidia/cuda:12.x-runtime` (Debian/Ubuntu slim; Chromium only if the headless feature is enabled) |
| `bb-trainer` | `train/` + Python 3.12, uv lockfile, pinned PyTorch (CUDA 12.x wheel with sm_61), transformers, optimum | `nvidia/cuda:12.x-runtime` |
| `bb-cli` | `bb-cli` binary + migrations | distroless `cc` |
| `bb-caddy` | Caddy + `web/dist` | caddy |

Rust images are built with `cargo-chef` layers for caching and `SQLX_OFFLINE=true`.

## Lints and style

Workspace-level in `Cargo.toml`: `clippy::pedantic` as warnings with a short allow-list, `clippy::unwrap_used` and `clippy::expect_used` denied outside tests, `missing_docs` warned on public items of library crates. `rustfmt` defaults.
