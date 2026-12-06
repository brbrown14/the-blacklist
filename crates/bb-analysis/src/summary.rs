//! Template summaries (`docs/04-analysis-engine/summary-generation.md`).
//!
//! The summary is assembled from fixed sentences; no language model writes
//! public text. Every sentence that states evidence carries `[c:<claim_id>]`
//! markers. [`compose`] builds, validates and returns the text, or `None`
//! with the validator's findings (the assessment then goes to review with
//! `summary_validator_failed`).
//!
//! DEVIATION: validator V6 (names) is satisfied by construction, since names
//! are inserted only from the entity table and the association trace; it is
//! not re-checked on the rendered text. V9 "English" is not machine-checked.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use bb_core::enums::{ClaimRole, ClaimType, EntityKind};
use bb_core::ids::ClaimId;
use bb_core::taxonomy::{fill, Wording};
use bb_core::{Error, Result, Tier};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::features::{is_accusation, is_concrete, is_refuting_statement, rule_date, ScoringClaim};
use crate::graph::Association;
use crate::rules::RuleOutcome;
use crate::temporal::TemporalBlock;

/// `[opening]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpeningTemplates {
    /// Appended to the tier 0 lead.
    pub t0_coverage: String,
}

/// `[accusation]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccusationTemplates {
    /// The sentence.
    pub sentence: String,
    /// Used when no short quote is available.
    pub default_quote: String,
}

/// `[association]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssociationTemplates {
    /// One link.
    pub one: String,
    /// Several links.
    pub many: String,
}

/// `[counter]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CounterTemplates {
    /// Denial.
    pub denial: String,
    /// Disavowal with a year.
    pub disavowal_dated: String,
    /// Disavowal without a year.
    pub disavowal: String,
    /// Refuting statement.
    pub refuting_statement: String,
}

/// The typed `config/summary_templates.v<n>.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Templates {
    /// `summary_version = "template@<n>"`.
    pub template_version: u32,
    /// Most units (opening, evidence blocks, dormancy note).
    pub max_sentences: usize,
    /// Most visible characters (markers not counted).
    pub max_chars: usize,
    /// Longest self-description quote, in words.
    pub quote_max_words: usize,
    /// Longest accusation quote, in words.
    pub accusation_quote_max_words: usize,
    /// Phrases that count as attribution (V5).
    pub attribution_phrases: Vec<String>,
    /// Opening.
    pub opening: OpeningTemplates,
    /// Direct-evidence sentences by claim type (and
    /// `self_identification_fallback`).
    pub direct: BTreeMap<String, String>,
    /// `{related}` when no entity is named, by claim type.
    pub related_fallback: BTreeMap<String, String>,
    /// Accusations.
    pub accusation: AccusationTemplates,
    /// Associations.
    pub association: AssociationTemplates,
    /// Counter-evidence.
    pub counter: CounterTemplates,
    /// Noun phrases by claim type.
    pub nouns: BTreeMap<String, String>,
    /// Subject noun by entity kind.
    pub subject: BTreeMap<String, String>,
    /// Public basis sentences by rule key.
    pub basis: BTreeMap<String, String>,
}

impl Templates {
    /// Parses the templates.
    pub fn from_toml(text: &str) -> Result<Self> {
        toml::from_str(text).map_err(|e| Error::Invalid(format!("summary templates: {e}")))
    }

    /// The templates compiled into the crate.
    pub fn builtin() -> Result<Self> {
        Self::from_toml(include_str!("../../../config/summary_templates.v1.toml"))
    }

    /// Loads `<config_dir>/<file>`; the compiled-in templates when the file
    /// does not exist.
    pub fn load(config_dir: &Path, file: &str) -> Result<Self> {
        let path = config_dir.join(file);
        if path.is_file() {
            Self::from_toml(&std::fs::read_to_string(&path)?)
        } else {
            tracing::warn!(path = %path.display(), "summary templates not found; using the compiled-in templates");
            Self::builtin()
        }
    }

    /// Checks every text against the wording contract's forbidden phrases:
    /// all texts against the all-tier list, basis sentences against their
    /// tier's list as well.
    pub fn check(&self, wording: &Wording) -> Result<()> {
        let all: Vec<&str> = wording
            .forbidden_all
            .patterns
            .iter()
            .map(String::as_str)
            .collect();
        let mut texts: Vec<(&str, &str)> = vec![
            ("opening.t0_coverage", self.opening.t0_coverage.as_str()),
            ("accusation.sentence", self.accusation.sentence.as_str()),
            (
                "accusation.default_quote",
                self.accusation.default_quote.as_str(),
            ),
            ("association.one", self.association.one.as_str()),
            ("association.many", self.association.many.as_str()),
            ("counter.denial", self.counter.denial.as_str()),
            (
                "counter.disavowal_dated",
                self.counter.disavowal_dated.as_str(),
            ),
            ("counter.disavowal", self.counter.disavowal.as_str()),
            (
                "counter.refuting_statement",
                self.counter.refuting_statement.as_str(),
            ),
        ];
        for map in [
            &self.direct,
            &self.related_fallback,
            &self.nouns,
            &self.subject,
            &self.basis,
        ] {
            texts.extend(map.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        }
        for (key, text) in &texts {
            if let Some(p) = first_forbidden(text, &all) {
                return Err(Error::Invalid(format!(
                    "summary templates: {key} contains the forbidden phrase \"{p}\""
                )));
            }
        }
        for (key, text) in &self.basis {
            let tier = key
                .strip_prefix('t')
                .and_then(|r| r.chars().next())
                .and_then(|c| c.to_digit(10));
            let tiers: Vec<Tier> = match tier
                .and_then(|n| i16::try_from(n).ok())
                .and_then(|n| Tier::new(n).ok())
            {
                Some(t) => vec![t],
                None => Tier::ALL.to_vec(),
            };
            for t in tiers {
                if let Some(p) = first_forbidden(text, &wording.forbidden_for(t)) {
                    return Err(Error::Invalid(format!(
                        "summary templates: basis.{key} contains \"{p}\", forbidden at {t}"
                    )));
                }
            }
        }
        Ok(())
    }

    fn subject(&self, kind: EntityKind) -> &str {
        self.subject
            .get(kind.as_str())
            .map_or("the band", String::as_str)
    }

    /// Replaces "the band" by the subject noun of another entity kind.
    fn for_kind(&self, text: &str, kind: EntityKind) -> String {
        let subject = self.subject(kind);
        if subject == "the band" {
            return text.to_owned();
        }
        text.replace("The band", &capitalise(subject))
            .replace("the band", subject)
    }
}

fn capitalise(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

// ---------------------------------------------------------------------------
// Text helpers
// ---------------------------------------------------------------------------

/// Whether `phrase` occurs in `text` at a word start, allowing the endings
/// `s`, `es`, `ed`, `d`, `ly`. Both are compared in lower case.
#[must_use]
pub fn contains_phrase(text: &str, phrase: &str) -> bool {
    let text = text.to_lowercase();
    let phrase = phrase.to_lowercase();
    if phrase.is_empty() {
        return false;
    }
    for (at, _) in text.match_indices(&phrase) {
        let before_ok = text[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        if !before_ok {
            continue;
        }
        let rest = &text[at + phrase.len()..];
        for suffix in ["", "s", "es", "ed", "d", "ly"] {
            if let Some(after) = rest.strip_prefix(suffix) {
                if after.chars().next().is_none_or(|c| !c.is_alphanumeric()) {
                    return true;
                }
            }
        }
    }
    false
}

fn first_forbidden<'a>(text: &str, phrases: &[&'a str]) -> Option<&'a str> {
    phrases.iter().copied().find(|p| contains_phrase(text, p))
}

/// The claim IDs of the `[c:<id>]` markers in a text, in order.
#[must_use]
pub fn markers(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("[c:") {
        let after = &rest[start + 3..];
        match after.find(']') {
            Some(end) => {
                out.push(after[..end].to_owned());
                rest = &after[end + 1..];
            }
            None => break,
        }
    }
    out
}

/// The text without its markers (and without the space before each).
#[must_use]
pub fn strip_markers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("[c:") {
        out.push_str(rest[..start].trim_end_matches(' '));
        let after = &rest[start + 3..];
        if let Some(end) = after.find(']') {
            rest = &after[end + 1..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Removes double-quoted segments.
fn strip_quotes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut inside = false;
    for c in text.chars() {
        if c == '"' {
            inside = !inside;
        } else if !inside {
            out.push(c);
        }
    }
    out
}

fn cites(ids: &[ClaimId]) -> String {
    ids.iter()
        .map(|id| format!("[c:{id}]"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn join_words(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [head @ .., last] => format!("{} and {last}", head.join(", ")),
    }
}

fn plain_quote(text: &str, max_words: usize) -> Option<String> {
    let t = text.trim();
    let words = t.split_whitespace().count();
    let clean = !t.chars().any(|c| {
        matches!(
            c,
            '"' | '<' | '>' | '{' | '}' | '[' | ']' | '*' | '`' | '\n'
        )
    }) && !t.to_lowercase().contains("http")
        && !t.to_lowercase().contains("www.");
    if words == 0 || words > max_words || !clean {
        None
    } else {
        Some(t.trim_end_matches(['.', ',', ';', ':']).to_owned())
    }
}

/// The English text of a claim's quote: the quote itself when English, else
/// the checked translation.
fn english_quote(c: &ScoringClaim) -> Option<&str> {
    if c.quote_lang == "en" {
        Some(c.quote.as_str())
    } else {
        c.translation.as_deref()
    }
}

// ---------------------------------------------------------------------------
// Building
// ---------------------------------------------------------------------------

/// The block a sentence belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    /// Sentence 1.
    Opening,
    /// Sentence 2 (one per claim type).
    Direct,
    /// Sentence 3.
    Accusation,
    /// Sentence 4.
    Association,
    /// Sentence 5.
    Counter,
    /// Sentence 6.
    Time,
}

/// One unit of the summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sentence {
    /// Its block.
    pub block: Block,
    /// Text with markers.
    pub text: String,
    /// Claims it cites.
    pub claim_ids: Vec<ClaimId>,
    /// Whether it cites a decisive claim (never trimmed).
    pub decisive: bool,
}

/// Everything a summary is built from.
#[derive(Debug, Clone)]
pub struct SummaryInput<'a> {
    /// Canonical name of the entity.
    pub entity_name: &'a str,
    /// Its kind.
    pub entity_kind: EntityKind,
    /// Usable claims about it.
    pub claims: &'a [ScoringClaim],
    /// What the rules decided (tier, cited claims).
    pub outcome: &'a RuleOutcome,
    /// Association features and trace.
    pub assoc: &'a Association,
    /// Temporal block.
    pub temporal: &'a TemporalBlock,
}

const DIRECT_ORDER: [ClaimType; 9] = [
    ClaimType::SelfIdentification,
    ClaimType::Lyrics,
    ClaimType::Imagery,
    ClaimType::Statement,
    ClaimType::MemberOrgMembership,
    ClaimType::Conviction,
    ClaimType::LabelAffiliation,
    ClaimType::Festival,
    ClaimType::Split,
];

fn when(claims: &[&ScoringClaim]) -> String {
    let event_years: BTreeSet<i32> = claims
        .iter()
        .filter_map(|c| c.event.map(|d| d.date.year()))
        .collect();
    if event_years.len() == 1 && claims.iter().all(|c| c.event.is_some()) {
        return event_years
            .iter()
            .next()
            .map_or(String::new(), |y| format!(", in {y}"));
    }
    if event_years.is_empty() {
        let reported: BTreeSet<i32> = claims
            .iter()
            .filter_map(|c| c.doc_published_at.map(time::OffsetDateTime::year))
            .collect();
        if reported.len() == 1 && claims.iter().all(|c| c.doc_published_at.is_some()) {
            return reported
                .iter()
                .next()
                .map_or(String::new(), |y| format!(", reported in {y}"));
        }
    }
    String::new()
}

fn related(claims: &[&ScoringClaim], fallback: &str) -> String {
    let mut names: Vec<String> = Vec::new();
    for c in claims {
        if let Some(n) = c.related_entity_name.as_deref() {
            if c.related_entity_id.is_some() && !names.iter().any(|x| x == n) && names.len() < 2 {
                names.push(n.to_owned());
            }
        }
    }
    if names.is_empty() {
        fallback.to_owned()
    } else {
        join_words(&names)
    }
}

/// Builds the sentences, in order, before trimming.
#[allow(clippy::too_many_lines)]
pub fn build(input: &SummaryInput<'_>, t: &Templates, wording: &Wording) -> Result<Vec<Sentence>> {
    let o = input.outcome;
    let tier = o.tier;
    let subject = t.subject(input.entity_kind).to_owned();
    let by_id = |id: ClaimId| input.claims.iter().find(|c| c.id == id);
    let decisive: Vec<&ScoringClaim> = o
        .cited_with(ClaimRole::Decisive)
        .into_iter()
        .filter_map(by_id)
        .collect();
    let evidence: Vec<&ScoringClaim> = o
        .cited
        .iter()
        .filter(|(_, r)| matches!(r, ClaimRole::Decisive | ClaimRole::Supporting))
        .filter_map(|(id, _)| by_id(*id))
        .collect();
    let context: Vec<&ScoringClaim> = o
        .cited_with(ClaimRole::Context)
        .into_iter()
        .filter_map(by_id)
        .collect();
    let is_decisive = |c: &ScoringClaim| decisive.iter().any(|d| d.id == c.id);
    let noun = |ct: ClaimType| t.nouns.get(ct.as_str()).cloned();
    let mut out: Vec<Sentence> = Vec::new();

    // 1. Opening.
    let lead = wording.for_tier(tier)?.lead.as_str();
    let opening = if tier == Tier::T0 {
        format!("{lead} {}", t.opening.t0_coverage)
    } else {
        let head = lead
            .split(": {items}")
            .next()
            .unwrap_or(lead)
            .replace("{items}", "");
        let mut nouns: Vec<String> = Vec::new();
        for ct in DIRECT_ORDER {
            let explicit_only = tier == Tier::T4;
            let wanted = decisive.iter().any(|c| c.claim_type == ct)
                && (!explicit_only
                    || matches!(
                        ct,
                        ClaimType::SelfIdentification
                            | ClaimType::Lyrics
                            | ClaimType::Imagery
                            | ClaimType::Statement
                    ));
            if wanted {
                if let Some(n) = noun(ct) {
                    nouns.push(n);
                }
            }
        }
        let what = if nouns.is_empty() {
            "content".to_owned()
        } else {
            join_words(&nouns)
        };
        let year = o.disavowal_year.map(|y| y.to_string()).unwrap_or_default();
        let filled = fill(
            &head,
            &[
                ("what", what.as_str()),
                ("ties", what.as_str()),
                ("year", year.as_str()),
            ],
        );
        format!("{}.", filled.trim_end().trim_end_matches([':', '.']))
    };
    out.push(Sentence {
        block: Block::Opening,
        text: t.for_kind(&opening, input.entity_kind),
        claim_ids: Vec::new(),
        decisive: true,
    });

    // 2. Direct evidence, one sentence per claim type.
    for ct in DIRECT_ORDER {
        let of_type: Vec<&ScoringClaim> = evidence
            .iter()
            .copied()
            .filter(|c| c.claim_type == ct && is_concrete(c))
            .collect();
        if of_type.is_empty() {
            continue;
        }
        let ids: Vec<ClaimId> = of_type.iter().map(|c| c.id).collect();
        let marks = cites(&ids);
        let when_text = when(&of_type);
        let key = ct.as_str();
        let text = if ct == ClaimType::SelfIdentification {
            let quote = of_type
                .iter()
                .find_map(|c| english_quote(c).and_then(|q| plain_quote(q, t.quote_max_words)));
            match (
                quote,
                t.direct.get(key),
                t.direct.get("self_identification_fallback"),
            ) {
                (Some(q), Some(tpl), _) => fill(
                    tpl,
                    &[
                        ("name", input.entity_name),
                        ("quote", format!("\"{q}\"").as_str()),
                        ("cites", marks.as_str()),
                    ],
                ),
                (_, _, Some(tpl)) => fill(
                    tpl,
                    &[("subject", subject.as_str()), ("cites", marks.as_str())],
                ),
                _ => continue,
            }
        } else {
            let Some(tpl) = t.direct.get(key) else {
                continue;
            };
            let fallback = t.related_fallback.get(key).map_or("", String::as_str);
            let rel = related(&of_type, fallback);
            fill(
                tpl,
                &[
                    ("related", rel.as_str()),
                    ("when", when_text.as_str()),
                    ("cites", marks.as_str()),
                ],
            )
        };
        out.push(Sentence {
            block: Block::Direct,
            text: t.for_kind(&text, input.entity_kind),
            decisive: of_type.iter().any(|c| is_decisive(c)),
            claim_ids: ids,
        });
    }

    // 3. Accusations: one sentence per source domain, two domains at most.
    let accusations: Vec<&ScoringClaim> = evidence
        .iter()
        .copied()
        .filter(|c| is_accusation(c))
        .collect();
    let mut domains: Vec<&str> = Vec::new();
    for c in &accusations {
        if !domains.contains(&c.domain.as_str()) && domains.len() < 2 {
            domains.push(c.domain.as_str());
        }
    }
    for domain in domains {
        let of_domain: Vec<&ScoringClaim> = accusations
            .iter()
            .copied()
            .filter(|c| c.domain == domain)
            .collect();
        let ids: Vec<ClaimId> = of_domain.iter().map(|c| c.id).collect();
        let quote = of_domain
            .iter()
            .find_map(|c| {
                english_quote(c).and_then(|q| plain_quote(q, t.accusation_quote_max_words))
            })
            .map_or_else(
                || t.accusation.default_quote.clone(),
                |q| format!("\"{q}\""),
            );
        let text = fill(
            &t.accusation.sentence,
            &[
                ("domain", domain),
                ("subject", subject.as_str()),
                ("quote", quote.as_str()),
                ("cites", cites(&ids).as_str()),
            ],
        );
        out.push(Sentence {
            block: Block::Accusation,
            text,
            decisive: of_domain.iter().any(|c| is_decisive(c)),
            claim_ids: ids,
        });
    }

    // 4. Associations.
    if o.hr60 && tier == Tier::T2 && input.assoc.n_flagged_1hop > 0 {
        let mut names: Vec<String> = Vec::new();
        for (id, _) in &input.assoc.per_neighbour {
            if let Some(c) = input
                .assoc
                .contributions
                .iter()
                .find(|c| c.neighbour == *id)
            {
                if names.len() < 2 && !names.contains(&c.name) {
                    names.push(c.name.clone());
                }
            }
        }
        let n = input.assoc.n_flagged_1hop;
        let tpl = if n == 1 {
            &t.association.one
        } else {
            &t.association.many
        };
        let text = fill(
            tpl,
            &[
                ("n", n.to_string().as_str()),
                ("names", join_words(&names).as_str()),
            ],
        );
        out.push(Sentence {
            block: Block::Association,
            text: t.for_kind(&text, input.entity_kind),
            claim_ids: Vec::new(),
            decisive: true,
        });
    }

    // 5. Counter-evidence.
    let of = |pred: &dyn Fn(&ScoringClaim) -> bool| -> Vec<ClaimId> {
        context.iter().filter(|c| pred(c)).map(|c| c.id).collect()
    };
    let disavowals = of(&|c| c.claim_type == ClaimType::Disavowal);
    if !disavowals.is_empty() {
        let year = o.disavowal_year.or_else(|| {
            context
                .iter()
                .filter(|c| c.claim_type == ClaimType::Disavowal)
                .find_map(|c| rule_date(c))
                .map(|d| d.date.year())
        });
        let text = match year {
            Some(y) => fill(
                &t.counter.disavowal_dated,
                &[
                    ("year", y.to_string().as_str()),
                    ("cites", cites(&disavowals).as_str()),
                ],
            ),
            None => fill(
                &t.counter.disavowal,
                &[("cites", cites(&disavowals).as_str())],
            ),
        };
        out.push(Sentence {
            block: Block::Counter,
            text: t.for_kind(&text, input.entity_kind),
            claim_ids: disavowals,
            decisive: true,
        });
    }
    let denials = of(&|c| c.claim_type == ClaimType::Denial);
    if !denials.is_empty() {
        let text = fill(&t.counter.denial, &[("cites", cites(&denials).as_str())]);
        out.push(Sentence {
            block: Block::Counter,
            text: t.for_kind(&text, input.entity_kind),
            claim_ids: denials,
            decisive: true,
        });
    }
    let refuting: Vec<&ScoringClaim> = context
        .iter()
        .copied()
        .filter(|c| is_refuting_statement(c))
        .collect();
    if !refuting.is_empty() {
        let ids: Vec<ClaimId> = refuting.iter().map(|c| c.id).collect();
        let text = fill(
            &t.counter.refuting_statement,
            &[
                ("when", when(&refuting).as_str()),
                ("cites", cites(&ids).as_str()),
            ],
        );
        out.push(Sentence {
            block: Block::Counter,
            text,
            claim_ids: ids,
            decisive: true,
        });
    }

    // 6. Time.
    if input.temporal.dormant {
        if let Some(latest) = input.temporal.latest_support {
            let departed = if input.temporal.members_departed {
                wording.fixed("dormancy_departed")
            } else {
                ""
            };
            let text = fill(
                wording.fixed("dormancy_note"),
                &[
                    ("year", latest.date.date.year().to_string().as_str()),
                    ("departed", departed),
                ],
            );
            out.push(Sentence {
                block: Block::Time,
                text: t.for_kind(&text, input.entity_kind),
                claim_ids: Vec::new(),
                decisive: true,
            });
        }
    }
    Ok(out)
}

/// Joins sentences into the stored summary.
#[must_use]
pub fn render(sentences: &[Sentence]) -> String {
    sentences
        .iter()
        .map(|s| s.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn visible_len(sentences: &[Sentence]) -> usize {
    strip_markers(&render(sentences)).chars().count()
}

/// Drops sentences that cite no decisive claim (last first) until the
/// summary fits the unit and length limits.
fn trim(mut sentences: Vec<Sentence>, t: &Templates) -> Vec<Sentence> {
    while sentences.len() > t.max_sentences || visible_len(&sentences) > t.max_chars {
        let victim = sentences
            .iter()
            .rposition(|s| !s.decisive && s.block == Block::Accusation)
            .or_else(|| {
                sentences
                    .iter()
                    .rposition(|s| !s.decisive && s.block == Block::Direct)
            });
        match victim {
            Some(i) => {
                sentences.remove(i);
            }
            None => break,
        }
    }
    sentences
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

/// Validator V2–V5 and V7–V10. Returns the findings (empty = valid).
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn validate(
    sentences: &[Sentence],
    input: &SummaryInput<'_>,
    t: &Templates,
    wording: &Wording,
) -> Vec<String> {
    let o = input.outcome;
    let tier = o.tier;
    let mut problems: Vec<String> = Vec::new();
    let text = render(sentences);
    let cited: BTreeSet<String> = o.cited.iter().map(|(id, _)| id.to_string()).collect();
    let found = markers(&text);

    // V2.
    for m in &found {
        if !cited.contains(m) {
            problems.push(format!("V2: marker {m} is not a cited claim"));
        }
    }
    // V3.
    for s in sentences {
        if !matches!(s.block, Block::Opening | Block::Association | Block::Time)
            && markers(&s.text).is_empty()
        {
            problems.push("V3: evidence sentence without a marker".to_owned());
        }
    }

    // Names and quotes are data, not wording: take them out before the
    // phrase checks.
    let mut names: Vec<String> = vec![input.entity_name.to_owned()];
    names.extend(
        input
            .claims
            .iter()
            .filter_map(|c| c.related_entity_name.clone()),
    );
    names.extend(input.claims.iter().map(|c| c.domain.clone()));
    names.extend(input.assoc.contributions.iter().map(|c| c.name.clone()));
    names.sort_by_key(|n| std::cmp::Reverse(n.len()));
    let mut wording_only = strip_quotes(&strip_markers(&text));
    for n in names.iter().filter(|n| !n.trim().is_empty()) {
        wording_only = wording_only.replace(n.as_str(), "");
    }

    // V4.
    if let Some(p) = first_forbidden(&wording_only, &wording.forbidden_for(tier)) {
        problems.push(format!("V4: forbidden phrase \"{p}\""));
    }
    for s in sentences.iter().filter(|s| s.block == Block::Time) {
        let dormancy: Vec<&str> = wording
            .forbidden_dormancy
            .patterns
            .iter()
            .map(String::as_str)
            .collect();
        if let Some(p) = first_forbidden(&s.text, &dormancy) {
            problems.push(format!("V4: dormancy note contains \"{p}\""));
        }
    }
    // V5.
    for s in sentences.iter().filter(|s| s.block == Block::Accusation) {
        let lower = s.text.to_lowercase();
        if !t
            .attribution_phrases
            .iter()
            .any(|p| lower.contains(&p.to_lowercase()))
        {
            problems.push("V5: accusation sentence without attribution".to_owned());
        }
    }
    // V7.
    let mut allowed: BTreeSet<String> = BTreeSet::new();
    for c in input
        .claims
        .iter()
        .filter(|c| cited.contains(&c.id.to_string()))
    {
        for y in [
            c.event.map(|d| d.date.year()),
            c.effective.map(|d| d.date.year()),
            c.doc_published_at.map(time::OffsetDateTime::year),
        ]
        .into_iter()
        .flatten()
        {
            allowed.insert(y.to_string());
        }
    }
    for y in [
        input.temporal.latest_support.map(|d| d.date.date.year()),
        input.temporal.earliest_support.map(|d| d.date.date.year()),
        input.temporal.latest_refute.map(|d| d.date.date.year()),
        o.disavowal_year,
    ]
    .into_iter()
    .flatten()
    {
        allowed.insert(y.to_string());
    }
    allowed.insert(input.assoc.n_flagged_1hop.to_string());
    for token in wording_only.split(|c: char| !c.is_alphanumeric()) {
        if !token.is_empty()
            && token.chars().all(|c| c.is_ascii_digit())
            && !allowed.contains(token)
        {
            problems.push(format!("V7: number {token} is not in the cited evidence"));
        }
    }
    // V8.
    for id in o.cited_with(ClaimRole::Context) {
        if !found.contains(&id.to_string()) {
            problems.push(format!(
                "V8: counter-evidence {id} is cited but not mentioned"
            ));
        }
    }
    if tier == Tier::T1
        && !o
            .disavowal_claim
            .is_some_and(|d| found.contains(&d.to_string()))
    {
        problems.push("V8: tier 1 summary does not cite the disavowal".to_owned());
    }
    // V9.
    let visible = strip_markers(&text);
    if visible.chars().count() > t.max_chars {
        problems.push(format!(
            "V9: {} characters, limit {}",
            visible.chars().count(),
            t.max_chars
        ));
    }
    if sentences.len() > t.max_sentences {
        problems.push(format!(
            "V9: {} units, limit {}",
            sentences.len(),
            t.max_sentences
        ));
    }
    let lower = visible.to_lowercase();
    if lower.contains("http")
        || lower.contains("www.")
        || visible
            .chars()
            .any(|c| matches!(c, '<' | '>' | '{' | '}' | '*' | '`'))
    {
        problems.push("V9: markup, URL or unfilled placeholder".to_owned());
    }
    // V10.
    for other in Tier::ALL {
        if other == tier {
            continue;
        }
        if let Ok(tw) = wording.for_tier(other) {
            if contains_phrase(&wording_only, &tw.label) {
                problems.push(format!("V10: contains the label of {other}"));
            }
        }
    }
    problems
}

/// A composed summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Composed {
    /// The summary, or `None` when the validator rejected it.
    pub summary: Option<String>,
    /// Validator findings.
    pub problems: Vec<String>,
}

/// Builds, trims and validates the summary. Counts `bb_summary_total`.
#[must_use]
pub fn compose(input: &SummaryInput<'_>, t: &Templates, wording: &Wording) -> Composed {
    let composed = match build(input, t, wording) {
        Ok(sentences) => {
            let sentences = trim(sentences, t);
            let problems = validate(&sentences, input, t, wording);
            if problems.is_empty() {
                Composed {
                    summary: Some(render(&sentences)),
                    problems,
                }
            } else {
                Composed {
                    summary: None,
                    problems,
                }
            }
        }
        Err(e) => Composed {
            summary: None,
            problems: vec![format!("build: {e}")],
        },
    };
    let outcome = if composed.summary.is_some() {
        "ok"
    } else {
        "validator_failed"
    };
    metrics::counter!("bb_summary_total", "outcome" => outcome).increment(1);
    composed
}

/// `rule_trace.public_basis`: the public form of the rule trace, served as
/// the band page's `basis` (`[{rule, text, claim_ids}]`).
#[must_use]
pub fn public_basis(input: &SummaryInput<'_>, t: &Templates) -> Value {
    let o = input.outcome;
    let strings = |ids: Vec<ClaimId>| ids.iter().map(ToString::to_string).collect::<Vec<_>>();
    let mut out: Vec<Value> = Vec::new();
    for key in o.basis_keys() {
        let Some(text) = t.basis.get(key) else {
            continue;
        };
        let claim_ids: Vec<ClaimId> = match key {
            "t2_association" | "t0_no_evidence" | "t0_leads_only" => Vec::new(),
            "denial_noted" => input
                .claims
                .iter()
                .filter(|c| {
                    c.claim_type == ClaimType::Denial
                        && o.cited.contains(&(c.id, ClaimRole::Context))
                })
                .map(|c| c.id)
                .collect(),
            "t1_disavowal" => {
                let mut ids = o.cited_with(ClaimRole::Decisive);
                ids.extend(o.disavowal_claim);
                ids
            }
            _ => o.cited_with(ClaimRole::Decisive),
        };
        out.push(json!({"rule": key, "text": t.for_kind(text, input.entity_kind), "claim_ids": strings(claim_ids)}));
    }
    Value::Array(out)
}

#[cfg(test)]
mod tests {
    use bb_core::enums::{ClaimType as T, ReputationTier as R};
    use time::macros::date;

    use super::*;
    use crate::features::testkit::{claim, in_year};
    use crate::features::ScoreContext;
    use crate::graph::testkit::link;
    use crate::graph::{compute as graph_compute, GraphInput};
    use crate::rules::{evaluate, Ruleset};
    use crate::temporal::{compute as temporal_compute, TemporalInput};

    const AS_OF: time::Date = date!(2026 - 12 - 01);

    fn compose_for(claims: &[ScoringClaim], assoc: &Association) -> (Composed, RuleOutcome, Value) {
        let rs = Ruleset::builtin().unwrap();
        let t = Templates::builtin().unwrap();
        let w = Wording::builtin().unwrap();
        let mut ctx = ScoreContext::empty(AS_OF);
        ctx.n_connectors_checked = 5;
        let outcome = evaluate(claims, assoc, &ctx, None, &rs);
        let decisive = outcome.cited_with(ClaimRole::Decisive);
        let temporal = temporal_compute(&TemporalInput {
            claims,
            decisive: &decisive,
            tier: outcome.tier,
            disavowal: outcome.disavowal,
            direct_evidence: !outcome.assoc_only,
            members: &[],
            docs_last_24m: 5,
            releases_last_24m: 1,
            as_of: AS_OF,
            dormancy_years: 8,
        });
        let input = SummaryInput {
            entity_name: "Example Band",
            entity_kind: EntityKind::Band,
            claims,
            outcome: &outcome,
            assoc,
            temporal: &temporal,
        };
        let composed = compose(&input, &t, &w);
        let basis = public_basis(&input, &t);
        (composed, outcome, basis)
    }

    #[test]
    fn builtin_templates_pass_the_wording_contract() {
        let t = Templates::builtin().unwrap();
        t.check(&Wording::builtin().unwrap()).unwrap();
        assert_eq!(t.template_version, 1);
    }

    #[test]
    fn phrase_matching() {
        assert!(contains_phrase("The band is clean.", "clean"));
        assert!(contains_phrase("It was cleared", "cleared"));
        assert!(contains_phrase("Probably so", "probably"));
        assert!(!contains_phrase("statements supporting views", "supports"));
        assert!(!contains_phrase("unsafe", "safe"));
        assert!(contains_phrase("it endorsed this", "endorse"));
    }

    #[test]
    fn marker_helpers() {
        let s = "A fact [c:abc] [c:def]. Next.";
        assert_eq!(markers(s), vec!["abc", "def"]);
        assert_eq!(strip_markers(s), "A fact. Next.");
    }

    #[test]
    fn t0_summary_uses_the_contract_lead_and_never_says_clean() {
        let (c, o, basis) = compose_for(&[], &Association::default());
        assert_eq!(o.tier, Tier::T0);
        let s = c.summary.expect("valid");
        assert!(s.starts_with("No evidence of ties was found"));
        assert!(!s.to_lowercase().contains("clean"));
        assert_eq!(basis[0]["rule"], "t0_no_evidence");
    }

    #[test]
    fn t3_summary_cites_and_dates() {
        let claims = [in_year(
            claim(1, T::Conviction, "news.example", R::Journalism),
            2019,
        )];
        let (c, o, basis) = compose_for(&claims, &Association::default());
        assert_eq!(o.tier, Tier::T3);
        let s = c.summary.expect("valid");
        assert!(s.contains(&format!("[c:{}]", claims[0].id)), "{s}");
        assert!(s.contains("in 2019"));
        assert!(s.starts_with("Sources document the following ties."));
        assert_eq!(basis[0]["rule"], "t3_member_conviction");
        assert_eq!(basis[0]["claim_ids"][0], claims[0].id.to_string());
    }

    #[test]
    fn dormant_note_and_t1() {
        let old = [in_year(
            claim(1, T::Conviction, "news.example", R::Journalism),
            2004,
        )];
        let (c, _, _) = compose_for(&old, &Association::default());
        let s = c.summary.expect("valid");
        assert!(
            s.contains("The most recent evidence dates from 2004."),
            "{s}"
        );
        assert!(s.ends_with("This does not change the rating."));

        let t1 = [
            in_year(claim(1, T::Conviction, "news.example", R::Journalism), 2004),
            in_year(claim(2, T::Disavowal, "other.example", R::Journalism), 2012),
        ];
        let (c, o, basis) = compose_for(&t1, &Association::default());
        assert_eq!(o.tier, Tier::T1);
        let s = c.summary.expect("valid");
        assert!(s.contains("disavowed them in 2012"), "{s}");
        assert!(s.contains(&format!("[c:{}]", t1[1].id)));
        assert_eq!(basis[0]["rule"], "t1_disavowal");
    }

    #[test]
    fn association_only_summary_has_no_markers() {
        let assoc = graph_compute(
            &GraphInput {
                direct: vec![link(2, "split_with", 4, Some(date!(2026 - 01 - 01)))],
                ..Default::default()
            },
            &Ruleset::builtin().unwrap().graph,
            AS_OF,
            1.0,
        );
        let (c, o, basis) = compose_for(&[], &assoc);
        assert_eq!(o.tier, Tier::T2);
        let s = c.summary.expect("valid");
        assert!(markers(&s).is_empty());
        assert!(s.contains("Neighbour 2"));
        assert!(s.contains("not direct involvement"));
        assert_eq!(basis[0]["rule"], "t2_association");
    }

    #[test]
    fn accusations_are_attributed() {
        let claims = [
            claim(1, T::AccusationOnly, "a.example", R::Journalism),
            claim(2, T::AccusationOnly, "b.example", R::Journalism),
            claim(3, T::Denial, "c.example", R::Journalism),
        ];
        let (c, o, _) = compose_for(&claims, &Association::default());
        assert_eq!(o.tier, Tier::T2);
        let s = c.summary.expect("valid");
        assert!(s.contains("a.example has described the band as"), "{s}");
        assert!(s.contains("has denied the accusations"));
    }

    #[test]
    fn forbidden_wording_fails_validation() {
        let rs = Ruleset::builtin().unwrap();
        let t = Templates::builtin().unwrap();
        let w = Wording::builtin().unwrap();
        let outcome = evaluate(
            &[],
            &Association::default(),
            &ScoreContext::empty(AS_OF),
            None,
            &rs,
        );
        let temporal = temporal_compute(&TemporalInput {
            claims: &[],
            decisive: &[],
            tier: outcome.tier,
            disavowal: outcome.disavowal,
            direct_evidence: false,
            members: &[],
            docs_last_24m: 0,
            releases_last_24m: 0,
            as_of: AS_OF,
            dormancy_years: 8,
        });
        let assoc = Association::default();
        let input = SummaryInput {
            entity_name: "Example Band",
            entity_kind: EntityKind::Band,
            claims: &[],
            outcome: &outcome,
            assoc: &assoc,
            temporal: &temporal,
        };
        let bad = vec![Sentence {
            block: Block::Opening,
            text: "The band is clean and verified in 1999.".to_owned(),
            claim_ids: Vec::new(),
            decisive: true,
        }];
        let problems = validate(&bad, &input, &t, &w);
        assert!(problems.iter().any(|p| p.starts_with("V4")));
        assert!(problems.iter().any(|p| p.starts_with("V7")));
    }
}
