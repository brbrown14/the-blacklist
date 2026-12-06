//! `entity` and `entity_external_id`.

use bb_core::enums::{EntityKind, EntityStatus};
use bb_core::ids::EntityId;
use bb_core::text::{match_form, nfc};
use bb_core::{Error, Result};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{Conn, DbResultExt};

const COLS: &str = "id, kind::text AS kind, canonical_name, name_norm, disambiguation, country::text AS country, \
                    begin_year, end_year, status::text AS status, merged_into, in_scope, search_demand, \
                    crawl_priority, last_crawled_at, last_analysed_at, created_at, updated_at";

#[derive(Debug, sqlx::FromRow)]
struct EntityRow {
    id: Uuid,
    kind: String,
    canonical_name: String,
    name_norm: String,
    disambiguation: Option<String>,
    country: Option<String>,
    begin_year: Option<i16>,
    end_year: Option<i16>,
    status: String,
    merged_into: Option<Uuid>,
    in_scope: bool,
    search_demand: i32,
    crawl_priority: f32,
    last_crawled_at: Option<OffsetDateTime>,
    last_analysed_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

/// One row of `entity`.
#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    /// Primary key.
    pub id: EntityId,
    /// Kind.
    pub kind: EntityKind,
    /// Display name (NFC).
    pub canonical_name: String,
    /// Matching form of the name.
    pub name_norm: String,
    /// Short human disambiguation text.
    pub disambiguation: Option<String>,
    /// ISO 3166-1 alpha-2.
    pub country: Option<String>,
    /// First active year.
    pub begin_year: Option<i16>,
    /// Last active year.
    pub end_year: Option<i16>,
    /// Status.
    pub status: EntityStatus,
    /// Survivor, when merged.
    pub merged_into: Option<EntityId>,
    /// In the seed universe (public search, backfill).
    pub in_scope: bool,
    /// Decayed demand counter.
    pub search_demand: i32,
    /// Scheduler priority.
    pub crawl_priority: f32,
    /// Last crawl.
    pub last_crawled_at: Option<OffsetDateTime>,
    /// Last finished analysis.
    pub last_analysed_at: Option<OffsetDateTime>,
    /// Creation time.
    pub created_at: OffsetDateTime,
    /// Last change.
    pub updated_at: OffsetDateTime,
}

impl TryFrom<EntityRow> for Entity {
    type Error = Error;

    fn try_from(r: EntityRow) -> Result<Self> {
        Ok(Self {
            id: EntityId(r.id),
            kind: r.kind.parse()?,
            canonical_name: r.canonical_name,
            name_norm: r.name_norm,
            disambiguation: r.disambiguation,
            country: r
                .country
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty()),
            begin_year: r.begin_year,
            end_year: r.end_year,
            status: r.status.parse()?,
            merged_into: r.merged_into.map(EntityId),
            in_scope: r.in_scope,
            search_demand: r.search_demand,
            crawl_priority: r.crawl_priority,
            last_crawled_at: r.last_crawled_at,
            last_analysed_at: r.last_analysed_at,
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
    }
}

/// A new entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEntity {
    /// ID chosen by the caller (`UUIDv7`).
    pub id: EntityId,
    /// Kind.
    pub kind: EntityKind,
    /// Display name; stored NFC, with its matching form.
    pub canonical_name: String,
    /// Short human disambiguation text.
    pub disambiguation: Option<String>,
    /// ISO 3166-1 alpha-2.
    pub country: Option<String>,
    /// First active year.
    pub begin_year: Option<i16>,
    /// Last active year.
    pub end_year: Option<i16>,
    /// In the seed universe.
    pub in_scope: bool,
}

fn clean_country(c: Option<&str>) -> Option<String> {
    c.map(|c| c.trim().to_ascii_uppercase())
        .filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_alphabetic()))
}

/// Inserts an entity.
pub async fn insert(conn: &mut Conn, e: &NewEntity) -> Result<()> {
    let name = nfc(e.canonical_name.trim());
    if name.is_empty() {
        return Err(Error::Invalid("entity name is empty".into()));
    }
    sqlx::query(
        "INSERT INTO entity (id, kind, canonical_name, name_norm, disambiguation, country, begin_year, end_year, in_scope)
         VALUES ($1, $2::entity_kind, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(e.id.0)
    .bind(e.kind.as_str())
    .bind(&name)
    .bind(match_form(&name))
    .bind(&e.disambiguation)
    .bind(clean_country(e.country.as_deref()))
    .bind(e.begin_year)
    .bind(e.end_year)
    .bind(e.in_scope)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// One entity by ID (any status).
pub async fn get(conn: &mut Conn, id: EntityId) -> Result<Option<Entity>> {
    let row: Option<EntityRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM entity WHERE id = $1"
    )))
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    row.map(Entity::try_from).transpose()
}

/// One entity by ID, or `NotFound`.
pub async fn require(conn: &mut Conn, id: EntityId) -> Result<Entity> {
    get(conn, id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("entity {id}")))
}

/// Several entities by ID, in no particular order.
pub async fn get_many(conn: &mut Conn, ids: &[EntityId]) -> Result<Vec<Entity>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let raw: Vec<Uuid> = ids.iter().map(|i| i.0).collect();
    let rows: Vec<EntityRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM entity WHERE id = ANY($1)"
    )))
    .bind(&raw)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(Entity::try_from).collect()
}

/// The survivor of an entity (itself unless merged).
pub async fn resolve(conn: &mut Conn, id: EntityId) -> Result<EntityId> {
    let survivor: Option<Uuid> = sqlx::query_scalar(
        "SELECT resolve_entity($1) WHERE EXISTS (SELECT 1 FROM entity WHERE id = $1)",
    )
    .bind(id.0)
    .fetch_optional(conn)
    .await
    .db()?;
    survivor
        .map(EntityId)
        .ok_or_else(|| Error::NotFound(format!("entity {id}")))
}

/// Active entities with exactly this matching-form name.
pub async fn find_by_name_norm(
    conn: &mut Conn,
    kind: Option<EntityKind>,
    name_norm: &str,
    limit: i64,
) -> Result<Vec<Entity>> {
    let rows: Vec<EntityRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM entity
         WHERE name_norm = $1 AND status = 'active' AND ($2::text IS NULL OR kind = $2::entity_kind)
         ORDER BY in_scope DESC, search_demand DESC, id LIMIT $3"
    )))
    .bind(name_norm)
    .bind(kind.map(|k| k.as_str()))
    .bind(limit.clamp(1, 1000))
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(Entity::try_from).collect()
}

/// Fields a caller may change. `None` leaves a column as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntityPatch {
    /// New display name.
    pub canonical_name: Option<String>,
    /// New disambiguation text.
    pub disambiguation: Option<String>,
    /// New country.
    pub country: Option<String>,
    /// New first year.
    pub begin_year: Option<i16>,
    /// New last year.
    pub end_year: Option<i16>,
    /// New scope flag.
    pub in_scope: Option<bool>,
}

/// Applies a patch. With `only_missing`, a column is written only when it is
/// currently NULL (the connectors' "fill, do not overwrite" rule); the name
/// and the scope flag are always written when given (`in_scope` only ever
/// turns on in that mode).
pub async fn patch(
    conn: &mut Conn,
    id: EntityId,
    p: &EntityPatch,
    only_missing: bool,
) -> Result<()> {
    let name = p
        .canonical_name
        .as_deref()
        .map(|n| nfc(n.trim()))
        .filter(|n| !n.is_empty());
    let name_norm = name.as_deref().map(match_form);
    sqlx::query(
        "UPDATE entity SET
           canonical_name = COALESCE($2, canonical_name),
           name_norm      = COALESCE($3, name_norm),
           disambiguation = CASE WHEN $9 THEN COALESCE(disambiguation, $4) ELSE COALESCE($4, disambiguation) END,
           country        = CASE WHEN $9 THEN COALESCE(country, $5)        ELSE COALESCE($5, country) END,
           begin_year     = CASE WHEN $9 THEN COALESCE(begin_year, $6)     ELSE COALESCE($6, begin_year) END,
           end_year       = CASE WHEN $9 THEN COALESCE(end_year, $7)       ELSE COALESCE($7, end_year) END,
           in_scope       = CASE WHEN $9 THEN in_scope OR COALESCE($8, false) ELSE COALESCE($8, in_scope) END,
           updated_at     = now()
         WHERE id = $1",
    )
    .bind(id.0)
    .bind(name)
    .bind(name_norm)
    .bind(&p.disambiguation)
    .bind(clean_country(p.country.as_deref()))
    .bind(p.begin_year)
    .bind(p.end_year)
    .bind(p.in_scope)
    .bind(only_missing)
    .execute(conn)
    .await
    .db()?;
    Ok(())
}

/// Sets `active` or `hidden`. Merging has its own path in [`super::er`].
pub async fn set_hidden(conn: &mut Conn, id: EntityId, hidden: bool) -> Result<bool> {
    let n = sqlx::query(
        "UPDATE entity SET status = CASE WHEN $2 THEN 'hidden' ELSE 'active' END::entity_status, updated_at = now()
         WHERE id = $1 AND status <> 'merged'",
    )
    .bind(id.0)
    .bind(hidden)
    .execute(conn)
    .await
    .db()?
    .rows_affected();
    Ok(n == 1)
}

/// Records that a crawl of this entity finished.
pub async fn touch_crawled(conn: &mut Conn, id: EntityId, at: OffsetDateTime) -> Result<()> {
    sqlx::query("UPDATE entity SET last_crawled_at = GREATEST(COALESCE(last_crawled_at, $2), $2) WHERE id = $1")
        .bind(id.0)
        .bind(at)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// Records that an analysis run of this entity finished.
pub async fn touch_analysed(conn: &mut Conn, id: EntityId, at: OffsetDateTime) -> Result<()> {
    sqlx::query("UPDATE entity SET last_analysed_at = GREATEST(COALESCE(last_analysed_at, $2), $2) WHERE id = $1")
        .bind(id.0)
        .bind(at)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}

/// Locks entity rows `FOR UPDATE` in ID order (deadlock-free pair locking)
/// and returns those that exist.
pub async fn lock(conn: &mut Conn, ids: &[EntityId]) -> Result<Vec<Entity>> {
    let mut raw: Vec<Uuid> = ids.iter().map(|i| i.0).collect();
    raw.sort_unstable();
    raw.dedup();
    let rows: Vec<EntityRow> = sqlx::query_as(crate::dynsql(&format!(
        "SELECT {COLS} FROM entity WHERE id = ANY($1) ORDER BY id FOR UPDATE"
    )))
    .bind(&raw)
    .fetch_all(conn)
    .await
    .db()?;
    rows.into_iter().map(Entity::try_from).collect()
}

// ---------------------------------------------------------------------------
// External IDs
// ---------------------------------------------------------------------------

/// One row of `entity_external_id`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ExternalId {
    /// Owning entity.
    pub entity_id: Uuid,
    /// `mb`, `wikidata`, `discogs`, `ma`, `lastfm`, `bandcamp`, `bluesky`.
    pub source: String,
    /// ID at that source.
    pub external_id: String,
    /// Canonical page for the ID.
    pub url: Option<String>,
    /// Connector that supplied the link.
    pub asserted_by: String,
}

/// The entity that owns an external ID, resolved to its survivor.
pub async fn find_by_external_id(
    conn: &mut Conn,
    source: &str,
    external_id: &str,
) -> Result<Option<EntityId>> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "SELECT COALESCE(e.merged_into, e.id) FROM entity_external_id x JOIN entity e ON e.id = x.entity_id
         WHERE x.source = $1 AND x.external_id = $2",
    )
    .bind(source)
    .bind(external_id)
    .fetch_optional(conn)
    .await
    .db()?;
    Ok(id.map(EntityId))
}

/// Links an external ID to an entity. Returns the entity that owns the ID
/// afterwards: `entity_id` when the link is new or already ours, another
/// entity when the ID was already taken (the caller, `er.resolve`, decides
/// what that means).
pub async fn add_external_id(
    conn: &mut Conn,
    entity_id: EntityId,
    source: &str,
    external_id: &str,
    url: Option<&str>,
    asserted_by: &str,
) -> Result<EntityId> {
    if !bb_core::enums::EXTERNAL_ID_SOURCES.contains(&source) {
        return Err(Error::Invalid(format!(
            "unknown external ID source {source}"
        )));
    }
    sqlx::query(
        "INSERT INTO entity_external_id (entity_id, source, external_id, url, asserted_by)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (source, external_id) DO UPDATE SET url = COALESCE(entity_external_id.url, EXCLUDED.url)",
    )
    .bind(entity_id.0)
    .bind(source)
    .bind(external_id)
    .bind(url)
    .bind(asserted_by)
    .execute(&mut *conn)
    .await
    .db()?;
    let owner: Uuid = sqlx::query_scalar(
        "SELECT entity_id FROM entity_external_id WHERE source = $1 AND external_id = $2",
    )
    .bind(source)
    .bind(external_id)
    .fetch_one(conn)
    .await
    .db()?;
    Ok(EntityId(owner))
}

/// External IDs of an entity.
pub async fn external_ids(conn: &mut Conn, entity_id: EntityId) -> Result<Vec<ExternalId>> {
    sqlx::query_as(
        "SELECT entity_id, source, external_id, url, asserted_by FROM entity_external_id
         WHERE entity_id = $1 ORDER BY source, external_id",
    )
    .bind(entity_id.0)
    .fetch_all(conn)
    .await
    .db()
}
