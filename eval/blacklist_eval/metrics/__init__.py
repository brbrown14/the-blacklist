"""Every metric of docs/07-evaluation-gold-set/metrics.md.

| Module | Section of metrics.md |
|---|---|
| `tiers` | Tier metrics (end to end), false-positive bound, pooled rows |
| `stages` | Per-stage metrics S1–S6, on clicks or on the teacher hold-out |
| `spans` | S2 span matching (exact and ≥ 50% overlap) |
| `items` | Joining claim-level reference items with a run's candidate claims |
| `claims` | Claim-level invariants, claim precision and recall |
| `retrieval` | Retrieval metrics |
| `er` | Entity-resolution metrics |
| `calibration` | ECE, Brier, reliability table, confidence usefulness |
| `cost` | Cost and latency |
| `summary` | Summary-text metrics |
| `loop` | Teacher and loop metrics |
| `compute` | Runs all of the above for one run directory |
"""

from blacklist_eval.metrics.base import Metric, MetricContext, MetricsDoc

__all__ = ["Metric", "MetricContext", "MetricsDoc"]
