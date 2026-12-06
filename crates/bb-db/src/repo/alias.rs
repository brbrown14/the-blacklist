//! `entity_alias`.

use bb_core::ids::{AliasId, EntityId};
use bb_core::text::{detect_script, match_form, nfc};
use bb_core::{Error, Result};
use uuid::Uuid;

use crate::{Conn, DbResultExt};

/// Alias kinds, strongest first.
pub const ALIAS_KINDS: &[&str] = &[
    "primary",
    "legal_name",
    "former_name",
    "alias",
    "transliteration",
    "abbreviation",
];

/// One row of `entity_alias`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Alias {
    /// Primary key.
    pub id: Uuid,
    /// Owning entity.
    pub entity_id: Uuid,
    /// As written.
    pub alias: String,
    /// Matching form.
    pub alias_norm: String,
    /// ISO 15924 script.
    pub script: Option<String>,
    /// BCP 47 language.
    pub lang: Option<String>,
    /// One of [`ALIAS_KINDS`].
    pub kind: String,
    /// Connector that supplied it.
    pub source: String,
    /// Excluded from mention tagging unless context matches.
    pub ambiguous: bool,
}

impl Alias {
    /// Typed ID.
    #[must_use]
    pub fn alias_id(&self) -> AliasId {
        AliasId(self.id)
    }

    /// Typed entity ID.
    #[must_use]
    pub fn entity(&self) -> EntityId {
        EntityId(self.entity_id)
    }
}

/// A new alias.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAlias {
    /// Owning entity.
    pub entity_id: EntityId,
    /// As written.
    pub alias: String,
    /// BCP 47 language, when known.
    pub lang: Option<String>,
    /// One of [`ALIAS_KINDS`].
    pub kind: String,
    /// Connector.
    pub source: String,
}

/// Inserts an alias, or returns the existing row's ID when the entity already
/// has an alias with the same matching form. An existing `alias` row is
/// upgraded to `primary` when the new record says so. Returns `None` when the
/// alias normalises to nothing.
pub async fn upsert(conn: &mut Conn, a: &NewAlias) -> Result<Option<AliasId>> {
    if !ALIAS_KINDS.contains(&a.kind.as_str()) {
        return Err(Error::Invalid(format!("unknown alias kind {}", a.kind)));
    }
    let alias = nfc(a.alias.trim());
    let norm = match_form(&alias);
    if norm.trim().is_empty() {
        return Ok(None);
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO entity_alias (id, entity_id, alias, alias_norm, script, lang, kind, source)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (entity_id, alias_norm) DO UPDATE
           SET kind = CASE WHEN EXCLUDED.kind = 'primary' THEN 'primary' ELSE entity_alias.kind END,
               lang = COALESCE(entity_alias.lang, EXCLUDED.lang)
         RETURNING id",
    )
    .bind(Uuid::now_v7())
    .bind(a.entity_id.0)
    .bind(&alias)
    .bind(&norm)
    .bind(detect_script(&alias))
    .bind(&a.lang)
    .bind(&a.kind)
    .bind(&a.source)
    .fetch_one(conn)
    .await
    .db()?;
    Ok(Some(AliasId(id)))
}

/// Aliases of an entity, strongest kind first.
pub async fn list_for_entity(conn: &mut Conn, entity_id: EntityId) -> Result<Vec<Alias>> {
    sqlx::query_as(
        "SELECT id, entity_id, alias, alias_norm, script, lang, kind, source, ambiguous FROM entity_alias
         WHERE entity_id = $1
         ORDER BY array_position(ARRAY['primary','legal_name','former_name','alias','transliteration','abbreviation'], kind), alias",
    )
    .bind(entity_id.0)
    .fetch_all(conn)
    .await
    .db()
}

/// Aliases (of active entities) with exactly this matching form.
pub async fn find_by_norm(conn: &mut Conn, alias_norm: &str, limit: i64) -> Result<Vec<Alias>> {
    sqlx::query_as(
        "SELECT a.id, a.entity_id, a.alias, a.alias_norm, a.script, a.lang, a.kind, a.source, a.ambiguous
         FROM entity_alias a JOIN entity e ON e.id = a.entity_id
         WHERE a.alias_norm = $1 AND e.status = 'active' LIMIT $2",
    )
    .bind(alias_norm)
    .bind(limit.clamp(1, 10_000))
    .fetch_all(conn)
    .await
    .db()
}

/// Sets or clears the `ambiguous` flag.
pub async fn set_ambiguous(conn: &mut Conn, id: AliasId, ambiguous: bool) -> Result<()> {
    sqlx::query("UPDATE entity_alias SET ambiguous = $2 WHERE id = $1")
        .bind(id.0)
        .bind(ambiguous)
        .execute(conn)
        .await
        .db()?;
    Ok(())
}
