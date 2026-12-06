"""Gates as data (ci-gates.md; continuous-learning.md P1–P6).

Gate definitions live in `eval/gates.toml`. This module evaluates them over
metric namespaces:

- `new`: the run's `metrics.json`, the `compare.*` metrics against the
  baseline, and external inputs (`parity.*`, `churn.*`, `teacher_replay.*`,
  `teacher_gate.*`, `reference.*`);
- `base`: the baseline run's metrics (the active model, or the previous run);
- `test_new` / `test_base`: the sealed-test runs of promotion check P6.

Outcomes: `pass`, `needs_approval` (the owner's one click), `fail`,
`p6_pending` (P1–P5 passed; the sealed test has not been run yet).
"""

from __future__ import annotations

import operator
import tomllib
from collections.abc import Callable, Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from blacklist_eval import SCHEMA_VERSION
from blacklist_eval import constants as C
from blacklist_eval.jsonio import DataError
from blacklist_eval.metrics.base import BASIS_SYSTEM, Metric

Metrics = Mapping[str, Metric]

OPS: dict[str, Callable[[float, float], bool]] = {
    "<=": operator.le,
    ">=": operator.ge,
    "==": operator.eq,
    "<": operator.lt,
    ">": operator.gt,
}
GATE_ALIASES = {
    "a": "ci",
    "b": "box",
    "c": "rules",
    "t": "teacher",
    "r": "release",
    "p": "promotion",
}
EXIT_CODES = {"pass": 0, "needs_approval": 0, "fail": 1, "p6_pending": 3}


def default_gates_file() -> Path:
    """`eval/gates.toml` in a source checkout, else the copy inside the wheel."""
    here = Path(__file__).resolve().parent
    source = here.parent / "gates.toml"
    return source if source.exists() else here / "gates.toml"


def load_gates(path: Path | None = None) -> dict[str, Any]:
    """Reads the gate definitions."""
    file = path or default_gates_file()
    try:
        with file.open("rb") as fh:
            data = tomllib.load(fh)
    except FileNotFoundError as exc:
        raise DataError(f"{file}: gate definitions not found") from exc
    except tomllib.TOMLDecodeError as exc:
        raise DataError(f"{file}: {exc}") from exc
    if not isinstance(data.get("gate"), dict):
        raise DataError(f"{file}: no [gate.*] tables")
    return data


@dataclass(frozen=True)
class CheckResult:
    """Result of one check. `status`: `pass`, `fail`, `approval`, `skip`
    (input absent), `info` (reported, not blocking), `waived`, `pending`."""

    id: str
    label: str
    status: str
    detail: str

    def to_json(self) -> dict[str, str]:
        """Plain dict."""
        return {"id": self.id, "label": self.label, "status": self.status, "detail": self.detail}


@dataclass
class GateResult:
    """Result of one gate."""

    gate: str
    title: str
    mode: str
    outcome: str
    checks: list[CheckResult] = field(default_factory=list)
    notes: list[str] = field(default_factory=list)

    @property
    def exit_code(self) -> int:
        """0 pass (also when the owner's approval is needed), 1 fail, 3 P6 pending."""
        return EXIT_CODES[self.outcome]

    def to_json(self) -> dict[str, Any]:
        """The content of `gate.json`."""
        return {
            "schema": SCHEMA_VERSION,
            "gate": self.gate,
            "title": self.title,
            "mode": self.mode,
            "outcome": self.outcome,
            "notes": self.notes,
            "checks": [c.to_json() for c in self.checks],
        }


def external_metric(
    key: str, label: str, value: float, mode: str, *, x: int | None = None, n: int | None = None
) -> Metric:
    """A metric from an input outside the run directory (parity, churn, …)."""
    return Metric(key, label, float(value), x=x, n=n, mode=mode, basis=BASIS_SYSTEM, unit="value")


def _field(metric: Metric | None, name: str) -> float | None:
    if metric is None:
        return None
    value = getattr(metric, name, None)
    return None if value is None else float(value)


def _fmt(value: float | None) -> str:
    return "–" if value is None else f"{value:.4g}"


@dataclass
class GateInputs:
    """Everything a gate may look at."""

    mode: str
    new: Metrics
    base: Metrics | None = None
    test_new: Metrics | None = None
    test_base: Metrics | None = None
    #: Stage of the candidate (`s1` … `s6`, `scorer`) for P1 and P6.
    stage: str | None = None
    #: Treat a skipped check (absent input) as a failure.
    strict: bool = False
    #: Fail when the gate mode is provisional (Gate R for going public).
    require_reviewed: bool = False
    #: IDs of waivable checks the operator waives (a dated entry in
    #: `eval/reports/escalations.md` is the operator's responsibility).
    waived: frozenset[str] = frozenset()


def _status_for_failure(check: Mapping[str, Any], inputs: GateInputs) -> str:
    only = check.get("mode")
    if only is not None and only != inputs.mode:
        return "info"
    if check.get("waivable") and str(check.get("id")) in inputs.waived:
        return "waived"
    return "approval" if check.get("on_fail") == "approval" else "fail"


def _missing(check: Mapping[str, Any], what: str) -> tuple[str, str]:
    policy = check.get("missing", "fail")
    return ("skip" if policy == "skip" else "fail", f"{what} is not available")


def _threshold(check: Mapping[str, Any], key: str, inputs: GateInputs) -> tuple[str, str]:
    space = inputs.test_new if check.get("on") == "test" else inputs.new
    if space is None:
        return ("pending", "sealed-test run not supplied")
    name = str(check.get("field", "value"))
    value = _field(space.get(key), name)
    if value is None:
        return _missing(check, f"{key}.{name}")
    op, limit = str(check["op"]), float(check["value"])
    ok = OPS[op](value, limit)
    detail = f"{key} {name} = {_fmt(value)}; required {op} {_fmt(limit)}"
    if not ok and check.get("or_not_below_baseline") and inputs.base is not None:
        baseline = _field(inputs.base.get(key), name)
        if baseline is not None and value >= baseline:
            return ("pass", detail + f"; not below the baseline ({_fmt(baseline)})")
    return ("pass" if ok else _status_for_failure(check, inputs), detail)


def _delta(check: Mapping[str, Any], key: str, inputs: GateInputs) -> tuple[str, str]:
    on_test = check.get("on") == "test"
    new_space, base_space = (
        (inputs.test_new, inputs.test_base) if on_test else (inputs.new, inputs.base)
    )
    if new_space is None or base_space is None:
        if on_test:
            return ("pending", "sealed-test runs not supplied")
        return _missing(check, "a baseline run")
    name = str(check.get("field", "value"))
    new, base = _field(new_space.get(key), name), _field(base_space.get(key), name)
    if new is None or base is None:
        return _missing(check, f"{key} on both sides")
    detail = f"{key}: baseline {_fmt(base)}, new {_fmt(new)}"
    if "max_ratio" in check:
        ok = new <= float(check["max_ratio"]) * base
        detail += f"; allowed ≤ {check['max_ratio']} × baseline"
    else:
        drop = float(check.get("max_drop", 0.0))
        higher = bool(check.get("higher_is_better", True))
        ok = new >= base - drop if higher else new <= base + drop
        detail += f"; allowed change {drop:g} in the {'downward' if higher else 'upward'} direction"
    return ("pass" if ok else _status_for_failure(check, inputs), detail)


def _stage_table(gates: Mapping[str, Any], stage: str | None) -> Mapping[str, Any] | None:
    table = gates.get("p1")
    if stage is None or not isinstance(table, dict):
        return None
    entry = table.get(stage)
    return entry if isinstance(entry, dict) else None


def _p1(
    check: Mapping[str, Any], gates: Mapping[str, Any], inputs: GateInputs
) -> list[CheckResult]:
    """P1: candidate ≥ active − tolerance on every headline metric of its
    stage, and better on at least one. A floor is a target, not a condition,
    except the floors marked `blocks = "reviewed"`."""
    cid, label = str(check["id"]), str(check.get("label", "P1"))
    entry = _stage_table(gates, inputs.stage)
    if entry is None:
        return [CheckResult(cid, label, "fail", f"no P1 table for stage {inputs.stage!r}")]
    if inputs.base is None:
        return [CheckResult(cid, label, "fail", "the active model's run (baseline) is required")]
    tolerance = float(entry.get("tolerance", 0.01))
    results: list[CheckResult] = []
    better = False
    worse: list[str] = []
    parts: list[str] = []
    for head in entry.get("headline", []):
        key, higher = str(head["metric"]), bool(head.get("higher_is_better", True))
        new, base = _field(inputs.new.get(key), "value"), _field(inputs.base.get(key), "value")
        if new is None or base is None:
            worse.append(f"{key} not available on both sides")
            continue
        parts.append(f"{key}: active {_fmt(base)}, candidate {_fmt(new)}")
        if (new < base - tolerance) if higher else (new > base + tolerance):
            worse.append(key)
        if (new > base) if higher else (new < base):
            better = True
    if worse:
        status, why = "fail", "worse or missing: " + ", ".join(worse)
    elif entry.get("require_improvement", True) and not better:
        status, why = "fail", "no headline metric is better than the active model's"
    else:
        status, why = "pass", "not worse on any headline metric"
    results.append(CheckResult(cid, f"{label} ({inputs.stage})", status, "; ".join([*parts, why])))
    for i, floor in enumerate(entry.get("floors", []), start=1):
        key, op, limit = str(floor["metric"]), str(floor["op"]), float(floor["value"])
        value = _field(inputs.new.get(key), "value")
        blocks = floor.get("blocks") == "reviewed" and inputs.mode == C.MODE_REVIEWED
        if value is None:
            status = "fail" if blocks else "info"
            detail = f"{key} is not available"
        else:
            ok = OPS[op](value, limit)
            status = "pass" if ok else "fail" if blocks else "info"
            detail = f"{key} = {_fmt(value)}; floor {op} {_fmt(limit)}"
            if not ok and not blocks:
                detail += " — stage below target (escalation trigger 1)"
        results.append(CheckResult(f"{cid}.floor{i}", f"Floor: {key}", status, detail))
    return results


def _p6(
    check: Mapping[str, Any], gates: Mapping[str, Any], inputs: GateInputs
) -> list[CheckResult]:
    """P6: on the sealed test split, a drop of more than `max_drop` in any
    headline metric of the candidate's stage blocks."""
    cid, label = str(check["id"]), str(check.get("label", "P6"))
    if inputs.test_new is None or inputs.test_base is None:
        return [CheckResult(cid, label, "pending", "sealed-test runs not supplied")]
    entry = _stage_table(gates, inputs.stage)
    if entry is None:
        return [CheckResult(cid, label, "fail", f"no P1 table for stage {inputs.stage!r}")]
    max_drop = float(check.get("max_drop", 0.02))
    dropped: list[str] = []
    for head in entry.get("headline", []):
        key, higher = str(head["metric"]), bool(head.get("higher_is_better", True))
        new = _field(inputs.test_new.get(key), "value")
        base = _field(inputs.test_base.get(key), "value")
        if new is None or base is None:
            continue
        if (new < base - max_drop) if higher else (new > base + max_drop):
            dropped.append(key)
    # Per-metric values stay sealed: P6 reports pass or fail only.
    if dropped:
        return [
            CheckResult(
                cid,
                label,
                "fail",
                f"{len(dropped)} headline metric(s) dropped by more than {max_drop:g}",
            )
        ]
    return [
        CheckResult(cid, label, "pass", f"no headline metric dropped by more than {max_drop:g}")
    ]


def evaluate_gate(name: str, gates: Mapping[str, Any], inputs: GateInputs) -> GateResult:
    """Evaluates one gate of `gates.toml`."""
    name = GATE_ALIASES.get(name.lower(), name.lower())
    table = gates["gate"].get(name)
    if not isinstance(table, dict):
        raise DataError(f"unknown gate {name!r}; known: {sorted(gates['gate'])}")
    result = GateResult(
        gate=name, title=str(table.get("title", name)), mode=inputs.mode, outcome="pass"
    )
    p6_checks: list[Mapping[str, Any]] = []
    for check in table.get("check", []):
        kind = str(check.get("kind", "threshold"))
        cid, label = str(check["id"]), str(check.get("label", check.get("metric", "")))
        if kind == "p6" or check.get("on") == "test":
            p6_checks.append(check)
            continue
        if kind == "p1":
            result.checks.extend(_p1(check, gates, inputs))
            continue
        if kind == "headlines":
            # Every chain stage's headline metrics against the baseline run,
            # each in its own direction (Gate B).
            table_p1 = gates.get("p1") if isinstance(gates.get("p1"), dict) else {}
            for stage in C.CHAIN_STAGES:
                for head in (table_p1.get(stage) or {}).get("headline", []):
                    one = {
                        **check,
                        "kind": "delta",
                        "metric": head["metric"],
                        "higher_is_better": head.get("higher_is_better", True),
                    }
                    status, detail = _delta(one, str(head["metric"]), inputs)
                    result.checks.append(
                        CheckResult(f"{cid}[{head['metric']}]", label, status, detail)
                    )
            continue
        run_one = _delta if kind == "delta" else _threshold
        if "prefix" in check:
            prefix = str(check["prefix"])
            keys = sorted(k for k in inputs.new if k.startswith(prefix))
            if not keys:
                status, detail = _missing(check, f"any metric {prefix}*")
                result.checks.append(CheckResult(cid, label, status, detail))
            for key in keys:
                status, detail = run_one(check, key, inputs)
                result.checks.append(
                    CheckResult(f"{cid}[{key[len(prefix) :]}]", label, status, detail)
                )
        else:
            status, detail = run_one(check, str(check["metric"]), inputs)
            result.checks.append(CheckResult(cid, label, status, detail))

    def blocking(c: CheckResult) -> bool:
        return c.status == "fail" or (inputs.strict and c.status == "skip")

    # The sealed test is looked at only when everything before it passed.
    if p6_checks:
        if any(blocking(c) for c in result.checks):
            for check in p6_checks:
                result.checks.append(
                    CheckResult(
                        str(check["id"]),
                        str(check.get("label", "P6")),
                        "skip",
                        "not run: an earlier check failed",
                    )
                )
        else:
            for check in p6_checks:
                if str(check.get("kind")) == "p6":
                    result.checks.extend(_p6(check, gates, inputs))
                else:
                    run_one = _delta if check.get("kind") == "delta" else _threshold
                    status, detail = run_one(check, str(check["metric"]), inputs)
                    result.checks.append(
                        CheckResult(str(check["id"]), str(check.get("label", "")), status, detail)
                    )

    if inputs.require_reviewed and inputs.mode != C.MODE_REVIEWED:
        result.checks.append(
            CheckResult(
                "MODE",
                "Gate mode",
                "fail",
                "this gate must pass in reviewed mode; the reference set is below its minimum size",
            )
        )
    statuses = [c.status for c in result.checks]
    if (
        any(c.status == "fail" for c in result.checks)
        or (inputs.strict and "skip" in statuses and not p6_checks)
        or inputs.strict
        and any(c.status == "skip" and "earlier check" not in c.detail for c in result.checks)
    ):
        result.outcome = "fail"
    elif "pending" in statuses:
        result.outcome = "p6_pending"
    elif "approval" in statuses or (
        table.get("approval_in_provisional") and inputs.mode == C.MODE_PROVISIONAL
    ):
        result.outcome = "needs_approval"
    if inputs.mode == C.MODE_PROVISIONAL:
        result.notes.append(f"gate mode is provisional — {C.PROVISIONAL_BANNER}")
        if table.get("approval_in_provisional"):
            result.notes.append("every promotion in provisional mode needs the owner's approval")
    if "skip" in statuses:
        result.notes.append(
            "some checks were skipped because their input was not supplied; "
            "run with --strict to make that a failure"
        )
    if "waived" in statuses:
        result.notes.append("waived checks need a dated entry in eval/reports/escalations.md")
    return result
