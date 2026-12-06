"""Teacher and loop metrics (metrics.md, "Teacher and loop metrics").

Input is `teacher_items.jsonl` — one row per item and stage with the teacher's
label, the student's label and, where one exists, the owner's click — and
`loop.json` with figures from the teacher window and from production. The
mapping from teacher JSON to labels is pipeline logic and stays in Rust
(E-01); this module only compares labels.
"""

from __future__ import annotations

from collections import Counter
from collections.abc import Sequence
from typing import Any

from blacklist_eval import constants as C
from blacklist_eval.metrics.base import (
    BASIS_CLICKS,
    BASIS_SYSTEM,
    BASIS_TEACHER,
    Metric,
    MetricContext,
)
from blacklist_eval.metrics.items import StageExample
from blacklist_eval.metrics.spans import chunk_counts, total
from blacklist_eval.rundir import PredSpan, TeacherItem
from blacklist_eval.stats import quantile

LABEL_STAGES = ("s1", "s3", "s3_polarity", "s4", "s5")
ALL_STAGES = ("s1", "s2", "s3", "s3_polarity", "s4", "s5")


def _evidence(spans: Sequence[PredSpan] | None) -> list[tuple[int, int]]:
    return [(s.start, s.end) for s in (spans or ()) if s.tag == "EVIDENCE"]


def _agreement(rows: Sequence[TeacherItem], left: str, right: str) -> tuple[int, int]:
    """`(agreeing, compared)` between two label sources of the same stage.

    For S2 the unit is a span of the `right` source: it agrees when a span of
    the `left` source overlaps it by ≥ 50% (overlap match).
    """
    agree = 0
    n = 0
    for row in rows:
        if row.stage == "s2":
            a, b = getattr(row, f"{left}_spans"), getattr(row, f"{right}_spans")
            if a is None or b is None:
                continue
            counts = chunk_counts(_evidence(a), _evidence(b), exact=False)
            agree += counts.matched_ref
            n += counts.n_ref
        else:
            a, b = getattr(row, left), getattr(row, right)
            if a is None or b is None:
                continue
            n += 1
            agree += int(a == b)
    return (agree, n)


def teacher_precision(rows: Sequence[TeacherItem], ctx: MetricContext) -> list[Metric]:
    """Teacher precision against clicks, per stage and language: among clicked
    items that also have a teacher label, the share where the teacher agreed
    with the click."""
    metrics: list[Metric] = []
    for stage in ALL_STAGES:
        subset = [r for r in rows if r.stage == stage]
        agree, n = _agreement(subset, "teacher", "click")
        if n == 0:
            continue
        target = "≥ 0.85" if stage in ("s3", "s5") else None
        metrics.append(
            ctx.rate(
                f"teacher.precision.{stage}",
                f"Teacher precision against clicks, {stage}",
                agree,
                n,
                basis=BASIS_CLICKS,
                target=target,
            )
        )
        langs = Counter(r.lang for r in subset if r.lang)
        for lang in sorted(langs):
            lang_agree, lang_n = _agreement(
                [r for r in subset if r.lang == lang], "teacher", "click"
            )
            if lang_n >= ctx.min_lang_items:
                metrics.append(
                    ctx.rate(
                        f"teacher.precision.{stage}#lang={lang}",
                        f"Teacher precision against clicks, {stage}, {lang}",
                        lang_agree,
                        lang_n,
                        basis=BASIS_CLICKS,
                    )
                )
    return metrics


def student_teacher_agreement(rows: Sequence[TeacherItem], ctx: MetricContext) -> list[Metric]:
    """Student–teacher agreement on the random teacher stream (never trained
    on), per stage and language. The drift signal."""
    metrics: list[Metric] = []
    random_rows = [r for r in rows if r.stream == "random"]
    for stage in ALL_STAGES:
        subset = [r for r in random_rows if r.stage == stage]
        agree, n = _agreement(subset, "student", "teacher")
        if n == 0:
            continue
        metrics.append(
            ctx.rate(
                f"loop.agreement.{stage}",
                f"Student–teacher agreement on the random stream, {stage}",
                agree,
                n,
                basis=BASIS_TEACHER,
                note="consistency with the teacher, not accuracy",
            )
        )
        langs = Counter(r.lang for r in subset if r.lang)
        for lang in sorted(langs):
            lang_agree, lang_n = _agreement(
                [r for r in subset if r.lang == lang], "student", "teacher"
            )
            if lang_n >= ctx.min_lang_items:
                metrics.append(
                    ctx.rate(
                        f"loop.agreement.{stage}#lang={lang}",
                        f"Student–teacher agreement on the random stream, {stage}, {lang}",
                        lang_agree,
                        lang_n,
                        basis=BASIS_TEACHER,
                    )
                )
    return metrics


def holdout_rows(rows: Sequence[TeacherItem]) -> list[TeacherItem]:
    """The held-out slice of the random teacher stream (provisional mode)."""
    return [r for r in rows if r.stream == "random" and r.holdout]


def examples_from_teacher(rows: Sequence[TeacherItem]) -> list[StageExample]:
    """Stage examples with the **teacher** as the reference (provisional
    mode: "student vs teacher on a held-out slice of the random stream")."""
    out: list[StageExample] = []
    for row in rows:
        if row.teacher is None or row.student is None:
            continue
        if row.stage == "s3":
            out.append(
                StageExample(
                    lang=row.lang,
                    type_true=row.teacher,
                    type_pred=row.student,
                    p_type=row.student_p,
                )
            )
        elif row.stage == "s3_polarity":
            out.append(
                StageExample(lang=row.lang, polarity_true=row.teacher, polarity_pred=row.student)
            )
        elif row.stage == "s4" and row.teacher in ("yes", "no"):
            out.append(
                StageExample(
                    lang=row.lang,
                    subject_true=row.teacher,
                    subject_pred=row.student,
                    namesake=row.namesake and row.teacher == "no",
                )
            )
        elif row.stage == "s5":
            out.append(
                StageExample(
                    lang=row.lang,
                    s5_true=row.teacher == "supported",
                    s5_pred=row.student,
                    p_entail=row.student_p,
                )
            )
    return out


def teacher_span_maps(
    rows: Sequence[TeacherItem],
) -> tuple[
    dict[str, dict[str, list[tuple[int, int]]]],
    dict[str, dict[str, list[tuple[int, int]]]],
    dict[str, str],
]:
    """`(student spans, teacher spans, chunk → lang)` of the S2 rows, as
    `tag → item → spans`, for `stages.s2_metrics`."""
    pred: dict[str, dict[str, list[tuple[int, int]]]] = {}
    ref: dict[str, dict[str, list[tuple[int, int]]]] = {}
    langs: dict[str, str] = {}
    for row in rows:
        if row.stage != "s2" or row.teacher_spans is None or row.student_spans is None:
            continue
        if row.lang:
            langs[row.item_id] = row.lang
        for span in row.teacher_spans:
            ref.setdefault(span.tag, {}).setdefault(row.item_id, []).append((span.start, span.end))
        for span in row.student_spans:
            pred.setdefault(span.tag, {}).setdefault(row.item_id, []).append((span.start, span.end))
    return (pred, ref, langs)


def s2_agreement_f1(rows: Sequence[TeacherItem]) -> float | None:
    """Overlap F1 between student and teacher `EVIDENCE` spans."""
    counts = [
        chunk_counts(_evidence(r.student_spans), _evidence(r.teacher_spans), exact=False)
        for r in rows
        if r.stage == "s2" and r.teacher_spans is not None and r.student_spans is not None
    ]
    if not counts:
        return None
    return total(counts).f1


def loop_file_metrics(loop: dict[str, Any], ctx: MetricContext) -> list[Metric]:
    """Figures from `loop.json`: teacher schema failures, teacher labels per
    night, training minutes per stage, and the production reviewer rejection
    rate (lowered T3/T4 results / reviewed T3/T4 results; this measures
    precision among flagged bands, not the false-positive rate)."""
    metrics: list[Metric] = []
    teacher = loop.get("teacher")
    if isinstance(teacher, dict):
        calls, failures = teacher.get("calls"), teacher.get("schema_failures")
        if isinstance(calls, int) and isinstance(failures, int) and calls > 0:
            metrics.append(
                ctx.rate(
                    "teacher.schema_failure_rate",
                    "Teacher replies that failed JSON-schema validation",
                    failures,
                    calls,
                    basis=BASIS_SYSTEM,
                    target="≤ 0.005",
                )
            )
        for key, label, target in (
            ("quote_mismatch_rate", "Teacher quote mismatch rate", "alert > 0.15"),
            ("repair_rate", "Teacher quote repair rate", "alert > 0.20"),
        ):
            value = teacher.get(key)
            if isinstance(value, (int, float)) and not isinstance(value, bool):
                metrics.append(
                    ctx.value(
                        f"teacher.{key}", label, float(value), basis=BASIS_SYSTEM, target=target
                    )
                )
        nights = teacher.get("labels_per_night")
        if isinstance(nights, list):
            counts = [
                float(n["labels"])
                for n in nights
                if isinstance(n, dict) and isinstance(n.get("labels"), (int, float))
            ]
            if counts:
                metrics.append(
                    ctx.value(
                        "teacher.labels_per_night",
                        "Teacher labels per night, median",
                        quantile(counts, 0.5),
                        n=len(counts),
                        basis=BASIS_SYSTEM,
                        target="≥ 3,000",
                    )
                )
    training = loop.get("training")
    if isinstance(training, dict) and isinstance(training.get("minutes"), dict):
        for stage, minutes in sorted(training["minutes"].items()):
            if stage in C.ROLES and isinstance(minutes, (int, float)):
                metrics.append(
                    ctx.value(
                        f"loop.training_minutes.{stage}",
                        f"Training minutes, {stage}",
                        float(minutes),
                        basis=BASIS_SYSTEM,
                        target="≤ 240",
                    )
                )
    production = loop.get("production")
    if isinstance(production, dict):
        reviewed, lowered = production.get("reviewed_t34"), production.get("lowered_t34")
        if isinstance(reviewed, int) and isinstance(lowered, int) and reviewed >= lowered >= 0:
            metrics.append(
                ctx.rate(
                    "production.reviewer_rejection_rate",
                    "Reviewer rejection rate (lowered T3/T4 results / reviewed T3/T4 results)",
                    lowered,
                    reviewed,
                    basis=BASIS_CLICKS,
                    note="precision among flagged bands in production; each lowered result was a "
                    "public false positive for the time it was up (review-after mode)",
                )
            )
        hours = production.get("public_fp_hours")
        if isinstance(hours, list) and hours and all(isinstance(h, (int, float)) for h in hours):
            metrics.append(
                ctx.value(
                    "production.public_fp_hours_median",
                    "Hours a later-lowered T3/T4 result was public, median",
                    quantile([float(h) for h in hours], 0.5),
                    n=len(hours),
                    basis=BASIS_SYSTEM,
                )
            )
    return metrics
