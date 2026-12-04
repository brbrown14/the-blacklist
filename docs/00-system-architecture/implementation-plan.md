# Implementation plan — Phase 0 and cross-section build order

Each section has its own `implementation-plan.md`. This one covers Phase 0 and the order in which the sections' milestones interleave.

## Phase 0 tasks

| # | Task | Acceptance | Section doc |
|---|---|---|---|
| 0.1 | Resolve package routing on the workstation (Artifactory credentials) or decide that builds run in containers against public registries | A `cargo fetch` and an `npm ci` succeed by the agreed route | — |
| 0.2 | `git init`, licence choice, `.gitignore`, `README`, `CODEOWNERS`; move this `docs/` tree in | Repo builds an empty workspace | 01 `workspace-layout.md` |
| 0.3 | Cargo workspace with the eight crates as empty shells; `rust-toolchain.toml`; `cargo-deny`, clippy, rustfmt config | `cargo check --workspace` green; dependency-rule check green | 01 |
| 0.4 | Host: install driver 580, hold the package, install nvidia-container-toolkit | `nvidia-smi` works on host and in a test container, and inside `worker`, `teacher` and `trainer` | [model-serving.md](model-serving.md) |
| 0.5 | Build `bb-llama-cuda` and `bb-llama-cpu` images from a pinned llama.cpp tag; build `bb-worker` with ONNX Runtime CUDA 12 libraries and `bb-trainer` (Python 3.12, uv, pinned PyTorch, transformers, optimum) | Images build reproducibly; tags and wheel versions recorded | [model-serving.md](model-serving.md) |
| 0.5a | **sm_61 checks** (G-05, G-15): a one-line kernel test on the 1080 Ti for (a) the ONNX Runtime CUDA provider bundled with the pinned `ort`, and (b) the pinned PyTorch CUDA 12.x wheel | Each marked verified, or the fallback chosen and recorded: pin an older build, build from source, or CPU (INT8 inference / overnight CPU training) | [model-serving.md](model-serving.md) |
| 0.5b | **FP16 avoidance**: export a stock xlm-roberta-base to ONNX FP32 and INT8 (optimum); run it in `worker` with the CUDA provider (FP32) and the CPU provider (INT8) | No FP16 graph, provider option or autocast anywhere in `bb-worker` or `train/` config; FP32 GPU and INT8 CPU outputs agree on a sample; a CI check rejects FP16 ONNX files | [model-serving.md](model-serving.md) |
| 0.6 | Download models (GGUF for teacher, embed and rerank; base checkpoints for S1–S6), write `deploy/models.lock` with SHA-256 | Hashes verified on start | [model-serving.md](model-serving.md) |
| 0.7 | **Verify the unverified items**: teacher thinking switch and `json_schema` response format on `/v1/chat/completions`, `/v1/embeddings` pooling, `/v1/rerank` route and flag, the opus-mt generation loop in Rust (`ort` encoder-decoder), GPU mode switching (start/stop `teacher` and `trainer` under `bb_gpu_exclusive`) | Each item marked verified or replaced in `model-serving.md` | [model-serving.md](model-serving.md) |
| 0.8 | Measure: VRAM per GPU mode, chain latency per stage (GPU FP32 and CPU INT8), teacher seconds per chunk, embedding chunks/s, rerank pairs/s | Numbers written into `model-serving.md`; throughput and nightly teacher-capacity estimates revised | [model-serving.md](model-serving.md) |
| 0.9 | Compose file with all core services, networks, volumes, limits, health checks | `docker compose up -d` → all healthy | 01 `compose-topology.md` |
| 0.10 | First migrations (extensions, enums, `job`, `entity*`) and the queue with tests | Queue test suite green against a real Postgres | 01 `schema.md`, `job-queue.md` |
| 0.11 | Config loading, secrets with sops/age | `bb-cli config check` prints the resolved config with secrets redacted | 01 `config-and-secrets.md` |
| 0.12 | CI: fmt, clippy, tests, `sqlx prepare --check`, `cargo deny`, docs link check | Pipeline green | 08 |
| 0.13 | Backup job and one restore | Restore of Postgres + objects into a scratch stack succeeds | 08 `backup-dr.md` |
| 0.14 | Prometheus + Grafana with the host, Postgres, GPU (including current GPU mode), chain and llama-server dashboards | Dashboards show live data | 08 `observability.md` |
| 0.15 | Pin every version in [tech-stack.md](tech-stack.md) | No † left in the table | [tech-stack.md](tech-stack.md) |

## Cross-section build order

```mermaid
gantt
  dateFormat  YYYY-MM-DD
  axisFormat  W%W
  title Section milestones by phase (indicative)
  section 01 Foundation
  Workspace, schema v1, queue, Compose      :f1, 2026-12-01, 7d
  Schema v2 (docs, chunks)                  :f2, after f1, 7d
  Schema v3 (claims, assessments, review)   :f3, 2027-01-05, 7d
  section 02 Ingestion
  Fetch layer + MusicBrainz, Wikidata, Discogs :i1, after f1, 21d
  Wikipedia, Metal Archives, news, watchdog    :i2, after i1, 21d
  Bluesky, Reddit, Last.fm, Bandcamp           :i3, 2027-03-15, 14d
  section 03 Processing
  Entity resolution                         :p1, after f1, 21d
  Normalise, chunk, mention, embed          :p2, after p1, 14d
  section 04 Analysis
  Retrieval + chain (S1–S6) + verification  :a1, after e0, 14d
  Graph, rules, template summary, temporal  :a2, after a1, 10d
  ONNX scorer integration                   :a3, after e2, 7d
  section 07 Evaluation and learning
  Teacher sampling + labelling (nightly)    :e1, after p2, 60d
  First chain models from teacher labels    :e0, after p2, 14d
  Harness, registry, promotion gate, scorer :e2, after a2, 14d
  section 05 Review
  Auth, queues, console                     :r1, after a2, 21d
  section 06 Public
  API + web                                 :w1, after r1, 21d
  section 08 Ops and legal
  Backups, observability (phase 0)          :o1, 2026-12-01, 7d
  Legal review                              :o2, after a1, 60d
  Load test, DR drill, launch               :o3, after w1, 21d
```

## Definition of done (applies to every task in every section)

- Code has tests at the level the section's plan names (unit, integration against real Postgres, or end-to-end).
- New tables and columns are in a migration and in `01/schema.md`.
- New job kinds, config keys and metrics are in the contracts doc or the section doc.
- A new or changed stage model goes through the promotion gate and gets a `model_version` row; Python only under `eval/` and `train/`.
- No new outbound network destination without an entry in `02/sources/` or `08/security.md`.
- `cargo clippy -- -D warnings` and `cargo deny check` pass.
