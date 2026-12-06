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
| 0004 | `20261201000004_merge_tables.sql` |
| 0005 | `20261201000005_sources_and_crawl.sql` |
| 0006 | `20261201000006_chunks_mentions_lexicon.sql` |
| 0007 | `20261201000007_chunk_hnsw.sql` (concurrent, `-- no-transaction`) |
| 0008 | `20261201000008_analysis_claims_learning.sql` |
| 0009 | `20261201000009_assessments.sql` |
| 0010 | `20261201000010_staff_review_audit.sql` |
| 0011 | `20261201000011_public_input_and_views.sql` (also the `public_*` views and functions, which need `dispute`) |

Later files (`2026120100002x_…`) carry section-specific additions.

Ordering notes: foreign keys to `staff_user`, `review_action`, `source_doc`
and `dispute` from tables created before them are added by `ALTER TABLE` in
the migration that creates the referenced table.
