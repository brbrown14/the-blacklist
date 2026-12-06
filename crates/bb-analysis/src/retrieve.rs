//! Hybrid retrieval for one entity (`docs/04-analysis-engine/retrieval.md`).
//!
//! Retrieval is bounded to the candidate universe `U(E)` (chunks connected
//! to the entity); it never searches the whole corpus. Three rankers order
//! `U`: mention/lexicon, dense (concept queries) and lexical (lexicon
//! `tsquery`). Their lists are fused with reciprocal rank fusion, the top
//! `rerank_k` are reranked, and the top `top_n` are kept under diversity caps.
//!
//! No database transaction is open while a model server is called: the
//! concept vectors are embedded before the read transaction, the reranker
//! is called after it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use bb_core::enums::ReputationTier;
use bb_core::ids::{ChunkId, DocId};
use bb_core::inference::Embedder;
use bb_core::text::match_form;
use bb_core::time::rfc3339;
use bb_core::{Error, Result};
use bb_db::repo::analysis::{self, ChunkDoc, LexicalBand, LexiconTerm, UniverseChunk};
use bb_db::repo::entity::Entity;
use bb_db::repo::settings;
use bb_db::Env;
use serde::Serialize;
use uuid::Uuid;

use crate::chain::card::contains_word;
use crate::chain::token_budget_chars;

/// RRF weight of the dense ranker.
pub const W_DENSE: f64 = 1.0;
/// RRF weight of the lexical ranker.
pub const W_LEXICAL: f64 = 1.0;
/// RRF weight of the mention/lexicon ranker.
pub const W_MENTION: f64 = 0.5;
/// Chunks taken per concept vector by the dense ranker.
pub const DENSE_TOP_PER_QUERY: i64 = 50;
/// Most kept chunks from one document.
pub const MAX_PER_DOC: usize = 6;
/// Most kept chunks from one independence group.
pub const MAX_PER_GROUP: usize = 10;
/// Slots reserved for primary / research documents with lexicon hits.
pub const RESERVED_SLOTS: usize = 4;
/// Reranker input length per document, in tokens.
pub const RERANK_DOC_TOKENS: usize = 512;

/// Source tag of the dense ranker in `run_chunk.sources`.
pub const SRC_KNN: &str = "knn";
/// Source tag of the lexical ranker.
pub const SRC_FTS: &str = "fts";
/// Source tag of the mention/lexicon ranker.
pub const SRC_MENTION: &str = "mention";

/// Concept queries D1–D8 in English, German, Polish and Russian. They do not
/// contain a band name, so their vectors are shared by all runs.
pub const CONCEPT_QUERIES: &[&str] = &[
    // English
    "band members are neo-Nazis or belong to a far-right extremist organisation",
    "National Socialist black metal, NSBM, Rock Against Communism, white power music",
    "lyrics or album artwork with Nazi, fascist, antisemitic or racist content, swastika, SS symbols",
    "concert cancelled or band banned because of far-right or racist accusations",
    "band released music on a neo-Nazi label or played at a neo-Nazi festival",
    "member convicted of a hate crime, racist violence or incitement",
    "band denies being Nazi or racist; band distances itself from its far-right past; apology",
    "interview statement about race, Jews, immigration, Hitler, the Third Reich, Aryan identity",
    // German
    "Bandmitglieder sind Neonazis oder gehören einer rechtsextremen Organisation an",
    "Nationalsozialistischer Black Metal, NSBM, Rock Against Communism, Rechtsrock, White-Power-Musik",
    "Liedtexte oder Albumcover mit nationalsozialistischen, faschistischen, antisemitischen oder rassistischen Inhalten, Hakenkreuz, SS-Symbole",
    "Konzert abgesagt oder Band verboten wegen rechtsextremer oder rassistischer Vorwürfe",
    "Band veröffentlichte Musik bei einem Neonazi-Label oder spielte auf einem Neonazi-Festival",
    "Mitglied wegen Volksverhetzung, eines Hassverbrechens oder rassistischer Gewalt verurteilt",
    "Band bestreitet, nationalsozialistisch oder rassistisch zu sein; Band distanziert sich von ihrer rechtsextremen Vergangenheit; Entschuldigung",
    "Interviewaussage über Rasse, Juden, Einwanderung, Hitler, das Dritte Reich, arische Identität",
    // Polish
    "członkowie zespołu są neonazistami lub należą do skrajnie prawicowej organizacji ekstremistycznej",
    "narodowosocjalistyczny black metal, NSBM, Rock Against Communism, muzyka white power",
    "teksty utworów lub okładki albumów z treściami nazistowskimi, faszystowskimi, antysemickimi lub rasistowskimi, swastyka, symbole SS",
    "koncert odwołany lub zespół zakazany z powodu oskarżeń o skrajną prawicę lub rasizm",
    "zespół wydał muzykę w neonazistowskiej wytwórni lub zagrał na neonazistowskim festiwalu",
    "członek zespołu skazany za przestępstwo z nienawiści, przemoc na tle rasowym lub nawoływanie do nienawiści",
    "zespół zaprzecza, że jest nazistowski lub rasistowski; zespół odcina się od skrajnie prawicowej przeszłości; przeprosiny",
    "wypowiedź w wywiadzie o rasie, Żydach, imigracji, Hitlerze, Trzeciej Rzeszy, aryjskiej tożsamości",
    // Russian
    "участники группы являются неонацистами или состоят в ультраправой экстремистской организации",
    "национал-социалистический блэк-метал, NSBM, Rock Against Communism, музыка white power",
    "тексты песен или обложки альбомов с нацистским, фашистским, антисемитским или расистским содержанием, свастика, символика СС",
    "концерт отменён или группа запрещена из-за обвинений в ультраправых взглядах или расизме",
    "группа выпускала музыку на неонацистском лейбле или выступала на неонацистском фестивале",
    "участник группы осуждён за преступление на почве ненависти, расистское насилие или возбуждение ненависти",
    "группа отрицает, что она нацистская или расистская; группа дистанцируется от своего ультраправого прошлого; извинения",
    "высказывание в интервью о расе, евреях, иммиграции, Гитлере, Третьем рейхе, арийской идентичности",
];

// ---------------------------------------------------------------------------
// Lexical query
// ---------------------------------------------------------------------------

/// The `to_tsquery('simple', …)` form of one lexicon term: `'neonazi'`,
/// `'nazist':*` (inflecting stem) or `'white' <-> 'power'` (phrase). `None`
/// when the term has no alphanumeric token.
#[must_use]
pub fn term_tsquery(term_norm: &str, is_prefix: bool) -> Option<String> {
    let tokens: Vec<&str> = term_norm
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let last = tokens.len() - 1;
    let parts: Vec<String> = tokens
        .iter()
        .enumerate()
        .map(|(i, t)| {
            if is_prefix && i == last {
                format!("'{t}':*")
            } else {
                format!("'{t}'")
            }
        })
        .collect();
    Some(parts.join(" <-> "))
}

/// Index of the weight band of a term: 0 (`≥ 0.8`), 1 (`0.5–0.8`),
/// 2 (below 0.5), 3 (ambiguous).
#[must_use]
pub fn weight_band(weight: f32, ambiguous: bool) -> usize {
    if ambiguous {
        3
    } else if weight >= 0.8 {
        0
    } else if weight >= 0.5 {
        1
    } else {
        2
    }
}

/// Factors of the four weight bands.
pub const BAND_FACTORS: [f32; 4] = [1.0, 0.6, 0.3, 0.15];

/// Builds the four weight-band sub-queries from the active lexicon. Terms of
/// all languages are OR-ed into one query per band (the `simple`
/// configuration is language-neutral). Empty bands are left out.
#[must_use]
pub fn lexical_bands(terms: &[LexiconTerm]) -> Vec<LexicalBand> {
    let mut per_band: [BTreeSet<String>; 4] = [
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::new(),
    ];
    for t in terms {
        if let Some(q) = term_tsquery(&t.term_norm, t.is_prefix) {
            per_band[weight_band(t.weight, t.ambiguous)].insert(if q.contains("<->") {
                format!("({q})")
            } else {
                q
            });
        }
    }
    per_band
        .iter()
        .zip(BAND_FACTORS)
        .filter(|(set, _)| !set.is_empty())
        .map(|(set, factor)| LexicalBand {
            tsquery: set.iter().cloned().collect::<Vec<_>>().join(" | "),
            factor,
        })
        .collect()
}

/// Number of distinct ambiguous lexicon terms (match form) found in a text.
#[must_use]
pub fn ambiguous_hits(text: &str, ambiguous_terms: &[String]) -> u32 {
    if ambiguous_terms.is_empty() {
        return 0;
    }
    let folded = match_form(text);
    let n = ambiguous_terms
        .iter()
        .filter(|t| contains_word(&folded, t))
        .count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

// ---------------------------------------------------------------------------
// Fusion
// ---------------------------------------------------------------------------

/// One fused candidate.
#[derive(Debug, Clone, PartialEq)]
pub struct Fused {
    /// The chunk.
    pub chunk_id: ChunkId,
    /// RRF score.
    pub score: f64,
    /// Rankers that listed the chunk.
    pub sources: Vec<String>,
}

/// Reciprocal rank fusion of the three ranked lists:
/// `score(c) = Σ w_r / (k + rank_r(c))`, ranks starting at 1. A chunk absent
/// from a list contributes 0 for it. Sorted by score, best first.
#[must_use]
pub fn fuse(dense: &[ChunkId], lexical: &[ChunkId], mention: &[ChunkId], k: f64) -> Vec<Fused> {
    let mut by_id: HashMap<ChunkId, Fused> = HashMap::new();
    let lists: [(&[ChunkId], f64, &str); 3] = [
        (dense, W_DENSE, SRC_KNN),
        (lexical, W_LEXICAL, SRC_FTS),
        (mention, W_MENTION, SRC_MENTION),
    ];
    for (list, weight, source) in lists {
        let mut rank = 0.0_f64;
        let mut seen: BTreeSet<ChunkId> = BTreeSet::new();
        for id in list {
            if !seen.insert(*id) {
                continue;
            }
            rank += 1.0;
            let entry = by_id.entry(*id).or_insert_with(|| Fused {
                chunk_id: *id,
                score: 0.0,
                sources: Vec::new(),
            });
            entry.score += weight / (k + rank);
            entry.sources.push(source.to_owned());
        }
    }
    let mut out: Vec<Fused> = by_id.into_values().collect();
    out.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.chunk_id.cmp(&b.chunk_id))
    });
    out
}

// ---------------------------------------------------------------------------
// Selection after rerank
// ---------------------------------------------------------------------------

/// What the selection needs to know about a reranked candidate.
#[derive(Debug, Clone, PartialEq)]
pub struct KeepItem {
    /// Document of the chunk.
    pub doc_id: DocId,
    /// Independence group of the document's domain.
    pub group: String,
    /// Rerank score.
    pub rerank: f32,
    /// From a `primary` or `research` domain and with `lexicon_hits > 0`.
    pub reserved_eligible: bool,
}

/// Chooses the kept chunks; returns indices into `items`, best first.
///
/// - At most `top_n` chunks, by rerank score.
/// - At most `max_per_doc` from one document and `max_per_group` from one
///   independence group.
/// - Up to `reserved` eligible chunks that would otherwise be cut replace the
///   lowest-ranked non-eligible kept chunks.
/// - When `items.len() ≤ top_n` nothing is cut.
///
/// DEVIATION: when the caps leave slots empty (too few other sources), the
/// remaining slots are filled with the best capped chunks. The caps exist so
/// that one article cannot crowd out a second source, not to analyse less.
#[must_use]
pub fn select_kept(
    items: &[KeepItem],
    top_n: usize,
    max_per_doc: usize,
    max_per_group: usize,
    reserved: usize,
) -> Vec<usize> {
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|a, b| {
        items[*b]
            .rerank
            .partial_cmp(&items[*a].rerank)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.cmp(b))
    });
    if items.len() <= top_n {
        return order;
    }

    let mut per_doc: HashMap<DocId, usize> = HashMap::new();
    let mut per_group: HashMap<&str, usize> = HashMap::new();
    let mut selected: Vec<usize> = Vec::with_capacity(top_n);
    let mut capped: Vec<usize> = Vec::new();
    for idx in &order {
        if selected.len() >= top_n {
            break;
        }
        let it = &items[*idx];
        let d = per_doc.get(&it.doc_id).copied().unwrap_or(0);
        let g = per_group.get(it.group.as_str()).copied().unwrap_or(0);
        if d >= max_per_doc || g >= max_per_group {
            capped.push(*idx);
            continue;
        }
        per_doc.insert(it.doc_id, d + 1);
        per_group.insert(it.group.as_str(), g + 1);
        selected.push(*idx);
    }
    for idx in capped {
        if selected.len() >= top_n {
            break;
        }
        selected.push(idx);
    }

    // Reserved slots.
    let chosen: BTreeSet<usize> = selected.iter().copied().collect();
    let waiting: Vec<usize> = order
        .iter()
        .copied()
        .filter(|i| items[*i].reserved_eligible && !chosen.contains(i))
        .take(reserved)
        .collect();
    for idx in waiting {
        if selected.len() < top_n {
            selected.push(idx);
            continue;
        }
        // The lowest-ranked kept chunk that is not itself eligible.
        let victim = selected
            .iter()
            .enumerate()
            .filter(|(_, s)| !items[**s].reserved_eligible)
            .min_by(|a, b| {
                items[*a.1]
                    .rerank
                    .partial_cmp(&items[*b.1].rerank)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(b.1.cmp(a.1))
            })
            .map(|(pos, _)| pos);
        match victim {
            Some(pos) => selected[pos] = idx,
            None => break,
        }
    }

    selected.sort_by(|a, b| {
        items[*b]
            .rerank
            .partial_cmp(&items[*a].rerank)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.cmp(b))
    });
    selected
}

// ---------------------------------------------------------------------------
// Result types
// ---------------------------------------------------------------------------

/// `analysis_run.stats.retrieval`.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct RetrievalStats {
    /// Size of the universe before the cap.
    pub universe: i64,
    /// Whether the cap cut it.
    pub universe_cut: bool,
    /// Chunks per universe part.
    pub by_part: BTreeMap<String, usize>,
    /// Universe chunks without an embedding.
    pub not_embedded: usize,
    /// Fused candidates (sent to the reranker).
    pub fused: usize,
    /// Kept chunks (sent to S1).
    pub kept: usize,
    /// Kept chunks that passed S1 (filled by the run).
    pub gated_in: usize,
    /// Kept chunks created after the previous watermark (filled by the run).
    pub new_chunks: usize,
    /// No kept chunk passed S1 (filled by the run).
    pub short_circuit: bool,
    /// Distinct documents in the universe.
    pub docs: usize,
    /// Documents per connector.
    pub by_connector: BTreeMap<String, usize>,
    /// Documents per language.
    pub by_lang: BTreeMap<String, usize>,
    /// Oldest fetch time among the documents (RFC 3339).
    pub oldest_fetch: Option<String>,
    /// Newest fetch time among the documents.
    pub newest_fetch: Option<String>,
    /// Published lexicon version used.
    pub lexicon_version: i32,
}

/// One fused candidate with everything `run_chunk` records about it.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// The universe row.
    pub chunk: UniverseChunk,
    /// RRF score.
    pub retrieval_score: f32,
    /// Rankers that listed it (`knn`, `fts`, `mention`).
    pub sources: Vec<String>,
    /// Reranker score.
    pub rerank_score: Option<f32>,
    /// Whether it is among the kept chunks.
    pub kept: bool,
}

/// The outcome of retrieval for one entity.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Retrieval {
    /// Fused candidates, best RRF score first (at most `rerank_k`).
    pub candidates: Vec<Candidate>,
    /// Kept chunks with text, best rerank score first (at most `top_n`).
    pub kept: Vec<ChunkDoc>,
    /// Coverage statistics.
    pub stats: RetrievalStats,
    /// Published lexicon version used.
    pub lexicon_version: i32,
    /// Ambiguous lexicon terms (match form), for per-chunk statistics.
    pub ambiguous_terms: Vec<String>,
}

fn universe_stats(u: &analysis::Universe, lexicon_version: i32) -> RetrievalStats {
    let mut stats = RetrievalStats {
        universe: u.total,
        universe_cut: u.cut,
        lexicon_version,
        ..RetrievalStats::default()
    };
    let mut docs: BTreeSet<DocId> = BTreeSet::new();
    let mut oldest = None;
    let mut newest = None;
    for c in &u.chunks {
        *stats.by_part.entry(c.part.as_str().to_owned()).or_insert(0) += 1;
        if !c.embedded {
            stats.not_embedded += 1;
        }
        if docs.insert(c.doc_id) {
            *stats.by_connector.entry(c.connector.clone()).or_insert(0) += 1;
            *stats.by_lang.entry(c.lang.clone()).or_insert(0) += 1;
            oldest =
                Some(oldest.map_or(c.fetched_at, |o: time::OffsetDateTime| o.min(c.fetched_at)));
            newest =
                Some(newest.map_or(c.fetched_at, |n: time::OffsetDateTime| n.max(c.fetched_at)));
        }
    }
    stats.docs = docs.len();
    stats.oldest_fetch = oldest.map(rfc3339);
    stats.newest_fetch = newest.map(rfc3339);
    stats
}

// ---------------------------------------------------------------------------
// Concept vectors
// ---------------------------------------------------------------------------

type ConceptVectors = Arc<Vec<Vec<f32>>>;
type ConceptCache = Mutex<Option<(i32, String, ConceptVectors)>>;

static CONCEPTS: OnceLock<ConceptCache> = OnceLock::new();

/// The concept vectors, embedded once per `(lexicon_version, embed_model)`
/// and cached in memory.
async fn concept_vectors(embedder: &dyn Embedder, lexicon_version: i32) -> Result<ConceptVectors> {
    let cache = CONCEPTS.get_or_init(|| Mutex::new(None));
    let stamp = embedder.model_stamp().to_owned();
    {
        if let Ok(guard) = cache.lock() {
            if let Some((v, s, vectors)) = guard.as_ref() {
                if *v == lexicon_version && *s == stamp {
                    return Ok(Arc::clone(vectors));
                }
            }
        }
    }
    let inputs: Vec<String> = CONCEPT_QUERIES.iter().map(|q| (*q).to_owned()).collect();
    let vectors = embedder.embed(&inputs).await?;
    if vectors.len() != inputs.len() {
        return Err(Error::upstream(
            "embed",
            format!(
                "{} vectors returned for {} concept queries",
                vectors.len(),
                inputs.len()
            ),
        ));
    }
    let vectors = Arc::new(vectors);
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((lexicon_version, stamp, Arc::clone(&vectors)));
    }
    Ok(vectors)
}

// ---------------------------------------------------------------------------
// Retrieval
// ---------------------------------------------------------------------------

/// The reranker query for an entity.
#[must_use]
pub fn rerank_query(entity: &Entity) -> String {
    let name = entity.canonical_name.trim();
    let who = match entity
        .disambiguation
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
    {
        Some(d) => format!("\"{name}\" ({d})"),
        None => format!("\"{name}\""),
    };
    format!(
        "Evidence that the music group {who} has, had, denies or has renounced ties to Nazism, fascism, \
         white-supremacist or other far-right extremist ideology, organisations, labels or events."
    )
}

fn rerank_doc(chunk: &ChunkDoc) -> String {
    let budget = token_budget_chars(&chunk.text, chunk.token_count, RERANK_DOC_TOKENS);
    chunk.text.chars().take(budget).collect()
}

#[allow(clippy::cast_possible_truncation)]
fn to_f32(x: f64) -> f32 {
    x as f32
}

/// Runs retrieval for `entity` (the survivor): universe, three rankers,
/// fusion, rerank and selection.
#[allow(clippy::too_many_lines)]
pub async fn retrieve(env: &Env, entity: &Entity) -> Result<Retrieval> {
    let cfg = &env.cfg.analysis.retrieve;
    let started = std::time::Instant::now();

    // 1. Lexicon (no model call, short connection use).
    let (lexicon_version, terms) = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        let v = settings::lexicon_version(&mut conn).await?;
        let t = analysis::active_lexicon_terms(&mut conn).await?;
        (v, t)
    };
    let bands = lexical_bands(&terms);
    let ambiguous_terms: Vec<String> = terms
        .iter()
        .filter(|t| t.ambiguous && !t.is_prefix)
        .map(|t| t.term_norm.trim().to_owned())
        .filter(|t| !t.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    // 2. Concept vectors (model server; no connection held).
    let concepts = concept_vectors(env.embedder.as_ref(), lexicon_version).await?;

    // 3. Universe and the two SQL rankers, in one short read transaction so
    //    the transaction-local settings apply.
    let cap = i64::try_from(cfg.universe_cap).unwrap_or(i64::MAX);
    let (universe, lexical, dense) = {
        let mut tx = bb_db::begin(&env.pool).await?;
        analysis::set_retrieval_settings(&mut tx, cfg.ef_search).await?;
        let universe =
            analysis::universe(&mut tx, entity.id, cfg.min_mention_confidence, cap).await?;
        let ids: Vec<Uuid> = universe.chunks.iter().map(|c| c.chunk_id.0).collect();
        let k_all = i64::try_from(ids.len()).unwrap_or(i64::MAX);
        let lexical = analysis::rank_lexical(&mut tx, &ids, &bands, k_all).await?;
        let mut best: HashMap<ChunkId, f32> = HashMap::new();
        if universe.chunks.iter().any(|c| c.embedded) {
            for q in concepts.iter() {
                for (id, sim) in analysis::rank_dense(&mut tx, &ids, q, DENSE_TOP_PER_QUERY).await?
                {
                    let e = best.entry(id).or_insert(f32::NEG_INFINITY);
                    if sim > *e {
                        *e = sim;
                    }
                }
            }
        }
        bb_db::commit(tx).await?;
        let mut dense: Vec<(ChunkId, f32)> = best.into_iter().collect();
        dense.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.0.cmp(&b.0))
        });
        (universe, lexical, dense)
    };

    let mut stats = universe_stats(&universe, lexicon_version);
    if universe.chunks.is_empty() {
        metrics::histogram!("bb_analysis_run_duration_seconds", "stage" => "retrieve")
            .record(started.elapsed().as_secs_f64());
        return Ok(Retrieval {
            stats,
            lexicon_version,
            ambiguous_terms,
            ..Retrieval::default()
        });
    }

    // 4. Mention / lexicon ranker.
    let mut mention: Vec<&UniverseChunk> = universe
        .chunks
        .iter()
        .filter(|c| c.lexicon_hits > 0)
        .collect();
    mention.sort_by(|a, b| {
        b.lexicon_hits
            .cmp(&a.lexicon_hits)
            .then(b.mention_count.cmp(&a.mention_count))
            .then(
                b.domain_weight
                    .partial_cmp(&a.domain_weight)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(a.chunk_id.cmp(&b.chunk_id))
    });

    // 5. Fusion.
    let dense_ids: Vec<ChunkId> = dense.iter().map(|(id, _)| *id).collect();
    let lexical_ids: Vec<ChunkId> = lexical.iter().map(|(id, _)| *id).collect();
    let mention_ids: Vec<ChunkId> = mention.iter().map(|c| c.chunk_id).collect();
    let mut fused = fuse(&dense_ids, &lexical_ids, &mention_ids, cfg.rrf_k);
    if universe.chunks.len() <= cfg.rerank_k {
        // A small universe goes to the reranker whole.
        let listed: BTreeSet<ChunkId> = fused.iter().map(|f| f.chunk_id).collect();
        for c in &universe.chunks {
            if !listed.contains(&c.chunk_id) {
                fused.push(Fused {
                    chunk_id: c.chunk_id,
                    score: 0.0,
                    sources: Vec::new(),
                });
            }
        }
    } else {
        fused.truncate(cfg.rerank_k);
    }

    let by_id: HashMap<ChunkId, &UniverseChunk> =
        universe.chunks.iter().map(|c| (c.chunk_id, c)).collect();
    let mut candidates: Vec<Candidate> = Vec::with_capacity(fused.len());
    for f in fused {
        if let Some(chunk) = by_id.get(&f.chunk_id) {
            candidates.push(Candidate {
                chunk: (*chunk).clone(),
                retrieval_score: to_f32(f.score),
                sources: f.sources,
                rerank_score: None,
                kept: false,
            });
        }
    }
    stats.fused = candidates.len();
    metrics::histogram!("bb_analysis_run_duration_seconds", "stage" => "retrieve")
        .record(started.elapsed().as_secs_f64());

    // 6. Texts of the candidates.
    let candidate_ids: Vec<Uuid> = candidates.iter().map(|c| c.chunk.chunk_id.0).collect();
    let docs = {
        let mut conn = bb_db::acquire(&env.pool).await?;
        analysis::load_chunks(&mut conn, &candidate_ids).await?
    };
    let mut text_by_id: HashMap<ChunkId, ChunkDoc> =
        docs.into_iter().map(|d| (d.chunk_id, d)).collect();
    // A chunk deleted since the universe query has no text: it leaves the list.
    candidates.retain(|c| text_by_id.contains_key(&c.chunk.chunk_id));
    stats.fused = candidates.len();
    if candidates.is_empty() {
        return Ok(Retrieval {
            stats,
            lexicon_version,
            ambiguous_terms,
            ..Retrieval::default()
        });
    }

    // 7. Rerank (CPU model server; the guard makes embedding backfill yield).
    let rerank_started = std::time::Instant::now();
    let query = rerank_query(entity);
    let documents: Vec<String> = candidates
        .iter()
        .filter_map(|c| text_by_id.get(&c.chunk.chunk_id))
        .map(rerank_doc)
        .collect();
    let scores = {
        let _guard = env.cpu_gate.rerank_guard();
        env.reranker.rerank(&query, &documents).await?
    };
    if scores.len() != candidates.len() {
        return Err(Error::upstream(
            "rerank",
            format!(
                "{} scores returned for {} documents",
                scores.len(),
                candidates.len()
            ),
        ));
    }
    for (c, s) in candidates.iter_mut().zip(&scores) {
        c.rerank_score = Some(*s);
    }
    metrics::histogram!("bb_analysis_run_duration_seconds", "stage" => "rerank")
        .record(rerank_started.elapsed().as_secs_f64());

    // 8. Selection.
    let items: Vec<KeepItem> = candidates
        .iter()
        .map(|c| KeepItem {
            doc_id: c.chunk.doc_id,
            group: c.chunk.independence_group.clone(),
            rerank: c.rerank_score.unwrap_or(f32::NEG_INFINITY),
            reserved_eligible: matches!(
                c.chunk.reputation,
                ReputationTier::Primary | ReputationTier::Research
            ) && c.chunk.lexicon_hits > 0,
        })
        .collect();
    let chosen = select_kept(
        &items,
        cfg.top_n,
        MAX_PER_DOC,
        MAX_PER_GROUP,
        RESERVED_SLOTS,
    );
    let mut kept: Vec<ChunkDoc> = Vec::with_capacity(chosen.len());
    for idx in chosen {
        candidates[idx].kept = true;
        if let Some(doc) = text_by_id.remove(&candidates[idx].chunk.chunk_id) {
            kept.push(doc);
        }
    }
    stats.kept = kept.len();

    #[allow(clippy::cast_precision_loss)]
    {
        metrics::histogram!("bb_analysis_candidates", "stage" => "universe")
            .record(stats.universe as f64);
        metrics::histogram!("bb_analysis_candidates", "stage" => "fused")
            .record(stats.fused as f64);
        metrics::histogram!("bb_analysis_candidates", "stage" => "kept").record(stats.kept as f64);
    }

    Ok(Retrieval {
        candidates,
        kept,
        stats,
        lexicon_version,
        ambiguous_terms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term(norm: &str, weight: f32, ambiguous: bool, is_prefix: bool) -> LexiconTerm {
        LexiconTerm {
            term_norm: norm.into(),
            lang: "en".into(),
            category: "ideology".into(),
            weight,
            ambiguous,
            is_prefix,
        }
    }

    #[test]
    fn tsquery_forms() {
        assert_eq!(term_tsquery("neonazi", false).as_deref(), Some("'neonazi'"));
        assert_eq!(term_tsquery("nazist", true).as_deref(), Some("'nazist':*"));
        assert_eq!(
            term_tsquery("white power", false).as_deref(),
            Some("'white' <-> 'power'")
        );
        assert_eq!(
            term_tsquery("blood & honour", false).as_deref(),
            Some("'blood' <-> 'honour'")
        );
        assert_eq!(
            term_tsquery("o'brien", false).as_deref(),
            Some("'o' <-> 'brien'")
        );
        assert_eq!(term_tsquery(" & ", false), None);
    }

    #[test]
    fn bands_by_weight() {
        let bands = lexical_bands(&[
            term("neonazi", 0.9, false, false),
            term("white power", 0.9, false, false),
            term("rechtsrock", 0.6, false, false),
            term("88", 0.9, true, false),
        ]);
        assert_eq!(bands.len(), 3);
        assert_eq!(bands[0].tsquery, "'neonazi' | ('white' <-> 'power')");
        assert!((bands[0].factor - 1.0).abs() < 1e-6);
        assert_eq!(bands[1].tsquery, "'rechtsrock'");
        assert!((bands[1].factor - 0.6).abs() < 1e-6);
        assert_eq!(bands[2].tsquery, "'88'");
        assert!((bands[2].factor - 0.15).abs() < 1e-6);
        assert_eq!(weight_band(0.35, false), 2);
    }

    #[test]
    fn ambiguous_hits_are_whole_words() {
        let terms = vec!["88".to_owned(), "wotan".to_owned()];
        assert_eq!(
            ambiguous_hits("Released in 1988, a hymn to Wotan.", &terms),
            1
        );
        assert_eq!(ambiguous_hits("Track 88 praises Wotan", &terms), 2);
    }

    #[test]
    fn rrf_orders_and_tags() {
        let a = ChunkId::new();
        let b = ChunkId::new();
        let c = ChunkId::new();
        let fused = fuse(&[a, b], &[b], &[c], 60.0);
        assert_eq!(fused.len(), 3);
        assert_eq!(fused[0].chunk_id, b);
        assert!((fused[0].score - (1.0 / 62.0 + 1.0 / 61.0)).abs() < 1e-12);
        assert_eq!(
            fused[0].sources,
            vec![SRC_KNN.to_owned(), SRC_FTS.to_owned()]
        );
        assert_eq!(fused[1].chunk_id, a);
        assert_eq!(fused[2].chunk_id, c);
        assert!((fused[2].score - 0.5 / 61.0).abs() < 1e-12);
    }

    fn item(doc: DocId, group: &str, rerank: f32, eligible: bool) -> KeepItem {
        KeepItem {
            doc_id: doc,
            group: group.into(),
            rerank,
            reserved_eligible: eligible,
        }
    }

    #[test]
    fn selection_caps_and_reserved_slots() {
        let long_article = DocId::new();
        let mut items: Vec<KeepItem> = Vec::new();
        // Five chunks of one article at the top, then single chunks of others.
        for i in 0..5u8 {
            items.push(item(
                long_article,
                "g-long",
                0.99 - f32::from(i) * 0.01,
                false,
            ));
        }
        for i in 0..5u8 {
            items.push(item(
                DocId::new(),
                &format!("g{i}"),
                0.80 - f32::from(i) * 0.01,
                false,
            ));
        }
        // A research profile ranked last.
        items.push(item(DocId::new(), "g-research", 0.10, true));

        let kept = select_kept(&items, 4, 2, 10, 1);
        assert_eq!(kept.len(), 4);
        // Two from the long article, one other, and the reserved profile
        // instead of the lowest-ranked other.
        assert_eq!(kept, vec![0, 1, 5, 10]);

        // Nothing is cut when everything fits.
        assert_eq!(select_kept(&items, 20, 2, 10, 1).len(), items.len());

        // Caps relax when there is nothing else to take.
        let only: Vec<KeepItem> = (0..6u8)
            .map(|i| item(long_article, "g", 0.9 - f32::from(i) * 0.1, false))
            .collect();
        assert_eq!(select_kept(&only, 4, 2, 10, 4), vec![0, 1, 2, 3]);
    }

    #[test]
    fn concept_queries_cover_four_languages() {
        assert_eq!(CONCEPT_QUERIES.len(), 32);
    }
}
