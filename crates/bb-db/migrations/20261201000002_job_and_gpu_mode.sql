-- 0002: the job queue and the GPU mode row (docs/01-foundation-data-model/job-queue.md).
SET lock_timeout = '5s';

CREATE TABLE job (
  id            uuid PRIMARY KEY,
  queue         text        NOT NULL,
  kind          text        NOT NULL,
  payload       jsonb       NOT NULL,
  priority      smallint    NOT NULL DEFAULT 50 CHECK (priority BETWEEN 0 AND 100),
  status        job_status  NOT NULL DEFAULT 'ready',
  run_at        timestamptz NOT NULL DEFAULT now(),
  attempts      smallint    NOT NULL DEFAULT 0,
  max_attempts  smallint    NOT NULL DEFAULT 5,
  dedup_key     text,
  locked_by     text,
  lease_until   timestamptz,
  last_error    text,
  trace_parent  text,
  created_at    timestamptz NOT NULL DEFAULT now(),
  finished_at   timestamptz
) WITH (fillfactor = 70, autovacuum_vacuum_scale_factor = 0.02);

CREATE INDEX job_ready_idx ON job (queue, priority DESC, run_at) WHERE status = 'ready';
CREATE UNIQUE INDEX job_dedup_idx ON job (dedup_key)
  WHERE dedup_key IS NOT NULL AND status IN ('ready', 'running');
CREATE INDEX job_running_idx ON job (lease_until) WHERE status = 'running';
CREATE INDEX job_done_idx ON job (finished_at) WHERE status = 'done';
CREATE INDEX job_dead_idx ON job (kind, finished_at) WHERE status = 'dead';

GRANT INSERT ON job TO bb_api_admin;
GRANT UPDATE (status, run_at, priority, last_error, finished_at, locked_by, lease_until) ON job TO bb_api_admin;

CREATE TABLE gpu_mode (
  id         boolean PRIMARY KEY DEFAULT true CHECK (id),
  desired    text NOT NULL DEFAULT 'inference' CHECK (desired IN ('inference', 'teacher', 'training')),
  actual     text NOT NULL DEFAULT 'inference' CHECK (actual  IN ('inference', 'teacher', 'training')),
  changed_at timestamptz NOT NULL DEFAULT now(),
  note       text
);
INSERT INTO gpu_mode (id) VALUES (true);
