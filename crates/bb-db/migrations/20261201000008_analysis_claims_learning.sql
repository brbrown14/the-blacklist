-- 0008: analysis runs, claims, S1 relevance cache, hub degrees, learning tables.
SET lock_timeout = '5s';

CREATE TABLE analysis_run (
  id                 uuid PRIMARY KEY,
  entity_id          uuid NOT NULL REFERENCES entity,
  trigger            text NOT NULL,
  status             run_status NOT NULL DEFAULT 'queued',
  model_versions     jsonb NOT NULL DEFAULT '{}',
  hypotheses_version text,
  lexicon_version    integer,
  pipeline_version   text,
  embed_model        text,
  chunk_watermark    timestamptz,
  stats              jsonb NOT NULL DEFAULT '{}',
  error              text,
  created_at         timestamptz NOT NULL DEFAULT now(),
  started_at         timestamptz,
  finished_at        timestamptz
);
CREATE INDEX analysis_run_entity_idx ON analysis_run (entity_id, created_at DESC);
CREATE INDEX analysis_run_open_idx   ON analysis_run (status) WHERE status NOT IN ('done', 'failed');

CREATE TABLE run_chunk (
  run_id            uuid NOT NULL REFERENCES analysis_run ON DELETE CASCADE,
  chunk_id          uuid NOT NULL REFERENCES chunk ON DELETE CASCADE,
  retrieval_score   real,
  rerank_score      real,
  sources           text[] NOT NULL DEFAULT '{}',
  extracted         boolean NOT NULL DEFAULT false,
  gated_out         boolean NOT NULL DEFAULT false,
  stage_outputs     jsonb,
  provider          text CHECK (provider IN ('cuda', 'cpu')),
  injection_suspect boolean NOT NULL DEFAULT false,
  PRIMARY KEY (run_id, chunk_id)
);
CREATE INDEX run_chunk_chunk_idx ON run_chunk (chunk_id);

CREATE TABLE chunk_relevance (
  chunk_id   uuid NOT NULL REFERENCES chunk ON DELETE CASCADE,
  entity_id  uuid NOT NULL REFERENCES entity ON DELETE CASCADE,
  s1_version text NOT NULL,
  p_relevant real NOT NULL,
  provider   text NOT NULL CHECK (provider IN ('cuda', 'cpu')),
  scored_at  timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (chunk_id, entity_id, s1_version)
);
CREATE INDEX chunk_relevance_entity_idx ON chunk_relevance (entity_id, scored_at DESC);

-- reviewed_by references staff_user; the foreign key is added in 0010.
CREATE TABLE claim (
  id                  uuid PRIMARY KEY,
  run_id              uuid REFERENCES analysis_run,          -- NULL for a reviewer-authored claim
  subject_entity_id   uuid NOT NULL REFERENCES entity,
  claim_type          claim_type NOT NULL,
  polarity            claim_polarity NOT NULL,
  quote               text NOT NULL,
  quote_lang          text NOT NULL,
  translation         text,
  event_date          date,
  event_precision     date_precision NOT NULL DEFAULT 'unknown',
  effective_date      date,
  effective_precision date_precision NOT NULL DEFAULT 'unknown',
  effective_source    text NOT NULL CHECK (effective_source IN ('event', 'published', 'first_seen')),
  doc_id              uuid NOT NULL REFERENCES source_doc,
  chunk_id            uuid NOT NULL REFERENCES chunk,
  quote_start         integer NOT NULL,
  quote_end           integer NOT NULL,
  attributed_to       text,
  related_entity_id   uuid REFERENCES entity,
  extract_confidence  real,
  quote_verified      boolean NOT NULL CHECK (quote_verified),
  verdict             verdict,
  verify_scores       jsonb,
  review_status       review_status NOT NULL DEFAULT 'pending',
  reviewed_by         uuid,
  reviewed_at         timestamptz,
  review_note         text,
  public_hidden       boolean NOT NULL DEFAULT false,
  dedup_key           text NOT NULL UNIQUE,
  model_versions      jsonb NOT NULL,
  created_at          timestamptz NOT NULL DEFAULT now(),
  updated_at          timestamptz NOT NULL DEFAULT now(),
  CONSTRAINT claim_quote_range_ck CHECK (quote_start >= 0 AND quote_end > quote_start)
);
CREATE INDEX claim_subject_type_idx ON claim (subject_entity_id, claim_type);
CREATE INDEX claim_subject_date_idx ON claim (subject_entity_id, effective_date);
CREATE INDEX claim_doc_idx          ON claim (doc_id);
CREATE INDEX claim_chunk_idx        ON claim (chunk_id);
CREATE INDEX claim_related_idx      ON claim (related_entity_id) WHERE related_entity_id IS NOT NULL;
CREATE INDEX claim_pending_idx      ON claim (review_status) WHERE review_status = 'pending';

-- The one place that says which claims may be used for scoring.
CREATE VIEW usable_claim AS
  SELECT c.* FROM claim c
  WHERE c.quote_verified
    AND c.review_status <> 'rejected'
    AND (c.verdict = 'supported'
         OR (c.model_versions->>'author' = 'human' AND c.review_status = 'approved'));

CREATE TABLE entity_degree (
  entity_id uuid NOT NULL REFERENCES entity ON DELETE CASCADE,
  kind      edge_kind NOT NULL,
  degree    integer NOT NULL,
  PRIMARY KEY (entity_id, kind)
);

-- ---------------------------------------------------------------- learning

-- approved_by references staff_user; the foreign key is added in 0010.
CREATE TABLE model_version (
  id              uuid PRIMARY KEY,
  role            text NOT NULL CHECK (role IN ('s1', 's2', 's3', 's4', 's5', 's6', 'scorer')),
  version         text NOT NULL UNIQUE,
  base_checkpoint text NOT NULL,
  sha256          jsonb NOT NULL,
  artefact_prefix text NOT NULL,
  status          model_status NOT NULL DEFAULT 'candidate',
  metrics         jsonb NOT NULL DEFAULT '{}',
  data_manifest   jsonb NOT NULL DEFAULT '{}',
  teacher_version text,
  approved_by     uuid,
  created_at      timestamptz NOT NULL DEFAULT now(),
  promoted_at     timestamptz,
  retired_at      timestamptz
);
CREATE UNIQUE INDEX model_version_active_idx ON model_version (role) WHERE status = 'active';
CREATE INDEX model_version_role_idx ON model_version (role, created_at DESC);

-- The trainer may only add candidates; promotion is the worker's job.
CREATE FUNCTION model_version_trainer_guard() RETURNS trigger
  LANGUAGE plpgsql AS $$
BEGIN
  IF current_user = 'bb_trainer' THEN
    NEW.status := 'candidate';
    NEW.approved_by := NULL;
    NEW.promoted_at := NULL;
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER model_version_trainer_guard BEFORE INSERT ON model_version
  FOR EACH ROW EXECUTE FUNCTION model_version_trainer_guard();

-- superseded_by references review_action; the foreign key is added in 0010.
CREATE TABLE train_label (
  id              uuid PRIMARY KEY,
  chunk_id        uuid NOT NULL REFERENCES chunk ON DELETE CASCADE,
  entity_id       uuid NOT NULL REFERENCES entity ON DELETE CASCADE,
  card_hash       bytea NOT NULL,
  teacher_version text NOT NULL,
  stream          text NOT NULL CHECK (stream IN ('uncertainty', 'disagreement', 'coverage', 'fresh', 'random')),
  status          train_label_status NOT NULL DEFAULT 'queued',
  payload         jsonb,
  located         jsonb,
  lang            text NOT NULL,
  sampled_at      timestamptz NOT NULL DEFAULT now(),
  labelled_at     timestamptz,
  superseded_by   uuid,
  UNIQUE (chunk_id, card_hash, teacher_version)
);
CREATE INDEX train_label_status_idx ON train_label (status, sampled_at);
CREATE INDEX train_label_lang_idx   ON train_label (lang, status);
CREATE INDEX train_label_entity_idx ON train_label (entity_id);

CREATE TABLE weak_label (
  id          uuid PRIMARY KEY,
  entity_id   uuid REFERENCES entity ON DELETE CASCADE,
  chunk_id    uuid REFERENCES chunk ON DELETE CASCADE,
  source      text NOT NULL,
  signal      text NOT NULL,
  value       real NOT NULL,
  observed_at timestamptz NOT NULL DEFAULT now(),
  CONSTRAINT weak_label_target_ck CHECK ((entity_id IS NOT NULL) <> (chunk_id IS NOT NULL))
);
CREATE UNIQUE INDEX weak_label_unique_idx ON weak_label (COALESCE(entity_id, chunk_id), source, signal);
CREATE INDEX weak_label_signal_idx ON weak_label (signal, observed_at);

-- review_action_id references review_action; the foreign key is added in 0010.
-- train_label_id is a uuid (schema.md says bigint, but train_label.id is a uuid).
CREATE TABLE spot_check (
  id               uuid PRIMARY KEY,
  stream           text NOT NULL CHECK (stream IN ('random_t0', 'random_t2', 'hard_negative',
                                                   'teacher_disagreement', 'consistency_recheck')),
  entity_id        uuid REFERENCES entity ON DELETE CASCADE,
  claim_id         uuid REFERENCES claim ON DELETE CASCADE,
  train_label_id   uuid REFERENCES train_label ON DELETE CASCADE,
  issued_at        timestamptz NOT NULL DEFAULT now(),
  answered_at      timestamptz,
  answer           jsonb,
  review_action_id uuid,
  expired          boolean NOT NULL DEFAULT false,
  CONSTRAINT spot_check_target_ck CHECK (num_nonnulls(entity_id, claim_id, train_label_id) = 1)
);
CREATE INDEX spot_check_pending_idx ON spot_check (issued_at) WHERE answered_at IS NULL AND NOT expired;

CREATE TABLE ref_group (
  id          text PRIMARY KEY,
  split       text NOT NULL CHECK (split IN ('train', 'val', 'test')),
  assigned_at timestamptz NOT NULL DEFAULT now(),
  seed        bigint NOT NULL
);
CREATE TABLE ref_group_member (
  group_id  text NOT NULL REFERENCES ref_group ON DELETE CASCADE,
  entity_id uuid NOT NULL UNIQUE REFERENCES entity ON DELETE CASCADE,
  PRIMARY KEY (group_id, entity_id)
);
CREATE FUNCTION ref_group_split_frozen() RETURNS trigger
  LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.split IS DISTINCT FROM OLD.split THEN
    RAISE EXCEPTION 'ref_group.split never changes (group %)', OLD.id USING ERRCODE = 'check_violation';
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER ref_group_split_frozen BEFORE UPDATE ON ref_group
  FOR EACH ROW EXECUTE FUNCTION ref_group_split_frozen();

GRANT SELECT ON train_label, weak_label, claim, model_version, ref_group, ref_group_member, usable_claim,
                chunk_mention, chunk_relevance, analysis_run, run_chunk TO bb_trainer;
GRANT INSERT ON model_version TO bb_trainer;
GRANT INSERT, UPDATE ON claim, model_version, spot_check, train_label TO bb_api_admin;
