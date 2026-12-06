-- 0017: additions for section 07 (continuous learning).
--   train_run     the hand-off between the worker's `model.train` job and the
--                 trainer container (train/CONTRACT.md)
--   ref_band      band-level reference labels (reviewed tiers, spot-check verdicts)
--   ref_example   claim-level reference labels derived from review clicks
--   *_trainable   the only reference rows the trainer may read (train + val);
--                 the test split stays sealed behind grants
SET lock_timeout = '5s';

CREATE TABLE train_run (
  id            uuid PRIMARY KEY,
  stage         text NOT NULL CHECK (stage IN ('s1', 's2', 's3', 's4', 's5', 'scorer')),
  status        text NOT NULL DEFAULT 'requested'
                CHECK (status IN ('requested', 'running', 'succeeded', 'failed', 'skipped')),
  params        jsonb NOT NULL DEFAULT '{}',
  requested_at  timestamptz NOT NULL DEFAULT now(),
  started_at    timestamptz,
  heartbeat_at  timestamptz,
  finished_at   timestamptz,
  model_version text,
  error         text
);
-- At most one open run per stage.
CREATE UNIQUE INDEX train_run_open_idx ON train_run (stage) WHERE status IN ('requested', 'running');
CREATE INDEX train_run_stage_idx ON train_run (stage, requested_at DESC);

GRANT SELECT ON train_run TO bb_trainer;
GRANT UPDATE (status, started_at, heartbeat_at, finished_at, model_version, error) ON train_run TO bb_trainer;

CREATE TABLE ref_band (
  entity_id     uuid PRIMARY KEY REFERENCES entity ON DELETE CASCADE,
  tier          smallint NOT NULL CHECK (tier BETWEEN 0 AND 4),
  system_tier   smallint CHECK (system_tier BETWEEN 0 AND 4),
  origin        text NOT NULL CHECK (origin IN ('review', 'spot_check')),
  hard_negative boolean NOT NULL DEFAULT false,
  assessment_id uuid,
  features      jsonb NOT NULL DEFAULT '{}',
  as_of         timestamptz NOT NULL,
  updated_at    timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE ref_example (
  claim_id         uuid PRIMARY KEY REFERENCES claim ON DELETE CASCADE,
  entity_id        uuid NOT NULL REFERENCES entity ON DELETE CASCADE,
  chunk_id         uuid NOT NULL REFERENCES chunk ON DELETE CASCADE,
  lang             text NOT NULL,
  decision         text NOT NULL CHECK (decision IN ('approved', 'rejected', 'manual')),
  reason_code      text,
  labels           jsonb NOT NULL,
  inputs           jsonb NOT NULL,
  review_action_id uuid,
  as_of            timestamptz NOT NULL,
  updated_at       timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ref_example_entity_idx ON ref_example (entity_id);
CREATE INDEX ref_example_chunk_idx  ON ref_example (chunk_id, entity_id);
CREATE INDEX ref_example_as_of_idx  ON ref_example (updated_at);

-- Reference rows with their frozen split. Rows whose entity has no group yet
-- are not visible (the worker assigns the group before it writes the row).
CREATE VIEW ref_band_split AS
  SELECT b.*, g.id AS group_id, g.split
  FROM ref_band b
  JOIN ref_group_member m ON m.entity_id = b.entity_id
  JOIN ref_group g ON g.id = m.group_id;

CREATE VIEW ref_example_split AS
  SELECT e.*, g.id AS group_id, g.split
  FROM ref_example e
  JOIN ref_group_member m ON m.entity_id = e.entity_id
  JOIN ref_group g ON g.id = m.group_id;

-- The trainer sees train and val only (views run with the owner's rights).
CREATE VIEW ref_band_trainable AS
  SELECT * FROM ref_band_split WHERE split IN ('train', 'val');
CREATE VIEW ref_example_trainable AS
  SELECT * FROM ref_example_split WHERE split IN ('train', 'val');

GRANT SELECT ON ref_band_trainable, ref_example_trainable TO bb_trainer;

-- Sampling and supersession look train_label rows up by (chunk, entity).
CREATE INDEX train_label_chunk_entity_idx ON train_label (chunk_id, entity_id);
-- Retrain planning counts labels by completion time.
CREATE INDEX train_label_labelled_idx ON train_label (labelled_at) WHERE labelled_at IS NOT NULL;
