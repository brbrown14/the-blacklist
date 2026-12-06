"""Computes every metric for one run directory against a reference snapshot."""

from __future__ import annotations

from typing import Any

from blacklist_eval import constants as C
from blacklist_eval.metrics import calibration, claims, cost, er, loop, retrieval, stages, tiers
from blacklist_eval.metrics.base import (
    BASIS_CLICKS,
    BASIS_SYSTEM,
    BASIS_TEACHER,
    MetricContext,
    MetricsDoc,
)
from blacklist_eval.metrics.items import ItemPrediction, examples_from_clicks, predict_items
from blacklist_eval.metrics.spans import Span
from blacklist_eval.metrics.tiers import BandOutcome
from blacklist_eval.reference import ClaimItem, ReferenceSet, trim_span
from blacklist_eval.rundir import (
    ER_FILE,
    LOOP_FILE,
    PER_BAND,
    PER_CHUNK,
    PER_CLAIM,
    PER_ITEM,
    PER_SPAN,
    TEACHER_ITEMS,
    Run,
)

ANCHORING_NOTE = (
    "The owner reviews the system's result before clicking (review-after mode), which biases "
    "the reference set towards confirming the system. This is countered by the spot-check "
    "streams and is not measured."
)


def resolve_mode(
    ref: ReferenceSet,
    run: Run,
    warnings: list[str],
    min_serious: int = C.MIN_REFERENCE_SERIOUS,
    min_other: int = C.MIN_REFERENCE_OTHER,
) -> str:
    """Gate mode of a report: `reviewed` only when the reference snapshot's
    test split holds both minimums **and** the run does not say provisional."""
    from_ref = ref.gate_mode(min_serious, min_other)
    from_run = run.meta.gate_mode
    if from_run is not None and from_run != from_ref:
        warnings.append(
            f"run.json says gate mode {from_run!r}; the reference snapshot gives "
            f"{from_ref!r}; the report uses the more cautious one"
        )
    if from_ref == C.MODE_REVIEWED and from_run in (None, C.MODE_REVIEWED):
        return C.MODE_REVIEWED
    return C.MODE_PROVISIONAL


def _band_listing(
    outcome: BandOutcome, run: Run, raw_rows: dict[str, dict[str, Any]], full: bool
) -> dict[str, Any]:
    entry: dict[str, Any] = {
        "ref_id": outcome.ref_id,
        "name": outcome.name,
        "split": outcome.split,
        "reviewed_tier": outcome.g,
        "predicted_tier": outcome.p,
        "model_tier": outcome.model_tier,
        "score": outcome.score,
        "origin": outcome.origin,
        "hard_negative": outcome.hard_negative,
    }
    row = raw_rows.get(outcome.ref_id, {})
    entry["rule_trace"] = row.get("rule_trace")
    if full:
        entry["features"] = row.get("features")
        entry["summary"] = row.get("summary")
        entry["claims"] = [
            {
                "dedup_key": c.dedup_key,
                "claim_type": c.claim_type,
                "polarity": c.polarity,
                "role": c.role,
                "verdict": c.verdict,
                "lang": c.lang,
                "quote": c.quote,
                "content_hash": c.content_hash,
                "quote_start": c.quote_start,
                "quote_end": c.quote_end,
                "source": c.raw.get("source_url") or c.raw.get("source"),
                "model_versions": c.model_versions,
            }
            for c in run.claims
            if c.ref_id == outcome.ref_id and (c.used_in_assessment or c.usable)
        ]
    return entry


def _claim_disagreements(
    items: list[ClaimItem], predictions: dict[str, ItemPrediction]
) -> list[dict[str, Any]]:
    """Reviewed claim verdicts the run disagrees with (promotion check P3)."""
    out: list[dict[str, Any]] = []
    for item in items:
        if not item.has_model_label:
            continue
        pred = predictions.get(item.ref_claim_id)
        if pred is None or pred.errored:
            continue
        produced = pred.matched and pred.usable
        if item.approved:
            if produced and pred.claim_type == item.claim_type:
                continue
            kind = "approved claim not reproduced" if not produced else "claim type differs"
        elif produced:
            kind = "rejected claim is usable again"
        else:
            continue
        out.append(
            {
                "ref_claim_id": item.ref_claim_id,
                "ref_id": item.ref_id,
                "kind": kind,
                "reviewed": {
                    "claim_type": item.claim_type,
                    "subject": item.subject,
                    "verdict": item.verdict,
                },
                "run": {
                    "claim_type": pred.claim_type,
                    "subject": pred.subject,
                    "verdict": pred.s5_label,
                    "usable": pred.usable,
                },
            }
        )
    return out


def _item_correctness(
    items: list[ClaimItem], predictions: dict[str, ItemPrediction]
) -> dict[str, dict[str, bool]]:
    """Per-item correctness per stage (`stage → ref_claim_id → correct`), the
    paired outcomes behind the McNemar tests of the comparison report."""
    out: dict[str, dict[str, bool]] = {"s3": {}, "s4": {}, "s5": {}}
    for item in items:
        pred = predictions.get(item.ref_claim_id)
        if pred is None or not item.has_model_label:
            continue
        predicted_type = (pred.claim_type or C.S3_NONE) if pred.matched else C.S3_NONE
        out["s3"][item.ref_claim_id] = predicted_type == item.claim_type
        if pred.matched and pred.subject is not None and item.subject in ("yes", "no"):
            out["s4"][item.ref_claim_id] = stages.s4_correct(item.subject, pred.subject)
        if pred.matched and pred.s5_label is not None and item.s5_label is not None:
            out["s5"][item.ref_claim_id] = (pred.s5_label == "supported") == item.s5_label
    return out


def compute_metrics(
    run: Run,
    ref: ReferenceSet,
    *,
    draws: int = C.DEFAULT_BOOTSTRAP_DRAWS,
    open_test: bool = False,
    min_serious: int = C.MIN_REFERENCE_SERIOUS,
    min_other: int = C.MIN_REFERENCE_OTHER,
) -> MetricsDoc:
    """Every metric of metrics.md that the run's files allow.

    `open_test` opens the per-band details of test-split bands (the quarterly
    full report). Without it only aggregate numbers and the list of T3/T4
    false positives are produced for the test split (gold-set-spec.md).
    """
    doc = MetricsDoc()
    doc.warnings.extend(run.warnings)
    mode = resolve_mode(ref, run, doc.warnings, min_serious, min_other)
    ctx = MetricContext(mode=mode, seed=run.meta.seed, draws=draws)
    if run.meta.reference is not None and run.meta.reference != ref.snapshot:
        doc.warnings.append(
            f"the run was made on reference {run.meta.reference!r} but is being "
            f"measured against {ref.snapshot!r}"
        )
    for issue in ref.warnings:
        if issue.code.startswith("leakage."):
            doc.warnings.append(f"leakage warning: {issue.message}")

    outcomes = tiers.join_bands(ref, run, doc.warnings)
    expected = ref.bands_for_run_split(run.meta.split) if run.has(PER_BAND) else {}
    errored_bands = {o.ref_id for o in outcomes if o.errored}
    test_included = any(o.split == "test" for o in outcomes)
    serious_test, other_test = ref.test_counts()

    holdout = loop.holdout_rows(run.teacher_items)
    stage_basis = BASIS_TEACHER if mode == C.MODE_PROVISIONAL and holdout else BASIS_CLICKS
    doc.header = {
        "run_id": run.meta.run_id,
        "mode": mode,
        "mode_banner": C.PROVISIONAL_BANNER if mode == C.MODE_PROVISIONAL else None,
        "reference": ref.snapshot,
        "corpus_id": run.meta.corpus_id,
        "split": run.meta.split,
        "provider": run.meta.provider,
        "stages": run.meta.stages,
        "seed": ctx.seed,
        "bootstrap_draws": ctx.draws,
        "models": run.meta.models,
        "candidate": run.meta.candidate,
        "git_commit": run.meta.git_commit,
        "config_hash": run.meta.config_hash,
        "clock": run.meta.clock,
        "seeds": run.meta.seeds,
        "thresholds": run.meta.thresholds,
        "started_at": run.meta.started_at,
        "finished_at": run.meta.finished_at,
        "stage_basis": stage_basis,
        "item_source": PER_ITEM if run.has(PER_ITEM) else PER_CLAIM,
        "test_included": test_included,
        "open_test": open_test,
        "reference_test_counts": {"serious": serious_test, "non_serious": other_test},
        "files": sorted(run.present),
        "anchoring_note": ANCHORING_NOTE,
    }

    # -- run health ---------------------------------------------------------
    if run.has(PER_BAND):
        missing = sum(1 for ref_id in expected if ref_id not in run.band_index())
        failed = sum(1 for b in run.bands if b.errored) + missing
        doc.add(
            ctx.rate(
                "run.error_rate",
                "Errored bands",
                failed,
                len(run.bands) + missing,
                basis=BASIS_SYSTEM,
                target="≤ 0.01",
            )
        )
        doc.lists["errored_bands"] = sorted(
            [{"ref_id": b.ref_id, "error": b.error} for b in run.bands if b.errored],
            key=lambda e: e["ref_id"],
        )
    if run.meta.duration_s is not None:
        doc.add(
            ctx.value(
                "run.duration_s",
                "Run duration",
                run.meta.duration_s,
                unit="seconds",
                basis=BASIS_SYSTEM,
            )
        )

    # -- tiers, calibration ---------------------------------------------------
    raw_rows = run.raw_band_rows() if outcomes else {}
    if outcomes:
        for suffix, members in tiers.scopes(outcomes).items():
            doc.add(tiers.tier_metrics(members, ctx, suffix))
            doc.tables[f"confusion{suffix}"] = tiers.confusion_matrix(members)
            scored = [o for o in members if not o.errored and o.score is not None]
            where = f" ({tiers.SCOPE_LABELS.get(suffix, suffix)})"
            doc.add(
                calibration.calibration_metrics(
                    [float(o.score) for o in scored if o.score is not None],
                    [o.serious_g for o in scored],
                    ctx,
                    suffix,
                    where,
                )
            )
            if scored and suffix in ("", "@val", "@test"):
                doc.tables[f"reliability{suffix}"] = calibration.reliability_table(
                    [float(o.score) for o in scored if o.score is not None],
                    [o.serious_g for o in scored],
                )
        with_conf = [o for o in outcomes if not o.errored and o.confidence is not None]
        if len(with_conf) >= 3:
            doc.add(
                ctx.value(
                    "calib.confidence_usefulness",
                    "Confidence usefulness (tier accuracy, top third minus bottom third of confidence)",
                    calibration.confidence_usefulness(
                        [float(o.confidence) for o in with_conf if o.confidence is not None],
                        [o.correct for o in with_conf],
                    ),
                    n=len(with_conf),
                    target="> 0",
                )
            )
        fp_metric = doc.metrics["tier.fp_serious"]
        doc.tables["fp_bound"] = tiers.fp_bound_projection(ref, fp_metric.x or 0, fp_metric.n or 0)

        def sealed(o: BandOutcome) -> bool:
            return o.split == "test" and not open_test

        # Every T3/T4 false positive is listed in full, test split included.
        doc.lists["fp_serious"] = [
            _band_listing(o, run, raw_rows, full=True)
            for o in outcomes
            if o.serious_p and not o.serious_g
        ]
        wrong = [o for o in outcomes if not o.errored and not o.correct]
        doc.lists["tier_disagreements"] = [
            _band_listing(o, run, raw_rows, full=False) for o in wrong if not sealed(o)
        ]
        doc.tables["sealed"] = {"test_tier_disagreements": sum(1 for o in wrong if sealed(o))}
        doc.add(
            ctx.count(
                "reviewed.band_disagreements",
                "Reviewed tiers the run disagrees with (P3)",
                len(wrong),
                n=sum(1 for o in outcomes if not o.errored),
            )
        )
    doc.add(tiers.spot_under_call(ref, ctx))
    weak = tiers.weak_signal_agreement(run, ctx)
    if weak is not None:
        doc.add(weak)
    cap = tiers.association_cap(run, ctx)
    if cap is not None:
        doc.add(cap[0])
        doc.lists["assoc_cap_violations"] = [{"ref_id": r} for r in cap[1]]

    # -- claim-level ----------------------------------------------------------
    items = [c for c in ref.live_claims() if c.ref_id in expected]
    items_by_band: dict[str, list[ClaimItem]] = {}
    for item in items:
        items_by_band.setdefault(item.ref_id, []).append(item)
    predictions: dict[str, ItemPrediction] = {}
    invariant_metrics, citation_failures = claims.citation_validity(run, ctx)
    doc.add(invariant_metrics)
    if citation_failures:
        doc.lists["citation_failures"] = citation_failures
    if run.has(PER_CLAIM) or run.has(PER_ITEM):
        predictions = predict_items(items, run, errored_bands)
        doc.tables["item_correct"] = _item_correctness(items, predictions)
    if run.has(PER_CLAIM):
        band_rows = run.band_index()
        usable = (
            claims.usable_claims_of(run, band_rows)
            if band_rows
            else [c for c in run.claims if c.usable]
        )
        doc.add(claims.claim_precision(usable, items_by_band, ctx))
        recall_metrics, missed = claims.claim_recall(
            items, expected, run.claims_by_band(), errored_bands, ctx
        )
        doc.add(recall_metrics)
        sealed_refs = set() if open_test else {r for r, b in expected.items() if b.split == "test"}
        doc.lists["missed_claims"] = [m for m in missed if m["ref_id"] not in sealed_refs]
        disagreements = _claim_disagreements(items, predictions)
        doc.add(
            ctx.count(
                "reviewed.claim_disagreements",
                "Reviewed claim verdicts the run disagrees with (P3)",
                len(disagreements),
                n=sum(1 for i in items if i.has_model_label),
            )
        )
        doc.lists["claim_disagreements"] = [
            d for d in disagreements if d["ref_id"] not in sealed_refs
        ]
        doc.add(stages.s5_unclear_share([c.verdict for c in run.claims], ctx))
        cosines = [c.translation_cosine for c in run.claims if c.translation_cosine is not None]
        flags = [i.translation_flagged for i in items if i.translation_flagged is not None]
        theta_tr = run.meta.threshold("theta_tr", C.DEFAULT_THETA_TR) or C.DEFAULT_THETA_TR
        if cosines or flags:
            doc.add(stages.s6_metrics(cosines, theta_tr, flags, ctx))

    # -- per-stage ------------------------------------------------------------
    _stage_metrics(doc, run, ref, ctx, items, predictions, errored_bands, stage_basis, holdout)

    # -- retrieval, entity resolution, cost, summaries, loop -------------------
    if run.has(PER_CHUNK) and items:
        top_n = run.meta.threshold("top_n", float(C.RECALL_K_CHAIN)) or C.RECALL_K_CHAIN
        k_cand = (
            run.meta.threshold("k_candidates", float(C.RECALL_K_CANDIDATES))
            or C.RECALL_K_CANDIDATES
        )
        doc.add(
            retrieval.retrieval_metrics(
                items, run.chunks, errored_bands, ctx, k_candidates=int(k_cand), k_chain=int(top_n)
            )
        )
    if run.has(ER_FILE):
        counts = ref.manifest.get("counts")
        auto = counts.get("auto_merges") if isinstance(counts, dict) else None
        doc.add(
            er.er_metrics(
                ref.pairs,
                run.er,
                ctx,
                auto if isinstance(auto, int) and not isinstance(auto, bool) else None,
            )
        )
    doc.add(cost.cost_metrics(run.bands, run.meta.provider, ctx))
    doc.add(cost.summary_metrics(run.bands, ctx))
    if run.has(TEACHER_ITEMS):
        doc.add(loop.teacher_precision(run.teacher_items, ctx))
        doc.add(loop.student_teacher_agreement(run.teacher_items, ctx))
    if run.has(LOOP_FILE):
        doc.add(loop.loop_file_metrics(run.loop, ctx))

    if test_included:
        doc.warnings.append(
            "this run touched the sealed test split; it must be logged in TEST_RUNS.md"
        )
    if mode == C.MODE_PROVISIONAL:
        doc.warnings.append(
            f"gate mode is provisional: the test split has {serious_test} reviewed T3/T4 and "
            f"{other_test} other reviewed bands (minimum {min_serious} and {min_other})"
        )
    return doc


def _stage_metrics(
    doc: MetricsDoc,
    run: Run,
    ref: ReferenceSet,
    ctx: MetricContext,
    items: list[ClaimItem],
    predictions: dict[str, ItemPrediction],
    errored_bands: set[str],
    stage_basis: str,
    holdout: list[Any],
) -> None:
    """S1–S5 on the stage basis of the report (clicks, or the teacher hold-out
    in provisional mode)."""
    theta_1 = run.meta.threshold("theta_1")

    if stage_basis == BASIS_TEACHER:
        examples = loop.examples_from_teacher(holdout)
        s1_rows = [r for r in holdout if r.stage == "s1" and r.teacher is not None]

        def student_p(row: Any) -> float | None:
            if row.student_p is not None:
                return float(row.student_p)
            if row.student is None:
                return None
            return 1.0 if row.student == "relevant" else 0.0

        if s1_rows:
            theta = theta_1 if theta_1 is not None else 0.5
            positives = [student_p(r) for r in s1_rows if r.teacher == "relevant"]
            scored = [p for p in (student_p(r) for r in s1_rows) if p is not None]
            doc.add(
                stages.s1_metrics(
                    positives,
                    0,
                    scored,
                    theta,
                    ctx,
                    basis=BASIS_TEACHER,
                    n_missing=sum(1 for p in positives if p is None),
                )
            )
        pred_spans, ref_spans, langs = loop.teacher_span_maps(holdout)
        if ref_spans:
            doc.add(
                stages.s2_metrics(pred_spans, ref_spans, ctx, chunk_lang=langs, basis=BASIS_TEACHER)
            )
    else:
        namesake_refs = {
            b.ref_id for b in ref.live_bands().values() if b.group in ref.namesake_groups()
        }
        examples = examples_from_clicks(items, predictions, namesake_refs) if predictions else []

        if run.has(PER_CHUNK) and theta_1 is not None:
            rows = {(c.ref_id, c.chunk_key): c for c in run.chunks}
            positive_keys = set(retrieval.evidence_chunks(items))
            for row in run.teacher_items:
                if row.stage == "s1" and row.teacher == "relevant" and row.ref_id and row.chunk_key:
                    positive_keys.add((row.ref_id, row.chunk_key))
            probs: list[float | None] = []
            failed = 0
            missing = 0
            for key in sorted(positive_keys):
                if key[0] in errored_bands:
                    failed += 1
                    continue
                chunk = rows.get(key)
                if chunk is None or chunk.p_relevant is None:
                    missing += 1
                    continue
                probs.append(chunk.p_relevant)
            all_probs = [c.p_relevant for c in run.chunks if c.p_relevant is not None]
            doc.add(stages.s1_metrics(probs, failed, all_probs, theta_1, ctx, n_missing=missing))
        elif run.has(PER_CHUNK):
            doc.warnings.append("run.json has no thresholds.theta_1; S1 recall was not computed")

        if run.has(PER_SPAN):
            _s2_from_clicks(doc, run, ctx, items, errored_bands)

    if examples:
        s3, table = stages.s3_metrics(examples, ctx, basis=stage_basis)
        doc.add(s3)
        doc.tables["s3_per_type"] = table
        doc.add(stages.s4_metrics(examples, ctx, basis=stage_basis))
        doc.add(stages.s5_metrics(examples, ctx, basis=stage_basis))
        typed = [
            e
            for e in examples
            if e.p_type is not None
            and e.type_true is not None
            and e.type_pred is not None
            and e.matched
        ]
        if typed:
            doc.add(
                calibration.calibration_metrics(
                    [float(e.p_type) for e in typed if e.p_type is not None],
                    [e.type_true == e.type_pred for e in typed],
                    ctx,
                    where=" of S3's chosen claim type",
                    basis=stage_basis,
                    key="calib.stage.s3",
                )
            )
        entail = [e for e in examples if e.p_entail is not None and e.s5_true is not None]
        if entail:
            doc.add(
                calibration.calibration_metrics(
                    [float(e.p_entail) for e in entail if e.p_entail is not None],
                    [bool(e.s5_true) for e in entail],
                    ctx,
                    where=" of S5's entailment probability",
                    basis=stage_basis,
                    key="calib.stage.s5",
                )
            )
    s1_cal = [
        r
        for r in run.teacher_items
        if r.stage == "s1" and r.student_p is not None and r.teacher is not None
    ]
    if s1_cal:
        doc.add(
            calibration.calibration_metrics(
                [float(r.student_p) for r in s1_cal if r.student_p is not None],
                [r.teacher == "relevant" for r in s1_cal],
                ctx,
                where=" of S1's relevance probability (against teacher labels)",
                basis=BASIS_TEACHER,
                key="calib.stage.s1",
            )
        )


def _s2_from_clicks(
    doc: MetricsDoc, run: Run, ctx: MetricContext, items: list[ClaimItem], errored_bands: set[str]
) -> None:
    """S2 span F1 against the spans of approved claim clicks.

    Reference positives are the quotes of approved items (plus any tagged
    spans the items carry). Spans of reviewed items that are not positives
    (wrong subject, not supported, satire) are *ignored*: a prediction on one
    is neither right nor wrong. Other predicted spans in a reviewed chunk
    count as false positives, which makes the precision side pessimistic:
    the owner only clicks what was shown as a claim.
    """
    by_band_chunk: dict[tuple[str, str], list[tuple[str, Span]]] = {}
    by_chunk: dict[str, list[tuple[str, Span]]] = {}
    for row in run.spans:
        entries = []
        for span in row.spans:
            start, end = span.start, span.end
            if span.text:
                start, end = trim_span(start, end, span.text)
            entries.append((span.tag, (start, end)))
        if row.ref_id:
            by_band_chunk.setdefault((row.ref_id, row.chunk_key), []).extend(entries)
        else:
            by_chunk.setdefault(row.chunk_key, []).extend(entries)

    ref_rows: list[tuple[str, str, Span]] = []
    pred_rows: list[tuple[str, str, Span]] = []
    ignore: dict[str, list[Span]] = {}
    chunk_lang: dict[str, str] = {}
    seen_chunks: set[str] = set()
    for item in items:
        if not item.has_model_label or not item.chunk_key:
            continue
        key = f"{item.ref_id}|{item.chunk_key}"
        chunk_lang[key] = item.lang
        if item.approved:
            evidence = item.evidence_span
            ref_rows.append(("EVIDENCE", key, (evidence.start, evidence.end)))
            for extra in item.spans:
                ref_rows.append((extra.tag, key, (extra.start, extra.end)))
        else:
            ignore.setdefault(key, []).append((item.quote_start, item.quote_end))
        if key in seen_chunks or item.ref_id in errored_bands:
            continue
        seen_chunks.add(key)
        predicted = by_band_chunk.get((item.ref_id, item.chunk_key))
        if predicted is None:
            predicted = by_chunk.get(item.chunk_key, [])
        for tag, span in predicted:
            pred_rows.append((tag, key, span))
    if not ref_rows:
        return
    doc.add(
        stages.s2_metrics(
            stages.to_span_map(pred_rows),
            stages.to_span_map(ref_rows),
            ctx,
            ignore=ignore,
            chunk_lang=chunk_lang,
            basis=BASIS_CLICKS,
        )
    )
