//! Single-row settings tables: `deployment_setting`, `lexicon_state`.

use bb_core::enums::ReviewMode;
use bb_core::Result;

use crate::{channels, Conn, DbResultExt};

/// The review mode the database enforces (`before` unless the personal
/// profile's migration step set `after`, G-14).
pub async fn review_mode(conn: &mut Conn) -> Result<ReviewMode> {
    let mode: Option<String> = sqlx::query_scalar("SELECT review_mode FROM deployment_setting")
        .fetch_optional(conn)
        .await
        .db()?;
    mode.as_deref().unwrap_or("before").parse()
}

/// The published lexicon version (0 = nothing published yet).
pub async fn lexicon_version(conn: &mut Conn) -> Result<i32> {
    let v: Option<i32> = sqlx::query_scalar("SELECT published_version FROM lexicon_state")
        .fetch_optional(conn)
        .await
        .db()?;
    Ok(v.unwrap_or(0))
}

/// Bumps the published lexicon version and issues `NOTIFY bb_lexicon`.
/// Returns the new version.
pub async fn bump_lexicon_version(conn: &mut Conn) -> Result<i32> {
    let v: i32 = sqlx::query_scalar(
        "UPDATE lexicon_state SET published_version = published_version + 1, updated_at = now() RETURNING published_version",
    )
    .fetch_one(&mut *conn)
    .await
    .db()?;
    crate::notify(conn, channels::LEXICON, &v.to_string()).await?;
    Ok(v)
}

// ---------------------------------------------------------------------------
// kv_state
// ---------------------------------------------------------------------------

/// Reads a bookkeeping value.
pub async fn get_state(conn: &mut Conn, key: &str) -> Result<Option<serde_json::Value>> {
    sqlx::query_scalar("SELECT value FROM kv_state WHERE key = $1")
        .bind(key)
        .fetch_optional(conn)
        .await
        .db()
}

/// Writes a bookkeeping value.
pub async fn set_state(conn: &mut Conn, key: &str, value: &serde_json::Value) -> Result<()> {
    sqlx::query(
        "INSERT INTO kv_state (key, value) VALUES ($1, $2)
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
    )
    .bind(key)
    .bind(value)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Housekeeping run by the worker's own maint.* handlers
// ---------------------------------------------------------------------------

/// `maint.site_stats`: recomputes the single `site_stats` row.
pub async fn refresh_site_stats(conn: &mut Conn) -> Result<()> {
    sqlx::query(
        "UPDATE site_stats SET
           bands_in_scope        = (SELECT count(*) FROM entity WHERE kind = 'band' AND in_scope AND status = 'active'),
           bands_assessed        = (SELECT count(DISTINCT a.entity_id) FROM assessment a
                                      JOIN entity e ON e.id = a.entity_id
                                     WHERE a.status = 'published' AND NOT a.publish_hold AND e.kind = 'band'),
           assessments_published = (SELECT count(*) FROM assessment WHERE status = 'published' AND NOT publish_hold),
           assessments_reviewed  = (SELECT count(*) FROM assessment
                                     WHERE status = 'published' AND NOT publish_hold AND reviewed_by IS NOT NULL),
           claims_cited          = (SELECT count(DISTINCT ac.claim_id) FROM assessment_claim ac
                                      JOIN assessment a ON a.id = ac.assessment_id
                                     WHERE a.status = 'published' AND NOT a.publish_hold),
           sources_cited         = (SELECT count(DISTINCT c.doc_id) FROM assessment_claim ac
                                      JOIN assessment a ON a.id = ac.assessment_id
                                      JOIN claim c ON c.id = ac.claim_id
                                     WHERE a.status = 'published' AND NOT a.publish_hold),
           per_tier              = COALESCE((SELECT jsonb_object_agg(t.tier::text, t.n) FROM (
                                      SELECT COALESCE(override_tier, tier) AS tier, count(*) AS n FROM assessment
                                       WHERE status = 'published' AND NOT publish_hold GROUP BY 1) t), '{}'::jsonb),
           disputes_open         = (SELECT count(*) FROM dispute WHERE status IN ('open', 'investigating')),
           disputes_upheld       = (SELECT count(*) FROM dispute WHERE status IN ('upheld', 'partially_upheld')),
           updated_at            = now()",
    )
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// `maint.session_gc`: deletes expired staff sessions.
pub async fn delete_expired_sessions(conn: &mut Conn) -> Result<u64> {
    Ok(
        sqlx::query("DELETE FROM tower_sessions.session WHERE expiry_date < now()")
            .execute(conn)
            .await
            .db()?
            .rows_affected(),
    )
}

/// `maint.journal_export`: every human decision made in `(since, until]`, as
/// `(table, row as JSON)` pairs in a stable order. `claim` and `assessment`
/// rows are reduced to their review/status columns.
pub async fn journal_rows(
    conn: &mut Conn,
    since: time::OffsetDateTime,
    until: time::OffsetDateTime,
) -> Result<Vec<(String, serde_json::Value)>> {
    const QUERIES: &[(&str, &str)] = &[
        ("review_action", "SELECT to_jsonb(t) FROM review_action t WHERE t.at > $1 AND t.at <= $2 ORDER BY t.at, t.id"),
        ("audit_log", "SELECT to_jsonb(t) FROM audit_log t WHERE t.at > $1 AND t.at <= $2 ORDER BY t.id"),
        ("dispute", "SELECT to_jsonb(t) FROM dispute t WHERE t.updated_at > $1 AND t.updated_at <= $2 ORDER BY t.updated_at, t.id"),
        ("tip", "SELECT to_jsonb(t) FROM tip t WHERE t.updated_at > $1 AND t.updated_at <= $2 ORDER BY t.updated_at, t.id"),
        ("staff_user", "SELECT to_jsonb(t) FROM staff_user t WHERE t.updated_at > $1 AND t.updated_at <= $2 ORDER BY t.updated_at, t.id"),
        (
            "claim",
            "SELECT jsonb_build_object('id', id, 'review_status', review_status, 'reviewed_by', reviewed_by,
                                       'reviewed_at', reviewed_at, 'review_note', review_note,
                                       'public_hidden', public_hidden, 'claim_type', claim_type, 'polarity', polarity,
                                       'model_versions', model_versions, 'updated_at', updated_at)
             FROM claim WHERE reviewed_at > $1 AND reviewed_at <= $2 ORDER BY reviewed_at, id",
        ),
        (
            "assessment",
            "SELECT jsonb_build_object('id', id, 'entity_id', entity_id, 'status', status, 'tier', tier,
                                       'override_tier', override_tier, 'override_reason', override_reason,
                                       'reviewed_by', reviewed_by, 'second_reviewed_by', second_reviewed_by,
                                       'publish_hold', publish_hold, 'withdrawn_reason', withdrawn_reason,
                                       'change_cause', change_cause, 'change_note', change_note,
                                       'published_at', published_at, 'superseded_at', superseded_at, 'updated_at', updated_at)
             FROM assessment WHERE updated_at > $1 AND updated_at <= $2 ORDER BY updated_at, id",
        ),
    ];
    let mut out = Vec::new();
    for (table, sql) in QUERIES {
        let rows: Vec<serde_json::Value> = sqlx::query_scalar(crate::dynsql(sql))
            .bind(since)
            .bind(until)
            .fetch_all(&mut *conn)
            .await
            .db()?;
        out.extend(rows.into_iter().map(|r| ((*table).to_owned(), r)));
    }
    Ok(out)
}

/// Total compressed size of all stored snapshots, for the disk gauges.
pub async fn snapshot_bytes_total(conn: &mut Conn) -> Result<i64> {
    let v: Option<i64> = sqlx::query_scalar("SELECT sum(snapshot_bytes)::bigint FROM source_doc")
        .fetch_one(conn)
        .await
        .db()?;
    Ok(v.unwrap_or(0))
}

/// Entities that have a published or in-review assessment, for
/// `bb-cli rescore --all` (after a ruleset or scorer change).
pub async fn assessed_entities(conn: &mut Conn) -> Result<Vec<uuid::Uuid>> {
    sqlx::query_scalar(
        "SELECT DISTINCT entity_id FROM assessment WHERE status IN ('published', 'in_review') ORDER BY entity_id",
    )
    .fetch_all(conn)
    .await
    .db()
}

/// Published assessments stamped with one pipeline version, for
/// `bb-cli assessments withdraw --pipeline-version`.
pub async fn published_with_pipeline_version(
    conn: &mut Conn,
    pipeline_version: &str,
) -> Result<Vec<uuid::Uuid>> {
    sqlx::query_scalar("SELECT id FROM assessment WHERE status = 'published' AND pipeline_version = $1 ORDER BY id")
        .bind(pipeline_version)
        .fetch_all(conn)
        .await
        .db()
}

/// `bb-cli journal replay`: re-applies one journal row after a restore.
/// Whole-row tables are inserted when the primary key is missing (never
/// overwritten); `claim` and `assessment` rows update only the review and
/// status columns the journal carries, and only when the journal row is
/// newer. Returns whether a row changed. Run as `bb_owner`.
pub async fn journal_apply(conn: &mut Conn, table: &str, row: &serde_json::Value) -> Result<bool> {
    let sql = match table {
        "review_action" | "audit_log" | "dispute" | "tip" | "staff_user" => format!(
            "INSERT INTO {table} SELECT * FROM jsonb_populate_record(NULL::{table}, $1) ON CONFLICT DO NOTHING"
        ),
        "claim" => "UPDATE claim c SET review_status = r.review_status, reviewed_by = r.reviewed_by,
                           reviewed_at = r.reviewed_at, review_note = r.review_note, public_hidden = r.public_hidden
                    FROM jsonb_populate_record(NULL::claim, $1) r
                    WHERE c.id = r.id AND (c.reviewed_at IS NULL OR c.reviewed_at < r.reviewed_at)"
            .to_owned(),
        "assessment" => "UPDATE assessment a SET status = r.status, override_tier = r.override_tier,
                           override_reason = r.override_reason, reviewed_by = r.reviewed_by,
                           second_reviewed_by = r.second_reviewed_by, publish_hold = r.publish_hold,
                           withdrawn_reason = r.withdrawn_reason, change_cause = r.change_cause,
                           change_note = r.change_note, published_at = r.published_at,
                           superseded_at = r.superseded_at, updated_at = r.updated_at
                    FROM jsonb_populate_record(NULL::assessment, $1) r
                    WHERE a.id = r.id AND a.updated_at < r.updated_at"
            .to_owned(),
        // `_export`, `_audit_head` and anything unknown: nothing to apply.
        _ => return Ok(false),
    };
    Ok(sqlx::query(crate::dynsql(&sql))
        .bind(row)
        .execute(conn)
        .await
        .db()?
        .rows_affected()
        > 0)
}
