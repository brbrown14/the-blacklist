"""Per-stage metrics of the run-time chain (metrics.md, "Per-stage metrics").

The same functions serve both bases: claim clicks (reviewed mode) and the
teacher hold-out (provisional mode). Every headline metric is also printed per
language for languages with at least 30 items.
"""

from __future__ import annotations

import math
from collections import Counter, defaultdict
from collections.abc import Callable, Sequence
from dataclasses import dataclass

import numpy as np

from blacklist_eval import constants as C
from blacklist_eval.metrics.base import BASIS_CLICKS, BASIS_SYSTEM, Metric, MetricContext
from blacklist_eval.metrics.items import StageExample
from blacklist_eval.metrics.spans import Span, SpanCounts, SpanMap, per_chunk_counts, total
from blacklist_eval.stats import f1_from_counts

# ---------------------------------------------------------------------------
# pure functions
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class ClassScore:
    """Precision, recall, F1 and support of one class."""

    label: str
    precision: float
    recall: float
    f1: float
    #: Number of true items of the class.
    support: int


def per_class_scores(y_true: Sequence[str], y_pred: Sequence[str]) -> list[ClassScore]:
    """One-vs-rest scores for every label present in the truth or the prediction."""
    if len(y_true) != len(y_pred):
        raise ValueError("y_true and y_pred must have the same length")
    true_counts = Counter(y_true)
    pred_counts = Counter(y_pred)
    hits = Counter(t for t, p in zip(y_true, y_pred, strict=True) if t == p)
    scores: list[ClassScore] = []
    for label in sorted(set(true_counts) | set(pred_counts)):
        tp = hits[label]
        fp = pred_counts[label] - tp
        fn = true_counts[label] - tp
        precision, recall, f1 = f1_from_counts(tp, fp, fn)
        scores.append(ClassScore(label, precision, recall, f1, tp + fn))
    return scores


def macro_f1(y_true: Sequence[str], y_pred: Sequence[str]) -> float:
    """Unweighted mean of per-class F1 over the labels present in the truth or
    the prediction (`none` included). NaN for no items."""
    if not y_true:
        return math.nan
    scores = per_class_scores(y_true, y_pred)
    return sum(s.f1 for s in scores) / len(scores)


def s4_correct(subject_true: str, subject_pred: str) -> bool:
    """S4 correctness: `cannot_tell` counts as wrong for `yes` items and as
    right for `no` items (it keeps the claim out of the usable set)."""
    if subject_true == "yes":
        return subject_pred == "yes"
    return subject_pred in ("no", "cannot_tell")


# ---------------------------------------------------------------------------
# metric builders
# ---------------------------------------------------------------------------


def _langs(
    examples: Sequence[StageExample], used: Callable[[StageExample], bool], ctx: MetricContext
) -> list[str]:
    counts = Counter(e.lang for e in examples if used(e) and e.lang)
    return sorted(lang for lang, n in counts.items() if n >= ctx.min_lang_items)


def _slice_suffixes(
    examples: Sequence[StageExample], used: Callable[[StageExample], bool], ctx: MetricContext
) -> list[tuple[str, str, list[StageExample]]]:
    """`(key suffix, label suffix, examples)` for the whole set and each language."""
    out = [("", "", [e for e in examples if used(e)])]
    for lang in _langs(examples, used, ctx):
        subset = [e for e in examples if used(e) and e.lang == lang]
        out.append((f"#lang={lang}", f", {lang}", subset))
    return out


def s3_metrics(
    examples: Sequence[StageExample], ctx: MetricContext, basis: str = BASIS_CLICKS
) -> tuple[list[Metric], list[dict[str, object]]]:
    """Macro-F1 over `claim_type`, per-type F1 and polarity accuracy.

    Returns the metrics and the per-type table (`type, n, precision, recall,
    f1, thin`)."""
    metrics: list[Metric] = []

    def typed(e: StageExample) -> bool:
        return e.type_true is not None and e.type_pred is not None

    table: list[dict[str, object]] = []
    for suffix, where, subset in _slice_suffixes(examples, typed, ctx):
        y_true = [str(e.type_true) for e in subset]
        y_pred = [str(e.type_pred) for e in subset]
        true_arr, pred_arr = np.asarray(y_true, dtype=object), np.asarray(y_pred, dtype=object)

        def stat(idx: np.ndarray, t: np.ndarray = true_arr, p: np.ndarray = pred_arr) -> float:
            return macro_f1(list(t[idx]), list(p[idx]))

        metrics.append(
            ctx.value(
                f"stage.s3.macro_f1{suffix}",
                f"S3 macro-F1 over claim_type{where}",
                macro_f1(y_true, y_pred),
                n=len(subset),
                ci=ctx.bootstrap(stat, len(subset)),
                basis=basis,
                target="≥ 0.75" if not suffix else None,
            )
        )
        if not suffix:
            for score in per_class_scores(y_true, y_pred):
                thin = 0 < score.support < ctx.thin_n
                table.append(
                    {
                        "type": score.label,
                        "n": score.support,
                        "precision": score.precision,
                        "recall": score.recall,
                        "f1": score.f1,
                        "thin": thin,
                    }
                )
                metrics.append(
                    ctx.value(
                        f"stage.s3.f1.{score.label}",
                        f"S3 F1, {score.label}",
                        score.f1,
                        n=score.support,
                        basis=basis,
                    )
                )

    def polar(e: StageExample) -> bool:
        return e.polarity_true is not None and e.polarity_pred is not None

    for suffix, where, subset in _slice_suffixes(examples, polar, ctx):
        metrics.append(
            ctx.rate(
                f"stage.s3.polarity_acc{suffix}",
                f"S3 polarity accuracy{where}",
                sum(1 for e in subset if e.polarity_true == e.polarity_pred),
                len(subset),
                basis=basis,
                target="≥ 0.90" if not suffix else None,
            )
        )
    return (metrics, table)


def s4_metrics(
    examples: Sequence[StageExample], ctx: MetricContext, basis: str = BASIS_CLICKS
) -> list[Metric]:
    """Subject-attribution accuracy, namesake trap rate, trap rate."""
    metrics: list[Metric] = []

    def used(e: StageExample) -> bool:
        return e.subject_true in ("yes", "no") and e.subject_pred is not None

    unmatched = sum(
        1 for e in examples if e.subject_true in ("yes", "no") and e.subject_pred is None
    )
    note = (
        f"{unmatched} reviewed item(s) had no candidate claim and are left out"
        if unmatched
        else None
    )
    for suffix, where, subset in _slice_suffixes(examples, used, ctx):
        metrics.append(
            ctx.rate(
                f"stage.s4.accuracy{suffix}",
                f"S4 subject-attribution accuracy{where}",
                sum(1 for e in subset if s4_correct(str(e.subject_true), str(e.subject_pred))),
                len(subset),
                basis=basis,
                target="≥ 0.90" if not suffix else None,
                note=note if not suffix else None,
            )
        )
    traps = [e for e in examples if used(e) and e.subject_true == "no"]
    namesake = [e for e in traps if e.namesake]
    metrics.append(
        ctx.rate(
            "stage.s4.namesake_trap_rate",
            "S4 namesake trap rate",
            sum(1 for e in namesake if e.subject_pred == "yes"),
            len(namesake),
            basis=basis,
            target="≤ 0.02",
        )
    )
    metrics.append(
        ctx.rate(
            "stage.s4.trap_rate",
            "S4 trap rate, all subject = no items",
            sum(1 for e in traps if e.subject_pred == "yes"),
            len(traps),
            basis=basis,
            target="≤ 0.02",
        )
    )
    return metrics


def s5_metrics(
    examples: Sequence[StageExample], ctx: MetricContext, basis: str = BASIS_CLICKS
) -> list[Metric]:
    """Supported precision and supported recall at `θ_sup`."""
    metrics: list[Metric] = []

    def used(e: StageExample) -> bool:
        return e.s5_true is not None and e.s5_pred is not None

    for suffix, where, subset in _slice_suffixes(examples, used, ctx):
        said_supported = [e for e in subset if e.s5_pred == "supported"]
        metrics.append(
            ctx.rate(
                f"stage.s5.supported_precision{suffix}",
                f"S5 supported precision{where}",
                sum(1 for e in said_supported if e.s5_true),
                len(said_supported),
                basis=basis,
                target="≥ 0.95" if not suffix else None,
            )
        )
        approved = [e for e in subset if e.s5_true]
        metrics.append(
            ctx.rate(
                f"stage.s5.supported_recall{suffix}",
                f"S5 supported recall at θ_sup{where}",
                sum(1 for e in approved if e.s5_pred == "supported"),
                len(approved),
                basis=basis,
            )
        )
    return metrics


def s5_unclear_share(verdicts: Sequence[str | None], ctx: MetricContext) -> Metric:
    """Share of S5 decisions that are `unclear` (alert above 30% in 04)."""
    decided = [v for v in verdicts if v in ("supported", "unsupported", "unclear")]
    return ctx.rate(
        "stage.s5.unclear_share",
        "S5 unclear share",
        sum(1 for v in decided if v == "unclear"),
        len(decided),
        basis=BASIS_SYSTEM,
        note="over every candidate claim S5 decided; alert > 0.30",
    )


def s1_metrics(
    positive_probs: Sequence[float | None],
    n_failed: int,
    all_probs: Sequence[float],
    theta: float,
    ctx: MetricContext,
    basis: str = BASIS_CLICKS,
    n_missing: int = 0,
) -> list[Metric]:
    """S1 recall at `θ₁` and pass rate.

    `positive_probs`: `p_relevant` of each positive chunk (chunks of approved
    claims, spot-check spans, teacher-positive chunks). `n_failed`: positive
    chunks of errored bands, counted as misses. `n_missing`: positive chunks
    the run has no S1 score for; they are left out and reported.
    """
    scored = [p for p in positive_probs if p is not None]
    hits = sum(1 for p in scored if p >= theta)
    note = f"θ₁ = {theta:g}"
    if n_missing:
        note += f"; {n_missing} positive chunk(s) without an S1 score left out"
    return [
        ctx.rate(
            "stage.s1.recall",
            "S1 recall at θ₁",
            hits,
            len(scored) + n_failed,
            basis=basis,
            target="≥ 0.98",
            note=note,
        ),
        ctx.rate(
            "stage.s1.pass_rate",
            "S1 pass rate (share of chunks kept; a cost signal)",
            sum(1 for p in all_probs if p >= theta),
            len(all_probs),
            basis=BASIS_SYSTEM,
            note=f"θ₁ = {theta:g}",
        ),
    ]


def s2_metrics(
    pred: dict[str, SpanMap],
    ref: dict[str, SpanMap],
    ctx: MetricContext,
    *,
    ignore: SpanMap | None = None,
    chunk_lang: dict[str, str] | None = None,
    basis: str = BASIS_CLICKS,
) -> list[Metric]:
    """Span F1, exact and overlap, for `EVIDENCE`; overlap F1 for the other tags.

    `pred` and `ref` map a tag to `chunk → spans`. `ignore` applies to
    `EVIDENCE` only.
    """
    metrics: list[Metric] = []

    def f1_metric(
        key: str, label: str, counts: dict[str, SpanCounts], target: str | None
    ) -> Metric:
        chunks = sorted(counts)
        values = [counts[c] for c in chunks]

        def stat(idx: np.ndarray) -> float:
            return total([values[int(i)] for i in idx]).f1

        summed = total(values)
        return ctx.value(
            key,
            label,
            summed.f1 if values else math.nan,
            n=summed.n_ref,
            ci=ctx.bootstrap(stat, len(values)),
            basis=basis,
            target=target,
            note=f"precision {summed.precision:.3f}, recall {summed.recall:.3f}; "
            f"{summed.n_pred} predicted, {summed.n_ref} reference span(s) in "
            f"{len(values)} chunk(s)",
        )

    evidence_pred = pred.get("EVIDENCE", {})
    evidence_ref = ref.get("EVIDENCE", {})
    if evidence_ref:
        overlap = per_chunk_counts(evidence_pred, evidence_ref, exact=False, ignore=ignore)
        exact = per_chunk_counts(evidence_pred, evidence_ref, exact=True, ignore=ignore)
        metrics.append(
            f1_metric("stage.s2.f1_overlap", "S2 span F1, overlap (EVIDENCE)", overlap, "≥ 0.80")
        )
        metrics.append(f1_metric("stage.s2.f1_exact", "S2 span F1, exact (EVIDENCE)", exact, None))
        if chunk_lang:
            per_lang: dict[str, dict[str, SpanCounts]] = defaultdict(dict)
            for chunk, counts in overlap.items():
                lang = chunk_lang.get(chunk)
                if lang:
                    per_lang[lang][chunk] = counts
            for lang in sorted(per_lang):
                if total(per_lang[lang]).n_ref >= ctx.min_lang_items:
                    metrics.append(
                        f1_metric(
                            f"stage.s2.f1_overlap#lang={lang}",
                            f"S2 span F1, overlap (EVIDENCE), {lang}",
                            per_lang[lang],
                            None,
                        )
                    )
    for tag in C.SPAN_TAGS:
        if tag == "EVIDENCE" or not ref.get(tag):
            continue
        counts = per_chunk_counts(pred.get(tag, {}), ref[tag], exact=False)
        metrics.append(
            f1_metric(f"stage.s2.f1_overlap.{tag}", f"S2 span F1, overlap ({tag})", counts, None)
        )
    return metrics


def s6_metrics(
    cosines: Sequence[float], theta_tr: float, flags: Sequence[bool], ctx: MetricContext
) -> list[Metric]:
    """Translation faithfulness: share of translated quotes whose bge-m3
    cosine with the source is ≥ `θ_tr`; and the share of translations the
    owner did not flag as wrong (`flags`: True = flagged)."""
    metrics = [
        ctx.rate(
            "stage.s6.faithfulness",
            "S6 faithfulness rate",
            sum(1 for c in cosines if c >= theta_tr),
            len(cosines),
            basis=BASIS_SYSTEM,
            note=f"θ_tr = {theta_tr:g}",
        )
    ]
    if flags:
        metrics.append(
            ctx.rate(
                "stage.s6.reviewed_faithfulness",
                "S6 reviewed faithfulness (translations not flagged as wrong)",
                sum(1 for f in flags if not f),
                len(flags),
            )
        )
    return metrics


def to_span_map(rows: Sequence[tuple[str, str, Span]]) -> dict[str, dict[str, list[Span]]]:
    """`(tag, chunk, span)` triples → `tag → chunk → spans`."""
    out: dict[str, dict[str, list[Span]]] = {}
    for tag, chunk, span in rows:
        out.setdefault(tag, {}).setdefault(chunk, []).append(span)
    return out
