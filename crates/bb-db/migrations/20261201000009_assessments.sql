-- 0009: assessments, the deployment setting and the publish guard.
-- The public_* views are created in 0011, once dispute exists (they need it).
SET lock_timeout = '5s';

-- reviewed_by / second_reviewed_by reference staff_user; foreign keys in 0010.
CREATE TABLE assessment (
  id                 uuid PRIMARY KEY,
  entity_id          uuid NOT NULL REFERENCES entity,
  run_id             uuid REFERENCES analysis_run,
  tier               smallint NOT NULL CHECK (tier BETWEEN 0 AND 4),
  model_tier         smallint CHECK (model_tier BETWEEN 0 AND 4),
  score              real,
  confidence         real NOT NULL CHECK (confidence BETWEEN 0 AND 1),
  features           jsonb NOT NULL DEFAULT '{}',
  rule_trace         jsonb NOT NULL DEFAULT '{}',
  summary            text,
  coverage           jsonb NOT NULL DEFAULT '{}',
  status             assessment_status NOT NULL DEFAULT 'draft',
  override_tier      smallint CHECK (override_tier BETWEEN 0 AND 4),
  override_reason    text,
  ruleset_version    text,
  scorer_version     text,
  summary_version    text,
  model_versions     jsonb NOT NULL DEFAULT '{}',
  change_cause       text CHECK (change_cause IN ('review_decision', 'disavowal', 'disavowal_contradicted',
                                                  'new_evidence', 'evidence_removed', 'association_change',
                                                  'method_change', 'dormancy_noted')),
  change_note        text,
  publish_hold       boolean NOT NULL DEFAULT false,
  withdrawn_reason   text,
  reviewed_by        uuid,
  second_reviewed_by uuid,
  published_at       timestamptz,
  superseded_at      timestamptz,
  created_at         timestamptz NOT NULL DEFAULT now(),
  updated_at         timestamptz NOT NULL DEFAULT now(),
  CONSTRAINT assessment_override_ck CHECK (override_tier IS NULL OR length(override_reason) >= 20)
);
CREATE UNIQUE INDEX assessment_published_idx ON assessment (entity_id) WHERE status = 'published';
CREATE INDEX assessment_status_idx ON assessment (status, created_at);
CREATE INDEX assessment_entity_idx ON assessment (entity_id, created_at DESC);

CREATE TABLE assessment_claim (
  assessment_id uuid NOT NULL REFERENCES assessment ON DELETE CASCADE,
  claim_id      uuid NOT NULL REFERENCES claim,
  role          text NOT NULL DEFAULT 'supporting' CHECK (role IN ('decisive', 'supporting', 'context')),
  PRIMARY KEY (assessment_id, claim_id)
);
CREATE INDEX assessment_claim_claim_idx ON assessment_claim (claim_id);

-- One row. Written only by bb_owner (`bb-cli db migrate` copies [review].mode here).
CREATE TABLE deployment_setting (
  id          boolean PRIMARY KEY DEFAULT true CHECK (id),
  review_mode text NOT NULL DEFAULT 'before' CHECK (review_mode IN ('before', 'after')),
  updated_at  timestamptz NOT NULL DEFAULT now()
);
INSERT INTO deployment_setting (id) VALUES (true);
REVOKE INSERT, UPDATE, DELETE ON deployment_setting FROM bb_worker;

-- Defence in depth: T1/T3/T4 cannot be published unreviewed in 'before' mode.
CREATE FUNCTION assessment_publish_guard() RETURNS trigger
  LANGUAGE plpgsql AS $$
DECLARE eff smallint; mode text;
BEGIN
  IF NEW.status = 'published' AND (TG_OP = 'INSERT' OR OLD.status IS DISTINCT FROM 'published'
                                   OR OLD.override_tier IS DISTINCT FROM NEW.override_tier
                                   OR OLD.tier IS DISTINCT FROM NEW.tier) THEN
    eff := COALESCE(NEW.override_tier, NEW.tier);
    IF eff IN (1, 3, 4) AND NEW.reviewed_by IS NULL THEN
      SELECT review_mode INTO mode FROM deployment_setting;
      IF COALESCE(mode, 'before') = 'before' THEN
        RAISE EXCEPTION 'assessment % (tier %) cannot be published without review', NEW.id, eff
          USING ERRCODE = 'check_violation';
      END IF;
    END IF;
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER assessment_publish_guard BEFORE INSERT OR UPDATE ON assessment
  FOR EACH ROW EXECUTE FUNCTION assessment_publish_guard();

-- 'after' -> 'before' is refused while unreviewed serious rows are public.
CREATE FUNCTION deployment_setting_guard() RETURNS trigger
  LANGUAGE plpgsql AS $$
BEGIN
  IF OLD.review_mode = 'after' AND NEW.review_mode = 'before' AND EXISTS (
       SELECT 1 FROM assessment
       WHERE status = 'published' AND reviewed_by IS NULL AND COALESCE(override_tier, tier) IN (1, 3, 4)) THEN
    RAISE EXCEPTION 'cannot switch review_mode to before: unreviewed published T1/T3/T4 assessments exist'
      USING ERRCODE = 'check_violation';
  END IF;
  NEW.updated_at := now();
  RETURN NEW;
END $$;
CREATE TRIGGER deployment_setting_guard BEFORE UPDATE ON deployment_setting
  FOR EACH ROW EXECUTE FUNCTION deployment_setting_guard();

GRANT INSERT, UPDATE ON assessment, assessment_claim TO bb_api_admin;
GRANT DELETE ON assessment_claim TO bb_api_admin;
