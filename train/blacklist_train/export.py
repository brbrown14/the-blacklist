"""ONNX export (FP32 for CUDA, INT8 dynamic quantisation for CPU) and parity checks.

Never FP16: the GTX 1080 Ti has no usable half precision, and the Rust side
refuses FP16 graphs. `assert_no_fp16` checks every exported file.

UNVERIFIED (from memory, not run):
- `torch.onnx.export` keyword names, and that the TorchScript-based exporter
  (`dynamo=False`) handles mDeBERTa-v3 at this opset;
- `onnxruntime.quantization.quantize_dynamic(..., weight_type=QuantType.QInt8)`;
- that an xlm-roberta-base FP32 graph (about 1.1 GB) is written as one file
  without external data. A sidecar file is treated as an error, because the
  Rust loader opens `model.fp32.onnx` by name only.
"""

from __future__ import annotations

import inspect
import logging
from collections.abc import Sequence
from pathlib import Path
from typing import Any

import numpy as np

from . import labels as L
from .bio import decode_bio
from .metrics import agreement

log = logging.getLogger(__name__)

INPUT_NAMES = ["input_ids", "attention_mask"]
FP32_NAME = "model.fp32.onnx"
INT8_NAME = "model.int8.onnx"

# Contract limits (section 5).
MIN_ARGMAX_AGREEMENT = 0.99
MIN_SPAN_SET_AGREEMENT = 0.98
# PyTorch vs ONNX FP32 on the CPU provider: same weights, so logits must be close.
MAX_FP32_LOGIT_DIFF = 1e-2


def export_fp32(model, stage: str, sample: dict[str, Any], pad_id: int, path: Path, opset: int) -> None:
    """Writes the FP32 graph with dynamic batch and sequence axes."""
    import torch

    outputs = [out for _h, out, _l in L.HEADS[stage]]
    model = model.to("cpu").float().eval()
    ids = torch.tensor([sample["ids"], sample["ids"]], dtype=torch.long)
    mask = torch.ones_like(ids)
    axes = {name: {0: "batch", 1: "sequence"} for name in INPUT_NAMES}
    for name in outputs:
        axes[name] = {0: "batch", 1: "sequence"} if stage == "s2" else {0: "batch"}
    kwargs: dict[str, Any] = {
        "input_names": INPUT_NAMES,
        "output_names": outputs,
        "dynamic_axes": axes,
        "opset_version": opset,
        "do_constant_folding": True,
    }
    if "dynamo" in inspect.signature(torch.onnx.export).parameters:
        kwargs["dynamo"] = (
            False  # newer torch defaults to the dynamo exporter; dynamic_axes belongs to this one
        )
    scratch = path.parent / f".export-{path.name}"
    scratch.mkdir(parents=True, exist_ok=True)
    tmp = scratch / path.name
    with torch.no_grad():
        torch.onnx.export(model, (ids, mask), str(tmp), **kwargs)
    extra = [p.name for p in scratch.iterdir() if p.name != path.name]
    if extra:
        raise RuntimeError(
            f"the exporter wrote external data files {extra[:3]}; a single-file graph is required"
        )
    tmp.replace(path)
    scratch.rmdir()
    assert_no_fp16(path)


def quantize_int8(fp32: Path, int8: Path) -> None:
    """INT8 dynamic quantisation of the weights (activations stay FP32)."""
    from onnxruntime.quantization import QuantType, quantize_dynamic

    quantize_dynamic(str(fp32), str(int8), weight_type=QuantType.QInt8)
    assert_no_fp16(int8)


def assert_no_fp16(path: Path) -> None:
    """Fails when a graph holds FLOAT16 tensors, inputs or outputs."""
    import onnx

    model = onnx.load(str(path), load_external_data=False)
    f16 = onnx.TensorProto.FLOAT16
    bad = [t.name for t in model.graph.initializer if t.data_type == f16]
    for value in [*model.graph.input, *model.graph.output, *model.graph.value_info]:
        if value.type.tensor_type.elem_type == f16:
            bad.append(value.name)
    for node in model.graph.node:
        if node.op_type == "Cast" and any(a.name == "to" and a.i == f16 for a in node.attribute):
            bad.append(node.name or "Cast")
    if bad:
        raise RuntimeError(f"{path.name} contains FP16 tensors ({bad[:3]}…); FP16 is not allowed")


def ort_predict(
    path: Path, stage: str, features: Sequence[dict[str, Any]], pad_id: int, batch_size: int = 16
) -> dict[str, list[np.ndarray]]:
    """Logits from an ONNX graph on the CPU provider, in the shape `chain.predict` returns."""
    import onnxruntime as ort

    names = [out for _h, out, _l in L.HEADS[stage]]
    session = ort.InferenceSession(str(path), providers=["CPUExecutionProvider"])
    result: dict[str, list[Any]] = {name: [None] * len(features) for name in names}
    order = sorted(range(len(features)), key=lambda i: len(features[i]["ids"]))
    for start in range(0, len(order), batch_size):
        idx = order[start : start + batch_size]
        width = max(len(features[i]["ids"]) for i in idx)
        ids = np.full((len(idx), width), pad_id, dtype=np.int64)
        mask = np.zeros((len(idx), width), dtype=np.int64)
        for row, i in enumerate(idx):
            n = len(features[i]["ids"])
            ids[row, :n] = features[i]["ids"]
            mask[row, :n] = 1
        outputs = session.run(names, {"input_ids": ids, "attention_mask": mask})
        for name, arr in zip(names, outputs):
            for row, i in enumerate(idx):
                result[name][i] = arr[row, : len(features[i]["ids"])] if stage == "s2" else arr[row]
    return result


def _argmax_flat(
    stage: str, logits: dict[str, list[np.ndarray]], features: Sequence[dict[str, Any]]
) -> np.ndarray:
    """All argmax decisions of a prediction as one vector (S2: real tokens only)."""
    parts = []
    for _head, out, _labels in L.HEADS[stage]:
        for f, arr in zip(features, logits[out]):
            if stage == "s2":
                real = np.array([s < e for s, e in f["offsets"]], dtype=bool)
                parts.append(np.argmax(arr, axis=-1)[real])
            else:
                parts.append(np.array([int(np.argmax(arr))]))
    return np.concatenate(parts) if parts else np.zeros(0, dtype=np.int64)


def _span_sets(logits: list[np.ndarray], features: Sequence[dict[str, Any]]) -> list[frozenset]:
    return [
        frozenset(decode_bio(np.argmax(arr, axis=-1).tolist(), f["offsets"], f.get("text")))
        for f, arr in zip(features, logits)
    ]


def parity_report(
    stage: str,
    features: Sequence[dict[str, Any]],
    torch_logits: dict[str, list[np.ndarray]],
    fp32_logits: dict[str, list[np.ndarray]],
    int8_logits: dict[str, list[np.ndarray]],
) -> dict[str, Any]:
    """Agreement figures between PyTorch, ONNX FP32 and ONNX INT8, with a `passed` flag."""
    max_diff = 0.0
    for _head, out, _labels in L.HEADS[stage]:
        for a, b in zip(torch_logits[out], fp32_logits[out]):
            if a.size:
                max_diff = max(max_diff, float(np.max(np.abs(a.astype(np.float64) - b.astype(np.float64)))))
    a_torch = _argmax_flat(stage, torch_logits, features)
    a_fp32 = _argmax_flat(stage, fp32_logits, features)
    a_int8 = _argmax_flat(stage, int8_logits, features)
    report: dict[str, Any] = {
        "n_windows": len(features),
        "n_decisions": len(a_fp32),
        "torch_vs_fp32_max_abs_logit_diff": max_diff,
        "torch_vs_fp32_argmax_agreement": agreement(a_torch, a_fp32),
        "int8_vs_fp32_argmax_agreement": agreement(a_int8, a_fp32),
    }
    ok = (
        max_diff <= MAX_FP32_LOGIT_DIFF
        and report["torch_vs_fp32_argmax_agreement"] >= MIN_ARGMAX_AGREEMENT
        and report["int8_vs_fp32_argmax_agreement"] >= MIN_ARGMAX_AGREEMENT
    )
    if stage == "s2":
        s_fp32 = _span_sets(fp32_logits["logits"], features)
        s_int8 = _span_sets(int8_logits["logits"], features)
        same = sum(1 for x, y in zip(s_fp32, s_int8) if x == y)
        report["int8_vs_fp32_identical_span_sets"] = same / len(features) if features else 1.0
        ok = ok and report["int8_vs_fp32_identical_span_sets"] >= MIN_SPAN_SET_AGREEMENT
    report["passed"] = bool(ok)
    return report
