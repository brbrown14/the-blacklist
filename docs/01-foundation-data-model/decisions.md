# Decisions — foundation

Global decisions G-03 (Garage), G-04 (own queue), G-07 (UUIDv7), G-08 (external ID table) and G-10 (Postgres 16) are in `../00-system-architecture/decisions.md`. The 2026-11-24 redesign (G-15 run-time chain, G-16 teacher and clicks, G-17 retrain loop, G-18 temporal tracking) is reflected in F-05 and F-11 … F-13 below.

## F-01 `halfvec(1024)` with HNSW, cosine distance

**Context.** bge-m3 gives 1024-dimensional float vectors. At 2M chunks, `vector(1024)` is ~8 GB plus a ~12 GB index, which does not fit comfortably in RAM next to everything else.
**Decision.** Store `halfvec(1024)` (16-bit floats). HNSW with `m = 16`, `ef_construction = 128`, `halfvec_cosine_ops`; `ef_search = 100` at query time.
**Consequences.** Half the memory. Recall loss from fp16 is negligible for normalised embeddings; the eval harness measures retrieval recall, so a regression would be seen.
**Reverse.** Change the column type and rebuild (re-embedding is not needed if vectors are recomputed from the stored text; hours of CPU).

## F-02 Full-text search uses the `simple` configuration

**Context.** Evidence is in about a dozen languages, often mixed within a page.
**Decision.** `to_tsvector('simple', unaccent(text))`. No stemming. Queries use translated term lists with prefix matching where a language needs it.
**Consequences.** Predictable behaviour for names, numbers and codes like "88" and "NSBM", which stemmers mangle. Lower recall on inflected forms, covered by dense retrieval and by explicit variants in the lexicon.
**Alternative rejected.** Per-language `tsvector` columns: needs reliable per-chunk language detection and one index per language.

## F-03 Mentions in a table, not an array column

**Context.** The source plan had `chunk.entity_mentions`.
**Decision.** `chunk_mention (chunk_id, entity_id, …)` with an index on `(entity_id, chunk_id)`.
**Consequences.** "All chunks mentioning entity X" is an index range scan and can be joined; entity merges re-point rows with one `UPDATE`. More rows (about 10M).

## F-04 New document version = new row

**Context.** Pages change or disappear. Claims must keep pointing at what was actually quoted.
**Decision.** `source_doc` rows are immutable once parsed. A changed body creates a new row with `supersedes`; `is_latest` marks the current one. Chunks belong to one version.
**Consequences.** Storage grows with change frequency; mitigated by eviction of unpinned old versions (their chunks cascade). Retrieval filters on `is_latest OR pinned`.

## F-05 Claims are deduplicated by content, and review decisions survive re-runs

**Context.** The same page is analysed many times as the stage models improve (G-17: every promotion re-extracts the corpus). Reviewers must not have to re-approve the same quote.
**Decision.** `claim.dedup_key = sha256(subject, claim_type, doc_id, normalised quote)` is unique. A re-run that produces the same key updates nothing but the `run_id` link (through `run_chunk` and the assessment's claim list).
**Consequences.** A change of `claim_type` for the same quote is a new claim, which is correct: it is a different assertion and needs review. A re-extraction after a promotion may restamp `model_versions`, `verdict` and `verify_scores` on a **pending** row, never on a reviewed one.

## F-06 Two database roles for the API

**Context.** The public surface will be attacked.
**Decision.** Separate pools for `bb_api_public` and `bb_api_admin`. Public handlers physically cannot read drafts or write review state.
**Consequences.** Slightly more connections. A class of bugs becomes impossible.

## F-07 Publish rule enforced in the database as well

**Context.** Publishing an unreviewed T3/T4 is the worst failure the system has.
**Decision.** A trigger rejects `status = 'published'` for effective tier 1, 3 or 4 without `reviewed_by`. The application checks first and gives a proper error; the trigger is the backstop.
**Consequences.** One piece of business logic in SQL, tested in `bb-db` integration tests.
**Amended by G-14.** The trigger reads `deployment_setting.review_mode`. In `after` mode (personal profile) it allows unreviewed T1/T3/T4 to be published; in `before` mode it behaves as above. Changing the row from `after` to `before` is itself rejected by a trigger while any published T1/T3/T4 row has `reviewed_by IS NULL`. Only the migration role can write the table.

## F-08 `time` crate, not `chrono`

**Decision.** `time` 0.3 everywhere. Minor, but mixing the two is a recurring source of friction, so it is fixed here.

## F-09 No ORM, no query builder outside two modules

**Decision.** `sqlx::query!` macros with literal SQL. `QueryBuilder` only for search and retrieval, where the shape is dynamic.
**Consequences.** Every query is visible and checked at compile time. More boilerplate for simple CRUD.

## F-10 Bulk dumps are streamed by a single job

**Context.** MusicBrainz, Discogs and Wikidata dumps hold millions of records.
**Decision.** One `crawl.discover` job per dump streams the file and writes with `COPY` into staging tables, then merges. No job per record.
**Consequences.** The queue stays small. The import job checkpoints its file offset in `payload` so a retry resumes.

## F-11 Model registry and training data live in Postgres; artefacts in the object store

**Context.** G-15 replaces the run-time LLM with six fine-tuned models that are retrained weekly and promoted behind a gate (G-17). Every claim must say which model versions produced it, and a promotion must be reversible.
**Decision.** Tables `model_version` (registry: role, version, SHA-256, `status` candidate | active | retired | rejected, metrics, data manifest), `train_label` (teacher labels) and `weak_label`, specified in [schema.md](schema.md). ONNX files, calibration and manifests go to the object store under `models/<stage>/<version>/`, never overwritten. A partial unique index allows one `active` row per stage. Claims, runs and assessments carry `model_versions jsonb` (`s1` … `s6`) instead of `llm_model` + `prompt_version`.
**Consequences.** Any result can be traced to exact model files and training data; rollback is a status change. The trainer gets its own database role that can add candidates but not promote them. Model artefacts need a disk budget and pruning (compose-topology.md).
**Reverse.** A file-based registry in the object store alone would work, but would lose the foreign-key-like link from claims to versions and the one-active guarantee.

## F-12 GPU modes are coordinated through Postgres and a host agent, not the Docker socket

**Context.** One GTX 1080 Ti is shared by run-time inference, the overnight teacher and training (`../00-system-architecture/model-serving.md`). Mode switches start and stop containers, but no container may mount the Docker socket (hardening rule, 08 security E2).
**Decision.** The worker's GPU scheduler holds the advisory lock `bb_gpu_exclusive`, decides the mode and writes it to the one-row `gpu_mode` table with `NOTIFY bb_gpu_mode`. A host systemd service `bb-gpu-agent` starts or stops `teacher` and `trainer` with `docker compose` and reports back. `analysis.run` has its own `analysis` queue that runs on the CPU (INT8) whenever the GPU is not in `inference` mode, so analysis never waits; the `gpu` queue carries only `teacher.label`, `model.train` and `model.evaluate`, each leased only in its mode.
**Consequences.** One more small host component to install and monitor. The worker image needs the CUDA runtime and GPU passthrough.
**Reverse.** If the host agent proves fragile, run `teacher` always-on with a short idle unload, at the cost of VRAM contention with the chain.

## F-13 Temporal data needed by G-18 is stored, not recomputed from logs

**Context.** Event-driven re-analysis, the evidence timeline and public tier history (G-18, `../04-analysis-engine/temporal-tracking.md`) need dates and causes that the original schema did not keep.
**Decision.** Add `source_doc.first_seen_at`, `chunk.created_at`, `claim.effective_date` / `effective_precision` / `effective_source`, `analysis_run.chunk_watermark`, `assessment.change_cause` / `change_note`, and the `chunk_relevance` table (S1 scores computed at embed time). The temporal block itself stays inside `assessment.rule_trace`.
**Consequences.** Tier history is a query over `assessment` rows, not a reconstruction. Dormancy is stored only as data in the trace and never feeds the tier (OD-10).
**Reverse.** Columns can be dropped through the normal expand/contract path.
