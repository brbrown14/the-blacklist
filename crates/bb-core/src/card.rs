//! The target card: the compact description of one entity that S1, S3, S4 and
//! S5 see next to the chunk text
//! (`docs/04-analysis-engine/claim-extraction.md`, "Shared input").
//!
//! ```text
//! TARGET: <name> | aka <≤3 aliases> | <kind> | <country> | <active years>
//! MEMBERS: <≤6 names> | LABELS: <≤3> | NOT: <≤2 same-name entities, country + years>
//! ```
//!
//! It lives in `bb-core` because both `bb-pipeline` (S1 at embed time) and
//! `bb-analysis` build it and may not depend on each other. The facts are
//! loaded by `bb_db::repo::card`. The card is part of every chain cache key
//! and of `train_label.card_hash`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::enums::EntityKind;
use crate::ids::EntityId;

/// Card format version; part of the hash so a format change invalidates
/// cached stage results.
pub const CARD_FORMAT_VERSION: u8 = 1;

/// Maximum characters per name on the card, to keep it near 96 tokens.
const MAX_NAME_CHARS: usize = 48;

/// A same-name entity listed under `NOT:`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Namesake {
    /// Canonical name (usually equal to the target's).
    pub name: String,
    /// ISO country code.
    pub country: Option<String>,
    /// First active year.
    pub begin_year: Option<i16>,
    /// Last active year.
    pub end_year: Option<i16>,
}

/// The facts a card is rendered from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardFacts {
    /// The entity the card describes.
    pub entity_id: EntityId,
    /// Canonical name.
    pub name: String,
    /// Entity kind.
    pub kind: EntityKind,
    /// Non-ambiguous aliases, best first.
    pub aliases: Vec<String>,
    /// ISO country code.
    pub country: Option<String>,
    /// First active year.
    pub begin_year: Option<i16>,
    /// Last active year (`None` = still active or unknown).
    pub end_year: Option<i16>,
    /// Member names (for a band), current members first.
    pub members: Vec<String>,
    /// Label names (for a band), most releases first.
    pub labels: Vec<String>,
    /// Other entities of the same kind with the same normalised name.
    pub namesakes: Vec<Namesake>,
}

/// A rendered card with its hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetCard {
    /// The entity the card describes.
    pub entity_id: EntityId,
    /// The canonical name, for hypothesis templates.
    pub name: String,
    /// The two-line card text.
    pub text: String,
    /// SHA-256 over the format version and the text.
    pub hash: [u8; 32],
}

fn clip(s: &str) -> String {
    let t = s.trim();
    if t.chars().count() <= MAX_NAME_CHARS {
        t.replace(['|', '\n'], " ")
    } else {
        let mut out: String = t.chars().take(MAX_NAME_CHARS - 1).collect();
        out.push('…');
        out.replace(['|', '\n'], " ")
    }
}

fn years(begin: Option<i16>, end: Option<i16>) -> String {
    match (begin, end) {
        (Some(b), Some(e)) => format!("{b}–{e}"),
        (Some(b), None) => format!("{b}–"),
        (None, Some(e)) => format!("–{e}"),
        (None, None) => "years unknown".to_owned(),
    }
}

impl TargetCard {
    /// Renders the card. Deterministic: the same facts always give the same
    /// text and hash.
    #[must_use]
    pub fn render(facts: &CardFacts) -> Self {
        let mut line1 = format!("TARGET: {}", clip(&facts.name));
        let aliases: Vec<String> = facts
            .aliases
            .iter()
            .filter(|a| a.trim() != facts.name.trim())
            .take(3)
            .map(|a| clip(a))
            .collect();
        if !aliases.is_empty() {
            line1.push_str(" | aka ");
            line1.push_str(&aliases.join(", "));
        }
        line1.push_str(" | ");
        line1.push_str(facts.kind.as_str());
        line1.push_str(" | ");
        line1.push_str(facts.country.as_deref().unwrap_or("country unknown"));
        line1.push_str(" | ");
        line1.push_str(&years(facts.begin_year, facts.end_year));

        let mut parts: Vec<String> = Vec::new();
        if !facts.members.is_empty() {
            let m: Vec<String> = facts.members.iter().take(6).map(|s| clip(s)).collect();
            parts.push(format!("MEMBERS: {}", m.join(", ")));
        }
        if !facts.labels.is_empty() {
            let l: Vec<String> = facts.labels.iter().take(3).map(|s| clip(s)).collect();
            parts.push(format!("LABELS: {}", l.join(", ")));
        }
        if !facts.namesakes.is_empty() {
            let n: Vec<String> = facts
                .namesakes
                .iter()
                .take(2)
                .map(|n| {
                    format!(
                        "{} ({}, {})",
                        clip(&n.name),
                        n.country.as_deref().unwrap_or("country unknown"),
                        years(n.begin_year, n.end_year)
                    )
                })
                .collect();
            parts.push(format!("NOT: {}", n.join("; ")));
        }

        let text = if parts.is_empty() {
            line1
        } else {
            format!("{line1}\n{}", parts.join(" | "))
        };

        let mut h = Sha256::new();
        h.update([CARD_FORMAT_VERSION]);
        h.update(text.as_bytes());
        let hash: [u8; 32] = h.finalize().into();

        Self {
            entity_id: facts.entity_id,
            name: facts.name.trim().to_owned(),
            text,
            hash,
        }
    }

    /// Hex form of the hash, for cache keys.
    #[must_use]
    pub fn hash_hex(&self) -> String {
        hex::encode(self.hash)
    }
}

/// Cache key for one stage result on one chunk:
/// `sha256(stage, model_version(stage), card_hash, chunk_id)`.
#[must_use]
pub fn stage_cache_key(
    stage: &str,
    model_version: &str,
    card_hash: &[u8; 32],
    chunk_id: crate::ids::ChunkId,
) -> String {
    let mut h = Sha256::new();
    h.update(stage.as_bytes());
    h.update([0]);
    h.update(model_version.as_bytes());
    h.update([0]);
    h.update(card_hash);
    h.update(chunk_id.as_uuid().as_bytes());
    hex::encode(h.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> CardFacts {
        CardFacts {
            entity_id: EntityId::new(),
            name: "Example Band".into(),
            kind: EntityKind::Band,
            aliases: vec!["Example Band".into(), "Пример".into()],
            country: Some("PL".into()),
            begin_year: Some(1994),
            end_year: None,
            members: vec!["A. One".into(), "B. Two".into()],
            labels: vec!["Example Records".into()],
            namesakes: vec![Namesake {
                name: "Example Band".into(),
                country: Some("US".into()),
                begin_year: Some(1986),
                end_year: Some(1991),
            }],
        }
    }

    #[test]
    fn renders_two_lines() {
        let c = TargetCard::render(&facts());
        assert_eq!(
            c.text,
            "TARGET: Example Band | aka Пример | band | PL | 1994–\n\
             MEMBERS: A. One, B. Two | LABELS: Example Records | NOT: Example Band (US, 1986–1991)"
        );
    }

    #[test]
    fn hash_is_stable_and_sensitive() {
        let a = TargetCard::render(&facts());
        let b = TargetCard::render(&facts_with_same_id(&a));
        assert_eq!(a.hash, b.hash);
        let mut f = facts();
        f.country = Some("BR".into());
        assert_ne!(a.hash, TargetCard::render(&f).hash);
    }

    fn facts_with_same_id(c: &TargetCard) -> CardFacts {
        let mut f = facts();
        f.entity_id = c.entity_id;
        f
    }
}
