"""Gate evaluation and exit codes, on a small gate table written here."""

from __future__ import annotations

from typing import Any

import pytest

from blacklist_eval import constants as C
from blacklist_eval.gates import GateInputs, evaluate_gate, external_metric, load_gates
from blacklist_eval.jsonio import DataError
from blacklist_eval.metrics.base import Metric

GATES: dict[str, Any] = {
    "gate": {
        "demo": {
            "title": "Demo",
            "check": [
                {"id": "D1", "metric": "m.a", "op": ">=", "value": 0.9},
                {"id": "D2", "kind": "delta", "metric": "m.b", "max_drop": 0.01,
                 "missing": "skip"},
            ],
        },
        "soft": {
            "check": [
                {"id": "S1", "metric": "m.a", "op": ">=", "value": 0.9, "on_fail": "approval"},
                {"id": "S2", "metric": "m.c", "op": "==", "value": 0, "waivable": True},
                {"id": "S3", "metric": "m.d", "op": ">=", "value": 0.5, "mode": "reviewed"},
            ],
        },
        "cost": {
            "check": [{"id": "C1", "kind": "delta", "metric": "m.t", "max_ratio": 1.2}],
        },
        "promo": {
            "check": [
                {"id": "P1", "kind": "p1"},
                {"id": "P6", "kind": "p6", "max_drop": 0.03},
            ],
        },
    },
    "p1": {"s3": {"tolerance": 0.01, "headline": [{"metric": "stage.s3.macro_f1"}]}},
}


def metrics(**values: float) -> dict[str, Metric]:
    return {key.replace("_", "."): external_metric(key.replace("_", "."), key, value,
                                                   C.MODE_REVIEWED)
            for key, value in values.items()}


def statuses(result: Any) -> dict[str, str]:
    return {c.id: c.status for c in result.checks}


def test_pass_with_a_skipped_check() -> None:
    result = evaluate_gate("demo", GATES, GateInputs(C.MODE_REVIEWED, metrics(m_a=0.95)))
    assert statuses(result) == {"D1": "pass", "D2": "skip"}
    assert (result.outcome, result.exit_code) == ("pass", 0)


def test_strict_turns_a_skip_into_a_failure() -> None:
    result = evaluate_gate("demo", GATES,
                           GateInputs(C.MODE_REVIEWED, metrics(m_a=0.95), strict=True))
    assert (result.outcome, result.exit_code) == ("fail", 1)


def test_threshold_failure_exits_non_zero() -> None:
    result = evaluate_gate("demo", GATES, GateInputs(C.MODE_REVIEWED, metrics(m_a=0.5)))
    assert statuses(result)["D1"] == "fail"
    assert result.exit_code == 1


def test_missing_metric_fails_by_default() -> None:
    result = evaluate_gate("demo", GATES, GateInputs(C.MODE_REVIEWED, {}))
    assert statuses(result)["D1"] == "fail"


def test_delta_against_a_baseline() -> None:
    base = metrics(m_a=0.95, m_b=0.80)
    inside = evaluate_gate("demo", GATES,
                           GateInputs(C.MODE_REVIEWED, metrics(m_a=0.95, m_b=0.795), base=base))
    assert statuses(inside)["D2"] == "pass"
    outside = evaluate_gate("demo", GATES,
                            GateInputs(C.MODE_REVIEWED, metrics(m_a=0.95, m_b=0.78), base=base))
    assert statuses(outside)["D2"] == "fail"
    assert outside.exit_code == 1


def test_ratio_delta() -> None:
    base = metrics(m_t=10.0)
    ok = evaluate_gate("cost", GATES, GateInputs(C.MODE_REVIEWED, metrics(m_t=11.9), base=base))
    slow = evaluate_gate("cost", GATES, GateInputs(C.MODE_REVIEWED, metrics(m_t=12.5), base=base))
    assert (ok.exit_code, slow.exit_code) == (0, 1)


def test_approval_waiver_and_mode_restricted_checks() -> None:
    new = metrics(m_a=0.5, m_c=2, m_d=0.1)
    result = evaluate_gate("soft", GATES, GateInputs(C.MODE_PROVISIONAL, new,
                                                     waived=frozenset({"S2"})))
    # S3 blocks only in reviewed mode; in provisional mode it is reported
    assert statuses(result) == {"S1": "approval", "S2": "waived", "S3": "info"}
    assert (result.outcome, result.exit_code) == ("needs_approval", 0)

    blocked = evaluate_gate("soft", GATES, GateInputs(C.MODE_REVIEWED, new))
    assert statuses(blocked) == {"S1": "approval", "S2": "fail", "S3": "fail"}
    assert blocked.exit_code == 1


def test_require_reviewed_mode() -> None:
    result = evaluate_gate("demo", GATES, GateInputs(C.MODE_PROVISIONAL, metrics(m_a=0.95),
                                                     require_reviewed=True))
    assert statuses(result)["MODE"] == "fail"
    assert result.exit_code == 1


def s3(value: float) -> dict[str, Metric]:
    return {"stage.s3.macro_f1": external_metric("stage.s3.macro_f1", "S3", value,
                                                 C.MODE_REVIEWED)}


def test_p1_and_pending_sealed_test() -> None:
    better = evaluate_gate("promo", GATES,
                           GateInputs(C.MODE_REVIEWED, s3(0.82), base=s3(0.80), stage="s3"))
    assert statuses(better) == {"P1": "pass", "P6": "pending"}
    assert (better.outcome, better.exit_code) == ("p6_pending", 3)


def test_p1_needs_an_improvement() -> None:
    equal = evaluate_gate("promo", GATES,
                          GateInputs(C.MODE_REVIEWED, s3(0.80), base=s3(0.80), stage="s3"))
    assert statuses(equal)["P1"] == "fail"
    # the sealed test is not looked at after an earlier failure
    assert statuses(equal)["P6"] == "skip"
    assert equal.exit_code == 1
    worse = evaluate_gate("promo", GATES,
                          GateInputs(C.MODE_REVIEWED, s3(0.78), base=s3(0.80), stage="s3"))
    assert statuses(worse)["P1"] == "fail"


def test_p6_on_the_sealed_test() -> None:
    def run(test_value: float) -> Any:
        return evaluate_gate("promo", GATES, GateInputs(
            C.MODE_REVIEWED, s3(0.82), base=s3(0.80), test_new=s3(test_value),
            test_base=s3(0.80), stage="s3"))

    assert run(0.79).exit_code == 0     # a drop of 0.01 is within 0.03
    assert run(0.70).exit_code == 1


def test_unknown_gate() -> None:
    with pytest.raises(DataError):
        evaluate_gate("nope", GATES, GateInputs(C.MODE_REVIEWED, {}))


def test_shipped_gate_table_loads_and_aliases_resolve() -> None:
    gates = load_gates()
    assert {"ci", "box", "rules", "teacher", "promotion", "release"} <= set(gates["gate"])
    result = evaluate_gate("A", gates, GateInputs(C.MODE_PROVISIONAL, {}))
    assert result.gate == "ci"
    assert result.exit_code == 1  # nothing was measured
