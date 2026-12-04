# Job queue

A Postgres table plus about 400 lines in `bb-db::queue`. Chosen over apalis (ADR G-04). Envelope, queues and kinds are in `../00-system-architecture/cross-cutting-contracts.md`.

## Table

```sql
CREATE TABLE job (
  id            uuid PRIMARY KEY,
  queue         text        NOT NULL,
  kind          text        NOT NULL,
  payload       jsonb       NOT NULL,
  priority      smallint    NOT NULL DEFAULT 50 CHECK (priority BETWEEN 0 AND 100),
  status        job_status  NOT NULL DEFAULT 'ready',
  run_at        timestamptz NOT NULL DEFAULT now(),
  attempts      smallint    NOT NULL DEFAULT 0,
  max_attempts  smallint    NOT NULL DEFAULT 5,
  dedup_key     text,
  locked_by     text,
  lease_until   timestamptz,
  last_error    text,
  trace_parent  text,
  created_at    timestamptz NOT NULL DEFAULT now(),
  finished_at   timestamptz
);

-- the dequeue path
CREATE INDEX job_ready_idx ON job (queue, priority DESC, run_at)
  WHERE status = 'ready';

-- one live job per dedup key
CREATE UNIQUE INDEX job_dedup_idx ON job (dedup_key)
  WHERE dedup_key IS NOT NULL AND status IN ('ready', 'running');

-- lease expiry sweep
CREATE INDEX job_running_idx ON job (lease_until) WHERE status = 'running';
```

## Lifecycle

```mermaid
stateDiagram-v2
  [*] --> ready: enqueue
  ready --> running: lease (SKIP LOCKED)
  running --> done: handler returns Done
  running --> ready: Retry (attempts < max), run_at = now + backoff
  running --> ready: lease expired (worker died)
  running --> dead: Dead, or attempts = max
  running --> failed: cancelled by operator
  dead --> ready: bb-cli jobs retry
  done --> [*]: vacuumed after 7 days
```

## Operations

### Enqueue

```sql
INSERT INTO job (id, queue, kind, payload, priority, run_at, dedup_key, max_attempts, trace_parent)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
ON CONFLICT (dedup_key) WHERE dedup_key IS NOT NULL AND status IN ('ready','running')
DO UPDATE SET priority = GREATEST(job.priority, EXCLUDED.priority),
              run_at   = LEAST(job.run_at, EXCLUDED.run_at)
WHERE job.status = 'ready';
SELECT pg_notify('bb_job', $2);
```

`enqueue` takes `&mut Transaction`, so a stage writes its rows and its follow-up job atomically. `pg_notify` is delivered on commit.

A duplicate of a job that is already `running` is dropped. Handlers that must not miss an update that arrives while they run (for example `analysis.run` when new evidence lands mid-run) re-check a watermark before finishing and re-enqueue themselves if it moved.

### Lease

```sql
WITH next AS (
  SELECT id FROM job
  WHERE queue = $1 AND status = 'ready' AND run_at <= now()
  ORDER BY priority DESC, run_at
  FOR UPDATE SKIP LOCKED
  LIMIT $2
)
UPDATE job SET status = 'running', locked_by = $3,
               lease_until = now() + $4::interval, attempts = attempts + 1
FROM next WHERE job.id = next.id
RETURNING job.*;
```

### Heartbeat, complete, retry

- A running handler extends `lease_until` every third of the lease. Lease lengths: `fetch` 2 min, `cpu` 5 min, `embed` 10 min, `analysis` 10 min, `gpu` 15 min (long `teacher.label` and `model.train` jobs heartbeat), `maint` 30 min.
- `Done` → `status = 'done', finished_at = now()`.
- `Retry { after }` → `status = 'ready', run_at = now() + after` if attempts remain, else `dead`. Default backoff: `min(30 s × 2^attempts, 6 h)` with ±20% jitter.
- `Dead { reason }` → `status = 'dead'`, `last_error = reason`. Dead jobs raise an alert and are listed by `bb-cli jobs dead`.

### Sweeper (runs every 30 s in the worker)

- `running` with `lease_until < now()` → back to `ready` (or `dead` if out of attempts).
- `done` older than 7 days → deleted in batches of 10k.

## Worker runtime

```mermaid
flowchart TB
  main["bb-worker main"] --> sup["Supervisor"]
  sup --> c1["consumer fetch ×8"]
  sup --> c2["consumer cpu ×2"]
  sup --> c3["consumer embed ×1"]
  sup --> c6["consumer analysis ×1"]
  sup --> c4["consumer gpu ×1<br/>(leases only kinds allowed in the current GPU mode)"]
  sup --> c5["consumer maint ×1"]
  sup --> sw["sweeper"]
  sup --> sch["scheduler tick (60 s)"]
  sup --> gs["GPU scheduler<br/>holds bb_gpu_exclusive"]
  ln["LISTEN bb_job"] -.->|wake| c1 & c2 & c3 & c6 & c4 & c5
```

- Each consumer loop: lease up to its free capacity → spawn handler tasks → on idle, wait for a `NOTIFY` on its queue name or 5 s, whichever is first.
- Handlers are registered by kind: `registry.register("crawl.fetch", FetchHandler::new(...))`. The trait:

```rust
#[async_trait]
pub trait JobHandler: Send + Sync {
    type Payload: DeserializeOwned + Send;
    async fn handle(&self, ctx: &JobCtx, payload: Self::Payload) -> JobOutcome;
}
```

- Graceful shutdown on SIGTERM: stop leasing, wait up to the queue's lease length for running handlers, release what is left by setting `status = 'ready'` without consuming an attempt.
- Which queues a worker process consumes is config (`BB_WORKER__QUEUES=fetch,cpu,embed,analysis,gpu,maint`), so a second process on another machine can later take `fetch` and `cpu` only. Only one process may run the GPU scheduler and the `gpu` consumer.

## Queues and GPU modes

Queue names and kinds are owned by `../00-system-architecture/cross-cutting-contracts.md`. Since G-15 the run-time chain is not a GPU-only workload, so it has its own queue:

| Queue | Concurrency | Kinds | GPU |
|---|---|---|---|
| `fetch` | 8 | `crawl.*` | no |
| `cpu` | 2 | `doc.parse`, `doc.chunk`, `er.resolve`, `assessment.score` (also builds the template summary), `assessment.publish_or_queue` | no |
| `embed` | 1 | `chunk.embed` (also runs S1 on new chunks) | S1 on whichever execution provider the GPU mode allows |
| `analysis` | 1 | `analysis.run` | GPU FP32 in `inference` mode, CPU INT8 otherwise. **Never waits for the GPU** |
| `gpu` | 1 | `teacher.label`, `model.train`, `model.evaluate` | yes, one mode at a time |
| `maint` | 1 | `maint.*`, `teacher.sample` | no |

`assessment.summarise` is retired (the summary is a template built in `assessment.score`), and so are phase batching and the `analysis.run` `stage = verify` continuation of the LLM design.

The worker's **GPU scheduler** holds the Postgres advisory lock `bb_gpu_exclusive` and keeps the card in one **GPU mode**. The `gpu` consumer adds a filter to the lease query so that it only takes kinds allowed in the current mode:

| Mode | GPU holder | `gpu` kinds leased | When |
|---|---|---|---|
| `inference` (default) | `worker` (ONNX Runtime CUDA provider) | `model.evaluate` | outside the teacher window and training |
| `teacher` | `teacher` container (llama.cpp) | `teacher.label` | overnight window (`[gpu.schedule].teacher_window`, default `01:00-07:00`) until `teacher_quota_chunks` is done |
| `training` | `trainer` container | `model.train` | after the teacher window, when `maint.retrain_plan` has queued a retrain, up to `training_max_minutes` |

```sql
-- gpu consumer: lease only what the current mode allows ($5 = e.g. '{teacher.label}')
... WHERE queue = 'gpu' AND status = 'ready' AND run_at <= now() AND kind = ANY($5) ...
```

- Switching mode means stopping or starting a container (tens of seconds). The scheduler switches only between jobs, never during one, and at most a few times a day. On a switch it writes the desired mode to `gpu_mode` with `NOTIFY bb_gpu_mode`; the host agent `bb-gpu-agent` starts or stops the container and confirms (`actual`), and only then do the worker's ONNX sessions move between the CUDA and CPU providers ([compose-topology.md](compose-topology.md)).
- The eval harness and `bb-cli gpu mode <mode>` take the same lock. While anyone else holds it, the `gpu` consumer does not lease.
- A crash of the scheduler releases the advisory lock with its connection; on restart the scheduler stops any `teacher` or `trainer` container it did not start in this process and returns to `inference`.
- Metrics: `bb_gpu_mode{mode}` (gauge, 1 for the current mode), `bb_gpu_mode_switches_total`, `bb_gpu_mode_seconds_total{mode}`.

## Priorities

0–100, higher first. Bands: 90+ staff actions, 70–89 public demand, 40–69 new evidence (e.g. `analysis.run` `trigger = new_evidence` at 45, `cross_reference` at 50), 10–39 backfill and re-extraction (`version_change` at 15), 0–9 housekeeping. Starvation is prevented by age promotion: the scheduler tick raises the priority of `ready` jobs older than 24 h by 5, up to 69, so backfill cannot overtake fresh public demand but does eventually run.

## Guarantees and limits

- **At-least-once.** Handlers must be idempotent; each section's handler spec says how (upserts, content hashes, `dedup_key` on claims).
- **Ordering** is by priority then time, not strict FIFO.
- **Throughput** needed is small (tens of jobs per second at peak during dump imports). The table is kept small by the sweeper, so `SKIP LOCKED` on the partial index stays fast. Bulk imports (MusicBrainz, Discogs dumps) do **not** create one job per record: one job streams the dump and writes rows in batches.
- **Table bloat**: `job` has heavy update churn. Set `autovacuum_vacuum_scale_factor = 0.02` and `fillfactor = 70` on it.

## Tests (against a real Postgres via testcontainers)

1. Two consumers never lease the same job (1,000 jobs, 8 consumers).
2. Duplicate enqueue raises priority and does not add a row.
3. A killed handler's job is leased again after lease expiry and `attempts` increments.
4. Retry backoff and transition to `dead` at `max_attempts`.
5. Enqueue rolls back with its transaction.
6. Priority then age ordering.
7. Graceful shutdown returns unfinished jobs without consuming attempts.
8. The `gpu` consumer never leases a kind outside the current GPU mode, and leases nothing while another holder has `bb_gpu_exclusive`.

## Metrics

`bb_job_ready{queue}`, `bb_job_running{queue}`, `bb_job_dead_total{kind}`, `bb_job_duration_seconds{kind}` (histogram), `bb_job_oldest_ready_seconds{queue}`, `bb_job_retries_total{kind}`.
