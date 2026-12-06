"""Retrieval metrics (metrics.md, "Retrieval metrics").

Evaluated on the evidence chunks of approved reference claims (the chunk that
contains the quote). Approved claims were, by construction, retrieved by some
earlier retrieval configuration, so these numbers are a regression check for
retrieval changes, not an absolute recall.
"""

from __future__ import annotations

import math
from collections import Counter
from collections.abc import Sequence

import numpy as np

from blacklist_eval import constants as C
from blacklist_eval.metrics.base import BASIS_CLICKS, Metric, MetricContext
from blacklist_eval.reference import ClaimItem
from blacklist_eval.rundir import ChunkRow

SOURCES = ("knn", "fts", "mention")


def evidence_chunks(items: Sequence[ClaimItem]) -> dict[tuple[str, str], str]:
    """`(ref_id, chunk_key) → language` for the chunks of approved items."""
    out: dict[tuple[str, str], str] = {}
    for item in items:
        if item.approved and item.chunk_key:
            out.setdefault((item.ref_id, item.chunk_key), item.lang)
    return out


def mean_reciprocal_rank(first_ranks: Sequence[int | None]) -> float:
    """Mean of `1 / rank` of the first evidence chunk per band; a band whose
    evidence was not retrieved contributes 0. NaN for no bands."""
    if not first_ranks:
        return math.nan
    return sum(1.0 / r if r else 0.0 for r in first_ranks) / len(first_ranks)


def retrieval_metrics(
    items: Sequence[ClaimItem],
    chunks: Sequence[ChunkRow],
    errored_bands: set[str],
    ctx: MetricContext,
    *,
    k_candidates: int = C.RECALL_K_CANDIDATES,
    k_chain: int = C.RECALL_K_CHAIN,
) -> list[Metric]:
    """Recall@k before and after rerank, MRR, per-language recall, source mix."""
    evidence = evidence_chunks(items)
    rows = {(c.ref_id, c.chunk_key): c for c in chunks}
    metrics: list[Metric] = []

    def row_of(key: tuple[str, str]) -> ChunkRow | None:
        return None if key[0] in errored_bands else rows.get(key)

    def in_candidates(key: tuple[str, str]) -> bool:
        row = row_of(key)
        return (
            row is not None
            and row.candidate_rank is not None
            and row.candidate_rank <= k_candidates
        )

    def in_chain(key: tuple[str, str]) -> bool:
        row = row_of(key)
        return row is not None and row.rank is not None and row.rank <= k_chain

    keys = sorted(evidence)
    metrics.append(
        ctx.rate(
            "retrieval.recall_pre",
            f"Recall@{k_candidates} before rerank",
            sum(1 for k in keys if in_candidates(k)),
            len(keys),
            basis=BASIS_CLICKS,
            target="≥ 0.95",
            note="a regression check, not an absolute recall",
        )
    )
    metrics.append(
        ctx.rate(
            "retrieval.recall_post",
            f"Recall@{k_chain} after rerank",
            sum(1 for k in keys if in_chain(k)),
            len(keys),
            basis=BASIS_CLICKS,
            target="≥ 0.85",
            note="a regression check, not an absolute recall",
        )
    )

    bands = sorted({k[0] for k in keys})
    first_ranks: list[int | None] = []
    for ref_id in bands:
        ranks = [
            row.rank
            for k in keys
            if k[0] == ref_id
            for row in [row_of(k)]
            if row is not None and row.rank is not None
        ]
        first_ranks.append(min(ranks) if ranks else None)
    arr = np.asarray([1.0 / r if r else 0.0 for r in first_ranks], dtype=np.float64)

    def stat(idx: np.ndarray) -> float:
        return float(arr[idx].mean()) if idx.size else math.nan

    metrics.append(
        ctx.value(
            "retrieval.mrr",
            "MRR of the first evidence chunk",
            mean_reciprocal_rank(first_ranks),
            n=len(bands),
            ci=ctx.bootstrap(stat, len(bands)),
            basis=BASIS_CLICKS,
        )
    )

    per_lang = Counter(evidence[k] for k in keys)
    lang_recalls: list[float] = []
    for lang in sorted(per_lang):
        if per_lang[lang] < ctx.min_lang_items:
            continue
        subset = [k for k in keys if evidence[k] == lang]
        metric = ctx.rate(
            f"retrieval.recall_post#lang={lang}",
            f"Recall@{k_chain} after rerank, {lang}",
            sum(1 for k in subset if in_chain(k)),
            len(subset),
            basis=BASIS_CLICKS,
            target="≥ 0.70",
        )
        metrics.append(metric)
        if metric.value is not None:
            lang_recalls.append(metric.value)
    if lang_recalls:
        metrics.append(
            ctx.value(
                "retrieval.min_lang_recall",
                f"Lowest per-language recall@{k_chain}",
                min(lang_recalls),
                n=len(lang_recalls),
                basis=BASIS_CLICKS,
                target="≥ 0.70",
            )
        )

    found = [
        row
        for k in keys
        for row in [row_of(k)]
        if row is not None and (row.candidate_rank is not None or row.rank is not None)
    ]
    for source in SOURCES:
        metrics.append(
            ctx.rate(
                f"retrieval.source_share.{source}",
                f"Evidence chunks found by {source}",
                sum(1 for row in found if source in row.sources),
                len(found),
                basis=BASIS_CLICKS,
            )
        )
    return metrics
