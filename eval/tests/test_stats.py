"""Intervals and tests, with values that can be checked by hand."""

from __future__ import annotations

import numpy as np
import pytest

from blacklist_eval import stats


def test_wilson_zero_of_ten() -> None:
    # z = 1.96: centre = half = (z²/2n) / (1 + z²/n) = 0.19207 / 1.38415 = 0.13877
    low, high = stats.wilson_interval(0, 10)
    assert low == 0.0
    assert high == pytest.approx(0.2775, abs=5e-4)


def test_wilson_half() -> None:
    low, high = stats.wilson_interval(5, 10)
    assert low == pytest.approx(0.2366, abs=5e-4)
    assert high == pytest.approx(0.7634, abs=5e-4)
    assert low + high == pytest.approx(1.0)


def test_wilson_no_trials() -> None:
    assert stats.wilson_interval(0, 0) == (0.0, 1.0)


def test_exact_upper_bound_with_no_events() -> None:
    # metrics.md: 1 − 0.05^(1/100) = 2.95%
    assert stats.clopper_pearson_upper(0, 100) == pytest.approx(0.02951, abs=1e-5)
    assert stats.clopper_pearson_upper(0, 299) < 0.01
    assert stats.clopper_pearson_upper(0, 298) > 0.01


def test_exact_bounds_at_the_edges() -> None:
    assert stats.clopper_pearson_upper(3, 3) == 1.0
    assert stats.clopper_pearson_lower(0, 3) == 0.0
    # all successes: lower bound is 0.05^(1/n)
    assert stats.clopper_pearson_lower(2, 2) == pytest.approx(0.05 ** 0.5)


def test_trials_needed() -> None:
    assert stats.trials_needed_for_bound(0, 0.01) == 299
    one = stats.trials_needed_for_bound(1, 0.01)
    assert one is not None and one > 299


def test_rate_interval_method() -> None:
    low, high, method = stats.rate_interval(0, 100)
    assert (low, method) == (0.0, "exact_one_sided")
    assert high == pytest.approx(0.02951, abs=1e-5)
    assert stats.rate_interval(5, 10)[2] == "wilson"
    assert stats.rate_interval(0, 0) == (0.0, 1.0, "none")


def test_counts_are_checked() -> None:
    with pytest.raises(ValueError):
        stats.wilson_interval(3, 2)


def test_mcnemar_improvement() -> None:
    # 6 discordant pairs, all in favour of the new run: p = 2 · 0.5⁶ = 0.03125
    base = [False] * 6 + [True] * 4
    new = [True] * 10
    result = stats.mcnemar_exact(base, new)
    assert (result.worse, result.better, result.same) == (0, 6, 4)
    assert result.p_value == pytest.approx(0.03125)
    assert result.significant
    assert result.direction == "improvement"


def test_mcnemar_not_significant() -> None:
    # 1 worse, 3 better: p = 2 · (C(4,0) + C(4,1)) / 16 = 0.625
    base = [True, False, False, False, True]
    new = [False, True, True, True, True]
    result = stats.mcnemar_exact(base, new)
    assert (result.worse, result.better, result.same) == (1, 3, 1)
    assert result.p_value == pytest.approx(0.625)
    assert result.direction == "no change"


def test_mcnemar_no_discordant_pairs() -> None:
    assert stats.mcnemar_exact([True, False], [True, False]).p_value == 1.0


def test_bootstrap_is_deterministic_and_brackets_the_mean() -> None:
    values = np.array([0.0, 1.0, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0])

    def mean(idx: np.ndarray) -> float:
        return float(values[idx].mean())

    first = stats.bootstrap_interval(mean, len(values), seed=7, draws=200)
    second = stats.bootstrap_interval(mean, len(values), seed=7, draws=200)
    assert first is not None and first == second
    assert first[0] <= 0.7 <= first[1]


def test_f1_from_counts() -> None:
    precision, recall, f1 = stats.f1_from_counts(2, 1, 2)
    assert precision == pytest.approx(2 / 3)
    assert recall == pytest.approx(0.5)
    assert f1 == pytest.approx(4 / 7)
    assert stats.f1_from_counts(0, 0, 0) == (0.0, 0.0, 0.0)
