-- 0001: extensions, unaccent_immutable(), enum types, roles, default privileges.
-- Runs as bb_owner (created with CREATEROLE by deploy/postgres/init/01-roles.sh).
SET lock_timeout = '5s';

CREATE EXTENSION IF NOT EXISTS vector;
CREATE EXTENSION IF NOT EXISTS pg_trgm;
CREATE EXTENSION IF NOT EXISTS unaccent;

-- unaccent() is only STABLE; generated columns and indexes need IMMUTABLE.
CREATE OR REPLACE FUNCTION unaccent_immutable(text) RETURNS text
  LANGUAGE sql IMMUTABLE PARALLEL SAFE STRICT
  AS $$ SELECT public.unaccent('public.unaccent'::regdictionary, $1) $$;

CREATE TYPE entity_kind        AS ENUM ('band', 'person', 'label', 'festival', 'release', 'org');
CREATE TYPE entity_status      AS ENUM ('active', 'merged', 'hidden');
CREATE TYPE edge_kind          AS ENUM ('member_of', 'released_on', 'split_with', 'played_at', 'member_of_org',
                                        'collab', 'released', 'appears_on', 'sublabel_of');
CREATE TYPE date_precision     AS ENUM ('day', 'month', 'year', 'unknown');
CREATE TYPE claim_type         AS ENUM ('self_identification', 'lyrics', 'imagery', 'statement',
                                        'member_org_membership', 'conviction', 'label_affiliation', 'festival',
                                        'split', 'disavowal', 'accusation_only', 'denial');
CREATE TYPE claim_polarity     AS ENUM ('supports', 'refutes', 'neutral');
CREATE TYPE verdict            AS ENUM ('supported', 'unsupported', 'wrong_subject', 'unclear');
CREATE TYPE model_status       AS ENUM ('candidate', 'awaiting_approval', 'active', 'retired', 'rejected');
CREATE TYPE train_label_status AS ENUM ('queued', 'kept', 'negative', 'discarded', 'superseded_by_review');
CREATE TYPE review_status      AS ENUM ('pending', 'approved', 'rejected');
CREATE TYPE assessment_status  AS ENUM ('draft', 'in_review', 'published', 'superseded', 'disputed', 'withdrawn');
CREATE TYPE run_status         AS ENUM ('queued', 'retrieving', 'extracting', 'verifying', 'done', 'failed');
CREATE TYPE job_status         AS ENUM ('ready', 'running', 'done', 'failed', 'dead');
CREATE TYPE reputation_tier    AS ENUM ('primary', 'reference', 'journalism', 'research', 'crowd', 'unknown');
CREATE TYPE staff_role         AS ENUM ('admin', 'reviewer', 'viewer');
CREATE TYPE dispute_status     AS ENUM ('open', 'investigating', 'upheld', 'partially_upheld', 'rejected', 'closed');
CREATE TYPE tip_status         AS ENUM ('new', 'triaged', 'ingested', 'discarded');
CREATE TYPE merge_status       AS ENUM ('pending', 'merged', 'distinct', 'deferred');

-- Application roles. Created NOLOGIN; deploy/postgres/set-role-passwords.sh
-- gives each one LOGIN and a password from the secrets file.
DO $$
DECLARE r text;
BEGIN
  FOREACH r IN ARRAY ARRAY['bb_worker', 'bb_api_public', 'bb_api_admin', 'bb_trainer', 'bb_backup', 'bb_metrics'] LOOP
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = r) THEN
      EXECUTE format('CREATE ROLE %I NOLOGIN', r);
    END IF;
  END LOOP;
END $$;

DO $$
BEGIN
  -- Needs a superuser or a member of these roles with ADMIN OPTION; skipped
  -- with a notice otherwise (the init script grants them too).
  BEGIN
    GRANT pg_read_all_data TO bb_backup;
    GRANT pg_monitor TO bb_metrics;
  EXCEPTION WHEN insufficient_privilege THEN
    RAISE NOTICE 'bb_owner may not grant pg_read_all_data/pg_monitor; grant them as superuser';
  END;
END $$;

GRANT USAGE ON SCHEMA public TO bb_worker, bb_api_public, bb_api_admin, bb_trainer;

-- Defaults for everything bb_owner creates from here on. The worker reads and
-- writes; the admin API reads everything and is given writes table by table;
-- the public API and the trainer get explicit grants only.
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO bb_worker;
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT USAGE, SELECT ON SEQUENCES TO bb_worker, bb_api_admin;
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT ON TABLES TO bb_api_admin;
-- (A per-schema default cannot take away the global PUBLIC default, so this one is global.)
ALTER DEFAULT PRIVILEGES REVOKE EXECUTE ON FUNCTIONS FROM PUBLIC;
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT EXECUTE ON FUNCTIONS TO bb_worker, bb_api_admin;

GRANT EXECUTE ON FUNCTION unaccent_immutable(text) TO bb_worker, bb_api_public, bb_api_admin, bb_trainer;
