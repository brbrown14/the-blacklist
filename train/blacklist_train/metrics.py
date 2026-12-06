"""Small metric helpers (numpy only). The promotion gate's own metrics are computed in Rust."""

from __future__ import annotations

from collections.abc import Iterable, Sequence

import numpy as np

Span = tuple[str, int, int]


def accuracy(y: Sequence[int], pred: Sequence[int]) -> float:
    y, pred = np.asarray(y), np.asarray(pred)
    return float((y == pred).mean()) if len(y) else float("nan")


def precision_recall(y: Sequence[int], pred: Sequence[int], cls: int) -> tuple[float, float]:
    """Precision and recall of one class; NaN when undefined."""
    y, pred = np.asarray(y), np.asarray(pred)
    tp = int(((y == cls) & (pred == cls)).sum())
    n_pred, n_true = int((pred == cls).sum()), int((y == cls).sum())
    return (tp / n_pred if n_pred else float("nan"), tp / n_true if n_true else float("nan"))


def f_beta(precision: float, recall: float, beta: float = 1.0) -> float:
    if not (precision > 0 and recall > 0):  # also false for NaN
        return 0.0
    b2 = beta * beta
    return (1 + b2) * precision * recall / (b2 * precision + recall)


def macro_f1(y: Sequence[int], pred: Sequence[int], n_classes: int) -> float:
    """Mean F1 over the classes that occur in `y`."""
    y, pred = np.asarray(y), np.asarray(pred)
    scores = []
    for c in range(n_classes):
        if not (y == c).any():
            continue
        p, r = precision_recall(y, pred, c)
        scores.append(f_beta(p, r))
    return float(np.mean(scores)) if scores else float("nan")


def agreement(a: Sequence[int], b: Sequence[int]) -> float:
    """Share of equal decisions (INT8 vs FP32 argmax)."""
    a, b = np.asarray(a), np.asarray(b)
    return float((a == b).mean()) if len(a) else 1.0


def span_f1(gold: Iterable[Sequence[Span]], pred: Iterable[Sequence[Span]]) -> dict[str, float]:
    """Exact and overlap span F1 over documents.

    Exact: same kind and same boundaries. Overlap: a predicted span counts when
    it shares at least one position with a gold span of the same kind, and a
    gold span counts as found under the same rule.
    """
    tp_exact = n_gold = n_pred = pred_hit = gold_hit = 0
    for g, p in zip(gold, pred):
        gs, ps = set(g), set(p)
        n_gold += len(gs)
        n_pred += len(ps)
        tp_exact += len(gs & ps)
        pred_hit += sum(1 for x in ps if any(x[0] == y[0] and x[1] < y[2] and x[2] > y[1] for y in gs))
        gold_hit += sum(1 for y in gs if any(x[0] == y[0] and x[1] < y[2] and x[2] > y[1] for x in ps))

    def f1(p_num: int, r_num: int) -> float:
        p = p_num / n_pred if n_pred else 0.0
        r = r_num / n_gold if n_gold else 0.0
        return 2 * p * r / (p + r) if p + r > 0 else 0.0

    return {
        "f1_exact": f1(tp_exact, tp_exact),
        "f1_overlap": f1(pred_hit, gold_hit),
        "n_gold_spans": float(n_gold),
        "n_pred_spans": float(n_pred),
    }


def ece(prob: Sequence[float], positive: Sequence[bool], bins: int = 10) -> float:
    """Expected calibration error of a binary probability, equal-width bins."""
    p = np.asarray(prob, dtype=np.float64)
    y = np.asarray(positive, dtype=np.float64)
    if len(p) == 0:
        return float("nan")
    idx = np.minimum((p * bins).astype(int), bins - 1)
    total = 0.0
    for b in range(bins):
        m = idx == b
        if m.any():
            total += m.mean() * abs(p[m].mean() - y[m].mean())
    return float(total)


def group_folds(groups: Sequence[str], k: int, seed: int) -> list[np.ndarray]:
    """`k` disjoint index arrays in which every group stays whole (deterministic for a seed)."""
    uniq = sorted(set(groups))
    rng = np.random.default_rng(seed)
    order = rng.permutation(len(uniq))
    fold_of = {uniq[g]: i % k for i, g in enumerate(order)}
    folds: list[list[int]] = [[] for _ in range(k)]
    for i, g in enumerate(groups):
        folds[fold_of[g]].append(i)
    return [np.asarray(f, dtype=np.int64) for f in folds]
