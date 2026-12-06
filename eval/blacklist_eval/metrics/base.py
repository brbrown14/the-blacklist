"""The metric record every number in `metrics.json` uses, and its builders.

Reporting rules (metrics.md): every rate is `x / n = r (95% CI lo–hi)`, with a
Wilson interval, or the exact one-sided bound when `x = 0`; every number
carries its mode (provisional or reviewed); a metric with reviewed items but
fewer than 30 of them is marked "thin".
"""

from __future__ import annotations

import math
from collections.abc import Callable, Hashable, Iterable, Sequence
from dataclasses import asdict, dataclass, field
from typing import Any

import numpy as np

from blacklist_eval import SCHEMA_VERSION
from blacklist_eval import constants as C
from blacklist_eval.stats import bootstrap_interval, clopper_pearson_upper, rate_interval

#: What a metric was measured against.
BASIS_CLICKS = "clicks"  # the owner's review clicks (the reference set)
BASIS_TEACHER = "teacher"  # teacher labels (provisional mode; loop metrics)
BASIS_WEAK = "weak"  # strong weak signals (provisional band-level metric)
BASIS_SYSTEM = "system"  # invariants, cost: no label involved


@dataclass(frozen=True)
class Metric:
    """One reported number."""

    key: str
    label: str
    #: The rate, count or value; `None` when undefined (`n = 0`).
    value: float | None
    x: int | None = None
    n: int | None = None
    ci_low: float | None = None
    ci_high: float | None = None
    ci_method: str | None = None
    mode: str = C.MODE_REVIEWED
    basis: str = BASIS_CLICKS
    #: `rate`, `count`, `value` or `seconds`.
    unit: str = "rate"
    thin: bool = False
    target: str | None = None
    note: str | None = None

    def to_json(self) -> dict[str, Any]:
        """Plain dict for `metrics.json`."""
        return asdict(self)

    @staticmethod
    def from_json(raw: dict[str, Any]) -> Metric:
        """Inverse of `to_json`; unknown members are ignored."""
        names = Metric.__dataclass_fields__.keys()
        return Metric(**{k: raw[k] for k in names if k in raw})

    def render(self) -> str:
        """The text a report prints for this metric."""
        if self.value is None:
            text = f"– (n = {self.n})" if self.n is not None else "–"
        elif self.unit == "rate":
            text = (
                f"{self.x} / {self.n} = {self.value:.3f}"
                if self.n is not None
                else f"{self.value:.3f}"
            )
            if self.ci_low is not None and self.ci_high is not None:
                text += f" (95% CI {self.ci_low:.3f}–{self.ci_high:.3f})"
        elif self.unit == "count":
            text = f"{int(self.value)}"
            if self.n is not None:
                text += f" of {self.n}"
            if self.ci_high is not None:
                text += f" (95% upper bound on the rate {self.ci_high * 100:.2f}%)"
        elif self.unit == "seconds":
            text = f"{self.value:.1f} s"
            if self.n is not None:
                text += f" (n = {self.n})"
        else:
            text = f"{self.value:.3f}"
            if self.ci_low is not None and self.ci_high is not None:
                text += f" (95% CI {self.ci_low:.3f}–{self.ci_high:.3f})"
            if self.n is not None:
                text += f", n = {self.n}"
        if self.thin:
            text += " — thin"
        return text


@dataclass(frozen=True)
class MetricContext:
    """Settings shared by every metric of one report."""

    mode: str
    seed: int = C.DEFAULT_SEED
    draws: int = C.DEFAULT_BOOTSTRAP_DRAWS
    thin_n: int = C.THIN_N
    min_lang_items: int = C.MIN_LANG_ITEMS

    def _thin(self, n: int | None, basis: str) -> bool:
        return basis == BASIS_CLICKS and n is not None and 0 < n < self.thin_n

    def rate(
        self,
        key: str,
        label: str,
        x: int,
        n: int,
        *,
        basis: str = BASIS_CLICKS,
        target: str | None = None,
        note: str | None = None,
    ) -> Metric:
        """A proportion `x / n` with its interval."""
        if n == 0:
            return Metric(
                key, label, None, x=0, n=0, mode=self.mode, basis=basis, target=target, note=note
            )
        low, high, method = rate_interval(x, n)
        return Metric(
            key,
            label,
            x / n,
            x=x,
            n=n,
            ci_low=low,
            ci_high=high,
            ci_method=method,
            mode=self.mode,
            basis=basis,
            thin=self._thin(n, basis),
            target=target,
            note=note,
        )

    def count(
        self,
        key: str,
        label: str,
        x: int,
        *,
        n: int | None = None,
        basis: str = BASIS_CLICKS,
        target: str | None = None,
        note: str | None = None,
    ) -> Metric:
        """A count of events. With `n` trials it also carries the exact
        one-sided 95% upper bound on the underlying rate (E-04: the bound is
        printed, never the point estimate alone)."""
        bound = clopper_pearson_upper(x, n) if n else None
        return Metric(
            key,
            label,
            float(x),
            x=x,
            n=n,
            ci_low=0.0 if bound is not None else None,
            ci_high=bound,
            ci_method="clopper_pearson_one_sided" if bound is not None else None,
            mode=self.mode,
            basis=basis,
            unit="count",
            thin=self._thin(n, basis),
            target=target,
            note=note,
        )

    def value(
        self,
        key: str,
        label: str,
        value: float | None,
        *,
        n: int | None = None,
        ci: tuple[float, float] | None = None,
        basis: str = BASIS_CLICKS,
        unit: str = "value",
        target: str | None = None,
        note: str | None = None,
    ) -> Metric:
        """A number that is not a simple proportion (F1, ECE, a median)."""
        if value is not None and math.isnan(value):
            value = None
        return Metric(
            key,
            label,
            value,
            n=n,
            ci_low=ci[0] if ci and value is not None else None,
            ci_high=ci[1] if ci and value is not None else None,
            ci_method="bootstrap_percentile" if ci and value is not None else None,
            mode=self.mode,
            basis=basis,
            unit=unit,
            thin=self._thin(n, basis),
            target=target,
            note=note,
        )

    def bootstrap(
        self, stat: Callable[[np.ndarray], float], n: int, groups: Sequence[Hashable] | None = None
    ) -> tuple[float, float] | None:
        """Percentile bootstrap with this report's seed and number of draws."""
        return bootstrap_interval(stat, n, seed=self.seed, draws=self.draws, groups=groups)


@dataclass
class MetricsDoc:
    """The content of `metrics.json`."""

    header: dict[str, Any] = field(default_factory=dict)
    metrics: dict[str, Metric] = field(default_factory=dict)
    #: Matrices and curves (confusion matrices, reliability tables, per-type tables).
    tables: dict[str, Any] = field(default_factory=dict)
    #: Per-item listings (false positives, tier errors, failures).
    lists: dict[str, list[Any]] = field(default_factory=dict)
    warnings: list[str] = field(default_factory=list)

    @property
    def mode(self) -> str:
        """Gate mode of the report."""
        return str(self.header.get("mode", C.MODE_PROVISIONAL))

    def add(self, metrics: Metric | Iterable[Metric]) -> None:
        """Adds one metric or several; a repeated key is a programming error."""
        for metric in [metrics] if isinstance(metrics, Metric) else metrics:
            if metric.key in self.metrics:
                raise KeyError(f"metric {metric.key} computed twice")
            self.metrics[metric.key] = metric

    def get(self, key: str) -> Metric | None:
        """The metric, or `None` when it was not computed."""
        return self.metrics.get(key)

    def value(self, key: str) -> float | None:
        """The metric's value, or `None`."""
        metric = self.metrics.get(key)
        return None if metric is None else metric.value

    def with_prefix(self, prefix: str) -> list[Metric]:
        """Every metric whose key starts with `prefix`, in key order."""
        return [m for k, m in sorted(self.metrics.items()) if k.startswith(prefix)]

    def to_json(self) -> dict[str, Any]:
        """The document as written to `metrics.json`."""
        return {
            "schema": SCHEMA_VERSION,
            "header": self.header,
            "metrics": {k: m.to_json() for k, m in sorted(self.metrics.items())},
            "tables": self.tables,
            "lists": self.lists,
            "warnings": self.warnings,
        }

    @staticmethod
    def from_json(raw: dict[str, Any]) -> MetricsDoc:
        """Reads a `metrics.json` document."""
        if raw.get("schema") != SCHEMA_VERSION:
            raise ValueError(f"unsupported metrics.json schema {raw.get('schema')!r}")
        return MetricsDoc(
            header=dict(raw.get("header") or {}),
            metrics={k: Metric.from_json(v) for k, v in (raw.get("metrics") or {}).items()},
            tables=dict(raw.get("tables") or {}),
            lists={k: list(v) for k, v in (raw.get("lists") or {}).items()},
            warnings=list(raw.get("warnings") or []),
        )
