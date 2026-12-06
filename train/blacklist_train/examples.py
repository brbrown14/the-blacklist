"""Training examples from `train_label.located` (v1) and `ref_example_trainable` rows.

Pure functions over the JSON documents of CONTRACT.md section 4. Inputs are
never rebuilt here: the stored `a` / `b` strings are used as they are. The
only texts taken from elsewhere are the card (`located.card`, `inputs.card`)
and `chunk.text` for S1 and S2, as the contract's table says.
"""

from __future__ import annotations

from collections import Counter
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from typing import Any

from . import labels as L

# One tagged span in Unicode code points (Python tokenizers report character offsets).
Span = tuple[str, int, int]  # (kind, start_char, end_char)


@dataclass(frozen=True)
class PairExample:
    """One S1 / S3 / S4 / S5 example: a sequence pair and one label per head (None = not supervised)."""

    uid: str
    a: str
    b: str
    labels: Mapping[str, str | None]
    weight: float = 1.0
    source: str = "teacher"  # teacher | click
    lang: str = ""
    # S1 only: evidence quotes in `b` (code points), used to label windows of a long chunk.
    quotes: tuple[tuple[int, int], ...] = ()


@dataclass(frozen=True)
class TagExample:
    """One S2 example: a text and its spans. `masked` = supervise only the tokens inside the spans."""

    uid: str
    text: str
    spans: tuple[Span, ...]
    masked: bool = False
    weight: float = 1.0
    source: str = "teacher"
    lang: str = ""


Example = PairExample | TagExample


@dataclass
class Build:
    """Examples plus what was left out and why."""

    examples: list[Example] = field(default_factory=list)
    skipped: Counter[str] = field(default_factory=Counter)

    def extend(self, other: Build) -> None:
        self.examples.extend(other.examples)
        self.skipped.update(other.skipped)


def _pair(doc: Any) -> tuple[str, str] | None:
    if isinstance(doc, Mapping) and isinstance(doc.get("a"), str) and isinstance(doc.get("b"), str):
        return doc["a"], doc["b"]
    return None


def _span(doc: Any) -> tuple[int, int] | None:
    """`(start_char, end_char)` of a span document, or None when it is unusable."""
    if not isinstance(doc, Mapping):
        return None
    start, end = doc.get("start_char"), doc.get("end_char")
    if isinstance(start, int) and isinstance(end, int) and 0 <= start < end:
        return start, end
    return None


def _s3_labels(claim_type: Any, polarity: Any) -> dict[str, str | None] | None:
    if L.label_id(L.S3_TYPE, claim_type) is None:
        return None
    return {
        "type": claim_type,
        "polarity": polarity if L.label_id(L.S3_POLARITY, polarity) is not None else None,
    }


def teacher_examples(stage: str, row: Mapping[str, Any], weight: float = 1.0) -> Build:
    """Examples of one `train_label` row for `stage`.

    `row` needs `id`, `status`, `located`, `text` (the chunk text) and optionally `lang`.
    The caller has already filtered on status, `located.v`, input format and split.
    """
    out = Build()
    loc = row.get("located")
    status = row.get("status")
    rid = str(row.get("id"))
    lang = row.get("lang") or ""
    if not isinstance(loc, Mapping) or status not in ("kept", "negative"):
        out.skipped["bad_row"] += 1
        return out
    claims = [c for c in (loc.get("claims") or []) if isinstance(c, Mapping)]

    if stage == "s1":
        s1 = loc.get("s1") if isinstance(loc.get("s1"), Mapping) else {}
        use = s1.get("use", status == "negative")
        label = "not_relevant" if status == "negative" else s1.get("label")
        card, text = loc.get("card"), row.get("text")
        if not use:
            out.skipped["s1_not_used"] += 1
        elif L.label_id(L.S1, label) is None or not isinstance(card, str) or not isinstance(text, str):
            out.skipped["s1_unusable"] += 1
        else:
            quotes = tuple(
                q for c in claims if c.get("status") == "located" and (q := _span(c.get("quote"))) is not None
            )
            out.examples.append(
                PairExample(f"t:{rid}", card, text, {"relevance": label}, weight, "teacher", lang, quotes)
            )
        return out

    if stage == "s2":
        text = row.get("text")
        s2 = loc.get("s2") if isinstance(loc.get("s2"), Mapping) else {}
        if not isinstance(text, str) or not text:
            out.skipped["s2_no_text"] += 1
            return out
        if status == "negative":
            out.examples.append(TagExample(f"t:{rid}", text, (), False, weight, "teacher", lang))
            return out
        spans: list[Span] = []
        for s in s2.get("spans") or []:
            pos = _span(s)
            kind = s.get("label") if isinstance(s, Mapping) else None
            if pos is None or kind not in L.S2_KINDS or pos[1] > len(text):
                out.skipped["s2_bad_span"] += 1
                continue
            spans.append((kind, pos[0], pos[1]))
        complete = s2.get("complete") is True
        if not complete and not spans:
            out.skipped["s2_incomplete_no_spans"] += 1
            return out
        out.examples.append(TagExample(f"t:{rid}", text, tuple(spans), not complete, weight, "teacher", lang))
        return out

    for claim in claims:
        use = claim.get("use") if isinstance(claim.get("use"), Mapping) else {}
        inputs = claim.get("inputs") if isinstance(claim.get("inputs"), Mapping) else {}
        uid = f"t:{rid}:{claim.get('i')}"
        if stage == "s5":
            # Extra pairs (contradiction hypotheses) come with their own inputs.
            for k, extra in enumerate(claim.get("s5_extra") or []):
                pair = _pair(extra)
                label = extra.get("label") if isinstance(extra, Mapping) else None
                if pair is None or L.label_id(L.S5, label) is None:
                    out.skipped["s5_extra_unusable"] += 1
                    continue
                out.examples.append(
                    PairExample(f"{uid}:x{k}", pair[0], pair[1], {"nli": label}, weight, "teacher", lang)
                )
        if not use.get(stage):
            out.skipped[f"{stage}_not_used"] += 1
            continue
        pair = _pair(inputs.get(stage))
        target = claim.get(stage) if isinstance(claim.get(stage), Mapping) else {}
        if stage == "s3":
            lab = _s3_labels(target.get("claim_type"), target.get("polarity"))
        elif stage == "s4":
            lab = (
                {"subject": target.get("label")}
                if L.label_id(L.S4, target.get("label")) is not None
                else None
            )
        elif stage == "s5":
            lab = {"nli": target.get("label")} if L.label_id(L.S5, target.get("label")) is not None else None
        else:
            raise ValueError(f"unknown stage {stage!r}")
        if pair is None or lab is None:
            out.skipped[f"{stage}_unusable"] += 1
            continue
        out.examples.append(PairExample(uid, pair[0], pair[1], lab, weight, "teacher", lang))
    return out


def click_examples(stage: str, row: Mapping[str, Any], weight: float, input_format: str = "in1") -> Build:
    """Examples of one `ref_example_trainable` row for `stage` (at most one).

    `row` needs `claim_id`, `labels`, `inputs`, `text` (the chunk text), optionally `lang`.
    """
    out = Build()
    lab, inp = row.get("labels"), row.get("inputs")
    uid = f"c:{row.get('claim_id')}"
    lang = row.get("lang") or ""
    if not isinstance(lab, Mapping) or not isinstance(inp, Mapping):
        out.skipped["bad_row"] += 1
        return out
    if inp.get("input_format") != input_format:
        out.skipped["other_input_format"] += 1
        return out
    target = lab.get(stage) if isinstance(lab.get(stage), Mapping) else {}
    if not target.get("use"):
        out.skipped[f"{stage}_not_used"] += 1
        return out

    if stage == "s1":
        card, text = inp.get("card"), row.get("text")
        if (
            L.label_id(L.S1, target.get("label")) is None
            or not isinstance(card, str)
            or not isinstance(text, str)
        ):
            out.skipped["s1_unusable"] += 1
            return out
        s2 = lab.get("s2") if isinstance(lab.get("s2"), Mapping) else {}
        quote = _span(s2.get("span"))
        quotes = (quote,) if quote is not None else ()
        out.examples.append(
            PairExample(uid, card, text, {"relevance": target["label"]}, weight, "click", lang, quotes)
        )
    elif stage == "s2":
        text, pos, kind = row.get("text"), _span(target.get("span")), target.get("label")
        if not isinstance(text, str) or pos is None or kind not in L.S2_KINDS or pos[1] > len(text):
            out.skipped["s2_unusable"] += 1
            return out
        # A click gives one positive span only: the loss is masked outside it.
        out.examples.append(TagExample(uid, text, ((kind, pos[0], pos[1]),), True, weight, "click", lang))
    else:
        pair = _pair(inp.get(stage))
        if stage == "s3":
            labels = _s3_labels(target.get("claim_type"), target.get("polarity"))
        elif stage == "s4":
            labels = (
                {"subject": target.get("label")}
                if L.label_id(L.S4, target.get("label")) is not None
                else None
            )
        elif stage == "s5":
            labels = (
                {"nli": target.get("label")} if L.label_id(L.S5, target.get("label")) is not None else None
            )
        else:
            raise ValueError(f"unknown stage {stage!r}")
        if pair is None or labels is None:
            out.skipped[f"{stage}_unusable"] += 1
            return out
        out.examples.append(PairExample(uid, pair[0], pair[1], labels, weight, "click", lang))
    return out


def s1_window_label(
    label: str,
    quotes: Sequence[tuple[int, int]],
    window_range: tuple[int, int] | None,
    n_windows: int,
) -> str | None:
    """Training label of one window of a long S1 chunk; None = leave the window out.

    At run time a chunk longer than the encoder window is scored in overlapping
    windows and the maximum counts. A `relevant` chunk whose evidence quotes are
    known is therefore `relevant` only in the windows that contain part of a
    quote; its other windows are dropped rather than called negative (the
    teacher may have missed evidence there). `window_range` is the code-point
    range of the chunk text the window covers.
    """
    if label != "relevant":
        return label
    if n_windows <= 1 or not quotes or window_range is None:
        return label
    lo, hi = window_range
    if any(start < hi and end > lo for start, end in quotes):
        return label
    return None


def class_counts(examples: Sequence[Example], head: str) -> dict[str, int]:
    counts: Counter[str] = Counter()
    for ex in examples:
        if isinstance(ex, PairExample):
            value = ex.labels.get(head)
            if value is not None:
                counts[value] += 1
        else:
            for kind, _s, _e in ex.spans:
                counts[kind] += 1
    return dict(sorted(counts.items()))
