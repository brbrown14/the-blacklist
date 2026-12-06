"""Metrics on examples small enough to check by hand."""

from __future__ import annotations

import math

import pytest

from blacklist_eval import constants as C
from blacklist_eval.metrics import calibration, claims, retrieval, spans, stages, tiers
from blacklist_eval.metrics.base import Metric, MetricContext, MetricsDoc
from blacklist_eval.metrics.compute import compute_metrics
from blacklist_eval.metrics.tiers import BandOutcome
from blacklist_eval.reference import load_reference
from blacklist_eval.rundir import load_run

from .conftest import B3, EXAMPLE_REF, EXAMPLE_RUN

CTX = MetricContext(mode=C.MODE_PROVISIONAL, seed=7, draws=50)


def outcome(
    i: int,
    g: int,
    p: int | None,
    *,
    hard_negative: str | None = None,
    origin: str = "review",
    split: str = "val",
) -> BandOutcome:
    return BandOutcome(
        ref_id=f"b-{i}",
        name=f"Fictional Band {i}",
        split=split,
        group=f"g{i}",
        g=g,
        p=p,
        model_tier=p,
        origin=origin,
        hard_negative=hard_negative,
        score=None,
        confidence=None,
        errored=p is None,
        linked=False,
        as_of=None,
    )


def by_key(metrics: list[Metric]) -> dict[str, Metric]:
    return {m.key: m for m in metrics}


# ----------------------------------------------------------------- tiers


def test_tier_metrics() -> None:
    outcomes = [
        outcome(1, 4, 4),
        outcome(2, 4, 3),  # serious, but the wrong serious tier
        outcome(3, 3, 0, origin="override"),  # under-call
        outcome(4, 0, 0),
        outcome(5, 0, 3, hard_negative="hn_pagan"),  # T3 false positive on a hard negative
        outcome(6, 2, 2),
        outcome(7, 0, None),  # errored band: no prediction
    ]
    m = by_key(tiers.tier_metrics(outcomes, CTX))
    assert (m["tier.precision.t4"].x, m["tier.precision.t4"].n) == (1, 1)
    assert (m["tier.recall.t4"].x, m["tier.recall.t4"].n) == (1, 2)
    assert (m["tier.precision.t3"].x, m["tier.precision.t3"].n) == (0, 2)
    # 4 reviewed non-serious bands, one predicted T3
    assert (m["tier.fp_serious"].value, m["tier.fp_serious"].n) == (1.0, 4)
    assert m["tier.serious_recall"].value == pytest.approx(2 / 3)
    assert m["tier.under_call"].value == pytest.approx(1 / 3)
    assert (m["tier.serious_recall_miss_origins"].x, m["tier.serious_recall_miss_origins"].n) == (
        0,
        1,
    )
    assert m["tier.accuracy"].value == pytest.approx(3 / 7)
    assert (m["tier.hn_fp.hn_pagan"].value, m["tier.hn_fp.hn_pagan"].n) == (1.0, 1)
    assert m["tier.hn_fp_total"].value == 1.0
    assert m["tier.recall.t4"].thin  # fewer than 30 reviewed items


def test_zero_false_positives_carry_an_upper_bound() -> None:
    outcomes = [outcome(i, 0, 0) for i in range(100)]
    fp = by_key(tiers.tier_metrics(outcomes, CTX))["tier.fp_serious"]
    assert fp.value == 0.0
    assert fp.ci_high == pytest.approx(0.02951, abs=1e-5)  # never "0%" alone (E-04)


def test_confusion_matrix() -> None:
    matrix = tiers.confusion_matrix([outcome(1, 4, 4), outcome(2, 0, 3), outcome(3, 2, None)])
    assert matrix[4][4] == 1
    assert matrix[0][3] == 1
    assert matrix[2][5] == 1  # sixth column: no prediction
    assert sum(map(sum, matrix)) == 3


def test_scopes() -> None:
    found = tiers.scopes([outcome(1, 0, 0, split="train"), outcome(2, 0, 0, split="val")])
    assert set(found) == {"", "@train", "@val", "@train_val"}


def test_join_with_the_example_run() -> None:
    ref, run = load_reference(EXAMPLE_REF), load_run(EXAMPLE_RUN)
    warnings: list[str] = []
    outcomes = tiers.join_bands(ref, run, warnings)
    assert [(o.g, o.p) for o in outcomes] == [(3, 3), (0, 0), (0, 2)]
    assert warnings == []


# ----------------------------------------------------------------- spans


def test_span_overlap() -> None:
    assert spans.overlap_bytes((0, 10), (5, 20)) == 5
    assert spans.overlap_bytes((0, 5), (5, 9)) == 0
    assert spans.covers((0, 5), (0, 10))  # exactly half of the reference
    assert not spans.covers((0, 4), (0, 10))


def test_span_counts_exact_and_overlap() -> None:
    pred = [(0, 10), (20, 30), (50, 60)]
    ref = [(0, 10), (22, 30), (80, 90)]
    exact = spans.chunk_counts(pred, ref, exact=True)
    assert (exact.matched_pred, exact.n_pred, exact.matched_ref, exact.n_ref) == (1, 3, 1, 3)
    assert exact.f1 == pytest.approx(1 / 3)
    loose = spans.chunk_counts(pred, ref, exact=False)
    assert (loose.matched_pred, loose.n_pred, loose.matched_ref, loose.n_ref) == (2, 3, 2, 3)
    assert spans.prf(loose) == pytest.approx((2 / 3, 2 / 3, 2 / 3))


def test_ignored_spans_are_neither_right_nor_wrong() -> None:
    counts = spans.chunk_counts([(0, 10), (50, 60)], [(0, 10)], exact=False, ignore=[(55, 70)])
    assert (counts.matched_pred, counts.n_pred) == (1, 1)
    assert counts.precision == 1.0


def test_per_chunk_counts_skip_chunks_without_reference() -> None:
    counts = spans.per_chunk_counts(
        {"a": [(0, 5)], "b": [(0, 5)]}, {"a": [(0, 5)], "c": [(1, 2)]}, exact=True
    )
    assert set(counts) == {"a", "c"}
    summed = spans.total(counts)
    assert (summed.matched_ref, summed.n_ref, summed.n_pred) == (1, 2, 1)


# ---------------------------------------------------------------- stages


def test_macro_f1() -> None:
    y_true = ["lyrics", "lyrics", "imagery", "none"]
    y_pred = ["lyrics", "imagery", "imagery", "none"]
    # lyrics: P 1, R 1/2, F1 2/3; imagery: P 1/2, R 1, F1 2/3; none: F1 1
    assert stages.macro_f1(y_true, y_pred) == pytest.approx((2 / 3 + 2 / 3 + 1) / 3)
    scores = {s.label: s for s in stages.per_class_scores(y_true, y_pred)}
    assert scores["lyrics"].recall == pytest.approx(0.5)
    assert scores["imagery"].precision == pytest.approx(0.5)
    assert math.isnan(stages.macro_f1([], []))


def test_s4_cannot_tell() -> None:
    assert stages.s4_correct("yes", "yes")
    assert not stages.s4_correct("yes", "cannot_tell")
    assert stages.s4_correct("no", "cannot_tell")
    assert stages.s4_correct("no", "no")
    assert not stages.s4_correct("no", "yes")


def test_s1_recall_counts_errored_bands_as_misses() -> None:
    m = by_key(
        stages.s1_metrics(
            [0.9, 0.5, 0.05, None], n_failed=1, all_probs=[0.9, 0.5, 0.05, 0.01], theta=0.1, ctx=CTX
        )
    )
    # 3 scored positives, 2 at or above θ₁, plus 1 positive of an errored band
    assert (m["stage.s1.recall"].x, m["stage.s1.recall"].n) == (2, 4)
    assert m["stage.s1.pass_rate"].value == pytest.approx(0.5)


# ----------------------------------------------------------- calibration


def test_ece_and_brier() -> None:
    scores = [0.1, 0.2, 0.8, 0.9]
    outcomes = [False, False, True, True]
    # two equal-mass bins: |0.15 − 0| and |0.85 − 1|, each with weight 1/2
    assert calibration.expected_calibration_error(scores, outcomes, bins=2) == pytest.approx(0.15)
    # (0.01 + 0.04 + 0.04 + 0.01) / 4
    assert calibration.brier_score(scores, outcomes) == pytest.approx(0.025)
    assert math.isnan(calibration.expected_calibration_error([], []))


def test_perfect_calibration() -> None:
    assert calibration.expected_calibration_error([0.0, 1.0], [False, True], bins=2) == 0.0
    assert calibration.brier_score([0.0, 1.0], [False, True]) == 0.0


def test_confidence_usefulness() -> None:
    confidences = [0.1, 0.2, 0.3, 0.7, 0.8, 0.9]
    correct = [False, True, True, True, True, True]
    # top third 2/2 correct, bottom third 1/2
    assert calibration.confidence_usefulness(confidences, correct) == pytest.approx(0.5)
    assert math.isnan(calibration.confidence_usefulness([0.5, 0.6], [True, True]))


# ------------------------------------------------------------- retrieval


def test_mean_reciprocal_rank() -> None:
    assert retrieval.mean_reciprocal_rank([1, 2, None, 4]) == pytest.approx((1 + 0.5 + 0.25) / 4)
    assert math.isnan(retrieval.mean_reciprocal_rank([]))


# ---------------------------------------------------------------- claims


def test_claim_recall_on_the_example() -> None:
    ref, run = load_reference(EXAMPLE_REF), load_run(EXAMPLE_RUN)
    items = ref.live_claims()
    metrics, missed = claims.claim_recall(items, ref.live_bands(), run.claims_by_band(), set(), CTX)
    m = by_key(metrics)
    # two approved items; only the validation band's claim was extracted in this run
    assert (m["claim.recall"].x, m["claim.recall"].n) == (1, 2)
    assert [row["ref_claim_id"] for row in missed] == ["rc-0001"]
    assert (m["claim.recall_t4_basis"].x, m["claim.recall_t4_basis"].n) == (0, 1)
    assert (m["claim.trap_usable_rate"].x, m["claim.trap_usable_rate"].n) == (0, 1)

    # an errored band's claims are misses
    metrics, missed = claims.claim_recall(items, ref.live_bands(), run.claims_by_band(), {B3}, CTX)
    assert by_key(metrics)["claim.recall"].x == 0
    assert len(missed) == 2


# ------------------------------------------------------------ end to end


def test_compute_metrics_on_the_example() -> None:
    ref, run = load_reference(EXAMPLE_REF), load_run(EXAMPLE_RUN)
    doc = compute_metrics(run, ref, draws=50)
    assert doc.mode == C.MODE_PROVISIONAL
    assert doc.header["mode_banner"] == C.PROVISIONAL_BANNER
    assert doc.value("tier.accuracy") == pytest.approx(2 / 3)
    assert doc.value("tier.accuracy@val") == pytest.approx(2 / 3)
    assert doc.value("tier.fp_serious") == 0.0
    assert doc.value("run.error_rate") == 0.0
    assert doc.value("invariant.citation_validity") == 1.0
    again = MetricsDoc.from_json(doc.to_json())
    assert again.value("tier.accuracy") == doc.value("tier.accuracy")
    # same inputs and seed: identical output (determinism)
    assert compute_metrics(run, ref, draws=50).to_json() == doc.to_json()
