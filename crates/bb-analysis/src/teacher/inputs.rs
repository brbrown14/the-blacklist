//! Canonical model inputs for the chain stages S1–S5.
//!
//! Training rows store these strings ready-made (`train_label.located`,
//! `ref_example.inputs`), so the trainer never rebuilds an input. The
//! run-time chain must feed its models the same strings; these builders are
//! the single definition (`train/CONTRACT.md`, "Model inputs").

use bb_core::text::{ceil_char_boundary, floor_char_boundary};

/// Version of the input formats and hypothesis templates below. Stored with
/// every training row; a change invalidates older rows for S3–S5.
pub const INPUT_FORMAT: &str = "in1";

/// Opening marker placed before a span.
pub const SPAN_OPEN: &str = "\u{27E8}e\u{27E9} ";
/// Closing marker placed after a span.
pub const SPAN_CLOSE: &str = " \u{27E8}/e\u{27E9}";

/// Bytes of chunk text kept on each side of a marked span.
pub const SPAN_WINDOW: usize = 600;
/// Bytes of the preceding chunk given to S4 as context.
pub const PREV_TAIL: usize = 600;

/// A sequence pair `(a, b)` as the classifiers take it.
pub type Pair = (String, String);

/// S1 (relevance): the target card and the whole chunk.
#[must_use]
pub fn s1(card: &str, chunk: &str) -> Pair {
    (card.to_owned(), chunk.to_owned())
}

/// The chunk text around `[start, end)` with the span marked. Offsets are
/// clamped to character boundaries.
#[must_use]
pub fn mark_span(text: &str, start: usize, end: usize, window: usize) -> String {
    let start = floor_char_boundary(text, start.min(text.len()));
    let end = ceil_char_boundary(text, end.min(text.len())).max(start);
    let left = floor_char_boundary(text, start.saturating_sub(window));
    let right = ceil_char_boundary(text, end.saturating_add(window).min(text.len()));
    let mut out = String::with_capacity(right - left + SPAN_OPEN.len() + SPAN_CLOSE.len());
    out.push_str(&text[left..start]);
    out.push_str(SPAN_OPEN);
    out.push_str(&text[start..end]);
    out.push_str(SPAN_CLOSE);
    out.push_str(&text[end..right]);
    out
}

/// The last `max` bytes of the preceding chunk (empty when there is none).
#[must_use]
pub fn prev_tail(prev: Option<&str>, max: usize) -> String {
    match prev {
        Some(p) => {
            let from = ceil_char_boundary(p, p.len().saturating_sub(max));
            p[from..].to_owned()
        }
        None => String::new(),
    }
}

/// S3 (claim type and polarity): the card and the marked span in context.
#[must_use]
pub fn s3(card: &str, text: &str, start: usize, end: usize) -> Pair {
    (card.to_owned(), mark_span(text, start, end, SPAN_WINDOW))
}

/// S4 (is the span about the target?): the card and the marked span, with
/// the tail of the preceding chunk in front.
#[must_use]
pub fn s4(card: &str, prev: Option<&str>, text: &str, start: usize, end: usize) -> Pair {
    let tail = prev_tail(prev, PREV_TAIL);
    let marked = mark_span(text, start, end, SPAN_WINDOW);
    let b = if tail.is_empty() {
        marked
    } else {
        format!("{tail}\n{marked}")
    };
    (card.to_owned(), b)
}

/// S5 (entailment): premise = the marked span in context, hypothesis = the
/// claim rendered as a sentence about the target.
#[must_use]
pub fn s5(
    text: &str,
    start: usize,
    end: usize,
    claim_type: &str,
    polarity: &str,
    target_name: &str,
) -> Pair {
    (
        mark_span(text, start, end, SPAN_WINDOW),
        hypothesis(claim_type, polarity, target_name),
    )
}

/// Polarity a claim type always has, whatever the extractor said:
/// `disavowal` and `denial` refute, `accusation_only` supports.
#[must_use]
pub fn normalise_polarity<'a>(claim_type: &str, polarity: &'a str) -> &'a str {
    match claim_type {
        "disavowal" | "denial" => "refutes",
        "accusation_only" => "supports",
        _ => polarity,
    }
}

/// The S5 hypothesis for a claim about `name`.
// DEVIATION: verification.md keeps the templates in `config/hypotheses.v1.toml`;
// that file is empty in this tree, so the templates are embedded here and
// versioned by `INPUT_FORMAT`.
#[must_use]
pub fn hypothesis(claim_type: &str, polarity: &str, name: &str) -> String {
    let polarity = normalise_polarity(claim_type, polarity);
    let refutes = polarity == "refutes";
    match claim_type {
        "self_identification" if refutes => {
            format!("{name} describes itself as opposed to far-right ideology.")
        }
        "self_identification" => {
            format!("{name} describes itself as far-right, national socialist or white-power.")
        }
        "lyrics" if refutes => format!("The lyrics of {name} oppose racism or far-right ideology."),
        "lyrics" => format!(
            "The lyrics or titles of {name} contain racist, antisemitic or far-right content."
        ),
        "imagery" if refutes => format!("{name} rejects the use of far-right symbols."),
        "imagery" => format!(
            "{name} uses far-right or Nazi symbols in its artwork, merchandise or performances."
        ),
        "statement" if refutes => {
            format!("A member of {name} made a statement against far-right ideology.")
        }
        "statement" => format!(
            "A member of {name} made a statement endorsing far-right, racist or antisemitic views."
        ),
        "member_org_membership" if refutes => {
            format!("A member of {name} is not, or is no longer, part of a far-right organisation.")
        }
        "member_org_membership" => {
            format!("A member of {name} belongs or belonged to a far-right organisation.")
        }
        "conviction" if refutes => {
            format!("{name} or one of its members was acquitted of a far-right related offence.")
        }
        "conviction" => {
            format!("{name} or one of its members was convicted of a far-right related offence.")
        }
        "label_affiliation" if refutes => {
            format!("{name} ended or refused work with a far-right label.")
        }
        "label_affiliation" => format!("{name} released music on a far-right label."),
        "festival" if refutes => {
            format!("{name} refused or cancelled an appearance at a far-right event.")
        }
        "festival" => format!("{name} performed at, or was booked for, a far-right event."),
        "split" if refutes => {
            format!("{name} refused or withdrew from a release or show with a far-right band.")
        }
        "split" => format!("{name} shared a release or a bill with a far-right band."),
        "disavowal" => format!("{name} distances itself from far-right ideology or associations."),
        "accusation_only" => format!("{name} has been accused of far-right involvement."),
        "denial" => format!("{name} denies an accusation of far-right involvement."),
        _ => format!("The passage states something about far-right involvement of {name}."),
    }
}

/// The hypothesis a supported disavowal or denial contradicts (used to make
/// `contradiction` examples for S5).
#[must_use]
pub fn contradicted_hypothesis(claim_type: &str, name: &str) -> Option<String> {
    match claim_type {
        "disavowal" => Some(hypothesis("self_identification", "supports", name)),
        "denial" => Some(format!("{name} admits far-right involvement.")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn span_is_marked_inside_its_window() {
        let text = "aaaa bbbb cccc dddd";
        let m = mark_span(text, 5, 9, 3);
        assert_eq!(m, format!("aa {SPAN_OPEN}bbbb{SPAN_CLOSE} cc"));
    }

    #[test]
    fn offsets_are_clamped_to_char_boundaries() {
        let text = "żółć is here";
        let m = mark_span(text, 1, 3, 100);
        assert!(m.contains(SPAN_OPEN));
        assert!(mark_span(text, 500, 900, 10).ends_with(SPAN_CLOSE));
    }

    #[test]
    fn fixed_polarities() {
        assert_eq!(normalise_polarity("denial", "supports"), "refutes");
        assert_eq!(normalise_polarity("accusation_only", "neutral"), "supports");
        assert_eq!(normalise_polarity("lyrics", "neutral"), "neutral");
    }

    #[test]
    fn hypotheses_name_the_target() {
        for t in [
            "self_identification",
            "lyrics",
            "imagery",
            "statement",
            "member_org_membership",
            "conviction",
            "label_affiliation",
            "festival",
            "split",
            "disavowal",
            "accusation_only",
            "denial",
        ] {
            assert!(hypothesis(t, "supports", "Nebelturm").contains("Nebelturm"));
            assert_ne!(
                hypothesis(t, "supports", "X"),
                hypothesis("unknown", "supports", "X")
            );
        }
        assert_ne!(
            hypothesis("festival", "supports", "X"),
            hypothesis("festival", "refutes", "X")
        );
        assert!(contradicted_hypothesis("lyrics", "X").is_none());
    }

    #[test]
    fn s4_prepends_previous_tail() {
        let (_, b) = s4("card", Some("previous chunk"), "some text here", 5, 9);
        assert!(b.starts_with("previous chunk\n"));
        assert_eq!(prev_tail(None, 10), "");
    }
}
