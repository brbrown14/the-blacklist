# The Blacklist

Evidence-first research platform for documented extremism ties in heavy music.
The rating is derived from cited, typed claims; every claim keeps a source URL and
an archived snapshot. Human review gates the serious tiers.

This repository is the greenfield monorepo described in [`docs/`](docs/README.md).
The high-level plan is [`the-blacklist.md`](the-blacklist.md).

> Personal project, run privately until further notice (G-13). Nothing here is
> legal advice and nothing in the reference set is public.

## Layout

```
crates/          Rust workspace
  bb-core        domain types, taxonomy, config, errors, inference traits
  bb-db          sqlx pool, migrations, repositories, job queue
  bb-connectors  fetch layer, one module per source, crawl scheduler
  bb-pipeline    normalise, entity resolution, chunk, mention, embed
  bb-analysis    retrieval, S1-S6 chain, verification, graph, rules, scorer, summaries
  bb-api         axum server: public /api/v1 and admin /admin/api/v1
  bb-worker      queue consumers and the run-time chain
  bb-cli         operator CLI (seed, crawl, analyze, eval, model, ...)
web/             React 19 + TypeScript + Vite (public site and /admin console)
eval/            Python: metrics, reports, scorer training (private reference set)
train/           Python: teacher sampling, chain training, ONNX export (GPU, offline)
deploy/          Compose, images, Caddy, Authelia, Prometheus, Grafana, Garage, backups
config/          layered config plus sops-encrypted secrets
docs/            architecture and implementation specification
```

The layout, dependency rules and crate boundaries are specified in
[`docs/01-foundation-data-model/workspace-layout.md`](docs/01-foundation-data-model/workspace-layout.md).
Cross-cutting contracts live in
[`docs/00-system-architecture/`](docs/00-system-architecture/README.md).

## Prerequisites

- Rust stable (pinned by `rust-toolchain.toml`)
- Node.js 22+ and npm
- Python 3.12 with [uv](https://docs.astral.sh/uv/)
- Docker Engine + Compose v2
- NVIDIA driver branch 580 / CUDA 12.x for the GPU modes (G-05)

Package versions are pinned in `Cargo.lock`, `web/package-lock.json`,
`eval/uv.lock` and `train/uv.lock`. Host package routing must be resolved before
the first install (Phase 0, task 0.1).

## Quick start

```bash
# Rust workspace
cargo check --workspace
cargo fmt --all --check

# Web
cd web && npm install && npm run build

# Python (offline evaluation and training)
cd eval  && uv sync && uv run pytest
cd train && uv sync && uv run pytest

# Local stack (after Phase 0: images built and secrets provisioned)
docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.dev.yml up -d
```

The foundation is scaffolded; feature work follows the milestones in each
section's `docs/<section>/implementation-plan.md`.

## What not to do

- No Python outside `eval/` and `train/`.
- No third-party HTTP outside `bb-connectors` (and `bb-core::inference` clients).
- No `unsafe`.
- No secrets in environment variables, images, logs or git.
- No hand-labelling: review clicks are the only evaluation labels (G-16).
