"""Tier metrics, end to end (metrics.md, "Tier metrics").

"Predicted tier" is the pipeline's draft tier `p`; "reviewed" is the owner's
click `g`; `S = {3, 4}`. An errored band has no prediction: it is a failure in
every recall metric and "no prediction" for false-positive purposes.
"""

from __future__ import annotations

import math
from collections.abc import Sequence
from dataclasses import dataclass
from datetime import date, timedelta
from typing import Any

from blacklist_eval import constants as C
from blacklist_eval.metrics.base import BASIS_SYSTEM, BASIS_WEAK, Metric, MetricContext
from blacklist_eval.reference import ReferenceSet
from blacklist_eval.rundir import PER_BAND, PER_CLAIM, Run
from blacklist_eval.stats import clopper_pearson_upper, trials_needed_for_bound

PRECISION_TARGETS = {4: "≥ 0.97", 3: "≥ 0.95"}
RECALL_TARGETS = {4: "≥ 0.85", 3: "≥ 0.70", 1: "≥ 0.60"}


@dataclass(frozen=True)
class BandOutcome:
    """A reference band joined with the run's prediction."""

    ref_id: str
    name: str
    split: str
    group: str
    #: Reviewed tier `g`.
    g: int
    #: Predicted (draft) tier `p`; `None` for an errored band.
    p: int | None
    model_tier: int | None
    origin: str
    hard_negative: str | None
    score: float | None
    confidence: float | None
    errored: bool
    #: Named in a cross-split link (leakage warning).
    linked: bool
    as_of: date | None
    #: Scored out of fold (train-split band with `per_band_oof.jsonl`).
    oof: bool = False

    @property
    def serious_g(self) -> bool:
        """Reviewed tier is T3 or T4."""
        return self.g in C.SERIOUS

    @property
    def serious_p(self) -> bool:
        """Predicted tier is T3 or T4."""
        return self.p in C.SERIOUS

    @property
    def correct(self) -> bool:
        """Predicted tier equals the reviewed tier."""
        return self.p == self.g


def join_bands(ref: ReferenceSet, run: Run, warnings: list[str]) -> list[BandOutcome]:
    """Joins the gated reference bands of the run's split with `per_band.jsonl`.

    The reference file is authoritative for the reviewed tier and the split.
    A reference band with no row in the run counts as errored. Result is in
    `ref_id` order (the harness processes bands in that order too).
    """
    if not run.has(PER_BAND):
        return []
    expected = ref.bands_for_run_split(run.meta.split)
    rows = run.band_index()
    linked = ref.linked_ref_ids()
    outcomes: list[BandOutcome] = []
    missing = 0
    mismatched = 0
    for ref_id in sorted(expected):
        band = expected[ref_id]
        row = rows.get(ref_id)
        if row is None:
            missing += 1
        elif row.reviewed_tier is not None and row.reviewed_tier != band.tier:
            mismatched += 1
        errored = row is None or row.errored
        outcomes.append(
            BandOutcome(
                ref_id=ref_id,
                name=band.name,
                split=band.split,
                group=band.group,
                g=band.tier,
                p=None if errored or row is None else row.predicted_tier,
                model_tier=None if row is None else row.model_tier,
                origin=band.origin,
                hard_negative=band.hard_negative,
                score=None if row is None else row.score,
                confidence=None if row is None else row.confidence,
                errored=errored,
                linked=ref_id in linked,
                as_of=band.as_of,
                oof=False if row is None else row.oof,
            )
        )
    if missing:
        warnings.append(
            f"{missing} reference band(s) of split {run.meta.split!r} have no row in "
            f"{PER_BAND}; counted as errored"
        )
    if mismatched:
        warnings.append(
            f"{mismatched} band(s): reviewed_tier in {PER_BAND} differs from the "
            "reference snapshot; the snapshot is used"
        )
    return outcomes


def scopes(outcomes: Sequence[BandOutcome]) -> dict[str, list[BandOutcome]]:
    """Key suffix → bands. `""` is the whole run; `@train`, `@val`, `@test` for
    each split present; `@train_val` and `@val_test` when both parts are
    present; `@test_unlinked` when the test split has cross-split-linked bands."""
    out: dict[str, list[BandOutcome]] = {"": list(outcomes)}
    by_split = {s: [o for o in outcomes if o.split == s] for s in C.SPLITS}
    for split, members in by_split.items():
        if members:
            out[f"@{split}"] = members
    if by_split["train"] and by_split["val"]:
        out["@train_val"] = by_split["train"] + by_split["val"]
    if by_split["val"] and by_split["test"]:
        out["@val_test"] = by_split["val"] + by_split["test"]
    if any(o.linked for o in by_split["test"]):
        out["@test_unlinked"] = [o for o in by_split["test"] if not o.linked]
    return out


SCOPE_LABELS = {
    "": "evaluated split",
    "@train": "train",
    "@val": "validation",
    "@test": "test only",
    "@train_val": "train + validation",
    "@val_test": "validation + test",
    "@test_unlinked": "test, without cross-split-linked bands",
}


def confusion_matrix(outcomes: Sequence[BandOutcome]) -> list[list[int]]:
    """5 rows (reviewed tier 0–4) × 6 columns (predicted tier 0–4, then "no
    prediction" for errored bands)."""
    matrix = [[0] * 6 for _ in C.TIERS]
    for o in outcomes:
        matrix[o.g][5 if o.p is None else o.p] += 1
    return matrix


def tier_metrics(
    outcomes: Sequence[BandOutcome], ctx: MetricContext, suffix: str = ""
) -> list[Metric]:
    """Precision and recall per tier, T3/T4 false positives, serious recall,
    under-call rate, hard-negative false positives, accuracy."""
    scope = SCOPE_LABELS.get(suffix, suffix)
    where = f" ({scope})"
    metrics: list[Metric] = []
    oof_note = "train-split bands scored out of fold" if any(o.oof for o in outcomes) else None

    for t in C.TIERS:
        both = sum(1 for o in outcomes if o.p == t and o.g == t)
        predicted = sum(1 for o in outcomes if o.p == t)
        reviewed = sum(1 for o in outcomes if o.g == t)
        metrics.append(
            ctx.rate(
                f"tier.precision.t{t}{suffix}",
                f"Precision of T{t}{where}",
                both,
                predicted,
                target=PRECISION_TARGETS.get(t),
            )
        )
        metrics.append(
            ctx.rate(
                f"tier.recall.t{t}{suffix}",
                f"Recall of T{t}{where}",
                both,
                reviewed,
                target=RECALL_TARGETS.get(t),
            )
        )

    negatives = [o for o in outcomes if not o.serious_g]
    false_pos = [o for o in negatives if o.serious_p]
    metrics.append(
        ctx.count(
            f"tier.fp_serious{suffix}",
            f"T3/T4 false positives{where}",
            len(false_pos),
            n=len(negatives),
            target="0 (E-04)",
            note=oof_note,
        )
    )

    positives = [o for o in outcomes if o.serious_g]
    metrics.append(
        ctx.rate(
            f"tier.serious_recall{suffix}",
            f"Serious recall{where}",
            sum(1 for o in positives if o.serious_p),
            len(positives),
            target="≥ 0.80",
            note="optimistic: reviewed serious bands mostly entered because "
            "the system flagged them",
        )
    )
    metrics.append(
        ctx.rate(
            f"tier.under_call{suffix}",
            f"Under-call rate, T3/T4 shown as T0{where}",
            sum(1 for o in positives if o.p == 0),
            len(positives),
            target="≤ 0.05",
        )
    )
    miss_capable = [o for o in positives if o.origin in C.MISS_CAPABLE_ORIGINS]
    metrics.append(
        ctx.rate(
            f"tier.serious_recall_miss_origins{suffix}",
            f"Serious recall on items from overrides and spot checks{where}",
            sum(1 for o in miss_capable if o.serious_p),
            len(miss_capable),
            note="items that did not enter because the system flagged them",
        )
    )
    metrics.append(
        ctx.rate(
            f"tier.accuracy{suffix}",
            f"Tier accuracy{where}",
            sum(1 for o in outcomes if o.correct),
            len(outcomes),
        )
    )

    hn_total = 0
    hn_n = 0
    for category in C.HN_CATEGORIES:
        members = [o for o in negatives if o.hard_negative == category]
        fps = sum(1 for o in members if o.serious_p)
        hn_total += fps
        hn_n += len(members)
        metrics.append(
            ctx.count(
                f"tier.hn_fp.{category}{suffix}",
                f"Hard-negative false positives, {category}{where}",
                fps,
                n=len(members),
                target="0",
            )
        )
    metrics.append(
        ctx.count(
            f"tier.hn_fp_total{suffix}",
            f"Hard-negative false positives, all categories{where}",
            hn_total,
            n=hn_n,
            target="0",
        )
    )
    return metrics


def spot_under_call(ref: ReferenceSet, ctx: MetricContext) -> Metric:
    """Under-call rate from the random-T0 spot checks: the share the owner
    rated "should be higher". The only unbiased miss estimate (metrics.md)."""
    spot = [b for b in ref.gated_bands().values() if b.origin == "spot_random_t0"]
    return ctx.rate(
        "tier.under_call_spot",
        "Under-call rate, random T0 spot checks",
        sum(1 for b in spot if b.tier != 0),
        len(spot),
        note="unbiased but noisy; all splits; a property of the results that were "
        "public when the spot check was answered",
    )


def fp_bound_projection(ref: ReferenceSet, x: int, n: int) -> dict[str, Any]:
    """What `n` can prove about the false-positive rate, and when the 95%
    upper bound would pass below 1% at the current rate of new reviewed
    non-serious bands (metrics.md)."""
    needed = trials_needed_for_bound(x, 0.01)
    dates = sorted(
        b.as_of for b in ref.gated_bands().values() if not b.serious and b.as_of is not None
    )
    weekly: float | None = None
    projected: str | None = None
    if dates:
        latest = dates[-1]
        window_start = latest - timedelta(days=56)
        recent = sum(1 for d in dates if d > window_start)
        weekly = recent / 8.0
        if needed is not None and n >= needed:
            projected = "reached"
        elif needed is not None and weekly > 0:
            weeks = math.ceil((needed - n) / weekly)
            projected = (latest + timedelta(weeks=weeks)).isoformat()
    return {
        "x": x,
        "n": n,
        "upper_bound": clopper_pearson_upper(x, n) if n else None,
        "supports_below_1pct": bool(n) and clopper_pearson_upper(x, n) < 0.01,
        "n_needed_for_1pct": needed,
        "new_negatives_per_week": weekly,
        "projected_date": projected,
    }


def weak_signal_agreement(run: Run, ctx: MetricContext) -> Metric | None:
    """Band tiers vs strong weak signals (provisional mode's band-level
    metric): watchdog list → serious expected; hard-negative candidate →
    non-serious expected."""
    rows = [b for b in run.bands if b.weak_expected in ("serious", "non_serious")]
    if not rows:
        return None
    scored = [b for b in rows if not b.errored]
    agree = sum(
        1 for b in scored if (b.predicted_tier in C.SERIOUS) == (b.weak_expected == "serious")
    )
    return ctx.rate(
        "weak.agreement",
        "Agreement of band tiers with strong weak signals",
        agree,
        len(rows),
        basis=BASIS_WEAK,
        note="consistency with weak signals, not accuracy",
    )


def association_cap(run: Run, ctx: MetricContext) -> tuple[Metric, list[str]] | None:
    """Association cap violations: bands predicted T3/T4 with no usable direct
    claim. Zero by construction; tested as an invariant."""
    if not run.has(PER_CLAIM) or not run.has(PER_BAND):
        return None
    with_direct = {c.ref_id for c in run.claims if c.direct}
    serious = [b for b in run.bands if not b.errored and b.predicted_tier in C.SERIOUS]
    violations = sorted(b.ref_id for b in serious if b.ref_id not in with_direct)
    metric = ctx.count(
        "invariant.assoc_cap_violations",
        "Association cap violations (T3/T4 without a usable direct claim)",
        len(violations),
        n=len(serious),
        basis=BASIS_SYSTEM,
        target="0",
    )
    return (metric, violations)
