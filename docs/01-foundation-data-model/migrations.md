# Migrations

## Tooling

`sqlx migrate` with plain SQL files in `crates/bb-db/migrations/`, named `YYYYMMDDHHMMSS_<slug>.sql`. Forward-only: no down migrations. They run from the one-shot `migrate` container (`bb-cli db migrate`) as role `bb_owner`, before `api` and `worker` start.

## Rules

1. **A deployed migration is never edited.** Fix forward with a new file. CI compares checksums of existing files with the main branch.
2. **Backward compatible by one release.** The previous binary must run against the new schema, since `migrate` finishes before the new containers replace the old. That means expand → migrate data → contract across two releases:
   - add a column as nullable or with a default; backfill in a job, not in the migration, if it touches more than ~100k rows;
   - drop or rename only in a later release, after no code reads the old name.
3. **No long locks.** `CREATE INDEX CONCURRENTLY` (in its own migration file marked `-- no-transaction`), `ALTER TABLE … ADD CONSTRAINT … NOT VALID` then `VALIDATE`. `lock_timeout = '5s'` is set at the top of every migration.
4. **Enums only grow.** `ALTER TYPE … ADD VALUE` in its own migration; it cannot be used in the same transaction that adds it.
5. **`.sqlx/` is regenerated** (`cargo sqlx prepare --workspace`) in the same commit as a migration. CI runs `cargo sqlx prepare --check`.
6. **`schema.md` is updated in the same commit.** A CI job dumps the migrated schema (`pg_dump --schema-only`) and diffs the table and column list against a machine-readable block generated from `schema.md` (`xtask schema-check`).

## Planned sequence

| # | Migration | Phase |
|---|---|---|
| 0001 | Extensions (`vector`, `pg_trgm`, `unaccent`), `unaccent_immutable()`, all enum types, roles and default privileges | 0 |
| 0002 | `job` + indexes, `gpu_mode` | 0 |
| 0003 | `entity`, `entity_external_id`, `entity_alias`, `edge` | 0 |
| 0004 | `merge_candidate`, `entity_merge_log`, `entity_resolved` view | 1 |
| 0005 | `source_domain`, `source_doc` (incl. `first_seen_at`), `doc_entity`, `crawl_state` | 1 |
| 0006 | `chunk` (without the HNSW index), `chunk_mention`, `lexicon_term` | 2 |
| 0007 | HNSW index on `chunk.embedding` (`CONCURRENTLY`, after the first bulk embedding) | 2 |
| 0008 | `analysis_run`, `run_chunk`, `claim`, `usable_claim` view; `chunk_relevance`; learning tables `model_version`, `train_label`, `weak_label` (the first chain models are trained in Phase 3, so the registry must exist then) | 3 |
| 0009 | `assessment`, `assessment_claim`, publish guard trigger, `public_*` views | 3 |
| 0010 | `staff_user`, `review_action`, `audit_log` + append-only trigger | 5 |
| 0011 | `dispute`, `tip`, `analysis_request` | 6 |

Each migration also carries the accepted additions listed for it in [schema.md](schema.md) under "Additions accepted from the section designs".

No migration has been written yet, so the 2026-11-24 redesign (G-15 … G-18) is folded into the planned files above rather than added as renames: the enum is created as `verdict` (not `llm_verdict`), and `claim`, `analysis_run` and `assessment` are created with their new columns (`verdict`, `verify_scores`, `model_versions`, `effective_*`, `summary_version`, `change_cause`). Once any of these is deployed, a later change follows rule 2 (expand, then contract).

## Seed data

Reference rows (initial `source_domain` reputations, the starting lexicon) are **not** in migrations. They live in `deploy/seed/*.toml` and are applied idempotently by `bb-cli seed reference`, so they can be reviewed and changed without schema churn.

## Large operations

| Operation | How |
|---|---|
| Initial HNSW build at ~2M vectors | Runbook: stop model servers (and keep the GPU in `inference` mode with no `teacher` or `trainer` running), raise the `postgres` container limit to 16 GB with the maintenance override, `SET maintenance_work_mem = '7GB'`, `SET max_parallel_maintenance_workers = 4`, create the index, restore settings. Expect tens of minutes. |
| Re-embedding after a model change | Add `embedding_next halfvec(1024)`, backfill by job, build a second index concurrently, swap in one transaction, drop the old column in the next release. |
| Re-extraction after a model promotion | Not a migration. `maint.reextract_plan` enqueues `analysis.run` (`trigger = version_change`, priority 15); rows are restamped through normal writes, so no schema change is needed (G-17) |
| Postgres major upgrade | `pg_dump`/restore into a new volume during a maintenance window; the data set is small enough that this is simpler and safer than `pg_upgrade`. |

## Testing

- Every migration is applied to an empty database and to a copy of the previous release's schema in CI.
- `bb-db` integration tests run against a container that has had all migrations applied (testcontainers, image `pgvector/pgvector:pg16`).
