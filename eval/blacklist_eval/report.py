"""`report.md`: the run report and the comparison report (harness.md).

Section order follows harness.md, "Comparison report". Every rate is printed
as `x / n = r (95% CI lo–hi)`; the gate mode is stated at the top, in large
type when provisional. `aggregate_only` leaves out every per-band and
per-claim listing, for reports that leave the private area (E-07).
"""

from __future__ import annotations

import json
from collections.abc import Iterable, Sequence
from typing import Any

from blacklist_eval import constants as C
from blacklist_eval.compare import Comparison
from blacklist_eval.gates import GateResult
from blacklist_eval.metrics.base import Metric, MetricsDoc

STAGE_TITLES = {
    "s1": "S1 relevance",
    "s2": "S2 span tagger",
    "s3": "S3 claim classifier",
    "s4": "S4 subject attribution",
    "s5": "S5 verifier",
    "s6": "S6 translation",
}
STATUS_MARK = {
    "pass": "pass",
    "fail": "**FAIL**",
    "approval": "needs approval",
    "skip": "skipped",
    "info": "info",
    "waived": "waived",
    "pending": "pending",
}


def _cell(text: Any) -> str:
    return str(text).replace("|", "\\|").replace("\n", " ")


def table(headers: Sequence[str], rows: Iterable[Sequence[Any]]) -> str:
    """A Markdown table."""
    lines = ["| " + " | ".join(headers) + " |", "|" + "---|" * len(headers)]
    for row in rows:
        lines.append("| " + " | ".join(_cell(c) for c in row) + " |")
    return "\n".join(lines) + "\n"


def _delta_text(key: str, comparison: Comparison | None) -> str:
    if comparison is None or key not in comparison.deltas:
        return ""
    base, _ = comparison.deltas[key]
    return "–" if base is None else f"{base:.3f}"


def metric_table(metrics: Sequence[Metric], comparison: Comparison | None = None) -> str:
    """Metric, [baseline,] value with interval, target, basis."""
    if not metrics:
        return "_Not computed for this run (the input files are absent)._\n"
    headers = ["Metric", "Result", "Target", "Measured against"]
    if comparison is not None:
        headers.insert(1, "Baseline")
    rows = []
    for m in metrics:
        row: list[Any] = [
            m.label,
            m.render(),
            m.target or "reported",
            f"{m.basis}, {m.mode}" if m.mode == C.MODE_PROVISIONAL else m.basis,
        ]
        if comparison is not None:
            row.insert(1, _delta_text(m.key, comparison))
        rows.append(row)
    return table(headers, rows)


def _json_block(value: Any) -> str:
    return "```json\n" + json.dumps(value, indent=2, sort_keys=True, ensure_ascii=False) + "\n```\n"


def _confusion(matrix: list[list[int]]) -> str:
    headers = ["reviewed \\ predicted", "T0", "T1", "T2", "T3", "T4", "no prediction"]
    return table(headers, [[f"T{g}", *row] for g, row in enumerate(matrix)])


def render_report(
    doc: MetricsDoc,
    *,
    comparison: Comparison | None = None,
    gate: GateResult | None = None,
    aggregate_only: bool = False,
) -> str:
    """The Markdown report for one run, optionally against a baseline."""
    h = doc.header
    out: list[str] = [f"# Evaluation report — run {h.get('run_id')}\n"]

    # 1. Header
    if doc.mode == C.MODE_PROVISIONAL:
        out.append(
            f"# PROVISIONAL\n\n**{C.PROVISIONAL_BANNER}.** Every number below is "
            "provisional until the reference set reaches its minimum size.\n"
        )
    else:
        out.append("Gate mode: **reviewed**.\n")
    counts = h.get("reference_test_counts") or {}
    out.append(
        table(
            ["Stamp", "Value"],
            [
                ["Gate mode", doc.mode],
                ["Reference snapshot", h.get("reference")],
                ["Corpus", h.get("corpus_id")],
                ["Split", h.get("split")],
                ["Execution provider", h.get("provider")],
                ["Stages", h.get("stages")],
                ["Candidate", h.get("candidate") or "none"],
                ["Seed (bootstrap), draws", f"{h.get('seed')}, {h.get('bootstrap_draws')}"],
                ["Fixed clock", h.get("clock")],
                ["Seeds of the run", json.dumps(h.get("seeds") or {}, sort_keys=True)],
                ["Git commit, config hash", f"{h.get('git_commit')}, {h.get('config_hash')}"],
                ["Stage metrics measured against", h.get("stage_basis")],
                [
                    "Reviewed bands in the test split",
                    f"{counts.get('serious')} T3/T4, {counts.get('non_serious')} other",
                ],
                *[[f"models.{k}", v] for k, v in sorted((h.get("models") or {}).items())],
            ],
        )
    )
    if comparison is not None:
        out.append(f"## Compared with baseline {comparison.baseline_label}\n")
        if comparison.stamp_diff:
            out.append(
                table(
                    ["Stamp", "Baseline", "**New**"],
                    [[k, a, f"**{b}**"] for k, a, b in comparison.stamp_diff],
                )
            )
        else:
            out.append("All stamps are identical.\n")
    notes = list(doc.warnings) + (comparison.warnings if comparison else [])
    if notes:
        out.append("**Warnings**\n\n" + "\n".join(f"- {w}" for w in notes) + "\n")
    out.append(f"_{h.get('anchoring_note')}_\n")

    # 2. Gate table
    if gate is not None:
        out.append(f"## Gate: {gate.title}\n\nOutcome: **{gate.outcome}**\n")
        out.append(
            table(
                ["Check", "What", "Status", "Detail"],
                [
                    [c.id, c.label, STATUS_MARK.get(c.status, c.status), c.detail]
                    for c in gate.checks
                ],
            )
        )
        if gate.notes:
            out.append("\n".join(f"- {n}" for n in gate.notes) + "\n")

    # 3. Per-stage tables, per language
    out.append("## Per-stage metrics\n")
    for stage, title in STAGE_TITLES.items():
        metrics = [
            m for m in doc.with_prefix(f"stage.{stage}.") if not m.key.startswith("stage.s3.f1.")
        ]
        out.append(f"### {title}\n\n" + metric_table(metrics, comparison))
        if stage == "s3" and doc.tables.get("s3_per_type"):
            out.append(
                table(
                    ["claim_type", "n", "Precision", "Recall", "F1", ""],
                    [
                        [
                            r["type"],
                            r["n"],
                            f"{r['precision']:.3f}",
                            f"{r['recall']:.3f}",
                            f"{r['f1']:.3f}",
                            "thin" if r["thin"] else "",
                        ]
                        for r in doc.tables["s3_per_type"]
                    ],
                )
            )

    # 4. Tier metrics, confusion matrices, tier changes
    out.append("## Tier metrics (end to end, draft tiers)\n")
    out.append(
        metric_table(
            [m for m in doc.with_prefix("tier.") if "@" not in m.key] + doc.with_prefix("weak."),
            comparison,
        )
    )
    out.append("### Pooled false-positive estimate\n")
    fp_rows = []
    for suffix, label, optimism in (
        ("@test", "test only", "none (never trained or tuned on)"),
        ("@val_test", "validation + test", "small (thresholds and early stopping use validation)"),
        (
            "",
            "all reviewed non-serious bands in this run",
            "larger: train items are training targets; the scorer is scored out of fold",
        ),
    ):
        m = doc.get(f"tier.fp_serious{suffix}")
        if m is not None:
            fp_rows.append([label, m.render(), optimism])
    out.append(table(["Row", "T3/T4 false positives", "Optimism"], fp_rows))
    bound = doc.tables.get("fp_bound")
    if bound:
        out.append(
            f"With {bound['x']} false positive(s) in {bound['n']} reviewed non-serious bands the "
            "exact one-sided 95% upper bound on the false-positive rate is "
            + (f"{bound['upper_bound'] * 100:.2f}%" if bound["upper_bound"] is not None else "–")
            + f"; this {'supports' if bound['supports_below_1pct'] else 'does not support'} "
            f'"< 1%". Bands needed for that at this count: {bound["n_needed_for_1pct"]}. '
            f"New reviewed non-serious bands per week: {bound['new_negatives_per_week']}; "
            f"projected date: {bound['projected_date'] or 'not projectable'}. Reviewed negatives "
            "are not a random sample (hard negatives are over-represented); the number is meant "
            "to be pessimistic.\n"
        )
    for key in sorted(k for k in doc.tables if k.startswith("confusion")):
        scope = key[len("confusion") :] or "evaluated split"
        out.append(f"### Confusion matrix ({scope.lstrip('@')})\n\n" + _confusion(doc.tables[key]))
    if "@test_unlinked" in "".join(doc.metrics):
        out.append(
            "### Test split without cross-split-linked bands\n\n"
            + metric_table(
                [m for m in doc.with_prefix("tier.") if m.key.endswith("@test_unlinked")]
            )
        )
    if comparison is not None:
        n_changes = next((m for m in comparison.metrics if m.key == "compare.tier_changes"), None)
        out.append(
            "### Bands whose tier changed\n\n"
            f"{int(n_changes.value) if n_changes and n_changes.value is not None else 0} "
            "band(s) changed tier.\n"
        )
        if aggregate_only:
            out.append("_Per-band details are left out of this aggregate report._\n")
        else:
            for change in comparison.tier_changes:
                out.append(
                    f"- `{change['ref_id']}`: T{change['baseline_tier']} → "
                    f"T{change['new_tier']} (reviewed: {change['reviewed_tier']})\n"
                )
                out.append(
                    "  Baseline rule trace:\n\n" + _json_block(change["baseline_rule_trace"])
                )
                out.append("  New rule trace:\n\n" + _json_block(change["new_rule_trace"]))
            if len(comparison.tier_changes) < (
                n_changes.value if n_changes and n_changes.value else 0
            ):
                out.append("_Changes in the sealed test split are counted but not listed._\n")

    # 5. Every T3/T4 false positive, in full
    fps = doc.lists.get("fp_serious", [])
    out.append(
        "## T3/T4 false positives\n\nThis list is expected to be empty. "
        f"It has {len(fps)} entr{'y' if len(fps) == 1 else 'ies'}.\n"
    )
    if not aggregate_only:
        for fp in fps:
            out.append(
                f"### {fp['name']} (`{fp['ref_id']}`, {fp['split']})\n\n"
                f"Reviewed T{fp['reviewed_tier']}, predicted T{fp['predicted_tier']} "
                f"(model tier {fp['model_tier']}, score {fp['score']}); origin "
                f"{fp['origin']}; hard-negative category {fp['hard_negative'] or 'none'}.\n"
            )
            out.append("Features:\n\n" + _json_block(fp.get("features")))
            out.append("Rule trace:\n\n" + _json_block(fp.get("rule_trace")))
            out.append(
                "Claims used:\n\n"
                + table(
                    ["Type", "Polarity", "Role", "Verdict", "Lang", "Quote", "Source", "Document"],
                    [
                        [
                            c["claim_type"],
                            c["polarity"],
                            c["role"],
                            c["verdict"],
                            c["lang"],
                            c["quote"],
                            c["source"],
                            str(c["content_hash"])[:12],
                        ]
                        for c in fp.get("claims", [])
                    ],
                )
            )

    # 6. Reviewed decisions the run disagrees with (P3)
    out.append("## Reviewed decisions the run disagrees with (P3)\n")
    out.append(metric_table(doc.with_prefix("reviewed."), comparison))
    sealed = (doc.tables.get("sealed") or {}).get("test_tier_disagreements", 0)
    if sealed:
        out.append(f"{sealed} disagreement(s) in the sealed test split are counted, not listed.\n")
    if not aggregate_only:
        rows = [
            [
                d["ref_id"],
                d["name"],
                d["split"],
                f"T{d['reviewed_tier']}",
                f"T{d['predicted_tier']}",
            ]
            for d in doc.lists.get("tier_disagreements", [])
        ]
        if rows:
            out.append(table(["ref_id", "Name", "Split", "Reviewed", "Predicted"], rows))
        rows = [
            [d["ref_claim_id"], d["ref_id"], d["kind"]]
            for d in doc.lists.get("claim_disagreements", [])
        ]
        if rows:
            out.append(table(["Claim item", "Band", "Disagreement"], rows))
        if comparison is not None and comparison.newly_wrong:
            out.append(
                "Reviewed tiers the baseline agreed with and this run contradicts: "
                + ", ".join(f"`{r}`" for r in comparison.newly_wrong)
                + "\n"
            )

    # 7. Claim-level
    out.append(
        "## Claim-level\n\n"
        + metric_table(doc.with_prefix("invariant.") + doc.with_prefix("claim."), comparison)
    )
    # 8. Retrieval
    out.append("## Retrieval\n\n" + metric_table(doc.with_prefix("retrieval."), comparison))
    if doc.with_prefix("er."):
        out.append("## Entity resolution\n\n" + metric_table(doc.with_prefix("er."), comparison))
    # 9. Calibration
    out.append("## Calibration\n\n" + metric_table(doc.with_prefix("calib."), comparison))
    for key in sorted(k for k in doc.tables if k.startswith("reliability")):
        scope = key[len("reliability") :].lstrip("@") or "evaluated split"
        out.append(
            f"### Reliability diagram data ({scope})\n\n"
            + table(
                ["Bin", "n", "Score range", "Mean score", "Observed T3/T4 rate (95% CI)"],
                [
                    [
                        r["bin"],
                        r["n"],
                        f"{r['score_min']:.3f}–{r['score_max']:.3f}",
                        f"{r['mean_score']:.3f}",
                        f"{r['observed']:.3f} ({r['observed_low']:.3f}–{r['observed_high']:.3f})",
                    ]
                    for r in doc.tables[key]
                ],
            )
        )
    # 10. Cost
    out.append(
        "## Cost\n\n"
        + metric_table(
            doc.with_prefix("run.") + doc.with_prefix("cost.") + doc.with_prefix("summary."),
            comparison,
        )
    )
    loop_metrics = (
        doc.with_prefix("teacher.") + doc.with_prefix("loop.") + doc.with_prefix("production.")
    )
    if loop_metrics:
        out.append("## Teacher and loop\n\n" + metric_table(loop_metrics, comparison))
    # 11. Paired significance
    if comparison is not None:
        out.append(
            "## Paired significance (exact McNemar)\n\nA change is called an improvement "
            "or a regression only when p < 0.05 or when a gate flips.\n"
        )
        out.append(
            table(
                [
                    "Outcome",
                    "Baseline right, new wrong",
                    "Baseline wrong, new right",
                    "Same",
                    "p",
                    "Verdict",
                ],
                [
                    [name, m.worse, m.better, m.same, f"{m.p_value:.4f}", m.direction]
                    for name, m in sorted(comparison.mcnemar.items())
                ],
            )
        )
        out.append(metric_table(comparison.metrics))
    return "\n".join(out)
