"""The band-level scorer: three small LightGBM heads in one ONNX graph (CONTRACT.md 4.3 and 5).

Targets are the contract's: `p_serious` = tier in {3, 4}, `p_explicit` =
tier 4, `p_concern` = tier >= 1. Only `ref_band_trainable` rows are used;
weak labels are never a scorer target.

From docs/07 scorer-training.md this keeps: small monotone trees, grouped
cross-validation by split group, association and recency features hidden from
the `serious` and `explicit` heads, `theta_serious` as the lowest zero-false-
positive threshold plus a 0.05 margin. Not implemented here (the contract does
not carry them): isotonic calibration, the logistic-regression baseline, weak
band labels while provisional, the 2,000-row parity file with `model_tier`.

UNVERIFIED (from memory, not run): `lgb.train` parameter names and callbacks,
`onnxmltools.convert_lightgbm` on a `Booster` (output names, probability
shape), `onnx.compose.add_prefix`, and that the float32 tree ensemble matches
LightGBM's float64 prediction within 1e-5 (checked at run time: the run fails
when it does not).
"""

from __future__ import annotations

import json
import logging
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import Any

import numpy as np

from . import labels as L
from .metrics import ece, group_folds

log = logging.getLogger(__name__)

HEADS = ("serious", "explicit", "concern")
PARITY_TOLERANCE = 1e-5
PARITY_ROWS = 400

# Monotone direction per feature and head, for the feature names of
# docs/07 scorer-training.md. A name not listed is unconstrained (0).
_UP_ALL = (
    "n_self_identification",
    "n_lyrics",
    "n_imagery",
    "n_statement",
    "n_member_org_membership",
    "n_conviction",
    "w_direct_sum",
    "w_direct_max",
    "n_independence_groups_direct",
    "n_reputation_tiers_direct",
    "mean_extract_confidence",
    "share_reviewer_approved",
)
_DOWN_ALL = ("n_disavowal",)
# Hidden from `serious` and `explicit` (association alone cannot exceed T2;
# going quiet cannot lower a tier); non-decreasing in `concern`.
_CONCERN_ONLY_PREFIXES = ("assoc_", "years_")


def feature_names(rows: Sequence[Mapping[str, Any]]) -> list[str]:
    """Sorted union of the feature keys of the training rows: the column order of `feature_spec.json`."""
    names: set[str] = set()
    for r in rows:
        if isinstance(r.get("features"), Mapping):
            names.update(str(k) for k in r["features"])
    return sorted(names)


def feature_matrix(rows: Sequence[Mapping[str, Any]], names: Sequence[str]) -> np.ndarray:
    """float32 `[rows, features]`; booleans become 0/1, anything missing or non-numeric is 0."""
    x = np.zeros((len(rows), len(names)), dtype=np.float32)
    index = {n: j for j, n in enumerate(names)}
    for i, r in enumerate(rows):
        feats = r.get("features")
        if not isinstance(feats, Mapping):
            continue
        for k, v in feats.items():
            j = index.get(str(k))
            if j is None:
                continue
            if isinstance(v, bool):
                x[i, j] = 1.0 if v else 0.0
            elif isinstance(v, (int, float)) and np.isfinite(v):
                x[i, j] = float(v)
    return x


def targets(tiers: Sequence[int]) -> dict[str, np.ndarray]:
    t = np.asarray(tiers, dtype=np.int64)
    return {
        "serious": (t >= 3).astype(np.int64),
        "explicit": (t == 4).astype(np.int64),
        "concern": (t >= 1).astype(np.int64),
    }


def hidden_columns(head: str, names: Sequence[str]) -> list[int]:
    """Columns a head must not use."""
    if head == "concern":
        return []
    return [j for j, n in enumerate(names) if n.startswith(_CONCERN_ONLY_PREFIXES)]


def monotone_constraints(head: str, names: Sequence[str]) -> list[int]:
    out = []
    for n in names:
        if n in _UP_ALL:
            out.append(1)
        elif n in _DOWN_ALL:
            out.append(-1)
        elif head == "concern" and n.startswith(_CONCERN_ONLY_PREFIXES):
            out.append(1)
        else:
            out.append(0)
    return out


def feature_spec(names: Sequence[str]) -> dict[str, Any]:
    """`feature_spec.json` exactly as `bb_core::inference::scorer::FeatureSpec` parses it."""
    return {"format": 1, "input": "features", "features": list(names), "outputs": list(L.SCORER_OUTPUTS)}


def theta_zero_fp(scores: np.ndarray, positive: np.ndarray, margin: float = 0.05) -> float:
    """Lowest threshold with no false positive (just above the best-scoring negative), plus a margin."""
    neg = scores[~positive]
    base = float(neg.max()) if len(neg) else 0.5
    return float(min(0.99, np.nextafter(np.float32(base), np.float32(1.0)) + margin))


def _mask(x: np.ndarray, hidden: Sequence[int]) -> np.ndarray:
    if not hidden:
        return x
    x = x.copy()
    x[:, list(hidden)] = 0.0  # constant column: no tree can split on it
    return x


def _params(head: str, names: Sequence[str], seed: int, combo: Mapping[str, Any]) -> dict[str, Any]:
    return {
        "objective": "binary",
        "learning_rate": 0.05,
        "monotone_constraints": monotone_constraints(head, names),
        "monotone_constraints_method": "advanced",
        "scale_pos_weight": 1.0,
        "deterministic": True,
        "force_row_wise": True,
        "seed": seed,
        "num_threads": 1,
        "verbosity": -1,
        **combo,
    }


GRID = [
    {"num_leaves": nl, "max_depth": md, "min_child_samples": mcs, "reg_lambda": rl}
    for nl in (4, 8)
    for md in (2, 3)
    for mcs in (10, 20)
    for rl in (1.0, 10.0)
]
MAX_ROUNDS = 200


def _logloss(y: np.ndarray, p: np.ndarray) -> float:
    p = np.clip(p, 1e-7, 1 - 1e-7)
    return float(-(y * np.log(p) + (1 - y) * np.log(1 - p)).mean())


def fit_head(head: str, x: np.ndarray, y: np.ndarray, groups: Sequence[str], names: Sequence[str], seed: int):
    """Grouped 5-fold CV over the small grid, then the final booster on all rows.

    Returns `(booster, out-of-fold probabilities, report)`.
    """
    import lightgbm as lgb

    x = _mask(x, hidden_columns(head, names))
    folds = [f for f in group_folds(groups, 5, seed) if len(f)]
    best: tuple[float, dict[str, Any], int, np.ndarray] | None = None
    for combo in GRID:
        params = _params(head, names, seed, combo)
        oof = np.full(len(y), np.nan)
        rounds = []
        for fold in folds:
            train_idx = np.setdiff1d(np.arange(len(y)), fold)
            if len(np.unique(y[train_idx])) < 2:
                continue
            dtrain = lgb.Dataset(x[train_idx], label=y[train_idx])
            dvalid = lgb.Dataset(x[fold], label=y[fold], reference=dtrain)
            booster = lgb.train(
                params,
                dtrain,
                num_boost_round=MAX_ROUNDS,
                valid_sets=[dvalid],
                callbacks=[lgb.early_stopping(20, verbose=False)],
            )
            n = booster.best_iteration or MAX_ROUNDS
            rounds.append(n)
            oof[fold] = booster.predict(x[fold], num_iteration=n)
        done = ~np.isnan(oof)
        if not rounds or not done.any():
            continue
        loss = _logloss(y[done], oof[done])
        if best is None or loss < best[0] - 1e-9:
            best = (loss, combo, round(float(np.mean(rounds))), oof)
    if best is None:
        raise RuntimeError(f"scorer head {head}: no cross-validation fold had both classes")
    loss, combo, n_rounds, oof = best
    final = lgb.train(
        _params(head, names, seed, combo), lgb.Dataset(x, label=y), num_boost_round=max(n_rounds, 10)
    )
    oof = np.where(np.isnan(oof), final.predict(x), oof)
    return final, oof, {"params": combo, "rounds": max(n_rounds, 10), "cv_logloss": loss, "n_rows": len(y)}


def predict_head(head: str, booster, x: np.ndarray, names: Sequence[str]) -> np.ndarray:
    return np.asarray(booster.predict(_mask(x, hidden_columns(head, names))), dtype=np.float64)


# ----------------------------------------------------------------------- ONNX


def _head_to_onnx(booster, n_features: int, opset: int):
    from onnxmltools import convert_lightgbm
    from onnxmltools.convert.common.data_types import FloatTensorType

    return convert_lightgbm(
        booster,
        initial_types=[("features", FloatTensorType([None, n_features]))],
        zipmap=False,
        target_opset=opset,
    )


def _probability_output(model, probe: np.ndarray) -> tuple[str, int | None]:
    """Name of a head graph's probability output and the column of the positive class."""
    import onnxruntime as ort

    session = ort.InferenceSession(model.SerializeToString(), providers=["CPUExecutionProvider"])
    outputs = session.get_outputs()
    values = session.run(None, {session.get_inputs()[0].name: probe})
    chosen = next((i for i, o in enumerate(outputs) if "prob" in o.name.lower()), len(outputs) - 1)
    value = np.asarray(values[chosen])
    if value.dtype != np.float32:
        raise RuntimeError(f"scorer head output {outputs[chosen].name} is {value.dtype}, expected float32")
    if value.ndim == 1:
        return outputs[chosen].name, None
    if value.ndim == 2 and value.shape[1] in (1, 2):
        return outputs[chosen].name, value.shape[1] - 1
    raise RuntimeError(f"scorer head output {outputs[chosen].name} has unexpected shape {value.shape}")


def export_onnx(boosters: Mapping[str, Any], names: Sequence[str], path: Path, opset: int = 15) -> None:
    """One graph: `features: float32[N, F]` -> `p_serious`, `p_explicit`, `p_concern` (`float32[N]`).

    Each head is converted on its own and the three graphs are joined on the
    shared input. The columns a head must not use still exist in its input, but
    its trees never split on them (they were constant in training).
    """
    import onnx
    from onnx import TensorProto, helper, numpy_helper

    n_features = len(names)
    probe = np.zeros((2, n_features), dtype=np.float32)
    nodes, initializers = [], []
    opsets: dict[str, int] = {}
    ir_version = 0
    for head in HEADS:
        out_name = f"p_{head}"
        model = _head_to_onnx(boosters[head], n_features, opset)
        prob_name, column = _probability_output(model, probe)
        prefixed = onnx.compose.add_prefix(model, prefix=f"{head}/")
        graph = prefixed.graph
        nodes.append(helper.make_node("Identity", ["features"], [graph.input[0].name], name=f"{head}/input"))
        nodes.extend(graph.node)
        initializers.extend(graph.initializer)
        source = f"{head}/{prob_name}"
        if column is None:
            nodes.append(helper.make_node("Identity", [source], [out_name], name=f"{head}/output"))
        else:
            index = numpy_helper.from_array(np.array(column, dtype=np.int64), name=f"{head}/positive_column")
            initializers.append(index)
            nodes.append(
                helper.make_node("Gather", [source, index.name], [out_name], axis=1, name=f"{head}/output")
            )
        for imp in prefixed.opset_import:
            opsets[imp.domain] = max(opsets.get(imp.domain, 0), imp.version)
        ir_version = max(ir_version, prefixed.ir_version)
    graph = helper.make_graph(
        nodes,
        "scorer",
        [helper.make_tensor_value_info("features", TensorProto.FLOAT, ["N", n_features])],
        [helper.make_tensor_value_info(f"p_{h}", TensorProto.FLOAT, ["N"]) for h in HEADS],
        initializer=initializers,
    )
    merged = helper.make_model(
        graph,
        opset_imports=[helper.make_opsetid(d, v) for d, v in sorted(opsets.items())],
        producer_name="blacklist-train",
    )
    merged.ir_version = ir_version
    onnx.checker.check_model(merged)
    onnx.save(merged, str(path))


def onnx_predict(path: Path, x: np.ndarray) -> dict[str, np.ndarray]:
    import onnxruntime as ort

    session = ort.InferenceSession(str(path), providers=["CPUExecutionProvider"])
    values = session.run(list(L.SCORER_OUTPUTS), {"features": np.asarray(x, dtype=np.float32)})
    return {name: np.asarray(v, dtype=np.float64).reshape(-1) for name, v in zip(L.SCORER_OUTPUTS, values)}


def parity_rows(x_real: np.ndarray, seed: int, n: int = PARITY_ROWS) -> np.ndarray:
    """Real rows, edge cases (all zero, per-column maxima) and perturbations within observed ranges."""
    rng = np.random.default_rng(seed)
    f = x_real.shape[1]
    lo, hi = x_real.min(axis=0), x_real.max(axis=0)
    rows = [x_real, np.zeros((1, f), dtype=np.float32), hi[None, :], lo[None, :]]
    missing = max(0, n - sum(len(r) for r in rows))
    if missing:
        picks = x_real[rng.integers(0, len(x_real), size=missing)].copy()
        noise = rng.uniform(lo, hi, size=picks.shape).astype(np.float32)
        swap = rng.random(picks.shape) < 0.3
        picks[swap] = noise[swap]
        rows.append(picks)
    return np.concatenate(rows).astype(np.float32)


def write_parity(path: Path, x: np.ndarray, source: Mapping[str, np.ndarray]) -> None:
    """`parity.jsonl`: features and the source model's outputs, one JSON object per line."""
    with open(path, "w", encoding="utf-8") as f:
        for i in range(len(x)):
            row = {"features": [float(v) for v in x[i]]}
            row.update({name: float(source[name][i]) for name in L.SCORER_OUTPUTS})
            f.write(json.dumps(row, separators=(",", ":")) + "\n")


def validation_metrics(
    tiers: np.ndarray, probs: Mapping[str, np.ndarray], thresholds: Mapping[str, float]
) -> dict[str, Any]:
    serious = tiers >= 3
    p = probs["p_serious"]
    neg_max = float(p[~serious].max()) if (~serious).any() else 0.0
    t4 = tiers == 4
    flagged = p >= thresholds["theta_serious"]
    return {
        "n": len(tiers),
        "n_serious": int(serious.sum()),
        # Recall of serious bands at the highest threshold-free operating point with no false positive.
        "serious_recall_at_zero_fp": float((p[serious] > neg_max).mean()) if serious.any() else None,
        "serious_recall_at_theta": float(flagged[serious].mean()) if serious.any() else None,
        "false_positives_at_theta": int((flagged & ~serious).sum()),
        "t4_recall": float((flagged & (probs["p_explicit"] >= thresholds["theta_explicit"]))[t4].mean())
        if t4.any()
        else None,
        "ece": ece(p, serious),
    }
