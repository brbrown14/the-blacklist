//! `dispute` and `tip`, staff side
//! (`docs/05-review-moderation/queues-and-workflows.md`).
//!
//! The public API inserts both; these functions list, triage and resolve
//! them. Read models are built as JSON in SQL. The contact address
//! (`contact_enc`) and `client_hash` never appear in them (invariant 7).

use bb_core::enums::{DisputeStatus, TipStatus};
use bb_core::ids::{AssessmentId, DisputeId, EntityId, StaffId, TipId};
use bb_core::{Error, Result};
use serde_json::Value;
use time::OffsetDateTime;
use uuid::Uuid;

use super::review::etag_sql;
use crate::{Conn, DbResultExt};

// ---------------------------------------------------------------------------
// Disputes
// ---------------------------------------------------------------------------

/// The columns the dispute workflow decides on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisputeRow {
    /// Primary key.
    pub id: DisputeId,
    /// Reference given to the submitter.
    pub public_ref: String,
    /// Disputed entity.
    pub entity_id: EntityId,
    /// Disputed assessment, when one was named.
    pub assessment_id: Option<AssessmentId>,
    /// Status.
    pub status: DisputeStatus,
    /// Whether a contact address is stored.
    pub has_contact: bool,
    /// Reviewer handling it.
    pub handled_by: Option<StaffId>,
    /// Submission time.
    pub created_at: OffsetDateTime,
    /// `ETag` for `If-Match`.
    pub etag: String,
}

#[derive(Debug, sqlx::FromRow)]
struct DRow {
    id: Uuid,
    public_ref: String,
    entity_id: Uuid,
    assessment_id: Option<Uuid>,
    status: String,
    has_contact: bool,
    handled_by: Option<Uuid>,
    created_at: OffsetDateTime,
    etag: String,
}

impl TryFrom<DRow> for DisputeRow {
    type Error = Error;

    fn try_from(r: DRow) -> Result<Self> {
        Ok(Self {
            id: DisputeId(r.id),
            public_ref: r.public_ref,
            entity_id: EntityId(r.entity_id),
            assessment_id: r.assessment_id.map(AssessmentId),
            status: r.status.parse()?,
            has_contact: r.has_contact,
            handled_by: r.handled_by.map(StaffId),
            created_at: r.created_at,
            etag: r.etag,
        })
    }
}

/// JSON of one dispute (alias `d`; `$1` is "now"). No contact data.
fn dispute_json_sql() -> String {
    format!(
        "(jsonb_build_object(
            'id', d.id, 'public_ref', d.public_ref, 'entity_id', d.entity_id,
            'entity', (SELECT jsonb_build_object('id', e.id, 'name', e.canonical_name, 'kind', e.kind::text,
                                                 'disambiguation', e.disambiguation, 'country', e.country::text)
                       FROM entity e WHERE e.id = d.entity_id),
            'assessment_id', d.assessment_id, 'claim_ids', to_jsonb(d.claim_ids),
            'claimant_role', d.claimant_role, 'category', d.category,
            'has_contact', (d.contact_enc IS NOT NULL), 'status', d.status::text,
            'sla_due_at', d.sla_due_at, 'statutory_due_at', d.statutory_due_at,
            'handled_by', d.handled_by, 'reply_sent_at', d.reply_sent_at,
            'resolution', d.resolution, 'resolution_public', d.resolution_public, 'resolved_by', d.resolved_by,
            'created_at', d.created_at, 'updated_at', d.updated_at, 'resolved_at', d.resolved_at,
            'overdue', (d.status IN ('open', 'investigating') AND d.sla_due_at IS NOT NULL AND d.sla_due_at < $1::timestamptz),
            'sla_state', CASE WHEN d.status NOT IN ('open', 'investigating') THEN 'none'
                              WHEN d.sla_due_at IS NOT NULL AND d.sla_due_at <= $1::timestamptz THEN 'red'
                              WHEN d.created_at + interval '10 days' <= $1::timestamptz THEN 'amber'
                              ELSE 'green' END,
            'etag', {etag}))",
        etag = etag_sql("d.updated_at")
    )
}

/// Disputes without contact data, most urgent first (`sla_due_at ASC`).
/// An empty `statuses` means every status.
pub async fn list_json(
    conn: &mut Conn,
    statuses: &[DisputeStatus],
    overdue: Option<bool>,
    now: OffsetDateTime,
    limit: i64,
    offset: i64,
) -> Result<Vec<Value>> {
    let statuses: Vec<String> = statuses.iter().map(|s| s.as_str().to_owned()).collect();
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT {json} FROM dispute d
         WHERE (cardinality($2::text[]) = 0 OR d.status::text = ANY($2::text[]))
           AND ($3::boolean IS NULL
                OR $3::boolean = (d.status IN ('open', 'investigating') AND d.sla_due_at IS NOT NULL
                                  AND d.sla_due_at < $1::timestamptz))
         ORDER BY d.sla_due_at ASC NULLS LAST, d.created_at ASC
         LIMIT $4 OFFSET $5",
        json = dispute_json_sql()
    )))
    .bind(now)
    .bind(&statuses)
    .bind(overdue)
    .bind(limit.clamp(1, 1000))
    .bind(offset.max(0))
    .fetch_all(conn)
    .await
    .db()
}

/// One dispute in full, still without contact data: the text, the evidence
/// URLs, the disputed assessment and the review actions on the entity since
/// the dispute was opened (the timeline that "upheld" must be linked to).
pub async fn detail_json(
    conn: &mut Conn,
    id: DisputeId,
    now: OffsetDateTime,
) -> Result<Option<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT {json} || jsonb_build_object(
            'body', d.body,
            'evidence_urls', to_jsonb(d.evidence_urls),
            'assessment', (SELECT jsonb_build_object('id', a.id, 'status', a.status::text,
                                                     'effective_tier', COALESCE(a.override_tier, a.tier),
                                                     'published_at', a.published_at)
                           FROM assessment a WHERE a.id = d.assessment_id),
            'claims', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                                   'id', c.id, 'claim_type', c.claim_type::text, 'polarity', c.polarity::text,
                                   'quote', c.quote, 'review_status', c.review_status::text, 'doc_id', c.doc_id,
                                   'chunk_id', c.chunk_id))
                                FROM claim c WHERE c.id = ANY(d.claim_ids)), '[]'::jsonb),
            'timeline', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                                     'id', ra.id, 'actor_id', ra.actor_id, 'action', ra.action,
                                     'target_type', ra.target_type, 'target_id', ra.target_id,
                                     'reason', ra.reason, 'at', ra.at, 'linked', (ra.dispute_id = d.id)) ORDER BY ra.at)
                                  FROM review_action ra
                                  WHERE ra.at >= d.created_at
                                    AND (ra.dispute_id = d.id
                                         OR (ra.target_type = 'dispute' AND ra.target_id = d.id)
                                         OR (ra.target_type = 'entity' AND ra.target_id = d.entity_id)
                                         OR (ra.target_type = 'assessment'
                                             AND ra.target_id IN (SELECT a2.id FROM assessment a2 WHERE a2.entity_id = d.entity_id))
                                         OR (ra.target_type = 'claim'
                                             AND ra.target_id IN (SELECT c2.id FROM claim c2 WHERE c2.subject_entity_id = d.entity_id)))),
                                 '[]'::jsonb))
         FROM dispute d WHERE d.id = $2",
        json = dispute_json_sql()
    )))
    .bind(now)
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()
}

/// Locks a dispute `FOR UPDATE` and returns what the workflow needs.
pub async fn lock(conn: &mut Conn, id: DisputeId) -> Result<Option<DisputeRow>> {
    let row: Option<DRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT id, public_ref, entity_id, assessment_id, status::text AS status,
                (contact_enc IS NOT NULL) AS has_contact, handled_by, created_at, {etag} AS etag
         FROM dispute WHERE id = $1 FOR UPDATE",
        etag = etag_sql("updated_at")
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(DisputeRow::try_from).transpose()
}

/// The encrypted contact address (`nonce(24) || XChaCha20-Poly1305
/// ciphertext`), or `None` when none was given or it has been purged.
pub async fn contact_ciphertext(conn: &mut Conn, id: DisputeId) -> Result<Option<Vec<u8>>> {
    let row: Option<Option<Vec<u8>>> =
        sqlx::query_scalar("SELECT contact_enc FROM dispute WHERE id = $1")
            .bind(id.0)
            .fetch_optional(conn)
            .await
            .db()?;
    Ok(row.flatten())
}

/// Number of concrete review actions taken on the dispute's entity since it
/// was opened (claim rejected or reclassified, override set, assessment
/// withdrawn, merge undone), or explicitly linked to the dispute. `upheld`
/// and `partially_upheld` need at least one.
pub async fn linked_action_count(
    conn: &mut Conn,
    dispute_id: DisputeId,
    entity_id: EntityId,
    since: OffsetDateTime,
) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM review_action ra
         WHERE ra.at >= $3
           AND ra.action IN ('claim.reject', 'claim.reclassify', 'claim.bulk_reject', 'assessment.override_set',
                             'assessment.withdraw', 'entity.merge_undo')
           AND (ra.dispute_id = $1
                OR (ra.target_type = 'entity' AND ra.target_id = $2)
                OR (ra.target_type = 'assessment' AND ra.target_id IN (SELECT a.id FROM assessment a WHERE a.entity_id = $2))
                OR (ra.target_type = 'claim' AND ra.target_id IN (SELECT c.id FROM claim c WHERE c.subject_entity_id = $2)))",
    )
    .bind(dispute_id.0)
    .bind(entity_id.0)
    .bind(since)
    .fetch_one(conn)
    .await
    .db()
}

/// A validated state change of a dispute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    /// New status.
    pub to: DisputeStatus,
    /// Internal resolution text (required for a resolution).
    pub resolution: Option<String>,
    /// Text shown to the submitter on the status page.
    pub resolution_public: Option<String>,
    /// Set `handled_by` when it is still empty.
    pub handled_by: Option<StaffId>,
    /// Set `resolved_by` / `resolved_at` (resolutions only).
    pub resolved_by: Option<StaffId>,
    /// Record that the reply was sent by hand.
    pub reply_sent: bool,
    /// Time of the change.
    pub now: OffsetDateTime,
}

/// Applies a transition that the caller has checked against the state machine.
pub async fn apply_transition(conn: &mut Conn, id: DisputeId, t: &Transition) -> Result<()> {
    sqlx::query(
        "UPDATE dispute SET
           status            = $2::dispute_status,
           resolution        = COALESCE($3, resolution),
           resolution_public = COALESCE($4, resolution_public),
           handled_by        = COALESCE(handled_by, $5),
           resolved_by       = COALESCE($6, resolved_by),
           resolved_at       = CASE WHEN $6::uuid IS NOT NULL THEN $8 ELSE resolved_at END,
           reply_sent_at     = CASE WHEN $7 THEN COALESCE(reply_sent_at, $8) ELSE reply_sent_at END,
           updated_at        = clock_timestamp()
         WHERE id = $1",
    )
    .bind(id.0)
    .bind(t.to.as_str())
    .bind(&t.resolution)
    .bind(&t.resolution_public)
    .bind(t.handled_by.map(|s| s.0))
    .bind(t.resolved_by.map(|s| s.0))
    .bind(t.reply_sent)
    .bind(t.now)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Deletes the contact address of disputes closed more than `days` ago
/// (retention: 90 days). Returns the IDs that were purged, so that the
/// caller can write one `dispute.contact_purged` audit entry each.
pub async fn purge_contacts(
    conn: &mut Conn,
    now: OffsetDateTime,
    days: i32,
) -> Result<Vec<DisputeId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE dispute SET contact_enc = NULL, updated_at = clock_timestamp()
         WHERE contact_enc IS NOT NULL AND status = 'closed'
           AND updated_at < $1::timestamptz - make_interval(days => $2)
         RETURNING id",
    )
    .bind(now)
    .bind(days.max(0))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(ids.into_iter().map(DisputeId).collect())
}

// ---------------------------------------------------------------------------
// Tips
// ---------------------------------------------------------------------------

/// The columns tip triage decides on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TipRow {
    /// Primary key.
    pub id: TipId,
    /// Entity the tip is about, when linked.
    pub entity_id: Option<EntityId>,
    /// Submitted URL.
    pub url: Option<String>,
    /// Status.
    pub status: TipStatus,
    /// `ETag` for `If-Match`.
    pub etag: String,
}

/// Tips for triage: tips about entities with a published T2+ assessment
/// first, then oldest first. Each carries the URL's host and that domain's
/// reputation when the domain is known.
pub async fn tips_json(
    conn: &mut Conn,
    status: Option<TipStatus>,
    limit: i64,
    offset: i64,
) -> Result<Vec<Value>> {
    sqlx::query_scalar(crate::dynsql(&format!(
        "SELECT jsonb_build_object(
            'id', t.id, 'entity_id', t.entity_id,
            'entity', (SELECT jsonb_build_object('id', e.id, 'name', e.canonical_name, 'kind', e.kind::text,
                                                 'disambiguation', e.disambiguation, 'country', e.country::text)
                       FROM entity e WHERE e.id = t.entity_id),
            'entity_name_text', t.entity_name_text, 'url', t.url, 'note', t.note, 'status', t.status::text,
            'triaged_by', t.triaged_by, 'created_at', t.created_at, 'updated_at', t.updated_at,
            'domain', x.dom,
            'domain_reputation', (SELECT sd.reputation::text FROM source_domain sd WHERE sd.domain = x.dom),
            'etag', {etag})
         FROM tip t
         CROSS JOIN LATERAL (SELECT lower(substring(t.url FROM '^[a-zA-Z]+://(?:www[.])?([^/:?#]+)')) AS dom) x
         WHERE ($1::text IS NULL OR t.status = $1::tip_status)
         ORDER BY (EXISTS (SELECT 1 FROM assessment a
                           WHERE a.entity_id = t.entity_id AND a.status = 'published'
                             AND COALESCE(a.override_tier, a.tier) >= 2)) DESC,
                  t.created_at ASC
         LIMIT $2 OFFSET $3",
        etag = etag_sql("t.updated_at")
    )))
    .bind(status.map(|s| s.as_str()))
    .bind(limit.clamp(1, 1000))
    .bind(offset.max(0))
    .fetch_all(conn)
    .await
    .db()
}

/// Locks a tip `FOR UPDATE`.
pub async fn tip_lock(conn: &mut Conn, id: TipId) -> Result<Option<TipRow>> {
    let row: Option<(Uuid, Option<Uuid>, Option<String>, String, String)> =
        sqlx::query_as(crate::dynsql(&format!(
            "SELECT id, entity_id, url, status::text, {etag} FROM tip WHERE id = $1 FOR UPDATE",
            etag = etag_sql("updated_at")
        )))
        .bind(id.0)
        .fetch_optional(conn)
        .await
        .db()?;
    row.map(|(id, entity_id, url, status, etag)| {
        Ok(TipRow {
            id: TipId(id),
            entity_id: entity_id.map(EntityId),
            url,
            status: status.parse()?,
            etag,
        })
    })
    .transpose()
}

/// Marks a tip `triaged` and links it to an entity.
pub async fn tip_set_triaged(
    conn: &mut Conn,
    id: TipId,
    entity_id: EntityId,
    staff: StaffId,
) -> Result<()> {
    sqlx::query(
        "UPDATE tip SET status = 'triaged', entity_id = $2, triaged_by = $3, updated_at = clock_timestamp() WHERE id = $1",
    )
    .bind(id.0)
    .bind(entity_id.0)
    .bind(staff.0)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Discards tips that are still `new` or `triaged`. Returns the IDs that
/// changed.
pub async fn tips_discard(conn: &mut Conn, ids: &[TipId], staff: StaffId) -> Result<Vec<TipId>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let raw: Vec<Uuid> = ids.iter().map(|i| i.0).collect();
    let changed: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE tip SET status = 'discarded', triaged_by = $2, updated_at = clock_timestamp()
         WHERE id = ANY($1) AND status IN ('new', 'triaged')
         RETURNING id",
    )
    .bind(&raw)
    .bind(staff.0)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(changed.into_iter().map(TipId).collect())
}
