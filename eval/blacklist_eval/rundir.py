"""Reading a run directory written by `bb-cli eval run` (harness.md, "Run output").

    <run_dir>/
      run.json            stamps: run_id, reference, split, corpus_id, provider, models, seeds …
      per_band.jsonl      one row per reference band
      per_claim.jsonl     one row per candidate claim (usable or not)
      per_span.jsonl      predicted S2 spans per chunk
      per_chunk.jsonl     retrieval candidates and S1 scores per band
      er.jsonl            (eval er only) resolver decisions on the pair file
      per_item.jsonl      (optional) stage outputs forced onto each claim-level reference item
      per_band_oof.jsonl  (optional) out-of-fold scorer rows for train-split bands
      teacher_items.jsonl (optional) teacher / student / click labels per item
      loop.json           (optional) teacher-window and production figures
      metrics.json        written by this package
      report.md           written by this package

Only `run.json` is required: a run with `--stages retrieve` has no claims, and
an `eval er` run has only `er.jsonl`. Metrics that need an absent file are
left out, never computed as zero. The exact field names this module expects
are documented in `eval/README.md` ("Run directory contract").
"""

from __future__ import annotations

import math
from dataclasses import dataclass, field, replace
from datetime import datetime
from pathlib import Path
from typing import Any

from blacklist_eval import constants as C
from blacklist_eval.jsonio import DataError, read_json, read_jsonl_optional

RUN_FILE = "run.json"
PER_BAND = "per_band.jsonl"
PER_CLAIM = "per_claim.jsonl"
PER_SPAN = "per_span.jsonl"
PER_CHUNK = "per_chunk.jsonl"
ER_FILE = "er.jsonl"
PER_ITEM = "per_item.jsonl"
PER_BAND_OOF = "per_band_oof.jsonl"
TEACHER_ITEMS = "teacher_items.jsonl"
LOOP_FILE = "loop.json"
METRICS_FILE = "metrics.json"
REPORT_FILE = "report.md"
GATE_FILE = "gate.json"


def _opt_int(value: Any) -> int | None:
    if isinstance(value, bool):
        return None
    if isinstance(value, int):
        return value
    if isinstance(value, float) and value.is_integer():
        return int(value)
    return None


def _opt_float(value: Any) -> float | None:
    if isinstance(value, bool):
        return None
    if isinstance(value, (int, float)):
        number = float(value)
        return None if math.isnan(number) else number  # NaN → None
    return None


def _opt_str(value: Any) -> str | None:
    return value if isinstance(value, str) and value else None


def _opt_bool(value: Any) -> bool | None:
    return value if isinstance(value, bool) else None


def _dict(value: Any) -> dict[str, Any]:
    return value if isinstance(value, dict) else {}


def parse_timestamp(value: Any) -> datetime | None:
    """Parses an RFC 3339 timestamp (`Z` suffix allowed)."""
    if not isinstance(value, str) or not value:
        return None
    try:
        return datetime.fromisoformat(value)
    except ValueError:
        return None


@dataclass(frozen=True)
class RunMeta:
    """`run.json`."""

    run_id: str
    started_at: str | None
    finished_at: str | None
    reference: str | None
    gate_mode: str | None
    split: str
    corpus_id: str | None
    provider: str | None
    stages: str
    models: dict[str, Any]
    candidate: str | None
    baseline_run_id: str | None
    git_commit: str | None
    config_hash: str | None
    seeds: dict[str, Any]
    clock: str | None
    thresholds: dict[str, Any]
    counters: dict[str, Any]
    raw: dict[str, Any]

    @property
    def duration_s(self) -> float | None:
        """Wall time of the run, when both timestamps are present."""
        start, end = parse_timestamp(self.started_at), parse_timestamp(self.finished_at)
        if start is None or end is None:
            return None
        return (end - start).total_seconds()

    @property
    def candidate_stage(self) -> str | None:
        """Stage of the candidate (`s3` for `s3@…`; `scorer` for `gbm@…`)."""
        if not self.candidate:
            return None
        stage = self.candidate.split("@", 1)[0]
        if stage in C.ROLES:
            return stage
        return "scorer" if stage in ("gbm", "logreg") else stage

    @property
    def seed(self) -> int:
        """Seed for this package's own random draws (bootstrap)."""
        for key in ("eval", "bootstrap", "run"):
            value = _opt_int(self.seeds.get(key))
            if value is not None:
                return value
        return C.DEFAULT_SEED

    def threshold(self, name: str, default: float | None = None) -> float | None:
        """A threshold stamped in `run.json` (`theta_1`, `theta_sup`, `theta_tr`, …)."""
        value = _opt_float(self.thresholds.get(name))
        return default if value is None else value

    def stamps(self) -> dict[str, str]:
        """Every stamp as a flat `name → text` table, for side-by-side diffs."""
        table: dict[str, str] = {
            "reference": str(self.reference),
            "corpus_id": str(self.corpus_id),
            "split": self.split,
            "provider": str(self.provider),
            "stages": self.stages,
            "gate_mode": str(self.gate_mode),
            "candidate": str(self.candidate),
            "git_commit": str(self.git_commit),
            "config_hash": str(self.config_hash),
            "clock": str(self.clock),
        }
        for key, value in sorted(self.models.items()):
            table[f"models.{key}"] = str(value)
        for key, value in sorted(self.seeds.items()):
            table[f"seeds.{key}"] = str(value)
        for key, value in sorted(self.thresholds.items()):
            table[f"thresholds.{key}"] = str(value)
        return table


@dataclass(frozen=True)
class BandRow:
    """One row of `per_band.jsonl`."""

    ref_id: str
    entity_id: str | None
    split: str | None
    reviewed_tier: int | None
    predicted_tier: int | None
    model_tier: int | None
    score: float | None
    confidence: float | None
    features: dict[str, Any]
    rule_trace: dict[str, Any]
    coverage: dict[str, Any]
    stats: dict[str, Any]
    summary: str | None
    summary_check: dict[str, Any] | None
    weak_expected: str | None
    error: str | None
    oof: bool = False

    @property
    def errored(self) -> bool:
        """The band failed; it counts as a failure in recall metrics and as
        "no prediction" for false positives."""
        return self.error is not None or self.predicted_tier is None

    @property
    def wall_s(self) -> float | None:
        """Wall time of the band's analysis, seconds."""
        ms = _opt_float(self.stats.get("wall_ms"))
        if ms is not None:
            return ms / 1000.0
        return _opt_float(self.stats.get("wall_s"))

    @property
    def stage_s(self) -> dict[str, float]:
        """Seconds per stage (`retrieve`, `rerank`, `s1` … `s6`, `score`)."""
        raw = self.stats.get("stage_ms")
        if not isinstance(raw, dict):
            raw = self.stats.get("stages")
        out: dict[str, float] = {}
        if isinstance(raw, dict):
            for name, value in raw.items():
                ms = _opt_float(value)
                if ms is not None:
                    out[str(name)] = ms / 1000.0
        return out


@dataclass(frozen=True)
class ClaimRow:
    """One row of `per_claim.jsonl`: a candidate claim, usable or not."""

    ref_id: str
    claim_id: str | None
    dedup_key: str
    claim_type: str
    polarity: str | None
    content_hash: str
    chunk_key: str | None
    quote_start: int
    quote_end: int
    quote: str | None
    lang: str | None
    probs: dict[str, Any]
    subject: str | None
    verdict: str | None
    usable: bool
    used_in_assessment: bool
    role: str | None
    model_versions: dict[str, Any]
    quote_ok: bool | None
    snapshot_ok: bool | None
    translation_cosine: float | None
    raw: dict[str, Any]

    @property
    def direct(self) -> bool:
        """A usable claim that supports a tie directly (not association, not
        an accusation, denial or disavowal)."""
        return (
            self.usable
            and self.polarity in (None, "supports")
            and self.claim_type not in C.NON_DIRECT_TYPES
        )

    @property
    def s4_label(self) -> str | None:
        """S4's answer for the span: `yes`, `no` or `cannot_tell`."""
        if self.subject in C.SUBJECT_LABELS:
            return self.subject
        s4 = self.probs.get("s4")
        if isinstance(s4, dict) and s4:
            numeric = {k: _opt_float(v) for k, v in s4.items() if k in C.SUBJECT_LABELS}
            numeric = {k: v for k, v in numeric.items() if v is not None}
            if numeric:
                return max(numeric, key=lambda k: numeric[k])
        if self.verdict == "wrong_subject":
            return "no"
        if self.verdict in ("supported", "unsupported"):
            return "yes"
        return None

    @property
    def s5_label(self) -> str | None:
        """S5's verdict, or `None` when S5 did not decide (S4 said `no`)."""
        if self.verdict in ("supported", "unsupported", "unclear"):
            return self.verdict
        return None

    def prob(self, *path: str) -> float | None:
        """A probability from `probs`, e.g. `prob("s5", "entailment")`."""
        node: Any = self.probs
        for key in path:
            if not isinstance(node, dict):
                return None
            node = node.get(key)
        return _opt_float(node)


@dataclass(frozen=True)
class PredSpan:
    """A predicted S2 span."""

    tag: str
    start: int
    end: int
    text: str | None = None


@dataclass(frozen=True)
class SpanRow:
    """One row of `per_span.jsonl`: the spans S2 predicted in one chunk."""

    ref_id: str | None
    chunk_key: str
    lang: str | None
    spans: tuple[PredSpan, ...]


@dataclass(frozen=True)
class ChunkRow:
    """One row of `per_chunk.jsonl`."""

    ref_id: str
    chunk_key: str
    lang: str | None
    retrieval_score: float | None
    rerank_score: float | None
    sources: tuple[str, ...]
    #: 1-based rank among fused candidates, before rerank; `None` = not retrieved.
    candidate_rank: int | None
    #: 1-based rank after rerank; `None` = not among the reranked candidates.
    rank: int | None
    p_relevant: float | None


@dataclass(frozen=True)
class ErRow:
    """One row of `er.jsonl`."""

    pair_id: str
    decision: str
    score: float | None
    auto: bool


@dataclass(frozen=True)
class ItemRow:
    """One row of `per_item.jsonl`: stage outputs forced onto a reference item."""

    ref_claim_id: str
    p_relevant: float | None
    claim_type: str | None
    p_type: float | None
    polarity: str | None
    subject: str | None
    p_yes: float | None
    s5_label: str | None
    p_entail: float | None


@dataclass(frozen=True)
class TeacherItem:
    """One row of `teacher_items.jsonl`.

    `stage` is `s1`, `s2`, `s3`, `s3_polarity`, `s4` or `s5`. Labels are the
    stage's label strings (`relevant` / `not_relevant`; a claim type or
    `none`; a polarity; `yes` / `no` / `cannot_tell`; a verdict). S2 rows
    carry span lists instead.
    """

    item_id: str
    stage: str
    lang: str | None
    stream: str | None
    holdout: bool
    chunk_key: str | None
    ref_id: str | None
    teacher: str | None
    student: str | None
    click: str | None
    teacher_spans: tuple[PredSpan, ...] | None
    student_spans: tuple[PredSpan, ...] | None
    click_spans: tuple[PredSpan, ...] | None
    student_p: float | None
    namesake: bool


@dataclass
class Run:
    """A loaded run directory."""

    path: Path
    meta: RunMeta
    bands: list[BandRow] = field(default_factory=list)
    claims: list[ClaimRow] = field(default_factory=list)
    spans: list[SpanRow] = field(default_factory=list)
    chunks: list[ChunkRow] = field(default_factory=list)
    er: list[ErRow] = field(default_factory=list)
    items: dict[str, ItemRow] = field(default_factory=dict)
    teacher_items: list[TeacherItem] = field(default_factory=list)
    loop: dict[str, Any] = field(default_factory=dict)
    #: Names of the files that were present.
    present: set[str] = field(default_factory=set)
    warnings: list[str] = field(default_factory=list)

    def has(self, name: str) -> bool:
        """Whether a run file was present."""
        return name in self.present

    def band_index(self) -> dict[str, BandRow]:
        """`ref_id → row`."""
        return {b.ref_id: b for b in self.bands}

    def claims_by_band(self) -> dict[str, list[ClaimRow]]:
        """Candidate claims grouped by `ref_id`."""
        out: dict[str, list[ClaimRow]] = {}
        for claim in self.claims:
            out.setdefault(claim.ref_id, []).append(claim)
        return out

    def raw_band_rows(self) -> dict[str, dict[str, Any]]:
        """The untouched JSON of `per_band.jsonl`, for the "in full" listings."""
        rows = read_jsonl_optional(self.path / PER_BAND) or []
        return {str(r.get("ref_id")): r for r in rows}


# ---------------------------------------------------------------------------
# parsing
# ---------------------------------------------------------------------------


def _parse_meta(raw: Any, path: Path) -> RunMeta:
    if not isinstance(raw, dict):
        raise DataError(f"{path}: run.json must be an object")
    run_id = raw.get("run_id")
    if not isinstance(run_id, str) or not run_id:
        raise DataError(f"{path}: run.json has no run_id")
    split = raw.get("split")
    if not isinstance(split, str) or not split:
        raise DataError(f"{path}: run.json has no split")
    candidate = raw.get("candidate")
    if isinstance(candidate, dict):
        stage, version = candidate.get("stage"), candidate.get("version")
        if isinstance(version, str) and "@" in version:
            candidate = version
        elif isinstance(stage, str) and isinstance(version, str):
            candidate = f"{stage}@{version}"
        else:
            candidate = None
    models = raw.get("models")
    if not isinstance(models, dict):
        models = _dict(raw.get("models.json"))
    return RunMeta(
        run_id=run_id,
        started_at=_opt_str(raw.get("started_at") or raw.get("started")),
        finished_at=_opt_str(raw.get("finished_at") or raw.get("finished")),
        reference=_opt_str(raw.get("reference")),
        gate_mode=_opt_str(raw.get("gate_mode")),
        split=split,
        corpus_id=_opt_str(raw.get("corpus_id")),
        provider=_opt_str(raw.get("provider")),
        stages=str(raw.get("stages") or "all"),
        models=models,
        candidate=_opt_str(candidate),
        baseline_run_id=_opt_str(raw.get("baseline_run_id") or raw.get("baseline")),
        git_commit=_opt_str(raw.get("git_commit")),
        config_hash=_opt_str(raw.get("config_hash")),
        seeds=_dict(raw.get("seeds")),
        clock=_opt_str(raw.get("clock")),
        thresholds=_dict(raw.get("thresholds")),
        counters=_dict(raw.get("counters")),
        raw=raw,
    )


def _tier(value: Any) -> int | None:
    tier = _opt_int(value)
    return tier if tier in C.TIERS else None


def _parse_band(row: dict[str, Any], where: str) -> BandRow:
    ref_id = row.get("ref_id")
    if not isinstance(ref_id, str) or not ref_id:
        raise DataError(f"{where}: missing ref_id")
    check = row.get("summary_check")
    return BandRow(
        ref_id=ref_id,
        entity_id=_opt_str(row.get("entity_id")),
        split=_opt_str(row.get("split")),
        reviewed_tier=_tier(row.get("reviewed_tier")),
        predicted_tier=_tier(row.get("predicted_tier")),
        model_tier=_tier(row.get("model_tier")),
        score=_opt_float(row.get("score")),
        confidence=_opt_float(row.get("confidence")),
        features=_dict(row.get("features")),
        rule_trace=_dict(row.get("rule_trace")),
        coverage=_dict(row.get("coverage")),
        stats=_dict(row.get("stats")),
        summary=_opt_str(row.get("summary")),
        summary_check=check if isinstance(check, dict) else None,
        weak_expected=_opt_str(row.get("weak_expected")),
        error=_opt_str(row.get("error")),
    )


def _parse_claim(row: dict[str, Any], where: str) -> ClaimRow:
    ref_id = row.get("ref_id")
    dedup_key = row.get("dedup_key")
    if not isinstance(ref_id, str) or not isinstance(dedup_key, str):
        raise DataError(f"{where}: ref_id and dedup_key are required")
    start, end = _opt_int(row.get("quote_start")), _opt_int(row.get("quote_end"))
    if start is None or end is None or end <= start:
        raise DataError(f"{where}: invalid quote offsets")
    verdict = _opt_str(row.get("verdict"))
    usable = _opt_bool(row.get("usable"))
    if usable is None:
        # No review happens in an eval run, so `usable_claim` reduces to this.
        usable = verdict == "supported"
    return ClaimRow(
        ref_id=ref_id,
        claim_id=_opt_str(row.get("claim_id")),
        dedup_key=dedup_key,
        claim_type=str(row.get("claim_type") or ""),
        polarity=_opt_str(row.get("polarity")),
        content_hash=str(row.get("content_hash") or ""),
        chunk_key=_opt_str(row.get("chunk_key")),
        quote_start=start,
        quote_end=end,
        quote=_opt_str(row.get("quote")),
        lang=_opt_str(row.get("lang")),
        probs=_dict(row.get("probs")),
        subject=_opt_str(row.get("subject")),
        verdict=verdict,
        usable=usable,
        used_in_assessment=bool(row.get("used_in_assessment", False)),
        role=_opt_str(row.get("role")),
        model_versions=_dict(row.get("model_versions")),
        quote_ok=_opt_bool(row.get("quote_ok")),
        snapshot_ok=_opt_bool(row.get("snapshot_ok")),
        translation_cosine=_opt_float(row.get("translation_cosine")),
        raw=row,
    )


def parse_spans(raw: Any, where: str) -> tuple[PredSpan, ...]:
    """Parses a list of `{tag, start, end[, text]}` objects."""
    if raw is None:
        return ()
    if not isinstance(raw, list):
        raise DataError(f"{where}: spans must be a list")
    spans: list[PredSpan] = []
    for entry in raw:
        if not isinstance(entry, dict):
            raise DataError(f"{where}: each span must be an object")
        tag = entry.get("tag")
        start, end = _opt_int(entry.get("start")), _opt_int(entry.get("end"))
        if not isinstance(tag, str) or start is None or end is None or start < 0 or end <= start:
            raise DataError(f"{where}: invalid span {entry!r}")
        spans.append(PredSpan(tag, start, end, _opt_str(entry.get("text"))))
    return tuple(spans)


def _parse_span_row(row: dict[str, Any], where: str) -> SpanRow:
    chunk_key = row.get("chunk_key")
    if not isinstance(chunk_key, str) or not chunk_key:
        raise DataError(f"{where}: missing chunk_key")
    return SpanRow(
        ref_id=_opt_str(row.get("ref_id")),
        chunk_key=chunk_key,
        lang=_opt_str(row.get("lang")),
        spans=parse_spans(row.get("spans"), where),
    )


def _parse_chunk(row: dict[str, Any], where: str) -> ChunkRow:
    ref_id, chunk_key = row.get("ref_id"), row.get("chunk_key")
    if not isinstance(ref_id, str) or not isinstance(chunk_key, str):
        raise DataError(f"{where}: ref_id and chunk_key are required")
    sources = row.get("sources")
    return ChunkRow(
        ref_id=ref_id,
        chunk_key=chunk_key,
        lang=_opt_str(row.get("lang")),
        retrieval_score=_opt_float(row.get("retrieval_score")),
        rerank_score=_opt_float(row.get("rerank_score")),
        sources=tuple(str(s) for s in sources) if isinstance(sources, list) else (),
        candidate_rank=_opt_int(row.get("candidate_rank")),
        rank=_opt_int(row.get("rank")),
        p_relevant=_opt_float(row.get("p_relevant")),
    )


_ER_DECISIONS = {
    "same": "same",
    "merge": "same",
    "merged": "same",
    "different": "different",
    "distinct": "different",
    "keep_separate": "different",
    "defer": "defer",
    "deferred": "defer",
    "queue": "defer",
    "pending": "defer",
}


def _parse_er(row: dict[str, Any], where: str) -> ErRow:
    pair_id = row.get("pair_id")
    decision = _ER_DECISIONS.get(str(row.get("decision")))
    if not isinstance(pair_id, str) or decision is None:
        raise DataError(f"{where}: pair_id and a known decision are required")
    return ErRow(
        pair_id=pair_id,
        decision=decision,
        score=_opt_float(row.get("score")),
        auto=bool(row.get("auto", False)),
    )


def _parse_item(row: dict[str, Any], where: str) -> ItemRow:
    ref_claim_id = row.get("ref_claim_id")
    if not isinstance(ref_claim_id, str) or not ref_claim_id:
        raise DataError(f"{where}: missing ref_claim_id")
    s3, s4, s5 = _dict(row.get("s3")), _dict(row.get("s4")), _dict(row.get("s5"))
    return ItemRow(
        ref_claim_id=ref_claim_id,
        p_relevant=_opt_float(row.get("p_relevant")),
        claim_type=_opt_str(s3.get("claim_type")),
        p_type=_opt_float(s3.get("p")),
        polarity=_opt_str(s3.get("polarity")),
        subject=_opt_str(s4.get("label")),
        p_yes=_opt_float(s4.get("p_yes")),
        s5_label=_opt_str(s5.get("label")),
        p_entail=_opt_float(s5.get("p_entail")),
    )


def _parse_teacher_item(row: dict[str, Any], where: str) -> TeacherItem:
    item_id, stage = row.get("item_id"), row.get("stage")
    if not isinstance(item_id, str) or not isinstance(stage, str):
        raise DataError(f"{where}: item_id and stage are required")

    def spans(key: str) -> tuple[PredSpan, ...] | None:
        return parse_spans(row[key], where) if isinstance(row.get(key), list) else None

    return TeacherItem(
        item_id=item_id,
        stage=stage,
        lang=_opt_str(row.get("lang")),
        stream=_opt_str(row.get("stream")),
        holdout=bool(row.get("holdout", False)),
        chunk_key=_opt_str(row.get("chunk_key")),
        ref_id=_opt_str(row.get("ref_id")),
        teacher=_opt_str(row.get("teacher")),
        student=_opt_str(row.get("student")),
        click=_opt_str(row.get("click")),
        teacher_spans=spans("teacher_spans"),
        student_spans=spans("student_spans"),
        click_spans=spans("click_spans"),
        student_p=_opt_float(row.get("student_p")),
        namesake=bool(row.get("namesake", False)),
    )


def load_run(path: Path | str) -> Run:
    """Loads a run directory. Raises `DataError` on a malformed file."""
    root = Path(path)
    if not root.is_dir():
        raise DataError(f"{root}: run directory not found")
    meta = _parse_meta(read_json(root / RUN_FILE), root / RUN_FILE)
    run = Run(path=root, meta=meta, present={RUN_FILE})

    def load(name: str) -> list[dict[str, Any]] | None:
        rows = read_jsonl_optional(root / name)
        if rows is not None:
            run.present.add(name)
        return rows

    rows = load(PER_BAND)
    if rows is not None:
        run.bands = [_parse_band(r, f"{PER_BAND}:{i}") for i, r in enumerate(rows, start=1)]
        seen: set[str] = set()
        for band in run.bands:
            if band.ref_id in seen:
                raise DataError(f"{root / PER_BAND}: ref_id {band.ref_id} appears twice")
            seen.add(band.ref_id)
    rows = load(PER_BAND_OOF)
    if rows is not None and run.bands:
        oof = {
            b.ref_id: b
            for b in (_parse_band(r, f"{PER_BAND_OOF}:{i}") for i, r in enumerate(rows, start=1))
        }
        replaced = 0
        merged: list[BandRow] = []
        for band in run.bands:
            other = oof.get(band.ref_id)
            if other is not None and band.split == "train" and not band.errored:
                # Out-of-fold scorer output replaces the in-sample one for
                # train-split bands (metrics.md, "Pooled false-positive estimate").
                merged.append(
                    replace(
                        band,
                        predicted_tier=other.predicted_tier,
                        model_tier=other.model_tier,
                        score=other.score,
                        confidence=other.confidence
                        if other.confidence is not None
                        else band.confidence,
                        rule_trace=other.rule_trace or band.rule_trace,
                        oof=True,
                    )
                )
                replaced += 1
            else:
                merged.append(band)
        run.bands = merged
        if replaced:
            run.warnings.append(
                f"{replaced} train-split band(s) use out-of-fold scorer output ({PER_BAND_OOF})"
            )
    rows = load(PER_CLAIM)
    if rows is not None:
        run.claims = [_parse_claim(r, f"{PER_CLAIM}:{i}") for i, r in enumerate(rows, start=1)]
    rows = load(PER_SPAN)
    if rows is not None:
        run.spans = [_parse_span_row(r, f"{PER_SPAN}:{i}") for i, r in enumerate(rows, start=1)]
    rows = load(PER_CHUNK)
    if rows is not None:
        run.chunks = [_parse_chunk(r, f"{PER_CHUNK}:{i}") for i, r in enumerate(rows, start=1)]
    rows = load(ER_FILE)
    if rows is not None:
        run.er = [_parse_er(r, f"{ER_FILE}:{i}") for i, r in enumerate(rows, start=1)]
    rows = load(PER_ITEM)
    if rows is not None:
        run.items = {
            item.ref_claim_id: item
            for item in (_parse_item(r, f"{PER_ITEM}:{i}") for i, r in enumerate(rows, start=1))
        }
    rows = load(TEACHER_ITEMS)
    if rows is not None:
        run.teacher_items = [
            _parse_teacher_item(r, f"{TEACHER_ITEMS}:{i}") for i, r in enumerate(rows, start=1)
        ]
    if (root / LOOP_FILE).exists():
        loaded = read_json(root / LOOP_FILE)
        if isinstance(loaded, dict):
            run.loop = loaded
            run.present.add(LOOP_FILE)

    if meta.provider is not None and meta.provider not in C.PROVIDERS:
        run.warnings.append(f"run.json: unknown provider {meta.provider!r}")
    if not meta.seeds:
        run.warnings.append("run.json records no seeds; bootstrap uses the default seed")
    if meta.clock is None:
        run.warnings.append("run.json records no fixed clock (`clock`)")
    return run
