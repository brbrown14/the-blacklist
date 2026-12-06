-- 0012: bookkeeping for the worker's scheduler tick (bb_db::queue::enqueue_due_periodic).
SET lock_timeout = '5s';

CREATE TABLE periodic_job (
  kind             text PRIMARY KEY,
  last_enqueued_at timestamptz NOT NULL
);

-- sqlx created its bookkeeping table before 0001 set the default privileges,
-- so the start-up version check of api and worker needs an explicit grant.
GRANT SELECT ON _sqlx_migrations TO bb_worker, bb_api_admin, bb_api_public;

-- Small key/value store for worker bookkeeping (last journal export, last
-- verified audit id, …).
CREATE TABLE kv_state (
  key        text PRIMARY KEY,
  value      jsonb NOT NULL,
  updated_at timestamptz NOT NULL DEFAULT now()
);

-- A paused queue is not leased from (maint.disk_guard pauses `fetch` when
-- the disk is short; an operator can pause any queue with `bb-cli jobs pause`).
CREATE TABLE queue_pause (
  queue     text PRIMARY KEY,
  reason    text NOT NULL,
  paused_at timestamptz NOT NULL DEFAULT now()
);
GRANT INSERT, DELETE ON queue_pause TO bb_api_admin;

-- maint.session_gc runs in the worker.
GRANT USAGE ON SCHEMA tower_sessions TO bb_worker;
GRANT SELECT, DELETE ON tower_sessions.session TO bb_worker;
