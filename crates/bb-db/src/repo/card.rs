//! Loads the facts a target card is rendered from
//! (`docs/04-analysis-engine/claim-extraction.md`, "Target card").

use bb_core::card::{CardFacts, Namesake, TargetCard};
use bb_core::ids::EntityId;
use bb_core::Result;

use super::entity;
use crate::{Conn, DbResultExt};

const MAX_ALIASES: i64 = 6;
const MAX_MEMBERS: i64 = 8;
const MAX_LABELS: i64 = 4;
const MAX_NAMESAKES: i64 = 4;

/// Reads the card facts of an entity from the graph.
pub async fn load_facts(conn: &mut Conn, entity_id: EntityId) -> Result<CardFacts> {
    let e = entity::require(conn, entity_id).await?;

    let aliases: Vec<String> = sqlx::query_scalar(
        "SELECT alias FROM entity_alias
         WHERE entity_id = $1 AND NOT ambiguous AND alias_norm <> $2
         ORDER BY array_position(ARRAY['primary','former_name','alias','transliteration','legal_name','abbreviation'], kind), alias
         LIMIT $3",
    )
    .bind(entity_id.0)
    .bind(&e.name_norm)
    .bind(MAX_ALIASES)
    .fetch_all(&mut *conn)
    .await
    .db()?;

    // Persons with a member_of edge to this band; current members first.
    let members: Vec<String> = sqlx::query_scalar(
        "SELECT p.canonical_name FROM edge m JOIN entity p ON p.id = m.src_id
         WHERE m.dst_id = $1 AND m.kind = 'member_of' AND p.status = 'active'
         GROUP BY p.id, p.canonical_name
         ORDER BY bool_or(m.end_date IS NULL) DESC, min(m.start_date) NULLS LAST, p.canonical_name
         LIMIT $2",
    )
    .bind(entity_id.0)
    .bind(MAX_MEMBERS)
    .fetch_all(&mut *conn)
    .await
    .db()?;

    // Labels this band released on; most releases first.
    let labels: Vec<String> = sqlx::query_scalar(
        "SELECT l.canonical_name FROM edge r JOIN entity l ON l.id = r.dst_id
         WHERE r.src_id = $1 AND r.kind = 'released_on' AND l.status = 'active'
         GROUP BY l.id, l.canonical_name
         ORDER BY count(*) DESC, l.canonical_name
         LIMIT $2",
    )
    .bind(entity_id.0)
    .bind(MAX_LABELS)
    .fetch_all(&mut *conn)
    .await
    .db()?;

    let namesakes: Vec<(String, Option<String>, Option<i16>, Option<i16>)> = sqlx::query_as(
        "SELECT canonical_name, country::text, begin_year, end_year FROM entity
         WHERE name_norm = $2 AND kind = $3::entity_kind AND id <> $1 AND status = 'active'
         ORDER BY in_scope DESC, search_demand DESC, id
         LIMIT $4",
    )
    .bind(entity_id.0)
    .bind(&e.name_norm)
    .bind(e.kind.as_str())
    .bind(MAX_NAMESAKES)
    .fetch_all(&mut *conn)
    .await
    .db()?;

    Ok(CardFacts {
        entity_id,
        name: e.canonical_name,
        kind: e.kind,
        aliases,
        country: e.country,
        begin_year: e.begin_year,
        end_year: e.end_year,
        members,
        labels,
        namesakes: namesakes
            .into_iter()
            .map(|(name, country, begin_year, end_year)| Namesake {
                name,
                country: country
                    .map(|c| c.trim().to_owned())
                    .filter(|c| !c.is_empty()),
                begin_year,
                end_year,
            })
            .collect(),
    })
}

/// Loads the facts and renders the card.
pub async fn load_card(conn: &mut Conn, entity_id: EntityId) -> Result<TargetCard> {
    Ok(TargetCard::render(&load_facts(conn, entity_id).await?))
}
