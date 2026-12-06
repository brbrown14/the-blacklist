-- no-transaction
-- 0007: HNSW index on chunk.embedding. CONCURRENTLY, so it cannot run in a
-- transaction. On a populated table follow the runbook
-- (docs/01-foundation-data-model/migrations.md, "Large operations") instead of
-- letting this run with default memory settings.
CREATE INDEX CONCURRENTLY IF NOT EXISTS chunk_embedding_hnsw_idx
  ON chunk USING hnsw (embedding halfvec_cosine_ops) WITH (m = 16, ef_construction = 128);
