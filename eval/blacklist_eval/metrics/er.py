"""Entity-resolution metrics (metrics.md, "Entity-resolution metrics").

On `er_pairs.jsonl` (merge-queue decisions and splits of automatic merges)
joined with `er.jsonl` (`bb-cli eval er`).
"""

from __future__ import annotations

from collections.abc import Sequence

from blacklist_eval.metrics.base import Metric, MetricContext
from blacklist_eval.reference import ErPair
from blacklist_eval.rundir import ErRow


def er_metrics(
    pairs: Sequence[ErPair],
    decisions: Sequence[ErRow],
    ctx: MetricContext,
    auto_merges: int | None = None,
) -> list[Metric]:
    """Merge precision (automatic), queue decision agreement, namesake false merges.

    `auto_merges` is the number of automatic merges made in the period the
    pair file covers (`manifest.json`: `counts.auto_merges`). Merge precision
    is `1 − splits of automatic merges / automatic merges`; it is an upper
    bound, since an unnoticed false merge is not counted.
    """
    metrics: list[Metric] = []
    by_pair = {d.pair_id: d for d in decisions}
    splits = [p for p in pairs if p.origin == "split_of_auto_merge"]
    if auto_merges is not None and auto_merges > 0:
        good = max(0, auto_merges - len(splits))
        metrics.append(
            ctx.rate(
                "er.merge_precision",
                "Merge precision (automatic merges)",
                good,
                auto_merges,
                target="≥ 0.99",
                note="an upper bound: an unnoticed false merge is not counted",
            )
        )

    queue = [p for p in pairs if p.origin == "merge_queue" and p.pair_id in by_pair]
    metrics.append(
        ctx.rate(
            "er.queue_agreement",
            "Queue pairs where the resolver's decision matched the owner's",
            sum(1 for p in queue if by_pair[p.pair_id].decision == p.label),
            len(queue),
            note=f"{sum(1 for p in pairs if p.origin == 'merge_queue') - len(queue)} queue pair(s) "
            "have no resolver decision in er.jsonl",
        )
    )

    namesakes = [p for p in pairs if p.category == "namesake" and p.label == "different"]
    false_merges = sum(
        1
        for p in namesakes
        if p.origin == "split_of_auto_merge"
        or (p.pair_id in by_pair and by_pair[p.pair_id].decision == "same")
    )
    metrics.append(
        ctx.count(
            "er.namesake_false_merges",
            "Namesake false merges",
            false_merges,
            n=len(namesakes),
            target="0",
        )
    )
    return metrics
