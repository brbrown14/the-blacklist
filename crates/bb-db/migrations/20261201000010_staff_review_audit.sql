-- 0010: staff, review actions, the append-only audit log, sessions, and the
-- staff foreign keys of earlier tables.
SET lock_timeout = '5s';

CREATE TABLE staff_user (
  id            uuid PRIMARY KEY,
  oidc_sub      text NOT NULL UNIQUE,
  email         text,
  display_name  text,
  role          staff_role NOT NULL DEFAULT 'viewer',
  active        boolean NOT NULL DEFAULT true,
  created_at    timestamptz NOT NULL DEFAULT now(),
  updated_at    timestamptz NOT NULL DEFAULT now(),
  last_login_at timestamptz
);
REVOKE INSERT, UPDATE, DELETE ON staff_user FROM bb_worker;
GRANT INSERT, UPDATE ON staff_user TO bb_api_admin;

-- dispute_id references dispute; the foreign key is added in 0011.
CREATE TABLE review_action (
  id          uuid PRIMARY KEY,
  actor_id    uuid NOT NULL REFERENCES staff_user,
  action      text NOT NULL,
  target_type text NOT NULL,
  target_id   uuid,
  reason      text,
  before      jsonb,
  after       jsonb,
  dispute_id  uuid,
  at          timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX review_action_target_idx ON review_action (target_type, target_id, at DESC);
CREATE INDEX review_action_actor_idx  ON review_action (actor_id, at DESC);
CREATE INDEX review_action_at_idx     ON review_action (at);
GRANT INSERT ON review_action TO bb_api_admin;
GRANT SELECT ON review_action TO bb_trainer;

CREATE TABLE review_claim_lock (
  entity_id     uuid PRIMARY KEY REFERENCES entity ON DELETE CASCADE,
  staff_user_id uuid NOT NULL REFERENCES staff_user,
  locked_until  timestamptz NOT NULL
);
GRANT INSERT, UPDATE, DELETE ON review_claim_lock TO bb_api_admin;

CREATE TABLE audit_log (
  id          bigserial PRIMARY KEY,
  at          timestamptz NOT NULL DEFAULT now(),
  actor       text NOT NULL,
  action      text NOT NULL,
  target_type text,
  target_id   text,
  payload     jsonb NOT NULL DEFAULT '{}',
  prev_hash   bytea NOT NULL,
  hash        bytea NOT NULL
);
CREATE INDEX audit_log_target_idx ON audit_log (target_type, target_id, id);
CREATE INDEX audit_log_at_idx     ON audit_log (at);

CREATE FUNCTION audit_log_append_only() RETURNS trigger
  LANGUAGE plpgsql AS $$
BEGIN
  RAISE EXCEPTION 'audit_log is append-only' USING ERRCODE = 'insufficient_privilege';
END $$;
CREATE TRIGGER audit_log_no_change BEFORE UPDATE OR DELETE ON audit_log
  FOR EACH ROW EXECUTE FUNCTION audit_log_append_only();
CREATE TRIGGER audit_log_no_truncate BEFORE TRUNCATE ON audit_log
  FOR EACH STATEMENT EXECUTE FUNCTION audit_log_append_only();
REVOKE UPDATE, DELETE, TRUNCATE ON audit_log FROM bb_worker;
GRANT INSERT ON audit_log TO bb_api_admin;

-- Session table of tower-sessions-sqlx-store (same DDL as its own migrate()),
-- created here so that bb_api_admin needs no DDL rights.
CREATE SCHEMA IF NOT EXISTS tower_sessions;
CREATE TABLE IF NOT EXISTS tower_sessions.session (
  id          text PRIMARY KEY NOT NULL,
  data        bytea NOT NULL,
  expiry_date timestamptz NOT NULL
);
GRANT USAGE ON SCHEMA tower_sessions TO bb_api_admin;
GRANT SELECT, INSERT, UPDATE, DELETE ON tower_sessions.session TO bb_api_admin;

-- Staff foreign keys of tables created earlier.
ALTER TABLE merge_candidate ADD CONSTRAINT merge_candidate_decided_by_fk FOREIGN KEY (decided_by) REFERENCES staff_user;
ALTER TABLE source_doc      ADD CONSTRAINT source_doc_uploaded_by_fk     FOREIGN KEY (uploaded_by) REFERENCES staff_user;
ALTER TABLE suppression     ADD CONSTRAINT suppression_created_by_fk     FOREIGN KEY (created_by) REFERENCES staff_user;
ALTER TABLE lexicon_term    ADD CONSTRAINT lexicon_term_proposed_by_fk   FOREIGN KEY (proposed_by) REFERENCES staff_user;
ALTER TABLE lexicon_term    ADD CONSTRAINT lexicon_term_updated_by_fk    FOREIGN KEY (updated_by) REFERENCES staff_user;
ALTER TABLE claim           ADD CONSTRAINT claim_reviewed_by_fk          FOREIGN KEY (reviewed_by) REFERENCES staff_user;
ALTER TABLE model_version   ADD CONSTRAINT model_version_approved_by_fk  FOREIGN KEY (approved_by) REFERENCES staff_user;
ALTER TABLE assessment      ADD CONSTRAINT assessment_reviewed_by_fk     FOREIGN KEY (reviewed_by) REFERENCES staff_user;
ALTER TABLE assessment      ADD CONSTRAINT assessment_second_reviewed_by_fk FOREIGN KEY (second_reviewed_by) REFERENCES staff_user;
ALTER TABLE train_label     ADD CONSTRAINT train_label_superseded_by_fk  FOREIGN KEY (superseded_by) REFERENCES review_action;
ALTER TABLE spot_check      ADD CONSTRAINT spot_check_review_action_fk   FOREIGN KEY (review_action_id) REFERENCES review_action;
