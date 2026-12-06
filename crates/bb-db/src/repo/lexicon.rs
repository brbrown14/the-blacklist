//! `lexicon_term`: reads for the lexicon automaton and the recount, and the
//! idempotent seed upsert (`deploy/seed/lexicon.toml`).
//!
//! The console's propose / publish flow (section 05) has its own statements;
//! this file only holds what the processing pipeline needs.

use bb_core::Result;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{Conn, DbResultExt};

/// Categories allowed by the `lexicon_term.category` check constraint.
pub const CATEGORIES: &[&str] = &[
    "ideology",
    "symbol",
    "number_code",
    "org",
    "scene_label",
    "slur",
    "disavowal_marker",
];

/// One published, active term as the lexicon automaton needs it.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ActiveTerm {
    /// Primary key.
    pub id: Uuid,
    /// Matching form.
    pub term_norm: String,
    /// BCP 47 language or `und`.
    pub lang: String,
    /// Category.
    pub category: String,
    /// Retrieval weight.
    pub weight: f32,
    /// Counted only next to a non-ambiguous hit.
    pub ambiguous: bool,
    /// Inflecting stem: matches as a word prefix.
    pub is_prefix: bool,
}

/// Active terms that have been published.
pub async fn active_terms(conn: &mut Conn) -> Result<Vec<ActiveTerm>> {
    sqlx::query_as(
        "SELECT id, term_norm, lang, category, weight, ambiguous, is_prefix FROM lexicon_term
         WHERE active AND published_version IS NOT NULL
         ORDER BY term_norm, lang",
    )
    .fetch_all(conn)
    .await
    .db()
}

/// Matching forms of every term (active or not) changed after `since`;
/// all terms when `since` is `None`. These are the terms whose chunks need a
/// recount.
pub async fn terms_changed_since(
    conn: &mut Conn,
    since: Option<OffsetDateTime>,
) -> Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT DISTINCT term_norm FROM lexicon_term
         WHERE $1::timestamptz IS NULL OR updated_at > $1
         ORDER BY term_norm",
    )
    .bind(since)
    .fetch_all(conn)
    .await
    .db()
}

/// A term from the seed file.
#[derive(Debug, Clone, PartialEq)]
pub struct SeedTerm {
    /// As written.
    pub term: String,
    /// Matching form (`bb_core::text::match_form`).
    pub term_norm: String,
    /// BCP 47 language or `und`.
    pub lang: String,
    /// One of [`CATEGORIES`].
    pub category: String,
    /// Retrieval weight, 0–1.
    pub weight: f32,
    /// Ambiguous in the scene's vocabulary (`88`, "pagan").
    pub ambiguous: bool,
    /// Inflecting stem.
    pub is_prefix: bool,
    /// Free notes.
    pub notes: Option<String>,
}

/// What a seed upsert did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedOutcome {
    /// A new row.
    Inserted,
    /// An existing seed row was brought in line with the file.
    Updated,
    /// Already identical.
    Unchanged,
    /// The row was created or edited by staff and is left alone.
    StaffOwned,
}

#[derive(Debug, sqlx::FromRow)]
struct ExistingTerm {
    id: Uuid,
    term: String,
    category: String,
    weight: f32,
    ambiguous: bool,
    is_prefix: bool,
    notes: Option<String>,
    published_version: Option<i32>,
    proposed_by: Option<Uuid>,
    updated_by: Option<Uuid>,
}

/// Inserts or refreshes one seed term, keyed by `(term_norm, lang)`. Rows a
/// reviewer proposed or edited are never overwritten. New and changed rows
/// are stamped with `version` as both `lexicon_version` and
/// `published_version`.
pub async fn upsert_seed_term(conn: &mut Conn, t: &SeedTerm, version: i32) -> Result<SeedOutcome> {
    let existing: Option<ExistingTerm> = sqlx::query_as(
        "SELECT id, term, category, weight, ambiguous, is_prefix, notes, published_version, proposed_by, updated_by
         FROM lexicon_term WHERE term_norm = $1 AND lang = $2 FOR UPDATE",
    )
    .bind(&t.term_norm)
    .bind(&t.lang)
    .fetch_optional(&mut *conn)
    .await
    .db()?;

    let Some(e) = existing else {
        sqlx::query(
            "INSERT INTO lexicon_term (id, term, term_norm, lang, category, weight, ambiguous, is_prefix, notes,
                                       active, lexicon_version, published_version)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, true, $10, $10)
             ON CONFLICT (term_norm, lang) DO NOTHING",
        )
        .bind(Uuid::now_v7())
        .bind(&t.term)
        .bind(&t.term_norm)
        .bind(&t.lang)
        .bind(&t.category)
        .bind(t.weight)
        .bind(t.ambiguous)
        .bind(t.is_prefix)
        .bind(&t.notes)
        .bind(version)
        .execute(conn)
        .await
        .db()?;
        return Ok(SeedOutcome::Inserted);
    };

    if e.proposed_by.is_some() || e.updated_by.is_some() {
        return Ok(SeedOutcome::StaffOwned);
    }
    let same = e.term == t.term
        && e.category == t.category
        && (e.weight - t.weight).abs() < 1e-6
        && e.ambiguous == t.ambiguous
        && e.is_prefix == t.is_prefix
        && e.notes == t.notes
        && e.published_version.is_some();
    if same {
        return Ok(SeedOutcome::Unchanged);
    }
    sqlx::query(
        "UPDATE lexicon_term SET term = $2, category = $3, weight = $4, ambiguous = $5, is_prefix = $6, notes = $7,
                                 lexicon_version = $8, published_version = $8, updated_at = now()
         WHERE id = $1",
    )
    .bind(e.id)
    .bind(&t.term)
    .bind(&t.category)
    .bind(t.weight)
    .bind(t.ambiguous)
    .bind(t.is_prefix)
    .bind(&t.notes)
    .bind(version)
    .execute(conn)
    .await
    .db()?;
    Ok(SeedOutcome::Updated)
}
