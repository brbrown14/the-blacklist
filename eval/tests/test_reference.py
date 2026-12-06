"""Loader and validation of a reference snapshot, on the synthetic example."""

from __future__ import annotations

from pathlib import Path

import pytest

from blacklist_eval import constants as C
from blacklist_eval.reference import (
    ReferenceError_,
    assign_new_group,
    check_frozen,
    load_reference,
    seeded_split,
    trim_span,
)

from .conftest import B1, B2, B3, B4, B5, B6, EXAMPLE_REF, edit_json, edit_rows


def codes(ref, level: str) -> set[str]:  # type: ignore[no-untyped-def]
    return {i.code for i in ref.issues if i.level == level}


def test_example_snapshot_is_valid() -> None:
    ref = load_reference(EXAMPLE_REF)
    assert ref.errors == []
    assert ref.snapshot == "r2027-01-03"
    assert set(ref.live_bands()) == {B1, B2, B3, B4, B5, B6}
    assert len(ref.live_claims()) == 3
    assert len(ref.pairs) == 2
    # the example manifest carries no file hashes: reported, not blocking
    assert "manifest.sha256" in codes(ref, "warning")


def test_splits_and_gate_mode() -> None:
    ref = load_reference(EXAMPLE_REF)
    assert set(ref.bands_for_run_split("val")) == {B3, B4, B6}
    assert set(ref.bands_for_run_split("ci")) == {B3, B4, B6}
    assert set(ref.bands_for_run_split("train,test")) == {B1, B2, B5}
    assert len(ref.bands_for_run_split("all")) == 6
    with pytest.raises(ValueError):
        ref.bands_for_run_split("holdout")
    # one T2 band in test: far below 30 serious + 100 other
    assert ref.test_counts() == (0, 1)
    assert ref.gate_mode() == C.MODE_PROVISIONAL
    assert ref.gate_mode(min_serious=0, min_other=1) == C.MODE_REVIEWED
    assert ref.namesake_groups() == {"grp001"}


def test_quote_must_match_its_byte_offsets(snapshot: Path) -> None:
    edit_rows(snapshot / "claims.jsonl", "ref_claim_id", "rc-0001", quote_end=40)
    with pytest.raises(ReferenceError_) as caught:
        load_reference(snapshot)
    assert "claim.quote_length" in {i.code for i in caught.value.issues}


def test_quote_length_is_counted_in_bytes(snapshot: Path) -> None:
    # "Zwölf Zeichen" is 13 characters and 14 bytes in UTF-8
    edit_rows(
        snapshot / "claims.jsonl",
        "ref_claim_id",
        "rc-0003",
        quote="Zwölf Zeichen",
        quote_start=0,
        quote_end=14,
    )
    assert load_reference(snapshot).errors == []


def test_band_split_must_match_its_group(snapshot: Path) -> None:
    edit_rows(snapshot / "bands.jsonl", "ref_id", B2, split="test")
    ref = load_reference(snapshot, strict=False)
    assert "band.split_mismatch" in codes(ref, "error")


def test_band_in_two_groups(snapshot: Path) -> None:
    def change(data: dict) -> None:  # type: ignore[type-arg]
        data["groups"]["grp003"]["members"].append(B3)

    edit_json(snapshot / "splits.json", change)
    ref = load_reference(snapshot, strict=False)
    assert "splits.multi_group" in codes(ref, "error")


def test_ci_subset_comes_from_validation(snapshot: Path) -> None:
    edit_json(snapshot / "splits.json", lambda data: data["ci"].append(B5))
    ref = load_reference(snapshot, strict=False)
    assert "splits.ci_split" in codes(ref, "error")


def test_hard_negative_cannot_be_serious(snapshot: Path) -> None:
    edit_rows(snapshot / "bands.jsonl", "ref_id", B2, tier=4)
    ref = load_reference(snapshot, strict=False)
    assert "band.hard_negative_serious" in codes(ref, "error")


def test_band_needs_an_external_id(snapshot: Path) -> None:
    edit_rows(snapshot / "bands.jsonl", "ref_id", B4, ids={})
    ref = load_reference(snapshot, strict=False)
    assert "band.ids" in codes(ref, "error")


def test_claim_of_unknown_band(snapshot: Path) -> None:
    edit_rows(snapshot / "claims.jsonl", "ref_claim_id", "rc-0003", ref_id="b-mb-unknown")
    ref = load_reference(snapshot, strict=False)
    assert "claim.band_unknown" in codes(ref, "error")


def test_missing_file(snapshot: Path) -> None:
    (snapshot / "splits.json").unlink()
    ref = load_reference(snapshot, strict=False)
    assert "file.missing" in codes(ref, "error")


def test_manifest_hash_mismatch(snapshot: Path) -> None:
    edit_json(
        snapshot / "manifest.json", lambda data: data.update(sha256={"bands.jsonl": "0" * 64})
    )
    ref = load_reference(snapshot, strict=False)
    assert "manifest.sha256" in codes(ref, "error")


def test_shared_document_is_a_leakage_warning(snapshot: Path) -> None:
    # the document of a train band is now also evidence about a validation band
    edit_rows(snapshot / "claims.jsonl", "ref_claim_id", "rc-0002", ref_id=B4)
    ref = load_reference(snapshot)  # warnings never raise
    assert "leakage.shared_documents" in codes(ref, "warning")


def test_cross_split_link_is_a_leakage_warning(snapshot: Path) -> None:
    edit_json(
        snapshot / "splits.json",
        lambda data: data["cross_split_links"].append({"a": B1, "b": B5, "kind": "member"}),
    )
    ref = load_reference(snapshot)
    assert "leakage.cross_split_links" in codes(ref, "warning")
    assert ref.linked_ref_ids() == {B1, B5}


def test_groups_never_move(snapshot: Path) -> None:
    previous = load_reference(EXAMPLE_REF)

    def change(data: dict) -> None:  # type: ignore[type-arg]
        data["groups"]["grp003"]["split"] = "test"
        data["groups"]["grp002"]["members"] = []
        data["groups"]["grp004"]["members"].append(B3)
        data["ci"] = [B6]

    edit_json(snapshot / "splits.json", change)
    current = load_reference(snapshot, strict=False)
    found = {i.code for i in check_frozen(previous, current)}
    assert {"frozen.split_changed", "frozen.member_moved", "frozen.ci_changed"} <= found
    assert check_frozen(previous, previous) == []


def test_ci_subset_may_change_with_a_version_bump(snapshot: Path) -> None:
    previous = load_reference(EXAMPLE_REF)
    edit_json(snapshot / "splits.json", lambda data: data.update(ci=[B3, B4], ci_version=2))
    assert check_frozen(previous, load_reference(snapshot)) == []


def test_seeded_split_is_deterministic() -> None:
    first = [seeded_split(f"b-mb-{i}", 20261124) for i in range(200)]
    second = [seeded_split(f"b-mb-{i}", 20261124) for i in range(200)]
    assert first == second
    assert set(first) == set(C.SPLITS)
    # roughly 60/20/20
    assert 90 <= first.count("train") <= 150


def test_new_group_rules() -> None:
    # a group larger than 25 goes to train whatever the hash says
    assert (
        assign_new_group("b-mb-x", 1, contains_serious=False, serious_counts={}, size=26) == "train"
    )
    # test holds 0 of 9 serious bands (target 20%): the next serious group goes there
    assert (
        assign_new_group(
            "b-mb-x", 1, contains_serious=True, serious_counts={"train": 6, "val": 3, "test": 0}
        )
        == "test"
    )
    # without a serious band the hash decides
    assert assign_new_group(
        "b-mb-x", 1, contains_serious=False, serious_counts={"train": 6, "val": 3, "test": 0}
    ) == seeded_split("b-mb-x", 1)


def test_trim_span() -> None:
    assert trim_span(10, 20, "  abcdef  ") == (12, 18)
    assert trim_span(10, 20, None) == (10, 20)
    assert trim_span(0, 3, "   ") == (0, 3)
