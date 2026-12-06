"""Regression comparison of a run against a baseline (harness.md, "Comparison
report"; ci-gates.md Gate A "tier and claim changes vs the committed baseline").

A baseline is either another run directory (with its `metrics.json`
recomputed) or a committed baseline file such as `eval/baselines/ci.json`,
which holds only tiers and claims per band.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from blacklist_eval import SCHEMA_VERSION
from blacklist_eval import constants as C
from blacklist_eval.jsonio import DataError, read_json
from blacklist_eval.metrics.base import BASIS_SYSTEM, Metric, MetricContext, MetricsDoc
from blacklist_eval.rundir import Run
from blacklist_eval.stats import McNemar, mcnemar_exact


def band_snapshot(run: Run) -> dict[str, dict[str, Any]]:
    """`ref_id → {tier, model_tier, rule_trace, claims}`; `claims` maps a
    `dedup_key` to `[claim_type, verdict, usable]`."""
    out: dict[str, dict[str, Any]] = {}
    for band in run.bands:
        out[band.ref_id] = {
            "tier": band.predicted_tier,
            "model_tier": band.model_tier,
            "rule_trace": band.rule_trace,
            "claims": {},
        }
    for claim in run.claims:
        entry = out.setdefault(
            claim.ref_id, {"tier": None, "model_tier": None, "rule_trace": {}, "claims": {}}
        )
        entry["claims"][claim.dedup_key] = [claim.claim_type, claim.verdict, claim.usable]
    return out


def baseline_file_content(run: Run) -> dict[str, Any]:
    """The content of a committed baseline file for `run` (rule traces are
    left out: the file is reviewed in pull requests)."""
    bands = {
        ref_id: {"tier": e["tier"], "model_tier": e["model_tier"], "claims": e["claims"]}
        for ref_id, e in sorted(band_snapshot(run).items())
    }
    return {
        "schema": SCHEMA_VERSION,
        "run_id": run.meta.run_id,
        "reference": run.meta.reference,
        "corpus_id": run.meta.corpus_id,
        "split": run.meta.split,
        "provider": run.meta.provider,
        "models": run.meta.models,
        "bands": bands,
    }


@dataclass
class Baseline:
    """What a run is compared with."""

    label: str
    stamps: dict[str, str]
    bands: dict[str, dict[str, Any]]
    #: Present when the baseline is a run directory.
    doc: MetricsDoc | None = None
    run: Run | None = None


def baseline_from_run(run: Run, doc: MetricsDoc) -> Baseline:
    """A baseline from a loaded run and its metrics."""
    return Baseline(
        label=run.meta.run_id, stamps=run.meta.stamps(), bands=band_snapshot(run), doc=doc, run=run
    )


def baseline_from_file(path: Path) -> Baseline:
    """A baseline from a committed file (`eval/baselines/ci.json`)."""
    raw = read_json(path)
    if (
        not isinstance(raw, dict)
        or raw.get("schema") != SCHEMA_VERSION
        or not isinstance(raw.get("bands"), dict)
    ):
        raise DataError(f"{path}: not a baseline file of schema {SCHEMA_VERSION}")
    stamps = {k: str(raw.get(k)) for k in ("reference", "corpus_id", "split", "provider")}
    models = raw.get("models")
    if isinstance(models, dict):
        for key, value in sorted(models.items()):
            stamps[f"models.{key}"] = str(value)
    return Baseline(label=str(path), stamps=stamps, bands=raw["bands"])


@dataclass
class Comparison:
    """Result of comparing a run with a baseline."""

    baseline_label: str
    #: `(stamp, baseline, new)` for stamps that differ.
    stamp_diff: list[tuple[str, str, str]] = field(default_factory=list)
    warnings: list[str] = field(default_factory=list)
    #: `key → (baseline value, new value)` for metrics both sides have.
    deltas: dict[str, tuple[float | None, float | None]] = field(default_factory=dict)
    tier_changes: list[dict[str, Any]] = field(default_factory=list)
    claim_changes: list[dict[str, Any]] = field(default_factory=list)
    mcnemar: dict[str, McNemar] = field(default_factory=dict)
    newly_wrong: list[str] = field(default_factory=list)
    metrics: list[Metric] = field(default_factory=list)

    def to_json(self) -> dict[str, Any]:
        """Plain dict for `gate.json` and reports."""
        return {
            "baseline": self.baseline_label,
            "stamp_diff": [list(s) for s in self.stamp_diff],
            "warnings": self.warnings,
            "tier_changes": self.tier_changes,
            "claim_changes": self.claim_changes,
            "mcnemar": {
                k: {
                    "worse": m.worse,
                    "better": m.better,
                    "same": m.same,
                    "p_value": m.p_value,
                    "direction": m.direction,
                }
                for k, m in self.mcnemar.items()
            },
            "newly_wrong": self.newly_wrong,
            "metrics": {m.key: m.to_json() for m in self.metrics},
        }


#: Stamps whose difference makes a comparison unsound.
_MUST_MATCH = ("reference", "corpus_id", "provider", "split")


def compare(
    run: Run,
    doc: MetricsDoc,
    base: Baseline,
    reviewed: dict[str, int],
    sealed: set[str] | None = None,
) -> Comparison:
    """Compares `run` with `base`.

    `reviewed`: `ref_id → reviewed tier` of the gated reference bands.
    `sealed`: test-split bands whose per-band details stay closed; they are
    counted but not listed.
    """
    sealed = sealed or set()
    ctx = MetricContext(mode=doc.mode, seed=int(doc.header.get("seed") or C.DEFAULT_SEED))
    out = Comparison(baseline_label=base.label)
    new_stamps = run.meta.stamps()
    for key in sorted(set(new_stamps) | set(base.stamps)):
        a, b = base.stamps.get(key, "–"), new_stamps.get(key, "–")
        if key in base.stamps and a != b:
            out.stamp_diff.append((key, a, b))
            if key in _MUST_MATCH:
                out.warnings.append(
                    f"{key} differs (baseline {a}, new {b}): comparisons are "
                    "only sound on the same corpus, reference, split and provider"
                )

    new_bands = band_snapshot(run)
    touching = 0
    n_tier = 0
    n_claims = 0
    for ref_id in sorted(set(new_bands) | set(base.bands)):
        old, new = base.bands.get(ref_id), new_bands.get(ref_id)
        old_tier = None if old is None else old.get("tier")
        new_tier = None if new is None else new.get("tier")
        if old is None or new is None or old_tier != new_tier:
            n_tier += 1
            if old_tier in C.APPROVAL_TIERS or new_tier in C.APPROVAL_TIERS:
                touching += 1
            if ref_id not in sealed:
                out.tier_changes.append(
                    {
                        "ref_id": ref_id,
                        "baseline_tier": old_tier,
                        "new_tier": new_tier,
                        "reviewed_tier": reviewed.get(ref_id),
                        "baseline_rule_trace": None if old is None else old.get("rule_trace"),
                        "new_rule_trace": None if new is None else new.get("rule_trace"),
                    }
                )
        old_claims = {} if old is None else dict(old.get("claims") or {})
        new_claims = {} if new is None else dict(new.get("claims") or {})
        for key in sorted(set(old_claims) | set(new_claims)):
            before, after = old_claims.get(key), new_claims.get(key)
            if before is not None and after is not None and list(before) == list(after):
                continue
            n_claims += 1
            if ref_id not in sealed:
                kind = "added" if before is None else "removed" if after is None else "changed"
                out.claim_changes.append(
                    {
                        "ref_id": ref_id,
                        "dedup_key": key,
                        "kind": kind,
                        "baseline": before,
                        "new": after,
                    }
                )

    common = [r for r in sorted(reviewed) if r in new_bands and r in base.bands]
    base_ok = [base.bands[r].get("tier") == reviewed[r] for r in common]
    new_ok = [new_bands[r].get("tier") == reviewed[r] for r in common]
    if common:
        out.mcnemar["tier"] = mcnemar_exact(base_ok, new_ok)
        out.mcnemar["serious"] = mcnemar_exact(
            [
                (base.bands[r].get("tier") in C.SERIOUS) == (reviewed[r] in C.SERIOUS)
                for r in common
            ],
            [(new_bands[r].get("tier") in C.SERIOUS) == (reviewed[r] in C.SERIOUS) for r in common],
        )
    newly_wrong = [r for r, b, n in zip(common, base_ok, new_ok, strict=True) if b and not n]
    out.newly_wrong = [r for r in newly_wrong if r not in sealed]

    new_claim_wrong = 0
    if base.doc is not None:
        for key in sorted(set(doc.metrics) & set(base.doc.metrics)):
            out.deltas[key] = (base.doc.metrics[key].value, doc.metrics[key].value)
        old_items = base.doc.tables.get("item_correct") or {}
        new_items = doc.tables.get("item_correct") or {}
        for stage in ("s3", "s4", "s5"):
            a, b = old_items.get(stage) or {}, new_items.get(stage) or {}
            ids = sorted(set(a) & set(b))
            if ids:
                out.mcnemar[stage] = mcnemar_exact(
                    [bool(a[i]) for i in ids], [bool(b[i]) for i in ids]
                )
                new_claim_wrong += out.mcnemar[stage].worse

    out.metrics = [
        ctx.count(
            "compare.tier_changes",
            "Bands whose tier changed vs the baseline",
            n_tier,
            basis=BASIS_SYSTEM,
        ),
        ctx.count(
            "compare.tier_changes_134",
            "Tier changes into or out of {1, 3, 4}",
            touching,
            basis=BASIS_SYSTEM,
        ),
        ctx.count(
            "compare.claim_changes",
            "Claims added, removed or changed vs the baseline",
            n_claims,
            basis=BASIS_SYSTEM,
        ),
        ctx.count(
            "compare.new_reviewed_disagreements",
            "Reviewed decisions the baseline agreed with and the new run contradicts",
            len(newly_wrong) + new_claim_wrong,
        ),
    ]
    return out
