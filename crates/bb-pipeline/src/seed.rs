//! Seeding the term lexicon from `deploy/seed/lexicon.toml`.
//!
//! The file is a list of `[[term]]` tables. Applying it is idempotent: a
//! second run changes nothing, and rows that staff proposed or edited are
//! never overwritten.

use std::path::Path;

use bb_core::text::{match_form, nfc};
use bb_core::{Error, Result};
use bb_db::repo::lexicon::{self, SeedOutcome, SeedTerm, CATEGORIES};
use bb_db::repo::settings;
use bb_db::{channels, Env};
use serde::{Deserialize, Serialize};

use crate::state;

/// What applying the seed file did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct LexiconSeedReport {
    /// Terms in the file.
    pub total: usize,
    /// New rows.
    pub inserted: usize,
    /// Seed rows brought in line with the file.
    pub updated: usize,
    /// Rows already identical.
    pub unchanged: usize,
    /// Rows owned by staff, left alone.
    pub staff_owned: usize,
    /// `lexicon_version` after the run.
    pub lexicon_version: i32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileTerm {
    term: String,
    #[serde(default = "default_lang")]
    lang: String,
    category: String,
    #[serde(default = "default_weight")]
    weight: f32,
    #[serde(default)]
    ambiguous: bool,
    #[serde(default)]
    prefix: bool,
    #[serde(default)]
    notes: Option<String>,
}

fn default_lang() -> String {
    "und".to_owned()
}

fn default_weight() -> f32 {
    0.5
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SeedFile {
    #[serde(default)]
    term: Vec<FileTerm>,
}

/// Parses and validates a seed file.
pub fn parse_lexicon(text: &str) -> Result<Vec<SeedTerm>> {
    let file: SeedFile =
        toml::from_str(text).map_err(|e| Error::invalid(format!("lexicon seed: {e}")))?;
    let mut out: Vec<SeedTerm> = Vec::with_capacity(file.term.len());
    for t in file.term {
        let term = nfc(t.term.trim());
        let term_norm = match_form(&term);
        if term_norm.is_empty() {
            return Err(Error::invalid(format!(
                "lexicon seed: term {:?} is empty in matching form",
                t.term
            )));
        }
        if !CATEGORIES.contains(&t.category.as_str()) {
            return Err(Error::invalid(format!(
                "lexicon seed: term {term:?} has unknown category {:?}",
                t.category
            )));
        }
        if !(0.0..=1.0).contains(&t.weight) {
            return Err(Error::invalid(format!(
                "lexicon seed: term {term:?} has weight {} outside 0–1",
                t.weight
            )));
        }
        let lang = t.lang.trim().to_ascii_lowercase();
        if lang.is_empty() {
            return Err(Error::invalid(format!(
                "lexicon seed: term {term:?} has an empty language"
            )));
        }
        if out
            .iter()
            .any(|o: &SeedTerm| o.term_norm == term_norm && o.lang == lang)
        {
            return Err(Error::invalid(format!(
                "lexicon seed: term {term:?} ({lang}) is listed twice"
            )));
        }
        out.push(SeedTerm {
            term,
            term_norm,
            lang,
            category: t.category,
            weight: t.weight,
            ambiguous: t.ambiguous,
            is_prefix: t.prefix,
            notes: t
                .notes
                .map(|n| n.trim().to_owned())
                .filter(|n| !n.is_empty()),
        });
    }
    Ok(out)
}

/// Idempotently applies deploy/seed/lexicon.toml.
pub async fn apply_lexicon(env: &Env, path: &Path) -> Result<LexiconSeedReport> {
    let text = tokio::fs::read_to_string(path)
        .await
        .map_err(|e| Error::invalid(format!("lexicon seed {}: {e}", path.display())))?;
    let terms = parse_lexicon(&text)?;
    let mut report = LexiconSeedReport {
        total: terms.len(),
        ..LexiconSeedReport::default()
    };

    let mut tx = bb_db::begin(&env.pool).await?;
    let current = settings::lexicon_version(&mut tx).await?;
    // Changed rows are stamped with the version this run will publish.
    let next = current + 1;
    for t in &terms {
        match lexicon::upsert_seed_term(&mut tx, t, next).await? {
            SeedOutcome::Inserted => report.inserted += 1,
            SeedOutcome::Updated => report.updated += 1,
            SeedOutcome::Unchanged => report.unchanged += 1,
            SeedOutcome::StaffOwned => report.staff_owned += 1,
        }
    }
    report.lexicon_version = current;
    if report.inserted + report.updated > 0 {
        report.lexicon_version = settings::bump_lexicon_version(&mut tx).await?;
        bb_db::notify(
            &mut tx,
            channels::LEXICON,
            &report.lexicon_version.to_string(),
        )
        .await?;
    }
    bb_db::commit(tx).await?;
    state::invalidate_lexicon();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_validates() {
        let ok = r#"
            [[term]]
            term = "Example Term"
            category = "symbol"
            weight = 0.7

            [[term]]
            term = "88"
            lang = "und"
            category = "number_code"
            ambiguous = true
            notes = "also a year and a piano"
        "#;
        let terms = parse_lexicon(ok).unwrap_or_default();
        assert_eq!(terms.len(), 2);
        assert_eq!(terms[0].term_norm, "example term");
        assert_eq!(terms[0].lang, "und");
        assert!(terms[1].ambiguous);

        let bad_category = "[[term]]\nterm = \"x y z\"\ncategory = \"nope\"\n";
        assert!(parse_lexicon(bad_category).is_err());
        let bad_weight = "[[term]]\nterm = \"x y z\"\ncategory = \"symbol\"\nweight = 1.5\n";
        assert!(parse_lexicon(bad_weight).is_err());
        let twice = "[[term]]\nterm = \"Abc\"\ncategory = \"symbol\"\n[[term]]\nterm = \"abc\"\ncategory = \"org\"\n";
        assert!(parse_lexicon(twice).is_err());
    }

    #[test]
    fn shipped_seed_file_is_valid() {
        let terms =
            parse_lexicon(include_str!("../../../deploy/seed/lexicon.toml")).unwrap_or_default();
        assert!(terms.len() >= 40);
    }
}
