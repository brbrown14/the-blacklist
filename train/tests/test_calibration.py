import json
import math

import numpy as np
import pytest

from blacklist_train import labels as L
from blacklist_train.calibration import (
    build_calibration,
    fit_temperature,
    grid_argmax,
    nll,
    scorer_calibration,
    softmax,
    threshold_for_precision,
    threshold_for_recall,
)
from blacklist_train.metrics import ece, group_folds, macro_f1, span_f1


def test_softmax_with_temperature():
    p = softmax(np.array([[0.0, math.log(3.0)]]))
    assert p[0] == pytest.approx([0.25, 0.75])
    # T = 2 halves the logit gap: odds sqrt(3) : 1.
    p2 = softmax(np.array([[0.0, math.log(3.0)]]), 2.0)
    assert p2[0, 1] / p2[0, 0] == pytest.approx(math.sqrt(3.0))
    assert softmax(np.array([[1000.0, 0.0]]))[0] == pytest.approx([1.0, 0.0])


def test_nll_hand_computed():
    logits = np.array([[0.0, math.log(3.0)], [0.0, math.log(3.0)]])
    assert nll(logits, np.array([1, 0])) == pytest.approx(-(math.log(0.75) + math.log(0.25)) / 2)
    # A weight of 3 on the first row.
    weighted = nll(logits, np.array([1, 0]), weights=np.array([3.0, 1.0]))
    assert weighted == pytest.approx(-(3 * math.log(0.75) + math.log(0.25)) / 4)


def test_fit_temperature_recovers_a_known_scale():
    rng = np.random.default_rng(7)
    true_logits = rng.normal(size=(6000, 3)) * 2.0
    p = softmax(true_logits)
    y = np.array([rng.choice(3, p=row) for row in p])
    # Logits twice as sharp as the truth: the fitted temperature must be about 2.
    assert fit_temperature(true_logits * 2.0, y) == pytest.approx(2.0, abs=0.2)
    assert fit_temperature(true_logits, y) == pytest.approx(1.0, abs=0.1)


def test_fit_temperature_improves_nll_and_handles_thin_data():
    rng = np.random.default_rng(1)
    logits = rng.normal(size=(500, 4)) * 5.0
    y = rng.integers(0, 4, size=500)  # labels unrelated to the logits: over-confident
    t = fit_temperature(logits, y)
    assert t > 1.0
    assert nll(logits, y, t) < nll(logits, y, 1.0)
    assert fit_temperature(logits[:5], y[:5]) == 1.0
    assert fit_temperature(np.zeros((0, 3)), np.zeros(0, dtype=int)) == 1.0


def test_threshold_for_recall():
    scores = [i / 100 for i in range(100)]  # 0.00 … 0.99, all positive
    theta = threshold_for_recall(scores, [True] * 100, 0.98)
    assert theta == pytest.approx(0.02, abs=2e-6)
    assert sum(s >= theta for s in scores) == 98
    # Negatives do not move it; fewer than 50 positives means no positive may be missed.
    assert threshold_for_recall([0.9, 0.2, 0.4, 0.99], [True, False, True, False], 0.98) == pytest.approx(
        0.4, abs=2e-6
    )
    assert threshold_for_recall([0.5], [False]) is None


def test_threshold_for_precision():
    scores = [0.9, 0.8, 0.7, 0.6, 0.5, 0.4]
    positive = [True, True, False, True, False, False]
    # precision at 0.8 = 1.0, at 0.7 = 2/3, at 0.6 = 0.75, below that less.
    assert threshold_for_precision(scores, positive, 1.0, min_positives=1) == pytest.approx(0.8, abs=2e-6)
    assert threshold_for_precision(scores, positive, 0.75, min_positives=1) == pytest.approx(0.6, abs=2e-6)
    assert threshold_for_precision(scores, positive, 0.75, min_positives=20) is None
    assert threshold_for_precision([0.9, 0.1], [False, True], 0.9, min_positives=1) is None


def test_grid_argmax_prefers_the_lowest_theta_on_ties():
    assert grid_argmax(lambda t: 1.0 if t >= 0.3 else 0.0, [0.1, 0.3, 0.5]) == (0.3, 1.0)


def test_calibration_json_shape_for_s3():
    doc = build_calibration("s3", {"type": 1.31, "polarity": 1.12}, {"theta_type": 0.55}, 512, 1)
    assert json.loads(json.dumps(doc)) == {
        "format": 1,
        "stage": "s3",
        "inputs": ["input_ids", "attention_mask"],
        "heads": [
            {"name": "type", "output": "logits_type", "temperature": 1.31, "labels": list(L.S3_TYPE)},
            {
                "name": "polarity",
                "output": "logits_polarity",
                "temperature": 1.12,
                "labels": list(L.S3_POLARITY),
            },
        ],
        "thresholds": {"theta_type": 0.55},
        "max_length": 512,
        "pad_token_id": 1,
        "extra": {"truncation": "only_second"},
    }


def test_calibration_json_per_stage_details():
    s1 = build_calibration("s1", {}, {"theta_1": 0.2}, 512, 1)
    assert s1["heads"][0]["temperature"] == 1.0
    assert s1["heads"][0]["labels"] == ["not_relevant", "relevant"]
    assert s1["extra"] == {"truncation": "only_second", "positive_index": 1}
    s5 = build_calibration("s5", {"nli": 0.9}, dict(L.DEFAULT_THRESHOLDS), 512, 0)
    assert s5["extra"]["truncation"] == "only_first" and s5["pad_token_id"] == 0
    assert s5["heads"][0]["labels"] == ["entailment", "neutral", "contradiction"]
    s2 = build_calibration("s2", {}, {}, 512, 1)
    assert (
        s2["heads"][0]["labels"][:3] == ["O", "B-EVIDENCE", "I-EVIDENCE"]
        and len(s2["heads"][0]["labels"]) == 9
    )
    scorer = scorer_calibration({"theta_serious": 0.72})
    assert scorer["stage"] == "scorer" and scorer["heads"] == [] and scorer["format"] == 1


def test_label_sets_match_the_contract():
    assert L.S2 == (
        "O",
        "B-EVIDENCE",
        "I-EVIDENCE",
        "B-SPEAKER",
        "I-SPEAKER",
        "B-REL_ENTITY",
        "I-REL_ENTITY",
        "B-DATE",
        "I-DATE",
    )
    assert len(L.S3_TYPE) == 13 and L.S3_TYPE[-1] == "none"
    assert L.S4 == ("yes", "no", "cannot_tell")


def test_macro_f1_and_span_f1():
    assert macro_f1([0, 0, 1, 1], [0, 1, 1, 1], 3) == pytest.approx((2 / 3 + 0.8) / 2)
    gold = [[("EVIDENCE", 10, 20), ("DATE", 0, 4)]]
    pred = [[("EVIDENCE", 12, 20), ("DATE", 0, 4), ("SPEAKER", 30, 35)]]
    f = span_f1(gold, pred)
    # exact: 1 of 3 predicted, 1 of 2 gold. overlap: 2 of 3 predicted, 2 of 2 gold.
    assert f["f1_exact"] == pytest.approx(2 * (1 / 3) * 0.5 / (1 / 3 + 0.5))
    assert f["f1_overlap"] == pytest.approx(2 * (2 / 3) * 1.0 / (2 / 3 + 1.0))


def test_ece_and_group_folds():
    assert ece([0.9, 0.9], [True, True]) == pytest.approx(0.1)
    groups = ["a", "a", "b", "c", "c", "d", "e", "f"]
    folds = group_folds(groups, 3, seed=1)
    assert sorted(i for f in folds for i in f) == list(range(8))
    for g in set(groups):
        assert len({k for k, f in enumerate(folds) for i in f if groups[i] == g}) == 1
    assert [f.tolist() for f in folds] == [f.tolist() for f in group_folds(groups, 3, seed=1)]
