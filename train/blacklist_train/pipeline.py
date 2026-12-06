"""One trainer run, end to end (CONTRACT.md sections 1, 5, 6 and 7).

    find and claim the train_run row -> load data (train / tune / val only)
    -> fine-tune -> calibrate -> export FP32 + INT8 -> parity -> write the
    artefact -> hash -> upload -> insert model_version + close the run.

The trainer never promotes a model and never reads the `gate` hold-out or the
`test` split.
"""

from __future__ import annotations

import json
import logging
import math
import shutil
import time
import tomllib
from collections import Counter
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from . import db
from . import labels as L
from .calibration import build_calibration, grid_argmax, scorer_calibration
from .config import Settings, standalone_params
from .errors import RunLost, Skip
from .examples import Build, class_counts, click_examples, teacher_examples
from .hashing import combined_from_hashes, file_hashes, sha256_file, version_for
from .manifest import build_manifest, same_data

log = logging.getLogger(__name__)

TRAIN_SHARE_OF_BUDGET = 0.6  # of params.max_minutes; the rest is for export, parity and upload
PLACEHOLDER_HASH = "TODO-fill-at-download"


@dataclass
class Context:
    stage: str
    settings: Settings
    params: dict[str, Any]
    conn: Any
    run_id: str | None
    heartbeat: db.Heartbeat | None
    started: float
    dry_run: bool
    force: bool

    def check_stop(self) -> None:
        if self.heartbeat is not None and self.heartbeat.lost.is_set():
            raise RunLost(f"train_run {self.run_id} is no longer running")

    def fresh_conn(self):
        """A new connection: the first one may have sat idle for hours of training."""
        try:
            self.conn.close()
        except Exception:  # noqa: BLE001, S110
            pass
        self.conn = db.connect(self.settings.database_url)
        return self.conn

    @property
    def train_deadline(self) -> float:
        minutes = float(self.params.get("max_minutes") or self.settings.max_minutes)
        return self.started + minutes * 60.0 * TRAIN_SHARE_OF_BUDGET


def _clean(obj: Any) -> Any:
    """JSON-safe copy: NaN / infinity -> null, numpy scalars -> Python numbers, Counter -> dict."""
    if isinstance(obj, Mapping):
        return {str(k): _clean(v) for k, v in obj.items()}
    if isinstance(obj, (list, tuple)):
        return [_clean(v) for v in obj]
    if hasattr(obj, "item") and not isinstance(obj, (str, bytes)):
        try:
            obj = obj.item()
        except Exception:  # noqa: BLE001
            return str(obj)
    if isinstance(obj, float) and not math.isfinite(obj):
        return None
    return obj


def write_json(path: Path, doc: Any) -> None:
    text = json.dumps(_clean(doc), indent=2, sort_keys=True, ensure_ascii=False, allow_nan=False)
    path.write_text(text + "\n", encoding="utf-8")


def _artefact_dir(ctx: Context) -> Path:
    name = ctx.run_id or f"standalone-{time.strftime('%Y%m%dT%H%M%S')}"
    path = Path(ctx.settings.workdir) / "artefacts" / ctx.stage / name
    if path.exists():
        shutil.rmtree(path)
    path.mkdir(parents=True)
    return path


def verify_base(settings: Settings, name: str) -> Path:
    """The base checkpoint directory, with its files checked against `deploy/models.lock`.

    Expected layout: `<base models dir>/<lock name>/{config.json, model.safetensors,
    tokenizer.json}`. The lock lists `model.safetensors` under `<name>` and
    `tokenizer.json` under `<name>-tokenizer`; `config.json` is not in the lock
    today (see the README).
    """
    directory = Path(settings.base_models_dir) / name
    for required in ("config.json", "model.safetensors", "tokenizer.json"):
        if not (directory / required).is_file():
            raise RuntimeError(f"base checkpoint file missing: {directory / required}")
    locked: dict[str, str] = {}
    lock_path = Path(settings.models_lock)
    if lock_path.is_file():
        with open(lock_path, "rb") as f:
            for entry in tomllib.load(f).get("model", []):
                if entry.get("name") in (name, f"{name}-tokenizer"):
                    locked[str(entry.get("file"))] = str(entry.get("sha256", "")).lower()
    problems = []
    for file in ("model.safetensors", "tokenizer.json"):
        want = locked.get(file)
        if not want or want == PLACEHOLDER_HASH.lower():
            problems.append(f"{file}: no hash in {lock_path}")
        elif sha256_file(directory / file) != want:
            raise RuntimeError(f"{directory / file} does not match the hash in {lock_path}")
    if problems:
        if not settings.allow_unlocked_base:
            raise RuntimeError(
                "base checkpoint is not hash-locked (" + "; ".join(problems) + "); "
                "fill deploy/models.lock or set TRAIN_ALLOW_UNLOCKED_BASE=1"
            )
        log.warning("base checkpoint %s is not hash-locked: %s", name, "; ".join(problems))
    return directory


def publish(
    ctx: Context,
    directory: Path,
    base_checkpoint: str,
    metrics: dict[str, Any],
    data_manifest: dict[str, Any],
    teacher_version: str | None,
) -> str:
    """Hashes the finished artefact, uploads it and registers the candidate. Returns the version."""
    from .store import ModelStore

    hashes = file_hashes(directory)
    combined = combined_from_hashes(hashes)
    version = version_for(ctx.stage, combined)
    base_prefix = str(ctx.params.get("artefact_prefix") or f"models/{ctx.stage}/").rstrip("/")
    prefix = f"{base_prefix}/{version}/"
    log.info("artefact %s: %d files, combined sha256 %s", version, len(hashes), combined)

    ctx.check_stop()
    conn = ctx.fresh_conn()
    if db.model_version_exists(conn, version):
        raise Skip("identical artefact")
    store = ModelStore(ctx.settings)
    keys = store.upload_dir(directory, prefix)
    ctx.check_stop()
    result = db.register_candidate(
        conn,
        run_id=ctx.run_id,
        role=ctx.stage,
        version=version,
        base_checkpoint=base_checkpoint,
        sha256={"combined": combined, "files": hashes},
        artefact_prefix=prefix,
        metrics=_clean(metrics),
        data_manifest=_clean(data_manifest),
        teacher_version=teacher_version,
    )
    if result == "duplicate":
        raise Skip("identical artefact")
    if result == "lost":
        store.delete_keys(keys)
        raise RunLost(f"train_run {ctx.run_id} was closed before the model could be registered")
    log.info("registered candidate %s at s3://%s/%s", version, ctx.settings.models_bucket, prefix)
    return version


def _nothing_changed(ctx: Context, summary: Mapping[str, Any]) -> None:
    if ctx.force:
        return
    if same_data(db.latest_data_manifest(ctx.conn, ctx.stage), summary):
        raise Skip("nothing changed: same training rows and settings as the newest registered version")


# ---------------------------------------------------------------------- chain


def _build(stage: str, rows: Sequence[Mapping[str, Any]], fn: Callable[[Mapping[str, Any]], Build]) -> Build:
    out = Build()
    for row in rows:
        out.extend(fn(row))
    return out


def _subset(items: Sequence[Any], n: int) -> list[Any]:
    """Up to `n` items, evenly spaced (deterministic)."""
    if len(items) <= n:
        return list(items)
    step = len(items) / n
    return [items[int(i * step)] for i in range(n)]


def train_chain(ctx: Context) -> str | None:
    stage, params, hyper = ctx.stage, ctx.params, ctx.settings.hyper
    fmt = str(params.get("input_format") or "in1")
    click_weight = float(params.get("click_weight") or ctx.settings.click_weight)
    seed = int(params.get("seed") or ctx.settings.seed)
    base_name = L.BASE_CHECKPOINT[stage]

    teacher_train = db.fetch_teacher_rows(ctx.conn, fmt, "train")
    teacher_tune = db.fetch_teacher_rows(ctx.conn, fmt, "tune")
    clicks = db.fetch_click_rows(ctx.conn)
    clicks_train = [r for r in clicks if r["split"] == "train"]
    clicks_val = [r for r in clicks if r["split"] == "val"]

    b_teacher = _build(stage, teacher_train, lambda r: teacher_examples(stage, r))
    b_clicks = _build(stage, clicks_train, lambda r: click_examples(stage, r, click_weight, fmt))
    b_tune = _build(stage, teacher_tune, lambda r: teacher_examples(stage, r))
    b_val = _build(stage, clicks_val, lambda r: click_examples(stage, r, click_weight, fmt))
    train_examples = b_teacher.examples + b_clicks.examples
    # Early stopping: val clicks once there are enough of them, else also the teacher tune slice
    # (provisional mode, docs/07 continuous-learning.md). Calibration always uses both.
    calib_examples = b_tune.examples + b_val.examples
    stop_examples = b_val.examples if len(b_val.examples) >= hyper.min_val_clicks else calib_examples

    teacher_version = params.get("teacher_version")
    if not teacher_version and teacher_train:
        teacher_version = Counter(str(r.get("teacher_version")) for r in teacher_train).most_common(1)[0][0]
    n_examples = {
        "train_teacher": len(b_teacher.examples),
        "train_clicks": len(b_clicks.examples),
        "tune_teacher": len(b_tune.examples),
        "val_clicks": len(b_val.examples),
    }
    document, summary = build_manifest(
        stage,
        {
            **params,
            "seed": seed,
            "click_weight": click_weight,
            "input_format": fmt,
            "teacher_version": teacher_version,
        },
        base_name,
        teacher_train=teacher_train,
        teacher_tune=teacher_tune,
        clicks=clicks,
        n_examples=n_examples,
        train_run=ctx.run_id,
    )
    primary = L.HEADS[stage][0][0]
    data_report = {
        "rows": {
            "teacher_train": len(teacher_train),
            "teacher_tune": len(teacher_tune),
            "clicks_train": len(clicks_train),
            "clicks_val": len(clicks_val),
        },
        "examples": n_examples,
        "classes_train": class_counts(train_examples, primary),
        "classes_val": class_counts(calib_examples, primary),
        "skipped": {
            "teacher_train": dict(b_teacher.skipped),
            "clicks_train": dict(b_clicks.skipped),
            "teacher_tune": dict(b_tune.skipped),
            "clicks_val": dict(b_val.skipped),
        },
        "teacher_versions": dict(Counter(str(r.get("teacher_version")) for r in teacher_train)),
    }
    if ctx.dry_run:
        print(
            json.dumps(
                _clean({"stage": stage, "data": data_report, "fingerprint": summary["fingerprint"]}), indent=2
            )
        )
        return None

    if len(train_examples) < hyper.min_examples:
        raise Skip(f"not enough data: {len(train_examples)} training examples (minimum {hyper.min_examples})")
    if stage == "s2":
        if not any(ex.spans for ex in train_examples):
            raise Skip("not enough data: no training example has a span")
    elif len(data_report["classes_train"]) < 2:
        raise Skip(f"not enough data: one class only ({data_report['classes_train']})")
    _nothing_changed(ctx, summary)

    # Heavy imports only from here on.
    from . import chain, export
    from .encoding import Encoder, featurize
    from .stage_eval import calibrate

    base_dir = verify_base(ctx.settings, base_name)
    chain.set_seed(seed)
    encoder = Encoder(str(base_dir / "tokenizer.json"), stage, hyper.max_length)
    train_feats, train_stats = featurize(stage, train_examples, encoder, for_eval=False)
    stop_feats, _ = featurize(stage, stop_examples, encoder, for_eval=False)
    calib_feats, calib_stats = featurize(stage, calib_examples, encoder, for_eval=True)
    log.info(
        "%s: %d training windows, %d early-stopping windows, %d calibration windows",
        stage,
        len(train_feats),
        len(stop_feats),
        len(calib_feats),
    )
    if not train_feats:
        raise Skip("not enough data: no supervised training window")

    ctx.check_stop()
    device = chain.pick_device(hyper.device)
    model = chain.build_model(stage, str(base_dir))
    scratch = Path(ctx.settings.workdir) / "scratch"
    scratch.mkdir(parents=True, exist_ok=True)
    fit_report = chain.fit(
        model,
        stage,
        train_feats,
        stop_feats,
        encoder.pad_id,
        hyper,
        seed,
        device,
        scratch / f"{stage}-best.pt",
        ctx.train_deadline,
        ctx.check_stop,
    )

    ctx.check_stop()
    calib_logits = chain.predict(model, stage, calib_feats, encoder.pad_id, device, hyper.eval_batch_size)
    temperatures, thresholds, val_metrics = calibrate(stage, calib_feats, calib_logits)

    # Parity sample: validation windows, topped up with training windows when validation is thin.
    parity_feats = _subset(calib_feats, hyper.parity_samples)
    if len(parity_feats) < min(100, hyper.parity_samples):
        parity_feats += _subset(train_feats, hyper.parity_samples - len(parity_feats))
    torch_logits = chain.predict(model, stage, parity_feats, encoder.pad_id, device, hyper.eval_batch_size)

    directory = _artefact_dir(ctx)
    fp32, int8 = directory / export.FP32_NAME, directory / export.INT8_NAME
    ctx.check_stop()
    export.export_fp32(
        model, stage, max(parity_feats, key=lambda f: len(f["ids"])), encoder.pad_id, fp32, hyper.opset
    )
    del model
    ctx.check_stop()
    export.quantize_int8(fp32, int8)
    ctx.check_stop()
    parity = export.parity_report(
        stage,
        parity_feats,
        torch_logits,
        export.ort_predict(fp32, stage, parity_feats, encoder.pad_id),
        export.ort_predict(int8, stage, parity_feats, encoder.pad_id),
    )
    log.info("parity: %s", parity)
    if not parity["passed"]:
        raise RuntimeError(f"ONNX parity check failed: {json.dumps(_clean(parity), sort_keys=True)}")

    shutil.copyfile(base_dir / "tokenizer.json", directory / "tokenizer.json")
    write_json(
        directory / "calibration.json",
        build_calibration(stage, temperatures, thresholds, hyper.max_length, encoder.pad_id),
    )
    metrics = {
        "train": {**fit_report, "n_windows": len(train_feats), "encoding": dict(train_stats)},
        "val": {
            **val_metrics,
            "n_windows": len(calib_feats),
            "encoding": dict(calib_stats),
            "early_stopping_on": "val_clicks"
            if stop_examples is b_val.examples
            else "teacher_tune+val_clicks",
        },
        "parity": parity,
        "data": data_report,
        "hyper": {k: v for k, v in hyper.__dict__.items() if not k.startswith("scorer_")},
        "base_checkpoint": base_name,
    }
    write_json(directory / "metrics.json", metrics)
    write_json(directory / "manifest.json", document)
    return publish(ctx, directory, base_name, metrics, summary, teacher_version)


# --------------------------------------------------------------------- scorer


def train_scorer(ctx: Context) -> str | None:
    import numpy as np

    from . import scorer as S

    params, hyper = ctx.params, ctx.settings.hyper
    seed = int(params.get("seed") or ctx.settings.seed)
    rows = db.fetch_band_rows(ctx.conn)
    train = [r for r in rows if r["split"] == "train"]
    val = [r for r in rows if r["split"] == "val"]
    tiers_tr = np.array([int(r["tier"]) for r in train], dtype=np.int64)
    tiers_va = np.array([int(r["tier"]) for r in val], dtype=np.int64)
    n_serious, n_other = int((tiers_tr >= 3).sum()), int((tiers_tr < 3).sum())
    document, summary = build_manifest(
        "scorer",
        {**params, "seed": seed},
        L.BASE_CHECKPOINT["scorer"],
        bands=rows,
        n_examples={"train_bands": len(train), "val_bands": len(val)},
        train_run=ctx.run_id,
    )
    data_report = {
        "train_bands": len(train),
        "val_bands": len(val),
        "tiers_train": {str(t): int((tiers_tr == t).sum()) for t in range(5)},
        "tiers_val": {str(t): int((tiers_va == t).sum()) for t in range(5)},
    }
    if ctx.dry_run:
        print(
            json.dumps(
                _clean({"stage": "scorer", "data": data_report, "fingerprint": summary["fingerprint"]}),
                indent=2,
            )
        )
        return None
    if n_serious < hyper.scorer_min_serious or n_other < hyper.scorer_min_other:
        raise Skip(
            f"not enough data: {n_serious} serious and {n_other} other reviewed train bands "
            f"(minimum {hyper.scorer_min_serious} / {hyper.scorer_min_other}); the scorer stays rules-only"
        )
    _nothing_changed(ctx, summary)

    names = S.feature_names(train)
    if not names:
        raise Skip("not enough data: the training bands carry no features")
    x_tr, x_va = S.feature_matrix(train, names), S.feature_matrix(val, names)
    y_tr = S.targets(tiers_tr)
    groups = [str(r.get("group_id") or r["entity_id"]) for r in train]

    boosters: dict[str, Any] = {}
    oof: dict[str, Any] = {}
    reports: dict[str, Any] = {}
    for head in S.HEADS:
        ctx.check_stop()
        rows_used = np.arange(len(train))
        if head == "explicit":
            # T4 against T3: trained on serious bands only, when there are enough of both.
            serious_rows = np.where(tiers_tr >= 3)[0]
            y_sub = y_tr[head][serious_rows]
            if len(serious_rows) >= 20 and 0 < int(y_sub.sum()) < len(y_sub):
                rows_used = serious_rows
        y = y_tr[head][rows_used]
        if len(np.unique(y)) < 2:
            raise Skip(f"not enough data: scorer head {head} has one class only")
        booster, head_oof, report = S.fit_head(
            head, x_tr[rows_used], y, [groups[i] for i in rows_used], names, seed
        )
        boosters[head] = booster
        full = S.predict_head(head, booster, x_tr, names)
        full[rows_used] = head_oof  # out-of-fold where the row was trained on
        oof[head] = full
        reports[head] = {
            **report,
            "monotone_constraints": dict(zip(names, S.monotone_constraints(head, names))),
            "hidden_features": [names[j] for j in S.hidden_columns(head, names)],
        }

    p_va = {f"p_{h}": S.predict_head(h, boosters[h], x_va, names) for h in S.HEADS}
    tiers_all = np.concatenate([tiers_tr, tiers_va])
    p_all = {h: np.concatenate([oof[h], p_va[f"p_{h}"]]) for h in S.HEADS}
    serious_all = tiers_all >= 3

    theta_serious = S.theta_zero_fp(p_all["serious"], serious_all)

    def explicit_f1(theta: float) -> float:
        pred = p_all["explicit"][serious_all] >= theta
        gold = tiers_all[serious_all] == 4
        tp = int((pred & gold).sum())
        precision = tp / int(pred.sum()) if pred.any() else 0.0
        recall = tp / int(gold.sum()) if gold.any() else 0.0
        if precision < 0.97 or precision + recall == 0:
            return -1.0
        return 2 * precision * recall / (precision + recall)

    def concern_balanced(theta: float) -> float:
        pred = p_all["concern"][~serious_all] >= theta
        gold = tiers_all[~serious_all] >= 1
        if not gold.any() or gold.all():
            return -1.0
        return 0.5 * (float(pred[gold].mean()) + float((~pred)[~gold].mean()))

    grid = [i / 100 for i in range(5, 96)]
    theta_explicit, v_explicit = grid_argmax(explicit_f1, grid)
    theta_concern, v_concern = grid_argmax(concern_balanced, grid)
    thresholds = {
        "theta_serious": theta_serious,
        "theta_explicit": theta_explicit if v_explicit >= 0 else 0.5,
        "theta_concern": theta_concern if v_concern >= 0 else 0.5,
    }

    directory = _artefact_dir(ctx)
    ctx.check_stop()
    S.export_onnx(boosters, names, directory / "scorer.onnx")
    x_parity = S.parity_rows(np.concatenate([x_tr, x_va]) if len(x_va) else x_tr, seed)
    source = {f"p_{h}": S.predict_head(h, boosters[h], x_parity, names) for h in S.HEADS}
    exported = S.onnx_predict(directory / "scorer.onnx", x_parity)
    max_diff = max(float(np.max(np.abs(source[n] - exported[n]))) for n in L.SCORER_OUTPUTS)
    if max_diff > S.PARITY_TOLERANCE:
        raise RuntimeError(
            f"scorer ONNX parity failed: max |dp| = {max_diff:.3g} (limit {S.PARITY_TOLERANCE})"
        )
    S.write_parity(directory / "parity.jsonl", x_parity, source)

    write_json(directory / "feature_spec.json", S.feature_spec(names))
    write_json(
        directory / "calibration.json",
        scorer_calibration(
            thresholds,
            {"targets": {"p_serious": "tier in {3,4}", "p_explicit": "tier == 4", "p_concern": "tier >= 1"}},
        ),
    )
    metrics = {
        "train": {"heads": reports, "n_features": len(names), "model": "lightgbm"},
        "val": S.validation_metrics(tiers_va, p_va, thresholds) if len(val) else {"n": 0},
        "parity": {"n_rows": len(x_parity), "max_abs_diff": max_diff, "passed": True},
        "data": data_report,
        "thresholds": thresholds,
    }
    write_json(directory / "metrics.json", metrics)
    write_json(directory / "manifest.json", document)
    return publish(ctx, directory, L.BASE_CHECKPOINT["scorer"], metrics, summary, None)


# ------------------------------------------------------------------------ run


def run(
    stage: str, settings: Settings, standalone: bool = False, dry_run: bool = False, force: bool = False
) -> int:
    """Runs one stage. Exit code 0 for succeeded / skipped / nothing to do, 1 for failed."""
    if not settings.database_url:
        log.error("no database URL (BB_DATABASE_URL, or database.url in the file BB_SECRETS_FILE points at)")
        return 1
    conn = db.connect(settings.database_url)
    run_id: str | None = None
    params = standalone_params(stage, settings)

    if not standalone:
        row = db.find_requested_run(conn, stage)
        if row is None:
            if not dry_run:
                log.info("no requested train_run for %s; nothing to do", stage)
                return 0
        else:
            if isinstance(row.get("params"), Mapping):
                params = {**params, **row["params"]}
            if not dry_run:
                if not db.claim_run(conn, row["id"]):
                    log.info("train_run %s was taken by another process; nothing to do", row["id"])
                    return 0
                run_id = row["id"]
                if settings.train_job_id and settings.train_job_id != run_id:
                    log.warning("TRAIN_JOB_ID=%s but the claimed run is %s", settings.train_job_id, run_id)
                log.info("train_run %s claimed for %s", run_id, stage)

    heartbeat = None
    if run_id is not None:
        heartbeat = db.Heartbeat(settings.database_url, run_id)
        heartbeat.start()
    ctx = Context(stage, settings, dict(params), conn, run_id, heartbeat, time.monotonic(), dry_run, force)

    def close(status: str, message: str) -> None:
        if run_id is None:
            return
        try:
            if not db.finish_run(ctx.fresh_conn(), run_id, status, message):
                log.warning("train_run %s was not running any more; left as it is", run_id)
        except Exception as e:  # noqa: BLE001
            log.error("could not close train_run %s as %s: %s", run_id, status, e)

    try:
        if not dry_run:
            missing = settings.missing_for_training()
            if missing:
                raise RuntimeError("missing settings: " + "; ".join(missing))
        version = train_scorer(ctx) if stage == "scorer" else train_chain(ctx)
        if version:
            log.info("%s: succeeded, candidate %s", stage, version)
        return 0
    except Skip as e:
        log.info("%s: skipped: %s", stage, e)
        close("skipped", str(e))
        return 0
    except RunLost as e:
        # Not our run any more: the worker has closed it. Touch nothing.
        log.error("%s: %s", stage, e)
        return 1
    except BaseException as e:  # includes Terminated and KeyboardInterrupt
        log.exception("%s: failed", stage)
        close("failed", f"{type(e).__name__}: {e}")
        return 1
    finally:
        if heartbeat is not None:
            heartbeat.stop()
        try:
            ctx.conn.close()
        except Exception:  # noqa: BLE001, S110
            pass


__all__ = ["Context", "publish", "run", "train_chain", "train_scorer", "verify_base", "write_json"]
