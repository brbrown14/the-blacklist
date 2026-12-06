"""Cost, latency and summary-text metrics
(metrics.md, "Cost and latency", "Summary-text metrics")."""

from __future__ import annotations

from collections import defaultdict
from collections.abc import Sequence

from blacklist_eval.metrics.base import BASIS_SYSTEM, Metric, MetricContext
from blacklist_eval.rundir import BandRow
from blacklist_eval.stats import quantile

#: Budgets per provider: (median, p95) seconds per band.
WALL_BUDGETS = {"gpu-fp32": (40.0, 90.0), "cpu-int8": (60.0, 180.0)}
RERANK_BUDGET_S = 25.0
MIN_BANDS_PER_DAY = 500


def cost_metrics(
    bands: Sequence[BandRow], provider: str | None, ctx: MetricContext
) -> list[Metric]:
    """Wall time per band (median, p95), time per stage, projected bands per day.

    Timings come from each band's `stats` (the `analysis_run.stats` of its
    run). Errored bands are left out.
    """
    walls = [w for b in bands if not b.errored for w in [b.wall_s] if w is not None]
    if not walls:
        return []
    median_budget, p95_budget = WALL_BUDGETS.get(provider or "", (None, None))
    who = f", {provider}" if provider else ""
    metrics = [
        ctx.value(
            "cost.wall_median_s",
            f"Wall time per band, median{who}",
            quantile(walls, 0.5),
            n=len(walls),
            unit="seconds",
            basis=BASIS_SYSTEM,
            target=f"≤ {median_budget:g} s" if median_budget else None,
        ),
        ctx.value(
            "cost.wall_p95_s",
            f"Wall time per band, p95{who}",
            quantile(walls, 0.95),
            n=len(walls),
            unit="seconds",
            basis=BASIS_SYSTEM,
            target=f"≤ {p95_budget:g} s" if p95_budget else None,
        ),
    ]
    mean_wall = sum(walls) / len(walls)
    if mean_wall > 0:
        metrics.append(
            ctx.value(
                "cost.bands_per_day",
                f"Projected bands per day (86,400 × 0.9 / mean wall time){who}",
                86_400 * 0.9 / mean_wall,
                n=len(walls),
                unit="value",
                basis=BASIS_SYSTEM,
                target=f"≥ {MIN_BANDS_PER_DAY} (CPU INT8)",
            )
        )
    per_stage: dict[str, list[float]] = defaultdict(list)
    for band in bands:
        if band.errored:
            continue
        for stage, seconds in band.stage_s.items():
            per_stage[stage].append(seconds)
    for stage in sorted(per_stage):
        target = f"≤ {RERANK_BUDGET_S:g} s" if stage == "rerank" else None
        metrics.append(
            ctx.value(
                f"cost.stage_median_s.{stage}",
                f"Time per band, {stage}, median{who}",
                quantile(per_stage[stage], 0.5),
                n=len(per_stage[stage]),
                unit="seconds",
                basis=BASIS_SYSTEM,
                target=target,
            )
        )
    return metrics


def summary_metrics(bands: Sequence[BandRow], ctx: MetricContext) -> list[Metric]:
    """Validator pass rate of the templated summaries (V2–V10) and the number
    of forbidden phrases found. A template that fails the validator is a
    template bug, so the target is 100%."""
    checked = [
        b
        for b in bands
        if not b.errored
        and b.summary_check is not None
        and isinstance(b.summary_check.get("passed"), bool)
    ]
    if not checked:
        return []
    forbidden = 0
    for band in checked:
        count = (band.summary_check or {}).get("forbidden_phrases")
        if isinstance(count, int) and not isinstance(count, bool):
            forbidden += count
    return [
        ctx.rate(
            "summary.validator_pass",
            "Validator pass rate, templated summaries (V2–V10)",
            sum(1 for b in checked if (b.summary_check or {}).get("passed") is True),
            len(checked),
            basis=BASIS_SYSTEM,
            target="100%",
        ),
        ctx.count(
            "summary.forbidden_phrases",
            "Forbidden phrases in stored summaries",
            forbidden,
            basis=BASIS_SYSTEM,
            target="0",
        ),
    ]
