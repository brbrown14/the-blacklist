//! S2 — the span tagger (`claim-extraction.md` "S2").
//!
//! The tagger returns labelled byte ranges into `chunk.text`. This module
//! decodes them: edges are snapped to character boundaries and trimmed,
//! `EVIDENCE` spans outside the length limits are marked dropped, at most
//! `max_spans` evidence spans per chunk stay candidates (highest mean token
//! probability first), and `SPEAKER`, `REL_ENTITY` and `DATE` spans are
//! attached to the evidence span in the same sentence, or to the nearest one
//! within 200 characters. The preceding chunk is never fed to S2.

use bb_core::inference::{TagSpan, TokenTagger};
use bb_core::text::{ceil_char_boundary, floor_char_boundary};
use bb_core::{Error, Result};

use super::{
    dropped, sentence_bounds, sentence_range_of, AuxSpan, SpanOut, DATE, EVIDENCE, REL_ENTITY,
    SPEAKER,
};
use crate::verify::{normalise_for_match, MIN_QUOTE_WORDS};

/// Maximum distance, in characters, between an auxiliary span and the
/// evidence span it is attached to when they are not in the same sentence.
pub const ATTACH_MAX_CHARS: usize = 200;

/// Length limits and the per-chunk cap (`[analysis.chain]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpanLimits {
    /// Minimum evidence span length in characters.
    pub min_chars: usize,
    /// Maximum evidence span length in characters.
    pub max_chars: usize,
    /// Evidence spans kept per chunk.
    pub max_spans: usize,
}

/// Runs the tagger over chunk texts; one span list per text, in input order.
pub async fn tag(model: &dyn TokenTagger, texts: &[String]) -> Result<Vec<Vec<TagSpan>>> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let out = model.tag(texts).await?;
    if out.len() != texts.len() {
        return Err(Error::internal(format!(
            "S2 returned {} outputs for {} inputs",
            out.len(),
            texts.len()
        )));
    }
    Ok(out)
}

/// Snaps a byte range outward to character boundaries and trims whitespace.
fn snap(text: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    let len = text.len();
    // An empty range stays empty; snapping must not widen it to a character.
    if start >= end {
        return None;
    }
    let s = floor_char_boundary(text, start.min(len));
    let e = ceil_char_boundary(text, end.min(len));
    if s >= e {
        return None;
    }
    let slice = text.get(s..e)?;
    let lead = slice.len() - slice.trim_start().len();
    let trimmed = slice.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some((s + lead, s + lead + trimmed.len()))
    }
}

/// Characters between two byte ranges (0 when they overlap or touch).
fn gap_chars(text: &str, a: (usize, usize), b: (usize, usize)) -> usize {
    let between = if a.1 <= b.0 {
        text.get(a.1..b.0)
    } else if b.1 <= a.0 {
        text.get(b.1..a.0)
    } else {
        return 0;
    };
    between.map_or(usize::MAX, |s| s.chars().count())
}

/// Decodes the tagger output of one chunk into evidence spans (text order,
/// dropped ones included with their reason) and the auxiliary spans.
#[must_use]
pub fn decode(text: &str, raw: &[TagSpan], limits: &SpanLimits) -> (Vec<SpanOut>, Vec<AuxSpan>) {
    let mut evidence: Vec<SpanOut> = Vec::new();
    let mut aux: Vec<AuxSpan> = Vec::new();

    for r in raw {
        let Some((start, end)) = snap(text, r.start, r.end) else {
            continue;
        };
        let label = r.label.as_str();
        if label == EVIDENCE {
            if evidence.iter().any(|e| e.start == start && e.end == end) {
                continue;
            }
            let mut span = SpanOut::evidence(start, end, r.score);
            let normalised = normalise_for_match(&text[start..end]).text;
            let chars = normalised.chars().count();
            if chars < limits.min_chars || normalised.split_whitespace().count() < MIN_QUOTE_WORDS {
                span.dropped = Some(dropped::TOO_SHORT.to_owned());
            } else if chars > limits.max_chars {
                span.dropped = Some(dropped::TOO_LONG.to_owned());
            }
            evidence.push(span);
        } else if label == SPEAKER || label == REL_ENTITY || label == DATE {
            aux.push(AuxSpan {
                start,
                end,
                label: label.to_owned(),
                score: r.score,
            });
        }
    }

    evidence.sort_by_key(|s| (s.start, s.end));
    aux.sort_by_key(|s| (s.start, s.end));

    // Cap: the best `max_spans` live spans stay.
    let mut live: Vec<usize> = (0..evidence.len())
        .filter(|i| evidence[*i].live())
        .collect();
    live.sort_by(|a, b| {
        evidence[*b]
            .score
            .partial_cmp(&evidence[*a].score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(evidence[*a].start.cmp(&evidence[*b].start))
    });
    for idx in live.into_iter().skip(limits.max_spans) {
        evidence[idx].dropped = Some(dropped::OVER_CAP.to_owned());
    }

    attach(text, &mut evidence, &aux);
    (evidence, aux)
}

/// Attaches each auxiliary span to one live evidence span.
fn attach(text: &str, evidence: &mut [SpanOut], aux: &[AuxSpan]) {
    let sentences = sentence_bounds(text);
    // Per evidence span and label: the distance of the attached span.
    let mut best: Vec<[Option<(bool, usize)>; 3]> = vec![[None; 3]; evidence.len()];
    for a in aux {
        let slot = match a.label.as_str() {
            SPEAKER => 0,
            REL_ENTITY => 1,
            _ => 2,
        };
        let a_sentence = sentence_range_of(&sentences, a.start, a.end);
        let mut choice: Option<(usize, bool, usize)> = None;
        for (i, e) in evidence.iter().enumerate() {
            if !e.live() {
                continue;
            }
            let e_sentence = sentence_range_of(&sentences, e.start, e.end);
            let same = a_sentence.0 < e_sentence.1 && e_sentence.0 < a_sentence.1;
            let gap = gap_chars(text, (a.start, a.end), (e.start, e.end));
            if !same && gap > ATTACH_MAX_CHARS {
                continue;
            }
            let better = choice.is_none_or(|(_, c_same, c_gap)| (!same, gap) < (!c_same, c_gap));
            if better {
                choice = Some((i, same, gap));
            }
        }
        let Some((i, same, gap)) = choice else {
            continue;
        };
        let replace = best[i][slot].is_none_or(|(b_same, b_gap)| (!same, gap) < (!b_same, b_gap));
        if replace {
            best[i][slot] = Some((same, gap));
            match slot {
                0 => evidence[i].speaker = Some(a.clone()),
                1 => evidence[i].rel_entity = Some(a.clone()),
                _ => evidence[i].date = Some(a.clone()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> SpanLimits {
        SpanLimits {
            min_chars: 12,
            max_chars: 600,
            max_spans: 2,
        }
    }

    fn span(text: &str, needle: &str, label: &str, score: f32) -> TagSpan {
        let start = text.find(needle).unwrap();
        TagSpan {
            label: label.into(),
            start,
            end: start + needle.len(),
            score,
        }
    }

    #[test]
    fn decodes_limits_cap_and_attachments() {
        let text = "Formed in 1994. According to Der Spiegel, the singer was convicted in 2004. Too short. \
                    The band released a split on Example Records. They later played a festival near Berlin.";
        let raw = vec![
            span(text, "the singer was convicted in 2004.", EVIDENCE, 0.9),
            span(text, "Too short.", EVIDENCE, 0.95),
            span(
                text,
                "The band released a split on Example Records.",
                EVIDENCE,
                0.8,
            ),
            span(
                text,
                "They later played a festival near Berlin.",
                EVIDENCE,
                0.5,
            ),
            span(text, "Der Spiegel", SPEAKER, 0.9),
            span(text, "2004", DATE, 0.9),
            span(text, "1994", DATE, 0.9),
            span(text, "Example Records", REL_ENTITY, 0.9),
        ];
        let (ev, aux) = decode(text, &raw, &limits());
        assert_eq!(ev.len(), 4);
        assert_eq!(aux.len(), 4);
        assert!(ev[0].live());
        assert_eq!(ev[1].dropped.as_deref(), Some(dropped::TOO_SHORT));
        assert!(ev[2].live());
        assert_eq!(ev[3].dropped.as_deref(), Some(dropped::OVER_CAP));
        assert_eq!(
            &text[ev[0].speaker.as_ref().unwrap().start..ev[0].speaker.as_ref().unwrap().end],
            "Der Spiegel"
        );
        let d = ev[0].date.as_ref().unwrap();
        assert_eq!(&text[d.start..d.end], "2004");
        let r = ev[2].rel_entity.as_ref().unwrap();
        assert_eq!(&text[r.start..r.end], "Example Records");
        assert!(ev[2].date.is_none());
    }

    #[test]
    fn snaps_and_trims() {
        let text = "  Zażółć gęślą jaźń tutaj.  ";
        let inside = text.find('ż').unwrap() + 1;
        let raw = vec![TagSpan {
            label: EVIDENCE.into(),
            start: 0,
            end: text.len() + 10,
            score: 0.7,
        }];
        let (ev, _) = decode(text, &raw, &limits());
        assert_eq!(&text[ev[0].start..ev[0].end], "Zażółć gęślą jaźń tutaj.");
        assert!(snap(text, inside, inside + 1).is_some());
        assert!(snap(text, 5, 5).is_none());
    }
}
