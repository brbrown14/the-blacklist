"""Calibration (metrics.md, "Calibration").

`score` is the calibrated probability that the band is T3 or T4.
"""

from __future__ import annotations

import math
from collections.abc import Sequence
from typing import Any

import numpy as np

from blacklist_eval.metrics.base import BASIS_CLICKS, Metric, MetricContext
from blacklist_eval.stats import wilson_interval


def _bins(scores: Sequence[float], bins: int) -> list[np.ndarray]:
    """Index arrays of `bins` equal-mass bins, in ascending score order.

    The sort is stable, so ties keep the caller's item order and the result
    is deterministic.
    """
    order = np.argsort(np.asarray(scores, dtype=np.float64), kind="stable")
    return [part for part in np.array_split(order, bins) if part.size]


def expected_calibration_error(
    scores: Sequence[float], outcomes: Sequence[bool], bins: int = 10
) -> float:
    """`ECE = Σ_b (n_b / N) · |mean(score)_b − mean(outcome)_b|` over `bins`
    equal-mass bins. NaN for no items."""
    if len(scores) != len(outcomes):
        raise ValueError("scores and outcomes must have the same length")
    n = len(scores)
    if n == 0:
        return math.nan
    s = np.asarray(scores, dtype=np.float64)
    y = np.asarray(outcomes, dtype=np.float64)
    ece = 0.0
    for idx in _bins(scores, bins):
        ece += (idx.size / n) * abs(float(s[idx].mean()) - float(y[idx].mean()))
    return ece


def brier_score(scores: Sequence[float], outcomes: Sequence[bool]) -> float:
    """`mean((score − outcome)²)`. NaN for no items."""
    if len(scores) != len(outcomes):
        raise ValueError("scores and outcomes must have the same length")
    if not scores:
        return math.nan
    s = np.asarray(scores, dtype=np.float64)
    y = np.asarray(outcomes, dtype=np.float64)
    return float(np.mean((s - y) ** 2))


def reliability_table(
    scores: Sequence[float], outcomes: Sequence[bool], bins: int = 10
) -> list[dict[str, Any]]:
    """One row per equal-mass bin: `n`, score range, mean score, observed
    rate with its Wilson interval. The data behind the reliability diagram."""
    s = np.asarray(scores, dtype=np.float64)
    y = np.asarray(outcomes, dtype=np.float64)
    rows: list[dict[str, Any]] = []
    for i, idx in enumerate(_bins(scores, bins), start=1):
        positives = int(y[idx].sum())
        low, high = wilson_interval(positives, int(idx.size))
        rows.append(
            {
                "bin": i,
                "n": int(idx.size),
                "score_min": float(s[idx].min()),
                "score_max": float(s[idx].max()),
                "mean_score": float(s[idx].mean()),
                "observed": positives / int(idx.size),
                "observed_low": low,
                "observed_high": high,
            }
        )
    return rows


def confidence_usefulness(confidences: Sequence[float], correct: Sequence[bool]) -> float:
    """Accuracy in the top third of `confidence` minus accuracy in the bottom
    third. NaN with fewer than three items."""
    if len(confidences) != len(correct):
        raise ValueError("confidences and correct must have the same length")
    third = len(confidences) // 3
    if third == 0:
        return math.nan
    order = np.argsort(np.asarray(confidences, dtype=np.float64), kind="stable")
    c = np.asarray(correct, dtype=np.float64)
    return float(c[order[-third:]].mean() - c[order[:third]].mean())


def calibration_metrics(
    scores: Sequence[float],
    outcomes: Sequence[bool],
    ctx: MetricContext,
    suffix: str = "",
    where: str = "",
    basis: str = BASIS_CLICKS,
    key: str = "calib",
) -> list[Metric]:
    """ECE and Brier score with bootstrap intervals."""
    n = len(scores)
    if n == 0:
        return []
    s = np.asarray(scores, dtype=np.float64)
    y = np.asarray(outcomes, dtype=bool)

    def ece_stat(idx: np.ndarray) -> float:
        return expected_calibration_error(list(s[idx]), list(y[idx]))

    def brier_stat(idx: np.ndarray) -> float:
        return brier_score(list(s[idx]), list(y[idx]))

    return [
        ctx.value(
            f"{key}.ece{suffix}",
            f"Expected calibration error{where}",
            expected_calibration_error(scores, outcomes),
            n=n,
            ci=ctx.bootstrap(ece_stat, n),
            basis=basis,
            target="≤ 0.05",
            note="10 equal-mass bins; a regression signal at this n, not a precise measurement",
        ),
        ctx.value(
            f"{key}.brier{suffix}",
            f"Brier score{where}",
            brier_score(scores, outcomes),
            n=n,
            ci=ctx.bootstrap(brier_stat, n),
            basis=basis,
            target="not worse than the active scorer by more than 0.01",
        ),
    ]
