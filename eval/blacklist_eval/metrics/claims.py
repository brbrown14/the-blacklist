"""Claim-level invariants, claim precision and claim recall
(metrics.md, "Claim-level invariants")."""

from __future__ import annotations

from collections import Counter
from collections.abc import Sequence
from typing import Any

from blacklist_eval.metrics.base import BASIS_SYSTEM, Metric, MetricContext
from blacklist_eval.metrics.items import best_item, best_match
from blacklist_eval.reference import BandItem, ClaimItem
from blacklist_eval.rundir import BandRow, ClaimRow, Run


def citation_validity(run: Run, ctx: MetricContext) -> tuple[list[Metric], list[dict[str, Any]]]:
    """Citation validity and the quote-invariant counter.

    The harness checks each stored claim (`quote_ok`: the quote equals
    `chunk.text[quote_start..quote_end]` byte for byte; `snapshot_ok`: the
    document's snapshot exists with a matching `content_hash`) and each
    summary marker `[c:<id>]`; this function only counts. A single failure
    fails the run. Returns the metrics and the failing claims.
    """
    metrics: list[Metric] = []
    failures: list[dict[str, Any]] = []
    checked = [c for c in run.claims if c.quote_ok is not None or c.snapshot_ok is not None]
    if checked:
        ok = 0
        for claim in checked:
            if claim.quote_ok is not False and claim.snapshot_ok is not False:
                ok += 1
            else:
                failures.append(
                    {
                        "ref_id": claim.ref_id,
                        "dedup_key": claim.dedup_key,
                        "quote_ok": claim.quote_ok,
                        "snapshot_ok": claim.snapshot_ok,
                    }
                )
        metrics.append(
            ctx.rate(
                "invariant.citation_validity",
                "Citation validity (quote and snapshot of every stored claim)",
                ok,
                len(checked),
                basis=BASIS_SYSTEM,
                target="100%",
            )
        )
    markers = 0
    resolved = 0
    seen = False
    for band in run.bands:
        check = band.summary_check or {}
        if isinstance(check.get("markers"), int) and isinstance(check.get("markers_resolved"), int):
            seen = True
            markers += check["markers"]
            resolved += check["markers_resolved"]
    if seen:
        metrics.append(
            ctx.rate(
                "invariant.marker_validity",
                "Summary markers [c:<id>] that resolve to a cited claim",
                resolved,
                markers,
                basis=BASIS_SYSTEM,
                target="100%",
            )
        )
    counter = run.meta.counters.get("quote_invariant_failed")
    if isinstance(counter, int) and not isinstance(counter, bool):
        metrics.append(
            ctx.count(
                "invariant.quote_failures",
                "Quote invariant failures (Gate 1) for run-time candidates",
                counter,
                basis=BASIS_SYSTEM,
                target="0",
            )
        )
    return (metrics, failures)


def claim_precision(
    usable: Sequence[ClaimRow], items_by_band: dict[str, list[ClaimItem]], ctx: MetricContext
) -> list[Metric]:
    """Claim precision (reviewed): the share of reviewed usable claims that
    were approved, overall and by `claim_type` and language; plus the share
    the owner rejected as `wrong_subject`.

    A usable claim is *reviewed* when a claim-level reference item with a
    model label covers the same span. It counts as approved when that item is
    approved with the same `claim_type` (a corrected type is an error of the
    shown claim).
    """
    reviewed: list[tuple[ClaimRow, ClaimItem]] = []
    for claim in usable:
        candidates = [i for i in items_by_band.get(claim.ref_id, ()) if i.has_model_label]
        item = best_item(claim, candidates)
        if item is not None:
            reviewed.append((claim, item))

    def approved(pair: tuple[ClaimRow, ClaimItem]) -> bool:
        claim, item = pair
        return item.approved and item.claim_type == claim.claim_type

    metrics = [
        ctx.rate(
            "claim.precision",
            "Claim precision (reviewed usable claims that were approved)",
            sum(1 for p in reviewed if approved(p)),
            len(reviewed),
            target="≥ 0.90",
            note="clicks are biased towards decisive claims of flagged bands",
        ),
        ctx.rate(
            "claim.wrong_subject_rate",
            "Reviewed usable claims the owner rejected as wrong_subject",
            sum(1 for _, item in reviewed if item.is_trap),
            len(reviewed),
            target="≤ 0.02",
        ),
    ]
    by_type = Counter(claim.claim_type for claim, _ in reviewed)
    for claim_type in sorted(by_type):
        subset = [p for p in reviewed if p[0].claim_type == claim_type]
        metrics.append(
            ctx.rate(
                f"claim.precision#type={claim_type}",
                f"Claim precision, {claim_type}",
                sum(1 for p in subset if approved(p)),
                len(subset),
            )
        )
    by_lang = Counter(item.lang for _, item in reviewed)
    for lang in sorted(by_lang):
        if by_lang[lang] < ctx.min_lang_items:
            continue
        subset = [p for p in reviewed if p[1].lang == lang]
        metrics.append(
            ctx.rate(
                f"claim.precision#lang={lang}",
                f"Claim precision, {lang}",
                sum(1 for p in subset if approved(p)),
                len(subset),
            )
        )
    return metrics


def claim_recall(
    items: Sequence[ClaimItem],
    bands: dict[str, BandItem],
    claims_by_band: dict[str, list[ClaimRow]],
    errored_bands: set[str],
    ctx: MetricContext,
) -> tuple[list[Metric], list[dict[str, Any]]]:
    """Claim recall (reference): the share of approved reference claims (and
    spot-check spans) matched by a usable claim with the same `claim_type`
    and ≥ 50% byte overlap in the same document. Claims of an errored band
    are misses. Also the recall for `basis` types of T4 bands, and the
    end-to-end trap rate (a usable claim attached to a `subject = no` span).

    Returns the metrics and the list of missed items.
    """
    approved = [i for i in items if i.approved]
    hits = 0
    basis_hits = 0
    basis_total = 0
    missed: list[dict[str, Any]] = []
    for item in approved:
        found = None
        if item.ref_id not in errored_bands:
            found = best_match(
                item, claims_by_band.get(item.ref_id, ()), same_type=True, usable_only=True
            )
        band = bands.get(item.ref_id)
        in_basis = band is not None and band.tier == 4 and item.claim_type in band.basis
        if in_basis:
            basis_total += 1
        if found is not None:
            hits += 1
            if in_basis:
                basis_hits += 1
        else:
            missed.append(
                {
                    "ref_claim_id": item.ref_claim_id,
                    "ref_id": item.ref_id,
                    "claim_type": item.claim_type,
                    "lang": item.lang,
                    "origin": item.origin,
                }
            )
    traps = [i for i in items if i.is_trap and i.ref_id not in errored_bands]
    trapped = sum(
        1
        for i in traps
        if best_match(i, claims_by_band.get(i.ref_id, ()), usable_only=True) is not None
    )
    metrics = [
        ctx.rate(
            "claim.recall",
            "Claim recall (approved reference claims matched by a usable claim)",
            hits,
            len(approved),
            target="≥ 0.70",
            note="optimistic: approved claims were extracted by some earlier model",
        ),
        ctx.rate(
            "claim.recall_t4_basis",
            "Claim recall, basis types of T4 bands",
            basis_hits,
            basis_total,
            target="≥ 0.85",
        ),
        ctx.rate(
            "claim.trap_usable_rate",
            "Traps (subject = no spans) that still produced a usable claim, end to end",
            trapped,
            len(traps),
            target="≤ 0.02",
        ),
    ]
    return (metrics, missed)


def usable_claims_of(run: Run, bands: dict[str, BandRow]) -> list[ClaimRow]:
    """Usable claims of the bands that did not error."""
    return [c for c in run.claims if c.usable and c.ref_id in bands and not bands[c.ref_id].errored]
