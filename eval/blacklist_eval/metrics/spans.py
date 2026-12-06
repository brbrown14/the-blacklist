"""Span matching for S2 and for claim matching (metrics.md, "Per-stage metrics").

- **Exact**: identical byte offsets after whitespace trimming.
- **Overlap**: a predicted span matches a reference span when they overlap by
  at least 50% of the **reference** span's bytes.

Offsets are byte offsets into the stored UTF-8 chunk text, half-open
`[start, end)`.
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import dataclass

from blacklist_eval.stats import f1_from_counts

Span = tuple[int, int]
#: Chunk identifier → spans of one tag in that chunk.
SpanMap = Mapping[str, Sequence[Span]]


def overlap_bytes(a: Span, b: Span) -> int:
    """Number of bytes two half-open spans share."""
    return max(0, min(a[1], b[1]) - max(a[0], b[0]))


def covers(pred: Span, ref: Span, min_share: float = 0.5) -> bool:
    """Whether `pred` overlaps `ref` by at least `min_share` of `ref`'s bytes."""
    length = ref[1] - ref[0]
    if length <= 0:
        return False
    return overlap_bytes(pred, ref) >= min_share * length


@dataclass(frozen=True)
class SpanCounts:
    """Matching counts for one chunk (or a sum over chunks)."""

    #: Predicted spans that match a reference span.
    matched_pred: int = 0
    #: Predicted spans that count (those overlapping an ignored span are left out).
    n_pred: int = 0
    #: Reference spans matched by a predicted span.
    matched_ref: int = 0
    n_ref: int = 0

    def __add__(self, other: SpanCounts) -> SpanCounts:
        return SpanCounts(
            self.matched_pred + other.matched_pred,
            self.n_pred + other.n_pred,
            self.matched_ref + other.matched_ref,
            self.n_ref + other.n_ref,
        )

    @property
    def precision(self) -> float:
        """Matched predicted spans over predicted spans (0.0 when none)."""
        return self.matched_pred / self.n_pred if self.n_pred else 0.0

    @property
    def recall(self) -> float:
        """Matched reference spans over reference spans (0.0 when none)."""
        return self.matched_ref / self.n_ref if self.n_ref else 0.0

    @property
    def f1(self) -> float:
        """Harmonic mean of precision and recall (0.0 when both are 0)."""
        p, r = self.precision, self.recall
        return 2 * p * r / (p + r) if p + r else 0.0


def chunk_counts(
    pred: Sequence[Span],
    ref: Sequence[Span],
    *,
    exact: bool,
    ignore: Sequence[Span] = (),
    min_share: float = 0.5,
) -> SpanCounts:
    """Counts for one chunk and one tag.

    `ignore` holds spans whose status is unknown (a reviewed span that is not
    a positive, e.g. a `wrong_subject` rejection): a predicted span that
    matches none of the reference spans but overlaps an ignored one is neither
    a true nor a false positive.
    """
    pred_set = sorted(set(pred))
    ref_set = sorted(set(ref))
    if exact:
        common = set(pred_set) & set(ref_set)
        matched_pred_flags = [p in common for p in pred_set]
        matched_ref = len(common)
    else:
        matched_pred_flags = [any(covers(p, r, min_share) for r in ref_set) for p in pred_set]
        matched_ref = sum(1 for r in ref_set if any(covers(p, r, min_share) for p in pred_set))
    n_pred = 0
    matched_pred = 0
    for p, hit in zip(pred_set, matched_pred_flags, strict=True):
        if hit:
            matched_pred += 1
            n_pred += 1
        elif any(overlap_bytes(p, ig) > 0 for ig in ignore):
            continue
        else:
            n_pred += 1
    return SpanCounts(matched_pred, n_pred, matched_ref, len(ref_set))


def per_chunk_counts(
    pred: SpanMap,
    ref: SpanMap,
    *,
    exact: bool,
    ignore: SpanMap | None = None,
    min_share: float = 0.5,
) -> dict[str, SpanCounts]:
    """Counts per chunk, over the chunks that have at least one reference span.

    Predictions in chunks without a reference span are not counted: nothing
    is known about them (clicks only exist for what was shown).
    """
    out: dict[str, SpanCounts] = {}
    for chunk in sorted(ref):
        if not ref[chunk]:
            continue
        out[chunk] = chunk_counts(
            pred.get(chunk, ()),
            ref[chunk],
            exact=exact,
            ignore=(ignore or {}).get(chunk, ()),
            min_share=min_share,
        )
    return out


def total(counts: Mapping[str, SpanCounts] | Sequence[SpanCounts]) -> SpanCounts:
    """Sum of per-chunk counts."""
    values = counts.values() if isinstance(counts, Mapping) else counts
    result = SpanCounts()
    for c in values:
        result = result + c
    return result


def prf(counts: SpanCounts) -> tuple[float, float, float]:
    """`(precision, recall, f1)` of summed counts."""
    return (counts.precision, counts.recall, counts.f1)


def exact_f1_seqeval(pred: SpanMap, ref: SpanMap, tag: str = "EVIDENCE") -> float:
    """Exact span F1 through seqeval (strict mode, IOB2), as a cross-check of
    `per_chunk_counts(exact=True)`.

    Each chunk becomes a byte-level BIO sequence. The two agree whenever spans
    of the same tag do not overlap or touch inside a chunk, which holds for a
    BIO tagger's output. Needs the optional `seqeval` extra.
    """
    # UNVERIFIED: seqeval ≥ 1.2.2 `f1_score(y_true, y_pred, mode="strict", scheme=IOB2)`.
    from seqeval.metrics import f1_score
    from seqeval.scheme import IOB2

    def bio(spans: Sequence[Span], length: int) -> list[str]:
        tags = ["O"] * length
        for start, end in sorted(set(spans)):
            tags[start] = f"B-{tag}"
            for i in range(start + 1, end):
                tags[i] = f"I-{tag}"
        return tags

    y_true: list[list[str]] = []
    y_pred: list[list[str]] = []
    for chunk in sorted(ref):
        if not ref[chunk]:
            continue
        spans_pred = pred.get(chunk, ())
        length = max([e for _, e in ref[chunk]] + [e for _, e in spans_pred]) + 1
        y_true.append(bio(ref[chunk], length))
        y_pred.append(bio(spans_pred, length))
    if not y_true:
        return 0.0
    return float(f1_score(y_true, y_pred, mode="strict", scheme=IOB2, zero_division=0))


__all__ = [
    "Span",
    "SpanCounts",
    "SpanMap",
    "chunk_counts",
    "covers",
    "exact_f1_seqeval",
    "f1_from_counts",
    "overlap_bytes",
    "per_chunk_counts",
    "prf",
    "total",
]
