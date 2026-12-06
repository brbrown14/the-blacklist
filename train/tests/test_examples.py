"""Input building from the documents of CONTRACT.md section 4."""

from blacklist_train.bio import decode_bio, tag_tokens
from blacklist_train.examples import (
    PairExample,
    TagExample,
    click_examples,
    s1_window_label,
    teacher_examples,
)
from blacklist_train.labels import IGNORE, S2

CARD = "Ashen Verdict (band, Norway, active 1994–)"
TEXT = "In 1996 the band Hrafn said: we stand for something ugly and we will not apologise."

LOCATED = {
    "v": 1,
    "input_format": "in1",
    "split": "train",
    "card": CARD,
    "s1": {"label": "relevant", "use": True},
    "s2": {
        "complete": True,
        "spans": [
            {"label": "EVIDENCE", "start": 18, "end": 82, "start_char": 18, "end_char": 82},
            {"label": "SPEAKER", "start": 18, "end": 23, "start_char": 18, "end_char": 23},
            {"label": "DATE", "start": 3, "end": 7, "start_char": 3, "end_char": 7},
        ],
    },
    "claims": [
        {
            "i": 0,
            "status": "located",
            "quote": {"start": 18, "end": 82, "start_char": 18, "end_char": 82, "how": "exact"},
            "verdict": "supported",
            "s3": {"claim_type": "statement", "polarity": "supports"},
            "s4": {"label": "yes"},
            "s5": {"label": "entailment", "hypothesis": "H"},
            "use": {"s2": True, "s3": True, "s4": True, "s5": True},
            "inputs": {
                "s3": {"a": CARD, "b": "…⟨e⟩ Hrafn said ⟨/e⟩…"},
                "s4": {"a": CARD, "b": "tail\n…⟨e⟩ Hrafn said ⟨/e⟩…"},
                "s5": {"a": "…⟨e⟩ Hrafn said ⟨/e⟩…", "b": "H"},
            },
            "s5_extra": [{"a": "premise", "b": "not H", "label": "contradiction"}],
        },
        {"i": 1, "status": "rejected", "reject": "quote_not_found", "about_target": True},
    ],
}
ROW = {"id": "r1", "status": "kept", "located": LOCATED, "text": TEXT, "lang": "en"}


def test_teacher_s1_uses_card_and_chunk_text():
    (ex,) = teacher_examples("s1", ROW).examples
    assert isinstance(ex, PairExample)
    assert (ex.a, ex.b) == (CARD, TEXT)
    assert ex.labels == {"relevance": "relevant"}
    assert ex.quotes == ((18, 82),)
    assert ex.weight == 1.0 and ex.source == "teacher"


def test_negative_row_is_not_relevant_and_all_o():
    row = {"id": "n1", "status": "negative", "located": {"v": 1, "card": CARD}, "text": TEXT}
    (s1,) = teacher_examples("s1", row).examples
    assert s1.labels == {"relevance": "not_relevant"}
    (s2,) = teacher_examples("s2", row).examples
    assert isinstance(s2, TagExample) and s2.spans == () and not s2.masked


def test_teacher_s2_spans_and_incomplete_rows():
    (ex,) = teacher_examples("s2", ROW).examples
    assert ex.spans == (("EVIDENCE", 18, 82), ("SPEAKER", 18, 23), ("DATE", 3, 7))
    assert not ex.masked
    incomplete = {**ROW, "located": {**LOCATED, "s2": {**LOCATED["s2"], "complete": False}}}
    (masked,) = teacher_examples("s2", incomplete).examples
    assert masked.masked


def test_teacher_s3_s4_take_the_stored_inputs_verbatim():
    (s3,) = teacher_examples("s3", ROW).examples
    assert (s3.a, s3.b) == (CARD, "…⟨e⟩ Hrafn said ⟨/e⟩…")
    assert s3.labels == {"type": "statement", "polarity": "supports"}
    (s4,) = teacher_examples("s4", ROW).examples
    assert s4.b.startswith("tail\n") and s4.labels == {"subject": "yes"}


def test_teacher_s5_includes_extras_and_counts_rejected_claims():
    built = teacher_examples("s5", ROW)
    assert [e.labels["nli"] for e in built.examples] == ["contradiction", "entailment"]
    assert built.skipped["s5_not_used"] == 1  # the rejected claim


def test_unknown_labels_and_unused_stages_are_left_out():
    claim = {**LOCATED["claims"][0], "s3": {"claim_type": "invented", "polarity": "supports"}}
    row = {**ROW, "located": {**LOCATED, "claims": [claim]}}
    built = teacher_examples("s3", row)
    assert built.examples == [] and built.skipped["s3_unusable"] == 1
    claim = {**LOCATED["claims"][0], "use": {"s3": False}}
    assert teacher_examples("s3", {**ROW, "located": {**LOCATED, "claims": [claim]}}).examples == []


def test_s3_none_without_polarity_masks_the_polarity_head():
    claim = {**LOCATED["claims"][0], "s3": {"claim_type": "none"}}
    (ex,) = teacher_examples("s3", {**ROW, "located": {**LOCATED, "claims": [claim]}}).examples
    assert ex.labels == {"type": "none", "polarity": None}


CLICK = {
    "claim_id": "c1",
    "split": "train",
    "text": TEXT,
    "labels": {
        "s1": {"label": "relevant", "use": True},
        "s2": {
            "span": {"start": 18, "end": 82, "start_char": 18, "end_char": 82},
            "label": "EVIDENCE",
            "use": True,
        },
        "s3": {"claim_type": "statement", "polarity": "supports", "use": True},
        "s4": {"label": "no", "use": True},
        "s5": {"label": "entailment", "use": False},
    },
    "inputs": {
        "input_format": "in1",
        "card": CARD,
        "s3": {"a": CARD, "b": "w3"},
        "s4": {"a": CARD, "b": "w4"},
        "s5": {"a": "w5", "b": "H"},
    },
}


def test_click_examples_carry_the_click_weight():
    (s4,) = click_examples("s4", CLICK, 5.0).examples
    assert (s4.a, s4.b, s4.labels, s4.weight, s4.source) == (CARD, "w4", {"subject": "no"}, 5.0, "click")
    (s1,) = click_examples("s1", CLICK, 5.0).examples
    assert (s1.a, s1.b) == (CARD, TEXT) and s1.quotes == ((18, 82),)


def test_click_s2_is_one_masked_span():
    (ex,) = click_examples("s2", CLICK, 5.0).examples
    assert ex.masked and ex.spans == (("EVIDENCE", 18, 82),)


def test_click_respects_use_and_input_format():
    assert click_examples("s5", CLICK, 5.0).examples == []
    other = {**CLICK, "inputs": {**CLICK["inputs"], "input_format": "in2"}}
    built = click_examples("s4", other, 5.0)
    assert built.examples == [] and built.skipped["other_input_format"] == 1


def test_s1_window_label():
    assert s1_window_label("not_relevant", [(5, 9)], (100, 200), 2) == "not_relevant"
    assert s1_window_label("relevant", [(5, 9)], (0, 50), 1) == "relevant"
    assert s1_window_label("relevant", [], (100, 200), 2) == "relevant"
    assert s1_window_label("relevant", [(150, 160)], (100, 200), 2) == "relevant"
    assert s1_window_label("relevant", [(5, 9)], (100, 200), 2) is None


# ---- BIO ----

#          0123456789012345678
BIO_TEXT = "In 1996 Hrafn said x"
OFFSETS = [(0, 0), (0, 2), (2, 7), (7, 13), (13, 18), (18, 20), (0, 0)]  # <s> In ▁1996 ▁Hrafn ▁said ▁x </s>


def _names(tags):
    return [S2[t] if t != IGNORE else None for t in tags]


def test_tag_tokens_bio():
    tags = tag_tokens(OFFSETS, [("DATE", 3, 7), ("EVIDENCE", 8, 18)])
    assert _names(tags) == [None, "O", "B-DATE", "B-EVIDENCE", "I-EVIDENCE", "O", None]


def test_evidence_wins_over_a_nested_span():
    tags = tag_tokens(OFFSETS, [("SPEAKER", 8, 13), ("EVIDENCE", 8, 18)])
    assert _names(tags) == [None, "O", "O", "B-EVIDENCE", "I-EVIDENCE", "O", None]


def test_adjacent_spans_of_one_kind_start_with_b():
    tags = tag_tokens(OFFSETS, [("DATE", 3, 7), ("DATE", 8, 13)])
    assert _names(tags)[2:4] == ["B-DATE", "B-DATE"]


def test_masked_rows_supervise_only_the_span():
    tags = tag_tokens(OFFSETS, [("EVIDENCE", 8, 18)], masked=True)
    assert _names(tags) == [None, None, None, "B-EVIDENCE", "I-EVIDENCE", None, None]


def test_decode_bio_round_trip_and_trimming():
    spans = [("DATE", 3, 7), ("EVIDENCE", 8, 18)]
    tags = tag_tokens(OFFSETS, spans)
    # Token offsets include the leading space; the decoder trims it, like the Rust one.
    assert decode_bio(tags, OFFSETS, BIO_TEXT) == spans


def test_decode_bio_is_lenient_about_i_without_b():
    tags = [IGNORE, 0, 0, S2.index("I-EVIDENCE"), S2.index("I-EVIDENCE"), 0, IGNORE]
    assert decode_bio(tags, OFFSETS, BIO_TEXT) == [("EVIDENCE", 8, 18)]
