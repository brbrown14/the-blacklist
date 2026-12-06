-- 0014: additions for section 03 (processing and RAG preparation).
SET lock_timeout = '5s';

-- A chunk whose vector failed validation (NaN, zero norm) three times is
-- deferred with a reason and never stored (embedding-pipeline.md, "Validation").
ALTER TABLE chunk ADD COLUMN embed_failures smallint NOT NULL DEFAULT 0;
ALTER TABLE chunk ADD COLUMN embed_note text;

-- Re-embedding on a model or input-format change writes the second column
-- (`chunk.embed` with `target = "next"`); the HNSW index on it is built by the
-- re-embed runbook, not here.
ALTER TABLE chunk ADD COLUMN embedding_next halfvec(1024);
ALTER TABLE chunk ADD COLUMN embed_model_next text;

-- The backfill sweeper reads pending chunks by lexicon hits, then ID.
CREATE INDEX chunk_backlog_prio_idx ON chunk (lexicon_hits DESC, id) WHERE embed_status = 'pending';
-- Deferred chunks are re-evaluated in ID order.
CREATE INDEX chunk_deferred_idx ON chunk (id) WHERE embed_status = 'deferred';

-- Link mentions map Wikipedia URLs to entities through the sitelink URL.
CREATE INDEX entity_external_id_url_idx ON entity_external_id (url) WHERE url IS NOT NULL;

-- Per-domain boilerplate: hashes of text blocks that appear in most of a
-- domain's generic (HTML) documents. Rebuilt by maint.boilerplate.
CREATE TABLE domain_boilerplate (
  domain     text NOT NULL REFERENCES source_domain ON DELETE CASCADE,
  block_hash bytea NOT NULL,
  share      real NOT NULL,
  PRIMARY KEY (domain, block_hash)
);

-- The admin API executes merges, undos and splits on its own connection
-- (repo::er); these are the table rights that 0001-0011 did not give it.
GRANT INSERT, UPDATE, DELETE ON chunk_relevance TO bb_api_admin;
GRANT DELETE ON crawl_state TO bb_api_admin;
GRANT UPDATE ON analysis_request TO bb_api_admin;
