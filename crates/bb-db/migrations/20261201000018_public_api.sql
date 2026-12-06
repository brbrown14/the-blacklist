-- 0018: additions for the public API (06). Everything here is read surface or
-- counting for role bb_api_public; no base table is opened to it.
SET lock_timeout = '5s';

-- External profile links of non-person, non-hidden entities (band page
-- "external_links"). bb_api_public has no rights on entity_external_id.
CREATE VIEW public_external_link AS
  SELECT x.entity_id, x.source, x.external_id, x.url
  FROM entity_external_id x
  JOIN entity e ON e.id = x.entity_id
  WHERE e.status = 'active' AND e.kind <> 'person';

-- public_claim plus the S6 model that produced the translation
-- (api-spec.md, evidence item "translation_model"). Visibility is inherited
-- from public_claim.
CREATE VIEW public_evidence AS
  SELECT pc.*, c.model_versions ->> 's6' AS translation_model
  FROM public_claim pc
  JOIN claim c ON c.id = pc.id;

-- Direct edges between non-person, non-release, non-hidden entities with the
-- connector that asserted them and the release they go through. Shared
-- members stay in public_edge (kind 'shared_member').
CREATE VIEW public_graph_edge AS
  SELECT ed.src_id, ed.dst_id, ed.kind::text AS kind, ed.start_date, ed.end_date,
         ed.via_release_id, r.canonical_name AS via_name, r.begin_year AS via_year, ed.source
  FROM edge ed
  JOIN entity s ON s.id = ed.src_id
  JOIN entity d ON d.id = ed.dst_id
  LEFT JOIN entity r ON r.id = ed.via_release_id AND r.status = 'active'
  WHERE s.status = 'active' AND d.status = 'active'
    AND s.kind NOT IN ('person', 'release') AND d.kind NOT IN ('person', 'release')
    AND ed.kind NOT IN ('member_of', 'member_of_org', 'released', 'appears_on');

GRANT SELECT ON public_external_link, public_evidence, public_graph_edge TO bb_api_public;

-- Counting for the per-client and per-entity caps on the forms
-- (abuse-protection.md). The role has INSERT only on dispute and tip.
CREATE INDEX dispute_client_idx ON dispute (client_hash, created_at);
CREATE INDEX tip_client_idx     ON tip (client_hash, created_at);
CREATE INDEX tip_entity_idx     ON tip (entity_id, created_at);
CREATE INDEX analysis_request_time_idx ON analysis_request (requested_at);

CREATE FUNCTION count_public_submissions(p_client_hash bytea, p_entity_id uuid, p_since timestamptz,
                                         p_flood_since timestamptz)
  RETURNS TABLE (disputes_by_client bigint, open_disputes_by_client_entity bigint, tips_by_client bigint,
                 disputes_for_entity bigint, tips_for_entity bigint)
  LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
  SELECT (SELECT count(*) FROM dispute d WHERE d.client_hash = p_client_hash AND d.created_at >= p_since),
         (SELECT count(*) FROM dispute d
           WHERE d.client_hash = p_client_hash AND d.entity_id = p_entity_id AND d.created_at >= p_since
             AND d.status IN ('open', 'investigating')),
         (SELECT count(*) FROM tip t WHERE t.client_hash = p_client_hash AND t.created_at >= p_since),
         (SELECT count(*) FROM dispute d WHERE d.entity_id = p_entity_id AND d.created_at >= p_flood_since),
         (SELECT count(*) FROM tip t WHERE t.entity_id = p_entity_id AND t.created_at >= p_flood_since)
$$;

-- Demand and budget figures for request-analysis: how often this client asked
-- for this entity, how many distinct clients asked for it, and how many
-- distinct entities were asked for at all since p_since (the daily budget).
CREATE FUNCTION analysis_request_demand(p_client_hash bytea, p_entity_id uuid, p_since timestamptz)
  RETURNS TABLE (by_client_entity bigint, distinct_clients bigint, distinct_entities bigint)
  LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
  SELECT (SELECT count(*) FROM analysis_request ar
           WHERE ar.client_hash = p_client_hash AND ar.entity_id = p_entity_id AND ar.requested_at >= p_since),
         (SELECT count(DISTINCT ar.client_hash) FROM analysis_request ar
           WHERE ar.entity_id = p_entity_id AND ar.requested_at >= p_since),
         (SELECT count(DISTINCT ar.entity_id) FROM analysis_request ar WHERE ar.requested_at >= p_since)
$$;

-- `/meta.method_status` (W-14): 'reviewed' once the sealed test split of the
-- reference set holds enough reviewed bands, 'provisional' before that
-- (continuous-learning.md, "Bootstrap").
CREATE FUNCTION public_method_status(p_min_serious integer, p_min_other integer) RETURNS text
  LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
  WITH ref AS (
    SELECT COALESCE(a.override_tier, a.tier) AS tier
    FROM ref_group g
    JOIN ref_group_member m ON m.group_id = g.id
    JOIN assessment a ON a.entity_id = m.entity_id AND a.status = 'published'
    WHERE g.split = 'test' AND a.reviewed_by IS NOT NULL
  )
  SELECT CASE WHEN (SELECT count(*) FROM ref WHERE tier >= 3) >= p_min_serious
               AND (SELECT count(*) FROM ref WHERE tier < 3) >= p_min_other
              THEN 'reviewed' ELSE 'provisional' END
$$;

GRANT EXECUTE ON FUNCTION count_public_submissions(bytea, uuid, timestamptz, timestamptz),
                          analysis_request_demand(bytea, uuid, timestamptz),
                          public_method_status(integer, integer)
  TO bb_api_public;
