# Implementation plan — foundation

Milestones map to roadmap phases in `../00-system-architecture/roadmap.md`.

## M1 — Workspace and tooling (Phase 0)

| Task | Acceptance |
|---|---|
| Workspace `Cargo.toml` with shared dependency table and lints; eight crate shells | `cargo check --workspace` |
| `xtask check-deps` implementing the dependency rules | Fails when a forbidden edge is added (test with a deliberate violation) |
| `deny.toml`, `rust-toolchain.toml`, `rustfmt.toml`, `.editorconfig` | `cargo deny check` green |
| Dockerfiles for `bb-api`, `bb-worker`, `bb-cli` with cargo-chef | Images build; cold build under 15 min, warm under 3 min |

## M2 — Core types and config (Phase 0)

| Task | Acceptance |
|---|---|
| `bb-core`: ID newtypes, enums mirroring Postgres enums, `Tier` + taxonomy, `Error`, `Clock`, `VersionStamp`, text normalisation | Unit tests incl. round-trip of every enum to its string form |
| `Config` with figment layers, validation, `Secret<T>` | `bb-cli config check` prints the resolved tree with secrets masked; unknown key fails |
| Telemetry init (JSON logs, metrics endpoint) | `/metrics` served by a sample binary |
| Inference traits: `ort`-backed `SeqClassifier`, `TokenTagger`, `PairClassifier`, `Translator` (CUDA or CPU provider); HTTP clients for embed, rerank and the teacher; fakes for tests | Contract tests with tiny fixture ONNX models on the CPU provider, against `teacher-stub`, and, when available, the real servers |
| Phase 0 hardware checks: ONNX Runtime CUDA provider and PyTorch wheel run on sm_61 | One-line kernel test per runtime on the 1080 Ti passes, or the CPU fallback is recorded as the plan (G-05, G-15) |

## M3 — Database and queue (Phase 0)

| Task | Acceptance |
|---|---|
| Migrations 0001–0003 | Apply cleanly to an empty database |
| `bb-db::pool`, migration version check at start-up | Binary refuses to start on a version mismatch |
| Queue: enqueue, lease, heartbeat, complete, retry, sweeper, `LISTEN/NOTIFY` | The seven tests in [job-queue.md](job-queue.md) pass |
| Worker supervisor, handler registry, graceful shutdown | A sample handler processes 10k jobs with a forced kill mid-way and none is lost or run concurrently |
| `bb-cli jobs {list,dead,retry,cancel}` | Manual check |
| `analysis` and `gpu` queues; GPU scheduler with `bb_gpu_exclusive`, `gpu_mode` table, mode-filtered leasing; `bb-cli gpu mode <mode>` | Test 8 in [job-queue.md](job-queue.md); a `teacher.label` job is never leased in `inference` mode |
| `xtask schema-check` | Fails when `schema.md` and the migrated schema differ |

## M4 — Compose stack (Phase 0)

| Task | Acceptance |
|---|---|
| `docker-compose.yml` with core services, networks, volumes, limits, health checks; `teacher` and `trainer` profiles | `docker compose up -d` → all healthy within 3 min; `nvidia-smi` inside `worker` shows the 1080 Ti and the worker reports its ONNX execution provider |
| `bb-gpu-agent` host unit | `bb-cli gpu mode teacher` starts `teacher` and its `/health` passes; `bb-cli gpu mode inference` stops it; the worker moves its chain to CPU and back |
| Postgres config file and role creation | Roles exist with the rights in [config-and-secrets.md](config-and-secrets.md); a test connects as `bb_api_public` and fails to read `assessment` directly |
| Garage single-node bootstrap script (layout, bucket, keys) | `object_store` round-trip test passes |
| sops/age wiring | Containers start with decrypted secrets on tmpfs; nothing secret in `docker inspect` |
| Dev override with `teacher-stub`, CPU chain and replay mode | Whole stack runs on a laptop without a GPU |

## M5 — Graph schema (Phase 1)

| Task | Acceptance |
|---|---|
| Migrations 0004–0005; repos for entity, alias, external ID, edge, source | Integration tests; unique `(source, external_id)` enforced |
| Staging-table + `COPY` bulk import helper | Loads 1M rows in under 2 min on the target host |

## M6 — Text schema (Phase 2)

| Task | Acceptance |
|---|---|
| Migration 0006; repos for chunk, mention, lexicon | Integration tests |
| `HalfVector` binding; kNN query helper with `ef_search` and iterative scan | Query returns expected neighbours on a fixture set |
| Migration 0007 after first bulk embed; HNSW build runbook exercised | kNN p95 < 100 ms at 200k chunks, re-measured at 1M |

## M7 — Analysis and review schema (Phases 3, 5, 6)

| Task | Acceptance |
|---|---|
| Migrations 0008–0009 (incl. `model_version`, `train_label`, `weak_label`, `chunk_relevance`); `usable_claim` (on `verdict`), `public_*` views; publish guard trigger | Test: publishing an unreviewed tier-3 assessment fails at the database; a second `active` row for one stage is rejected; `bb_trainer` cannot set `status = 'active'` |
| Migration 0010; append-only audit trigger; hash-chain helper | Test: `UPDATE audit_log` fails; chain verifies after 10k inserts |
| Migration 0011 | — |

## Test strategy

| Level | What | Tool |
|---|---|---|
| Unit | Types, config, normalisation, backoff maths | `cargo nextest` |
| Integration | Every repo function and the queue, against real Postgres + pgvector | testcontainers |
| Migration | Apply to empty and to previous-release schema | CI job |
| Stack | Compose up, health, a job through a stub handler | CI job on the dev override |

## Risks for this section

| Risk | Mitigation |
|---|---|
| HNSW build exceeds memory at scale | Runbook with raised `maintenance_work_mem` and model servers stopped; chunk-volume filter above 5M |
| Queue table bloat | Aggressive autovacuum settings, sweeper, alert on `bb_job_oldest_ready_seconds` |
| Schema churn while sections 02–04 are built | Schema is specified up front in `schema.md`; changes go through that file first |
| Pascal support dropped by ONNX Runtime or PyTorch builds | Phase 0 kernel check; CPU INT8 inference and slower overnight CPU training are supported fallbacks (G-05 amendment) |
| RAM pressure at night (`trainer` + Postgres + chain on CPU) | Limits in [compose-topology.md](compose-topology.md); `teacher` and `trainer` never run together; measured in Phase 0 |
