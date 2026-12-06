"""`python -m blacklist_eval …` (also installed as `blacklist-eval`).

Exit status: 0 success or gate passed (also when the owner's approval is
needed); 1 a gate failed or validation found errors; 2 bad usage or
unreadable input; 3 promotion gate: P1–P5 passed, the sealed-test runs (P6)
are still to be supplied.
"""

from __future__ import annotations

import argparse
import sys
from collections.abc import Sequence
from pathlib import Path

from blacklist_eval import constants as C
from blacklist_eval import orchestrate
from blacklist_eval.bbcli import BbCli, BbCliError
from blacklist_eval.cassette import diff_stores, load_store, store_stats
from blacklist_eval.compare import baseline_file_content
from blacklist_eval.jsonio import DataError, dumps_pretty, read_json, write_json
from blacklist_eval.metrics.base import Metric
from blacklist_eval.reference import (
    ReferenceError_,
    check_frozen,
    coverage,
    load_reference,
    summary_counts,
)
from blacklist_eval.rundir import load_run

GATES = ("ci", "box", "rules", "teacher", "promotion", "release", "a", "b", "c", "t", "r", "p")


def _default_reports() -> Path:
    return orchestrate.eval_root() / "reports"


def _add_common(p: argparse.ArgumentParser) -> None:
    p.add_argument(
        "--ref",
        type=Path,
        default=None,
        help="reference snapshot directory (default: eval/reference/<run's snapshot>)",
    )
    p.add_argument(
        "--baseline",
        type=Path,
        default=None,
        help="baseline run directory, or a baseline file such as eval/baselines/ci.json",
    )
    p.add_argument(
        "--draws", type=int, default=C.DEFAULT_BOOTSTRAP_DRAWS, help="bootstrap draws for intervals"
    )
    p.add_argument(
        "--reports-dir",
        type=Path,
        default=None,
        help="where reports are copied (default: eval/reports)",
    )
    p.add_argument("--no-copy", action="store_true", help="write into the run directory only")
    p.add_argument(
        "--open-test",
        action="store_true",
        help="open per-band details of the sealed test split (quarterly full report)",
    )
    p.add_argument(
        "--aggregate-only",
        action="store_true",
        help="leave per-band and per-claim listings out of report.md (E-07)",
    )


def _reports_dir(args: argparse.Namespace) -> Path | None:
    if args.no_copy:
        return None
    return args.reports_dir or _default_reports()


def cmd_validate(args: argparse.Namespace) -> int:
    ref = load_reference(args.snapshot, strict=False)
    issues = list(ref.issues)
    if args.previous is not None:
        issues.extend(check_frozen(load_reference(args.previous, strict=False), ref))
    for issue in issues:
        print(issue.render())
    errors = sum(1 for i in issues if i.level == "error")
    warnings = len(issues) - errors
    print(dumps_pretty(summary_counts(ref)), end="")
    print(f"{ref.snapshot}: {errors} error(s), {warnings} warning(s); gate mode {ref.gate_mode()}")
    if errors or (args.strict_warnings and warnings):
        return 1
    return 0


def cmd_coverage(args: argparse.Namespace) -> int:
    ref = load_reference(args.snapshot, strict=False)
    print("| Target | Current | Goal | Shortfall | Filled by |\n|---|---|---|---|---|")
    for row in coverage(ref):
        current = "not derivable from the snapshot" if row.current is None else row.current
        shortfall = "–" if row.shortfall is None else row.shortfall
        print(f"| {row.target} | {current} | {row.goal} | {shortfall} | {row.stream} |")
    return 0


def cmd_report(args: argparse.Namespace) -> int:
    analysis = orchestrate.analyse(
        args.run_dir,
        ref_dir=args.ref,
        baseline=args.baseline,
        draws=args.draws,
        open_test=args.open_test,
    )
    files = orchestrate.write_outputs(
        analysis, reports_dir=_reports_dir(args), aggregate_only=args.aggregate_only
    )
    for file in files:
        print(file)
    return 0


def _external(args: argparse.Namespace, mode: str) -> list[Metric]:
    extra: list[Metric] = []
    for path in args.parity or []:
        raw = read_json(path)
        extra.extend(orchestrate.parity_metrics(raw if isinstance(raw, dict) else {}, mode))
    if args.churn is not None:
        raw = read_json(args.churn)
        extra.extend(orchestrate.churn_metrics(raw if isinstance(raw, dict) else {}, mode))
    if args.teacher is not None:
        expected = args.teacher_expected or orchestrate.eval_root() / "teacher-ci" / "labels.sha256"
        extra.extend(
            orchestrate.teacher_metrics(
                args.teacher,
                mode,
                expected_sha=expected,
                previous=args.teacher_previous,
                noise=args.teacher_noise,
            )
        )
    return extra


def cmd_gate(args: argparse.Namespace) -> int:
    analysis = orchestrate.analyse(
        args.run_dir,
        ref_dir=args.ref,
        baseline=args.baseline,
        draws=args.draws,
        open_test=args.open_test,
        purpose=f"gate {args.gate}",
    )
    test = test_base = None
    if args.test_run is not None and args.test_baseline is not None:
        test = orchestrate.analyse(
            args.test_run, ref_dir=args.ref, draws=args.draws, purpose="gate P6 (candidate)"
        )
        test_base = orchestrate.analyse(
            args.test_baseline, ref_dir=args.ref, draws=args.draws, purpose="gate P6 (active)"
        )
    result = orchestrate.run_gate(
        analysis,
        args.gate,
        gates_file=args.gates_file,
        extra=_external(args, analysis.doc.mode),
        test=test,
        test_base=test_base,
        strict=args.strict,
        require_reviewed=args.require_reviewed,
        waived=frozenset(args.waive or []),
    )
    orchestrate.write_outputs(
        analysis, reports_dir=_reports_dir(args), aggregate_only=args.aggregate_only
    )
    for check in result.checks:
        print(f"{check.status:8} {check.id:12} {check.label} — {check.detail}")
    for note in result.notes:
        print(f"note: {note}")
    print(f"{result.title}: {result.outcome} (gate mode {result.mode})")
    return result.exit_code


def cmd_baseline(args: argparse.Namespace) -> int:
    write_json(args.out, baseline_file_content(load_run(args.run_dir)))
    print(args.out)
    return 0


def cmd_run(args: argparse.Namespace) -> int:
    analysis = orchestrate.run_and_gate(
        BbCli(),
        ref=args.snapshot,
        split=args.split,
        models=args.models,
        provider=args.provider,
        stages=args.stages,
        candidate=args.candidate,
        ref_dir=args.ref,
        baseline=args.baseline,
        gate=args.gate,
        reports_dir=_reports_dir(args),
        draws=args.draws,
        strict=args.strict,
    )
    print(analysis.run.path)
    if analysis.gate is not None:
        print(f"{analysis.gate.title}: {analysis.gate.outcome}")
        return analysis.gate.exit_code
    return 0


def cmd_promote(args: argparse.Namespace) -> int:
    analysis = orchestrate.promotion(
        BbCli(),
        ref=args.snapshot,
        candidate=args.candidate,
        provider=args.provider,
        ref_dir=args.ref,
        reports_dir=_reports_dir(args),
        draws=args.draws,
    )
    assert analysis.gate is not None
    print(analysis.run.path)
    print(f"{analysis.gate.title}: {analysis.gate.outcome}")
    return analysis.gate.exit_code


def cmd_determinism(args: argparse.Namespace) -> int:
    """Two runs with the same provider and models are expected to be identical."""
    a = baseline_file_content(load_run(args.run_a))["bands"]
    b = baseline_file_content(load_run(args.run_b))["bands"]
    differing = sorted(k for k in set(a) | set(b) if a.get(k) != b.get(k))
    for ref_id in differing:
        print(f"differs: {ref_id}")
    print(f"{len(differing)} band(s) differ")
    return 1 if differing else 0


def cmd_teacher_noise(args: argparse.Namespace) -> int:
    out = args.out or _default_reports() / "noise" / f"teacher-{args.model}.json"
    payload = orchestrate.teacher_noise(args.run_a, args.run_b)
    payload["teacher_model"] = args.model
    write_json(out, payload)
    print(out)
    return 0


def cmd_cassette(args: argparse.Namespace) -> int:
    store, problems = load_store(args.directory)
    for problem in problems:
        print(f"problem: {problem}")
    print(dumps_pretty(store_stats(store)), end="")
    if args.against is not None:
        other, _ = load_store(args.against)
        diff = diff_stores(other, store)
        print(dumps_pretty({k: len(v) for k, v in diff.items()}), end="")
    return 1 if problems else 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="blacklist_eval", description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    p = sub.add_parser("validate", help="validate a reference snapshot")
    p.add_argument("snapshot", type=Path)
    p.add_argument(
        "--previous", type=Path, default=None, help="an earlier snapshot: check that no group moved"
    )
    p.add_argument("--strict-warnings", action="store_true")
    p.set_defaults(func=cmd_validate)

    p = sub.add_parser("coverage", help="coverage targets of a reference snapshot")
    p.add_argument("snapshot", type=Path)
    p.set_defaults(func=cmd_coverage)

    p = sub.add_parser("report", help="metrics.json and report.md for a run directory")
    p.add_argument("run_dir", type=Path)
    _add_common(p)
    p.set_defaults(func=cmd_report)

    p = sub.add_parser("gate", help="evaluate a gate; non-zero exit when it fails")
    p.add_argument("run_dir", type=Path)
    p.add_argument("--gate", required=True, choices=GATES)
    _add_common(p)
    p.add_argument("--gates-file", type=Path, default=None, help="default: eval/gates.toml")
    p.add_argument(
        "--parity",
        type=Path,
        action="append",
        help="JSON printed by `bb-cli --json eval parity` (repeatable)",
    )
    p.add_argument(
        "--churn", type=Path, default=None, help="JSON printed by `bb-cli --json eval churn`"
    )
    p.add_argument(
        "--teacher", type=Path, default=None, help="output directory of `bb-cli eval teacher`"
    )
    p.add_argument(
        "--teacher-expected",
        type=Path,
        default=None,
        help="file with the SHA-256 of the committed teacher_labels.jsonl",
    )
    p.add_argument(
        "--teacher-previous",
        type=Path,
        default=None,
        help="output directory of the previous cassette's teacher run (Gate T)",
    )
    p.add_argument(
        "--teacher-noise", type=Path, default=None, help="eval/reports/noise/teacher-<model>.json"
    )
    p.add_argument("--test-run", type=Path, default=None, help="P6: candidate on the test split")
    p.add_argument("--test-baseline", type=Path, default=None, help="P6: active on the test split")
    p.add_argument("--strict", action="store_true", help="a skipped check is a failure")
    p.add_argument(
        "--require-reviewed",
        action="store_true",
        help="fail in provisional gate mode (Gate R for going public)",
    )
    p.add_argument("--waive", action="append", help="ID of a waivable check (escalation path)")
    p.set_defaults(func=cmd_gate)

    p = sub.add_parser("baseline", help="write a committed baseline file from a run")
    p.add_argument("run_dir", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.set_defaults(func=cmd_baseline)

    p = sub.add_parser("run", help="bb-cli eval run, then report and optional gate")
    p.add_argument("--snapshot", required=True, help="reference snapshot name, e.g. r2027-03-07")
    p.add_argument("--split", required=True, choices=C.RUN_SPLITS)
    p.add_argument("--models", default="active", help="'active' or a models.json file")
    p.add_argument("--provider", default="cpu-int8", choices=C.PROVIDERS)
    p.add_argument("--stages", default="all", choices=C.RUN_STAGES)
    p.add_argument("--candidate", default=None, help="<stage>@<version>")
    p.add_argument("--gate", default=None, choices=GATES)
    p.add_argument("--strict", action="store_true")
    _add_common(p)
    p.set_defaults(func=cmd_run)

    p = sub.add_parser("promote", help="promotion gate P1–P6 for a candidate, through bb-cli")
    p.add_argument("--snapshot", required=True)
    p.add_argument("--candidate", required=True, help="<stage>@<version>")
    p.add_argument("--provider", default="gpu-fp32", choices=C.PROVIDERS)
    _add_common(p)
    p.set_defaults(func=cmd_promote)

    p = sub.add_parser("determinism", help="compare two runs that should be identical")
    p.add_argument("run_a", type=Path)
    p.add_argument("run_b", type=Path)
    p.set_defaults(func=cmd_determinism)

    p = sub.add_parser("teacher-noise", help="spread of teacher precision between two live runs")
    p.add_argument("run_a", type=Path)
    p.add_argument("run_b", type=Path)
    p.add_argument("--model", required=True, help="teacher model name, e.g. qwen3-8b-q5_k_m")
    p.add_argument("--out", type=Path, default=None)
    p.set_defaults(func=cmd_teacher_noise)

    p = sub.add_parser("cassette", help="check a teacher cassette directory; diff against another")
    p.add_argument("directory", type=Path)
    p.add_argument("--against", type=Path, default=None)
    p.set_defaults(func=cmd_cassette)
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    """Entry point. Returns the process exit status."""
    args = build_parser().parse_args(argv)
    try:
        return int(args.func(args))
    except ReferenceError_ as exc:
        print(exc, file=sys.stderr)
        return 1
    except (DataError, BbCliError, OSError, ValueError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
