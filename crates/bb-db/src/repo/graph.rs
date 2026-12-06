//! Neighbourhood queries for association features and the `entity_degree`
//! hub table (`docs/04-analysis-engine/graph-propagation.md`).
//!
//! Edges are facts; this module turns them into *links* between an entity
//! and its neighbours, with the neighbour's published effective tier when it
//! has one. The arithmetic (weights, recency, damping, caps) is in
//! `bb-analysis::graph`.
//!
//! Merges re-point edges at the survivor (0004), so callers resolve the
//! entity first (`repo::entity::resolve`) and then read `edge` directly.
//!
//! `entity_degree (entity_id, kind, degree)` holds, per entity and edge kind,
//! the number of distinct counterparts:
//!
//! | Entity | Kind | Degree |
//! |---|---|---|
//! | label | `released_on` | bands that released on it |
//! | festival | `played_at` | bands that played it |
//! | person | `member_of` | bands the person is or was a member of |
//! | band | `split_with`, `collab` | distinct partners |
//! | band | `member_of` | other bands sharing at least one member |

use bb_core::enums::EntityKind;
use bb_core::ids::{EdgeId, EntityId};
use bb_core::jobs::AssessmentScore;
use bb_core::Result;
use time::Date;
use uuid::Uuid;

use crate::queue::{self, EnqueueOpts};
use crate::{Conn, DbResultExt};

/// Published, visible, effective tier 3 or 4: the only neighbours that
/// propagate (A-07).
const FLAGGED: &str =
    "a.status = 'published' AND NOT a.publish_hold AND COALESCE(a.override_tier, a.tier) IN (3, 4)";

/// Hub limits used when a publish or withdrawal fans re-scores out to hop-2
/// neighbours. They mirror `[graph.hubs]` of `config/rules.v1.toml`; the
/// repository cannot read that file, and an extra re-score is harmless.
pub const FANOUT_LABEL_MAX: i32 = 300;
/// See [`FANOUT_LABEL_MAX`].
pub const FANOUT_FESTIVAL_MAX: i32 = 150;
/// Most hop-1 neighbours re-scored by one tier change.
pub const FANOUT_HOP1_LIMIT: i64 = 5000;
/// Most hop-2 neighbours re-scored by one tier change.
pub const FANOUT_HOP2_LIMIT: i64 = 5000;
/// Priority of a hop-1 neighbour re-score.
pub const FANOUT_HOP1_PRIORITY: i16 = 40;
/// Priority of a hop-2 neighbour re-score.
pub const FANOUT_HOP2_PRIORITY: i16 = 20;

/// Dates and role of one edge of a link.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkSpan {
    /// Edge start date, when known.
    pub start: Option<Date>,
    /// Edge end date, when known.
    pub end: Option<Date>,
    /// `attrs.role` of the edge (membership edges).
    pub role: Option<String>,
}

/// One relation between an entity and a neighbour.
///
/// `relation` is the edge kind for a single edge (`released_on`,
/// `played_at`, `split_with`, `collab`), or `shared_member` /
/// `member_in_org` for a pair of membership edges through one person
/// (`via_id`), in which case `a` is the person's tenure in `from_id` and `b`
/// the tenure in `to_id`.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    /// The entity the link starts from.
    pub from_id: EntityId,
    /// The neighbour.
    pub to_id: EntityId,
    /// Relation name (see the type's docs).
    pub relation: String,
    /// The edge(s) the link rests on.
    pub edge_ids: Vec<EdgeId>,
    /// Intermediate entity (person, label or festival), when there is one.
    pub via_id: Option<EntityId>,
    /// Degree of the intermediate (2-hop links through a label or festival).
    pub via_degree: Option<i32>,
    /// First edge.
    pub a: LinkSpan,
    /// Second edge, for links through an intermediate.
    pub b: Option<LinkSpan>,
    /// Neighbour's display name.
    pub to_name: String,
    /// Neighbour's kind.
    pub to_kind: EntityKind,
    /// Neighbour's published effective tier, when it has a visible
    /// published assessment.
    pub to_tier: Option<i16>,
    /// Whether that assessment was reviewed by a person.
    pub to_reviewed: bool,
    /// Year of the neighbour's own earliest dated supporting evidence
    /// (`rule_trace.temporal.earliest_support_year`).
    pub to_earliest_support_year: Option<i32>,
}

impl Link {
    /// Whether the neighbour is flagged (published effective tier 3 or 4).
    #[must_use]
    pub fn is_flagged(&self) -> bool {
        matches!(self.to_tier, Some(3 | 4))
    }
}

#[derive(Debug, sqlx::FromRow)]
struct LinkRow {
    from_id: Uuid,
    to_id: Uuid,
    relation: String,
    edge_id: Uuid,
    edge2_id: Option<Uuid>,
    via_id: Option<Uuid>,
    via_degree: Option<i32>,
    a_start: Option<Date>,
    a_end: Option<Date>,
    a_role: Option<String>,
    b_start: Option<Date>,
    b_end: Option<Date>,
    b_role: Option<String>,
    to_name: String,
    to_kind: String,
    to_tier: Option<i16>,
    to_reviewed: Option<bool>,
    to_earliest_year: Option<String>,
}

impl LinkRow {
    fn into_link(self) -> Result<Link> {
        let mut edge_ids = vec![EdgeId(self.edge_id)];
        if let Some(e2) = self.edge2_id {
            edge_ids.push(EdgeId(e2));
        }
        let b = self.edge2_id.map(|_| LinkSpan {
            start: self.b_start,
            end: self.b_end,
            role: self.b_role.clone(),
        });
        Ok(Link {
            from_id: EntityId(self.from_id),
            to_id: EntityId(self.to_id),
            relation: self.relation,
            edge_ids,
            via_id: self.via_id.map(EntityId),
            via_degree: self.via_degree,
            a: LinkSpan {
                start: self.a_start,
                end: self.a_end,
                role: self.a_role,
            },
            b,
            to_name: self.to_name,
            to_kind: self.to_kind.parse()?,
            to_tier: self.to_tier,
            to_reviewed: self.to_reviewed.unwrap_or(false),
            to_earliest_support_year: self
                .to_earliest_year
                .and_then(|y| y.trim().parse::<i32>().ok()),
        })
    }
}

/// Every hop-1 link that starts at one of `ids`: single edges to labels,
/// festivals and other bands, and membership pairs through a shared person
/// (to another band, or to an organisation). Neighbours are returned whether
/// or not they are flagged; hidden and merged neighbours are left out.
pub async fn links_from(conn: &mut Conn, ids: &[EntityId], limit: i64) -> Result<Vec<Link>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let raw: Vec<Uuid> = ids.iter().map(|i| i.0).collect();
    let rows: Vec<LinkRow> = sqlx::query_as(
        "WITH links AS (
           SELECT e.src_id AS from_id, e.dst_id AS to_id, e.kind::text AS relation,
                  e.id AS edge_id, NULL::uuid AS edge2_id, NULL::uuid AS via_id,
                  e.start_date AS a_start, e.end_date AS a_end, e.attrs ->> 'role' AS a_role,
                  NULL::date AS b_start, NULL::date AS b_end, NULL::text AS b_role
           FROM edge e
           WHERE e.src_id = ANY($1) AND e.kind IN ('released_on', 'played_at', 'split_with', 'collab')
           UNION ALL
           SELECT e.dst_id, e.src_id, e.kind::text,
                  e.id, NULL::uuid, NULL::uuid,
                  e.start_date, e.end_date, e.attrs ->> 'role',
                  NULL::date, NULL::date, NULL::text
           FROM edge e
           WHERE e.dst_id = ANY($1) AND e.kind IN ('split_with', 'collab')
           UNION ALL
           SELECT m1.dst_id, m2.dst_id,
                  CASE WHEN m2.kind = 'member_of' THEN 'shared_member' ELSE 'member_in_org' END,
                  m1.id, m2.id, m1.src_id,
                  m1.start_date, m1.end_date, m1.attrs ->> 'role',
                  m2.start_date, m2.end_date, m2.attrs ->> 'role'
           FROM edge m1
           JOIN edge m2 ON m2.src_id = m1.src_id AND m2.kind IN ('member_of', 'member_of_org') AND m2.dst_id <> m1.dst_id
           WHERE m1.dst_id = ANY($1) AND m1.kind = 'member_of'
         )
         SELECT l.from_id, l.to_id, l.relation, l.edge_id, l.edge2_id, l.via_id, NULL::integer AS via_degree,
                l.a_start, l.a_end, l.a_role, l.b_start, l.b_end, l.b_role,
                n.canonical_name AS to_name, n.kind::text AS to_kind,
                COALESCE(a.override_tier, a.tier) AS to_tier,
                (a.reviewed_by IS NOT NULL) AS to_reviewed,
                a.rule_trace -> 'temporal' ->> 'earliest_support_year' AS to_earliest_year
         FROM links l
         JOIN entity n ON n.id = l.to_id AND n.status = 'active'
         LEFT JOIN assessment a ON a.entity_id = n.id AND a.status = 'published' AND NOT a.publish_hold
         ORDER BY l.from_id, l.to_id, l.relation, l.edge_id
         LIMIT $2",
    )
    .bind(&raw)
    .bind(limit.clamp(1, 50_000))
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(LinkRow::into_link).collect()
}

/// 2-hop links through an **unflagged** label or festival that both the
/// entity and a flagged band used (`label_mate`, `festival_bill`).
/// Intermediates above the hub limits are excluded; the intermediate's
/// degree is returned for the `1 / log2(2 + degree)` scaling. When the
/// nightly `entity_degree` refresh has not seen an intermediate yet, its
/// degree is counted on the spot.
///
/// `relation` is the edge kind (`released_on` or `played_at`); `a` is the
/// entity's edge to the intermediate, `b` the flagged band's.
pub async fn co_listed_flagged(
    conn: &mut Conn,
    id: EntityId,
    label_max: i32,
    festival_max: i32,
    limit: i64,
) -> Result<Vec<Link>> {
    let sql = format!(
        "WITH mine AS (
           SELECT e1.id, e1.kind, e1.dst_id, e1.start_date, e1.end_date,
                  COALESCE(d.degree,
                           (SELECT count(DISTINCT x.src_id)::integer FROM edge x
                             WHERE x.dst_id = e1.dst_id AND x.kind = e1.kind)) AS degree
           FROM edge e1
           LEFT JOIN entity_degree d ON d.entity_id = e1.dst_id AND d.kind = e1.kind
           WHERE e1.src_id = $1 AND e1.kind IN ('released_on', 'played_at')
             AND NOT EXISTS (SELECT 1 FROM assessment a WHERE a.entity_id = e1.dst_id AND {FLAGGED})
         )
         SELECT $1::uuid AS from_id, e2.src_id AS to_id, m.kind::text AS relation,
                m.id AS edge_id, e2.id AS edge2_id, m.dst_id AS via_id, m.degree AS via_degree,
                m.start_date AS a_start, m.end_date AS a_end, NULL::text AS a_role,
                e2.start_date AS b_start, e2.end_date AS b_end, NULL::text AS b_role,
                n.canonical_name AS to_name, n.kind::text AS to_kind,
                COALESCE(a.override_tier, a.tier) AS to_tier,
                (a.reviewed_by IS NOT NULL) AS to_reviewed,
                a.rule_trace -> 'temporal' ->> 'earliest_support_year' AS to_earliest_year
         FROM mine m
         JOIN edge e2 ON e2.dst_id = m.dst_id AND e2.kind = m.kind AND e2.src_id <> $1
         JOIN entity n ON n.id = e2.src_id AND n.status = 'active'
         JOIN assessment a ON a.entity_id = n.id AND {FLAGGED}
         WHERE m.degree <= CASE WHEN m.kind = 'released_on' THEN $2::integer ELSE $3::integer END
         ORDER BY e2.src_id, m.id, e2.id
         LIMIT $4"
    );
    let rows: Vec<LinkRow> = sqlx::query_as(crate::dynsql(&sql))
        .bind(id.0)
        .bind(label_max)
        .bind(festival_max)
        .bind(limit.clamp(1, 50_000))
        .fetch_all(conn)
        .await
        .db()?;
    rows.into_iter().map(LinkRow::into_link).collect()
}

/// One row of `entity_degree`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Degree {
    /// Entity.
    pub entity_id: Uuid,
    /// Edge kind, as text.
    pub kind: String,
    /// Number of distinct counterparts.
    pub degree: i32,
}

/// Stored degrees of some entities (all kinds).
pub async fn degrees(conn: &mut Conn, ids: &[EntityId]) -> Result<Vec<Degree>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let raw: Vec<Uuid> = ids.iter().map(|i| i.0).collect();
    sqlx::query_as(
        "SELECT entity_id, kind::text AS kind, degree FROM entity_degree WHERE entity_id = ANY($1)",
    )
    .bind(&raw)
    .fetch_all(conn)
    .await
    .db()
}

/// Rebuilds `entity_degree` from `edge` (`maint.entity_degree`, nightly).
/// Run inside a transaction: the table is emptied and refilled. Returns the
/// number of rows written.
pub async fn refresh_entity_degree(conn: &mut Conn) -> Result<u64> {
    sqlx::query("DELETE FROM entity_degree")
        .execute(&mut *conn)
        .await
        .db()?;
    let n = sqlx::query(
        "INSERT INTO entity_degree (entity_id, kind, degree)
         SELECT x.entity_id, x.kind, max(x.degree)::integer
         FROM (
           -- labels and festivals: bands that used them
           SELECT e.dst_id AS entity_id, e.kind, count(DISTINCT e.src_id) AS degree
           FROM edge e WHERE e.kind IN ('released_on', 'played_at')
           GROUP BY e.dst_id, e.kind
           UNION ALL
           -- persons: bands they are or were a member of
           SELECT e.src_id, e.kind, count(DISTINCT e.dst_id)
           FROM edge e WHERE e.kind = 'member_of'
           GROUP BY e.src_id, e.kind
           UNION ALL
           -- bands: distinct split and collaboration partners
           SELECT p.id, p.kind, count(DISTINCT p.other)
           FROM (
             SELECT e.src_id AS id, e.dst_id AS other, e.kind FROM edge e WHERE e.kind IN ('split_with', 'collab')
             UNION ALL
             SELECT e.dst_id, e.src_id, e.kind FROM edge e WHERE e.kind IN ('split_with', 'collab')
           ) p
           GROUP BY p.id, p.kind
           UNION ALL
           -- bands: other bands sharing at least one member
           SELECT m1.dst_id, m1.kind, count(DISTINCT m2.dst_id)
           FROM edge m1
           JOIN edge m2 ON m2.src_id = m1.src_id AND m2.kind = 'member_of' AND m2.dst_id <> m1.dst_id
           WHERE m1.kind = 'member_of'
           GROUP BY m1.dst_id, m1.kind
         ) x
         JOIN entity en ON en.id = x.entity_id
         GROUP BY x.entity_id, x.kind",
    )
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n)
}

/// A member of an entity, for the temporal block's `implicated_members`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// The person.
    pub person_id: EntityId,
    /// Display name.
    pub name: String,
    /// Matching forms of the person's aliases.
    pub alias_norms: Vec<String>,
    /// Whether a `member_of` edge without an end date exists.
    pub has_open_tenure: bool,
    /// Latest end date among the person's `member_of` edges to the entity.
    pub last_end: Option<Date>,
}

#[derive(Debug, sqlx::FromRow)]
struct MemberRow {
    person_id: Uuid,
    name: String,
    alias_norms: Vec<String>,
    has_open: Option<bool>,
    last_end: Option<Date>,
}

/// Persons with a `member_of` edge to the entity.
pub async fn members_of(conn: &mut Conn, id: EntityId) -> Result<Vec<Member>> {
    let rows: Vec<MemberRow> = sqlx::query_as(
        "SELECT m.src_id AS person_id, p.canonical_name AS name,
                COALESCE((SELECT array_agg(al.alias_norm) FROM entity_alias al WHERE al.entity_id = m.src_id),
                         '{}'::text[]) AS alias_norms,
                bool_or(m.end_date IS NULL) AS has_open,
                max(m.end_date) AS last_end
         FROM edge m
         JOIN entity p ON p.id = m.src_id
         WHERE m.dst_id = $1 AND m.kind = 'member_of'
         GROUP BY m.src_id, p.canonical_name
         ORDER BY m.src_id
         LIMIT 500",
    )
    .bind(id.0)
    .fetch_all(conn)
    .await
    .db()?;
    Ok(rows
        .into_iter()
        .map(|r| Member {
            person_id: EntityId(r.person_id),
            name: r.name,
            alias_norms: r.alias_norms,
            has_open_tenure: r.has_open.unwrap_or(false),
            last_end: r.last_end,
        })
        .collect())
}

/// Releases of the entity dated on or after `since` (edges `released` and
/// `released_on`), counted once per release.
pub async fn releases_since(conn: &mut Conn, id: EntityId, since: Date) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT count(DISTINCT COALESCE(e.via_release_id, e.dst_id))
         FROM edge e
         WHERE e.src_id = $1 AND e.kind IN ('released', 'released_on') AND e.start_date >= $2",
    )
    .bind(id.0)
    .bind(since)
    .fetch_one(conn)
    .await
    .db()
}

/// In-scope bands that released on, or played at, this label or festival
/// (`rule_trace.n_dependent_bands`, an input to the review queue order).
pub async fn dependent_bands(conn: &mut Conn, id: EntityId) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT count(DISTINCT e.src_id)
         FROM edge e
         JOIN entity b ON b.id = e.src_id AND b.in_scope AND b.status = 'active'
         WHERE e.dst_id = $1 AND e.kind IN ('released_on', 'played_at')",
    )
    .bind(id.0)
    .fetch_one(conn)
    .await
    .db()
}

/// Entities whose association features can depend on `id` at hop 1: bands on
/// a label or at a festival, split and collaboration partners, bands sharing
/// a member, and bands with a member in an organisation.
pub async fn hop1_dependents(conn: &mut Conn, id: EntityId, limit: i64) -> Result<Vec<EntityId>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT x.id
         FROM (
           SELECT e.src_id AS id FROM edge e
            WHERE e.dst_id = $1 AND e.kind IN ('released_on', 'played_at', 'split_with', 'collab')
           UNION ALL
           SELECT e.dst_id FROM edge e
            WHERE e.src_id = $1 AND e.kind IN ('split_with', 'collab')
           UNION ALL
           SELECT m2.dst_id FROM edge m1
             JOIN edge m2 ON m2.src_id = m1.src_id AND m2.kind = 'member_of' AND m2.dst_id <> m1.dst_id
            WHERE m1.dst_id = $1 AND m1.kind IN ('member_of', 'member_of_org')
         ) x
         JOIN entity n ON n.id = x.id AND n.status = 'active'
         WHERE x.id <> $1
         LIMIT $2",
    )
    .bind(id.0)
    .bind(limit.clamp(1, 50_000))
    .fetch_all(conn)
    .await
    .db()?;
    Ok(ids.into_iter().map(EntityId).collect())
}

/// Entities whose association features can depend on `id` at hop 2: bands
/// sharing a label or festival below the hub limits with it, and the band
/// relations of its own hop-1 neighbours (`hop1`).
pub async fn hop2_dependents(
    conn: &mut Conn,
    id: EntityId,
    hop1: &[EntityId],
    limit: i64,
) -> Result<Vec<EntityId>> {
    let limit = limit.clamp(1, 50_000);
    let mut out: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT e2.src_id
         FROM edge e1
         JOIN edge e2 ON e2.dst_id = e1.dst_id AND e2.kind = e1.kind AND e2.src_id <> e1.src_id
         LEFT JOIN entity_degree d ON d.entity_id = e1.dst_id AND d.kind = e1.kind
         WHERE e1.src_id = $1 AND e1.kind IN ('released_on', 'played_at')
           AND COALESCE(d.degree, 0) <= CASE WHEN e1.kind = 'released_on' THEN $2::integer ELSE $3::integer END
         LIMIT $4",
    )
    .bind(id.0)
    .bind(FANOUT_LABEL_MAX)
    .bind(FANOUT_FESTIVAL_MAX)
    .bind(limit)
    .fetch_all(&mut *conn)
    .await
    .db()?;
    if !hop1.is_empty() {
        let raw: Vec<Uuid> = hop1.iter().take(500).map(|i| i.0).collect();
        let second: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT x.id
             FROM (
               SELECT e.dst_id AS id FROM edge e WHERE e.src_id = ANY($1) AND e.kind IN ('split_with', 'collab')
               UNION ALL
               SELECT e.src_id FROM edge e WHERE e.dst_id = ANY($1) AND e.kind IN ('split_with', 'collab')
               UNION ALL
               SELECT m2.dst_id FROM edge m1
                 JOIN edge m2 ON m2.src_id = m1.src_id AND m2.kind = 'member_of' AND m2.dst_id <> m1.dst_id
                WHERE m1.dst_id = ANY($1) AND m1.kind = 'member_of'
             ) x
             WHERE x.id <> $2
             LIMIT $3",
        )
        .bind(&raw)
        .bind(id.0)
        .bind(limit)
        .fetch_all(&mut *conn)
        .await
        .db()?;
        out.extend(second);
    }
    out.sort_unstable();
    out.dedup();
    out.retain(|u| *u != id.0 && !hop1.iter().any(|h| h.0 == *u));
    Ok(out.into_iter().map(EntityId).collect())
}

/// Enqueues `assessment.score` for the entities whose association features
/// depend on `id`: hop-1 dependents at `hop1_priority` and, when
/// `hop2_priority` is given, hop-2 dependents at that priority. Call it in
/// the transaction that changed `id`'s published tier. Because only T3/T4
/// propagate, this is one wave. Returns the number of jobs enqueued.
pub async fn enqueue_dependent_rescores(
    conn: &mut Conn,
    id: EntityId,
    hop1_priority: i16,
    hop2_priority: Option<i16>,
) -> Result<u64> {
    let hop1 = hop1_dependents(conn, id, FANOUT_HOP1_LIMIT).await?;
    let mut n = 0u64;
    for e in &hop1 {
        let payload = AssessmentScore {
            v: 1,
            entity_id: *e,
            run_id: None,
            reason: Some("association_change".to_owned()),
        };
        queue::enqueue(conn, &payload, EnqueueOpts::priority(hop1_priority)).await?;
        n += 1;
    }
    if let Some(p2) = hop2_priority {
        let hop2 = hop2_dependents(conn, id, &hop1, FANOUT_HOP2_LIMIT).await?;
        for e in &hop2 {
            let payload = AssessmentScore {
                v: 1,
                entity_id: *e,
                run_id: None,
                reason: Some("association_change".to_owned()),
            };
            queue::enqueue(conn, &payload, EnqueueOpts::priority(p2)).await?;
            n += 1;
        }
    }
    Ok(n)
}
