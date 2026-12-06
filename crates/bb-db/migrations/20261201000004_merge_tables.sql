-- 0004: merge candidates, the reversible merge log, entity_resolved.
SET lock_timeout = '5s';

-- decided_by / actor reference staff_user; the foreign keys are added in 0010.
CREATE TABLE merge_candidate (
  id         uuid PRIMARY KEY,
  a_id       uuid NOT NULL REFERENCES entity ON DELETE CASCADE,
  b_id       uuid NOT NULL REFERENCES entity ON DELETE CASCADE,
  score      real NOT NULL,
  features   jsonb NOT NULL DEFAULT '{}',
  status     merge_status NOT NULL DEFAULT 'pending',
  decided_by uuid,
  decided_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  CONSTRAINT merge_candidate_order_ck CHECK (a_id < b_id),
  UNIQUE (a_id, b_id)
);
CREATE INDEX merge_candidate_pending_idx ON merge_candidate (score DESC) WHERE status = 'pending';
CREATE INDEX merge_candidate_b_idx ON merge_candidate (b_id);

CREATE TABLE entity_merge_log (
  id          uuid PRIMARY KEY,
  op          text NOT NULL DEFAULT 'merge' CHECK (op IN ('merge', 'split')),
  survivor_id uuid NOT NULL REFERENCES entity,
  merged_id   uuid NOT NULL REFERENCES entity,
  moved       jsonb NOT NULL DEFAULT '{}',
  actor       text NOT NULL,
  at          timestamptz NOT NULL DEFAULT now(),
  undone_at   timestamptz
);
CREATE INDEX entity_merge_log_survivor_idx ON entity_merge_log (survivor_id, at DESC);
CREATE INDEX entity_merge_log_merged_idx   ON entity_merge_log (merged_id, at DESC);

-- A merge always flattens chains (every row that pointed at the merged entity
-- is re-pointed at the survivor in the same transaction), so one hop is enough.
CREATE VIEW entity_resolved AS
  SELECT e.id AS entity_id, COALESCE(e.merged_into, e.id) AS survivor_id, e.status
  FROM entity e;

-- Belt and braces for callers that cannot rely on flattening.
CREATE FUNCTION resolve_entity(p_id uuid) RETURNS uuid
  LANGUAGE plpgsql STABLE AS $$
DECLARE cur uuid := p_id; nxt uuid; hops int := 0;
BEGIN
  LOOP
    SELECT merged_into INTO nxt FROM entity WHERE id = cur;
    EXIT WHEN nxt IS NULL OR hops >= 8;
    cur := nxt; hops := hops + 1;
  END LOOP;
  RETURN cur;
END $$;

GRANT INSERT, UPDATE, DELETE ON merge_candidate, entity_merge_log TO bb_api_admin;
GRANT SELECT ON entity_resolved TO bb_api_public, bb_trainer;
GRANT EXECUTE ON FUNCTION resolve_entity(uuid) TO bb_api_public, bb_trainer;
