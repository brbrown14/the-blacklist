"""Intervals, bounds and tests (metrics.md, "Reporting rules").

- Wilson score intervals for proportions.
- Exact (Clopper–Pearson) one-sided bounds, used when `x = 0` and for the
  false-positive bound of E-04.
- Exact McNemar test for paired per-item outcomes.
- Percentile bootstrap with a fixed seed for metrics that are not simple
  proportions (macro-F1, span F1, ECE, Brier, MRR, medians).
"""

from __future__ import annotations

import math
from collections.abc import Callable, Hashable, Sequence
from dataclasses import dataclass

import numpy as np
from scipy import stats as sps


def _check_counts(x: int, n: int) -> None:
    if n < 0 or x < 0 or x > n:
        raise ValueError(f"invalid counts: x={x}, n={n}")


def wilson_interval(x: int, n: int, confidence: float = 0.95) -> tuple[float, float]:
    """Two-sided Wilson score interval for `x` successes in `n` trials.

    `n = 0` gives the uninformative `(0, 1)`.
    """
    _check_counts(x, n)
    if n == 0:
        return (0.0, 1.0)
    z = float(sps.norm.ppf(1.0 - (1.0 - confidence) / 2.0))
    p = x / n
    z2 = z * z
    denom = 1.0 + z2 / n
    centre = (p + z2 / (2.0 * n)) / denom
    half = z * math.sqrt(p * (1.0 - p) / n + z2 / (4.0 * n * n)) / denom
    low = 0.0 if x == 0 else max(0.0, centre - half)
    high = 1.0 if x == n else min(1.0, centre + half)
    return (low, high)


def clopper_pearson_upper(x: int, n: int, confidence: float = 0.95) -> float:
    """Exact one-sided upper bound on a rate after `x` events in `n` trials.

    For `x = 0` this is `1 − (1 − confidence)^(1/n)` (metrics.md): 100 trials
    with no event give 2.95%.
    """
    _check_counts(x, n)
    if n == 0 or x == n:
        return 1.0
    if x == 0:
        return 1.0 - (1.0 - confidence) ** (1.0 / n)
    return float(sps.beta.ppf(confidence, x + 1, n - x))


def clopper_pearson_lower(x: int, n: int, confidence: float = 0.95) -> float:
    """Exact one-sided lower bound on a rate after `x` events in `n` trials."""
    _check_counts(x, n)
    if n == 0 or x == 0:
        return 0.0
    if x == n:
        return (1.0 - confidence) ** (1.0 / n)
    return float(sps.beta.ppf(1.0 - confidence, x, n - x + 1))


def clopper_pearson_interval(x: int, n: int, confidence: float = 0.95) -> tuple[float, float]:
    """Exact two-sided interval (each tail gets half of `1 − confidence`)."""
    one_sided = 1.0 - (1.0 - confidence) / 2.0
    return (clopper_pearson_lower(x, n, one_sided), clopper_pearson_upper(x, n, one_sided))


def rate_interval(x: int, n: int, confidence: float = 0.95) -> tuple[float, float, str]:
    """The interval the reports print for a rate.

    Wilson for proportions; the exact one-sided bound when `x = 0`
    (metrics.md, "Reporting rules"). Returns `(low, high, method)`.
    """
    _check_counts(x, n)
    if n == 0:
        return (0.0, 1.0, "none")
    if x == 0:
        return (0.0, clopper_pearson_upper(0, n, confidence), "exact_one_sided")
    low, high = wilson_interval(x, n, confidence)
    return (low, high, "wilson")


def trials_needed_for_bound(x: int, target: float = 0.01, confidence: float = 0.95,
                            limit: int = 10_000_000) -> int | None:
    """Smallest `n` whose exact upper bound with `x` events is below `target`.

    299 for `x = 0`, `target = 0.01` (metrics.md). `None` when no `n ≤ limit`
    is enough.
    """
    if x < 0 or not 0.0 < target < 1.0:
        raise ValueError("x must be ≥ 0 and target within (0, 1)")
    low = max(x, 1)
    if clopper_pearson_upper(x, low, confidence) < target:
        return low
    high = low
    while clopper_pearson_upper(x, high, confidence) >= target:
        low = high
        high *= 2
        if high > limit:
            return None
    # Invariant: bound(low) ≥ target > bound(high); the bound falls as n grows.
    while high - low > 1:
        mid = (low + high) // 2
        if clopper_pearson_upper(x, mid, confidence) < target:
            high = mid
        else:
            low = mid
    return high


@dataclass(frozen=True)
class McNemar:
    """Exact McNemar test on paired correct/incorrect outcomes."""

    #: Items the baseline got right and the new run got wrong.
    worse: int
    #: Items the baseline got wrong and the new run got right.
    better: int
    #: Items both got right or both got wrong.
    same: int
    #: Two-sided exact p-value (1.0 when there are no discordant pairs).
    p_value: float

    @property
    def significant(self) -> bool:
        """`p < 0.05`, the threshold of metrics.md."""
        return self.p_value < 0.05

    @property
    def direction(self) -> str:
        """`improvement`, `regression` or `no change` (only when significant)."""
        if not self.significant or self.better == self.worse:
            return "no change"
        return "improvement" if self.better > self.worse else "regression"


def mcnemar_exact(baseline_correct: Sequence[bool], new_correct: Sequence[bool]) -> McNemar:
    """Paired exact McNemar test (binomial on the discordant pairs)."""
    if len(baseline_correct) != len(new_correct):
        raise ValueError("paired sequences must have the same length")
    worse = sum(1 for b, c in zip(baseline_correct, new_correct, strict=True) if b and not c)
    better = sum(1 for b, c in zip(baseline_correct, new_correct, strict=True) if c and not b)
    same = len(baseline_correct) - worse - better
    discordant = worse + better
    if discordant == 0:
        return McNemar(worse=0, better=0, same=same, p_value=1.0)
    p_value = float(sps.binomtest(min(worse, better), discordant, 0.5).pvalue)
    return McNemar(worse=worse, better=better, same=same, p_value=min(1.0, p_value))


def bootstrap_interval(
    stat: Callable[[np.ndarray], float],
    n: int,
    *,
    seed: int,
    draws: int = 1000,
    confidence: float = 0.95,
    groups: Sequence[Hashable] | None = None,
) -> tuple[float, float] | None:
    """Percentile bootstrap interval of `stat(indices)`.

    `stat` receives an integer index array into the caller's items and returns
    the statistic (NaN when undefined on that resample; such draws are
    dropped). With `groups`, whole groups are resampled (cluster bootstrap),
    which is what band-level metrics use so that related bands stay together.
    Returns `None` when there are no items or no draw produced a number.
    """
    if n <= 0 or draws <= 0:
        return None
    rng = np.random.default_rng(seed)
    values: list[float] = []
    if groups is None:
        for _ in range(draws):
            idx = rng.integers(0, n, size=n)
            value = stat(idx)
            if not math.isnan(value):
                values.append(value)
    else:
        if len(groups) != n:
            raise ValueError("groups must have one entry per item")
        by_group: dict[Hashable, list[int]] = {}
        for i, group in enumerate(groups):
            by_group.setdefault(group, []).append(i)
        members = [np.asarray(v, dtype=np.int64) for v in by_group.values()]
        k = len(members)
        for _ in range(draws):
            chosen = rng.integers(0, k, size=k)
            idx = np.concatenate([members[int(j)] for j in chosen])
            value = stat(idx)
            if not math.isnan(value):
                values.append(value)
    if not values:
        return None
    alpha = (1.0 - confidence) / 2.0
    low, high = np.quantile(np.asarray(values, dtype=np.float64), [alpha, 1.0 - alpha])
    return (float(low), float(high))


def quantile(values: Sequence[float], q: float) -> float:
    """Linear-interpolation quantile; NaN for an empty sequence."""
    if not values:
        return math.nan
    return float(np.quantile(np.asarray(values, dtype=np.float64), q))


def safe_div(x: float, n: float) -> float:
    """`x / n`, or NaN when `n` is zero."""
    return x / n if n else math.nan


def f1_from_counts(tp: int, fp: int, fn: int) -> tuple[float, float, float]:
    """Precision, recall and F1 from counts. Undefined ratios are 0.0, as in
    scikit-learn's `zero_division=0`."""
    precision = tp / (tp + fp) if tp + fp else 0.0
    recall = tp / (tp + fn) if tp + fn else 0.0
    f1 = 2 * precision * recall / (precision + recall) if precision + recall else 0.0
    return (precision, recall, f1)
