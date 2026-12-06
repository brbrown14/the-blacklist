-- 0003: the entity graph.
SET lock_timeout = '5s';

CREATE TABLE entity (
  id               uuid PRIMARY KEY,
  kind             entity_kind NOT NULL,
  canonical_name   text NOT NULL,
  name_norm        text NOT NULL,
  disambiguation   text,
  country          char(2),
  begin_year       smallint,
  end_year         smallint,
  status           entity_status NOT NULL DEFAULT 'active',
  merged_into      uuid REFERENCES entity,
  in_scope         boolean NOT NULL DEFAULT false,
  search_demand    integer NOT NULL DEFAULT 0,
  crawl_priority   real NOT NULL DEFAULT 0,
  last_crawled_at  timestamptz,
  last_analysed_at timestamptz,
  created_at       timestamptz NOT NULL DEFAULT now(),
  updated_at       timestamptz NOT NULL DEFAULT now(),
  CONSTRAINT entity_merged_ck CHECK ((status = 'merged') = (merged_into IS NOT NULL))
);
CREATE INDEX entity_kind_name_idx   ON entity (kind, name_norm);
CREATE INDEX entity_name_prefix_idx ON entity (name_norm text_pattern_ops);
CREATE INDEX entity_name_trgm_idx   ON entity USING gin (name_norm gin_trgm_ops);
CREATE INDEX entity_crawl_idx       ON entity (crawl_priority DESC) WHERE status = 'active';
CREATE INDEX entity_merged_idx      ON entity (merged_into) WHERE merged_into IS NOT NULL;
CREATE INDEX entity_scope_idx       ON entity (kind, last_analysed_at NULLS FIRST) WHERE in_scope AND status = 'active';

CREATE TABLE entity_external_id (
  entity_id   uuid NOT NULL REFERENCES entity ON DELETE CASCADE,
  source      text NOT NULL,
  external_id text NOT NULL,
  url         text,
  asserted_by text NOT NULL,
  PRIMARY KEY (source, external_id)
);
CREATE INDEX entity_external_id_entity_idx ON entity_external_id (entity_id);

CREATE TABLE entity_alias (
  id         uuid PRIMARY KEY,
  entity_id  uuid NOT NULL REFERENCES entity ON DELETE CASCADE,
  alias      text NOT NULL,
  alias_norm text NOT NULL,
  script     text,
  lang       text,
  kind       text NOT NULL DEFAULT 'alias'
             CHECK (kind IN ('primary', 'alias', 'transliteration', 'former_name', 'legal_name', 'abbreviation')),
  source     text NOT NULL,
  ambiguous  boolean NOT NULL DEFAULT false,
  UNIQUE (entity_id, alias_norm)
);
CREATE INDEX entity_alias_norm_idx      ON entity_alias (alias_norm text_pattern_ops);
CREATE INDEX entity_alias_norm_eq_idx   ON entity_alias (alias_norm);
CREATE INDEX entity_alias_norm_trgm_idx ON entity_alias USING gin (alias_norm gin_trgm_ops);

-- edge.source_doc_id gets its foreign key in 0005, when source_doc exists.
CREATE TABLE edge (
  id              uuid PRIMARY KEY,
  src_id          uuid NOT NULL REFERENCES entity,
  dst_id          uuid NOT NULL REFERENCES entity,
  kind            edge_kind NOT NULL,
  start_date      date,
  end_date        date,
  start_precision date_precision NOT NULL DEFAULT 'unknown',
  end_precision   date_precision NOT NULL DEFAULT 'unknown',
  via_release_id  uuid REFERENCES entity,
  attrs           jsonb NOT NULL DEFAULT '{}',
  source          text NOT NULL,
  source_doc_id   uuid,
  created_at      timestamptz NOT NULL DEFAULT now(),
  CONSTRAINT edge_no_self_ck CHECK (src_id <> dst_id),
  CONSTRAINT edge_split_order_ck CHECK (kind <> 'split_with' OR src_id < dst_id)
);
CREATE UNIQUE INDEX edge_unique_idx ON edge
  (src_id, dst_id, kind, COALESCE(via_release_id, '00000000-0000-0000-0000-000000000000'::uuid), source);
CREATE INDEX edge_src_idx ON edge (src_id, kind);
CREATE INDEX edge_dst_idx ON edge (dst_id, kind);
CREATE INDEX edge_via_idx ON edge (via_release_id) WHERE via_release_id IS NOT NULL;

GRANT SELECT ON entity, entity_alias TO bb_api_public;
GRANT SELECT ON entity, entity_alias, edge TO bb_trainer;
GRANT INSERT, UPDATE, DELETE ON entity, entity_alias, entity_external_id, edge TO bb_api_admin;
