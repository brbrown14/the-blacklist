# Migrations

Forward-only SQL migrations, applied by `bb-cli db migrate` as role `bb_owner`.

The planned sequence and the rules (no edits after deploy, expand/contract,
`CREATE INDEX CONCURRENTLY`, `.sqlx` regeneration, `schema.md` update) are in
[`docs/01-foundation-data-model/migrations.md`](../../docs/01-foundation-data-model/migrations.md).

Files are named `YYYYMMDDHHMMSS_<slug>.sql` (sqlx convention). The numeric IDs in
the docs map to the slugs:

| Doc | File |
|---|---|
| 0001 | `20261201000001_extensions_and_enums.sql` |
| 0002 | `20261201000002_job_and_gpu_mode.sql` |
| 0003 | `20261201000003_entity_graph.sql` |
| 0004 | merge tables and `entity_resolved` |
| 0005 | sources, crawl state, suppression |
| 0006 | chunks, mentions, lexicon |
| 0007 | HNSW index (concurrent, separate file) |
| 0008 | analysis, claims, learning tables |
| 0009 | assessments and public views |
| 0010 | staff, review actions, audit log |
| 0011 | disputes, tips, analysis requests |
