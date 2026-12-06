//! The target of a run: the entity, its rendered card (the shared input of
//! S1, S3, S4 and S5) and the name forms S4's markers are computed from.

use std::collections::BTreeSet;

use bb_core::card::TargetCard;
use bb_core::ids::EntityId;
use bb_core::Result;
use bb_db::repo::entity::Entity;
use bb_db::repo::{alias, analysis, card, entity};
use bb_db::Conn;

/// Names shorter than this (in characters of the matching form) are too
/// ambiguous for a plain substring check.
const MIN_NAME_CHARS_FOR_TEXT_MATCH: usize = 4;

/// Everything the chain needs to know about the entity being analysed.
#[derive(Debug, Clone)]
pub struct Target {
    /// The entity row (the survivor).
    pub entity: Entity,
    /// The rendered card and its hash.
    pub card: TargetCard,
    /// Matching forms of the canonical name and the non-ambiguous aliases.
    pub name_norms: Vec<String>,
    /// Active entities of the same kind with the same normalised name.
    pub namesakes: BTreeSet<EntityId>,
}

impl Target {
    /// The entity's ID.
    #[must_use]
    pub fn id(&self) -> EntityId {
        self.entity.id
    }

    /// Whether a text in matching form names the target (canonical name or a
    /// non-ambiguous alias, as a whole-word substring).
    #[must_use]
    pub fn named_in(&self, text_match_form: &str) -> bool {
        self.name_norms
            .iter()
            .any(|n| contains_word(text_match_form, n))
    }
}

/// Whether `needle` occurs in `haystack` delimited by non-alphanumeric
/// characters (or the text edges).
#[must_use]
pub fn contains_word(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut from = 0usize;
    while let Some(rel) = haystack.get(from..).and_then(|h| h.find(needle)) {
        let at = from + rel;
        let end = at + needle.len();
        let before_ok = haystack[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let after_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        // Continue after the first character of this occurrence.
        from = at + haystack[at..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// Loads the target: entity, card, name forms and namesakes.
pub async fn load_target(conn: &mut Conn, entity_id: EntityId) -> Result<Target> {
    let entity = entity::require(conn, entity_id).await?;
    let card = card::load_card(conn, entity_id).await?;

    let mut name_norms: Vec<String> = Vec::new();
    let mut push = |norm: &str| {
        let n = norm.trim();
        if n.chars().count() >= MIN_NAME_CHARS_FOR_TEXT_MATCH && !name_norms.iter().any(|x| x == n)
        {
            name_norms.push(n.to_owned());
        }
    };
    push(&entity.name_norm);
    for a in alias::list_for_entity(conn, entity_id).await? {
        if !a.ambiguous {
            push(&a.alias_norm);
        }
    }

    let namesakes: BTreeSet<EntityId> = analysis::namesake_ids(conn, entity_id)
        .await?
        .into_iter()
        .collect();
    Ok(Target {
        entity,
        card,
        name_norms,
        namesakes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_boundaries() {
        assert!(contains_word("the band absurd played", "absurd"));
        assert!(contains_word("absurd", "absurd"));
        assert!(contains_word("(absurd)", "absurd"));
        assert!(!contains_word("absurdity reigns", "absurd"));
        assert!(!contains_word("xabsurd", "absurd"));
        assert!(contains_word("xabsurd, then absurd.", "absurd"));
        assert!(contains_word("группа коловрат играла", "коловрат"));
        assert!(!contains_word("anything", ""));
    }
}
