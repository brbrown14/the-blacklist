//! Mention tagging and lexicon hit counting
//! (`docs/03-processing-rag-prep/mention-tagging.md`).
//!
//! An Aho-Corasick automaton over `entity_alias.alias_norm` runs on the
//! matching form of each chunk; byte offsets are mapped back to the chunk
//! text. Tagging is two-pass per document: [`collect`] finds every match,
//! [`score`] decides the ambiguous ones with what was found anywhere in the
//! document (rules R0–R6).

use std::collections::{HashMap, HashSet};

use aho_corasick::{AhoCorasick, Input, MatchKind};
use bb_core::text::match_form_with_offsets;
use bb_core::{Error, Result};
use bb_db::repo::chunk::GazetteerRow;
use bb_db::repo::lexicon::ActiveTerm;
use uuid::Uuid;

use crate::chunk::ChunkLink;
use crate::data;
use crate::links::{self, LinkKey};

/// Confidence of a link mention.
pub const CONF_LINK: f32 = 1.0;
/// Confidence under rules R1 and R2.
pub const CONF_ANCHORED: f32 = 0.95;
/// Confidence of an unambiguous alias, and of R3 with two neighbours.
pub const CONF_UNAMBIGUOUS: f32 = 0.90;
/// Confidence of R3 with one neighbour.
pub const CONF_ONE_NEIGHBOUR: f32 = 0.80;
/// Confidence of an unambiguous transliteration alias.
pub const CONF_TRANSLIT: f32 = 0.70;
/// A transliteration on a page about an unrelated entity.
pub const CONF_TRANSLIT_UNRELATED: f32 = 0.60;
/// Confidence under R4 (music cue).
pub const CONF_CUE: f32 = 0.50;
/// Mentions of one entity stored per chunk.
pub const MAX_MENTIONS_PER_ENTITY_PER_CHUNK: usize = 20;
/// Tokens on each side searched for a music cue.
const CUE_WINDOW_TOKENS: usize = 8;
/// Release titles shorter than this never count as neighbours.
const MIN_RELEASE_TITLE_CHARS: usize = 5;

// ---------------------------------------------------------------------------
// Automata
// ---------------------------------------------------------------------------

/// What a gazetteer pattern stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatternEntry {
    /// Entity the alias belongs to.
    pub entity_id: Uuid,
    /// `entity_alias.id`.
    pub alias_id: Uuid,
    /// Needs context to be accepted.
    pub ambiguous: bool,
    /// Alias of kind `transliteration`.
    pub translit: bool,
}

/// An automaton over alias matching forms.
pub struct Automaton {
    ac: AhoCorasick,
    patterns: Vec<String>,
    entries: Vec<Vec<PatternEntry>>,
}

impl std::fmt::Debug for Automaton {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Automaton")
            .field("patterns", &self.patterns.len())
            .finish()
    }
}

fn build_ac(patterns: &[String]) -> Result<AhoCorasick> {
    // Standard semantics: the overlapping search needs it; boundary checks
    // and leftmost-longest selection are done on its output.
    AhoCorasick::builder()
        .match_kind(MatchKind::Standard)
        .build(patterns)
        .map_err(|e| Error::internal(format!("alias automaton: {e}")))
}

/// Whether an alias matching form goes into the gazetteer at all: at least
/// three characters (two when not ASCII), at most 80, and not only digits
/// and punctuation.
#[must_use]
pub fn include_alias(norm: &str) -> bool {
    let chars = norm.chars().count();
    let min = if norm.is_ascii() { 3 } else { 2 };
    chars >= min && chars <= 80 && norm.chars().any(char::is_alphabetic)
}

impl Automaton {
    /// Builds an automaton from gazetteer rows; `ambiguous` holds the alias
    /// IDs that need context.
    pub fn build(rows: &[GazetteerRow], ambiguous: &HashSet<Uuid>) -> Result<Self> {
        let mut index: HashMap<&str, usize> = HashMap::new();
        let mut patterns: Vec<String> = Vec::new();
        let mut entries: Vec<Vec<PatternEntry>> = Vec::new();
        for r in rows {
            if !include_alias(&r.alias_norm) {
                continue;
            }
            let entry = PatternEntry {
                entity_id: r.entity_id,
                alias_id: r.id,
                ambiguous: ambiguous.contains(&r.id),
                translit: r.kind == "transliteration",
            };
            if let Some(i) = index.get(r.alias_norm.as_str()) {
                entries[*i].push(entry);
            } else {
                index.insert(r.alias_norm.as_str(), patterns.len());
                patterns.push(r.alias_norm.clone());
                entries.push(vec![entry]);
            }
        }
        let ac = build_ac(&patterns)?;
        Ok(Self {
            ac,
            patterns,
            entries,
        })
    }

    /// Number of distinct patterns.
    #[must_use]
    pub fn len(&self) -> usize {
        self.patterns.len()
    }

    /// Whether the automaton has no pattern.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// Entities that own an alias with exactly this matching form.
    #[must_use]
    pub fn owners(&self, norm: &str) -> Vec<Uuid> {
        find_spans(&self.ac, norm, &|_| false)
            .into_iter()
            .filter(|(s, e, _)| *s == 0 && *e == norm.len())
            .flat_map(|(_, _, p)| self.entries[p].iter().map(|x| x.entity_id))
            .collect()
    }

    /// Heap bytes of the automaton.
    #[must_use]
    pub fn memory_usage(&self) -> usize {
        self.ac.memory_usage()
    }
}

fn boundary_before(hay: &str, at: usize) -> bool {
    hay[..at]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_alphanumeric())
}

fn boundary_after(hay: &str, at: usize) -> bool {
    hay[at..]
        .chars()
        .next()
        .is_none_or(|c| !c.is_alphanumeric())
}

/// Every occurrence of a pattern that starts and ends at a word boundary
/// (`prefix(pattern)` lifts the end check), as `(start, end, pattern)`.
fn find_spans(
    ac: &AhoCorasick,
    hay: &str,
    prefix: &dyn Fn(usize) -> bool,
) -> Vec<(usize, usize, usize)> {
    let mut out: Vec<(usize, usize, usize)> = Vec::new();
    let Ok(iter) = ac.try_find_overlapping_iter(Input::new(hay)) else {
        return out;
    };
    for m in iter {
        let (s, e, p) = (m.start(), m.end(), m.pattern().as_usize());
        if s >= e || !boundary_before(hay, s) {
            continue;
        }
        if !prefix(p) && !boundary_after(hay, e) {
            continue;
        }
        out.push((s, e, p));
    }
    out
}

/// Leftmost-longest selection of non-overlapping spans.
fn select_longest<T>(mut spans: Vec<(usize, usize, T)>) -> Vec<(usize, usize, T)> {
    spans.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    let mut out: Vec<(usize, usize, T)> = Vec::new();
    let mut last_end = 0usize;
    for s in spans {
        if s.0 >= last_end {
            last_end = s.1;
            out.push(s);
        }
    }
    out
}

/// The alias gazetteer: a full automaton and a small delta of aliases added
/// since it was built.
#[derive(Debug)]
pub struct Gazetteer {
    /// Built from every alias at build time.
    pub full: std::sync::Arc<Automaton>,
    /// Aliases added since.
    pub delta: Option<std::sync::Arc<Automaton>>,
    /// The rows `delta` was built from (a refresh rebuilds it with more).
    pub delta_rows: Vec<GazetteerRow>,
    /// Highest alias ID in `full` and `delta`.
    pub max_alias_id: Uuid,
    /// Value of the shared generation counter at build time.
    pub generation: i64,
    /// When `full` was built.
    pub built: std::time::Instant,
    /// When new aliases were last looked for.
    pub delta_checked: std::time::Instant,
}

impl Gazetteer {
    /// Patterns in both automata.
    #[must_use]
    pub fn len(&self) -> usize {
        self.full.len() + self.delta.as_ref().map_or(0, |d| d.len())
    }

    /// Whether there is no pattern at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Matches in a matching-form text: `(start, end, pattern text, entries)`,
    /// non-overlapping, leftmost-longest.
    fn matches<'a>(&'a self, hay: &str) -> Vec<(usize, usize, (&'a str, Vec<PatternEntry>))> {
        let mut grouped: HashMap<(usize, usize), (&'a str, Vec<PatternEntry>)> = HashMap::new();
        for auto in std::iter::once(self.full.as_ref())
            .chain(self.delta.iter().map(std::convert::AsRef::as_ref))
        {
            for (s, e, p) in find_spans(&auto.ac, hay, &|_| false) {
                let slot = grouped
                    .entry((s, e))
                    .or_insert_with(|| (auto.patterns[p].as_str(), Vec::new()));
                for entry in &auto.entries[p] {
                    if !slot.1.iter().any(|x| x.alias_id == entry.alias_id) {
                        slot.1.push(*entry);
                    }
                }
            }
        }
        select_longest(grouped.into_iter().map(|((s, e), v)| (s, e, v)).collect())
    }
}

/// Which aliases need context (the ambiguity rules, evaluated on a full
/// build): the matching form is shared by two or more entities; or it is a
/// single dictionary word; or it is a single token of at most three
/// characters; or it is an abbreviation of at most four characters.
#[must_use]
pub fn compute_ambiguity(rows: &[GazetteerRow], common: &HashSet<String>) -> HashSet<Uuid> {
    let mut owners: HashMap<&str, (Uuid, bool)> = HashMap::new();
    for r in rows {
        match owners.get_mut(r.alias_norm.as_str()) {
            Some((first, shared)) => {
                if *first != r.entity_id {
                    *shared = true;
                }
            }
            None => {
                owners.insert(r.alias_norm.as_str(), (r.entity_id, false));
            }
        }
    }
    let mut out: HashSet<Uuid> = HashSet::new();
    for r in rows {
        let norm = r.alias_norm.as_str();
        let single = !norm.contains(char::is_whitespace);
        let chars = norm.chars().count();
        let shared = owners.get(norm).is_some_and(|(_, s)| *s);
        if shared
            || (single && common.contains(norm))
            || (single && chars <= 3)
            || (r.kind == "abbreviation" && chars <= 4)
        {
            out.insert(r.id);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Lexicon
// ---------------------------------------------------------------------------

/// Automaton over the active lexicon terms.
pub struct LexiconMatcher {
    ac: AhoCorasick,
    /// `(ambiguous, is_prefix)` per pattern.
    flags: Vec<(bool, bool)>,
    norms: HashSet<String>,
    /// `lexicon_version` this was built from.
    pub version: i32,
}

impl std::fmt::Debug for LexiconMatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LexiconMatcher")
            .field("terms", &self.flags.len())
            .field("version", &self.version)
            .finish()
    }
}

impl LexiconMatcher {
    /// Builds the matcher. A term present in several languages is one
    /// pattern; it is ambiguous only if every row says so.
    pub fn build(terms: &[ActiveTerm], version: i32) -> Result<Self> {
        let mut index: HashMap<&str, usize> = HashMap::new();
        let mut patterns: Vec<String> = Vec::new();
        let mut flags: Vec<(bool, bool)> = Vec::new();
        for t in terms {
            if t.term_norm.is_empty() {
                continue;
            }
            if let Some(i) = index.get(t.term_norm.as_str()) {
                flags[*i].0 = flags[*i].0 && t.ambiguous;
                flags[*i].1 = flags[*i].1 || t.is_prefix;
            } else {
                index.insert(t.term_norm.as_str(), patterns.len());
                patterns.push(t.term_norm.clone());
                flags.push((t.ambiguous, t.is_prefix));
            }
        }
        let ac = build_ac(&patterns)?;
        Ok(Self {
            ac,
            flags,
            norms: patterns.into_iter().collect(),
            version,
        })
    }

    /// Whether a matching form is a lexicon term (rule R6).
    #[must_use]
    pub fn is_term(&self, norm: &str) -> bool {
        self.norms.contains(norm)
    }

    /// `(non-ambiguous, ambiguous)` hits in a matching-form text.
    #[must_use]
    pub fn count(&self, form: &str) -> (u32, u32) {
        if self.flags.is_empty() {
            return (0, 0);
        }
        let spans = find_spans(&self.ac, form, &|p| self.flags.get(p).is_some_and(|f| f.1));
        let mut plain = 0u32;
        let mut ambiguous = 0u32;
        for (_, _, p) in select_longest(spans) {
            if self.flags.get(p).is_some_and(|f| f.0) {
                ambiguous += 1;
            } else {
                plain += 1;
            }
        }
        (plain, ambiguous)
    }
}

/// `chunk.lexicon_hits` for the chunks of one document: non-ambiguous hits,
/// plus ambiguous hits only if the document has a non-ambiguous hit.
#[must_use]
pub fn doc_lexicon_hits(counts: &[(u32, u32)]) -> Vec<i16> {
    let any_plain = counts.iter().any(|c| c.0 > 0);
    counts
        .iter()
        .map(|(plain, ambiguous)| {
            let n = if any_plain { plain + ambiguous } else { *plain };
            i16::try_from(n).unwrap_or(i16::MAX)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Pass 1
// ---------------------------------------------------------------------------

/// An alias match found in pass 1.
#[derive(Debug, Clone, PartialEq)]
pub struct RawMatch {
    /// Index of the chunk.
    pub chunk: usize,
    /// Start byte in the chunk text.
    pub start: usize,
    /// End byte in the chunk text.
    pub end: usize,
    /// Matching form of the alias.
    pub norm: String,
    /// Candidates.
    pub entries: Vec<PatternEntry>,
    /// R0: the text at the match is capitalised, quoted, linked, at a
    /// sentence start, or in an uncased script.
    pub case_ok: bool,
    /// R4: a music cue word within eight tokens.
    pub cue_near: bool,
}

impl RawMatch {
    /// One candidate and no ambiguity flag.
    #[must_use]
    pub fn is_unambiguous(&self) -> bool {
        self.entries.len() == 1 && !self.entries[0].ambiguous
    }
}

/// A hyperlink to a known source, found in pass 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkHit {
    /// Index of the chunk.
    pub chunk: usize,
    /// Start byte of the link text.
    pub start: usize,
    /// End byte of the link text.
    pub end: usize,
    /// What the link points at.
    pub key: LinkKey,
}

/// Everything pass 1 found in a document.
#[derive(Debug, Clone, Default)]
pub struct RawDoc {
    /// Alias matches.
    pub matches: Vec<RawMatch>,
    /// Links to known sources.
    pub link_hits: Vec<LinkHit>,
    /// Matching form of each chunk (release titles are looked up in it).
    pub forms: Vec<String>,
}

fn case_ok(text: &str, start: usize, links: &[ChunkLink]) -> bool {
    let Some(first) = text[start..].chars().next() else {
        return true;
    };
    if !first.is_lowercase() {
        return true;
    }
    if links.iter().any(|l| l.start <= start && start < l.end) {
        return true;
    }
    match text[..start].trim_end().chars().next_back() {
        // Sentence start: the veto does not apply.
        None | Some('.' | '!' | '?' | '…' | ':') => true,
        Some(prev) => {
            let direct = text[..start].chars().next_back();
            matches!(direct, Some('"' | '“' | '„' | '«' | '‘' | '\'' | '»'))
                && !prev.is_alphanumeric()
        }
    }
}

fn cue_near(form: &str, start: usize, end: usize) -> bool {
    let cues = data::music_cues();
    let is_cue = |w: &str| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '-');
        !w.is_empty() && cues.contains(w)
    };
    form[..start]
        .split_whitespace()
        .rev()
        .take(CUE_WINDOW_TOKENS)
        .any(is_cue)
        || form[end..]
            .split_whitespace()
            .take(CUE_WINDOW_TOKENS)
            .any(is_cue)
}

/// Pass 1: all alias matches and links to known sources in the chunks of a
/// document. `chunks` are `(text, links)`; `doc_url` resolves relative links.
#[must_use]
pub fn collect(gaz: &Gazetteer, chunks: &[(&str, &[ChunkLink])], doc_url: &str) -> RawDoc {
    let mut doc = RawDoc::default();
    for (ci, (text, chunk_links)) in chunks.iter().enumerate() {
        let form = match_form_with_offsets(text);
        for (s, e, (norm, entries)) in gaz.matches(&form.text) {
            let Some((start, end)) = form.source_range(s, e) else {
                continue;
            };
            if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
                continue;
            }
            let ambiguous = entries.len() > 1 || entries.iter().any(|x| x.ambiguous);
            doc.matches.push(RawMatch {
                chunk: ci,
                start,
                end,
                norm: norm.to_owned(),
                entries,
                case_ok: case_ok(text, start, chunk_links),
                cue_near: ambiguous && cue_near(&form.text, s, e),
            });
        }
        for l in *chunk_links {
            if let Some(key) = links::classify(&l.href, Some(doc_url)) {
                doc.link_hits.push(LinkHit {
                    chunk: ci,
                    start: l.start,
                    end: l.end,
                    key,
                });
            }
        }
        doc.forms.push(form.text);
    }
    doc
}

// ---------------------------------------------------------------------------
// Pass 2
// ---------------------------------------------------------------------------

/// What pass 2 knows about the document and the graph.
#[derive(Debug, Clone, Default)]
pub struct DocContext {
    /// Entities the document is `about` (survivors).
    pub about: HashSet<Uuid>,
    /// Entity behind each link key.
    pub link_entities: HashMap<LinkKey, Uuid>,
    /// Entity ID to its active survivor. Entities missing here are dropped.
    pub resolved: HashMap<Uuid, Uuid>,
    /// Alias rows that still exist.
    pub live_aliases: HashSet<Uuid>,
    /// `(candidate, anchor)` pairs that share an edge.
    pub neighbours: HashSet<(Uuid, Uuid)>,
    /// `(band, release title matching form)`.
    pub release_titles: Vec<(Uuid, String)>,
    /// Source reputation is `reference` or `primary`, or the domain is on
    /// the music-press list.
    pub music_source: bool,
    /// `pipeline.mention.min_store_confidence`.
    pub min_store_confidence: f32,
}

/// A mention to store.
#[derive(Debug, Clone, PartialEq)]
pub struct Mention {
    /// Index of the chunk.
    pub chunk: usize,
    /// Entity (active survivor).
    pub entity_id: Uuid,
    /// Alias row; `None` for link mentions.
    pub alias_id: Option<Uuid>,
    /// Start byte in the chunk text.
    pub start: usize,
    /// End byte in the chunk text.
    pub end: usize,
    /// Confidence.
    pub confidence: f32,
}

/// Entities whose presence in the document is certain: link targets and
/// unambiguous alias matches (survivors).
#[must_use]
pub fn anchors(raw: &RawDoc, ctx: &DocContext) -> HashSet<Uuid> {
    let mut out: HashSet<Uuid> = HashSet::new();
    for l in &raw.link_hits {
        if let Some(e) = ctx
            .link_entities
            .get(&l.key)
            .and_then(|e| ctx.resolved.get(e))
        {
            out.insert(*e);
        }
    }
    for m in raw.matches.iter().filter(|m| m.is_unambiguous()) {
        if let Some(e) = ctx.resolved.get(&m.entries[0].entity_id) {
            out.insert(*e);
        }
    }
    out
}

/// Every entity ID that appears as a candidate or link target (unresolved).
#[must_use]
pub fn candidate_entities(raw: &RawDoc, link_entities: &HashMap<LinkKey, Uuid>) -> Vec<Uuid> {
    let mut set: HashSet<Uuid> = raw
        .matches
        .iter()
        .flat_map(|m| m.entries.iter().map(|e| e.entity_id))
        .collect();
    set.extend(
        raw.link_hits
            .iter()
            .filter_map(|l| link_entities.get(&l.key).copied()),
    );
    let mut v: Vec<Uuid> = set.into_iter().collect();
    v.sort_unstable();
    v
}

fn title_in_forms(forms: &[String], title: &str) -> bool {
    forms.iter().any(|f| {
        f.match_indices(title)
            .any(|(i, m)| boundary_before(f, i) && boundary_after(f, i + m.len()))
    })
}

/// Pass 2: applies the context rules and returns the mentions to store.
#[must_use]
pub fn score(raw: &RawDoc, ctx: &DocContext, lexicon: Option<&LexiconMatcher>) -> Vec<Mention> {
    let anchor_set = anchors(raw, ctx);

    // Release titles present in the text, per band.
    let mut title_hits: HashMap<Uuid, usize> = HashMap::new();
    let mut seen_titles: HashSet<(Uuid, &str)> = HashSet::new();
    for (band, title) in &ctx.release_titles {
        if title.chars().count() < MIN_RELEASE_TITLE_CHARS
            || !seen_titles.insert((*band, title.as_str()))
        {
            continue;
        }
        if title_in_forms(&raw.forms, title) {
            *title_hits.entry(*band).or_insert(0) += 1;
        }
    }
    let neighbour_count = |cand: Uuid| -> usize {
        let graph = anchor_set
            .iter()
            .filter(|a| **a != cand && ctx.neighbours.contains(&(cand, **a)))
            .count();
        graph + title_hits.get(&cand).copied().unwrap_or(0)
    };

    let mut out: Vec<Mention> = Vec::new();
    for l in &raw.link_hits {
        if let Some(e) = ctx
            .link_entities
            .get(&l.key)
            .and_then(|e| ctx.resolved.get(e))
        {
            out.push(Mention {
                chunk: l.chunk,
                entity_id: *e,
                alias_id: None,
                start: l.start,
                end: l.end,
                confidence: CONF_LINK,
            });
        }
    }

    for m in &raw.matches {
        // Candidates by survivor; aliases deleted since the build are skipped.
        let mut cands: Vec<(Uuid, PatternEntry)> = Vec::new();
        for e in &m.entries {
            if !ctx.live_aliases.contains(&e.alias_id) {
                continue;
            }
            let Some(survivor) = ctx.resolved.get(&e.entity_id) else {
                continue;
            };
            if !cands.iter().any(|(s, _)| s == survivor) {
                cands.push((*survivor, *e));
            }
        }
        if cands.is_empty() {
            continue;
        }

        if cands.len() == 1 && !cands[0].1.ambiguous {
            let (entity, entry) = cands[0];
            let mut confidence = if entry.translit {
                CONF_TRANSLIT
            } else {
                CONF_UNAMBIGUOUS
            };
            if entry.translit && !ctx.about.is_empty() && !ctx.about.contains(&entity) {
                let related = ctx.about.iter().any(|a| {
                    ctx.neighbours.contains(&(entity, *a)) || ctx.neighbours.contains(&(*a, entity))
                });
                if !related {
                    confidence = CONF_TRANSLIT_UNRELATED;
                }
            }
            out.push(Mention {
                chunk: m.chunk,
                entity_id: entity,
                alias_id: Some(entry.alias_id),
                start: m.start,
                end: m.end,
                confidence,
            });
            continue;
        }

        // R0: case veto.
        if !m.case_ok {
            continue;
        }
        // R6: number codes and lexicon terms are accepted by R1–R3 only.
        let homonym = m.norm.chars().all(|c| !c.is_alphabetic())
            || lexicon.is_some_and(|l| l.is_term(&m.norm));
        let mut passed: Vec<(f32, usize, Uuid, PatternEntry)> = Vec::new();
        for (entity, entry) in &cands {
            let n = neighbour_count(*entity);
            let confidence = if ctx.about.contains(entity) || anchor_set.contains(entity) {
                Some(CONF_ANCHORED)
            } else if n >= 2 {
                Some(CONF_UNAMBIGUOUS)
            } else if n == 1 {
                Some(CONF_ONE_NEIGHBOUR)
            } else if m.cue_near && ctx.music_source && !homonym {
                Some(CONF_CUE)
            } else {
                None
            };
            if let Some(c) = confidence {
                passed.push((c, n, *entity, *entry));
            }
        }
        // R5: highest confidence, then more neighbours; a tie writes nothing.
        passed.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
        let winner = match passed.as_slice() {
            [] => None,
            [only] => Some(*only),
            [first, second, ..] => {
                if first.0.total_cmp(&second.0).is_eq() && first.1 == second.1 {
                    None
                } else {
                    Some(*first)
                }
            }
        };
        if let Some((confidence, _, entity, entry)) = winner {
            out.push(Mention {
                chunk: m.chunk,
                entity_id: entity,
                alias_id: Some(entry.alias_id),
                start: m.start,
                end: m.end,
                confidence,
            });
        }
    }

    // One row per (chunk, entity, start): the most confident wins, keeping an alias ID when there is one.
    out.sort_by(|a, b| {
        (a.chunk, a.entity_id, a.start)
            .cmp(&(b.chunk, b.entity_id, b.start))
            .then(b.confidence.total_cmp(&a.confidence))
    });
    let mut deduped: Vec<Mention> = Vec::with_capacity(out.len());
    for m in out {
        match deduped.last_mut() {
            Some(last)
                if last.chunk == m.chunk
                    && last.entity_id == m.entity_id
                    && last.start == m.start =>
            {
                if last.alias_id.is_none() {
                    last.alias_id = m.alias_id;
                }
            }
            _ => deduped.push(m),
        }
    }
    // Threshold and the per-chunk cap (rows are sorted by chunk, entity, start).
    let mut result: Vec<Mention> = Vec::with_capacity(deduped.len());
    let mut run = 0usize;
    for m in deduped {
        if m.confidence < ctx.min_store_confidence {
            continue;
        }
        let same = result
            .last()
            .is_some_and(|p| p.chunk == m.chunk && p.entity_id == m.entity_id);
        run = if same { run + 1 } else { 1 };
        if run <= MAX_MENTIONS_PER_ENTITY_PER_CHUNK {
            result.push(m);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_LINKS: &[ChunkLink] = &[];

    fn row(alias: u128, entity: u128, norm: &str, kind: &str) -> GazetteerRow {
        GazetteerRow {
            id: Uuid::from_u128(alias),
            entity_id: Uuid::from_u128(entity),
            alias_norm: norm.to_owned(),
            ambiguous: false,
            kind: kind.to_owned(),
            entity_kind: "band".to_owned(),
        }
    }

    fn gazetteer(rows: &[GazetteerRow]) -> Gazetteer {
        let ambiguous = compute_ambiguity(rows, data::common_words());
        let full = Automaton::build(rows, &ambiguous).unwrap_or_else(|e| panic!("{e}"));
        let now = std::time::Instant::now();
        Gazetteer {
            full: std::sync::Arc::new(full),
            delta: None,
            delta_rows: Vec::new(),
            max_alias_id: Uuid::nil(),
            generation: 0,
            built: now,
            delta_checked: now,
        }
    }

    fn ctx(rows: &[GazetteerRow]) -> DocContext {
        DocContext {
            resolved: rows.iter().map(|r| (r.entity_id, r.entity_id)).collect(),
            live_aliases: rows.iter().map(|r| r.id).collect(),
            min_store_confidence: 0.5,
            ..DocContext::default()
        }
    }

    fn rows() -> Vec<GazetteerRow> {
        vec![
            row(1, 10, "darkthrone", "primary"),
            row(2, 20, "death", "primary"),
            row(3, 30, "nokturnal mortum", "primary"),
            row(4, 40, "temnozor", "transliteration"),
            row(5, 50, "band x", "primary"),
            row(6, 51, "band x", "primary"),
        ]
    }

    #[test]
    fn ambiguity_rules() {
        let r = rows();
        let amb = compute_ambiguity(&r, data::common_words());
        assert!(amb.contains(&Uuid::from_u128(2)), "dictionary word");
        assert!(
            amb.contains(&Uuid::from_u128(5)) && amb.contains(&Uuid::from_u128(6)),
            "collision"
        );
        assert!(!amb.contains(&Uuid::from_u128(1)));
        assert!(!amb.contains(&Uuid::from_u128(3)));
        assert!(!include_alias("88"));
        assert!(!include_alias("ab"));
        assert!(include_alias("abc"));
    }

    #[test]
    fn unambiguous_match_with_offsets() {
        let r = rows();
        let g = gazetteer(&r);
        let text =
            "Fenriz of Darkthrone said so. Nokturnal Mortum were there, darkthrones were not.";
        let raw = collect(&g, &[(text, NO_LINKS)], "https://example.org/a");
        let ms = score(&raw, &ctx(&r), None);
        assert_eq!(ms.len(), 2);
        assert_eq!(&text[ms[0].start..ms[0].end], "Darkthrone");
        assert!((ms[0].confidence - CONF_UNAMBIGUOUS).abs() < 1e-6);
        assert!(ms
            .iter()
            .any(|m| &text[m.start..m.end] == "Nokturnal Mortum"));
    }

    #[test]
    fn dictionary_word_needs_context() {
        let r = rows();
        let g = gazetteer(&r);
        let c = ctx(&r);
        // Lower case mid-sentence: never the band.
        let raw = collect(
            &g,
            &[("The death of the singer was sudden.", NO_LINKS)],
            "https://example.org/a",
        );
        assert!(score(&raw, &c, None).is_empty());
        // Capitalised but no context: dropped.
        let raw = collect(
            &g,
            &[("We spoke about Death and taxes.", NO_LINKS)],
            "https://example.org/a",
        );
        assert!(score(&raw, &c, None).is_empty());
        // R1: the page is about the band.
        let mut about = c.clone();
        about.about.insert(Uuid::from_u128(20));
        let ms = score(&raw, &about, None);
        assert_eq!(ms.len(), 1);
        assert!((ms[0].confidence - CONF_ANCHORED).abs() < 1e-6);
        // R3: one neighbour mentioned unambiguously.
        let raw = collect(
            &g,
            &[("Darkthrone toured with Death in 1993.", NO_LINKS)],
            "https://example.org/a",
        );
        let mut near = c.clone();
        near.neighbours
            .insert((Uuid::from_u128(20), Uuid::from_u128(10)));
        let ms = score(&raw, &near, None);
        let death = ms
            .iter()
            .find(|m| m.entity_id == Uuid::from_u128(20))
            .unwrap_or_else(|| panic!("no mention"));
        assert!((death.confidence - CONF_ONE_NEIGHBOUR).abs() < 1e-6);
        // R4: music cue on a music source.
        let raw = collect(
            &g,
            &[("The band Death released an album.", NO_LINKS)],
            "https://example.org/a",
        );
        let mut music = c.clone();
        music.music_source = true;
        let ms = score(&raw, &music, None);
        assert_eq!(ms.len(), 1);
        assert!((ms[0].confidence - CONF_CUE).abs() < 1e-6);
        assert!(score(&raw, &c, None).is_empty());
    }

    #[test]
    fn collisions_tie_break() {
        let r = rows();
        let g = gazetteer(&r);
        let c = ctx(&r);
        let raw = collect(
            &g,
            &[("Band X played with Darkthrone.", NO_LINKS)],
            "https://example.org/a",
        );
        // Nothing separates the two: no mention of either.
        assert!(score(&raw, &c, None)
            .iter()
            .all(|m| m.entity_id == Uuid::from_u128(10)));
        // A neighbour separates them.
        let mut near = c.clone();
        near.neighbours
            .insert((Uuid::from_u128(51), Uuid::from_u128(10)));
        let ms = score(&raw, &near, None);
        assert!(ms.iter().any(|m| m.entity_id == Uuid::from_u128(51)));
        assert!(!ms.iter().any(|m| m.entity_id == Uuid::from_u128(50)));
    }

    #[test]
    fn link_mentions_and_translit() {
        let r = rows();
        let g = gazetteer(&r);
        let mut c = ctx(&r);
        let text = "See Death and Temnozor.";
        let links = vec![ChunkLink {
            start: 4,
            end: 9,
            href: "https://www.metal-archives.com/bands/Death/141".to_owned(),
        }];
        let raw = collect(&g, &[(text, links.as_slice())], "https://example.org/a");
        c.link_entities.insert(
            LinkKey::External("ma".to_owned(), "141".to_owned()),
            Uuid::from_u128(20),
        );
        let ms = score(&raw, &c, None);
        let death = ms
            .iter()
            .find(|m| m.entity_id == Uuid::from_u128(20))
            .unwrap_or_else(|| panic!("no link mention"));
        assert!((death.confidence - CONF_LINK).abs() < 1e-6);
        assert_eq!(death.alias_id, Some(Uuid::from_u128(2)));
        let t = ms
            .iter()
            .find(|m| m.entity_id == Uuid::from_u128(40))
            .unwrap_or_else(|| panic!("no translit mention"));
        assert!((t.confidence - CONF_TRANSLIT).abs() < 1e-6);
        // On a page about an unrelated entity the transliteration is weaker.
        c.about.insert(Uuid::from_u128(30));
        let ms = score(&raw, &c, None);
        let t = ms
            .iter()
            .find(|m| m.entity_id == Uuid::from_u128(40))
            .unwrap_or_else(|| panic!("no translit mention"));
        assert!((t.confidence - CONF_TRANSLIT_UNRELATED).abs() < 1e-6);
    }

    #[test]
    fn lexicon_counting() {
        let term = |norm: &str, ambiguous: bool, is_prefix: bool| ActiveTerm {
            id: Uuid::now_v7(),
            term_norm: norm.to_owned(),
            lang: "und".to_owned(),
            category: "symbol".to_owned(),
            weight: 0.5,
            ambiguous,
            is_prefix,
        };
        let lx = LexiconMatcher::build(
            &[
                term("alpha code", false, false),
                term("88", true, false),
                term("stem", false, true),
            ],
            3,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(lx.count("an alpha code and 88 and 1988"), (1, 1));
        assert_eq!(lx.count("stemming stems but not system"), (2, 0));
        assert_eq!(lx.count("only 88 here"), (0, 1));
        assert_eq!(doc_lexicon_hits(&[(0, 1), (0, 2)]), vec![0, 0]);
        assert_eq!(doc_lexicon_hits(&[(1, 1), (0, 2)]), vec![2, 2]);
        assert!(lx.is_term("88"));
    }
}
