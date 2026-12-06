"""Run orchestration: from a run directory (or a `bb-cli eval run`) to
`metrics.json`, `report.md` and `gate.json`.

Determinism: nothing here reads the wall clock into an output file. Random
draws (bootstrap) use the seed stamped in `run.json`; the run's own clock and
seeds are fixed by the `eval` profile and are checked by `verify_pins`.
"""

from __future__ import annotations

import shutil
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from blacklist_eval import constants as C
from blacklist_eval.bbcli import BbCli
from blacklist_eval.compare import (
    Baseline,
    Comparison,
    baseline_from_file,
    baseline_from_run,
    compare,
)
from blacklist_eval.gates import GateInputs, GateResult, evaluate_gate, external_metric, load_gates
from blacklist_eval.jsonio import (
    DataError,
    read_json,
    read_jsonl,
    sha256_file,
    write_json,
    write_text,
)
from blacklist_eval.metrics.base import Metric, MetricContext, MetricsDoc
from blacklist_eval.metrics.compute import compute_metrics
from blacklist_eval.metrics.loop import loop_file_metrics, teacher_precision
from blacklist_eval.reference import ReferenceSet, load_reference
from blacklist_eval.report import render_report
from blacklist_eval.rundir import (
    GATE_FILE,
    METRICS_FILE,
    REPORT_FILE,
    TEACHER_ITEMS,
    Run,
    _parse_teacher_item,
    load_run,
)

TEST_RUNS_FILE = "TEST_RUNS.md"
TEST_RUNS_HEADER = (
    "# Runs on the sealed test split\n\n"
    "Every run that touched the test split is appended here (gold-set-spec.md, E-05).\n\n"
    "| Run | Started | Reference | Corpus | Provider | Candidate | Purpose |\n"
    "|---|---|---|---|---|---|---|\n"
)


def eval_root() -> Path:
    """The `eval/` directory of a source checkout."""
    return Path(__file__).resolve().parent.parent


def resolve_reference(run: Run, ref_dir: Path | None) -> Path:
    """The snapshot directory of a run: `ref_dir`, else
    `eval/reference/<run.reference>`."""
    if ref_dir is not None:
        return ref_dir
    if run.meta.reference is None:
        raise DataError("run.json names no reference snapshot; pass --ref")
    return eval_root() / "reference" / run.meta.reference


def log_test_run(ref: ReferenceSet, run: Run, purpose: str) -> bool:
    """Appends the run to `TEST_RUNS.md` next to the snapshots, once per run.
    Returns whether a line was added."""
    path = ref.path.parent / TEST_RUNS_FILE
    text = path.read_text(encoding="utf-8") if path.exists() else TEST_RUNS_HEADER
    if f"| {run.meta.run_id} |" in text:
        return False
    if not text.endswith("\n"):
        text += "\n"
    text += (
        f"| {run.meta.run_id} | {run.meta.started_at} | {ref.snapshot} | "
        f"{run.meta.corpus_id} | {run.meta.provider} | {run.meta.candidate or '–'} | "
        f"{purpose} |\n"
    )
    write_text(path, text)
    return True


def verify_pins(
    run: Run,
    *,
    models: dict[str, Any] | None = None,
    candidate: str | None = None,
    provider: str | None = None,
    reference: str | None = None,
) -> list[str]:
    """Checks that a run used what was asked for: every pinned model version,
    the candidate in exactly one stage, the provider, the reference snapshot,
    a fixed clock and recorded seeds. Returns the problems found."""
    meta = run.meta
    problems: list[str] = []
    if provider is not None and meta.provider != provider:
        problems.append(f"provider is {meta.provider!r}, expected {provider!r}")
    if reference is not None and meta.reference != reference:
        problems.append(f"reference is {meta.reference!r}, expected {reference!r}")
    if meta.clock is None:
        problems.append("run.json has no fixed clock")
    if not meta.seeds:
        problems.append("run.json records no seeds")
    for stage in C.CHAIN_STAGES:
        if stage not in meta.models:
            problems.append(f"run.json pins no version for {stage}")
    if (candidate or None) != meta.candidate:
        problems.append(f"candidate is {meta.candidate!r}, expected {candidate!r}")
    cand_stage = meta.candidate_stage
    if candidate and cand_stage:
        key = "scorer_version" if cand_stage == "scorer" else cand_stage
        if str(meta.models.get(key)) != candidate:
            problems.append(f"models.{key} is {meta.models.get(key)!r}, not the candidate")
    if models is not None:
        for key, value in sorted(models.items()):
            swapped = (
                cand_stage is not None
                and key in (cand_stage, "scorer_version")
                and str(meta.models.get(key)) == candidate
            )
            if not swapped and meta.models.get(key) != value:
                problems.append(f"models.{key} is {meta.models.get(key)!r}, pinned {value!r}")
    return problems


# ---------------------------------------------------------------------------
# external gate inputs
# ---------------------------------------------------------------------------


def parity_metrics(raw: dict[str, Any], mode: str) -> list[Metric]:
    """Metrics from the JSON of `bb-cli eval parity`."""
    stage, n, agree = raw.get("stage"), raw.get("n"), raw.get("agree")
    if not isinstance(stage, str) or not isinstance(n, int) or not isinstance(agree, int) or n <= 0:
        raise DataError("parity output needs stage, n > 0 and agree")
    out = [
        external_metric(
            f"parity.agreement.{stage}", f"INT8 parity, {stage}", agree / n, mode, x=agree, n=n
        )
    ]
    spans_n, same = raw.get("spans_n"), raw.get("spans_identical")
    if isinstance(spans_n, int) and isinstance(same, int) and spans_n > 0:
        out.append(
            external_metric(
                f"parity.span_identical.{stage}",
                f"INT8 parity, identical spans, {stage}",
                same / spans_n,
                mode,
                x=same,
                n=spans_n,
            )
        )
    return out


def churn_metrics(raw: dict[str, Any], mode: str) -> list[Metric]:
    """Metrics from the JSON of `bb-cli eval churn`."""
    sampled, changed, touching = raw.get("sampled"), raw.get("changed"), raw.get("touching_134")
    if not isinstance(sampled, int) or not isinstance(changed, int) or sampled <= 0:
        raise DataError("churn output needs sampled > 0 and changed")
    if not isinstance(touching, int):
        touching = sum(
            1
            for c in raw.get("changes") or []
            if c.get("from") in C.APPROVAL_TIERS or c.get("to") in C.APPROVAL_TIERS
        )
    return [
        external_metric(
            "churn.rate",
            "Churn: share of public tiers that change",
            changed / sampled,
            mode,
            x=changed,
            n=sampled,
        ),
        external_metric(
            "churn.touching_134", "Churn: changes into or out of {1, 3, 4}", touching, mode
        ),
    ]


def _teacher_precisions(directory: Path, mode: str) -> dict[str, Metric]:
    path = directory / TEACHER_ITEMS
    if not path.exists():
        return {}
    rows = [_parse_teacher_item(r, f"{path}:{i}") for i, r in enumerate(read_jsonl(path), 1)]
    return {m.key: m for m in teacher_precision(rows, MetricContext(mode=mode))}


def teacher_metrics(
    directory: Path,
    mode: str,
    *,
    expected_sha: Path | None = None,
    previous: Path | None = None,
    noise: Path | None = None,
) -> list[Metric]:
    """Metrics from a `bb-cli eval teacher` output directory
    (`teacher.json`, `teacher_labels.jsonl`, `teacher_items.jsonl`).

    `expected_sha`: a file with the hex SHA-256 of the committed
    `teacher_labels.jsonl` (Gate A: "identical train_label output").
    `previous`: the output directory of the previous cassette's run and
    `noise`: `eval/reports/noise/teacher-<model>.json` (Gate T).
    """
    info = read_json(directory / "teacher.json")
    if not isinstance(info, dict):
        raise DataError(f"{directory}/teacher.json must be an object")
    out: list[Metric] = []
    if isinstance(info.get("misses"), int):
        out.append(
            external_metric(
                "teacher_replay.misses", "Teacher cassette misses", info["misses"], mode
            )
        )
    labels = directory / "teacher_labels.jsonl"
    if expected_sha is not None and expected_sha.exists() and labels.exists():
        wanted = expected_sha.read_text(encoding="utf-8").split()[0].lower()
        out.append(
            external_metric(
                "teacher_replay.labels_identical",
                "Teacher replay output identical to the committed labels",
                1.0 if sha256_file(labels) == wanted else 0.0,
                mode,
            )
        )
    out.extend(loop_file_metrics({"teacher": info}, MetricContext(mode=mode)))
    now = _teacher_precisions(directory, mode)
    out.extend(now.values())
    if previous is not None:
        before = _teacher_precisions(previous, mode)
        spread: dict[str, Any] = {}
        if noise is not None and noise.exists():
            loaded = read_json(noise)
            spread = loaded.get("spread", {}) if isinstance(loaded, dict) else {}
        worst, worst_lang = None, None
        for key in sorted(set(now) & set(before)):
            a, b = before[key].value, now[key].value
            if a is None or b is None:
                continue
            stage = key.split(".")[2].split("#")[0]
            if "#lang=" in key:
                worst_lang = max(worst_lang or 0.0, a - b)
            else:
                excess = (a - b) - float(spread.get(stage, 0.0))
                worst = excess if worst is None else max(worst, excess)
        if worst is not None:
            out.append(
                external_metric(
                    "teacher_gate.precision_drop_beyond_noise",
                    "Largest drop in teacher precision beyond the noise spread",
                    worst,
                    mode,
                )
            )
        out.append(
            external_metric(
                "teacher_gate.max_language_drop",
                "Largest per-language drop in teacher precision",
                worst_lang or 0.0,
                mode,
            )
        )
    return out


def teacher_noise(run_a: Path, run_b: Path) -> dict[str, Any]:
    """Spread of teacher precision between two live runs on `teacher-ci`
    (harness.md, "Determinism"); the content of `noise/teacher-<model>.json`."""
    a, b = _teacher_precisions(run_a, C.MODE_REVIEWED), _teacher_precisions(run_b, C.MODE_REVIEWED)
    spread: dict[str, float] = {}
    for key in sorted(set(a) & set(b)):
        if "#" in key or a[key].value is None or b[key].value is None:
            continue
        spread[key.split(".")[2]] = abs(float(a[key].value) - float(b[key].value))  # type: ignore[arg-type]
    return {"runs": [str(run_a), str(run_b)], "spread": spread}


# ---------------------------------------------------------------------------
# analysis of a run directory
# ---------------------------------------------------------------------------


@dataclass
class Analysis:
    """Everything computed for one run directory."""

    run: Run
    ref: ReferenceSet
    doc: MetricsDoc
    comparison: Comparison | None = None
    gate: GateResult | None = None
    baseline: Baseline | None = None
    written: list[Path] = field(default_factory=list)


def load_baseline(path: Path, ref_dir: Path | None, draws: int) -> Baseline:
    """A baseline from a run directory or a committed baseline file."""
    if path.is_dir():
        run = load_run(path)
        ref = load_reference(resolve_reference(run, ref_dir))
        return baseline_from_run(run, compute_metrics(run, ref, draws=draws))
    return baseline_from_file(path)


def analyse(
    run_dir: Path,
    *,
    ref_dir: Path | None = None,
    baseline: Path | None = None,
    draws: int = C.DEFAULT_BOOTSTRAP_DRAWS,
    open_test: bool = False,
    purpose: str = "report",
) -> Analysis:
    """Loads a run and its reference snapshot, computes the metrics and, with
    a baseline, the comparison. A run that touched the test split is logged
    in `TEST_RUNS.md`."""
    run = load_run(run_dir)
    ref = load_reference(resolve_reference(run, ref_dir))
    doc = compute_metrics(run, ref, draws=draws, open_test=open_test)
    analysis = Analysis(run=run, ref=ref, doc=doc)
    if doc.header.get("test_included"):
        log_test_run(ref, run, purpose)
    if baseline is not None:
        analysis.baseline = load_baseline(baseline, ref_dir, draws)
        reviewed = {k: b.tier for k, b in ref.gated_bands().items()}
        sealed = (
            set() if open_test else {k for k, b in ref.gated_bands().items() if b.split == "test"}
        )
        analysis.comparison = compare(run, doc, analysis.baseline, reviewed, sealed)
    return analysis


def run_gate(
    analysis: Analysis,
    gate: str,
    *,
    gates_file: Path | None = None,
    extra: list[Metric] | None = None,
    test: Analysis | None = None,
    test_base: Analysis | None = None,
    strict: bool = False,
    require_reviewed: bool = False,
    waived: frozenset[str] = frozenset(),
) -> GateResult:
    """Evaluates a gate over the analysis and stores the result on it."""
    new: dict[str, Metric] = dict(analysis.doc.metrics)
    if analysis.comparison is not None:
        new.update({m.key: m for m in analysis.comparison.metrics})
    new["reference.errors"] = external_metric(
        "reference.errors",
        "Reference validation errors",
        len(analysis.ref.errors),
        analysis.doc.mode,
    )
    for metric in extra or []:
        new[metric.key] = metric
    base = analysis.baseline.doc.metrics if analysis.baseline and analysis.baseline.doc else None
    inputs = GateInputs(
        mode=analysis.doc.mode,
        new=new,
        base=base,
        test_new=test.doc.metrics if test else None,
        test_base=test_base.doc.metrics if test_base else None,
        stage=analysis.run.meta.candidate_stage,
        strict=strict,
        require_reviewed=require_reviewed,
        waived=waived,
    )
    analysis.gate = evaluate_gate(gate, load_gates(gates_file), inputs)
    return analysis.gate


def write_outputs(
    analysis: Analysis, *, reports_dir: Path | None = None, aggregate_only: bool = False
) -> list[Path]:
    """Writes `metrics.json`, `report.md` and, after a gate, `gate.json` into
    the run directory, and copies them to `<reports_dir>/<run_id>/`."""
    run_dir = analysis.run.path
    files = [run_dir / METRICS_FILE, run_dir / REPORT_FILE]
    write_json(files[0], analysis.doc.to_json())
    write_text(
        files[1],
        render_report(
            analysis.doc,
            comparison=analysis.comparison,
            gate=analysis.gate,
            aggregate_only=aggregate_only,
        ),
    )
    if analysis.gate is not None:
        payload = analysis.gate.to_json()
        if analysis.comparison is not None:
            payload["comparison"] = analysis.comparison.to_json()
        files.append(run_dir / GATE_FILE)
        write_json(files[-1], payload)
    if reports_dir is not None:
        target = reports_dir / analysis.run.meta.run_id
        target.mkdir(parents=True, exist_ok=True)
        for file in list(files):
            shutil.copyfile(file, target / file.name)
            files.append(target / file.name)
    analysis.written = files
    return files


# ---------------------------------------------------------------------------
# orchestrated runs through bb-cli
# ---------------------------------------------------------------------------


def run_and_gate(
    cli: BbCli,
    *,
    ref: str,
    split: str,
    models: str = "active",
    provider: str = "cpu-int8",
    stages: str = "all",
    candidate: str | None = None,
    ref_dir: Path | None = None,
    baseline: Path | None = None,
    gate: str | None = None,
    reports_dir: Path | None = None,
    draws: int = C.DEFAULT_BOOTSTRAP_DRAWS,
    strict: bool = False,
) -> Analysis:
    """`bb-cli eval run`, pin check, metrics, report and (optionally) a gate."""
    snapshot_dir = ref_dir or eval_root() / "reference" / ref
    load_reference(snapshot_dir)  # refuse to spend a run on an invalid snapshot
    run_dir = cli.eval_run(
        ref=ref, split=split, models=models, provider=provider, stages=stages, candidate=candidate
    )
    analysis = analyse(
        run_dir, ref_dir=snapshot_dir, baseline=baseline, draws=draws, purpose=gate or "run"
    )
    pinned = None
    if models != "active":
        loaded = read_json(Path(models))
        pinned = loaded if isinstance(loaded, dict) else None
    problems = verify_pins(
        analysis.run, models=pinned, candidate=candidate, provider=provider, reference=ref
    )
    analysis.doc.warnings.extend(f"pin check: {p}" for p in problems)
    if gate is not None:
        result = run_gate(analysis, gate, strict=strict)
        if problems:
            result.outcome = "fail"
            result.notes.extend(f"pin check failed: {p}" for p in problems)
    write_outputs(analysis, reports_dir=reports_dir)
    write_json(
        analysis.run.path / "orchestration.json",
        {
            "calls": [
                {
                    "argv": c.argv,
                    "profile": c.profile,
                    "returncode": c.returncode,
                    "duration_s": round(c.duration_s, 3),
                    "output": c.output,
                }
                for c in cli.calls
            ],
            "pin_problems": problems,
        },
    )
    return analysis


def promotion(
    cli: BbCli,
    *,
    ref: str,
    candidate: str,
    provider: str = "gpu-fp32",
    ref_dir: Path | None = None,
    reports_dir: Path | None = None,
    draws: int = C.DEFAULT_BOOTSTRAP_DRAWS,
) -> Analysis:
    """The promotion gate P1–P6 for one candidate against the active models.

    Order: active and candidate on validation (P1, P3), candidate on train
    (P2, out of fold for the scorer), INT8 parity (P4), churn (P5); only if
    all of these pass, both on the sealed test split (P6), logged in
    `TEST_RUNS.md`.
    """
    snapshot_dir = ref_dir or eval_root() / "reference" / ref
    load_reference(snapshot_dir)
    stage = candidate.split("@", 1)[0]
    stage = stage if stage in C.ROLES else "scorer"
    common = {"ref": ref, "provider": provider}
    active_val = cli.eval_run(split="val", **common)
    cand_val = cli.eval_run(split="val", candidate=candidate, **common)
    cand_train = cli.eval_run(split="train", candidate=candidate, **common)

    analysis = analyse(
        cand_val, ref_dir=snapshot_dir, baseline=active_val, draws=draws, purpose="promotion"
    )
    mode = analysis.doc.mode
    extra: list[Metric] = []
    train_doc = analyse(cand_train, ref_dir=snapshot_dir, draws=draws, purpose="promotion").doc
    extra.extend(m for k, m in train_doc.metrics.items() if k.endswith("@train"))
    if stage not in ("s6", "scorer"):
        extra.extend(parity_metrics(cli.eval_parity(stage=stage, version=candidate), mode))
    extra.extend(churn_metrics(cli.eval_churn(candidate=candidate), mode))

    # Not strict: P4 does not apply to S6 and the scorer, and span parity only
    # to S2. Parity and churn for the other stages are always present here,
    # because a failed `bb-cli` call raises.
    result = run_gate(analysis, "promotion", extra=extra)
    if result.outcome == "p6_pending":
        test_base = analyse(
            cli.eval_run(split="test", **common),
            ref_dir=snapshot_dir,
            draws=draws,
            purpose="promotion P6 (active)",
        )
        test_new = analyse(
            cli.eval_run(split="test", candidate=candidate, **common),
            ref_dir=snapshot_dir,
            draws=draws,
            purpose="promotion P6 (candidate)",
        )
        run_gate(analysis, "promotion", extra=extra, test=test_new, test_base=test_base)
    write_outputs(analysis, reports_dir=reports_dir)
    return analysis
