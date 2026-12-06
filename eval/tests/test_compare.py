"""Baseline regression comparison on the example run."""

from __future__ import annotations

from pathlib import Path

from blacklist_eval import constants as C
from blacklist_eval.compare import (
    baseline_file_content,
    baseline_from_file,
    compare,
)
from blacklist_eval.jsonio import write_json
from blacklist_eval.metrics.base import MetricsDoc
from blacklist_eval.rundir import load_run

from .conftest import B3, B4, B6, EXAMPLE_RUN, edit_rows

REVIEWED = {B3: 3, B4: 0, B6: 0}
DOC = MetricsDoc(header={"mode": C.MODE_PROVISIONAL, "seed": 7})


def committed_baseline(tmp_path: Path):  # type: ignore[no-untyped-def]
    path = tmp_path / "ci.json"
    write_json(path, baseline_file_content(load_run(EXAMPLE_RUN)))
    return baseline_from_file(path)


def values(comparison) -> dict[str, float | None]:  # type: ignore[no-untyped-def]
    return {m.key: m.value for m in comparison.metrics}


def test_identical_run_has_no_changes(tmp_path: Path) -> None:
    result = compare(load_run(EXAMPLE_RUN), DOC, committed_baseline(tmp_path), REVIEWED)
    assert values(result) == {
        "compare.tier_changes": 0.0,
        "compare.tier_changes_134": 0.0,
        "compare.claim_changes": 0.0,
        "compare.new_reviewed_disagreements": 0.0,
    }
    assert result.stamp_diff == []
    assert result.mcnemar["tier"].p_value == 1.0


def test_tier_change_into_an_approval_tier(tmp_path: Path, run_dir: Path) -> None:
    base = committed_baseline(tmp_path)
    # a reviewed T0 band the baseline had right is now shown as T1
    edit_rows(run_dir / "per_band.jsonl", "ref_id", B4, predicted_tier=1)
    result = compare(load_run(run_dir), DOC, base, REVIEWED)
    found = values(result)
    assert found["compare.tier_changes"] == 1.0
    assert found["compare.tier_changes_134"] == 1.0
    assert found["compare.new_reviewed_disagreements"] == 1.0
    assert result.newly_wrong == [B4]
    assert [(c["ref_id"], c["baseline_tier"], c["new_tier"]) for c in result.tier_changes] == [
        (B4, 0, 1)
    ]


def test_tier_change_outside_the_approval_tiers(tmp_path: Path, run_dir: Path) -> None:
    base = committed_baseline(tmp_path)
    edit_rows(run_dir / "per_band.jsonl", "ref_id", B6, predicted_tier=0)  # T2 → T0
    found = values(compare(load_run(run_dir), DOC, base, REVIEWED))
    assert found["compare.tier_changes"] == 1.0
    assert found["compare.tier_changes_134"] == 0.0
    assert found["compare.new_reviewed_disagreements"] == 0.0


def test_claim_changes(tmp_path: Path, run_dir: Path) -> None:
    base = committed_baseline(tmp_path)
    edit_rows(run_dir / "per_claim.jsonl", "dedup_key", "k1", verdict="unclear", usable=False)
    result = compare(load_run(run_dir), DOC, base, REVIEWED)
    assert values(result)["compare.claim_changes"] == 1.0
    assert result.claim_changes[0]["kind"] == "changed"

    (run_dir / "per_claim.jsonl").write_text("", encoding="utf-8")
    result = compare(load_run(run_dir), DOC, base, REVIEWED)
    assert result.claim_changes[0]["kind"] == "removed"


def test_sealed_bands_are_counted_but_not_listed(tmp_path: Path, run_dir: Path) -> None:
    base = committed_baseline(tmp_path)
    edit_rows(run_dir / "per_band.jsonl", "ref_id", B4, predicted_tier=1)
    result = compare(load_run(run_dir), DOC, base, REVIEWED, sealed={B4})
    assert values(result)["compare.tier_changes"] == 1.0
    assert result.tier_changes == []
    assert result.newly_wrong == []


def test_stamp_difference_is_a_warning(tmp_path: Path, run_dir: Path) -> None:
    base = committed_baseline(tmp_path)
    run = load_run(run_dir)
    base.stamps["corpus_id"] = "another-corpus"
    result = compare(run, DOC, base, REVIEWED)
    assert [s[0] for s in result.stamp_diff] == ["corpus_id"]
    assert result.warnings
