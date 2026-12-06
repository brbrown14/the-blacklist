//! Deterministic in-process stand-ins for every model, so the `dev` profile
//! and the test suites run the whole pipeline with no model files and no GPU
//! (`[chain] fake = true`, `[inference] fake = true`).
//!
//! They are keyword heuristics, **not** models: nothing they produce may be
//! published. `Config::validate` refuses `fake = true` on a live profile, and
//! every fake stamps its rows with a `…@fake` version so they are easy to
//! find and delete.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;

use super::{
    labels, Calibration, ChainModels, Embedder, HeadSpec, ModelInfo, PairClassifier, Probs,
    Reranker, SeqClassifier, SeqInput, SeqOutput, TagSpan, TokenTagger, Translator,
};
use crate::enums::{ClaimType, Provider, StageRole};
use crate::error::Result;
use crate::text::match_form;

/// Version suffix of every fake.
pub const FAKE_SUFFIX: &str = "@fake";

/// Terms the fakes treat as extremism-related (match form).
const KEYWORDS: &[&str] = &[
    "nazi",
    "nsbm",
    "national socialis",
    "fascis",
    "white power",
    "white suprem",
    "antisemit",
    "anti-semit",
    "swastika",
    "racist",
    "racism",
    "holocaust",
    "aryan",
    "far-right",
    "far right",
    "extremis",
    "hate group",
    "blood & honour",
    "blood and honour",
    "rac ",
    "skinhead",
    "convicted",
    "disavow",
    "distanced",
];

fn has_keyword(text_match_form: &str) -> bool {
    KEYWORDS.iter().any(|k| text_match_form.contains(k))
}

fn tokens(text: &str) -> BTreeSet<String> {
    match_form(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.chars().count() > 2)
        .map(str::to_owned)
        .collect()
}

fn overlap(a: &str, b: &str) -> f32 {
    let (ta, tb) = (tokens(a), tokens(b));
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }
    let shared = ta.intersection(&tb).count() as f32;
    shared / ta.len().min(tb.len()) as f32
}

fn one_hot(n: usize, idx: usize, p: f32) -> Probs {
    let rest = if n > 1 {
        (1.0 - p) / (n - 1) as f32
    } else {
        0.0
    };
    (0..n).map(|i| if i == idx { p } else { rest }).collect()
}

fn info(role: StageRole, heads: Vec<HeadSpec>, thresholds: &[(&str, f32)]) -> ModelInfo {
    ModelInfo {
        role,
        version: format!("{}{FAKE_SUFFIX}", role.as_str()),
        provider: Provider::Cpu,
        calibration: Calibration {
            format: 1,
            stage: role.as_str().to_owned(),
            inputs: vec!["input_ids".into(), "attention_mask".into()],
            heads,
            thresholds: thresholds
                .iter()
                .map(|(k, v)| ((*k).to_owned(), *v))
                .collect::<BTreeMap<_, _>>(),
            max_length: 512,
            pad_token_id: 1,
            extra: serde_json::Value::Null,
        },
    }
}

fn head(name: &str, labels: &[&str]) -> HeadSpec {
    HeadSpec {
        name: name.to_owned(),
        output: "logits".to_owned(),
        labels: labels.iter().map(|s| (*s).to_owned()).collect(),
        temperature: 1.0,
    }
}

/// Extracts the entity name from a rendered target card
/// (`TARGET: <name> | …`).
fn card_name(card: &str) -> String {
    card.strip_prefix("TARGET:")
        .unwrap_or(card)
        .split(['|', '\n'])
        .next()
        .unwrap_or("")
        .trim()
        .to_owned()
}

// ---------------------------------------------------------------------------
// S1
// ---------------------------------------------------------------------------

/// Fake S1: relevant when the chunk contains a keyword.
#[derive(Debug)]
pub struct FakeRelevance(ModelInfo);

impl Default for FakeRelevance {
    fn default() -> Self {
        Self(info(
            StageRole::S1,
            vec![head("relevance", labels::S1)],
            &[(labels::theta::S1, 0.5)],
        ))
    }
}

#[async_trait]
impl SeqClassifier for FakeRelevance {
    fn info(&self) -> &ModelInfo {
        &self.0
    }

    async fn classify(&self, batch: &[SeqInput]) -> Result<Vec<SeqOutput>> {
        Ok(batch
            .iter()
            .map(|i| {
                let text = match_form(i.b.as_deref().unwrap_or(&i.a));
                let p = if has_keyword(&text) { 0.95 } else { 0.03 };
                SeqOutput {
                    heads: vec![vec![1.0 - p, p]],
                }
            })
            .collect())
    }
}

// ---------------------------------------------------------------------------
// S2
// ---------------------------------------------------------------------------

/// Fake S2: every sentence with a keyword is an `EVIDENCE` span; four-digit
/// years are `DATE` spans.
#[derive(Debug)]
pub struct FakeTagger(ModelInfo);

impl Default for FakeTagger {
    fn default() -> Self {
        let mut tags = vec!["O".to_owned()];
        for s in labels::S2_SPANS {
            tags.push(format!("B-{s}"));
            tags.push(format!("I-{s}"));
        }
        let h = HeadSpec {
            name: "tags".into(),
            output: "logits".into(),
            labels: tags,
            temperature: 1.0,
        };
        Self(info(StageRole::S2, vec![h], &[]))
    }
}

/// Byte ranges of sentences (split after `.`, `!`, `?` or a newline).
fn sentences(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if matches!(c, '.' | '!' | '?' | '\n') {
            let end = i + c.len_utf8();
            out.push((start, end));
            start = end;
        }
    }
    if start < text.len() {
        out.push((start, text.len()));
    }
    out
}

fn trim_range(text: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    let slice = &text[start..end];
    let lead = slice.len() - slice.trim_start().len();
    let trimmed = slice.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some((start + lead, start + lead + trimmed.len()))
    }
}

#[async_trait]
impl TokenTagger for FakeTagger {
    fn info(&self) -> &ModelInfo {
        &self.0
    }

    async fn tag(&self, batch: &[String]) -> Result<Vec<Vec<TagSpan>>> {
        Ok(batch
            .iter()
            .map(|text| {
                let mut spans = Vec::new();
                for (s, e) in sentences(text) {
                    if has_keyword(&match_form(&text[s..e])) {
                        if let Some((s, e)) = trim_range(text, s, e) {
                            spans.push(TagSpan {
                                label: "EVIDENCE".into(),
                                start: s,
                                end: e,
                                score: 0.9,
                            });
                        }
                    }
                }
                let bytes = text.as_bytes();
                let mut i = 0;
                while i + 4 <= bytes.len() {
                    let window = &bytes[i..i + 4];
                    let before_ok = i == 0 || !bytes[i - 1].is_ascii_digit();
                    let after_ok = i + 4 == bytes.len() || !bytes[i + 4].is_ascii_digit();
                    if before_ok
                        && after_ok
                        && window.iter().all(u8::is_ascii_digit)
                        && (window[0] == b'1' && window[1] == b'9'
                            || window[0] == b'2' && window[1] == b'0')
                    {
                        spans.push(TagSpan {
                            label: "DATE".into(),
                            start: i,
                            end: i + 4,
                            score: 0.9,
                        });
                        i += 4;
                    } else {
                        i += 1;
                    }
                }
                spans.sort_by_key(|s| (s.start, s.end));
                spans
            })
            .collect())
    }
}

// ---------------------------------------------------------------------------
// S3
// ---------------------------------------------------------------------------

/// Fake S3: claim type and polarity from keywords.
#[derive(Debug)]
pub struct FakeClaimClassifier(ModelInfo);

impl Default for FakeClaimClassifier {
    fn default() -> Self {
        let mut types: Vec<&str> = ClaimType::ALL.iter().map(ClaimType::as_str).collect();
        types.push(labels::S3_NONE);
        let mut h_type = head("claim_type", &types);
        h_type.output = "logits_type".into();
        let mut h_pol = head("polarity", labels::S3_POLARITY);
        h_pol.output = "logits_polarity".into();
        Self(info(
            StageRole::S3,
            vec![h_type, h_pol],
            &[(labels::theta::S3_TYPE, 0.5)],
        ))
    }
}

fn fake_claim_type(text: &str) -> Option<ClaimType> {
    let t = match_form(text);
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    if has(&["denied", "denies", "deny "]) {
        Some(ClaimType::Denial)
    } else if has(&["disavow", "distanced", "renounce", "apologi"]) {
        Some(ClaimType::Disavowal)
    } else if has(&["convicted", "sentenced", "conviction", "found guilty"]) {
        Some(ClaimType::Conviction)
    } else if has(&["accused", "alleged", "rumour", "rumor"]) {
        Some(ClaimType::AccusationOnly)
    } else if !has_keyword(&t) {
        None
    } else if has(&["lyric"]) {
        Some(ClaimType::Lyrics)
    } else if has(&["swastika", "imagery", "symbol", "artwork", "logo"]) {
        Some(ClaimType::Imagery)
    } else if has(&["member of", "joined", "belonged to"]) {
        Some(ClaimType::MemberOrgMembership)
    } else if has(&["festival", "performed at", "played at"]) {
        Some(ClaimType::Festival)
    } else if has(&["split "]) {
        Some(ClaimType::Split)
    } else if has(&["label", "released on", "signed to"]) {
        Some(ClaimType::LabelAffiliation)
    } else if has(&["describes itself", "self-described", "we are", "identif"]) {
        Some(ClaimType::SelfIdentification)
    } else {
        Some(ClaimType::Statement)
    }
}

/// The text between the span markers, or the whole text without them.
fn marked_span(text: &str) -> &str {
    const OPEN: &str = "\u{27E8}e\u{27E9}";
    const CLOSE: &str = "\u{27E8}/e\u{27E9}";
    match (text.find(OPEN), text.find(CLOSE)) {
        (Some(a), Some(b)) if a + OPEN.len() <= b => &text[a + OPEN.len()..b],
        _ => text,
    }
}

#[async_trait]
impl SeqClassifier for FakeClaimClassifier {
    fn info(&self) -> &ModelInfo {
        &self.0
    }

    async fn classify(&self, batch: &[SeqInput]) -> Result<Vec<SeqOutput>> {
        let n_types = ClaimType::ALL.len() + 1;
        Ok(batch
            .iter()
            .map(|i| {
                // With two segments the first is the target card and the
                // second the context with the span marked `⟨e⟩ … ⟨/e⟩`
                // (`bb_analysis::teacher::inputs::s3`); classify the span.
                let ty = fake_claim_type(marked_span(i.b.as_deref().unwrap_or(&i.a)));
                let type_idx = ty.map_or(n_types - 1, |t| {
                    ClaimType::ALL.iter().position(|c| *c == t).unwrap_or(0)
                });
                let polarity_idx = match ty {
                    Some(ClaimType::Disavowal | ClaimType::Denial) => 1,
                    Some(_) => 0,
                    None => 2,
                };
                SeqOutput {
                    heads: vec![
                        one_hot(n_types, type_idx, 0.9),
                        one_hot(3, polarity_idx, 0.9),
                    ],
                }
            })
            .collect())
    }
}

// ---------------------------------------------------------------------------
// S4, S5
// ---------------------------------------------------------------------------

/// Fake S4: `yes` when the context names the card's entity.
#[derive(Debug)]
pub struct FakeSubject(ModelInfo);

impl Default for FakeSubject {
    fn default() -> Self {
        Self(info(
            StageRole::S4,
            vec![head("subject", labels::S4)],
            &[(labels::theta::S4_YES, 0.5)],
        ))
    }
}

#[async_trait]
impl PairClassifier for FakeSubject {
    fn info(&self) -> &ModelInfo {
        &self.0
    }

    async fn classify_pairs(&self, batch: &[(String, String)]) -> Result<Vec<Probs>> {
        Ok(batch
            .iter()
            .map(|(card, context)| {
                let name = match_form(&card_name(card));
                let named = !name.is_empty() && match_form(context).contains(&name);
                one_hot(3, if named { 0 } else { 2 }, 0.9)
            })
            .collect())
    }
}

/// Fake S5: `entailment` when premise and hypothesis share enough words.
#[derive(Debug)]
pub struct FakeNli(ModelInfo);

impl Default for FakeNli {
    fn default() -> Self {
        Self(info(
            StageRole::S5,
            vec![head("nli", labels::S5)],
            &[
                (labels::theta::S5_SUPPORTED, 0.7),
                (labels::theta::S5_UNSUPPORTED, 0.5),
                (labels::theta::S5_CONTRADICTION, 0.7),
            ],
        ))
    }
}

#[async_trait]
impl PairClassifier for FakeNli {
    fn info(&self) -> &ModelInfo {
        &self.0
    }

    async fn classify_pairs(&self, batch: &[(String, String)]) -> Result<Vec<Probs>> {
        Ok(batch
            .iter()
            .map(|(premise, hypothesis)| {
                let idx = usize::from(
                    !(has_keyword(&match_form(premise)) || overlap(premise, hypothesis) >= 0.34),
                );
                one_hot(3, idx, 0.9)
            })
            .collect())
    }
}

// ---------------------------------------------------------------------------
// S6
// ---------------------------------------------------------------------------

/// Fake S6: marks the text instead of translating it.
#[derive(Debug, Default)]
pub struct FakeTranslator;

#[async_trait]
impl Translator for FakeTranslator {
    fn version(&self) -> &'static str {
        "s6@fake"
    }

    fn provider(&self) -> Provider {
        Provider::Cpu
    }

    fn model_for(&self, src_lang: &str) -> Option<String> {
        (src_lang != "en").then(|| format!("fake-mt-{src_lang}-en"))
    }

    async fn translate(&self, text: &str, src_lang: &str, _max_tokens: usize) -> Result<String> {
        Ok(format!("[untranslated {src_lang}] {text}"))
    }
}

/// A full chain of fakes.
#[must_use]
pub fn fake_chain() -> ChainModels {
    ChainModels {
        s1: Some(Arc::new(FakeRelevance::default())),
        s2: Some(Arc::new(FakeTagger::default())),
        s3: Some(Arc::new(FakeClaimClassifier::default())),
        s4: Some(Arc::new(FakeSubject::default())),
        s5: Some(Arc::new(FakeNli::default())),
        s6: Some(Arc::new(FakeTranslator)),
        provider: Some(Provider::Cpu),
    }
}

// ---------------------------------------------------------------------------
// Embedder, reranker
// ---------------------------------------------------------------------------

/// Fake embedder: feature-hashed bag of words, so texts that share words are
/// close in cosine distance.
#[derive(Debug, Clone)]
pub struct FakeEmbedder {
    dim: usize,
}

impl FakeEmbedder {
    /// A fake producing `dim`-dimensional vectors.
    #[must_use]
    pub const fn new(dim: usize) -> Self {
        Self { dim }
    }
}

fn fnv1a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[async_trait]
impl Embedder for FakeEmbedder {
    fn model_stamp(&self) -> &'static str {
        "bge-m3@fake#i1"
    }

    fn dim(&self) -> usize {
        self.dim
    }

    async fn embed(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
        let dim = self.dim.max(1);
        Ok(inputs
            .iter()
            .map(|text| {
                let mut v = vec![0.0f32; dim];
                for t in tokens(text) {
                    let h = fnv1a(&t);
                    let idx = usize::try_from(h % dim as u64).unwrap_or(0);
                    v[idx] += if (h >> 63) == 0 { 1.0 } else { -1.0 };
                }
                if v.iter().all(|x| *x == 0.0) {
                    v[0] = 1.0;
                }
                v
            })
            .collect())
    }
}

/// Fake reranker: word overlap between query and document.
#[derive(Debug, Clone, Default)]
pub struct FakeReranker;

#[async_trait]
impl Reranker for FakeReranker {
    fn model(&self) -> &'static str {
        "bge-reranker-v2-m3@fake"
    }

    async fn rerank(&self, query: &str, documents: &[String]) -> Result<Vec<f32>> {
        Ok(documents
            .iter()
            .map(|d| {
                overlap(query, d)
                    + if has_keyword(&match_form(d)) {
                        0.5
                    } else {
                        0.0
                    }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fake_chain_extracts_a_conviction() {
        let chain = fake_chain();
        assert!(chain.extraction_ready());
        let text =
            "Formed in 1994. The singer was convicted of incitement in 2004 over neo-nazi lyrics."
                .to_owned();
        let spans = chain
            .s2
            .as_ref()
            .unwrap()
            .tag(std::slice::from_ref(&text))
            .await
            .unwrap();
        let ev: Vec<_> = spans[0].iter().filter(|s| s.label == "EVIDENCE").collect();
        assert_eq!(ev.len(), 1);
        let quote = &text[ev[0].start..ev[0].end];
        assert!(quote.starts_with("The singer"));
        let out = chain
            .s3
            .as_ref()
            .unwrap()
            .classify(&[SeqInput::single(quote)])
            .await
            .unwrap();
        let (idx, _) = out[0].argmax(0).unwrap();
        assert_eq!(
            chain.s3.as_ref().unwrap().info().head_labels(0)[idx],
            "conviction"
        );
        assert_eq!(spans[0].iter().filter(|s| s.label == "DATE").count(), 2);
    }

    #[tokio::test]
    async fn fake_subject_needs_the_name() {
        let s4 = FakeSubject::default();
        let card = "TARGET: Graveland | kind: band | PL".to_owned();
        let p = s4
            .classify_pairs(&[
                (card.clone(), "Graveland played there.".into()),
                (card, "Another band played.".into()),
            ])
            .await
            .unwrap();
        assert!(p[0][0] > 0.5 && p[1][2] > 0.5);
    }

    #[tokio::test]
    async fn fake_embeddings_reflect_overlap() {
        let e = FakeEmbedder::new(256);
        let v = e
            .embed(&[
                "black metal band from Poland".into(),
                "Polish black metal band".into(),
                "tax law reform".into(),
            ])
            .await
            .unwrap();
        let near = crate::inference::embed::cosine(&v[0], &v[1]);
        let far = crate::inference::embed::cosine(&v[0], &v[2]);
        assert!(near > far);
    }
}
