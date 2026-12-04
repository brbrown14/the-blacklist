# Cross-cutting contracts

Rules every crate and every doc follows.

## Naming

| Thing | Convention | Example |
|---|---|---|
| Crates | `bb-` prefix, kebab-case | `bb-analysis` |
| Tables | singular, snake_case | `source_doc` |
| Enum values in DB and JSON | snake_case strings | `member_of_org` |
| Compose services | short lowercase | `teacher`, `objstore` |
| Env vars | `BB_` prefix, double underscore for nesting | `BB_DATABASE__URL` |
| Job kinds | `area.verb` | `crawl.fetch` |
| Metrics | `bb_<area>_<name>_<unit>` | `bb_fetch_requests_total` |
| API paths | plural nouns, kebab-case | `/api/v1/bands/{id}/request-analysis` |

## Identifiers

- All primary keys are **UUIDv7**, generated in the application (`uuid` crate, `v7` feature), stored as Postgres `uuid`. Time-ordered keys keep B-tree inserts local, and generating them in the app means IDs exist before the insert. Exception: `audit_log.id` is `bigserial`, since its order is part of the hash chain.
- IDs are opaque in the API. Public band URLs are `/band/{id}/{slug}`; the slug is cosmetic and never looked up.
- External identifiers live in `entity_external_id (source, external_id)` with `source ∈ {mb, wikidata, discogs, ma, lastfm, bandcamp, bluesky}`.

## Tiers

Stored as `smallint` 0–4 with the meaning fixed by the source plan. Never store tier names in the database. The mapping to labels and wording is in `bb-core::taxonomy` and is exported to the web app through the OpenAPI schema.

| Value | Label | Review before publish |
|---|---|---|
| 4 | Explicit | yes, and ≥2 independent sources |
| 3 | Documented ties | yes |
| 2 | Associations / concerns | no |
| 1 | Past ties, disavowed | yes |
| 0 | No evidence found | no |

Tier order is not a simple severity scale: T1 means "was T3/T4, then disavowed". Code must not compare tiers with `<` to mean "less serious" without going through `taxonomy::severity()`.

## Time

- `timestamptz` everywhere, UTC, named `*_at`.
- Dates of real-world events can be partial. They are stored as `date` plus a `*_precision` column: `day`, `month`, `year` or `unknown`.
- Clocks: application code takes time from an injected `Clock` trait so tests and the eval harness are deterministic.

## Text

- Stored text is UTF-8, normalised to NFC. A separate NFKC + case-folded form is used only for matching (`alias_norm`, lexicon).
- Language codes are BCP 47 primary subtags (`de`, `pl`, `ru`); `und` when unknown.
- Offsets into text are **byte offsets into the stored UTF-8 chunk text**. Every quote stores `(chunk_id, quote_start, quote_end)`.

## Errors

- Libraries return `Result<T, bb_core::Error>`, a `thiserror` enum with variants `NotFound`, `Conflict`, `Invalid`, `RateLimited`, `Forbidden`, `Upstream { source, retryable }`, `Internal`.
- Binaries use `anyhow` only at the top level.
- The API returns RFC 9457 problem JSON: `{type, title, status, detail, instance, request_id}`.
- Job handlers return `JobOutcome::{Done, Retry { after }, Dead { reason }}`. A panic is caught and treated as `Retry`.

## Job envelope

One table, `job`. Full DDL and semantics are in `../01-foundation-data-model/job-queue.md`.

```json
{
  "id": "0193…",
  "queue": "analysis",
  "kind": "analysis.run",
  "payload": { "v": 1, "entity_id": "0193…", "trigger": "public_request" },
  "priority": 80,
  "run_at": "2026-11-19T12:00:00Z",
  "dedup_key": "analysis.run:0193…",
  "attempts": 0,
  "max_attempts": 5
}
```

- `payload.v` is the payload schema version. A handler must accept the current and the previous version.
- `dedup_key` is unique among jobs that are `ready` or `running`. Enqueueing a duplicate raises the existing job's priority to the higher of the two and is otherwise a no-op.
- Handlers are **idempotent**. A job may run twice after a crash.

### Queues

| Queue | Concurrency | Consumers | Kinds |
|---|---|---|---|
| `fetch` | 8 (bounded per domain by the rate limiter) | worker | `crawl.discover`, `crawl.fetch` |
| `cpu` | 2 | worker | `doc.parse`, `doc.chunk`, `er.resolve`, `assessment.score`, `assessment.publish_or_queue` |
| `embed` | 1 | worker | `chunk.embed` (also runs S1 on the batch's new chunks) |
| `analysis` | 1 | worker | `analysis.run`. Runs the chain on the GPU in `inference` mode and on the CPU (INT8) otherwise, so it never waits for the GPU |
| `gpu` | 1 | worker | `teacher.label`, `model.train`, `model.evaluate`. Each kind needs a specific GPU mode and is leased only while the scheduler is in that mode |
| `maint` | 1 | worker | `maint.*`, listed below, and `teacher.sample` |

The `gpu` queue no longer carries run-time analysis (G-15). `assessment.summarise` is retired: the summary is a template built inside `assessment.score`.

### Job kinds

| Kind | Payload | Owner | Enqueued by |
|---|---|---|---|
| `crawl.discover` | `{connector, seed}` | 02 | scheduler, cli |
| `crawl.fetch` | `{connector, ref, entity_id?}` | 02 | discover, scheduler |
| `doc.parse` | `{doc_id}` | 02 | fetch |
| `er.resolve` | `{entity_id}` or `{batch: {connector, import_id}}` | 03 | parse, dump imports |
| `doc.chunk` | `{doc_id}` | 03 | parse |
| `chunk.embed` | `{chunk_ids[], target: "current" \| "next"}` (≤64 IDs; `next` writes `embedding_next` during a re-embed) | 03 | chunk |
| `analysis.run` | `{entity_id, trigger, run_id?}`. `trigger` includes `new_evidence` (priority 45), `cross_reference` (50), `version_change` (re-extract after a promotion, 15), plus demand, review and schedule triggers. Incremental: only chunks past the watermark or with a changed stage-model version. (Phase batching and the `stage = verify` continuation are retired) | 04 | pipeline (`chunk.embed` after S1), api, scheduler, cli, `maint.reextract_plan` |
| `assessment.score` | `{entity_id, run_id?}`. Also computes `rule_trace.temporal` and builds the template summary | 04 | analysis, cli |
| ~~`assessment.summarise`~~ | retired (G-15) | — | — |
| `assessment.publish_or_queue` | `{assessment_id}` | 04/05 | score |
| `teacher.sample` | `{night}` | 07 | `maint` schedule, nightly. Picks chunks by sampling stream, writes `train_label` rows `status = queued` |
| `teacher.label` | `{train_label_ids[]}` | 07 | `teacher.sample`. Needs GPU mode `teacher` |
| `model.train` | `{stage}` | 07 | `maint.retrain_plan`, `bb-cli train <stage>`. Needs GPU mode `training`; runs the `trainer` container |
| `model.evaluate` | `{model_version}` | 07 | `model.train`. Promotion gate P1–P6. Needs GPU mode `inference` |

Payload shapes for `teacher.*` and `model.*` are illustrative; `../07-evaluation-gold-set/continuous-learning.md` owns them.

### Maintenance jobs

| Kind | Owner | Purpose |
|---|---|---|
| `maint.crawl_priority`, `maint.demand_decay`, `maint.robots_refresh`, `maint.drift_canary` | 02 | Recompute crawl priorities; decay `search_demand` nightly; refresh `robots_cache`; detect parser drift on canary pages |
| `maint.snapshot_evict`, `maint.snapshot_gc` | 02 | Enforce the 1 TB cap; remove unreferenced objects |
| `maint.mention_backfill`, `maint.embed_backfill`, `maint.lexicon_recount`, `maint.alias_automaton` | 03 | Re-tag after alias changes; drain or re-plan the embedding backlog; recount `lexicon_hits`; rebuild the gazetteer |
| `maint.entity_degree`, `maint.quote_audit`, `maint.assessment_audit`, `maint.refresh_plan` | 04 | Hub degrees; re-verify stored quotes against chunks; check invariants on published assessments; plan scheduled re-analysis (no GPU quota any more) |
| `maint.retrain_plan`, `maint.reextract_plan`, `maint.drift_report` | 07 | Schedule weekly training per stage; enqueue re-extraction after a promotion; nightly student–teacher drift metrics |
| `maint.session_gc` | 05 | Expire staff sessions |
| `maint.site_stats` | 06 | Refresh public counters |
| `maint.journal_export`, `maint.disk_guard`, `maint.queue_vacuum` | 08, 01 | Export the review journal for backup; pause fetching when disk is short; delete finished jobs |

### GPU modes

One card, three users (G-17, `model-serving.md`). The worker's GPU scheduler holds the Postgres advisory lock `bb_gpu_exclusive` and runs one **GPU mode** at a time:

| Mode | GPU holder | Jobs that may lease | Run-time chain |
|---|---|---|---|
| `inference` (default) | `worker` (`ort` CUDA provider) | `model.evaluate` | GPU FP32 |
| `teacher` (overnight window) | `teacher` container | `teacher.label` | CPU INT8 |
| `training` (after the teacher window, when a retrain is due) | `trainer` container | `model.train` | CPU INT8 |

Switching mode means starting or stopping a container. The eval harness and operator tools (`bb-cli gpu mode …`) take the same lock, so two users of the GPU cannot overlap. The CPU model servers are guarded in-process by `bb_core::inference::CpuModelGate`, which the embedding handler and the rerank call both acquire.

### Public state vocabulary

The public API reports an entity's analysis state as one of `published`, `pending`, `none` (W-01). Internal statuses are never exposed. Wording per tier lives in `config/wording.toml` with a `wording_version`; the summary templates (04) and the web app (06) both read it. The proof-of-work challenge travels in the `X-BB-Challenge` header.

## Version stamps

Every `analysis_run`, `claim`, `assessment` and `train_label` row records what produced it.

| Stamp | Format | Changes when | Consequence of a change |
|---|---|---|---|
| `embed_model` | `bge-m3@<sha256[:12]>#i<n>` (the suffix is the embedding input format, e.g. title + heading + text) | embedding model file changes | re-embed all chunks |
| `model_version` (per stage) | `<stage>@<sha256 of ONNX + calibration>[:12]`, e.g. `s3@1a2b3c4d5e6f`; stored on each claim as `model_versions` jsonb `{s1 … s6}` | a stage model is promoted (G-17) | re-extract (`analysis.run`, `trigger = version_change`): the changed stage and those after it; tier changes recorded as `method_change` |
| `teacher_version` | teacher model hash + prompt version, e.g. `qwen3-8b-q5_k_m@<sha256[:12]>/extract@3` | teacher model file, prompt or schema changes | new teacher labels carry the new stamp; old `train_label` rows are kept and stay traceable. No run-time effect |
| `summary_version` | `template@<n>`, or `human@<staff id short>` after a reviewer edit | summary templates change | rebuild summaries at the next re-score (CPU) |
| `lexicon_version` | integer | lexicon terms change | re-run retrieval for affected languages |
| `ruleset_version` | integer | hard rules change | re-score (CPU only) |
| `scorer_version` | `gbm@<sha256[:12]>` (over `scorer.onnx`, `calibration.json`, `feature_spec.json`) or `rules-only` | scorer model changes | re-score (CPU only) |
| `chunker_version` | integer | chunking rules change | re-chunk selected documents (`source_doc.chunk_version`) |
| `er_ruleset_version` | integer | entity-resolution features or thresholds change | re-evaluate pending merge candidates |
| `wording_version` | integer | per-tier wording changes | rebuild summaries (CPU) |
| `pipeline_version` | workspace semver | code release | recorded, no automatic action |

Teacher prompts live as files in `crates/bb-analysis/prompts/<family>/<n>.md`, and summary templates are versioned the same way. A change means a new file with the next number; old files are never edited, so any stored label or summary can be reproduced. Trained models are never edited either: each is a new `model_version` row with its ONNX files in the object store, and rollback is `bb-cli model activate <version>`.

## Configuration

Layering with `figment`, lowest to highest: compiled defaults → `config/default.toml` → `config/<profile>.toml` (`dev`, `prod`, `eval`, `personal`) → environment (`BB_…`) → secrets file decrypted by sops. Config is loaded once into a typed `bb_core::Config` and validated at start; an unknown key is an error. Details in `../01-foundation-data-model/config-and-secrets.md`.

## Observability contract

- Every request and every job gets a `request_id` / `job_id` span field. Jobs carry `trace_parent` in the envelope, so a trace follows a document from fetch to assessment.
- Logs are JSON to stdout. No personal data in logs beyond entity IDs. Never log fetched page bodies, contact emails or raw IP addresses.
- Each service exposes `GET /healthz` (liveness), `GET /readyz` (dependencies reachable) and `GET /metrics`.

## Public wording contract

The words shown for each tier, and the phrases that are forbidden (for example "is a Nazi band" for T2), are defined once in `../06-public-api-web/pages.md` and used by both the summary templates (`04`) and the web app (`06`). The summary validator rejects text containing a forbidden phrase for the assessment's tier.
