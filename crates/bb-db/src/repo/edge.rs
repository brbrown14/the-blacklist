//! `edge`: facts from structured sources. They carry no judgement.

use bb_core::enums::{DatePrecision, EdgeKind};
use bb_core::ids::{DocId, EdgeId, EntityId};
use bb_core::time::PartialDate;
use bb_core::{Error, Result};
use serde_json::Value;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{Conn, DbResultExt};

const COLS: &str = "id, src_id, dst_id, kind::text AS kind, start_date, end_date, \
                    start_precision::text AS start_precision, end_precision::text AS end_precision, \
                    via_release_id, attrs, source, source_doc_id, created_at";

#[derive(Debug, sqlx::FromRow)]
struct EdgeRow {
    id: Uuid,
    src_id: Uuid,
    dst_id: Uuid,
    kind: String,
    start_date: Option<Date>,
    end_date: Option<Date>,
    start_precision: String,
    end_precision: String,
    via_release_id: Option<Uuid>,
    attrs: Value,
    source: String,
    source_doc_id: Option<Uuid>,
    created_at: OffsetDateTime,
}

/// One row of `edge`.
#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    /// Primary key.
    pub id: EdgeId,
    /// Source entity (direction by kind, see `schema.md`).
    pub src_id: EntityId,
    /// Destination entity.
    pub dst_id: EntityId,
    /// Kind.
    pub kind: EdgeKind,
    /// Start, when known.
    pub start: Option<PartialDate>,
    /// End, when known.
    pub end: Option<PartialDate>,
    /// Release that evidences the edge.
    pub via_release_id: Option<EntityId>,
    /// Free attributes, e.g. `{"role": "vocals"}`.
    pub attrs: Value,
    /// Connector.
    pub source: String,
    /// Document the fact came from.
    pub source_doc_id: Option<DocId>,
    /// Creation time.
    pub created_at: OffsetDateTime,
}

impl Edge {
    /// The other end of the edge, seen from `id`.
    #[must_use]
    pub fn other(&self, id: EntityId) -> EntityId {
        if self.src_id == id {
            self.dst_id
        } else {
            self.src_id
        }
    }
}

fn partial(date: Option<Date>, precision: &str) -> Result<Option<PartialDate>> {
    let precision: DatePrecision = precision.parse()?;
    Ok(date.map(|date| PartialDate { date, precision }))
}

impl TryFrom<EdgeRow> for Edge {
    type Error = Error;

    fn try_from(r: EdgeRow) -> Result<Self> {
        Ok(Self {
            id: EdgeId(r.id),
            src_id: EntityId(r.src_id),
            dst_id: EntityId(r.dst_id),
            kind: r.kind.parse()?,
            start: partial(r.start_date, &r.start_precision)?,
            end: partial(r.end_date, &r.end_precision)?,
            via_release_id: r.via_release_id.map(EntityId),
            attrs: r.attrs,
            source: r.source,
            source_doc_id: r.source_doc_id.map(DocId),
            created_at: r.created_at,
        })
    }
}

/// A new edge.
#[derive(Debug, Clone, PartialEq)]
pub struct NewEdge {
    /// Source entity.
    pub src_id: EntityId,
    /// Destination entity.
    pub dst_id: EntityId,
    /// Kind.
    pub kind: EdgeKind,
    /// Start, when known.
    pub start: Option<PartialDate>,
    /// End, when known.
    pub end: Option<PartialDate>,
    /// Release that evidences the edge.
    pub via_release_id: Option<EntityId>,
    /// Free attributes.
    pub attrs: Value,
    /// Connector.
    pub source: String,
    /// Document the fact came from.
    pub source_doc_id: Option<DocId>,
}

/// Inserts an edge or updates the existing one with the same
/// `(src, dst, kind, via_release, source)`: dates are filled or refined, and
/// attributes are merged (new keys win). `split_with` is stored once with
/// `src_id < dst_id`. A self-edge is ignored (`None`).
pub async fn upsert(conn: &mut Conn, e: &NewEdge) -> Result<Option<EdgeId>> {
    if e.src_id == e.dst_id {
        return Ok(None);
    }
    let (src, dst) = if e.kind == EdgeKind::SplitWith && e.dst_id.0 < e.src_id.0 {
        (e.dst_id, e.src_id)
    } else {
        (e.src_id, e.dst_id)
    };
    let attrs = if e.attrs.is_object() {
        e.attrs.clone()
    } else {
        Value::Object(serde_json::Map::new())
    };
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO edge (id, src_id, dst_id, kind, start_date, end_date, start_precision, end_precision,
                           via_release_id, attrs, source, source_doc_id)
         VALUES ($1, $2, $3, $4::edge_kind, $5, $6, $7::date_precision, $8::date_precision, $9, $10, $11, $12)
         ON CONFLICT (src_id, dst_id, kind, COALESCE(via_release_id, '00000000-0000-0000-0000-000000000000'::uuid), source)
         DO UPDATE SET
           start_date      = COALESCE(EXCLUDED.start_date, edge.start_date),
           start_precision = CASE WHEN EXCLUDED.start_date IS NOT NULL THEN EXCLUDED.start_precision ELSE edge.start_precision END,
           end_date        = COALESCE(EXCLUDED.end_date, edge.end_date),
           end_precision   = CASE WHEN EXCLUDED.end_date IS NOT NULL THEN EXCLUDED.end_precision ELSE edge.end_precision END,
           attrs           = edge.attrs || EXCLUDED.attrs,
           source_doc_id   = COALESCE(EXCLUDED.source_doc_id, edge.source_doc_id)
         RETURNING id",
    )
    .bind(Uuid::now_v7())
    .bind(src.0)
    .bind(dst.0)
    .bind(e.kind.as_str())
    .bind(e.start.map(|d| d.date))
    .bind(e.end.map(|d| d.date))
    .bind(e.start.map_or(DatePrecision::Unknown, |d| d.precision).as_str())
    .bind(e.end.map_or(DatePrecision::Unknown, |d| d.precision).as_str())
    .bind(e.via_release_id.map(|i| i.0))
    .bind(attrs)
    .bind(&e.source)
    .bind(e.source_doc_id.map(|i| i.0))
    .fetch_one(conn)
    .await
    .db()?;
    Ok(Some(EdgeId(id)))
}

/// Edges that touch an entity in either direction, optionally of some kinds.
pub async fn list_for_entity(
    conn: &mut Conn,
    id: EntityId,
    kinds: Option<&[EdgeKind]>,
    limit: i64,
) -> Result<Vec<Edge>> {
    let kinds: Option<Vec<String>> =
        kinds.map(|k| k.iter().map(|k| k.as_str().to_owned()).collect());
    let rows: Vec<EdgeRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM edge
         WHERE (src_id = $1 OR dst_id = $1) AND ($2::text[] IS NULL OR kind::text = ANY($2))
         ORDER BY kind, start_date NULLS LAST, id LIMIT $3"
    )))
    .bind(id.0)
    .bind(kinds)
    .bind(limit.clamp(1, 50_000))
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(Edge::try_from).collect()
}

/// Edges leaving an entity.
pub async fn list_from(conn: &mut Conn, src: EntityId, kind: EdgeKind) -> Result<Vec<Edge>> {
    let rows: Vec<EdgeRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM edge WHERE src_id = $1 AND kind = $2::edge_kind ORDER BY start_date NULLS LAST, id"
    )))
    .bind(src.0)
    .bind(kind.as_str())
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(Edge::try_from).collect()
}

/// Edges arriving at an entity.
pub async fn list_to(conn: &mut Conn, dst: EntityId, kind: EdgeKind) -> Result<Vec<Edge>> {
    let rows: Vec<EdgeRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM edge WHERE dst_id = $1 AND kind = $2::edge_kind ORDER BY start_date NULLS LAST, id"
    )))
    .bind(dst.0)
    .bind(kind.as_str())
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(Edge::try_from).collect()
}
