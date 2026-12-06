-- 0006: chunks (without the HNSW index, see 0007), mentions, the lexicon.
SET lock_timeout = '5s';

CREATE TABLE chunk (
  id           uuid PRIMARY KEY,
  doc_id       uuid NOT NULL REFERENCES source_doc ON DELETE CASCADE,
  seq          integer NOT NULL,
  heading_path text,
  text         text NOT NULL,
  lang         text NOT NULL,
  token_count  smallint NOT NULL,
  tsv          tsvector GENERATED ALWAYS AS (to_tsvector('simple', unaccent_immutable(text))) STORED,
  embedding    halfvec(1024),
  embed_model  text,
  embed_status text NOT NULL DEFAULT 'pending' CHECK (embed_status IN ('pending', 'done', 'deferred')),
  lexicon_hits smallint NOT NULL DEFAULT 0,
  created_at   timestamptz NOT NULL DEFAULT now(),
  UNIQUE (doc_id, seq)
);
CREATE INDEX chunk_tsv_idx     ON chunk USING gin (tsv);
CREATE INDEX chunk_backlog_idx ON chunk (id) WHERE embed_status = 'pending';
CREATE INDEX chunk_created_idx ON chunk (created_at);

CREATE TABLE chunk_mention (
  chunk_id   uuid NOT NULL REFERENCES chunk ON DELETE CASCADE,
  entity_id  uuid NOT NULL REFERENCES entity ON DELETE CASCADE,
  alias_id   uuid REFERENCES entity_alias ON DELETE SET NULL,
  start_byte integer NOT NULL,
  end_byte   integer NOT NULL,
  confidence real NOT NULL,
  PRIMARY KEY (chunk_id, entity_id, start_byte)
);
CREATE INDEX chunk_mention_entity_idx ON chunk_mention (entity_id, chunk_id);

-- proposed_by / updated_by reference staff_user; foreign keys are added in 0010.
CREATE TABLE lexicon_term (
  id                uuid PRIMARY KEY,
  term              text NOT NULL,
  term_norm         text NOT NULL,
  lang              text NOT NULL DEFAULT 'und',
  category          text NOT NULL CHECK (category IN ('ideology', 'symbol', 'number_code', 'org', 'scene_label',
                                                     'slur', 'disavowal_marker')),
  weight            real NOT NULL DEFAULT 1.0,
  ambiguous         boolean NOT NULL DEFAULT false,
  is_prefix         boolean NOT NULL DEFAULT false,
  notes             text,
  active            boolean NOT NULL DEFAULT true,
  lexicon_version   integer NOT NULL DEFAULT 1,
  published_version integer,
  proposed_by       uuid,
  updated_by        uuid,
  updated_at        timestamptz NOT NULL DEFAULT now(),
  UNIQUE (term_norm, lang)
);

-- The published lexicon version. Bumped when drafts are published; the
-- mention tagger reloads on NOTIFY bb_lexicon.
CREATE TABLE lexicon_state (
  id                boolean PRIMARY KEY DEFAULT true CHECK (id),
  published_version integer NOT NULL DEFAULT 0,
  updated_at        timestamptz NOT NULL DEFAULT now()
);
INSERT INTO lexicon_state (id) VALUES (true);

GRANT SELECT ON chunk TO bb_trainer;
GRANT INSERT, UPDATE, DELETE ON lexicon_term TO bb_api_admin;
GRANT UPDATE ON lexicon_state TO bb_api_admin;
GRANT INSERT, UPDATE, DELETE ON chunk_mention TO bb_api_admin;
