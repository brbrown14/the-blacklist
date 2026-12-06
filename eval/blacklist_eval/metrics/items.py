"""Joining claim-level reference items with what a run produced for them.

Two sources, in order of preference:

1. `per_item.jsonl` — the harness forced each stage onto the reference span
   (stage isolation in the strict sense).
2. Otherwise the item is matched to a candidate claim of `per_claim.jsonl`:
   same band, same document (`content_hash`), and the candidate covers at
   least 50% of the item's bytes. Unmatched items have no S4/S5 prediction;
   for S3 an unmatched item counts as predicted `none` (no claim came out).
"""

from __future__ import annotations

from collections.abc import Sequence
from dataclasses import dataclass

from blacklist_eval import constants as C
from blacklist_eval.metrics.spans import covers, overlap_bytes
from blacklist_eval.reference import ClaimItem
from blacklist_eval.rundir import ClaimRow, Run


@dataclass(frozen=True)
class ItemPrediction:
    """What the run says about one claim-level reference item."""

    #: A candidate claim (or a forced row) exists for the item.
    matched: bool
    #: From `per_item.jsonl` (stage forced onto the reference span).
    forced: bool
    #: The item's band errored in the run.
    errored: bool
    claim_type: str | None = None
    p_type: float | None = None
    polarity: str | None = None
    #: S4 label: `yes`, `no`, `cannot_tell`.
    subject: str | None = None
    #: S5 label: `supported`, `unsupported`, `unclear`; `None` when S5 did not decide.
    s5_label: str | None = None
    p_entail: float | None = None
    usable: bool = False
    dedup_key: str | None = None


def best_match(
    item: ClaimItem,
    candidates: Sequence[ClaimRow],
    *,
    same_type: bool = False,
    usable_only: bool = False,
) -> ClaimRow | None:
    """The candidate claim that best covers a reference item.

    Candidates must be in the same document and cover ≥ 50% of the item's
    bytes. Preference: usable, then larger overlap, then earlier start, then
    `dedup_key` (a total, deterministic order).
    """
    ref_span = (item.quote_start, item.quote_end)
    best: ClaimRow | None = None
    best_rank: tuple[int, int, int, str] | None = None
    for cand in candidates:
        if cand.content_hash != item.content_hash:
            continue
        if usable_only and not cand.usable:
            continue
        if same_type and cand.claim_type != item.claim_type:
            continue
        span = (cand.quote_start, cand.quote_end)
        if not covers(span, ref_span):
            continue
        rank = (
            0 if cand.usable else 1,
            -overlap_bytes(span, ref_span),
            cand.quote_start,
            cand.dedup_key,
        )
        if best_rank is None or rank < best_rank:
            best, best_rank = cand, rank
    return best


def best_item(claim: ClaimRow, items: Sequence[ClaimItem]) -> ClaimItem | None:
    """The reference item a candidate claim corresponds to (the reverse of
    `best_match`): same document, the claim covers ≥ 50% of the item."""
    span = (claim.quote_start, claim.quote_end)
    best: ClaimItem | None = None
    best_rank: tuple[int, int, str] | None = None
    for item in items:
        if item.content_hash != claim.content_hash:
            continue
        ref_span = (item.quote_start, item.quote_end)
        if not covers(span, ref_span):
            continue
        rank = (-overlap_bytes(span, ref_span), item.quote_start, item.ref_claim_id)
        if best_rank is None or rank < best_rank:
            best, best_rank = item, rank
    return best


def predict_items(
    items: Sequence[ClaimItem], run: Run, errored_bands: set[str]
) -> dict[str, ItemPrediction]:
    """`ref_claim_id → ItemPrediction` for the given reference items."""
    by_band = run.claims_by_band()
    out: dict[str, ItemPrediction] = {}
    for item in items:
        errored = item.ref_id in errored_bands
        forced = run.items.get(item.ref_claim_id)
        if forced is not None:
            out[item.ref_claim_id] = ItemPrediction(
                matched=True,
                forced=True,
                errored=errored,
                claim_type=forced.claim_type,
                p_type=forced.p_type,
                polarity=forced.polarity,
                subject=forced.subject if forced.subject in C.SUBJECT_LABELS else None,
                s5_label=forced.s5_label if forced.s5_label in C.VERDICTS else None,
                p_entail=forced.p_entail,
                usable=forced.s5_label == "supported" and forced.subject == "yes",
            )
            continue
        cand = None if errored else best_match(item, by_band.get(item.ref_id, ()))
        if cand is None:
            out[item.ref_claim_id] = ItemPrediction(matched=False, forced=False, errored=errored)
            continue
        out[item.ref_claim_id] = ItemPrediction(
            matched=True,
            forced=False,
            errored=False,
            claim_type=cand.claim_type or None,
            p_type=cand.prob("s3_type"),
            polarity=cand.polarity,
            subject=cand.s4_label,
            s5_label=cand.s5_label,
            p_entail=cand.prob("s5", "entailment"),
            usable=cand.usable,
            dedup_key=cand.dedup_key,
        )
    return out


@dataclass(frozen=True)
class StageExample:
    """One labelled example for the per-stage metrics, on either basis
    (clicks in reviewed mode, teacher labels in provisional mode). Fields of
    stages that do not apply are `None`."""

    lang: str | None = None
    # S3
    type_true: str | None = None
    type_pred: str | None = None
    p_type: float | None = None
    polarity_true: str | None = None
    polarity_pred: str | None = None
    # S4
    subject_true: str | None = None
    subject_pred: str | None = None
    namesake: bool = False
    # S5
    s5_true: bool | None = None
    s5_pred: str | None = None
    p_entail: float | None = None
    #: The stage outputs come from a matched or forced candidate.
    matched: bool = True


def examples_from_clicks(
    items: Sequence[ClaimItem], predictions: dict[str, ItemPrediction], namesake_ref_ids: set[str]
) -> list[StageExample]:
    """Stage examples from claim clicks and the run's predictions for them.

    Items without a model label (`source_unreliable`, `duplicate`, …) are
    skipped. `namesake_ref_ids` are the bands in an `hn_namesake` group.
    """
    out: list[StageExample] = []
    for item in items:
        if not item.has_model_label:
            continue
        pred = predictions.get(item.ref_claim_id)
        if pred is None:
            continue
        if pred.matched:
            type_pred = pred.claim_type or C.S3_NONE
        else:
            # No candidate claim came out of the span.
            type_pred = C.S3_NONE
        out.append(
            StageExample(
                lang=item.lang,
                type_true=item.claim_type,
                type_pred=type_pred,
                p_type=pred.p_type,
                polarity_true=item.polarity if item.claim_type != C.S3_NONE else None,
                polarity_pred=pred.polarity if pred.matched else None,
                subject_true=item.subject if item.subject in ("yes", "no") else None,
                subject_pred=pred.subject if pred.matched else None,
                namesake=item.subject == "no" and item.ref_id in namesake_ref_ids,
                s5_true=item.s5_label,
                s5_pred=pred.s5_label if pred.matched else None,
                p_entail=pred.p_entail,
                matched=pred.matched,
            )
        )
    return out
