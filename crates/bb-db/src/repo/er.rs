//! Entity resolution: `merge_candidate`, `entity_merge_log`, and the merge /
//! undo / split executors (`docs/03-processing-rag-prep/entity-resolution.md`).
//!
//! A merge re-points every row that referenced the merged entity at the
//! survivor and records each changed primary key, and the full content of
//! each row it deletes, in `entity_merge_log.moved`, so that
//! [`undo_merge`] can replay it in reverse (ADR P-06). Chains are always
//! flattened: after a merge no `entity.merged_into` points at a merged row.
//!
//! Everything here runs on the connection it is given; callers wrap a merge
//! in one transaction.

use bb_core::enums::{EntityStatus, MergeStatus};
use bb_core::ids::{EntityId, MergeCandidateId, StaffId};
use bb_core::jobs::{priority, AnalysisRun, AnalysisTrigger, AssessmentScore, ErResolve};
use bb_core::version::ER_RULESET_VERSION;
use bb_core::{Error, Result};
use serde::Serialize;
use serde_json::{json, Map, Value};
use time::OffsetDateTime;
use uuid::Uuid;

use super::alias::Alias;
use super::audit::{self, AuditEntry};
use super::entity::{self, Entity, ExternalId};
use crate::queue::{self, EnqueueOpts, NewJob};
use crate::{channels, Conn, DbResultExt};

/// Audit actor of automatic merges.
pub const SYSTEM_ACTOR: &str = "system:er";

const EMPTY_ARRAY: &str = "'[]'::jsonb";

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

/// Runs a statement with `$1 = survivor`, `$2 = merged` that returns one
/// jsonb value.
async fn agg2(conn: &mut Conn, sql: &str, survivor: Uuid, merged: Uuid) -> Result<Value> {
    sqlx::query_scalar::<_, Value>(crate::dynsql(sql))
        .bind(survivor)
        .bind(merged)
        .fetch_one(conn)
        .await
        .db()
}

/// Runs a statement with `$1 = id` that returns one jsonb value.
async fn agg1(conn: &mut Conn, sql: &str, id: Uuid) -> Result<Value> {
    sqlx::query_scalar::<_, Value>(crate::dynsql(sql))
        .bind(id)
        .fetch_one(conn)
        .await
        .db()
}

/// Runs a statement with `$1`, `$2` uuids; returns rows affected.
async fn exec2(conn: &mut Conn, sql: &str, a: Uuid, b: Uuid) -> Result<u64> {
    Ok(sqlx::query(crate::dynsql(sql))
        .bind(a)
        .bind(b)
        .execute(conn)
        .await
        .db()?
        .rows_affected())
}

/// Runs a statement with `$1`, `$2` uuids and `$3` a uuid array.
async fn exec2_ids(conn: &mut Conn, sql: &str, a: Uuid, b: Uuid, ids: &[Uuid]) -> Result<u64> {
    if ids.is_empty() {
        return Ok(0);
    }
    Ok(sqlx::query(crate::dynsql(sql))
        .bind(a)
        .bind(b)
        .bind(ids)
        .execute(conn)
        .await
        .db()?
        .rows_affected())
}

/// Runs a statement with `$1`, `$2` uuids and `$3` a jsonb array.
async fn exec2_json(conn: &mut Conn, sql: &str, a: Uuid, b: Uuid, rows: &Value) -> Result<u64> {
    if rows.as_array().is_none_or(Vec::is_empty) {
        return Ok(0);
    }
    Ok(sqlx::query(crate::dynsql(sql))
        .bind(a)
        .bind(b)
        .bind(rows)
        .execute(conn)
        .await
        .db()?
        .rows_affected())
}

/// Runs a statement with `$1` a jsonb array.
async fn exec_json(conn: &mut Conn, sql: &str, rows: &Value) -> Result<u64> {
    if rows.as_array().is_none_or(Vec::is_empty) {
        return Ok(0);
    }
    Ok(sqlx::query(crate::dynsql(sql))
        .bind(rows)
        .execute(conn)
        .await
        .db()?
        .rows_affected())
}

fn uuid_list(v: Option<&Value>) -> Vec<Uuid> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str())
                .filter_map(|s| Uuid::parse_str(s).ok())
                .collect()
        })
        .unwrap_or_default()
}

fn field_uuid_list(v: Option<&Value>, field: &str) -> Vec<Uuid> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.get(field))
                .filter_map(Value::as_str)
                .filter_map(|s| Uuid::parse_str(s).ok())
                .collect()
        })
        .unwrap_or_default()
}

fn arr_len(v: &Value) -> usize {
    v.as_array().map_or(0, Vec::len)
}

fn empty_array() -> Value {
    Value::Array(Vec::new())
}

fn staff_from_actor(actor: &str) -> Option<Uuid> {
    actor
        .strip_prefix("staff:")
        .and_then(|s| Uuid::parse_str(s).ok())
}

fn ordered(a: Uuid, b: Uuid) -> (Uuid, Uuid) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

// ---------------------------------------------------------------------------
// Merge
// ---------------------------------------------------------------------------

/// Extra information recorded with a merge.
#[derive(Debug, Clone, Default)]
pub struct MergeOpts {
    /// `manual`, `auto:id` or `auto:fuzzy`; stored in `moved.reason`.
    pub reason: String,
    /// Pair score, stored on the pair's `merge_candidate` row.
    pub score: Option<f32>,
    /// Feature values, stored on the pair's `merge_candidate` row.
    pub features: Option<Value>,
}

impl MergeOpts {
    /// A merge decided by a person.
    #[must_use]
    pub fn manual() -> Self {
        Self {
            reason: "manual".to_owned(),
            score: None,
            features: None,
        }
    }
}

/// Merges `merged` into `survivor`. `actor` is an audit actor string
/// (`staff:<id>` or `system:er`). Returns the `entity_merge_log` id.
///
/// Does everything a merge needs on the given connection: locks both rows in
/// ID order, re-points external IDs, aliases, edges, `doc_entity`,
/// `chunk_mention`, `chunk_relevance`, claims, assessments, merge candidates,
/// crawl state, disputes, tips and analysis requests; writes the log and an
/// audit entry; enqueues the follow-up jobs; notifies `bb_aliases` and
/// `bb_public_invalidate`. Call it inside a transaction.
pub async fn merge_entities(
    conn: &mut Conn,
    survivor: EntityId,
    merged: EntityId,
    actor: &str,
) -> Result<Uuid> {
    merge_entities_with(conn, survivor, merged, actor, &MergeOpts::manual()).await
}

/// As [`merge_entities`], recording why the merge happened and its score.
#[allow(clippy::too_many_lines)]
pub async fn merge_entities_with(
    conn: &mut Conn,
    survivor: EntityId,
    merged: EntityId,
    actor: &str,
    opts: &MergeOpts,
) -> Result<Uuid> {
    if survivor == merged {
        return Err(Error::invalid("cannot merge an entity into itself"));
    }
    let locked = entity::lock(conn, &[survivor, merged]).await?;
    let s = locked
        .iter()
        .find(|e| e.id == survivor)
        .ok_or_else(|| Error::not_found(format!("entity {survivor}")))?
        .clone();
    let m = locked
        .iter()
        .find(|e| e.id == merged)
        .ok_or_else(|| Error::not_found(format!("entity {merged}")))?
        .clone();
    if m.status == EntityStatus::Merged {
        return Err(Error::conflict(format!(
            "entity {merged} is already merged"
        )));
    }
    if s.status == EntityStatus::Merged {
        return Err(Error::conflict(format!(
            "entity {survivor} is merged itself; merge into its survivor"
        )));
    }
    if s.kind != m.kind {
        return Err(Error::invalid(format!(
            "cannot merge a {} into a {}",
            m.kind, s.kind
        )));
    }
    let (sid, mid) = (survivor.0, merged.0);
    let mut moved = Map::new();
    moved.insert("v".into(), json!(1));
    moved.insert("reason".into(), json!(opts.reason));
    moved.insert("er_ruleset_version".into(), json!(ER_RULESET_VERSION));

    // Flatten: whatever was merged into the loser now points at the survivor.
    let flattened = agg2(
        conn,
        &format!(
            "WITH u AS (UPDATE entity SET merged_into = $1, updated_at = now() WHERE merged_into = $2 RETURNING id)
             SELECT COALESCE(jsonb_agg(id), {EMPTY_ARRAY}) FROM u"
        ),
        sid,
        mid,
    )
    .await?;
    moved.insert("flattened".into(), flattened);

    // 1. External IDs.
    let external_ids = agg2(
        conn,
        &format!(
            "WITH u AS (UPDATE entity_external_id SET entity_id = $1 WHERE entity_id = $2 RETURNING source, external_id)
             SELECT COALESCE(jsonb_agg(jsonb_build_object('source', source, 'external_id', external_id)), {EMPTY_ARRAY}) FROM u"
        ),
        sid,
        mid,
    )
    .await?;
    moved.insert("external_ids".into(), external_ids);

    // 5. Mentions, before the aliases they reference are deduplicated.
    let mentions_deleted = agg2(
        conn,
        &format!(
            "WITH d AS (
               DELETE FROM chunk_mention m USING chunk_mention s
               WHERE m.entity_id = $2 AND s.entity_id = $1 AND s.chunk_id = m.chunk_id AND s.start_byte = m.start_byte
               RETURNING to_jsonb(m) AS j)
             SELECT COALESCE(jsonb_agg(j), {EMPTY_ARRAY}) FROM d"
        ),
        sid,
        mid,
    )
    .await?;
    let mentions_moved = agg2(
        conn,
        &format!(
            "WITH amap AS (
               SELECT a.id AS old_id, s.id AS new_id
               FROM entity_alias a JOIN entity_alias s ON s.entity_id = $1 AND s.alias_norm = a.alias_norm
               WHERE a.entity_id = $2
             ), pre AS (
               SELECT chunk_id, start_byte, alias_id FROM chunk_mention WHERE entity_id = $2
             ), u AS (
               UPDATE chunk_mention m
               SET entity_id = $1,
                   alias_id = COALESCE((SELECT amap.new_id FROM amap WHERE amap.old_id = m.alias_id), m.alias_id)
               FROM pre
               WHERE m.entity_id = $2 AND m.chunk_id = pre.chunk_id AND m.start_byte = pre.start_byte
               RETURNING jsonb_build_object('chunk_id', pre.chunk_id, 'start_byte', pre.start_byte,
                                            'alias_id', pre.alias_id) AS j)
             SELECT COALESCE(jsonb_agg(j), {EMPTY_ARRAY}) FROM u"
        ),
        sid,
        mid,
    )
    .await?;
    let mentions_moved_n = arr_len(&mentions_moved);
    moved.insert("mentions_deleted".into(), mentions_deleted);
    moved.insert("mentions_moved".into(), mentions_moved);

    // S1 scores follow the mentions.
    let relevance_deleted = agg2(
        conn,
        &format!(
            "WITH d AS (
               DELETE FROM chunk_relevance m USING chunk_relevance s
               WHERE m.entity_id = $2 AND s.entity_id = $1 AND s.chunk_id = m.chunk_id AND s.s1_version = m.s1_version
               RETURNING to_jsonb(m) AS j)
             SELECT COALESCE(jsonb_agg(j), {EMPTY_ARRAY}) FROM d"
        ),
        sid,
        mid,
    )
    .await?;
    let relevance_moved = agg2(
        conn,
        &format!(
            "WITH u AS (UPDATE chunk_relevance SET entity_id = $1 WHERE entity_id = $2 RETURNING chunk_id, s1_version)
             SELECT COALESCE(jsonb_agg(jsonb_build_object('chunk_id', chunk_id, 's1_version', s1_version)), {EMPTY_ARRAY})
             FROM u"
        ),
        sid,
        mid,
    )
    .await?;
    moved.insert("relevance_deleted".into(), relevance_deleted);
    moved.insert("relevance_moved".into(), relevance_moved);

    // 2. Aliases: delete the loser's duplicates, re-point the rest.
    let aliases_deleted = agg2(
        conn,
        &format!(
            "WITH d AS (
               DELETE FROM entity_alias a USING entity_alias s
               WHERE a.entity_id = $2 AND s.entity_id = $1 AND s.alias_norm = a.alias_norm
               RETURNING to_jsonb(a) || jsonb_build_object('survivor_alias_id', s.id) AS j)
             SELECT COALESCE(jsonb_agg(j), {EMPTY_ARRAY}) FROM d"
        ),
        sid,
        mid,
    )
    .await?;
    let aliases_moved = agg2(
        conn,
        &format!(
            "WITH u AS (UPDATE entity_alias SET entity_id = $1 WHERE entity_id = $2 RETURNING id)
             SELECT COALESCE(jsonb_agg(id), {EMPTY_ARRAY}) FROM u"
        ),
        sid,
        mid,
    )
    .await?;
    moved.insert("aliases_deleted".into(), aliases_deleted);
    moved.insert("aliases_moved".into(), aliases_moved);

    // 3. Edges: delete those that become self-loops or exact duplicates,
    //    re-point the rest (`split_with` keeps src < dst).
    let edges_deleted = agg2(
        conn,
        &format!(
            "WITH cand AS (
               SELECT e.id, e.kind, e.source,
                      CASE WHEN e.src_id = $2 THEN $1 ELSE e.src_id END AS s0,
                      CASE WHEN e.dst_id = $2 THEN $1 ELSE e.dst_id END AS d0,
                      CASE WHEN e.via_release_id = $2 THEN $1 ELSE e.via_release_id END AS v1
               FROM edge e WHERE e.src_id = $2 OR e.dst_id = $2 OR e.via_release_id = $2
             ), norm AS (
               SELECT id, kind, source, v1,
                      CASE WHEN kind = 'split_with' THEN LEAST(s0, d0) ELSE s0 END AS s1,
                      CASE WHEN kind = 'split_with' THEN GREATEST(s0, d0) ELSE d0 END AS d1
               FROM cand
             ), ranked AS (
               SELECT n.id, n.s1, n.d1,
                      row_number() OVER (PARTITION BY n.s1, n.d1, n.kind,
                                                      COALESCE(n.v1, '00000000-0000-0000-0000-000000000000'::uuid), n.source
                                         ORDER BY n.id) AS rn,
                      EXISTS (SELECT 1 FROM edge x
                              WHERE x.src_id = n.s1 AND x.dst_id = n.d1 AND x.kind = n.kind
                                AND COALESCE(x.via_release_id, '00000000-0000-0000-0000-000000000000'::uuid)
                                    = COALESCE(n.v1, '00000000-0000-0000-0000-000000000000'::uuid)
                                AND x.source = n.source
                                AND x.id NOT IN (SELECT c.id FROM cand c)) AS dup
               FROM norm n
             ), d AS (
               DELETE FROM edge e USING ranked r
               WHERE e.id = r.id AND (r.s1 = r.d1 OR r.dup OR r.rn > 1)
               RETURNING to_jsonb(e) AS j)
             SELECT COALESCE(jsonb_agg(j), {EMPTY_ARRAY}) FROM d"
        ),
        sid,
        mid,
    )
    .await?;
    let edges_moved = agg2(
        conn,
        &format!(
            "WITH pre AS (
               SELECT e.id, e.src_id AS old_src, e.dst_id AS old_dst, e.via_release_id AS old_via,
                      CASE WHEN e.src_id = $2 THEN $1 ELSE e.src_id END AS s0,
                      CASE WHEN e.dst_id = $2 THEN $1 ELSE e.dst_id END AS d0,
                      CASE WHEN e.via_release_id = $2 THEN $1 ELSE e.via_release_id END AS v1
               FROM edge e WHERE e.src_id = $2 OR e.dst_id = $2 OR e.via_release_id = $2
             ), u AS (
               UPDATE edge e
               SET src_id = CASE WHEN e.kind = 'split_with' THEN LEAST(pre.s0, pre.d0) ELSE pre.s0 END,
                   dst_id = CASE WHEN e.kind = 'split_with' THEN GREATEST(pre.s0, pre.d0) ELSE pre.d0 END,
                   via_release_id = pre.v1
               FROM pre WHERE e.id = pre.id
               RETURNING jsonb_build_object('id', e.id, 'src_id', pre.old_src, 'dst_id', pre.old_dst,
                                            'via_release_id', pre.old_via) AS j)
             SELECT COALESCE(jsonb_agg(j), {EMPTY_ARRAY}) FROM u"
        ),
        sid,
        mid,
    )
    .await?;
    moved.insert("edges_deleted".into(), edges_deleted);
    moved.insert("edges_moved".into(), edges_moved);

    // 4. doc_entity: keep the stronger relation on conflict.
    let doc_entity_upgraded = agg2(
        conn,
        &format!(
            "WITH u AS (
               UPDATE doc_entity s SET relation = 'about' FROM doc_entity m
               WHERE s.entity_id = $1 AND m.entity_id = $2 AND s.doc_id = m.doc_id
                 AND m.relation = 'about' AND s.relation = 'mentions'
               RETURNING s.doc_id)
             SELECT COALESCE(jsonb_agg(doc_id), {EMPTY_ARRAY}) FROM u"
        ),
        sid,
        mid,
    )
    .await?;
    let doc_entity_deleted = agg2(
        conn,
        &format!(
            "WITH d AS (
               DELETE FROM doc_entity m USING doc_entity s
               WHERE m.entity_id = $2 AND s.entity_id = $1 AND s.doc_id = m.doc_id
               RETURNING to_jsonb(m) AS j)
             SELECT COALESCE(jsonb_agg(j), {EMPTY_ARRAY}) FROM d"
        ),
        sid,
        mid,
    )
    .await?;
    let doc_entity_moved = agg2(
        conn,
        &format!(
            "WITH u AS (UPDATE doc_entity SET entity_id = $1 WHERE entity_id = $2 RETURNING doc_id)
             SELECT COALESCE(jsonb_agg(doc_id), {EMPTY_ARRAY}) FROM u"
        ),
        sid,
        mid,
    )
    .await?;
    moved.insert("doc_entity_upgraded".into(), doc_entity_upgraded);
    moved.insert("doc_entity_deleted".into(), doc_entity_deleted);
    moved.insert("doc_entity_moved".into(), doc_entity_moved);

    // 6. Claims. `dedup_key` is deliberately not recomputed.
    let claims_subject = agg2(
        conn,
        &format!(
            "WITH u AS (UPDATE claim SET subject_entity_id = $1, updated_at = now() WHERE subject_entity_id = $2 RETURNING id)
             SELECT COALESCE(jsonb_agg(id), {EMPTY_ARRAY}) FROM u"
        ),
        sid,
        mid,
    )
    .await?;
    let claims_related = agg2(
        conn,
        &format!(
            "WITH u AS (UPDATE claim SET related_entity_id = $1, updated_at = now() WHERE related_entity_id = $2 RETURNING id)
             SELECT COALESCE(jsonb_agg(id), {EMPTY_ARRAY}) FROM u"
        ),
        sid,
        mid,
    )
    .await?;
    let moved_claim_ids = uuid_list(Some(&claims_subject));
    let claims_flagged: Value = if moved_claim_ids.is_empty() {
        empty_array()
    } else {
        sqlx::query_scalar::<_, Value>(crate::dynsql(&format!(
            "WITH dup AS (
               SELECT a.id AS a_id, b.id AS b_id
               FROM claim a JOIN claim b
                 ON b.subject_entity_id = $1 AND b.doc_id = a.doc_id AND b.claim_type = a.claim_type
                AND b.quote = a.quote AND b.id <> ALL($2)
               WHERE a.id = ANY($2)
             ), ids AS (
               SELECT a_id AS id FROM dup UNION SELECT b_id FROM dup
             ), pre AS (
               SELECT c.id, c.review_note AS old_note FROM claim c WHERE c.id IN (SELECT id FROM ids)
             ), u AS (
               UPDATE claim c SET review_note = 'duplicate after merge', updated_at = now()
               FROM pre WHERE c.id = pre.id
               RETURNING jsonb_build_object('id', c.id, 'review_note', pre.old_note) AS j)
             SELECT COALESCE(jsonb_agg(j), {EMPTY_ARRAY}) FROM u"
        )))
        .bind(sid)
        .bind(&moved_claim_ids)
        .fetch_one(&mut *conn)
        .await
        .db()?
    };
    let claims_moved_n = moved_claim_ids.len();
    moved.insert("claims_subject".into(), claims_subject);
    moved.insert("claims_related".into(), claims_related);
    moved.insert("claims_flagged".into(), claims_flagged);

    // 7. Assessments of the merged entity: open and published ones are
    //    superseded, then every row is re-pointed. A merge never publishes.
    let assessments = agg2(
        conn,
        &format!(
            "WITH pre AS (
               SELECT id, status::text AS old_status, superseded_at AS old_superseded_at
               FROM assessment WHERE entity_id = $2
             ), u AS (
               UPDATE assessment a
               SET entity_id = $1,
                   status = CASE WHEN a.status IN ('draft', 'in_review', 'published')
                                 THEN 'superseded'::assessment_status ELSE a.status END,
                   superseded_at = CASE WHEN a.status IN ('draft', 'in_review', 'published')
                                        THEN now() ELSE a.superseded_at END,
                   updated_at = now()
               FROM pre WHERE a.id = pre.id
               RETURNING jsonb_build_object('id', a.id, 'status', pre.old_status,
                                            'superseded_at', pre.old_superseded_at) AS j)
             SELECT COALESCE(jsonb_agg(j), {EMPTY_ARRAY}) FROM u"
        ),
        sid,
        mid,
    )
    .await?;
    moved.insert("assessments".into(), assessments);

    // 8. Merge candidates that involve the merged entity.
    let merge_candidates = agg1(
        conn,
        &format!("SELECT COALESCE(jsonb_agg(to_jsonb(c)), {EMPTY_ARRAY}) FROM merge_candidate c WHERE c.a_id = $1 OR c.b_id = $1"),
        mid,
    )
    .await?;
    moved.insert("merge_candidates".into(), merge_candidates);
    exec2(
        conn,
        "DELETE FROM merge_candidate m
         WHERE (m.a_id = $2 OR m.b_id = $2)
           AND NOT (m.a_id = LEAST($1::uuid, $2::uuid) AND m.b_id = GREATEST($1::uuid, $2::uuid))
           AND EXISTS (
             SELECT 1 FROM merge_candidate s
             WHERE s.a_id = LEAST($1::uuid, CASE WHEN m.a_id = $2 THEN m.b_id ELSE m.a_id END)
               AND s.b_id = GREATEST($1::uuid, CASE WHEN m.a_id = $2 THEN m.b_id ELSE m.a_id END))",
        sid,
        mid,
    )
    .await?;
    exec2(
        conn,
        "UPDATE merge_candidate m
         SET a_id = LEAST($1::uuid, CASE WHEN m.a_id = $2 THEN m.b_id ELSE m.a_id END),
             b_id = GREATEST($1::uuid, CASE WHEN m.a_id = $2 THEN m.b_id ELSE m.a_id END),
             updated_at = now()
         WHERE (m.a_id = $2 OR m.b_id = $2)
           AND NOT (m.a_id = LEAST($1::uuid, $2::uuid) AND m.b_id = GREATEST($1::uuid, $2::uuid))",
        sid,
        mid,
    )
    .await?;
    let (pa, pb) = ordered(sid, mid);
    let pair_features = opts
        .features
        .clone()
        .unwrap_or_else(|| json!({ "reason": opts.reason }));
    sqlx::query(
        "INSERT INTO merge_candidate (id, a_id, b_id, score, features, status, decided_by, decided_at)
         VALUES ($1, $2, $3, $4, $5, 'merged', $6, now())
         ON CONFLICT (a_id, b_id) DO UPDATE
           SET status = 'merged', decided_by = EXCLUDED.decided_by, decided_at = now(), updated_at = now(),
               score = CASE WHEN $7 THEN EXCLUDED.score ELSE merge_candidate.score END,
               features = CASE WHEN $7 THEN EXCLUDED.features ELSE merge_candidate.features END",
    )
    .bind(Uuid::now_v7())
    .bind(pa)
    .bind(pb)
    .bind(opts.score.unwrap_or(1.0))
    .bind(&pair_features)
    .bind(staff_from_actor(actor))
    .bind(opts.score.is_some())
    .execute(&mut *conn)
    .await
    .db()?;

    // 9. Crawl state (keep the earlier next_due_at on conflict), disputes,
    //    tips, analysis requests.
    let crawl_survivor_prev = agg2(
        conn,
        &format!(
            "SELECT COALESCE(jsonb_agg(jsonb_build_object('connector', s.connector, 'next_due_at', s.next_due_at)), {EMPTY_ARRAY})
             FROM crawl_state s JOIN crawl_state m ON m.connector = s.connector AND m.entity_id = $2
             WHERE s.entity_id = $1"
        ),
        sid,
        mid,
    )
    .await?;
    exec2(
        conn,
        "UPDATE crawl_state s SET next_due_at = LEAST(s.next_due_at, m.next_due_at)
         FROM crawl_state m WHERE s.entity_id = $1 AND m.entity_id = $2 AND m.connector = s.connector",
        sid,
        mid,
    )
    .await?;
    let crawl_deleted = agg2(
        conn,
        &format!(
            "WITH d AS (
               DELETE FROM crawl_state m USING crawl_state s
               WHERE m.entity_id = $2 AND s.entity_id = $1 AND s.connector = m.connector
               RETURNING to_jsonb(m) AS j)
             SELECT COALESCE(jsonb_agg(j), {EMPTY_ARRAY}) FROM d"
        ),
        sid,
        mid,
    )
    .await?;
    let crawl_moved = agg2(
        conn,
        &format!(
            "WITH u AS (UPDATE crawl_state SET entity_id = $1 WHERE entity_id = $2 RETURNING connector)
             SELECT COALESCE(jsonb_agg(connector), {EMPTY_ARRAY}) FROM u"
        ),
        sid,
        mid,
    )
    .await?;
    moved.insert("crawl_state_survivor_prev".into(), crawl_survivor_prev);
    moved.insert("crawl_state_deleted".into(), crawl_deleted);
    moved.insert("crawl_state_moved".into(), crawl_moved);
    for table in ["dispute", "tip", "analysis_request"] {
        let ids = agg2(
            conn,
            &format!(
                "WITH u AS (UPDATE {table} SET entity_id = $1 WHERE entity_id = $2 RETURNING id)
                 SELECT COALESCE(jsonb_agg(id), {EMPTY_ARRAY}) FROM u"
            ),
            sid,
            mid,
        )
        .await?;
        moved.insert(format!("{table}s"), ids);
    }

    // 10 / 11. The entity rows.
    moved.insert(
        "merged_entity".into(),
        json!({ "status": m.status.as_str() }),
    );
    moved.insert(
        "survivor_entity".into(),
        json!({
            "country_filled": s.country.is_none() && m.country.is_some(),
            "begin_year_filled": s.begin_year.is_none() && m.begin_year.is_some(),
            "end_year_filled": s.end_year.is_none() && m.end_year.is_some(),
            "disambiguation_filled": s.disambiguation.is_none() && m.disambiguation.is_some(),
            "in_scope": s.in_scope,
            "merged_search_demand": m.search_demand,
        }),
    );
    exec2(
        conn,
        "UPDATE entity SET status = 'merged', merged_into = $1, updated_at = now() WHERE id = $2",
        sid,
        mid,
    )
    .await?;
    exec2(
        conn,
        "UPDATE entity s
         SET country = COALESCE(s.country, m.country),
             begin_year = COALESCE(s.begin_year, m.begin_year),
             end_year = COALESCE(s.end_year, m.end_year),
             disambiguation = COALESCE(s.disambiguation, m.disambiguation),
             in_scope = s.in_scope OR m.in_scope,
             search_demand = s.search_demand + m.search_demand,
             updated_at = now()
         FROM entity m WHERE s.id = $1 AND m.id = $2",
        sid,
        mid,
    )
    .await?;

    // 12. The log.
    let log_id = Uuid::now_v7();
    sqlx::query("INSERT INTO entity_merge_log (id, op, survivor_id, merged_id, moved, actor) VALUES ($1, 'merge', $2, $3, $4, $5)")
        .bind(log_id)
        .bind(sid)
        .bind(mid)
        .bind(Value::Object(moved))
        .bind(actor)
        .execute(&mut *conn)
        .await
        .db()?;

    // 13. Audit, follow-up jobs, notifications.
    audit::append(
        conn,
        &AuditEntry::new(actor, "entity.merge")
            .target("entity", survivor)
            .payload(json!({
                "merged_id": merged,
                "merge_log_id": log_id,
                "reason": opts.reason,
                "score": opts.score,
                "mentions_moved": mentions_moved_n,
                "claims_moved": claims_moved_n,
            })),
    )
    .await?;
    enqueue_resolve_for_neighbours(conn, survivor).await?;
    queue::enqueue(
        conn,
        &AssessmentScore {
            v: 1,
            entity_id: survivor,
            run_id: None,
            reason: Some("merge".to_owned()),
        },
        EnqueueOpts::default(),
    )
    .await?;
    if mentions_moved_n > 0 || claims_moved_n > 0 {
        queue::enqueue(
            conn,
            &AnalysisRun::new(survivor, AnalysisTrigger::NewEvidence),
            EnqueueOpts::priority(AnalysisTrigger::NewEvidence.priority()),
        )
        .await?;
    }
    crate::notify(conn, channels::ALIASES, &survivor.to_string()).await?;
    crate::notify(conn, channels::PUBLIC_INVALIDATE, &survivor.to_string()).await?;
    crate::notify(conn, channels::PUBLIC_INVALIDATE, &merged.to_string()).await?;
    metrics::counter!("bb_er_merges_total", "actor" => if actor.starts_with("staff:") { "staff" } else { "auto" })
        .increment(1);
    Ok(log_id)
}

/// Enqueues `er.resolve` for an entity and up to 50 of its graph neighbours
/// (a merge changes their shared-member and shared-release counts).
async fn enqueue_resolve_for_neighbours(conn: &mut Conn, id: EntityId) -> Result<()> {
    let neighbours: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT n.id
         FROM edge g
         JOIN entity n ON n.id = CASE WHEN g.src_id = $1 THEN g.dst_id ELSE g.src_id END
         WHERE (g.src_id = $1 OR g.dst_id = $1)
           AND g.kind IN ('member_of', 'released_on', 'split_with', 'collab')
           AND n.status = 'active' AND n.kind IN ('band', 'person', 'label')
         LIMIT 50",
    )
    .bind(id.0)
    .fetch_all(&mut *conn)
    .await
    .db()?;
    queue::enqueue(
        conn,
        &ErResolve::entity(id),
        EnqueueOpts::priority(priority::BACKFILL_MAX),
    )
    .await?;
    for n in neighbours {
        queue::enqueue(
            conn,
            &ErResolve::entity(EntityId(n)),
            EnqueueOpts::priority(priority::BACKFILL_MIN),
        )
        .await?;
    }
    Ok(())
}

/// Which of two entities survives a merge, by the deterministic rule: the
/// one with a published assessment; else more external IDs; else more edges;
/// else the lower (older) ID. Returns `(survivor, merged)`.
pub async fn choose_survivor(
    conn: &mut Conn,
    a: EntityId,
    b: EntityId,
) -> Result<(EntityId, EntityId)> {
    let rows: Vec<(Uuid, bool, i64, i64)> = sqlx::query_as(
        "SELECT e.id,
                EXISTS (SELECT 1 FROM assessment x WHERE x.entity_id = e.id AND x.status = 'published'),
                (SELECT count(*) FROM entity_external_id x WHERE x.entity_id = e.id),
                (SELECT count(*) FROM edge g WHERE g.src_id = e.id OR g.dst_id = e.id)
         FROM entity e WHERE e.id = ANY($1)",
    )
    .bind(vec![a.0, b.0])
    .fetch_all(conn)
    .await
    .db()?;
    let find = |id: Uuid| rows.iter().find(|r| r.0 == id).copied();
    let (Some(ra), Some(rb)) = (find(a.0), find(b.0)) else {
        return Err(Error::not_found("entity of a merge pair"));
    };
    let a_wins = pick_survivor((ra.1, ra.2, ra.3, ra.0), (rb.1, rb.2, rb.3, rb.0));
    Ok(if a_wins { (a, b) } else { (b, a) })
}

/// The survivor rule on plain values `(published, external IDs, edges, id)`.
/// Returns whether the first entity survives.
#[must_use]
pub fn pick_survivor(a: (bool, i64, i64, Uuid), b: (bool, i64, i64, Uuid)) -> bool {
    if a.0 != b.0 {
        return a.0;
    }
    if a.1 != b.1 {
        return a.1 > b.1;
    }
    if a.2 != b.2 {
        return a.2 > b.2;
    }
    a.3 < b.3
}

// ---------------------------------------------------------------------------
// Undo
// ---------------------------------------------------------------------------

/// What an undo did; shown by the admin console and stored in the audit log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UndoReport {
    /// The merge that was reversed.
    pub merge_log_id: Uuid,
    /// The entity that had survived.
    pub survivor_id: EntityId,
    /// The entity that is active again.
    pub merged_id: EntityId,
    /// Rows put back from the log (re-pointed or re-inserted).
    pub rows_restored: u64,
    /// Rows created after the merge that were assigned by rule.
    pub rows_reassigned: u64,
    /// Things a reviewer has to look at.
    pub needs_attention: Vec<String>,
}

#[derive(Debug, sqlx::FromRow)]
struct MergeLogRow {
    op: String,
    survivor_id: Uuid,
    merged_id: Uuid,
    moved: Value,
    at: OffsetDateTime,
    undone_at: Option<OffsetDateTime>,
}

/// Reverses a merge recorded in `entity_merge_log`.
pub async fn undo_merge(conn: &mut Conn, merge_log_id: Uuid, actor: &str) -> Result<()> {
    undo_merge_report(conn, merge_log_id, actor)
        .await
        .map(|_| ())
}

/// As [`undo_merge`], returning the report of rows restored, reassigned and
/// needing attention.
#[allow(clippy::too_many_lines)]
pub async fn undo_merge_report(
    conn: &mut Conn,
    merge_log_id: Uuid,
    actor: &str,
) -> Result<UndoReport> {
    let log: Option<MergeLogRow> = sqlx::query_as(
        "SELECT op, survivor_id, merged_id, moved, at, undone_at FROM entity_merge_log WHERE id = $1 FOR UPDATE",
    )
    .bind(merge_log_id)
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    let log = log.ok_or_else(|| Error::not_found(format!("merge log {merge_log_id}")))?;
    if log.undone_at.is_some() {
        return Err(Error::conflict("this merge has already been undone"));
    }
    if log.op != "merge" {
        return Err(Error::invalid(
            "a split is undone by merging the new entity back, not by undo",
        ));
    }
    let (sid, mid) = (log.survivor_id, log.merged_id);
    let locked = entity::lock(conn, &[EntityId(sid), EntityId(mid)]).await?;
    let s = locked
        .iter()
        .find(|e| e.id.0 == sid)
        .ok_or_else(|| Error::not_found(format!("entity {sid}")))?;
    let m = locked
        .iter()
        .find(|e| e.id.0 == mid)
        .ok_or_else(|| Error::not_found(format!("entity {mid}")))?;
    if s.status == EntityStatus::Merged {
        return Err(Error::conflict(
            "the survivor has itself been merged since; undo that later merge first",
        ));
    }
    if m.status != EntityStatus::Merged || m.merged_into != Some(EntityId(sid)) {
        return Err(Error::conflict(
            "the merged entity no longer points at this survivor",
        ));
    }
    let moved = &log.moved;
    let mut restored: u64 = 0;
    let mut reassigned: u64 = 0;
    let mut attention: Vec<String> = Vec::new();

    // Entity rows.
    let prev_status = moved
        .get("merged_entity")
        .and_then(|v| v.get("status"))
        .and_then(Value::as_str)
        .filter(|st| *st == "hidden")
        .unwrap_or("active");
    sqlx::query("UPDATE entity SET status = $2::entity_status, merged_into = NULL, updated_at = now() WHERE id = $1")
        .bind(mid)
        .bind(prev_status)
        .execute(&mut *conn)
        .await
        .db()?;
    let sv = moved
        .get("survivor_entity")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let flag = |k: &str| sv.get(k).and_then(Value::as_bool).unwrap_or(false);
    sqlx::query(
        "UPDATE entity SET
           country = CASE WHEN $2 THEN NULL ELSE country END,
           begin_year = CASE WHEN $3 THEN NULL ELSE begin_year END,
           end_year = CASE WHEN $4 THEN NULL ELSE end_year END,
           disambiguation = CASE WHEN $5 THEN NULL ELSE disambiguation END,
           in_scope = CASE WHEN $6 THEN in_scope ELSE false END,
           search_demand = GREATEST(search_demand - $7, 0),
           updated_at = now()
         WHERE id = $1",
    )
    .bind(sid)
    .bind(flag("country_filled"))
    .bind(flag("begin_year_filled"))
    .bind(flag("end_year_filled"))
    .bind(flag("disambiguation_filled"))
    .bind(sv.get("in_scope").and_then(Value::as_bool).unwrap_or(true))
    .bind(
        i32::try_from(
            sv.get("merged_search_demand")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        )
        .unwrap_or(0),
    )
    .execute(&mut *conn)
    .await
    .db()?;
    restored += exec2_ids(
        conn,
        "UPDATE entity SET merged_into = $2, updated_at = now() WHERE id = ANY($3) AND merged_into = $1",
        sid,
        mid,
        &uuid_list(moved.get("flattened")),
    )
    .await?;

    // Disputes, tips, analysis requests.
    for table in ["dispute", "tip", "analysis_request"] {
        restored += exec2_ids(
            conn,
            &format!("UPDATE {table} SET entity_id = $2 WHERE id = ANY($3) AND entity_id = $1"),
            sid,
            mid,
            &uuid_list(moved.get(format!("{table}s"))),
        )
        .await?;
    }

    // Crawl state.
    if let Some(prev) = moved.get("crawl_state_survivor_prev") {
        exec2_json(
            conn,
            "UPDATE crawl_state s SET next_due_at = x.next_due_at
             FROM jsonb_to_recordset($3::jsonb) AS x(connector text, next_due_at timestamptz)
             WHERE s.entity_id = $1 AND s.connector = x.connector AND $2::uuid IS NOT NULL",
            sid,
            mid,
            prev,
        )
        .await?;
    }
    let crawl_moved: Vec<String> = moved
        .get("crawl_state_moved")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if !crawl_moved.is_empty() {
        restored += sqlx::query(
            "UPDATE crawl_state c SET entity_id = $2
             WHERE c.entity_id = $1 AND c.connector = ANY($3)
               AND NOT EXISTS (SELECT 1 FROM crawl_state o WHERE o.entity_id = $2 AND o.connector = c.connector)",
        )
        .bind(sid)
        .bind(mid)
        .bind(&crawl_moved)
        .execute(&mut *conn)
        .await
        .db()?
        .rows_affected();
    }
    if let Some(rows) = moved.get("crawl_state_deleted") {
        restored += exec_json(
            conn,
            "INSERT INTO crawl_state SELECT * FROM jsonb_populate_recordset(NULL::crawl_state, $1::jsonb)
             ON CONFLICT DO NOTHING",
            rows,
        )
        .await?;
    }

    // Merge candidates: put the pre-merge rows back.
    if let Some(rows) = moved.get("merge_candidates") {
        let ids = field_uuid_list(Some(rows), "id");
        if !ids.is_empty() {
            sqlx::query("DELETE FROM merge_candidate WHERE id = ANY($1)")
                .bind(&ids)
                .execute(&mut *conn)
                .await
                .db()?;
            restored += exec_json(
                conn,
                "INSERT INTO merge_candidate SELECT * FROM jsonb_populate_recordset(NULL::merge_candidate, $1::jsonb)
                 ON CONFLICT DO NOTHING",
                rows,
            )
            .await?;
        }
    }

    // Assessments: the merged entity's rows go back (they stay superseded;
    // nothing is resurrected). Assessments built on the merged claim set are
    // taken out of circulation.
    restored += exec2_ids(
        conn,
        "UPDATE assessment SET entity_id = $2, updated_at = now() WHERE id = ANY($3) AND entity_id = $1",
        sid,
        mid,
        &field_uuid_list(moved.get("assessments"), "id"),
    )
    .await?;
    let superseded_after = sqlx::query(
        "UPDATE assessment SET status = 'superseded', superseded_at = now(), updated_at = now()
         WHERE entity_id = $1 AND created_at > $2 AND status IN ('draft', 'in_review')",
    )
    .bind(sid)
    .bind(log.at)
    .execute(&mut *conn)
    .await
    .db()?
    .rows_affected();
    reassigned += superseded_after;
    let pulled: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE assessment SET status = 'in_review', updated_at = now()
         WHERE entity_id = $1 AND status = 'published' AND created_at > $2
           AND COALESCE(override_tier, tier) IN (1, 3, 4)
         RETURNING id",
    )
    .bind(sid)
    .bind(log.at)
    .fetch_all(&mut *conn)
    .await
    .db()?;
    let incident = !pulled.is_empty()
        || sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM assessment WHERE entity_id = $1 AND status = 'published' AND created_at > $2)",
        )
        .bind(sid)
        .bind(log.at)
        .fetch_one(&mut *conn)
        .await
        .db()?;
    for id in &pulled {
        attention.push(format!(
            "assessment {id} was public and built on the merged claim set; it is back in review"
        ));
    }

    // Claims named in the log.
    if let Some(rows) = moved.get("claims_flagged") {
        exec_json(
            conn,
            "UPDATE claim c SET review_note = x.review_note, updated_at = now()
             FROM jsonb_to_recordset($1::jsonb) AS x(id uuid, review_note text)
             WHERE c.id = x.id AND c.review_note = 'duplicate after merge'",
            rows,
        )
        .await?;
    }
    restored += exec2_ids(
        conn,
        "UPDATE claim SET subject_entity_id = $2, updated_at = now() WHERE id = ANY($3) AND subject_entity_id = $1",
        sid,
        mid,
        &uuid_list(moved.get("claims_subject")),
    )
    .await?;
    restored += exec2_ids(
        conn,
        "UPDATE claim SET related_entity_id = $2, updated_at = now() WHERE id = ANY($3) AND related_entity_id = $1",
        sid,
        mid,
        &uuid_list(moved.get("claims_related")),
    )
    .await?;

    // doc_entity.
    exec2_ids(
        conn,
        "UPDATE doc_entity SET relation = 'mentions'
         WHERE entity_id = $1 AND doc_id = ANY($3) AND relation = 'about' AND $2::uuid IS NOT NULL",
        sid,
        mid,
        &uuid_list(moved.get("doc_entity_upgraded")),
    )
    .await?;
    restored += exec2_ids(
        conn,
        "UPDATE doc_entity SET entity_id = $2 WHERE entity_id = $1 AND doc_id = ANY($3)",
        sid,
        mid,
        &uuid_list(moved.get("doc_entity_moved")),
    )
    .await?;
    if let Some(rows) = moved.get("doc_entity_deleted") {
        restored += exec_json(
            conn,
            "INSERT INTO doc_entity SELECT * FROM jsonb_populate_recordset(NULL::doc_entity, $1::jsonb)
             ON CONFLICT DO NOTHING",
            rows,
        )
        .await?;
    }

    // Edges.
    if let Some(rows) = moved.get("edges_moved") {
        restored += exec_json(
            conn,
            "UPDATE edge e SET src_id = x.src_id, dst_id = x.dst_id, via_release_id = x.via_release_id
             FROM jsonb_to_recordset($1::jsonb) AS x(id uuid, src_id uuid, dst_id uuid, via_release_id uuid)
             WHERE e.id = x.id",
            rows,
        )
        .await?;
    }
    if let Some(rows) = moved.get("edges_deleted") {
        restored += exec_json(
            conn,
            "INSERT INTO edge SELECT * FROM jsonb_populate_recordset(NULL::edge, $1::jsonb) ON CONFLICT DO NOTHING",
            rows,
        )
        .await?;
    }
    let later_edges: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM edge WHERE (src_id = $1 OR dst_id = $1) AND created_at > $2",
    )
    .bind(sid)
    .bind(log.at)
    .fetch_one(&mut *conn)
    .await
    .db()?;
    if later_edges > 0 {
        attention.push(format!("{later_edges} edge(s) added after the merge stay on the survivor; check which entity they belong to"));
    }

    // Aliases: re-point by ID, then re-insert the deduplicated ones.
    restored += exec2_ids(
        conn,
        "UPDATE entity_alias SET entity_id = $2 WHERE id = ANY($3) AND entity_id = $1",
        sid,
        mid,
        &uuid_list(moved.get("aliases_moved")),
    )
    .await?;
    if let Some(rows) = moved.get("aliases_deleted") {
        restored += exec_json(
            conn,
            "INSERT INTO entity_alias SELECT * FROM jsonb_populate_recordset(NULL::entity_alias, $1::jsonb)
             ON CONFLICT DO NOTHING",
            rows,
        )
        .await?;
    }
    let later_aliases: i64 =
        sqlx::query_scalar("SELECT count(*) FROM entity_alias WHERE entity_id = $1 AND id > $2")
            .bind(sid)
            .bind(merge_log_id)
            .fetch_one(&mut *conn)
            .await
            .db()?;
    if later_aliases > 0 {
        attention.push(format!(
            "{later_aliases} alias(es) added after the merge stay on the survivor"
        ));
    }

    // S1 scores.
    if let Some(rows) = moved.get("relevance_moved") {
        restored += exec2_json(
            conn,
            "UPDATE chunk_relevance r SET entity_id = $2
             FROM jsonb_to_recordset($3::jsonb) AS x(chunk_id uuid, s1_version text)
             WHERE r.entity_id = $1 AND r.chunk_id = x.chunk_id AND r.s1_version = x.s1_version
               AND NOT EXISTS (SELECT 1 FROM chunk_relevance o
                               WHERE o.entity_id = $2 AND o.chunk_id = x.chunk_id AND o.s1_version = x.s1_version)",
            sid,
            mid,
            rows,
        )
        .await?;
    }
    if let Some(rows) = moved.get("relevance_deleted") {
        restored += exec_json(
            conn,
            "INSERT INTO chunk_relevance SELECT * FROM jsonb_populate_recordset(NULL::chunk_relevance, $1::jsonb)
             ON CONFLICT DO NOTHING",
            rows,
        )
        .await?;
    }

    // Mentions: those in the log go back by primary key with their alias.
    if let Some(rows) = moved.get("mentions_moved") {
        restored += exec2_json(
            conn,
            "UPDATE chunk_mention m SET entity_id = $2, alias_id = a.id
             FROM jsonb_to_recordset($3::jsonb) AS x(chunk_id uuid, start_byte integer, alias_id uuid)
             LEFT JOIN entity_alias a ON a.id = x.alias_id
             WHERE m.entity_id = $1 AND m.chunk_id = x.chunk_id AND m.start_byte = x.start_byte",
            sid,
            mid,
            rows,
        )
        .await?;
    }
    if let Some(rows) = moved.get("mentions_deleted") {
        restored += exec_json(
            conn,
            "INSERT INTO chunk_mention
             SELECT r.* FROM jsonb_populate_recordset(NULL::chunk_mention, $1::jsonb) r
             JOIN chunk c ON c.id = r.chunk_id
             ON CONFLICT DO NOTHING",
            rows,
        )
        .await?;
    }
    // Mentions created after the merge follow their alias.
    exec2(
        conn,
        "DELETE FROM chunk_mention m USING entity_alias a
         WHERE m.entity_id = $1 AND m.alias_id = a.id AND a.entity_id = $2
           AND EXISTS (SELECT 1 FROM chunk_mention o
                       WHERE o.chunk_id = m.chunk_id AND o.entity_id = $2 AND o.start_byte = m.start_byte)",
        sid,
        mid,
    )
    .await?;
    reassigned += exec2(
        conn,
        "UPDATE chunk_mention m SET entity_id = $2 FROM entity_alias a
         WHERE m.entity_id = $1 AND m.alias_id = a.id AND a.entity_id = $2",
        sid,
        mid,
    )
    .await?;
    // Mentions made after the merge through an alias both entities had are
    // ambiguous now: delete them and let the backfill re-tag the documents.
    let shared_aliases = field_uuid_list(moved.get("aliases_deleted"), "survivor_alias_id");
    let mut retag_docs: Vec<Uuid> = Vec::new();
    if !shared_aliases.is_empty() {
        retag_docs = sqlx::query_scalar(
            "WITH d AS (
               DELETE FROM chunk_mention m USING chunk c
               WHERE m.chunk_id = c.id AND m.entity_id = $1 AND m.alias_id = ANY($2) AND c.created_at > $3
               RETURNING c.doc_id)
             SELECT DISTINCT doc_id FROM d",
        )
        .bind(sid)
        .bind(&shared_aliases)
        .bind(log.at)
        .fetch_all(&mut *conn)
        .await
        .db()?;
    }

    // External IDs.
    if let Some(rows) = moved.get("external_ids") {
        restored += exec2_json(
            conn,
            "UPDATE entity_external_id x SET entity_id = $2
             FROM jsonb_to_recordset($3::jsonb) AS k(source text, external_id text)
             WHERE x.source = k.source AND x.external_id = k.external_id AND x.entity_id = $1",
            sid,
            mid,
            rows,
        )
        .await?;
    }

    // Claims created after the merge: subject follows the mention that
    // covers the claim's chunk; undecidable ones go back to review.
    let (claims_to_merged, claims_unclear): (i64, i64) = sqlx::query_as(
        "WITH post AS (
           SELECT c.id, c.chunk_id FROM claim c WHERE c.subject_entity_id = $1 AND c.created_at > $3
         ), cov AS (
           SELECT p.id,
                  EXISTS (SELECT 1 FROM chunk_mention x WHERE x.chunk_id = p.chunk_id AND x.entity_id = $1) AS s_cov,
                  EXISTS (SELECT 1 FROM chunk_mention x WHERE x.chunk_id = p.chunk_id AND x.entity_id = $2) AS m_cov
           FROM post p
         ), u AS (
           UPDATE claim c
           SET subject_entity_id = CASE WHEN cov.m_cov AND NOT cov.s_cov THEN $2 ELSE c.subject_entity_id END,
               review_status = CASE WHEN cov.s_cov = cov.m_cov THEN 'pending'::review_status ELSE c.review_status END,
               review_note = CASE WHEN cov.s_cov = cov.m_cov THEN 'needs subject check after unmerge' ELSE c.review_note END,
               updated_at = now()
           FROM cov WHERE c.id = cov.id AND (cov.m_cov OR cov.s_cov = cov.m_cov)
           RETURNING (cov.m_cov AND NOT cov.s_cov) AS to_merged)
         SELECT count(*) FILTER (WHERE to_merged), count(*) FILTER (WHERE NOT to_merged) FROM u",
    )
    .bind(sid)
    .bind(mid)
    .bind(log.at)
    .fetch_one(&mut *conn)
    .await
    .db()?;
    reassigned += u64::try_from(claims_to_merged).unwrap_or(0);
    if claims_unclear > 0 {
        attention.push(format!(
            "{claims_unclear} claim(s) made after the merge need a subject check"
        ));
    }

    // Close the log, fix the pair, audit, re-score.
    sqlx::query("UPDATE entity_merge_log SET undone_at = now() WHERE id = $1")
        .bind(merge_log_id)
        .execute(&mut *conn)
        .await
        .db()?;
    let (pa, pb) = ordered(sid, mid);
    sqlx::query(
        "INSERT INTO merge_candidate (id, a_id, b_id, score, features, status, decided_by, decided_at)
         VALUES ($1, $2, $3, 0, jsonb_build_object('reason', 'unmerged', 'er_ruleset_version', $5::int), 'distinct', $4, now())
         ON CONFLICT (a_id, b_id) DO UPDATE
           SET status = 'distinct', decided_by = EXCLUDED.decided_by, decided_at = now(), updated_at = now(),
               features = merge_candidate.features || jsonb_build_object('er_ruleset_version', $5::int)",
    )
    .bind(Uuid::now_v7())
    .bind(pa)
    .bind(pb)
    .bind(staff_from_actor(actor))
    .bind(ER_RULESET_VERSION)
    .execute(&mut *conn)
    .await
    .db()?;

    let report = UndoReport {
        merge_log_id,
        survivor_id: EntityId(sid),
        merged_id: EntityId(mid),
        rows_restored: restored,
        rows_reassigned: reassigned,
        needs_attention: attention,
    };
    audit::append(
        conn,
        &AuditEntry::new(actor, "entity.unmerge")
            .target("entity", sid)
            .payload(json!({
                "merged_id": mid,
                "merge_log_id": merge_log_id,
                "incident": incident,
                "rows_restored": report.rows_restored,
                "rows_reassigned": report.rows_reassigned,
                "needs_attention": report.needs_attention,
            })),
    )
    .await?;
    for id in [sid, mid] {
        queue::enqueue(
            conn,
            &AssessmentScore {
                v: 1,
                entity_id: EntityId(id),
                run_id: None,
                reason: Some("unmerge".to_owned()),
            },
            EnqueueOpts::priority(priority::STAFF),
        )
        .await?;
        crate::notify(conn, channels::PUBLIC_INVALIDATE, &id.to_string()).await?;
    }
    enqueue_mention_backfill(
        conn,
        &format!("unmerge:{merge_log_id}"),
        &[sid, mid],
        &retag_docs,
    )
    .await?;
    crate::notify(conn, channels::ALIASES, &sid.to_string()).await?;
    metrics::counter!("bb_er_undo_total").increment(1);
    Ok(report)
}

/// Enqueues a `maint.mention_backfill` job for explicit entities and
/// documents. The dedup key carries `tag`, so the arguments of one request
/// are never swallowed by another.
pub async fn enqueue_mention_backfill(
    conn: &mut Conn,
    tag: &str,
    entity_ids: &[Uuid],
    doc_ids: &[Uuid],
) -> Result<()> {
    let kind = bb_core::jobs::kind::MAINT_MENTION_BACKFILL;
    queue::enqueue_raw(
        conn,
        NewJob {
            queue: bb_core::jobs::queue::MAINT.to_owned(),
            kind: kind.to_owned(),
            payload: json!({ "v": 1, "entity_ids": entity_ids, "doc_ids": doc_ids }),
            priority: priority::BACKFILL_MAX,
            run_at: None,
            dedup_key: Some(format!("{kind}:{tag}")),
            max_attempts: 3,
            trace_parent: None,
        },
    )
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Distinct
// ---------------------------------------------------------------------------

/// Marks a candidate pair as distinct (`decided_by` may be `None` for system
/// decisions). A pair decided distinct is not proposed again by the same
/// `er_ruleset_version`.
pub async fn mark_distinct(
    conn: &mut Conn,
    candidate_id: MergeCandidateId,
    decided_by: Option<StaffId>,
) -> Result<()> {
    let pair: Option<(Uuid, Uuid)> = sqlx::query_as(
        "UPDATE merge_candidate
         SET status = 'distinct', decided_by = $2, decided_at = now(), updated_at = now(),
             features = features || jsonb_build_object('er_ruleset_version', $3::int)
         WHERE id = $1 AND status <> 'merged'
         RETURNING a_id, b_id",
    )
    .bind(candidate_id.0)
    .bind(decided_by.map(|s| s.0))
    .bind(ER_RULESET_VERSION)
    .fetch_optional(&mut *conn)
    .await
    .db()?;
    let Some((a, b)) = pair else {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM merge_candidate WHERE id = $1)")
                .bind(candidate_id.0)
                .fetch_one(&mut *conn)
                .await
                .db()?;
        return Err(if exists {
            Error::conflict("this pair has been merged; undo the merge instead")
        } else {
            Error::not_found(format!("merge candidate {candidate_id}"))
        });
    };
    let actor = decided_by.map_or_else(|| SYSTEM_ACTOR.to_owned(), audit::actor::staff);
    audit::append(
        conn,
        &AuditEntry::new(actor, "merge_candidate.distinct")
            .target("merge_candidate", candidate_id)
            .payload(json!({ "a_id": a, "b_id": b })),
    )
    .await?;
    metrics::counter!("bb_er_candidates_total", "outcome" => "distinct").increment(1);
    Ok(())
}

// ---------------------------------------------------------------------------
// Split
// ---------------------------------------------------------------------------

/// Which rows of an entity go to the new entity in a split.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct SplitAssignment {
    /// Name of the new entity.
    pub name: String,
    /// Reviewer-supplied disambiguation.
    #[serde(default)]
    pub disambiguation: Option<String>,
    /// ISO country code.
    #[serde(default)]
    pub country: Option<String>,
    /// First active year.
    #[serde(default)]
    pub begin_year: Option<i16>,
    /// Last active year.
    #[serde(default)]
    pub end_year: Option<i16>,
    /// `entity_alias.id`s that move.
    #[serde(default)]
    pub alias_ids: Vec<Uuid>,
    /// `(source, external_id)` pairs that move.
    #[serde(default)]
    pub external_ids: Vec<(String, String)>,
    /// `edge.id`s that move.
    #[serde(default)]
    pub edge_ids: Vec<Uuid>,
    /// Documents whose `about` row moves.
    #[serde(default)]
    pub about_doc_ids: Vec<Uuid>,
}

/// Result of a split.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SplitResult {
    /// The entity created by the split.
    pub new_entity_id: EntityId,
    /// The `entity_merge_log` row (`op = 'split'`).
    pub log_id: Uuid,
    /// Claims of the original that now wait for assignment.
    pub claims_pending: u64,
}

/// Splits an entity that is really two things. Creates a new entity, moves
/// the listed aliases, external IDs, edges and `about` rows to it (mentions
/// follow their alias), sends every claim of the original back to review,
/// retires its assessments, and logs the operation with `op = 'split'`. A
/// split is undone by merging the new entity back.
#[allow(clippy::too_many_lines)]
pub async fn split_entity(
    conn: &mut Conn,
    entity_id: EntityId,
    assignment: &SplitAssignment,
    actor: &str,
) -> Result<SplitResult> {
    let locked = entity::lock(conn, &[entity_id]).await?;
    let a = locked
        .first()
        .ok_or_else(|| Error::not_found(format!("entity {entity_id}")))?
        .clone();
    if a.status == EntityStatus::Merged {
        return Err(Error::conflict(
            "a merged entity cannot be split; split its survivor",
        ));
    }
    if assignment.name.trim().is_empty() {
        return Err(Error::invalid("the new entity needs a name"));
    }
    let b = EntityId::new();
    entity::insert(
        conn,
        &entity::NewEntity {
            id: b,
            kind: a.kind,
            canonical_name: assignment.name.clone(),
            disambiguation: assignment.disambiguation.clone(),
            country: assignment.country.clone(),
            begin_year: assignment.begin_year,
            end_year: assignment.end_year,
            in_scope: a.in_scope,
        },
    )
    .await?;
    let (aid, bid) = (entity_id.0, b.0);
    let mut moved = Map::new();
    moved.insert("v".into(), json!(1));

    let aliases: Vec<Uuid> = if assignment.alias_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar("UPDATE entity_alias SET entity_id = $2 WHERE entity_id = $1 AND id = ANY($3) RETURNING id")
            .bind(aid)
            .bind(bid)
            .bind(&assignment.alias_ids)
            .fetch_all(&mut *conn)
            .await
            .db()?
    };
    super::alias::upsert(
        conn,
        &super::alias::NewAlias {
            entity_id: b,
            alias: assignment.name.clone(),
            lang: None,
            kind: "primary".to_owned(),
            source: "split".to_owned(),
        },
    )
    .await?;
    moved.insert("aliases_moved".into(), json!(aliases));

    let mut ext_moved: Vec<Value> = Vec::new();
    for (source, external_id) in &assignment.external_ids {
        let n = sqlx::query("UPDATE entity_external_id SET entity_id = $2 WHERE entity_id = $1 AND source = $3 AND external_id = $4")
            .bind(aid)
            .bind(bid)
            .bind(source)
            .bind(external_id)
            .execute(&mut *conn)
            .await
            .db()?
            .rows_affected();
        if n == 1 {
            ext_moved.push(json!({ "source": source, "external_id": external_id }));
        }
    }
    moved.insert("external_ids".into(), Value::Array(ext_moved));

    let edges_moved: Value = if assignment.edge_ids.is_empty() {
        empty_array()
    } else {
        sqlx::query_scalar::<_, Value>(crate::dynsql(&format!(
            "WITH pre AS (
               SELECT e.id, e.src_id AS old_src, e.dst_id AS old_dst, e.via_release_id AS old_via,
                      CASE WHEN e.src_id = $1 THEN $2 ELSE e.src_id END AS s0,
                      CASE WHEN e.dst_id = $1 THEN $2 ELSE e.dst_id END AS d0
               FROM edge e WHERE e.id = ANY($3) AND (e.src_id = $1 OR e.dst_id = $1)
             ), u AS (
               UPDATE edge e
               SET src_id = CASE WHEN e.kind = 'split_with' THEN LEAST(pre.s0, pre.d0) ELSE pre.s0 END,
                   dst_id = CASE WHEN e.kind = 'split_with' THEN GREATEST(pre.s0, pre.d0) ELSE pre.d0 END
               FROM pre WHERE e.id = pre.id
               RETURNING jsonb_build_object('id', e.id, 'src_id', pre.old_src, 'dst_id', pre.old_dst,
                                            'via_release_id', pre.old_via) AS j)
             SELECT COALESCE(jsonb_agg(j), {EMPTY_ARRAY}) FROM u"
        )))
        .bind(aid)
        .bind(bid)
        .bind(&assignment.edge_ids)
        .fetch_one(&mut *conn)
        .await
        .db()?
    };
    moved.insert("edges_moved".into(), edges_moved);

    let about_moved: Vec<Uuid> = if assignment.about_doc_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar(
            "UPDATE doc_entity SET entity_id = $2
             WHERE entity_id = $1 AND relation = 'about' AND doc_id = ANY($3) RETURNING doc_id",
        )
        .bind(aid)
        .bind(bid)
        .bind(&assignment.about_doc_ids)
        .fetch_all(&mut *conn)
        .await
        .db()?
    };
    moved.insert("doc_entity_moved".into(), json!(about_moved));

    // Mentions follow their alias.
    let mentions: Value = if aliases.is_empty() {
        empty_array()
    } else {
        sqlx::query_scalar::<_, Value>(crate::dynsql(&format!(
            "WITH u AS (
               UPDATE chunk_mention SET entity_id = $2 WHERE entity_id = $1 AND alias_id = ANY($3)
               RETURNING chunk_id, start_byte, alias_id)
             SELECT COALESCE(jsonb_agg(jsonb_build_object('chunk_id', chunk_id, 'start_byte', start_byte,
                                                          'alias_id', alias_id)), {EMPTY_ARRAY}) FROM u"
        )))
        .bind(aid)
        .bind(bid)
        .bind(&aliases)
        .fetch_one(&mut *conn)
        .await
        .db()?
    };
    moved.insert("mentions_moved".into(), mentions);

    // Claims wait for the reviewer's assignment.
    let claims = agg1(
        conn,
        &format!(
            "WITH pre AS (
               SELECT id, review_status::text AS old_status, review_note AS old_note FROM claim WHERE subject_entity_id = $1
             ), u AS (
               UPDATE claim c SET review_status = 'pending', review_note = 'needs assignment after split', updated_at = now()
               FROM pre WHERE c.id = pre.id
               RETURNING jsonb_build_object('id', c.id, 'review_status', pre.old_status, 'review_note', pre.old_note) AS j)
             SELECT COALESCE(jsonb_agg(j), {EMPTY_ARRAY}) FROM u"
        ),
        aid,
    )
    .await?;
    let claims_pending = arr_len(&claims) as u64;
    moved.insert("claims_pending".into(), claims);

    // Assessments of the original are retired; serious public ones go back
    // to review.
    let assessments = agg1(
        conn,
        &format!(
            "WITH pre AS (
               SELECT id, status::text AS old_status FROM assessment
               WHERE entity_id = $1 AND status IN ('draft', 'in_review', 'published')
             ), u AS (
               UPDATE assessment a
               SET status = CASE WHEN a.status = 'published' AND COALESCE(a.override_tier, a.tier) IN (1, 3, 4)
                                 THEN 'in_review'::assessment_status ELSE 'superseded'::assessment_status END,
                   superseded_at = CASE WHEN a.status = 'published' AND COALESCE(a.override_tier, a.tier) IN (1, 3, 4)
                                        THEN a.superseded_at ELSE now() END,
                   updated_at = now()
               FROM pre WHERE a.id = pre.id
               RETURNING jsonb_build_object('id', a.id, 'status', pre.old_status) AS j)
             SELECT COALESCE(jsonb_agg(j), {EMPTY_ARRAY}) FROM u"
        ),
        aid,
    )
    .await?;
    moved.insert("assessments".into(), assessments);

    let log_id = Uuid::now_v7();
    sqlx::query("INSERT INTO entity_merge_log (id, op, survivor_id, merged_id, moved, actor) VALUES ($1, 'split', $2, $3, $4, $5)")
        .bind(log_id)
        .bind(aid)
        .bind(bid)
        .bind(Value::Object(moved))
        .bind(actor)
        .execute(&mut *conn)
        .await
        .db()?;
    let (pa, pb) = ordered(aid, bid);
    sqlx::query(
        "INSERT INTO merge_candidate (id, a_id, b_id, score, features, status, decided_by, decided_at)
         VALUES ($1, $2, $3, 0, jsonb_build_object('reason', 'split', 'er_ruleset_version', $5::int), 'distinct', $4, now())
         ON CONFLICT (a_id, b_id) DO NOTHING",
    )
    .bind(Uuid::now_v7())
    .bind(pa)
    .bind(pb)
    .bind(staff_from_actor(actor))
    .bind(ER_RULESET_VERSION)
    .execute(&mut *conn)
    .await
    .db()?;

    audit::append(
        conn,
        &AuditEntry::new(actor, "entity.split")
            .target("entity", entity_id)
            .payload(json!({
                "new_entity_id": b,
                "merge_log_id": log_id,
                "aliases": aliases.len(),
                "claims_pending": claims_pending,
            })),
    )
    .await?;
    for id in [entity_id, b] {
        queue::enqueue(
            conn,
            &AssessmentScore {
                v: 1,
                entity_id: id,
                run_id: None,
                reason: Some("split".to_owned()),
            },
            EnqueueOpts::priority(priority::STAFF),
        )
        .await?;
        crate::notify(conn, channels::PUBLIC_INVALIDATE, &id.to_string()).await?;
    }
    queue::enqueue(
        conn,
        &ErResolve::entity(b),
        EnqueueOpts::priority(priority::BACKFILL_MAX),
    )
    .await?;
    enqueue_mention_backfill(conn, &format!("split:{log_id}"), &[aid, bid], &[]).await?;
    crate::notify(conn, channels::ALIASES, &entity_id.to_string()).await?;
    Ok(SplitResult {
        new_entity_id: b,
        log_id,
        claims_pending,
    })
}

// ---------------------------------------------------------------------------
// Candidates
// ---------------------------------------------------------------------------

#[derive(Debug, sqlx::FromRow)]
struct CandidateRow {
    id: Uuid,
    a_id: Uuid,
    b_id: Uuid,
    score: f32,
    features: Value,
    status: String,
    decided_by: Option<Uuid>,
    decided_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
    a_name: String,
    b_name: String,
}

/// One row of `merge_candidate` with both entity names.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Candidate {
    /// Primary key.
    pub id: MergeCandidateId,
    /// Lower entity ID of the pair.
    pub a_id: EntityId,
    /// Higher entity ID of the pair.
    pub b_id: EntityId,
    /// Name of `a_id`.
    pub a_name: String,
    /// Name of `b_id`.
    pub b_name: String,
    /// Match probability `p`.
    pub score: f32,
    /// Feature values and points, `er_ruleset_version`, `id_conflict`.
    pub features: Value,
    /// Status.
    pub status: MergeStatus,
    /// Staff member who decided.
    pub decided_by: Option<StaffId>,
    /// Decision time.
    #[serde(with = "time::serde::rfc3339::option")]
    pub decided_at: Option<OffsetDateTime>,
    /// Creation time.
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// Last change.
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

impl TryFrom<CandidateRow> for Candidate {
    type Error = Error;

    fn try_from(r: CandidateRow) -> Result<Self> {
        Ok(Self {
            id: MergeCandidateId(r.id),
            a_id: EntityId(r.a_id),
            b_id: EntityId(r.b_id),
            a_name: r.a_name,
            b_name: r.b_name,
            score: r.score,
            features: r.features,
            status: r.status.parse()?,
            decided_by: r.decided_by.map(StaffId),
            decided_at: r.decided_at,
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
    }
}

const CANDIDATE_SELECT: &str = "SELECT c.id, c.a_id, c.b_id, c.score, c.features, c.status::text AS status, c.decided_by, \
                                c.decided_at, c.created_at, c.updated_at, ea.canonical_name AS a_name, \
                                eb.canonical_name AS b_name \
                                FROM merge_candidate c \
                                JOIN entity ea ON ea.id = c.a_id \
                                JOIN entity eb ON eb.id = c.b_id";

/// One candidate by ID.
pub async fn get_candidate(conn: &mut Conn, id: MergeCandidateId) -> Result<Option<Candidate>> {
    let row: Option<CandidateRow> = sqlx::query_as(crate::dynsql(&format!(
        "{CANDIDATE_SELECT} WHERE c.id = $1"
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(Candidate::try_from).transpose()
}

/// The candidate row of a pair, in either order.
pub async fn candidate_for_pair(
    conn: &mut Conn,
    x: EntityId,
    y: EntityId,
) -> Result<Option<Candidate>> {
    let (a, b) = ordered(x.0, y.0);
    let row: Option<CandidateRow> = sqlx::query_as(crate::dynsql(&format!(
        "{CANDIDATE_SELECT} WHERE c.a_id = $1 AND c.b_id = $2"
    )))
    .bind(a)
    .bind(b)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(Candidate::try_from).transpose()
}

/// Candidate rows between `entity` and any of `others`.
pub async fn candidates_with(
    conn: &mut Conn,
    entity: EntityId,
    others: &[Uuid],
) -> Result<Vec<Candidate>> {
    if others.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<CandidateRow> = sqlx::query_as(crate::dynsql(&format!(
        "{CANDIDATE_SELECT} WHERE (c.a_id = $1 AND c.b_id = ANY($2)) OR (c.b_id = $1 AND c.a_id = ANY($2))"
    )))
    .bind(entity.0)
    .bind(others)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(Candidate::try_from).collect()
}

/// The review queue: pending pairs (and pairs deferred more than 30 days
/// ago), ID conflicts first, then pairs where either entity has claims or a
/// tier 2+ assessment, then by score and search demand.
pub async fn list_review_queue(conn: &mut Conn, limit: i64) -> Result<Vec<Candidate>> {
    let rows: Vec<CandidateRow> = sqlx::query_as(crate::dynsql(&format!(
        "{CANDIDATE_SELECT}
         WHERE c.status = 'pending' OR (c.status = 'deferred' AND c.decided_at < now() - interval '30 days')
         ORDER BY COALESCE((c.features ->> 'id_conflict')::boolean, false) DESC,
                  (EXISTS (SELECT 1 FROM claim k WHERE k.subject_entity_id IN (c.a_id, c.b_id))
                   OR EXISTS (SELECT 1 FROM assessment s
                              WHERE s.entity_id IN (c.a_id, c.b_id) AND s.status = 'published'
                                AND COALESCE(s.override_tier, s.tier) IN (2, 3, 4))) DESC,
                  c.score DESC,
                  GREATEST(ea.search_demand, eb.search_demand) DESC,
                  c.id
         LIMIT $1"
    )))
    .bind(limit.clamp(1, 5000))
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(Candidate::try_from).collect()
}

/// Pending candidates of an entity that came from an ID assertion (written
/// by `doc.parse` with `features.reason = "id_assertion"`).
pub async fn pending_id_assertions(conn: &mut Conn, entity: EntityId) -> Result<Vec<Candidate>> {
    let rows: Vec<CandidateRow> = sqlx::query_as(crate::dynsql(&format!(
        "{CANDIDATE_SELECT}
         WHERE (c.a_id = $1 OR c.b_id = $1) AND c.status = 'pending'
           AND c.features ->> 'reason' = 'id_assertion'
           AND COALESCE((c.features ->> 'er_checked_version')::int, 0) < $2
         ORDER BY c.id"
    )))
    .bind(entity.0)
    .bind(ER_RULESET_VERSION)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(Candidate::try_from).collect()
}

/// Merges `patch` into a candidate's features and optionally sets its score.
pub async fn patch_candidate(
    conn: &mut Conn,
    id: MergeCandidateId,
    score: Option<f32>,
    patch: &Value,
) -> Result<()> {
    sqlx::query(
        "UPDATE merge_candidate SET features = features || $3, score = COALESCE($2, score), updated_at = now()
         WHERE id = $1",
    )
    .bind(id.0)
    .bind(score)
    .bind(patch)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Inserts a pending candidate for a pair, or refreshes the score and
/// features of one that is still pending. Rows already decided (`merged`,
/// `distinct`, `deferred`) are left alone. Returns whether a row was written.
pub async fn upsert_candidate(
    conn: &mut Conn,
    x: EntityId,
    y: EntityId,
    score: f32,
    features: &Value,
) -> Result<bool> {
    if x == y {
        return Ok(false);
    }
    let (a, b) = ordered(x.0, y.0);
    let n = sqlx::query(
        "INSERT INTO merge_candidate (id, a_id, b_id, score, features)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (a_id, b_id) DO UPDATE
           SET score = EXCLUDED.score, features = merge_candidate.features || EXCLUDED.features, updated_at = now()
           WHERE merge_candidate.status = 'pending'",
    )
    .bind(Uuid::now_v7())
    .bind(a)
    .bind(b)
    .bind(score)
    .bind(features)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

// ---------------------------------------------------------------------------
// Blocking
// ---------------------------------------------------------------------------

/// Stage 2, global scope: active entities of `kind` with an alias whose
/// matching form is trigram-similar to one of `alias_norms` (at
/// `trgm_threshold`) or equal to one of `exact_keys` (transliteration keys
/// and names under 3 characters). Must run inside a transaction: the
/// similarity threshold is set with `SET LOCAL` semantics.
pub async fn block_candidates(
    conn: &mut Conn,
    entity: EntityId,
    kind: bb_core::enums::EntityKind,
    alias_norms: &[String],
    exact_keys: &[String],
    trgm_threshold: f64,
    limit: i64,
) -> Result<Vec<EntityId>> {
    let limit = limit.clamp(1, 1000);
    let mut out: Vec<Uuid> = Vec::new();
    if !exact_keys.is_empty() {
        let exact: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT a.entity_id
             FROM entity_alias a JOIN entity e ON e.id = a.entity_id
             WHERE a.alias_norm = ANY($1) AND e.kind = $2::entity_kind AND e.status = 'active' AND a.entity_id <> $3
             LIMIT $4",
        )
        .bind(exact_keys)
        .bind(kind.as_str())
        .bind(entity.0)
        .bind(limit)
        .fetch_all(&mut *conn)
        .await
        .db()?;
        out.extend(exact);
    }
    if !alias_norms.is_empty() {
        sqlx::query("SELECT set_config('pg_trgm.similarity_threshold', $1, true)")
            .bind(format!("{:.3}", trgm_threshold.clamp(0.05, 1.0)))
            .execute(&mut *conn)
            .await
            .db()?;
        let fuzzy: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT a.entity_id
             FROM UNNEST($1::text[]) AS q(norm)
             JOIN entity_alias a ON a.alias_norm % q.norm
             JOIN entity e ON e.id = a.entity_id
             WHERE e.kind = $2::entity_kind AND e.status = 'active' AND a.entity_id <> $3
             LIMIT $4",
        )
        .bind(alias_norms)
        .bind(kind.as_str())
        .bind(entity.0)
        .bind(limit)
        .fetch_all(&mut *conn)
        .await
        .db()?;
        out.extend(fuzzy);
    }
    out.sort_unstable();
    out.dedup();
    out.truncate(usize::try_from(limit).unwrap_or(50));
    Ok(out.into_iter().map(EntityId).collect())
}

/// Stage 2, person scope: other active persons who are members of a band
/// this person is a member of (ADR P-05).
pub async fn block_persons_of_same_band(
    conn: &mut Conn,
    person: EntityId,
    limit: i64,
) -> Result<Vec<EntityId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT o.src_id
         FROM edge m
         JOIN edge o ON o.dst_id = m.dst_id AND o.kind = 'member_of' AND o.src_id <> m.src_id
         JOIN entity e ON e.id = o.src_id AND e.kind = 'person' AND e.status = 'active'
         WHERE m.src_id = $1 AND m.kind = 'member_of'
         LIMIT $2",
    )
    .bind(person.0)
    .bind(limit.clamp(1, 5000))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(ids.into_iter().map(EntityId).collect())
}

/// Stage 2, release scope: other active releases of a band that released
/// this release.
pub async fn block_releases_of_same_band(
    conn: &mut Conn,
    release: EntityId,
    limit: i64,
) -> Result<Vec<EntityId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT o.dst_id
         FROM edge m
         JOIN edge o ON o.src_id = m.src_id AND o.kind IN ('released', 'appears_on') AND o.dst_id <> m.dst_id
         JOIN entity e ON e.id = o.dst_id AND e.kind = 'release' AND e.status = 'active'
         WHERE m.dst_id = $1 AND m.kind IN ('released', 'appears_on')
         LIMIT $2",
    )
    .bind(release.0)
    .bind(limit.clamp(1, 5000))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(ids.into_iter().map(EntityId).collect())
}

// ---------------------------------------------------------------------------
// Pair profiles (Stage 3 inputs)
// ---------------------------------------------------------------------------

/// Everything the feature extractor reads about one entity.
#[derive(Debug, Clone, PartialEq)]
pub struct ErProfile {
    /// The entity row.
    pub entity: Entity,
    /// Its aliases.
    pub aliases: Vec<Alias>,
    /// Its external IDs.
    pub external_ids: Vec<ExternalId>,
    /// Persons with a `member_of` edge to it: `(person id, name match form)`.
    pub members: Vec<(Uuid, String)>,
    /// Labels it released on: `(label id, bands on that label)`.
    pub labels: Vec<(Uuid, i64)>,
    /// Its releases: `(title match form, year)`.
    pub releases: Vec<(String, Option<i16>)>,
    /// Has a published assessment of tier 1, 3 or 4.
    pub published_serious: bool,
    /// Has any claim with `review_status = 'approved'`.
    pub approved_claim: bool,
}

/// Loads the profile of an entity; `None` when it does not exist.
pub async fn load_profile(conn: &mut Conn, id: EntityId) -> Result<Option<ErProfile>> {
    let Some(e) = entity::get(conn, id).await? else {
        return Ok(None);
    };
    let aliases = super::alias::list_for_entity(conn, id).await?;
    let external_ids = entity::external_ids(conn, id).await?;
    let members: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT DISTINCT p.id, p.name_norm
         FROM edge m JOIN entity p ON p.id = m.src_id
         WHERE m.dst_id = $1 AND m.kind = 'member_of' AND p.status = 'active'
         LIMIT 500",
    )
    .bind(id.0)
    .fetch_all(&mut *conn)
    .await
    .db()?;
    let labels: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT l.id, (SELECT count(DISTINCT x.src_id) FROM edge x WHERE x.dst_id = l.id AND x.kind = 'released_on')
         FROM (SELECT DISTINCT r.dst_id AS id FROM edge r WHERE r.src_id = $1 AND r.kind = 'released_on' LIMIT 200) l",
    )
    .bind(id.0)
    .fetch_all(&mut *conn)
    .await
    .db()?;
    let releases: Vec<(String, Option<i16>)> = sqlx::query_as(
        "SELECT DISTINCT r.name_norm, COALESCE(r.begin_year, EXTRACT(YEAR FROM g.start_date)::smallint)
         FROM edge g JOIN entity r ON r.id = g.dst_id
         WHERE g.src_id = $1 AND g.kind IN ('released', 'appears_on') AND r.status = 'active'
         LIMIT 2000",
    )
    .bind(id.0)
    .fetch_all(&mut *conn)
    .await
    .db()?;
    let (published_serious, approved_claim): (bool, bool) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM assessment a WHERE a.entity_id = $1 AND a.status = 'published'
                          AND COALESCE(a.override_tier, a.tier) IN (1, 3, 4)),
                EXISTS (SELECT 1 FROM claim c WHERE c.subject_entity_id = $1 AND c.review_status = 'approved')",
    )
    .bind(id.0)
    .fetch_one(&mut *conn)
    .await
    .db()?;
    Ok(Some(ErProfile {
        entity: e,
        aliases,
        external_ids,
        members,
        labels,
        releases,
        published_serious,
        approved_claim,
    }))
}

/// Number of active entities of `kind` that have an alias with this matching
/// form (the `name_rarity` feature).
pub async fn alias_rarity(
    conn: &mut Conn,
    kind: bb_core::enums::EntityKind,
    alias_norm: &str,
) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT count(DISTINCT a.entity_id)
         FROM entity_alias a JOIN entity e ON e.id = a.entity_id
         WHERE a.alias_norm = $1 AND e.kind = $2::entity_kind AND e.status = 'active'",
    )
    .bind(alias_norm)
    .bind(kind.as_str())
    .fetch_one(conn)
    .await
    .db()
}

/// Whether a document `about` one entity links to the other's page, in
/// either direction (the `cross_link` feature; link mentions are the
/// `chunk_mention` rows without an alias).
pub async fn cross_link(conn: &mut Conn, a: EntityId, b: EntityId) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
           SELECT 1 FROM doc_entity d
           JOIN chunk c ON c.doc_id = d.doc_id
           JOIN chunk_mention m ON m.chunk_id = c.id
           WHERE d.relation = 'about' AND m.alias_id IS NULL
             AND ((d.entity_id = $1 AND m.entity_id = $2) OR (d.entity_id = $2 AND m.entity_id = $1)))",
    )
    .bind(a.0)
    .bind(b.0)
    .fetch_one(conn)
    .await
    .db()
}

/// Active entities that hold an external ID asserted by, or belonging to,
/// `connector`, after `after` in ID order (the walk of a batch `er.resolve`).
pub async fn batch_entities(
    conn: &mut Conn,
    connector: &str,
    after: Option<EntityId>,
    limit: i64,
) -> Result<Vec<EntityId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT x.entity_id
         FROM entity_external_id x JOIN entity e ON e.id = x.entity_id AND e.status = 'active'
         WHERE (x.asserted_by = $1 OR x.source = $1) AND ($2::uuid IS NULL OR x.entity_id > $2)
         ORDER BY x.entity_id LIMIT $3",
    )
    .bind(connector)
    .bind(after.map(|a| a.0))
    .bind(limit.clamp(1, 10_000))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(ids.into_iter().map(EntityId).collect())
}

// ---------------------------------------------------------------------------
// Merge log reads
// ---------------------------------------------------------------------------

/// One merge, as the audit sample and the CLI list it.
#[derive(Debug, Clone, PartialEq, Serialize, sqlx::FromRow)]
pub struct MergeLogEntry {
    /// `entity_merge_log.id`.
    pub id: Uuid,
    /// `merge` or `split`.
    pub op: String,
    /// Survivor.
    pub survivor_id: Uuid,
    /// Merged entity.
    pub merged_id: Uuid,
    /// Survivor's name.
    pub survivor_name: String,
    /// Merged entity's name.
    pub merged_name: String,
    /// Audit actor.
    pub actor: String,
    /// `manual`, `auto:id`, `auto:fuzzy`.
    pub reason: Option<String>,
    /// Score on the pair's candidate row.
    pub score: Option<f32>,
    /// When.
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    /// When it was undone.
    #[serde(with = "time::serde::rfc3339::option")]
    pub undone_at: Option<OffsetDateTime>,
}

const MERGE_LOG_SELECT: &str = "SELECT l.id, l.op, l.survivor_id, l.merged_id, es.canonical_name AS survivor_name, \
                                em.canonical_name AS merged_name, l.actor, l.moved ->> 'reason' AS reason, \
                                c.score, l.at, l.undone_at \
                                FROM entity_merge_log l \
                                JOIN entity es ON es.id = l.survivor_id \
                                JOIN entity em ON em.id = l.merged_id \
                                LEFT JOIN merge_candidate c \
                                  ON c.a_id = LEAST(l.survivor_id, l.merged_id) \
                                 AND c.b_id = GREATEST(l.survivor_id, l.merged_id)";

/// Automatic merges that have not been undone, oldest first (the population
/// of `bb-cli er audit-sample`).
pub async fn auto_merges(conn: &mut Conn, limit: i64) -> Result<Vec<MergeLogEntry>> {
    sqlx::query_as(crate::dynsql(&format!(
        "{MERGE_LOG_SELECT}
         WHERE l.op = 'merge' AND l.undone_at IS NULL AND l.moved ->> 'reason' LIKE 'auto:%'
         ORDER BY l.id LIMIT $1"
    )))
    .bind(limit.clamp(1, 1_000_000))
    .fetch_all(conn)
    .await
    .db()
}

/// Merge-log rows that involve an entity, newest first.
pub async fn merge_log_for_entity(
    conn: &mut Conn,
    entity: EntityId,
    limit: i64,
) -> Result<Vec<MergeLogEntry>> {
    sqlx::query_as(crate::dynsql(&format!(
        "{MERGE_LOG_SELECT}
         WHERE l.survivor_id = $1 OR l.merged_id = $1
         ORDER BY l.at DESC LIMIT $2"
    )))
    .bind(entity.0)
    .bind(limit.clamp(1, 1000))
    .fetch_all(conn)
    .await
    .db()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survivor_rule_is_ordered() {
        let old = Uuid::from_u128(1);
        let new = Uuid::from_u128(2);
        // Published assessment wins over everything.
        assert!(pick_survivor((true, 0, 0, new), (false, 9, 9, old)));
        assert!(!pick_survivor((false, 9, 9, old), (true, 0, 0, new)));
        // Then external IDs, then edges, then the older ID.
        assert!(pick_survivor((false, 3, 0, new), (false, 2, 9, old)));
        assert!(pick_survivor((false, 2, 5, new), (false, 2, 4, old)));
        assert!(pick_survivor((false, 2, 4, old), (false, 2, 4, new)));
        assert!(!pick_survivor((false, 2, 4, new), (false, 2, 4, old)));
    }

    #[test]
    fn json_helpers() {
        let a = Uuid::from_u128(7);
        let v = json!([a.to_string(), "not a uuid"]);
        assert_eq!(uuid_list(Some(&v)), vec![a]);
        let rows = json!([{ "id": a.to_string() }, { "other": 1 }]);
        assert_eq!(field_uuid_list(Some(&rows), "id"), vec![a]);
        assert_eq!(staff_from_actor(&format!("staff:{a}")), Some(a));
        assert_eq!(staff_from_actor("system:er"), None);
        assert_eq!(
            ordered(Uuid::from_u128(2), Uuid::from_u128(1)).0,
            Uuid::from_u128(1)
        );
    }
}
