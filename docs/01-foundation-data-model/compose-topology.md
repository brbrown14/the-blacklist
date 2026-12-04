# Compose topology

One file, `deploy/docker-compose.yml`, plus `deploy/docker-compose.dev.yml` as an override for local development. Profiles: default (core), `obs-logs` (Loki + Alloy), `tools` (one-shot containers such as `migrate` and `backup`), `teacher` (the overnight teacher, started only in its window) and `train` (the run-to-completion `trainer`).

## Services

| Service | Image | Networks | Ports published | Memory limit | CPU | Volumes | Health check |
|---|---|---|---|---|---|---|---|
| `postgres` | `pgvector/pgvector:pg16` pinned by digest | data | none | 9 GB | — | `pgdata` | `pg_isready` |
| `objstore` | Garage, pinned | data | none | 512 MB | — | `garage-meta`, `garage-data` | `garage status` |
| `teacher` (profile `teacher`, started only in the overnight window) | `bb-llama-cuda` (built) | model | none | 3 GB | 2 | `models` (ro) | `GET /health` |
| `embed` | `bb-llama-cpu` (built) | model | none | 2 GB | 4 | `models` (ro) | `GET /health` |
| `rerank` | `bb-llama-cpu` (built) | model | none | 2 GB | 4 | `models` (ro) | `GET /health` |
| `api` | `bb-api` (built) | app, data | none | 512 MB | 2 | — | `GET /healthz` |
| `worker` | `bb-worker` (built; ONNX Runtime CUDA 12 libraries) | app, data, model, egress | none | 5 GB | 4 | `worker-tmp` | `GET /healthz` on the metrics port; reports the ONNX execution provider in use |
| `idp` | Authelia, pinned | app | none | 256 MB | — | `idp-config` (ro), `idp-data` | built-in |
| `caddy` | `bb-caddy` (Caddy + built web assets) | edge, app | 80, 443 | 256 MB | — | `caddy-data`, `caddy-config` | `GET /healthz` |
| `prometheus` | pinned | obs, app, model, data | none | 768 MB | — | `prom-data` | `/-/healthy` |
| `grafana` | pinned | obs, app | none | 384 MB | — | `grafana-data` | `/api/health` |
| `postgres-exporter`, `node-exporter`, `nvidia-exporter` | pinned | obs (+data for the first) | none | 64 MB each | — | — | — |
| `loki`, `alloy` (profile `obs-logs`) | pinned | obs | none | 512 MB, 128 MB | — | `loki-data` | `/ready` |
| `trainer` (profile `train`, run to completion) | `bb-trainer` (built: CUDA 12.x runtime, Python 3.12, PyTorch, transformers, optimum) | data | — | 5 GB (estimate) | 4 | `models` (ro), `trainer-tmp` | exits 0 |
| `migrate` (profile `tools`) | `bb-cli` | data | — | — | — | — | exits 0 |
| `backup` (profile `tools`, run by a host systemd timer) | restic + pg client | data, egress | — | 1 GB | 2 | `backup-staging` | exits 0 |

Sum of limits for always-on services: about **20.5 GB**. The GPU-mode containers come on top, one at a time: `teacher` (3 GB) overnight or `trainer` (5 GB, estimate) after it, so the peak is about **25.5 GB**, at night. The remaining ~6.5–11.5 GB is for the kernel and page cache, which Postgres and Garage rely on. No swap for the model containers.

## RAM budget against the 32 GB host

| Consumer | Budget | Setting |
|---|---|---|
| Postgres | 9 GB limit | `shared_buffers = 4GB`, `effective_cache_size = 12GB`, `work_mem = 32MB`, `maintenance_work_mem = 2GB` (HNSW builds), `max_connections = 60`, `max_parallel_maintenance_workers = 4` |
| embed + rerank | 4 GB | model files are memory-mapped; the limit covers weights plus batch buffers |
| teacher (host side, overnight only) | 3 GB | weights are on the GPU; host memory holds the mapping during load and the server |
| trainer (after the teacher window, when a retrain is due) | 5 GB (estimate) | PyTorch, CUDA context, tokenised training data for one stage. Never runs at the same time as `teacher` |
| worker | 5 GB | 3 GB as before (alias automaton, about 300–600 MB for ~3M aliases, and dump-import buffers) plus the run-time chain: CUDA context and session buffers in `inference` mode, or the **INT8 chain on the CPU, ~1.5–2 GB (estimate)** in the other modes. Sessions are created one stage at a time so the FP32 load peak stays inside the limit (*unverified*, measured in Phase 0) |
| api, caddy, idp | ~1 GB | |
| observability | ~1.5 GB | |
| objstore | 0.5 GB | |
| OS + page cache | ~10 GB | |

`maintenance_work_mem = 2GB` matters for the HNSW index: a build that does not fit in memory is far slower. At 2M `halfvec(1024)` vectors the graph is about 6 GB, so the initial bulk build is done with the setting raised to 7 GB for that session, with the `postgres` container's memory limit temporarily raised to 16 GB by a Compose override, while the model servers are stopped (runbook in `../08-ops-legal-trust/runbooks.md`); steady-state inserts do not need it.

## Networks

```mermaid
flowchart LR
  subgraph edge["edge"]
    caddy
  end
  subgraph app["app (internal)"]
    api
    idp
    worker
  end
  subgraph data["data (internal)"]
    postgres
    objstore
  end
  subgraph model["model (internal)"]
    teacher
    embed
    rerank
  end
  subgraph obs["obs (internal)"]
    prometheus
    grafana
  end
  subgraph egress["egress (outbound only)"]
    out(("internet"))
  end
  caddy --- api
  caddy --- idp
  caddy --- grafana
  api --- postgres
  api --- objstore
  worker --- postgres
  worker --- objstore
  worker --- teacher
  worker --- embed
  worker --- rerank
  worker --- out
  api -. "captcha verify only, if a third-party captcha is chosen" .- out
  prometheus --- api
  prometheus --- worker
  prometheus --- teacher
  trainer --- postgres
  trainer --- objstore
```

- `app`, `data`, `model`, `obs` are created with `internal: true`: containers on them have no route out.
- `egress` is a normal bridge network. Only `worker` and `backup` are attached (and `api` only if OD-3 chooses a third-party captcha). `teacher` and `trainer` have no route out: base weights are downloaded ahead of time into `models` and checked against `deploy/models.lock`, and nothing leaves the machine (OD-9).
- `postgres` is never published to the host in production. The dev override publishes it on `127.0.0.1:5432`.

## Volumes and disk budget (2 TB SSD)

| Volume | Contents | Budget |
|---|---|---|
| `pgdata` | Postgres | 300 GB |
| `garage-data`, `garage-meta` | Snapshots | 1 TB cap (enforced by the eviction job, not by Garage) |
| `models` | GGUF files (bge-m3, reranker, Qwen3-8B teacher) and the third-party base checkpoints for training (XLM-R-base, mDeBERTa-v3-base NLI, opus-mt) | 50 GB |
| Garage bucket `models` (inside `garage-data`, outside the snapshot cap) | Trained chain models, `models/<stage>/<version>/`: FP32 + INT8 ONNX, calibration, metrics, data manifest. About 1.4 GB per encoder version (estimate) | 100 GB; artefacts of `rejected` candidates and of `retired` versions beyond the last few per stage are pruned (the `model_version` row stays) |
| `trainer-tmp` | Tokenised datasets and checkpoints during a training run | 30 GB, cleared after each run |
| `backup-staging` | Dump before upload | 200 GB |
| `worker-tmp` | Dump downloads (MusicBrainz, Discogs, Wikidata subsets) | 150 GB, cleared after import |
| `prom-data`, `loki-data`, `grafana-data` | Observability | 30 GB (Prometheus retention 30 d, Loki 14 d) |
| Docker images and build cache | | 50 GB |
| Free | | ~90 GB |

All named volumes are bind-mounted under `/srv/blacklist/` on the host so that backup and disk-usage monitoring see plain directories.

## GPU passthrough

```yaml
x-gpu: &gpu
  deploy:
    resources:
      reservations:
        devices:
          - driver: nvidia
            count: 1
            capabilities: [gpu]

worker:  { <<: *gpu }
teacher: { <<: *gpu, profiles: [teacher] }
trainer: { <<: *gpu, profiles: [train] }
```

`worker`, `teacher` and `trainer` get the device, but only one of them uses it at a time: the **GPU mode** (`inference` → `worker`, `teacher` → `teacher`, `training` → `trainer`) held under the advisory lock `bb_gpu_exclusive` ([job-queue.md](job-queue.md), `../00-system-architecture/model-serving.md`). `nvidia-exporter` reads through the same runtime with `capabilities: [utility]`.

### VRAM budget (GTX 1080 Ti, 11 GB; estimates, measured in Phase 0)

| GPU mode | Holder | VRAM | Precision |
|---|---|---|---|
| `inference` | `worker`: S1–S5 resident (S6 as needed), ONNX Runtime CUDA | ~5–6 GB | FP32 |
| `teacher` | `teacher`: Qwen3-8B Q5_K_M, 8k context, 1 slot | ~7.1 GB | GGUF Q5_K_M |
| `training` | `trainer`: one stage at a time | up to ~10 GB | FP32 |

Never FP16 on this card (Pascal runs FP16 at 1/64 of FP32). In `teacher` and `training` mode the worker's chain runs on the CPU in INT8, so analysis continues, more slowly.

### Who starts the GPU-mode containers

No container mounts the Docker socket (hardening rule below), so the worker cannot start `teacher` or `trainer` itself. The worker's GPU scheduler decides the mode and writes it to the one-row table `gpu_mode` (`desired`, `actual`, `changed_at`) with `NOTIFY bb_gpu_mode`. A small host service, `bb-gpu-agent` (systemd, like the backup timer), listens, runs `docker compose --profile teacher up -d teacher` / `stop teacher` or `docker compose --profile train run --rm trainer <stage>`, and writes `actual` back. The worker frees or takes the CUDA sessions only after `actual` confirms the switch.

## Start order

`postgres`, `objstore` → `migrate` (one-shot, `service_completed_successfully`) → `api`, `worker` → `caddy`. `embed` and `rerank` start independently; `worker` treats a model server that is not ready as "leave that queue idle", not as a fatal error, so crawling continues while a model loads. `teacher` and `trainer` are not started by `docker compose up`; `bb-gpu-agent` starts them when the GPU scheduler asks. If the GPU or its CUDA provider is unavailable, the worker runs the chain on the CPU (INT8) and raises an alert.

## Hardening defaults for every service

`read_only: true` root filesystem with explicit `tmpfs` where needed, `cap_drop: [ALL]`, `security_opt: [no-new-privileges:true]`, non-root user, `restart: unless-stopped`, images pinned by digest, log driver with size rotation (`max-size: 50m`, `max-file: 5`). No container mounts the Docker socket.

## Dev override

- Publishes `postgres` 5432, `api` 8000, `teacher` 8080, `embed` 8081, `rerank` 8082 on `127.0.0.1`.
- `web` runs with `vite dev` on the host and proxies `/api` to `api`.
- The worker runs the chain with the CPU execution provider (INT8, or tiny fixture models in CI), so most development and all CI run without a GPU. A `teacher-stub` service (a tiny HTTP server that replays recorded teacher responses) can replace `teacher` for `teacher.label` tests.
