-- 0011: disputes, tips, analysis requests, site stats, and the public read
-- surface of role bb_api_public (schema.md, "Public read surface").
SET lock_timeout = '5s';

CREATE TABLE dispute (
  id                uuid PRIMARY KEY,
  public_ref        text NOT NULL UNIQUE,
  entity_id         uuid NOT NULL REFERENCES entity,
  assessment_id     uuid REFERENCES assessment,
  claim_ids         uuid[] NOT NULL DEFAULT '{}',
  claimant_role     text NOT NULL CHECK (claimant_role IN ('band_member', 'representative', 'third_party')),
  category          text,
  contact_enc       bytea,
  body              text NOT NULL,
  evidence_urls     text[] NOT NULL DEFAULT '{}',
  status            dispute_status NOT NULL DEFAULT 'open',
  sla_due_at        timestamptz,
  statutory_due_at  timestamptz,
  handled_by        uuid REFERENCES staff_user,
  reply_sent_at     timestamptz,
  resolution        text,
  resolution_public text,
  resolved_by       uuid REFERENCES staff_user,
  client_hash       bytea,
  created_at        timestamptz NOT NULL DEFAULT now(),
  updated_at        timestamptz NOT NULL DEFAULT now(),
  resolved_at       timestamptz
);
CREATE INDEX dispute_entity_idx ON dispute (entity_id, status);
CREATE INDEX dispute_open_idx   ON dispute (sla_due_at) WHERE status IN ('open', 'investigating');
ALTER TABLE review_action ADD CONSTRAINT review_action_dispute_fk FOREIGN KEY (dispute_id) REFERENCES dispute;

CREATE TABLE tip (
  id               uuid PRIMARY KEY,
  entity_id        uuid REFERENCES entity,
  entity_name_text text,
  url              text,
  note             text,
  status           tip_status NOT NULL DEFAULT 'new',
  triaged_by       uuid REFERENCES staff_user,
  client_hash      bytea,
  created_at       timestamptz NOT NULL DEFAULT now(),
  updated_at       timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX tip_status_idx ON tip (status, created_at);

CREATE TABLE analysis_request (
  id           uuid PRIMARY KEY,
  entity_id    uuid NOT NULL REFERENCES entity ON DELETE CASCADE,
  requested_at timestamptz NOT NULL DEFAULT now(),
  client_hash  bytea NOT NULL
);
CREATE INDEX analysis_request_entity_idx ON analysis_request (entity_id, requested_at DESC);
CREATE INDEX analysis_request_client_idx ON analysis_request (client_hash, requested_at DESC);

CREATE TABLE site_stats (
  id                    boolean PRIMARY KEY DEFAULT true CHECK (id),
  bands_in_scope        bigint NOT NULL DEFAULT 0,
  bands_assessed        bigint NOT NULL DEFAULT 0,
  assessments_published bigint NOT NULL DEFAULT 0,
  assessments_reviewed  bigint NOT NULL DEFAULT 0,
  claims_cited          bigint NOT NULL DEFAULT 0,
  sources_cited         bigint NOT NULL DEFAULT 0,
  per_tier              jsonb NOT NULL DEFAULT '{}',
  disputes_open         bigint NOT NULL DEFAULT 0,
  disputes_upheld       bigint NOT NULL DEFAULT 0,
  updated_at            timestamptz NOT NULL DEFAULT now()
);
INSERT INTO site_stats (id) VALUES (true);

GRANT INSERT, UPDATE ON dispute, tip TO bb_api_admin;
GRANT INSERT ON dispute, tip, analysis_request TO bb_api_public;
GRANT SELECT ON site_stats TO bb_api_public;

-- ------------------------------------------------------------ public views
-- Views run with the owner's rights, so bb_api_public sees only these
-- projections and never the base tables.

CREATE VIEW public_assessment AS
  SELECT a.id,
         a.entity_id,
         COALESCE(a.override_tier, a.tier)        AS tier,
         a.confidence,
         a.summary,
         a.summary_version,
         a.coverage,
         a.rule_trace -> 'public_basis'           AS basis,
         a.rule_trace -> 'temporal'               AS temporal,
         (a.reviewed_by IS NOT NULL)              AS reviewed,
         EXISTS (SELECT 1 FROM dispute d
                 WHERE d.entity_id = a.entity_id AND d.status = 'investigating') AS under_dispute,
         a.ruleset_version,
         a.scorer_version,
         a.model_versions,
         a.change_cause,
         a.change_note,
         a.published_at,
         a.updated_at,
         (SELECT count(*) FROM assessment_claim ac JOIN claim c ON c.id = ac.claim_id
           WHERE ac.assessment_id = a.id AND NOT c.public_hidden)                        AS claim_count,
         (SELECT count(*) FROM assessment_claim ac JOIN claim c ON c.id = ac.claim_id
           WHERE ac.assessment_id = a.id AND NOT c.public_hidden AND ac.role = 'decisive') AS decisive_count,
         (SELECT count(DISTINCT sd.independence_group)
            FROM assessment_claim ac
            JOIN claim c ON c.id = ac.claim_id
            JOIN source_doc s ON s.id = c.doc_id
            JOIN source_domain sd ON sd.domain = s.domain
           WHERE ac.assessment_id = a.id AND NOT c.public_hidden)                        AS independent_sources
  FROM assessment a
  JOIN entity e ON e.id = a.entity_id
  WHERE a.status = 'published' AND NOT a.publish_hold AND e.status = 'active';

CREATE VIEW public_claim AS
  SELECT c.id,
         a.id                 AS assessment_id,
         a.entity_id,
         c.subject_entity_id,
         ac.role,
         c.claim_type,
         c.polarity,
         c.quote,
         c.quote_lang,
         c.translation,
         c.event_date,
         c.event_precision,
         c.effective_date,
         c.effective_precision,
         c.effective_source,
         c.attributed_to,
         c.related_entity_id,
         (c.review_status = 'approved') AS human_reviewed,
         (c.model_versions ->> 'author' = 'human') AS human_authored,
         c.doc_id,
         s.url                AS source_url,
         s.domain             AS source_domain,
         s.title              AS source_title,
         s.language           AS source_language,
         s.published_at       AS source_published_at,
         s.fetched_at         AS source_fetched_at,
         sd.reputation        AS source_reputation,
         c.created_at
  FROM assessment a
  JOIN entity e            ON e.id = a.entity_id
  JOIN assessment_claim ac ON ac.assessment_id = a.id
  JOIN claim c             ON c.id = ac.claim_id
  JOIN source_doc s        ON s.id = c.doc_id
  JOIN source_domain sd    ON sd.domain = s.domain
  WHERE a.status = 'published' AND NOT a.publish_hold AND e.status = 'active' AND NOT c.public_hidden;

CREATE VIEW public_source AS
  SELECT DISTINCT ON (s.id)
         s.id, s.url, s.domain, s.title, s.language, s.published_at, s.fetched_at,
         encode(s.content_hash, 'hex') AS content_hash, s.is_latest, sd.reputation
  FROM source_doc s
  JOIN source_domain sd ON sd.domain = s.domain
  WHERE EXISTS (SELECT 1 FROM public_claim pc WHERE pc.doc_id = s.id);

-- Edges between non-hidden, non-person entities, plus band-band links through
-- shared members collapsed to a count (G-12: persons are never exposed).
CREATE VIEW public_edge AS
  SELECT ed.src_id, ed.dst_id, ed.kind::text AS kind,
         ed.start_date, ed.end_date, ed.start_precision::text AS start_precision,
         ed.end_precision::text AS end_precision, ed.via_release_id, NULL::bigint AS shared_members
  FROM edge ed
  JOIN entity s ON s.id = ed.src_id
  JOIN entity d ON d.id = ed.dst_id
  WHERE s.status = 'active' AND d.status = 'active' AND s.kind <> 'person' AND d.kind <> 'person'
  UNION ALL
  SELECT m1.dst_id AS src_id, m2.dst_id AS dst_id, 'shared_member' AS kind,
         NULL::date, NULL::date, 'unknown', 'unknown', NULL::uuid, count(DISTINCT m1.src_id) AS shared_members
  FROM edge m1
  JOIN edge m2  ON m2.src_id = m1.src_id AND m2.kind = 'member_of' AND m2.dst_id <> m1.dst_id
  JOIN entity p ON p.id = m1.src_id AND p.status = 'active'
  JOIN entity b ON b.id = m2.dst_id AND b.status = 'active'
  WHERE m1.kind = 'member_of'
  GROUP BY m1.dst_id, m2.dst_id;

CREATE VIEW public_dispute_status AS
  SELECT public_ref, status, created_at, sla_due_at, resolved_at, resolution_public
  FROM dispute;

-- Transparency log: every published version of an entity's assessment.
CREATE VIEW public_rating_change AS
  SELECT a.id AS assessment_id,
         a.entity_id,
         COALESCE(a.override_tier, a.tier) AS tier,
         lag(COALESCE(a.override_tier, a.tier)) OVER w AS previous_tier,
         a.change_cause,
         a.change_note,
         (a.reviewed_by IS NOT NULL) AS reviewed,
         a.status::text AS status,
         a.published_at,
         a.superseded_at
  FROM assessment a
  JOIN entity e ON e.id = a.entity_id
  WHERE a.published_at IS NOT NULL AND a.status IN ('published', 'superseded', 'withdrawn')
    AND NOT (a.status = 'published' AND a.publish_hold) AND e.status = 'active'
  WINDOW w AS (PARTITION BY a.entity_id ORDER BY a.published_at);

GRANT SELECT ON public_assessment, public_claim, public_source, public_edge, public_dispute_status,
                public_rating_change TO bb_api_public;

-- --------------------------------------------------------- public functions

-- The cited span with at most p_context characters either side. The public
-- never gets a whole chunk (W-06, O-11).
CREATE FUNCTION public_excerpt(p_claim_id uuid, p_context integer DEFAULT 200)
  RETURNS TABLE (claim_id uuid, before text, quote text, after text, heading_path text)
  LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
  WITH c AS (
    SELECT cl.id, cl.quote, ch.text, ch.heading_path,
           length(convert_from(substring(convert_to(ch.text, 'UTF8') FROM 1 FOR cl.quote_start), 'UTF8')) AS cstart
    FROM claim cl
    JOIN chunk ch ON ch.id = cl.chunk_id
    WHERE cl.id = p_claim_id
      AND EXISTS (SELECT 1 FROM public_claim pc WHERE pc.id = cl.id)
  ), lim AS (SELECT LEAST(GREATEST(COALESCE(p_context, 200), 0), 400) AS n)
  SELECT c.id,
         substr(c.text, GREATEST(c.cstart - lim.n, 0) + 1, LEAST(c.cstart, lim.n)),
         c.quote,
         substr(c.text, c.cstart + length(c.quote) + 1, lim.n),
         c.heading_path
  FROM c, lim
$$;

-- De-duplicating enqueue for the public API, which has no rights on job.
CREATE FUNCTION enqueue_public_job(p_id uuid, p_kind text, p_payload jsonb, p_priority smallint,
                                   p_dedup_key text, p_trace_parent text DEFAULT NULL)
  RETURNS uuid
  LANGUAGE plpgsql SECURITY DEFINER SET search_path = public, pg_temp AS $$
DECLARE v_queue text; v_id uuid;
BEGIN
  v_queue := CASE p_kind
               WHEN 'analysis.run'   THEN 'analysis'
               WHEN 'crawl.discover' THEN 'fetch'
               ELSE NULL END;
  IF v_queue IS NULL THEN
    RAISE EXCEPTION 'kind % may not be enqueued by the public API', p_kind USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF p_dedup_key IS NULL THEN
    RAISE EXCEPTION 'public jobs need a dedup key' USING ERRCODE = 'check_violation';
  END IF;
  INSERT INTO job (id, queue, kind, payload, priority, dedup_key, trace_parent)
  VALUES (p_id, v_queue, p_kind, p_payload, LEAST(GREATEST(p_priority, 0), 89)::smallint, p_dedup_key, p_trace_parent)
  ON CONFLICT (dedup_key) WHERE dedup_key IS NOT NULL AND status IN ('ready', 'running')
  DO UPDATE SET priority = GREATEST(job.priority, EXCLUDED.priority),
                run_at   = LEAST(job.run_at, EXCLUDED.run_at)
  WHERE job.status = 'ready'
  RETURNING id INTO v_id;
  PERFORM pg_notify('bb_job', v_queue);
  RETURN v_id;   -- NULL when an identical job is already running
END $$;

CREATE FUNCTION bump_search_demand(p_ids uuid[], p_counts integer[]) RETURNS void
  LANGUAGE sql SECURITY DEFINER SET search_path = public, pg_temp AS $$
  UPDATE entity e
     SET search_demand = LEAST(e.search_demand + GREATEST(u.n, 0), 1000000)
    FROM unnest(p_ids, p_counts) AS u(id, n)
   WHERE e.id = u.id
$$;

CREATE FUNCTION count_analysis_requests(p_client_hash bytea, p_entity_id uuid, p_since timestamptz)
  RETURNS TABLE (by_client bigint, by_entity bigint)
  LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
  SELECT (SELECT count(*) FROM analysis_request WHERE client_hash = p_client_hash AND requested_at >= p_since),
         (SELECT count(*) FROM analysis_request WHERE entity_id = p_entity_id AND requested_at >= p_since)
$$;

-- What the public API may say about an entity's analysis without reading
-- job or analysis_run: 'published', 'pending' or 'none'.
CREATE FUNCTION public_analysis_state(p_entity_id uuid)
  RETURNS TABLE (state text, requested_at timestamptz, last_finished_at timestamptz)
  LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
  SELECT CASE
           WHEN EXISTS (SELECT 1 FROM public_assessment pa WHERE pa.entity_id = p_entity_id) THEN 'published'
           WHEN EXISTS (SELECT 1 FROM job j
                         WHERE j.kind = 'analysis.run' AND j.status IN ('ready', 'running')
                           AND j.payload ->> 'entity_id' = p_entity_id::text)
             OR EXISTS (SELECT 1 FROM analysis_run r
                         WHERE r.entity_id = p_entity_id AND r.status NOT IN ('done', 'failed'))
             OR EXISTS (SELECT 1 FROM assessment a
                         WHERE a.entity_id = p_entity_id AND a.status IN ('draft', 'in_review')) THEN 'pending'
           ELSE 'none'
         END,
         (SELECT max(ar.requested_at) FROM analysis_request ar WHERE ar.entity_id = p_entity_id),
         (SELECT max(r.finished_at) FROM analysis_run r WHERE r.entity_id = p_entity_id AND r.status = 'done')
$$;

GRANT EXECUTE ON FUNCTION public_excerpt(uuid, integer),
                          enqueue_public_job(uuid, text, jsonb, smallint, text, text),
                          bump_search_demand(uuid[], integer[]),
                          count_analysis_requests(bytea, uuid, timestamptz),
                          public_analysis_state(uuid)
  TO bb_api_public;
