//! The record writer (`docs/02-ingestion-connectors/connector-trait.md`,
//! "What the writer does with records"). It is the only code in this crate
//! that creates entities, aliases and edges.
//!
//! Rules:
//! * A new `(source, external_id)` creates a **new** entity. Connectors
//!   never merge: two sources describing one band give two entities until
//!   entity resolution joins them.
//! * Field ownership follows the source rank `mb > wikidata > discogs > ma >
//!   others`: the best-ranked source among an entity's external IDs may
//!   overwrite scalar fields, any other only fills what is missing and adds
//!   its name as an alias.
//! * `in_scope` is only ever turned on.
//! * Suppressed entities and aliases are skipped (takedowns, G-12).
//! * An ID assertion attaches the ID when nobody owns it, and proposes a
//!   merge when another entity does.

use std::collections::HashSet;

use bb_core::enums::{EdgeKind, EntityKind};
use bb_core::ids::{DocId, EntityId};
use bb_core::text::match_form;
use bb_core::Result;
use bb_db::repo;
use bb_db::repo::alias::NewAlias;
use bb_db::repo::edge::NewEdge;
use bb_db::repo::entity::{EntityPatch, NewEntity};
use bb_db::Conn;
use serde::Serialize;

use crate::connector::{
    AliasKind, EdgeEnd, EdgeRecord, EntityRecord, ExtRef, IdAssertion, ParsedRecords,
};

/// Rank of an external-ID source for field ownership; lower wins.
#[must_use]
pub fn source_rank(source: &str) -> u8 {
    match source {
        "mb" => 0,
        "wikidata" => 1,
        "discogs" => 2,
        "ma" => 3,
        _ => 9,
    }
}

/// Whether a record from `source` may overwrite the scalar fields of an
/// entity that has external IDs from `entity_sources`.
#[must_use]
pub fn owns_fields<'a>(source: &str, entity_sources: impl Iterator<Item = &'a str>) -> bool {
    let best = entity_sources.map(source_rank).min().unwrap_or(u8::MAX);
    source_rank(source) <= best
}

/// Suppression entries that apply to record writing, loaded once per
/// document or batch.
#[derive(Debug, Clone, Default)]
pub struct WriteCtx {
    entities: HashSet<String>,
    aliases: HashSet<String>,
}

impl WriteCtx {
    /// Loads the `entity` and `alias` suppression lists.
    pub async fn load(conn: &mut Conn) -> Result<Self> {
        let entities = repo::source::suppressed_values(conn, "entity")
            .await?
            .into_iter()
            .collect();
        let aliases = repo::source::suppressed_values(conn, "alias")
            .await?
            .into_iter()
            .map(|a| match_form(&a))
            .collect();
        Ok(Self { entities, aliases })
    }

    /// Whether an external reference is suppressed.
    #[must_use]
    pub fn ext_suppressed(&self, ext: &ExtRef) -> bool {
        self.entities.contains(&ext.key())
    }

    /// Whether an entity is suppressed.
    #[must_use]
    pub fn entity_suppressed(&self, id: EntityId) -> bool {
        self.entities.contains(&id.to_string())
    }

    /// Whether an alias is suppressed.
    #[must_use]
    pub fn alias_suppressed(&self, alias: &str) -> bool {
        !self.aliases.is_empty() && self.aliases.contains(&match_form(alias))
    }
}

/// A stub entity created for an edge endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stub {
    /// The new entity.
    pub entity_id: EntityId,
    /// Its identifier at the source.
    pub ext: ExtRef,
    /// Its kind.
    pub kind: EntityKind,
}

/// What one call wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct WriteReport {
    /// Entity records applied.
    pub entities: u64,
    /// Edges written.
    pub edges: u64,
    /// Records skipped because of a suppression entry.
    pub suppressed: u64,
    /// Entities created.
    pub created: Vec<EntityId>,
    /// Entities created or given a new alias or identifier; entity
    /// resolution should look at them.
    pub changed: Vec<EntityId>,
    /// Stubs created for edge endpoints.
    pub stubs: Vec<Stub>,
    /// Edges that wait for an endpoint that is not stored yet.
    pub deferred_edges: u64,
    /// Merge proposals written.
    pub merge_proposals: u64,
}

impl WriteReport {
    fn mark_changed(&mut self, id: EntityId) {
        if !self.changed.contains(&id) {
            self.changed.push(id);
        }
    }

    /// Adds another report's numbers (batch imports).
    pub fn absorb(&mut self, other: Self) {
        self.entities += other.entities;
        self.edges += other.edges;
        self.suppressed += other.suppressed;
        self.deferred_edges += other.deferred_edges;
        self.merge_proposals += other.merge_proposals;
        self.created.extend(other.created);
        for id in other.changed {
            self.mark_changed(id);
        }
        self.stubs.extend(other.stubs);
    }
}

async fn add_alias(
    conn: &mut Conn,
    ctx: &WriteCtx,
    entity_id: EntityId,
    alias: &str,
    kind: AliasKind,
    lang: Option<&str>,
    source: &str,
) -> Result<bool> {
    let alias = alias.trim();
    if alias.is_empty() || ctx.alias_suppressed(alias) {
        return Ok(false);
    }
    let new = NewAlias {
        entity_id,
        alias: alias.to_owned(),
        lang: lang.map(str::to_owned),
        kind: kind.as_str().to_owned(),
        source: source.to_owned(),
    };
    Ok(repo::alias::upsert(conn, &new).await?.is_some())
}

/// Applies one entity record. Returns the entity, or `None` when the record
/// is suppressed or unusable.
pub async fn write_entity(
    conn: &mut Conn,
    ctx: &WriteCtx,
    connector: &str,
    rec: &EntityRecord,
    report: &mut WriteReport,
) -> Result<Option<EntityId>> {
    let name = rec.name.trim();
    if name.is_empty() {
        return Ok(None);
    }
    if ctx.ext_suppressed(&rec.ext) {
        report.suppressed += 1;
        return Ok(None);
    }
    repo::source::lock_external_id(conn, &rec.ext.source, &rec.ext.external_id).await?;
    let existing =
        repo::entity::find_by_external_id(conn, &rec.ext.source, &rec.ext.external_id).await?;
    let (entity_id, created) = if let Some(found) = existing {
        let id = repo::entity::resolve(conn, found).await?;
        if ctx.entity_suppressed(id) || ctx.entity_suppressed(found) {
            report.suppressed += 1;
            return Ok(None);
        }
        let ids = repo::entity::external_ids(conn, id).await?;
        let owner = owns_fields(&rec.ext.source, ids.iter().map(|x| x.source.as_str()));
        let patch = EntityPatch {
            canonical_name: owner.then(|| name.to_owned()),
            disambiguation: rec.disambiguation.clone(),
            country: rec.country.clone(),
            begin_year: rec.begin_year,
            end_year: rec.end_year,
            in_scope: rec.in_scope_hint.then_some(true),
        };
        repo::entity::patch(conn, id, &patch, !owner).await?;
        (id, false)
    } else {
        let id = EntityId::new();
        let new = NewEntity {
            id,
            kind: rec.kind,
            canonical_name: name.to_owned(),
            disambiguation: rec.disambiguation.clone(),
            country: rec.country.clone(),
            begin_year: rec.begin_year,
            end_year: rec.end_year,
            in_scope: rec.in_scope_hint,
        };
        repo::entity::insert(conn, &new).await?;
        repo::entity::add_external_id(
            conn,
            id,
            &rec.ext.source,
            &rec.ext.external_id,
            rec.url.as_deref(),
            connector,
        )
        .await?;
        (id, true)
    };
    let mut changed = created;
    changed |= add_alias(
        conn,
        ctx,
        entity_id,
        name,
        AliasKind::Primary,
        None,
        connector,
    )
    .await?;
    for alias in &rec.aliases {
        changed |= add_alias(
            conn,
            ctx,
            entity_id,
            &alias.alias,
            alias.kind,
            alias.lang.as_deref(),
            connector,
        )
        .await?;
    }
    report.entities += 1;
    if created {
        report.created.push(entity_id);
    }
    if changed {
        report.mark_changed(entity_id);
    }
    Ok(Some(entity_id))
}

/// Outcome of resolving an edge endpoint.
enum End {
    Found(EntityId),
    Suppressed,
    Unknown,
}

async fn resolve_end(
    conn: &mut Conn,
    ctx: &WriteCtx,
    connector: &str,
    end: &EdgeEnd,
    report: &mut WriteReport,
) -> Result<End> {
    if ctx.ext_suppressed(&end.ext) {
        return Ok(End::Suppressed);
    }
    if let Some(found) =
        repo::entity::find_by_external_id(conn, &end.ext.source, &end.ext.external_id).await?
    {
        let id = repo::entity::resolve(conn, found).await?;
        return Ok(if ctx.entity_suppressed(id) {
            End::Suppressed
        } else {
            End::Found(id)
        });
    }
    let Some(name) = end.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) else {
        return Ok(End::Unknown);
    };
    if ctx.alias_suppressed(name) {
        return Ok(End::Suppressed);
    }
    repo::source::lock_external_id(conn, &end.ext.source, &end.ext.external_id).await?;
    if let Some(found) =
        repo::entity::find_by_external_id(conn, &end.ext.source, &end.ext.external_id).await?
    {
        return Ok(End::Found(found));
    }
    let id = EntityId::new();
    let new = NewEntity {
        id,
        kind: end.kind,
        canonical_name: name.to_owned(),
        disambiguation: None,
        country: None,
        begin_year: None,
        end_year: None,
        in_scope: false,
    };
    repo::entity::insert(conn, &new).await?;
    repo::entity::add_external_id(
        conn,
        id,
        &end.ext.source,
        &end.ext.external_id,
        None,
        connector,
    )
    .await?;
    add_alias(conn, ctx, id, name, AliasKind::Primary, None, connector).await?;
    report.created.push(id);
    report.mark_changed(id);
    report.stubs.push(Stub {
        entity_id: id,
        ext: end.ext.clone(),
        kind: end.kind,
    });
    Ok(End::Found(id))
}

/// Writes one edge. Returns `false` when it has to wait for an endpoint.
pub async fn write_edge(
    conn: &mut Conn,
    ctx: &WriteCtx,
    connector: &str,
    doc_id: Option<DocId>,
    rec: &EdgeRecord,
    report: &mut WriteReport,
) -> Result<bool> {
    let src = match resolve_end(conn, ctx, connector, &rec.src, report).await? {
        End::Found(id) => id,
        End::Suppressed => {
            report.suppressed += 1;
            return Ok(true);
        }
        End::Unknown => {
            report.deferred_edges += 1;
            return Ok(false);
        }
    };
    let dst = match resolve_end(conn, ctx, connector, &rec.dst, report).await? {
        End::Found(id) => id,
        End::Suppressed => {
            report.suppressed += 1;
            return Ok(true);
        }
        End::Unknown => {
            report.deferred_edges += 1;
            return Ok(false);
        }
    };
    if src == dst {
        return Ok(true);
    }
    let via = match &rec.via_release {
        Some(end) => match resolve_end(conn, ctx, connector, end, report).await? {
            End::Found(id) => Some(id),
            _ => None,
        },
        None => None,
    };
    let mut kind = rec.kind;
    if rec.kind_by_dst {
        let dst_kind = repo::entity::require(conn, dst).await?.kind;
        kind = match dst_kind {
            EntityKind::Band => EdgeKind::MemberOf,
            EntityKind::Org => EdgeKind::MemberOfOrg,
            // "Member of" a label, festival or release is not a fact we keep.
            _ => return Ok(true),
        };
    }
    let new = NewEdge {
        src_id: src,
        dst_id: dst,
        kind,
        start: rec.start,
        end: rec.end,
        via_release_id: via,
        attrs: rec.attrs.clone(),
        source: connector.to_owned(),
        source_doc_id: doc_id,
    };
    if repo::edge::upsert(conn, &new).await?.is_some() {
        report.edges += 1;
    }
    Ok(true)
}

/// Applies an ID assertion.
pub async fn write_assertion(
    conn: &mut Conn,
    ctx: &WriteCtx,
    connector: &str,
    a: &IdAssertion,
    report: &mut WriteReport,
) -> Result<()> {
    if ctx.ext_suppressed(&a.subject) || ctx.ext_suppressed(&a.other) {
        report.suppressed += 1;
        return Ok(());
    }
    let Some(subject) =
        repo::entity::find_by_external_id(conn, &a.subject.source, &a.subject.external_id).await?
    else {
        return Ok(());
    };
    attach_id(conn, connector, subject, &a.other, a.url.as_deref(), report).await
}

/// Attaches `ext` to `entity` when nobody owns it; proposes a merge when
/// another entity does.
pub async fn attach_id(
    conn: &mut Conn,
    connector: &str,
    entity: EntityId,
    ext: &ExtRef,
    url: Option<&str>,
    report: &mut WriteReport,
) -> Result<()> {
    if !bb_core::enums::EXTERNAL_ID_SOURCES.contains(&ext.source.as_str())
        || ext.external_id.trim().is_empty()
    {
        return Ok(());
    }
    repo::source::lock_external_id(conn, &ext.source, &ext.external_id).await?;
    let owner =
        repo::entity::add_external_id(conn, entity, &ext.source, &ext.external_id, url, connector)
            .await?;
    let owner = repo::entity::resolve(conn, owner).await?;
    let entity = repo::entity::resolve(conn, entity).await?;
    if owner == entity {
        report.mark_changed(entity);
    } else {
        let features = serde_json::json!({ "reason": "id_assertion", "source": ext.source, "external_id": ext.external_id, "asserted_by": connector });
        if repo::source::propose_merge(conn, entity, owner, 0.9, &features).await? {
            report.merge_proposals += 1;
        }
    }
    Ok(())
}

/// Result of [`write_records`].
#[derive(Debug, Clone, Default)]
pub struct Written {
    /// Numbers and new entities.
    pub report: WriteReport,
    /// Entities named in `ParsedRecords::about`, resolved.
    pub about: Vec<EntityId>,
}

/// Writes everything structured in one parse result. Must run inside the
/// caller's transaction.
pub async fn write_records(
    conn: &mut Conn,
    ctx: &WriteCtx,
    connector: &str,
    doc_id: Option<DocId>,
    doc_entity: Option<EntityId>,
    recs: &ParsedRecords,
) -> Result<Written> {
    let mut report = WriteReport::default();
    for rec in &recs.entities {
        write_entity(conn, ctx, connector, rec, &mut report).await?;
    }
    for a in &recs.id_assertions {
        write_assertion(conn, ctx, connector, a, &mut report).await?;
    }
    if let Some(entity) = doc_entity {
        if !ctx.entity_suppressed(entity) {
            for ext in &recs.self_ids {
                attach_id(conn, connector, entity, ext, None, &mut report).await?;
            }
        }
    }
    for edge in &recs.edges {
        write_edge(conn, ctx, connector, doc_id, edge, &mut report).await?;
    }
    let mut about = Vec::new();
    for ext in &recs.about {
        if ctx.ext_suppressed(ext) {
            continue;
        }
        if let Some(found) =
            repo::entity::find_by_external_id(conn, &ext.source, &ext.external_id).await?
        {
            let id = repo::entity::resolve(conn, found).await?;
            if !ctx.entity_suppressed(id) && !about.contains(&id) {
                about.push(id);
            }
        }
    }
    Ok(Written { report, about })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ownership() {
        assert!(owns_fields("mb", ["mb", "discogs"].into_iter()));
        assert!(!owns_fields("discogs", ["mb", "discogs"].into_iter()));
        assert!(owns_fields("wikidata", ["wikidata", "ma"].into_iter()));
        assert!(!owns_fields("lastfm", ["ma"].into_iter()));
        assert!(owns_fields("bandcamp", ["bandcamp"].into_iter()));
        // A brand-new entity has no IDs yet: anyone may fill it.
        assert!(owns_fields("lastfm", std::iter::empty()));
    }

    #[test]
    fn report_absorb_dedups_changed() {
        let id = EntityId::new();
        let mut a = WriteReport {
            changed: vec![id],
            entities: 1,
            ..WriteReport::default()
        };
        a.absorb(WriteReport {
            changed: vec![id],
            entities: 2,
            ..WriteReport::default()
        });
        assert_eq!(a.changed.len(), 1);
        assert_eq!(a.entities, 3);
    }
}
