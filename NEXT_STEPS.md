# The Blacklist: next steps

**Status (2026-12-05): it builds and starts.** `cargo check --workspace` passes, the web app type-checks and builds (116 vitest tests pass), the 15 migrations apply, `bb-cli seed reference` runs, and the API serves the public site and the admin console on an empty database (`make dev`). `cargo test --workspace` has two failing unit tests (`bb-analysis` `chain::s3_claim::tests::fake_types_and_polarity`, `bb-db` `repo::review::tests::human_dedup_key_separates_polarity_and_offset`). Not yet exercised: clippy, the worker pipeline end to end, the Python packages, and anything that needs data, models or a GPU. The sections below were written before the first build; steps 1–3 and 5 of section 2 are done.

Each sub-project's own README (`deploy/README.md`, `eval/README.md`, `train/README.md`, `train/CONTRACT.md`, `crates/bb-db/migrations/README.md`) has the detail. This file is the order to do things in and the list of what is known to be unfinished or unverified.

## 1. What exists

| Area | Where | State |
|---|---|---|
| Shared types, config, inference traits, ONNX loading, fakes | `crates/bb-core` | written |
| Schema (15 migrations), queue, repositories; all SQL | `crates/bb-db` | written; SQL is runtime-checked, never executed |
| 12 source connectors, fetch gate, crawl scheduler, seeds | `crates/bb-connectors`, `deploy/seed/` | written |
| Parse, chunk, language, mentions, entity resolution, embedding | `crates/bb-pipeline` | written |
| Retrieval, chain S1–S6, verification, scoring, rules, lifecycle, teacher, learning loop, model registry | `crates/bb-analysis`, `config/*.v1.toml` | written |
| Public API, admin API, OIDC auth | `crates/bb-api` | written |
| Queue worker, GPU-mode scheduler, housekeeping | `crates/bb-worker` | written |
| Operator CLI | `crates/bb-cli` | written; some documented commands missing (section 6) |
| Public site and admin console | `web/` | written; API types are hand-written |
| Trainer | `train/` | written |
| Evaluation harness | `eval/` | written |
| Dockerfiles, Compose, Caddy, Postgres, Garage, Authelia, monitoring, backup, GPU host agent, CI | `deploy/`, `Makefile`, `.github/` | written |

## 2. First: make it build

Do these in order; each later step assumes the earlier one passes.

1. **Rust.** Install the toolchain in `rust-toolchain.toml`, then `cargo check --workspace`. There is no `Cargo.lock`; the first resolve picks versions, and several crates were used from memory. Fix crate by crate in dependency order: `bb-core`, `bb-db`, then `bb-connectors` / `bb-pipeline` / `bb-analysis`, then `bb-api`, `bb-worker`, `bb-cli`. Then `cargo clippy --workspace` (pedantic; `unwrap`/`expect` are denied outside tests) and `cargo test --workspace` for the unit tests that need no database.
2. **Database.** Start a Postgres 16 with pgvector ≥ 0.8, `pg_trgm` and `unaccent`. Role `bb_owner` must exist with `CREATEROLE` before the first migration (the dev Compose file does this). Run `bb-cli db migrate`. The migrations have never been executed, so expect SQL errors here. Then exercise every repository function at least once (the dev stack with fakes does most of it), because none of the queries were checked against the schema.
3. **Web.** `npm install` in `web/` (creates the missing `package-lock.json`), then type-check, lint and `vitest`. Regenerate the API types from the real OpenAPI document (`bb-api --openapi`) with `openapi-typescript` and replace the hand-written `web/src/shared/api/public.d.ts`; there is no admin OpenAPI generator output to do the same for `admin.d.ts`.
4. **Python.** `uv sync --extra dev` in `eval/` and `train/` (creates the missing `uv.lock` files), then `pytest` and `ruff` in each.
5. **Dev stack.** `make dev` (see `deploy/README.md` §1). It uses fake models, a stub teacher and replayed fetch fixtures, so it needs no GPU, no model files and no secrets. Then `make dev-cli ARGS="seed reference"` and `make dev-cli ARGS="staff add --oidc-sub dev-admin --role admin"`. The `seed` service in `deploy/docker-compose.dev.yml` is still behind a Compose profile from when the command did not exist; the comment there says to remove it.
6. **End to end on fakes.** Seed, crawl one fixture, let it parse / chunk / embed, `bb-cli analyze --band <id> --enqueue`, and check that an assessment appears on the public page and in the console.

## 3. Then: a real host

Follow `deploy/README.md` §2. Before that, the owner has to supply the following; nothing was invented for these.

| Item | Where |
|---|---|
| Crawler contact e-mail and URL (OD-6) | `.env`: `CRAWLER_CONTACT_EMAIL`, `CRAWLER_CONTACT_URL` |
| Host names, bind address, ACME e-mail, UTC offset, alert mail settings, backup drive path | `.env` (every `TODO(owner)` line) |
| llama.cpp version to build | `.env`: `LLAMA_CPP_REF` (the llama images do not build while it is empty) |
| Two age recipients | `.sops.yaml` |
| Every secret value, including the Garage keys and the Authelia keys | `config/secrets.enc.yaml` (from `config/secrets.example.yaml`) |
| SHA-256 of every third-party model file, and repo/file names for the GGUF and opus-mt entries | `deploy/models.lock`; also `inference.embed.sha256` / `inference.rerank.sha256` in the profile TOML |
| Image digests | every `TODO(owner): pin by digest`; `deploy/release.lock` does not exist yet |
| Authelia users | `deploy/authelia/users_database.example.yml` → data directory |
| Permission from Metal Archives and Bandcamp, and a decision on GDELT as the news search source | connectors ship disabled or unverified until decided |
| Publisher identity and contact shown on the policy pages (OD-5) | `web/src/shared/i18n/content/en.ts`, `VITE_CONTACT_EMAIL`; pages are marked as drafts |

GPU specifics that could not be checked without the card: the ONNX Runtime CUDA provider and PyTorch on a Pascal card (GTX 1080 Ti), the NVIDIA driver branch, and the nftables rule priority relative to Docker.

## 4. Decisions made where the docs were silent or in conflict

Each is a judgement call that is easy to change now and harder later.

- **Database access is runtime-checked** (`sqlx::query` + `FromRow`), not the `query!` macros, because the macros need a live database at build time. Moving to the macros is mechanical once the schema is up.
- **Teacher client** is plain `reqwest`, not `async-openai`.
- **GPU hand-over**: the worker moves the chain to the CPU *before* asking the host agent to start the teacher or trainer, not after the agent confirms.
- **`bb-cli gpu mode` / `gpu hold`** record an operator hold that the worker's scheduler obeys, because the scheduler holds the GPU lock for its whole life. With no scheduler running the CLI takes the lock itself.
- **`gpu.enabled = false`**: `model.evaluate` runs, `teacher.label` runs only with the stub teacher, `model.train` is never leased.
- **Config validation is split**: `[api]`, `[oidc]`, `[admin]` are checked only by the API (`Config::validate_api`). The deploy files still copy the OIDC and session secrets into the worker and CLI secrets files; that duplication can now be removed.
- **Model inputs** for S1/S3/S4/S5 are built by one module (`bb-analysis/src/teacher/inputs.rs`) for both training and serving. As a result the S5 premise has no target card and the S4 input has no alias markers, which the docs describe. `config/hypotheses.v1.toml` is documentation only; the hypothesis templates are embedded.
- **Subject check says "not this band"**: stored as `wrong_subject` only when the band's name is in the same sentence, otherwise dropped.
- **Review mode `after`**: a draft goes to review only when the published row was overridden, was reviewed and the tier changed, is held, or is under dispute. **A T4 result is published without a second approval in this mode**; in the admin API the two-step approval applies only when at least two active reviewers exist.
- **Person entities** are never auto-published.
- **Chain models never auto-promote.** The promotion gate's tier-churn checks need a `TierProjector` that nothing implements, so every chain candidate lands in "awaiting approval". The scorer can auto-promote.
- **Schema deviations from the data-model doc**: `claim.run_id` nullable (reviewer-authored claims); public views live in migration 0011; extra tables `fetch_budget`, `lexicon_state`, `periodic_job`, `kv_state`, `queue_pause`, `domain_boilerplate`, `train_run`, `ref_band`, `ref_example`; admin-role grants are table-level, broader than the doc's column-level grants, and migration 0014 adds write grants on `chunk_relevance`, `crawl_state`, `analysis_request` for merges. Tighten before a public deployment.
- **Rate limiting, OpenAPI and the band page shell** in the public API are hand-written, not `tower_governor`, `utoipa` and `askama`. Those dependencies, and a few others agents reported unused (`rayon`, `thiserror` in the pipeline; `chromiumoxide` optional), can be dropped.
- **Document upload** in the admin API is JSON with base64 content, not multipart.
- **Tier colours** in the web app were chosen by the implementer; the docs define none.

## 5. Known gaps

Not implemented, by area:

- **Ingestion**: MusicBrainz event pass; Bluesky deleted-post detection; dump import without `COPY` staging; Wikipedia stores the article URL, not the revision permalink. Every Metal Archives selector and the Wikidata Bluesky property are guesses.
- **Pipeline**: word-frequency lists are small starter lists for 8 languages; the `location_text` match feature; link mentions on re-tag; a tokenizer that stays missing eventually kills `doc.chunk` jobs, since retries consume attempts.
- **Analysis**: no re-crawl is scheduled for unused leads (HR-75); CUDA→CPU fallback in the middle of a job; `maint.model_prune`; `consistency_recheck` spot checks are never issued; the quote audit reports and logs but changes no rows.
- **Scorer**: `cfg.analysis.graph.hop_damping` / `hub_degree` are unused (the ruleset values win). The trainer does not implement isotonic calibration, the logistic baseline or weak band labels.
- **Trainer**: refuses to start until `deploy/models.lock` has real hashes (override: `TRAIN_ALLOW_UNLOCKED_BASE=1`); the lock file needs `config.json` entries for both base checkpoints; the 5 GB container limit may be too small to export and quantise the larger model; no pinned Pascal-capable torch wheel.
- **Public API**: `/robots.txt` exists both in the API and in `deploy/caddy/robots.txt` (Caddy serves it today); a band page view may be counted twice; no audit row for a newly opened dispute; `/sources/{doc_id}` has no "cited by" list.
- **Admin**: session rotation when another user's role changes; per-week backlog history.
- **Telemetry**: OTLP trace export is not wired; traces stay in the logs.
- **Deploy**: alerts have no route off the box until Grafana gets egress or a relay; both alert severities go to e-mail; `SiteDown` and container-memory alerts are not expressible on-box.
- **Worker**: `maint.disk_guard` shells out to `df`, so the worker image must keep coreutils.

## 6. CLI commands named in the docs that do not exist

`snapshots verify|evict`, `report monthly|transparency`, `privacy export|erase`, `import status`, `history`, `review require-all`, `secrets reencrypt-contacts`, `teacher sample`, `config schema`. `openapi export` exists as `bb-api --openapi`. The runbooks and the backup scripts call some of these (`snapshots verify`, `privacy erase`); those steps cannot be followed until the commands are written. `bb-cli eval …`: see section 11.

## 7. Where compile errors are most likely

Third-party APIs written from memory, each kept to one place:

- `ort` (ONNX Runtime) sessions and the CUDA provider: `bb-core/src/inference/onnx.rs`
- `tokenizers`, and a `tokenizer.json` for the Marian (S6) models: `bb-core/src/inference/{encode,translate}.rs`
- `object_store`: `bb-core/src/objects.rs`
- `sqlx` binds of arrays, `halfvec` and enums; `jsonb_populate_record` in journal replay: throughout `bb-db`
- `axum` 0.8 routing and `tower-http`: `bb-api`, `bb-worker/src/health.rs`
- `openidconnect` 4, `tower-sessions`, `ammonia`: `bb-api/src/auth`, `bb-api/src/admin`
- `dom_smoothie`, `lingua`: `bb-pipeline/src/{html,langdetect}.rs`
- `feed-rs`, `lopdf`, `quick-xml`, `texting_robots`, `scraper`: `bb-connectors`
- `jsonschema`: `bb-analysis/src/teacher`
- Web: TanStack Router and Query usage, openapi-fetch options, Cytoscape options, Tailwind 4 theme mapping
- Python: `torch.onnx.export` for mDeBERTa, `quantize_dynamic`, LightGBM → ONNX conversion, psycopg 3, boto3 against Garage
- Deploy: every third-party image tag, Garage 2 CLI, Authelia under a sub-path, Grafana provisioning, Loki and Alloy configs

Also unverified: that `bb_core::text::match_form` and Postgres `unaccent` normalise names identically (entity lookups depend on it).

## 8. Cross-component seams to test first

These pairs were written by different hands against a shared contract; each needs one real round trip.

- Trainer output ↔ worker loading: artefact layout, `calibration.json`, the combined hash (`bb-core/src/inference/load.rs` ↔ `train/blacklist_train/hashing.py`).
- `model.train` handler ↔ `bb-gpu-agent.py` ↔ trainer. They work together as written (the agent starts one trainer per running `model.train` job; the trainer picks up the requested `train_run` row), but the agent's header comment and `train/CONTRACT.md` describe two different triggers; make them say the same thing.
- Trainer environment: Compose passes a secrets file and config directory; `train/CONTRACT.md` names `BB_DATABASE_URL` and friends. The trainer accepts both.
- Public API ↔ web shell: the API fills the `bb:head`, `bb-bootstrap` and `bb:noscript` markers in `web/index.html`.
- Admin API ↔ admin console: the console was rewritten route by route against the Rust handlers after both existed, but the inner JSON shapes (`rule_trace`, `coverage`, `verify_scores`, the gate report) are still assumed. Section 10 lists what the console had to drop.
- `bb-cli eval` ↔ `eval/blacklist_eval/bbcli.py`: the Rust commands were written against the Python contract. Section 11 has their state.
- Dispute contact encryption: written by the public API, read by the admin API, both through `bb-api/src/contact.rs`.

## 9. Open questions for the owner

1. In review mode `after`, should T4 still require a second approval before publication?
2. Should T0 person drafts be superseded without review, as implemented?
3. Should a full alias rebuild be allowed to clear ambiguity flags that staff set by hand?
4. The seed lexicon has about 90 terms and leaves the slur category empty for reviewers. Is that the intended start?
5. Confidence bands: the console doc says 0.40 / 0.70, the public API spec says 0.5 / 0.75. Which is canonical?
6. Should reviewed T0 pages still say "automated assessment, not individually reviewed"?
7. Which channel carries paging alerts?
8. Who turns on the dump feeds, which ship disabled?

## 10. Admin console features dropped for lack of an API route

The console offers less than `docs/05-review-moderation` describes, because the admin API has no route or field for these. Each is an addition to `crates/bb-api/src/admin` plus the matching screen.

- What-if view of a candidate ruleset or model; version filters on the results map; a compact results mode above 100 rows per page.
- Dry-run preview for a source-domain weight change and for a whole lexicon publish (dry-run is per term).
- Quote highlight in the rendered snapshot; a same-name list on the entity page; an entity search route (accepting an unlinked tip needs a pasted entity ID); a single merge-candidate GET.
- Staff display names: most screens show short staff IDs, because the API returns IDs only.
- Dashboard: `t4_second_approval` and `last_backup_at` are not served.
- Model detail: `tier_changes[]` and `reviewed_disagreements` are not written by the promotion gate.
- Teacher-disagreement spot checks show the stored label as raw JSON, with no A/B options.
- Claim JSON lacks `reason_code` and `translation_flagged`, so "restore flagged translation" is offered on every machine claim and may answer 409.

## 11. `bb-cli eval`

Written in `crates/bb-cli/src/cmd/eval.rs` and `eval/*.rs`, with reads in `crates/bb-db/src/repo/eval.rs`.

| Command | State |
|---|---|
| `run` (with `--resume`, `--candidate`), `rescore`, `export-features`, `parity`, `er`, `export-schema`, `teacher` | written |
| `churn` | scorer candidates only; a chain-stage candidate fails with "not implemented" (same missing `TierProjector` as the promotion gate) |
| `import-reference` | validates and reports; imports nothing |
| `export-reference`, `freeze`, `restore` | fail with "not implemented" |

So the reference set cannot yet be exported, frozen or restored from the CLI; until those exist, the evaluation gates that need a frozen reference snapshot cannot run end to end.

Formats the implementer had to invent, to confirm against the Python side on the first real run: `eval/<set>/chunks.jsonl`, `features.jsonl`, `features.schema.json`, and the cassette `response` field (parsed JSON text, token counts null). `eval parity` needs CUDA and the GPU lock. `eval teacher` writes `train_label` rows and refuses any profile but `eval` and `dev`.
