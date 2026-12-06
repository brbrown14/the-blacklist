"""Temperature scaling, threshold choice and `calibration.json` (CONTRACT.md section 5).

numpy only. The Rust side applies `softmax(logits / temperature)` per head
(`bb_core::inference::softmax`), so the temperature is fitted for exactly that.
"""

from __future__ import annotations

import math
from collections.abc import Callable, Mapping, Sequence
from typing import Any

import numpy as np

from . import labels as L

T_MIN, T_MAX = 0.25, 10.0


def softmax(logits: np.ndarray, temperature: float = 1.0) -> np.ndarray:
    """Row-wise softmax of `logits / temperature` (float64, numerically stable)."""
    z = np.asarray(logits, dtype=np.float64) / max(float(temperature), 1e-6)
    z = z - z.max(axis=-1, keepdims=True)
    e = np.exp(z)
    return e / e.sum(axis=-1, keepdims=True)


def nll(
    logits: np.ndarray, y: np.ndarray, temperature: float = 1.0, weights: np.ndarray | None = None
) -> float:
    """Weighted mean negative log-likelihood of the labels `y` at a temperature."""
    logits = np.asarray(logits, dtype=np.float64)
    y = np.asarray(y, dtype=np.int64)
    if logits.shape[0] == 0:
        return float("nan")
    z = logits / max(float(temperature), 1e-6)
    z = z - z.max(axis=1, keepdims=True)
    log_p = z - np.log(np.exp(z).sum(axis=1, keepdims=True))
    losses = -log_p[np.arange(len(y)), y]
    w = np.ones(len(y)) if weights is None else np.asarray(weights, dtype=np.float64)
    return float((losses * w).sum() / max(w.sum(), 1e-12))


def fit_temperature(
    logits: np.ndarray, y: np.ndarray, weights: np.ndarray | None = None, min_rows: int = 20
) -> float:
    """The temperature in [T_MIN, T_MAX] that minimises the NLL (golden-section search on log T).

    The NLL is convex in 1/T, hence unimodal in log T. With fewer than
    `min_rows` rows the fit is not attempted and 1.0 is returned.
    """
    logits = np.asarray(logits, dtype=np.float64)
    y = np.asarray(y, dtype=np.int64)
    if logits.ndim != 2 or logits.shape[0] < min_rows:
        return 1.0
    lo, hi = math.log(T_MIN), math.log(T_MAX)
    ratio = (math.sqrt(5.0) - 1.0) / 2.0

    def f(log_t: float) -> float:
        return nll(logits, y, math.exp(log_t), weights)

    c, d = hi - ratio * (hi - lo), lo + ratio * (hi - lo)
    fc, fd = f(c), f(d)
    for _ in range(60):
        if fc <= fd:
            hi, d, fd = d, c, fc
            c = hi - ratio * (hi - lo)
            fc = f(c)
        else:
            lo, c, fc = c, d, fd
            d = lo + ratio * (hi - lo)
            fd = f(d)
    t = math.exp((lo + hi) / 2.0)
    return round(min(max(t, T_MIN), T_MAX), 4)


def _floor6(x: float) -> float:
    """Rounds down to 6 decimals, so `p >= theta` in f32 still holds for the row that set theta."""
    return math.floor(float(x) * 1e6) / 1e6


def threshold_for_recall(
    scores: Sequence[float], positive: Sequence[bool], target: float = 0.98
) -> float | None:
    """The highest threshold whose recall (`score >= theta` among positives) is at least `target`."""
    pos = np.sort(np.asarray(scores, dtype=np.float64)[np.asarray(positive, dtype=bool)])
    n = len(pos)
    if n == 0:
        return None
    k = math.floor(n * (1.0 - target) + 1e-9)  # positives allowed below the threshold
    return _floor6(pos[min(k, n - 1)])


def threshold_for_precision(
    scores: Sequence[float], positive: Sequence[bool], target: float, min_positives: int = 20
) -> float | None:
    """The lowest threshold at which precision of `score >= theta` reaches `target`.

    None when there are fewer than `min_positives` positives or no threshold qualifies.
    """
    s = np.asarray(scores, dtype=np.float64)
    p = np.asarray(positive, dtype=bool)
    if int(p.sum()) < min_positives:
        return None
    order = np.argsort(-s, kind="stable")
    s, p = s[order], p[order]
    tp = np.cumsum(p)
    n = np.arange(1, len(s) + 1)
    best: float | None = None
    for i in range(len(s)):
        if i + 1 < len(s) and s[i + 1] == s[i]:
            continue  # a threshold takes all rows with the same score
        if tp[i] / n[i] >= target:
            best = float(s[i])
    return None if best is None else _floor6(best)


def grid_argmax(objective: Callable[[float], float], grid: Sequence[float]) -> tuple[float, float]:
    """`(theta, value)` maximising `objective`; ties go to the lowest theta."""
    best_t, best_v = float(grid[0]), -math.inf
    for t in grid:
        v = objective(float(t))
        if v > best_v + 1e-12:
            best_t, best_v = float(t), v
    return best_t, best_v


def build_calibration(
    stage: str,
    temperatures: Mapping[str, float],
    thresholds: Mapping[str, float],
    max_length: int,
    pad_token_id: int,
    extra: Mapping[str, Any] | None = None,
) -> dict[str, Any]:
    """`calibration.json` exactly as `bb_core::inference::Calibration` parses it."""
    heads = [
        {
            "name": name,
            "output": output,
            "temperature": float(temperatures.get(name, 1.0)),
            "labels": list(head_labels),
        }
        for name, output, head_labels in L.HEADS[stage]
    ]
    doc_extra: dict[str, Any] = {"truncation": L.TRUNCATION[stage]}
    if stage == "s1":
        doc_extra["positive_index"] = L.S1.index("relevant")
    doc_extra.update(extra or {})
    return {
        "format": 1,
        "stage": stage,
        "inputs": ["input_ids", "attention_mask"],
        "heads": heads,
        "thresholds": {k: float(v) for k, v in sorted(thresholds.items())},
        "max_length": int(max_length),
        "pad_token_id": int(pad_token_id),
        "extra": doc_extra,
    }


def scorer_calibration(
    thresholds: Mapping[str, float], extra: Mapping[str, Any] | None = None
) -> dict[str, Any]:
    """The optional scorer `calibration.json`: no heads, `thresholds.theta_serious`."""
    return {
        "format": 1,
        "stage": "scorer",
        "heads": [],
        "thresholds": {k: float(v) for k, v in sorted(thresholds.items())},
        "extra": dict(extra or {}),
    }
