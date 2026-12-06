-- 0005: source domains and documents, crawl state, robots cache, suppression.
SET lock_timeout = '5s';

CREATE TABLE source_domain (
  domain             text PRIMARY KEY,
  reputation         reputation_tier NOT NULL DEFAULT 'unknown',
  weight             real NOT NULL DEFAULT 0.3 CHECK (weight BETWEEN 0 AND 1),
  independence_group text NOT NULL,
  min_delay_ms       integer NOT NULL DEFAULT 5000,
  strict             boolean NOT NULL DEFAULT false,
  breaker_trips      smallint NOT NULL DEFAULT 0,
  daily_cap          integer,
  blocked_until      timestamptz,
  enabled            boolean NOT NULL DEFAULT true,
  notes              text,
  updated_at         timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX source_domain_group_idx ON source_domain (independence_group);

-- uploaded_by references staff_user; the foreign key is added in 0010.
CREATE TABLE source_doc (
  id             uuid PRIMARY KEY,
  url            text NOT NULL,
  url_canonical  text NOT NULL,
  domain         text NOT NULL REFERENCES source_domain,
  connector      text NOT NULL,
  fetched_at     timestamptz NOT NULL,
  http_status    smallint NOT NULL,
  content_type   text,
  content_hash   bytea NOT NULL,
  snapshot_key   text NOT NULL,
  snapshot_bytes bigint NOT NULL,
  etag           text,
  last_modified  text,
  language       text,
  title          text,
  published_at   timestamptz,
  first_seen_at  timestamptz NOT NULL,
  robots_ok      boolean NOT NULL,
  access_basis   text NOT NULL DEFAULT 'robots'
                 CHECK (access_basis IN ('robots', 'api_terms', 'dump_licence', 'manual_upload')),
  uploaded_by    uuid,
  parse_status   text NOT NULL DEFAULT 'pending' CHECK (parse_status IN ('pending', 'parsed', 'failed', 'skipped')),
  chunk_version  smallint,
  pinned         boolean NOT NULL DEFAULT false,
  supersedes     uuid REFERENCES source_doc,
  is_latest      boolean NOT NULL DEFAULT true,
  CONSTRAINT source_doc_robots_ck CHECK (access_basis <> 'robots' OR robots_ok),
  UNIQUE (url_canonical, content_hash)
);
CREATE UNIQUE INDEX source_doc_latest_idx ON source_doc (url_canonical) WHERE is_latest;
CREATE INDEX source_doc_domain_idx   ON source_doc (domain, fetched_at);
CREATE INDEX source_doc_evict_idx    ON source_doc (fetched_at) WHERE NOT pinned;
CREATE INDEX source_doc_parse_idx    ON source_doc (parse_status) WHERE parse_status = 'pending';
CREATE INDEX source_doc_snapshot_idx ON source_doc (snapshot_key);

ALTER TABLE edge ADD CONSTRAINT edge_source_doc_fk FOREIGN KEY (source_doc_id) REFERENCES source_doc;

CREATE TABLE doc_entity (
  doc_id    uuid NOT NULL REFERENCES source_doc ON DELETE CASCADE,
  entity_id uuid NOT NULL REFERENCES entity ON DELETE CASCADE,
  relation  text NOT NULL DEFAULT 'mentions' CHECK (relation IN ('about', 'mentions')),
  PRIMARY KEY (doc_id, entity_id)
);
CREATE INDEX doc_entity_entity_idx ON doc_entity (entity_id, relation);

CREATE TABLE robots_cache (
  origin     text PRIMARY KEY,
  body       text,
  status     smallint NOT NULL,
  fetched_at timestamptz NOT NULL
);

CREATE TABLE crawl_state (
  entity_id            uuid NOT NULL REFERENCES entity ON DELETE CASCADE,
  connector            text NOT NULL,
  last_fetched_at      timestamptz,
  next_due_at          timestamptz,
  last_status          text,
  consecutive_failures smallint NOT NULL DEFAULT 0,
  gone                 boolean NOT NULL DEFAULT false,
  PRIMARY KEY (entity_id, connector)
);
CREATE INDEX crawl_state_due_idx ON crawl_state (next_due_at) WHERE next_due_at IS NOT NULL;

CREATE TABLE crawl_feed (
  id          uuid PRIMARY KEY,
  connector   text NOT NULL,
  seed        jsonb NOT NULL,
  "interval"  interval NOT NULL,
  next_due_at timestamptz,
  last_run_at timestamptz,
  last_status text,
  enabled     boolean NOT NULL DEFAULT true
);
CREATE UNIQUE INDEX crawl_feed_unique_idx ON crawl_feed (connector, md5(seed::text));
CREATE INDEX crawl_feed_due_idx ON crawl_feed (next_due_at) WHERE enabled;

-- Per-connector, per-day request counters for daily caps.
CREATE TABLE fetch_budget (
  scope text NOT NULL,           -- 'connector:<name>' or 'domain:<domain>'
  day   date NOT NULL,
  used  integer NOT NULL DEFAULT 0,
  PRIMARY KEY (scope, day)
);

-- created_by references staff_user; the foreign key is added in 0010.
CREATE TABLE suppression (
  id          uuid PRIMARY KEY,
  scope       text NOT NULL CHECK (scope IN ('entity', 'alias', 'url', 'domain')),
  match_value text NOT NULL,
  reason      text NOT NULL,
  created_by  uuid,
  created_at  timestamptz NOT NULL DEFAULT now(),
  UNIQUE (scope, match_value)
);

GRANT INSERT, UPDATE ON source_domain, source_doc, doc_entity, suppression, crawl_feed, crawl_state TO bb_api_admin;
GRANT DELETE ON suppression, doc_entity TO bb_api_admin;
