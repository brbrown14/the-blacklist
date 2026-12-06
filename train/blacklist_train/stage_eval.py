"""Per-stage temperatures, thresholds and validation metrics from logits (numpy only).

Input is what `chain.predict` returns for the calibration features (teacher
`tune` rows and `val` clicks). The thresholds follow the way the Rust chain
uses them (`bb_analysis::chain`); where the validation data is too thin to fit
one, the chain's default is written and the metrics say so
(`threshold_source`).
"""

from __future__ import annotations

import math
from collections.abc import Sequence
from typing import Any

import numpy as np

from . import labels as L
from .bio import decode_bio
from .calibration import (
    fit_temperature,
    grid_argmax,
    softmax,
    threshold_for_precision,
    threshold_for_recall,
)
from .metrics import accuracy, f_beta, macro_f1, precision_recall, span_f1

MIN_POSITIVES = 20  # fewer validation positives -> keep the default threshold
S1_RECALL_TARGET = 0.98


def _head_arrays(features: Sequence[dict[str, Any]], logits: list[np.ndarray], head: str):
    """`(logits [n, C], labels [n], weights [n])` of the rows supervised for `head`."""
    keep = [i for i, f in enumerate(features) if f["y"][head] != L.IGNORE]
    if not keep:
        return np.zeros((0, 1)), np.zeros(0, dtype=np.int64), np.zeros(0)
    x = np.stack([logits[i] for i in keep]).astype(np.float64)
    y = np.array([features[i]["y"][head] for i in keep], dtype=np.int64)
    w = np.array([features[i]["weight"] for i in keep], dtype=np.float64)
    return x, y, w


def _nan_to_none(d: dict[str, Any]) -> dict[str, Any]:
    out = {}
    for k, v in d.items():
        if isinstance(v, dict):
            out[k] = _nan_to_none(v)
        elif isinstance(v, float) and math.isnan(v):
            out[k] = None
        else:
            out[k] = v
    return out


def calibrate(
    stage: str, features: Sequence[dict[str, Any]], logits: dict[str, list[np.ndarray]]
) -> tuple[dict[str, float], dict[str, float], dict[str, Any]]:
    """`(temperature per head, thresholds, validation metrics)` for one stage."""
    fn = {"s1": _s1, "s2": _s2, "s3": _s3, "s4": _s4, "s5": _s5}[stage]
    if not features:
        defaults = {k: v for k, v in L.DEFAULT_THRESHOLDS.items() if k in _THRESHOLDS_OF[stage]}
        return {}, defaults, {"n": 0, "threshold_source": {k: "default" for k in defaults}}
    temps, thresholds, metrics = fn(features, logits)
    return temps, thresholds, _nan_to_none(metrics)


_THRESHOLDS_OF = {
    "s1": ("theta_1",),
    "s2": (),
    "s3": ("theta_type",),
    "s4": ("theta_subject",),
    "s5": ("theta_sup", "theta_uns", "theta_con"),
}


def _s1(features, logits):
    x, y, w = _head_arrays(features, logits["logits"], "relevance")
    t = fit_temperature(x, y, w)
    pos = L.S1.index("relevant")
    p_window = softmax(x, t)[:, pos]
    owners = [f["owner"] for f in features if f["y"]["relevance"] != L.IGNORE]
    # The run-time decision of a chunk is the maximum over its windows.
    best: dict[int, float] = {}
    gold: dict[int, bool] = {}
    for o, p, label in zip(owners, p_window, y):
        best[o] = max(best.get(o, 0.0), float(p))
        gold[o] = bool(label == pos)
    keys = sorted(best)
    scores = np.array([best[k] for k in keys])
    positive = np.array([gold[k] for k in keys])
    source = "default"
    theta = L.DEFAULT_THRESHOLDS["theta_1"]
    if int(positive.sum()) >= MIN_POSITIVES:
        fitted = threshold_for_recall(scores, positive, S1_RECALL_TARGET)
        if fitted is not None:
            theta, source = fitted, f"recall>={S1_RECALL_TARGET}"
    passed = scores >= theta
    metrics = {
        "n": len(keys),
        "n_relevant": int(positive.sum()),
        "recall": float(passed[positive].mean()) if positive.any() else float("nan"),
        "pass_rate": float(passed.mean()) if len(keys) else float("nan"),
        "accuracy_at_0_5": float(((scores >= 0.5) == positive).mean()) if len(keys) else float("nan"),
        "threshold_source": {"theta_1": source},
    }
    return {"relevance": t}, {"theta_1": theta}, metrics


def _s2(features, logits):
    xs, ys, gold_spans, pred_spans = [], [], [], []
    for f, arr in zip(features, logits["logits"]):
        tags = np.array(f["tags"], dtype=np.int64)
        keep = tags != L.IGNORE
        xs.append(arr[keep])
        ys.append(tags[keep])
        if not f["masked"]:  # span metrics need a fully labelled window
            gold_spans.append(decode_bio(f["tags"], f["offsets"], f.get("text")))
            pred_spans.append(decode_bio(np.argmax(arr, axis=-1).tolist(), f["offsets"], f.get("text")))
    x = np.concatenate(xs) if xs else np.zeros((0, len(L.S2)))
    y = np.concatenate(ys) if ys else np.zeros(0, dtype=np.int64)
    t = fit_temperature(x, y)
    metrics: dict[str, Any] = {
        "n": len(features),
        "n_tokens": len(y),
        "token_accuracy": accuracy(y, np.argmax(x, axis=1)) if len(y) else float("nan"),
        "n_fully_labelled_windows": len(gold_spans),
        "note": "span F1 is per encoder window, not per merged chunk",
        "threshold_source": {},
    }
    metrics.update(span_f1(gold_spans, pred_spans))
    return {"tags": t}, {}, metrics


def _s3(features, logits):
    x, y, w = _head_arrays(features, logits["logits_type"], "type")
    xp, yp, wp = _head_arrays(features, logits["logits_polarity"], "polarity")
    t_type, t_pol = fit_temperature(x, y, w), fit_temperature(xp, yp, wp)
    none = L.S3_TYPE.index("none")
    probs = softmax(x, t_type)
    pred = np.argmax(probs, axis=1) if len(y) else np.zeros(0, dtype=np.int64)
    conf = probs[np.arange(len(pred)), pred] if len(y) else np.zeros(0)

    def with_theta(theta: float) -> np.ndarray:
        # The chain drops a claim whose chosen type is below theta_type: it counts as `none`.
        return np.where((pred != none) & (conf < theta), none, pred)

    theta, source = L.DEFAULT_THRESHOLDS["theta_type"], "default"
    if len(y) >= 50:
        theta, _ = grid_argmax(
            lambda th: macro_f1(y, with_theta(th), len(L.S3_TYPE)), [i / 20 for i in range(19)]
        )
        source = "max macro_f1"
    final = with_theta(theta)
    metrics = {
        "n": len(y),
        "macro_f1": macro_f1(y, final, len(L.S3_TYPE)),
        "type_accuracy": accuracy(y, final),
        "n_polarity": len(yp),
        "polarity_accuracy": accuracy(yp, np.argmax(xp, axis=1)) if len(yp) else float("nan"),
        "threshold_source": {"theta_type": source},
    }
    return {"type": t_type, "polarity": t_pol}, {"theta_type": theta}, metrics


def _s4(features, logits):
    x, y, w = _head_arrays(features, logits["logits"], "subject")
    t = fit_temperature(x, y, w)
    yes, no = L.S4.index("yes"), L.S4.index("no")
    probs = softmax(x, t)
    arg = np.argmax(probs, axis=1)

    def decide(theta: float) -> np.ndarray:
        # `yes` only when it is the most likely class and reaches theta_subject (s4_subject.rs::decide).
        return (arg == yes) & (probs[:, yes] >= theta)

    def f_half(theta: float) -> float:
        d = decide(theta)
        tp = int((d & (y == yes)).sum())
        p = tp / int(d.sum()) if d.any() else float("nan")
        r = tp / int((y == yes).sum()) if (y == yes).any() else float("nan")
        return f_beta(p, r, 0.5)

    theta, source = L.DEFAULT_THRESHOLDS["theta_subject"], "default"
    if int((y == yes).sum()) >= MIN_POSITIVES and int((y != yes).sum()) >= MIN_POSITIVES:
        theta, _ = grid_argmax(f_half, [0.5 + i / 40 for i in range(19)])
        source = "max F0.5 of yes"
    d = decide(theta)
    n_no = int((y == no).sum())
    metrics = {
        "n": len(y),
        "accuracy": accuracy(y, arg),
        "trap_rate": float((d & (y == no)).sum() / n_no) if n_no else float("nan"),
        "yes_precision": float((d & (y == yes)).sum() / d.sum()) if d.any() else float("nan"),
        "yes_recall": float((d & (y == yes)).sum() / (y == yes).sum()) if (y == yes).any() else float("nan"),
        "threshold_source": {"theta_subject": source},
    }
    return {"subject": t}, {"theta_subject": theta}, metrics


def _s5(features, logits):
    x, y, w = _head_arrays(features, logits["logits"], "nli")
    t = fit_temperature(x, y, w)
    ent, con = L.S5.index("entailment"), L.S5.index("contradiction")
    probs = softmax(x, t)
    thresholds = {k: L.DEFAULT_THRESHOLDS[k] for k in ("theta_sup", "theta_uns", "theta_con")}
    source = {k: "default" for k in thresholds}
    fitted = threshold_for_precision(probs[:, ent], y == ent, 0.95, MIN_POSITIVES)
    if fitted is not None:
        thresholds["theta_sup"], source["theta_sup"] = fitted, "lowest with precision>=0.95"
    fitted = threshold_for_precision(probs[:, con], y == con, 0.90, MIN_POSITIVES)
    if fitted is not None:
        thresholds["theta_con"], source["theta_con"] = fitted, "lowest with precision>=0.90"
    supported = probs[:, ent] >= thresholds["theta_sup"]
    n_ent = int((y == ent).sum())
    p_arg, r_arg = (
        precision_recall(y, np.argmax(probs, axis=1), ent) if len(y) else (float("nan"), float("nan"))
    )
    metrics = {
        "n": len(y),
        "accuracy": accuracy(y, np.argmax(probs, axis=1)) if len(y) else float("nan"),
        "supported_precision": float((supported & (y == ent)).sum() / supported.sum())
        if supported.any()
        else float("nan"),
        "supported_recall": float((supported & (y == ent)).sum() / n_ent) if n_ent else float("nan"),
        "entailment_precision_argmax": p_arg,
        "entailment_recall_argmax": r_arg,
        "threshold_source": source,
    }
    return {"nli": t}, thresholds, metrics
