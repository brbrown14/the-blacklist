# 01 — Foundation and data model (P1)

Crates `bb-core`, `bb-db`, the runtime part of `bb-worker`, `bb-cli`, and `deploy/`.

## Responsibilities

- The Postgres schema and migrations.
- The job queue and the worker runtime that every other section's handlers plug into.
- Shared domain types, config loading, error types, inference traits (`ort` sessions for the run-time chain, HTTP clients for embed, rerank and the teacher).
- The model registry, teacher-label and weak-label tables (schema only; the loop itself is 07), and the GPU-mode coordination (scheduler, `gpu_mode`, `bb-gpu-agent`).
- The Compose stack: services, networks, volumes, limits.
- The admin CLI shell (sub-commands are contributed by the sections that own them).

## Not in this section

- What any job handler does (sections 02–04).
- HTTP routes (05, 06).
- Model server build and flags, chain models, GPU modes and VRAM budget (`../00-system-architecture/model-serving.md`).
- Training code under `train/` and the promotion gate (07).
- Backups, monitoring content, security policy (08). This section provides the containers; 08 says what they must do.

## Inputs and outputs

| Provides | To |
|---|---|
| Tables, views, roles | all sections |
| `bb_db::queue::{enqueue, JobHandler, JobOutcome}` | 02, 03, 04, 05, 06 |
| `bb_core::{Config, Error, ids, taxonomy, inference}` | all crates |
| Compose services and networks (incl. `teacher`, `trainer`, GPU passthrough) | all sections, 08 |
| `model_version`, `train_label`, `weak_label` tables; `analysis` and `gpu` queues with GPU modes | 03, 04, 07 |
| `bb-cli` command framework | 02, 03, 04, 07 |

## Docs

| Doc | Content |
|---|---|
| [architecture.md](architecture.md) | How the foundation pieces fit; runtime view |
| [schema.md](schema.md) | Every table, column, index, constraint, view |
| [migrations.md](migrations.md) | Rules, planned sequence, large operations |
| [job-queue.md](job-queue.md) | Queue table, SQL, worker runtime, guarantees |
| [workspace-layout.md](workspace-layout.md) | Repository tree, crate boundaries, dependency rules |
| [compose-topology.md](compose-topology.md) | Services, networks, RAM and disk budgets |
| [config-and-secrets.md](config-and-secrets.md) | Config layers, secrets, database roles |
| [tech-stack.md](tech-stack.md) | Tools owned by this section |
| [decisions.md](decisions.md) | ADRs F-01 … F-13 |
| [implementation-plan.md](implementation-plan.md) | Milestones and acceptance criteria |
