"""The data manifest: which rows a model was trained on (CONTRACT.md sections 5 and 7).

Two documents come out of one call:

- `manifest.json` (in the artefact): every row ID with the SHA-256 of the row's
  training document, so a later audit can tell whether a row changed;
- the summary stored in `model_version.data_manifest`.

Neither contains the model version or the combined hash: both are derived from
the artefact's bytes, which include `manifest.json`.
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from typing import Any

from . import __version__
from .hashing import ids_sha256, json_sha256


def teacher_entry(row: Mapping[str, Any]) -> dict[str, str]:
    return {"id": str(row["id"]), "sha256": json_sha256(row.get("located"))}


def click_entry(row: Mapping[str, Any]) -> dict[str, str]:
    return {
        "id": str(row["claim_id"]),
        "review_action_id": str(row.get("review_action_id") or ""),
        "split": str(row.get("split") or ""),
        "sha256": json_sha256({"labels": row.get("labels"), "inputs": row.get("inputs")}),
    }


def band_entry(row: Mapping[str, Any]) -> dict[str, str]:
    return {
        "id": str(row["entity_id"]),
        "split": str(row.get("split") or ""),
        "sha256": json_sha256({"tier": row.get("tier"), "features": row.get("features")}),
    }


def build_manifest(
    stage: str,
    params: Mapping[str, Any],
    base_checkpoint: str,
    teacher_train: Sequence[Mapping[str, Any]] = (),
    teacher_tune: Sequence[Mapping[str, Any]] = (),
    clicks: Sequence[Mapping[str, Any]] = (),
    bands: Sequence[Mapping[str, Any]] = (),
    n_examples: Mapping[str, int] | None = None,
    train_run: str | None = None,
) -> tuple[dict[str, Any], dict[str, Any]]:
    """`(manifest.json document, model_version.data_manifest summary)`.

    `teacher_train` / `teacher_tune` are `train_label` rows (`id`, `located`),
    `clicks` are `ref_example_trainable` rows, `bands` are `ref_band_trainable`
    rows (scorer). `fingerprint` identifies the training data and the settings
    that change the result; two runs with the same fingerprint would train the
    same model, which is how "nothing changed" is detected. It does not depend
    on `train_run`.
    """
    t_train = sorted((teacher_entry(r) for r in teacher_train), key=lambda e: e["id"])
    t_tune = sorted((teacher_entry(r) for r in teacher_tune), key=lambda e: e["id"])
    c_all = sorted((click_entry(r) for r in clicks), key=lambda e: e["id"])
    b_all = sorted((band_entry(r) for r in bands), key=lambda e: e["id"])
    settings = {
        "stage": stage,
        "seed": params.get("seed"),
        "click_weight": params.get("click_weight"),
        "input_format": params.get("input_format"),
        "base_checkpoint": base_checkpoint,
        "trainer": __version__,
    }
    fingerprint = json_sha256(
        {
            "settings": settings,
            "teacher_train": t_train,
            "teacher_tune": t_tune,
            "clicks": c_all,
            "bands": b_all,
        }
    )
    train_ids = [e["id"] for e in t_train]
    click_ids = [e["id"] for e in c_all]
    summary: dict[str, Any] = {
        "train_label_ids_sha256": ids_sha256(train_ids),
        "n_teacher": len(t_train),
        "n_teacher_tune": len(t_tune),
        "n_clicks": len(c_all),
        "n_clicks_train": sum(1 for e in c_all if e["split"] == "train"),
        "n_clicks_val": sum(1 for e in c_all if e["split"] == "val"),
        "ref_example_ids": click_ids,
        "train_run": train_run,
        "fingerprint": fingerprint,
        "settings": settings,
    }
    if stage == "scorer":
        summary["ref_band_entity_ids"] = [e["id"] for e in b_all]
        summary["n_bands"] = len(b_all)
    if n_examples:
        summary["n_examples"] = dict(n_examples)
    # The run ID stays out of the file, so the same data and weights give the same artefact hash.
    document = {
        "format": 1,
        **{k: v for k, v in summary.items() if k != "train_run"},
        "teacher_version": params.get("teacher_version"),
        "train_label": t_train,
        "train_label_tune": t_tune,
        "ref_example": c_all,
        "ref_band": b_all,
    }
    return document, summary


def same_data(previous: Any, summary: Mapping[str, Any]) -> bool:
    """Whether a stored `model_version.data_manifest` describes the same training data and settings."""
    return (
        isinstance(previous, Mapping)
        and bool(previous.get("fingerprint"))
        and previous.get("fingerprint") == summary.get("fingerprint")
    )
