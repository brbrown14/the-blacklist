"""The reference set: file formats, loader, validation, splits, coverage.

Specified in docs/07-evaluation-gold-set/gold-set-spec.md. A snapshot is an
immutable directory written by `bb-cli eval export-reference`:

    r2027-03-07/
      bands.jsonl      band-level items (one row per click; the latest is live)
      claims.jsonl     claim-level items
      er_pairs.jsonl   entity-resolution pairs
      splits.json      copy of ref_group / ref_group_member, CI subset, links
      manifest.json    counts, gate mode, sha256 of each file

The loader never raises on a content fault: it collects `Issue`s so that the
validator can print every problem at once. `load_reference(..., strict=True)`
raises `ReferenceError_` when any issue is an error.
"""

from __future__ import annotations

import hashlib
import unicodedata
from collections import Counter, defaultdict
from collections.abc import Iterable, Mapping
from dataclasses import dataclass, field, replace
from datetime import date
from pathlib import Path
from typing import Any

from blacklist_eval import constants as C
from blacklist_eval.jsonio import DataError, read_json, read_jsonl, sha256_file

BANDS_FILE = "bands.jsonl"
CLAIMS_FILE = "claims.jsonl"
PAIRS_FILE = "er_pairs.jsonl"
SPLITS_FILE = "splits.json"
MANIFEST_FILE = "manifest.json"
HASHED_FILES = (BANDS_FILE, CLAIMS_FILE, PAIRS_FILE, SPLITS_FILE)


class ReferenceError_(Exception):
    """The snapshot has validation errors (strict loading)."""

    def __init__(self, issues: list[Issue]) -> None:
        self.issues = issues
        lines = "\n".join(f"  - {i.render()}" for i in issues if i.level == "error")
        super().__init__(f"reference snapshot is invalid:\n{lines}")


@dataclass(frozen=True)
class Issue:
    """One validation finding."""

    level: str  # "error" | "warning"
    code: str
    where: str
    message: str

    def render(self) -> str:
        """`[level] code where: message`."""
        return f"[{self.level}] {self.code} {self.where}: {self.message}"


@dataclass(frozen=True)
class BandItem:
    """One band-level reference item (a click on a tier)."""

    ref_id: str
    ids: Mapping[str, str]
    name: str
    country: str | None
    begin_year: int | None
    tier: int
    system_tier: int | None
    origin: str
    hard_negative: str | None
    basis: tuple[str, ...]
    as_of: date | None
    review_action_id: str | None
    superseded_by: str | None
    group: str
    split: str
    note: str
    inconsistent: bool
    n_docs: int | None

    @property
    def serious(self) -> bool:
        """Reviewed tier is T3 or T4."""
        return self.tier in C.SERIOUS

    @property
    def live(self) -> bool:
        """Not superseded by a later click."""
        return self.superseded_by is None


@dataclass(frozen=True)
class TaggedSpan:
    """A byte span with an S2 tag."""

    tag: str
    start: int
    end: int


@dataclass(frozen=True)
class ClaimItem:
    """One claim-level reference item (a claim click)."""

    ref_claim_id: str
    ref_id: str
    content_hash: str
    chunk_key: str
    quote_start: int
    quote_end: int
    quote: str
    claim_type: str
    polarity: str | None
    subject: str
    verdict: str
    shown: Mapping[str, Any]
    origin: str
    reason_code: str | None
    model_versions: Mapping[str, str]
    lang: str
    as_of: date | None
    superseded_by: str | None
    #: Extra tagged spans the item carries (SPEAKER, REL_ENTITY, DATE), if any.
    spans: tuple[TaggedSpan, ...] = ()
    #: The console's "translation wrong" flag, when it was offered.
    translation_flagged: bool | None = None

    @property
    def live(self) -> bool:
        """Not superseded by a later click."""
        return self.superseded_by is None

    @property
    def has_model_label(self) -> bool:
        """False for rejections whose reason is not a model error."""
        return self.reason_code not in C.NO_MODEL_LABEL_REASONS

    @property
    def approved(self) -> bool:
        """The owner approved the claim as shown or as corrected."""
        return (
            self.has_model_label
            and self.verdict == "supported"
            and self.subject == "yes"
            and self.claim_type != C.S3_NONE
        )

    @property
    def is_trap(self) -> bool:
        """`subject = "no"`: the span is about someone else."""
        return self.has_model_label and self.subject == "no"

    @property
    def s5_label(self) -> bool | None:
        """Entailment label for S5: True, False, or None when the click says
        nothing about entailment (wrong subject, satire, no model label)."""
        if not self.has_model_label or self.subject != "yes" or self.claim_type == C.S3_NONE:
            return None
        if self.verdict == "supported":
            return True
        if self.verdict == "unsupported":
            return False
        return None

    @property
    def evidence_span(self) -> TaggedSpan:
        """The quote as an `EVIDENCE` span, trimmed of surrounding whitespace."""
        start, end = trim_span(self.quote_start, self.quote_end, self.quote)
        return TaggedSpan("EVIDENCE", start, end)


@dataclass(frozen=True)
class ErPair:
    """One entity-resolution pair from a merge-queue decision or a split."""

    pair_id: str
    a: Mapping[str, str]
    b: Mapping[str, str]
    label: str
    category: str
    origin: str
    as_of: date | None


@dataclass(frozen=True)
class Group:
    """A split group (`ref_group` row with its members)."""

    id: str
    members: tuple[str, ...]
    split: str
    assigned: date | None


@dataclass(frozen=True)
class Splits:
    """`splits.json`."""

    snapshot: str
    seed: int | None
    groups: Mapping[str, Group]
    ci: tuple[str, ...]
    ci_version: int | None
    cross_split_links: tuple[Mapping[str, Any], ...]
    counts: Mapping[str, Any]

    def member_index(self) -> dict[str, str]:
        """`ref_id → group id` (the first group wins; duplicates are reported
        by the validator)."""
        index: dict[str, str] = {}
        for group in self.groups.values():
            for member in group.members:
                index.setdefault(member, group.id)
        return index


@dataclass
class ReferenceSet:
    """A loaded reference snapshot."""

    path: Path
    snapshot: str
    bands_all: list[BandItem]
    claims_all: list[ClaimItem]
    pairs: list[ErPair]
    splits: Splits
    manifest: dict[str, Any]
    issues: list[Issue] = field(default_factory=list)

    # -- issues ------------------------------------------------------------

    @property
    def errors(self) -> list[Issue]:
        """Issues that make the snapshot unusable."""
        return [i for i in self.issues if i.level == "error"]

    @property
    def warnings(self) -> list[Issue]:
        """Issues that are reported but do not block (leakage, shortfalls)."""
        return [i for i in self.issues if i.level == "warning"]

    # -- bands -------------------------------------------------------------

    def live_bands(self) -> dict[str, BandItem]:
        """Latest click per band (`superseded_by` is null), keyed by `ref_id`."""
        out: dict[str, BandItem] = {}
        for band in self.bands_all:
            if band.live:
                out.setdefault(band.ref_id, band)
        return out

    def inconsistent_ref_ids(self) -> set[str]:
        """Bands excluded from the hard gates until the owner settles them."""
        return {b.ref_id for b in self.live_bands().values() if b.inconsistent}

    def gated_bands(self) -> dict[str, BandItem]:
        """Live bands that are not inconsistent: what gated metrics use."""
        return {k: b for k, b in self.live_bands().items() if not b.inconsistent}

    def bands_for_run_split(self, run_split: str) -> dict[str, BandItem]:
        """Gated bands a run on `run_split` is expected to cover.

        `run_split` is `train`, `val`, `test`, `ci`, `all`, or a comma-separated
        list of the first three.
        """
        gated = self.gated_bands()
        if run_split == "all":
            return gated
        if run_split == "ci":
            ci = set(self.splits.ci)
            return {k: b for k, b in gated.items() if k in ci}
        wanted = {s.strip() for s in run_split.split(",") if s.strip()}
        unknown = wanted - set(C.SPLITS)
        if unknown:
            raise ValueError(f"unknown split(s): {sorted(unknown)}")
        return {k: b for k, b in gated.items() if b.split in wanted}

    def linked_ref_ids(self) -> set[str]:
        """Bands named in a cross-split link (leakage warning)."""
        linked: set[str] = set()
        for link in self.splits.cross_split_links:
            for key in ("a", "b"):
                value = link.get(key)
                if isinstance(value, str):
                    linked.add(value)
        return linked

    def namesake_groups(self) -> set[str]:
        """Groups that contain an `hn_namesake` band."""
        return {b.group for b in self.live_bands().values() if b.hard_negative == "hn_namesake"}

    # -- claims ------------------------------------------------------------

    def live_claims(self) -> list[ClaimItem]:
        """Latest click per claim item, for bands that are gated."""
        gated = self.gated_bands()
        return [c for c in self.claims_all if c.live and c.ref_id in gated]

    def claims_by_band(self) -> dict[str, list[ClaimItem]]:
        """Live claim items grouped by `ref_id`."""
        out: dict[str, list[ClaimItem]] = defaultdict(list)
        for claim in self.live_claims():
            out[claim.ref_id].append(claim)
        return dict(out)

    # -- gate mode -----------------------------------------------------------

    def test_counts(self) -> tuple[int, int]:
        """`(serious, non_serious)` reviewed bands in the test split."""
        test = [b for b in self.gated_bands().values() if b.split == "test"]
        serious = sum(1 for b in test if b.serious)
        return (serious, len(test) - serious)

    def gate_mode(
        self, min_serious: int = C.MIN_REFERENCE_SERIOUS, min_other: int = C.MIN_REFERENCE_OTHER
    ) -> str:
        """`reviewed` when the test split holds both minimums, else `provisional`."""
        serious, other = self.test_counts()
        if serious >= min_serious and other >= min_other:
            return C.MODE_REVIEWED
        return C.MODE_PROVISIONAL


# ---------------------------------------------------------------------------
# helpers
# ---------------------------------------------------------------------------


def trim_span(start: int, end: int, text: str | None) -> tuple[int, int]:
    """Shrinks a byte span so that it excludes leading and trailing whitespace
    of `text` (the span's own text). Without the text the span is unchanged."""
    if not text:
        return (start, end)
    lead = len(text) - len(text.lstrip())
    trail = len(text) - len(text.rstrip())
    new_start = start + len(text[:lead].encode("utf-8"))
    new_end = end - (len(text[len(text) - trail :].encode("utf-8")) if trail else 0)
    if new_end <= new_start:
        return (start, end)
    return (new_start, new_end)


def seeded_split(first_ref_id: str, seed: int) -> str:
    """Reference implementation of the seeded hash that places a new group.

    `u = first 8 bytes of sha256("<seed>:<ref_id>")` as a fraction of 2^64;
    `u < 0.6` → train, `u < 0.8` → val, else test. The database
    (`ref_group`) is the truth; this function exists so that fixtures and
    checks have one documented rule.
    """
    digest = hashlib.sha256(f"{seed}:{first_ref_id}".encode()).digest()
    u = int.from_bytes(digest[:8], "big") / 2.0**64
    if u < C.SPLIT_TARGET_SHARE["train"]:
        return "train"
    if u < C.SPLIT_TARGET_SHARE["train"] + C.SPLIT_TARGET_SHARE["val"]:
        return "val"
    return "test"


def assign_new_group(
    first_ref_id: str,
    seed: int,
    *,
    contains_serious: bool,
    serious_counts: Mapping[str, int],
    size: int = 1,
) -> str:
    """Split of a **new** group (gold-set-spec.md, "Splits", rules 2 and 5).

    A group larger than 25 goes to train. Otherwise the seeded hash decides,
    with one correction: when a split's share of serious bands is more than 5
    points under its target, the next new group containing a serious band goes
    to the split that is furthest under.
    """
    if size > C.MAX_GROUP_SIZE_OUTSIDE_TRAIN:
        return "train"
    if contains_serious:
        total = sum(serious_counts.get(s, 0) for s in C.SPLITS)
        if total > 0:
            deficit = {
                s: C.SPLIT_TARGET_SHARE[s] - serious_counts.get(s, 0) / total for s in C.SPLITS
            }
            worst = max(C.SPLITS, key=lambda s: deficit[s])
            if deficit[worst] > 0.05:
                return worst
    return seeded_split(first_ref_id, seed)


def _parse_date(value: Any) -> date | None:
    if not isinstance(value, str) or not value:
        return None
    try:
        return date.fromisoformat(value[:10])
    except ValueError:
        return None


def _opt_str(value: Any) -> str | None:
    return value if isinstance(value, str) and value else None


def _opt_int(value: Any) -> int | None:
    if isinstance(value, bool):
        return None
    return value if isinstance(value, int) else None


def is_non_latin(name: str) -> bool:
    """Whether a name contains a letter outside the Latin script."""
    for ch in name:
        if ch.isalpha() and not unicodedata.name(ch, "LATIN").startswith("LATIN"):
            return True
    return False


# ---------------------------------------------------------------------------
# parsing
# ---------------------------------------------------------------------------


class _Collector:
    def __init__(self) -> None:
        self.issues: list[Issue] = []

    def error(self, code: str, where: str, message: str) -> None:
        self.issues.append(Issue("error", code, where, message))

    def warn(self, code: str, where: str, message: str) -> None:
        self.issues.append(Issue("warning", code, where, message))


def _parse_band(row: dict[str, Any], where: str, out: _Collector) -> BandItem | None:
    ref_id = row.get("ref_id")
    if not isinstance(ref_id, str) or not ref_id:
        out.error("band.ref_id", where, "missing ref_id")
        return None
    where = f"{where} ({ref_id})"

    ids_raw = row.get("ids")
    ids: dict[str, str] = {}
    if isinstance(ids_raw, dict):
        ids = {str(k): str(v) for k, v in ids_raw.items() if v not in (None, "")}
    if not any(source in ids for source in C.EXTERNAL_ID_SOURCES):
        out.error(
            "band.ids", where, f"at least one of {', '.join(C.EXTERNAL_ID_SOURCES)} is required"
        )
    else:
        preferred = next(s for s in C.EXTERNAL_ID_SOURCES if s in ids)
        expected = f"b-{preferred}-{ids[preferred]}"
        if ref_id != expected and not any(
            ref_id == f"b-{s}-{ids[s]}" for s in C.EXTERNAL_ID_SOURCES if s in ids
        ):
            out.warn(
                "band.ref_id_form",
                where,
                f"ref_id is not derived from an external ID (expected e.g. {expected})",
            )

    tier = row.get("tier")
    if isinstance(tier, bool) or not isinstance(tier, int) or tier not in C.TIERS:
        out.error("band.tier", where, f"tier must be an integer 0–4, got {tier!r}")
        return None
    system_tier = row.get("system_tier")
    if system_tier is not None and (
        isinstance(system_tier, bool)
        or not isinstance(system_tier, int)
        or system_tier not in C.TIERS
    ):
        out.error(
            "band.system_tier", where, f"system_tier must be 0–4 or null, got {system_tier!r}"
        )
        system_tier = None

    origin = row.get("origin")
    if origin not in C.BAND_ORIGINS:
        out.error("band.origin", where, f"unknown origin {origin!r}")
        origin = str(origin)

    hard_negative = _opt_str(row.get("hard_negative"))
    if hard_negative is not None:
        if hard_negative not in C.HN_CATEGORIES:
            out.error("band.hard_negative", where, f"unknown category {hard_negative!r}")
        elif tier in C.SERIOUS:
            out.error(
                "band.hard_negative_serious",
                where,
                "a band rated T3/T4 is a positive, not a hard negative",
            )
        elif tier == 1:
            out.warn("band.hard_negative_t1", where, "hard negatives are expected at T0 or T2")

    basis_raw = row.get("basis") or []
    basis: tuple[str, ...] = ()
    if not isinstance(basis_raw, list):
        out.error("band.basis", where, "basis must be a list of claim types")
    else:
        basis = tuple(str(b) for b in basis_raw)
        bad = [b for b in basis if b not in C.CLAIM_TYPES]
        if bad:
            out.error("band.basis", where, f"unknown claim type(s) in basis: {bad}")

    as_of = _parse_date(row.get("as_of"))
    if as_of is None:
        out.error("band.as_of", where, f"as_of must be an ISO date, got {row.get('as_of')!r}")

    group = row.get("group")
    split = row.get("split")
    if not isinstance(group, str) or not group:
        out.error("band.group", where, "missing group")
        group = ""
    if split not in C.SPLITS:
        out.error("band.split", where, f"split must be one of {C.SPLITS}, got {split!r}")
        split = str(split)

    name = row.get("name")
    if not isinstance(name, str) or not name:
        out.error("band.name", where, "missing name")
        name = ""

    return BandItem(
        ref_id=ref_id,
        ids=ids,
        name=name,
        country=_opt_str(row.get("country")),
        begin_year=_opt_int(row.get("begin_year")),
        tier=tier,
        system_tier=system_tier,
        origin=origin,
        hard_negative=hard_negative,
        basis=basis,
        as_of=as_of,
        review_action_id=_opt_str(row.get("review_action_id")),
        superseded_by=_opt_str(row.get("superseded_by")),
        group=group,
        split=split,
        note=str(row.get("note") or ""),
        inconsistent=bool(row.get("inconsistent", False)),
        n_docs=_opt_int(row.get("n_docs")),
    )


def _parse_spans(raw: Any, where: str, out: _Collector) -> tuple[TaggedSpan, ...]:
    if raw is None:
        return ()
    if not isinstance(raw, list):
        out.error("claim.spans", where, "spans must be a list")
        return ()
    spans: list[TaggedSpan] = []
    for entry in raw:
        if not isinstance(entry, dict):
            out.error("claim.spans", where, "each span must be an object")
            continue
        tag, start, end = entry.get("tag"), entry.get("start"), entry.get("end")
        if (
            tag not in C.SPAN_TAGS
            or not isinstance(start, int)
            or not isinstance(end, int)
            or start < 0
            or end <= start
        ):
            out.error("claim.spans", where, f"invalid span {entry!r}")
            continue
        spans.append(TaggedSpan(tag, start, end))
    return tuple(spans)


def _parse_claim(row: dict[str, Any], where: str, out: _Collector) -> ClaimItem | None:
    ref_claim_id = row.get("ref_claim_id")
    if not isinstance(ref_claim_id, str) or not ref_claim_id:
        out.error("claim.ref_claim_id", where, "missing ref_claim_id")
        return None
    where = f"{where} ({ref_claim_id})"
    ref_id = row.get("ref_id")
    if not isinstance(ref_id, str) or not ref_id:
        out.error("claim.ref_id", where, "missing ref_id")
        return None

    content_hash = row.get("content_hash")
    chunk_key = row.get("chunk_key")
    if not isinstance(content_hash, str) or not content_hash:
        out.error("claim.content_hash", where, "missing content_hash")
        content_hash = ""
    if not isinstance(chunk_key, str) or not chunk_key:
        out.error("claim.chunk_key", where, "missing chunk_key")
        chunk_key = ""
    elif content_hash and not chunk_key.startswith(content_hash + ":"):
        out.warn("claim.chunk_key_form", where, "chunk_key is expected to be '<content_hash>:<n>'")

    start, end, quote = row.get("quote_start"), row.get("quote_end"), row.get("quote")
    if (
        isinstance(start, bool)
        or isinstance(end, bool)
        or not isinstance(start, int)
        or not isinstance(end, int)
        or start < 0
        or end <= start
    ):
        out.error("claim.offsets", where, f"invalid byte offsets {start!r}..{end!r}")
        return None
    if not isinstance(quote, str) or not quote:
        out.error("claim.quote", where, "missing quote")
        quote = ""
    elif len(quote.encode("utf-8")) != end - start:
        out.error(
            "claim.quote_length",
            where,
            f"quote is {len(quote.encode('utf-8'))} bytes but the offsets span {end - start}",
        )

    claim_type = row.get("claim_type")
    if claim_type not in C.S3_CLASSES:
        out.error("claim.claim_type", where, f"unknown claim_type {claim_type!r}")
        claim_type = str(claim_type)
    polarity = row.get("polarity")
    if polarity is not None and polarity not in C.POLARITIES:
        out.error("claim.polarity", where, f"unknown polarity {polarity!r}")
        polarity = None
    subject = row.get("subject")
    if subject not in ("yes", "no"):
        out.error("claim.subject", where, f"subject must be 'yes' or 'no', got {subject!r}")
        subject = str(subject)
    verdict = row.get("verdict")
    if verdict not in C.VERDICTS:
        out.error("claim.verdict", where, f"unknown verdict {verdict!r}")
        verdict = str(verdict)
    reason_code = _opt_str(row.get("reason_code"))
    if reason_code is not None and reason_code not in C.REASON_CODES:
        out.error("claim.reason_code", where, f"unknown reason_code {reason_code!r}")
    if (subject == "no") != (verdict == "wrong_subject"):
        out.warn(
            "claim.subject_verdict",
            where,
            "subject = 'no' and verdict = 'wrong_subject' are expected together",
        )
    if reason_code == "wrong_subject" and subject != "no":
        out.error("claim.reason_subject", where, "reason_code wrong_subject needs subject = 'no'")

    lang = row.get("lang")
    if not isinstance(lang, str) or not lang:
        out.error("claim.lang", where, "missing lang")
        lang = "und"
    as_of = _parse_date(row.get("as_of"))
    if as_of is None:
        out.error("claim.as_of", where, f"as_of must be an ISO date, got {row.get('as_of')!r}")

    shown = row.get("shown")
    versions = row.get("model_versions")
    flagged = row.get("translation_flagged")
    return ClaimItem(
        ref_claim_id=ref_claim_id,
        ref_id=ref_id,
        content_hash=content_hash,
        chunk_key=chunk_key,
        quote_start=start,
        quote_end=end,
        quote=quote,
        claim_type=claim_type,
        polarity=polarity,
        subject=subject,
        verdict=verdict,
        shown=shown if isinstance(shown, dict) else {},
        origin=str(row.get("origin") or ""),
        reason_code=reason_code,
        model_versions={str(k): str(v) for k, v in versions.items()}
        if isinstance(versions, dict)
        else {},
        lang=lang,
        as_of=as_of,
        superseded_by=_opt_str(row.get("superseded_by")),
        spans=_parse_spans(row.get("spans"), where, out),
        translation_flagged=flagged if isinstance(flagged, bool) else None,
    )


def _parse_pair(row: dict[str, Any], where: str, out: _Collector) -> ErPair | None:
    pair_id = row.get("pair_id")
    if not isinstance(pair_id, str) or not pair_id:
        out.error("pair.pair_id", where, "missing pair_id")
        return None
    where = f"{where} ({pair_id})"
    sides: list[dict[str, str]] = []
    for key in ("a", "b"):
        side = row.get(key)
        if not isinstance(side, dict) or not side.get("source") or not side.get("id"):
            out.error("pair.side", where, f"'{key}' needs source and id")
            sides.append({})
        else:
            sides.append({"source": str(side["source"]), "id": str(side["id"])})
    label = row.get("label")
    if label not in C.ER_LABELS:
        out.error("pair.label", where, f"label must be one of {C.ER_LABELS}, got {label!r}")
        return None
    category = row.get("category")
    if category not in C.ER_CATEGORIES:
        out.error("pair.category", where, f"unknown category {category!r}")
        category = str(category)
    origin = row.get("origin")
    if origin not in C.ER_ORIGINS:
        out.error("pair.origin", where, f"unknown origin {origin!r}")
        origin = str(origin)
    if origin == "split_of_auto_merge" and label != "different":
        out.error(
            "pair.split_label", where, "a split of an automatic merge is labelled 'different'"
        )
    return ErPair(
        pair_id=pair_id,
        a=sides[0],
        b=sides[1],
        label=label,
        category=category,
        origin=origin,
        as_of=_parse_date(row.get("as_of")),
    )


def _parse_splits(raw: Any, where: str, out: _Collector) -> Splits:
    if not isinstance(raw, dict):
        out.error("splits.form", where, "splits.json must be an object")
        raw = {}
    groups: dict[str, Group] = {}
    groups_raw = raw.get("groups")
    if not isinstance(groups_raw, dict):
        out.error("splits.groups", where, "missing 'groups' object")
        groups_raw = {}
    for gid, entry in groups_raw.items():
        gwhere = f"{where} group {gid}"
        if not isinstance(entry, dict):
            out.error("splits.group", gwhere, "group must be an object")
            continue
        members = entry.get("members")
        if not isinstance(members, list) or not all(isinstance(m, str) for m in members):
            out.error("splits.members", gwhere, "members must be a list of ref_ids")
            members = []
        split = entry.get("split")
        if split not in C.SPLITS:
            out.error("splits.split", gwhere, f"split must be one of {C.SPLITS}, got {split!r}")
            split = str(split)
        groups[str(gid)] = Group(
            id=str(gid),
            members=tuple(members),
            split=split,
            assigned=_parse_date(entry.get("assigned")),
        )
    ci = raw.get("ci") or []
    if not isinstance(ci, list) or not all(isinstance(m, str) for m in ci):
        out.error("splits.ci", where, "'ci' must be a list of ref_ids")
        ci = []
    links = raw.get("cross_split_links") or []
    if not isinstance(links, list) or not all(isinstance(m, dict) for m in links):
        out.error("splits.links", where, "'cross_split_links' must be a list of objects")
        links = []
    seed = raw.get("seed")
    if isinstance(seed, bool) or not isinstance(seed, int):
        out.error(
            "splits.seed", where, "missing integer 'seed' (random draws must be reproducible)"
        )
        seed = None
    counts = raw.get("counts")
    return Splits(
        snapshot=str(raw.get("snapshot") or ""),
        seed=seed,
        groups=groups,
        ci=tuple(ci),
        ci_version=_opt_int(raw.get("ci_version")),
        cross_split_links=tuple(links),
        counts=counts if isinstance(counts, dict) else {},
    )


# ---------------------------------------------------------------------------
# cross-file validation
# ---------------------------------------------------------------------------


def _check_supersession(
    items: Iterable[tuple[str, str | None, str | None, str]], kind: str, out: _Collector
) -> None:
    """`items`: `(key, own id, superseded_by, where)`. A `superseded_by` must
    name another row of the same file, and each key has exactly one live row."""
    rows = list(items)
    known = {own for _, own, _, _ in rows if own}
    live = Counter(key for key, _, sup, _ in rows if sup is None)
    seen_keys = {key for key, _, _, _ in rows}
    for key, own, sup, where in rows:
        if sup is not None and sup not in known:
            out.error(
                f"{kind}.superseded_by",
                where,
                f"superseded_by {sup!r} does not name a row of this file",
            )
        if sup is not None and own is not None and sup == own:
            out.error(f"{kind}.superseded_by", where, "an item cannot supersede itself")
    for key in sorted(seen_keys):
        if live[key] == 0:
            out.error(f"{kind}.no_live_item", key, "every click is superseded; no latest item")
        elif live[key] > 1:
            out.error(
                f"{kind}.duplicate_live",
                key,
                f"{live[key]} live items; a later click must supersede the earlier one",
            )


def _mark_inconsistent(bands: list[BandItem]) -> list[BandItem]:
    """Marks a live band inconsistent when a blind re-show disagreed with the
    click it superseded (gold-set-spec.md, "Consistency"). An explicit
    `inconsistent` field from the export always wins."""
    by_action = {b.review_action_id: b for b in bands if b.review_action_id}
    previous: dict[str, list[BandItem]] = defaultdict(list)
    for band in bands:
        if band.superseded_by and band.superseded_by in by_action:
            previous[band.superseded_by].append(band)
    out: list[BandItem] = []
    for band in bands:
        if (
            band.live
            and not band.inconsistent
            and band.origin == "consistency_recheck"
            and band.review_action_id
            and any(p.tier != band.tier for p in previous.get(band.review_action_id, []))
        ):
            band = replace(band, inconsistent=True)
        out.append(band)
    return out


def _validate_splits(ref: ReferenceSet, out: _Collector) -> None:
    splits = ref.splits
    seen: dict[str, str] = {}
    for group in splits.groups.values():
        if not group.members:
            out.warn("splits.empty_group", group.id, "group has no members")
        if len(group.members) > C.MAX_GROUP_SIZE_OUTSIDE_TRAIN and group.split != "train":
            out.warn(
                "splits.large_group",
                group.id,
                f"{len(group.members)} bands in split {group.split}; a group larger than "
                f"{C.MAX_GROUP_SIZE_OUTSIDE_TRAIN} belongs in train (groups never move)",
            )
        for member in group.members:
            if member in seen and seen[member] != group.id:
                out.error(
                    "splits.multi_group",
                    member,
                    f"in groups {seen[member]} and {group.id}; one group per band",
                )
            seen[member] = group.id

    for band in ref.bands_all:
        group = splits.groups.get(band.group)
        if group is None:
            out.error(
                "band.group_unknown", band.ref_id, f"group {band.group!r} is not in splits.json"
            )
            continue
        if band.ref_id not in group.members:
            out.error(
                "band.group_member", band.ref_id, f"not listed among the members of {band.group}"
            )
        if band.split != group.split:
            out.error(
                "band.split_mismatch",
                band.ref_id,
                f"split {band.split!r} differs from its group's split {group.split!r}",
            )

    for ref_id in splits.ci:
        gid = seen.get(ref_id)
        if gid is None:
            out.error("splits.ci_unknown", ref_id, "CI-subset band is in no group")
        elif splits.groups[gid].split != "val":
            out.error(
                "splits.ci_split",
                ref_id,
                f"CI-subset band is in split {splits.groups[gid].split!r}; "
                "the CI subset is drawn from validation",
            )
    if len(set(splits.ci)) != len(splits.ci):
        out.error("splits.ci_duplicate", SPLITS_FILE, "the CI subset lists a band twice")
    if len(splits.ci) > C.CI_SUBSET_SIZE:
        out.warn(
            "splits.ci_size",
            SPLITS_FILE,
            f"CI subset has {len(splits.ci)} bands; the target is {C.CI_SUBSET_SIZE}",
        )

    # Leakage: links between groups that sit in different splits.
    crossing = 0
    for link in splits.cross_split_links:
        a, b = link.get("a"), link.get("b")
        ga = seen.get(a) if isinstance(a, str) else None
        gb = seen.get(b) if isinstance(b, str) else None
        if ga is None or gb is None:
            out.error("splits.link_unknown", f"{a} ↔ {b}", "cross-split link names an unknown band")
            continue
        if splits.groups[ga].split == splits.groups[gb].split:
            out.warn(
                "splits.link_same_split",
                f"{a} ↔ {b}",
                "listed as a cross-split link but both bands are in the same split",
            )
        else:
            crossing += 1
    if crossing:
        out.warn(
            "leakage.cross_split_links",
            SPLITS_FILE,
            f"{crossing} link(s) join bands in different splits; test metrics are also "
            "printed without the linked bands",
        )

    # Leakage: one evidence document about bands in two splits.
    live = ref.live_bands()
    doc_splits: dict[str, set[str]] = defaultdict(set)
    for claim in ref.claims_all:
        band = live.get(claim.ref_id)
        if band is not None and claim.content_hash:
            doc_splits[claim.content_hash].add(band.split)
    shared = sorted(h for h, s in doc_splits.items() if len(s) > 1)
    if shared:
        preview = ", ".join(h[:12] for h in shared[:5])
        out.warn(
            "leakage.shared_documents",
            CLAIMS_FILE,
            f"{len(shared)} evidence document(s) are about bands in two splits ({preview}"
            f"{', …' if len(shared) > 5 else ''})",
        )


def _validate_manifest(ref: ReferenceSet, out: _Collector) -> None:
    manifest = ref.manifest
    hashes = manifest.get("sha256")
    if not isinstance(hashes, dict):
        hashes = manifest.get("files") if isinstance(manifest.get("files"), dict) else None
    if not isinstance(hashes, dict):
        out.warn(
            "manifest.sha256", MANIFEST_FILE, "no 'sha256' object; file integrity was not checked"
        )
    else:
        for name in HASHED_FILES:
            expected = hashes.get(name)
            path = ref.path / name
            if not isinstance(expected, str):
                out.warn("manifest.sha256", name, "no hash recorded for this file")
            elif path.exists() and sha256_file(path) != expected.lower():
                out.error(
                    "manifest.sha256",
                    name,
                    "file content does not match the manifest (snapshots are immutable)",
                )
    declared = manifest.get("snapshot")
    if isinstance(declared, str) and declared != ref.snapshot:
        out.warn(
            "manifest.snapshot",
            MANIFEST_FILE,
            f"manifest says {declared!r}, directory is {ref.snapshot!r}",
        )
    mode = manifest.get("gate_mode")
    if mode is not None and mode != ref.gate_mode():
        out.warn(
            "manifest.gate_mode",
            MANIFEST_FILE,
            f"manifest says {mode!r}; the test split's counts give {ref.gate_mode()!r}",
        )
    if ref.splits.snapshot and ref.splits.snapshot != ref.snapshot:
        out.warn(
            "splits.snapshot",
            SPLITS_FILE,
            f"splits.json says {ref.splits.snapshot!r}, directory is {ref.snapshot!r}",
        )


def load_reference(path: Path | str, *, strict: bool = True) -> ReferenceSet:
    """Loads and validates a reference snapshot directory.

    With `strict` (the default) any validation error raises `ReferenceError_`;
    warnings (leakage, shortfalls) never raise. `strict=False` returns the set
    with `issues` filled, for the validator command.
    """
    root = Path(path)
    out = _Collector()
    if not root.is_dir():
        raise DataError(f"{root}: reference snapshot directory not found")

    def rows(name: str, required: bool) -> list[dict[str, Any]]:
        file = root / name
        if not file.exists():
            if required:
                out.error("file.missing", name, "required file is missing")
            return []
        try:
            return read_jsonl(file)
        except DataError as exc:
            out.error("file.parse", name, str(exc))
            return []

    bands: list[BandItem] = []
    for i, row in enumerate(rows(BANDS_FILE, True), start=1):
        item = _parse_band(row, f"{BANDS_FILE}:{i}", out)
        if item is not None:
            bands.append(item)
    claims: list[ClaimItem] = []
    for i, row in enumerate(rows(CLAIMS_FILE, True), start=1):
        claim = _parse_claim(row, f"{CLAIMS_FILE}:{i}", out)
        if claim is not None:
            claims.append(claim)
    pairs: list[ErPair] = []
    for i, row in enumerate(rows(PAIRS_FILE, False), start=1):
        pair = _parse_pair(row, f"{PAIRS_FILE}:{i}", out)
        if pair is not None:
            pairs.append(pair)

    splits_raw: Any = {}
    if (root / SPLITS_FILE).exists():
        try:
            splits_raw = read_json(root / SPLITS_FILE)
        except DataError as exc:
            out.error("file.parse", SPLITS_FILE, str(exc))
    else:
        out.error("file.missing", SPLITS_FILE, "required file is missing")
    splits = _parse_splits(splits_raw, SPLITS_FILE, out)

    manifest: dict[str, Any] = {}
    if (root / MANIFEST_FILE).exists():
        try:
            loaded = read_json(root / MANIFEST_FILE)
            if isinstance(loaded, dict):
                manifest = loaded
            else:
                out.error("file.parse", MANIFEST_FILE, "manifest.json must be an object")
        except DataError as exc:
            out.error("file.parse", MANIFEST_FILE, str(exc))
    else:
        out.error("file.missing", MANIFEST_FILE, "required file is missing")

    _check_supersession(
        ((b.ref_id, b.review_action_id, b.superseded_by, b.ref_id) for b in bands), "band", out
    )
    # A claim item is identified by its span; a later click on the same span
    # supersedes the earlier one.
    _check_supersession(
        (
            (
                f"{c.ref_id}|{c.content_hash}|{c.quote_start}|{c.quote_end}",
                c.ref_claim_id,
                c.superseded_by,
                c.ref_claim_id,
            )
            for c in claims
        ),
        "claim",
        out,
    )
    duplicate_ids = [k for k, n in Counter(c.ref_claim_id for c in claims).items() if n > 1]
    for dup in sorted(duplicate_ids):
        out.error("claim.duplicate_id", dup, "ref_claim_id is used twice")
    duplicate_pairs = [k for k, n in Counter(p.pair_id for p in pairs).items() if n > 1]
    for dup in sorted(duplicate_pairs):
        out.error("pair.duplicate_id", dup, "pair_id is used twice")

    bands = _mark_inconsistent(bands)
    known_bands = {b.ref_id for b in bands}
    for claim in claims:
        if claim.ref_id not in known_bands:
            out.error(
                "claim.band_unknown",
                claim.ref_claim_id,
                f"ref_id {claim.ref_id!r} has no band-level item",
            )

    ref = ReferenceSet(
        path=root,
        snapshot=root.name,
        bands_all=bands,
        claims_all=claims,
        pairs=pairs,
        splits=splits,
        manifest=manifest,
    )
    _validate_splits(ref, out)
    _validate_manifest(ref, out)
    for ref_id in sorted(ref.inconsistent_ref_ids()):
        out.warn(
            "band.inconsistent",
            ref_id,
            "reviewed tier changed between two clicks; excluded from the hard gates "
            "until settled (CHANGELOG.md)",
        )
    ref.issues = out.issues
    if strict and ref.errors:
        raise ReferenceError_(ref.issues)
    return ref


def check_frozen(previous: ReferenceSet, current: ReferenceSet) -> list[Issue]:
    """Groups never move (gold-set-spec.md, "Splits", rule 3).

    Compares two snapshots: a group that changed split, a band that changed
    group, or a group or member that disappeared is an error.
    """
    issues: list[Issue] = []
    cur_index = current.splits.member_index()
    for gid, old in previous.splits.groups.items():
        new = current.splits.groups.get(gid)
        if new is None:
            issues.append(
                Issue(
                    "error",
                    "frozen.group_removed",
                    gid,
                    f"group existed in {previous.snapshot} and is gone",
                )
            )
            continue
        if new.split != old.split:
            issues.append(
                Issue(
                    "error",
                    "frozen.split_changed",
                    gid,
                    f"split changed {old.split} → {new.split}; groups never move",
                )
            )
        for member in old.members:
            now = cur_index.get(member)
            if now is None:
                issues.append(
                    Issue(
                        "error",
                        "frozen.member_removed",
                        member,
                        f"was in {gid} in {previous.snapshot} and is in no group now",
                    )
                )
            elif now != gid:
                issues.append(
                    Issue(
                        "error",
                        "frozen.member_moved",
                        member,
                        f"moved from {gid} to {now}; one group per band, for good",
                    )
                )
    if previous.splits.seed is not None and current.splits.seed != previous.splits.seed:
        issues.append(
            Issue(
                "warning",
                "frozen.seed_changed",
                SPLITS_FILE,
                f"seed changed {previous.splits.seed} → {current.splits.seed}",
            )
        )
    old_ci, new_ci = set(previous.splits.ci), set(current.splits.ci)
    if old_ci != new_ci and previous.splits.ci_version == current.splits.ci_version:
        issues.append(
            Issue(
                "error",
                "frozen.ci_changed",
                SPLITS_FILE,
                "the CI subset changed without a ci_version bump",
            )
        )
    return issues


# ---------------------------------------------------------------------------
# coverage
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class CoverageRow:
    """One coverage target with its current count."""

    target: str
    current: int | float | None
    goal: int | float
    #: Stream that fills the target (teacher coverage or a spot-check stream).
    stream: str
    #: `None` when the count cannot be derived from the snapshot.
    met: bool | None

    @property
    def shortfall(self) -> int | float | None:
        """How far below the goal the current count is (0 when met)."""
        if self.current is None:
            return None
        return max(0, self.goal - self.current)


def coverage(ref: ReferenceSet) -> list[CoverageRow]:
    """Coverage targets of gold-set-spec.md with current counts.

    Shortfalls are reported, never enforced by blocking.
    """
    bands = list(ref.gated_bands().values())
    claims = ref.live_claims()
    rows: list[CoverageRow] = []

    def add(target: str, current: float | None, goal: float, stream: str) -> None:
        rows.append(
            CoverageRow(target, current, goal, stream, None if current is None else current >= goal)
        )

    serious = [b for b in bands if b.serious]
    t1_t2 = [b for b in bands if b.tier in (1, 2)]
    add("Serious (T3, T4), all splits", len(serious), 150, "review of flagged results")
    add(
        "Past ties, disavowed (T1)",
        sum(1 for b in bands if b.tier == 1),
        40,
        "review of flagged results",
    )
    add("Associations (T2)", sum(1 for b in bands if b.tier == 2), 60, "spot check: random T2")
    add(
        "Plain negatives (T0, random spot checks)",
        sum(1 for b in bands if b.tier == 0 and b.origin == "spot_random_t0"),
        100,
        "spot check: random T0",
    )
    add(
        "Hard negatives (any hn_* category)",
        sum(1 for b in bands if b.hard_negative is not None),
        150,
        "spot check: hard negatives",
    )
    add("Non-serious, total", len(bands) - len(serious), 350, "spot checks and results map")
    test_serious, test_other = ref.test_counts()
    add(
        "Test split: serious (reviewed-mode minimum)",
        test_serious,
        C.MIN_REFERENCE_SERIOUS,
        "review of flagged results",
    )
    add(
        "Test split: non-serious (reviewed-mode minimum)",
        test_other,
        C.MIN_REFERENCE_OTHER,
        "spot checks and results map",
    )
    for code, goal in C.HN_CATEGORIES.items():
        add(
            f"Hard negatives: {code}",
            sum(1 for b in bands if b.hard_negative == code),
            goal,
            "spot check: hard negatives; teacher coverage stream",
        )

    add("Countries", len({b.country for b in bands if b.country}), 12, "teacher coverage stream")
    # Main evidence language per band = the most frequent language of its
    # approved claim items.
    lang_by_band: dict[str, Counter[str]] = defaultdict(Counter)
    for claim in claims:
        if claim.approved:
            lang_by_band[claim.ref_id][claim.lang] += 1
    main_lang = {rid: counter.most_common(1)[0][0] for rid, counter in lang_by_band.items()}
    with_evidence = [b for b in (*serious, *t1_t2) if b.ref_id in main_lang]
    non_english = sum(1 for b in with_evidence if main_lang[b.ref_id] != "en")
    share = round(non_english / len(with_evidence), 4) if with_evidence else None
    add(
        "Share of serious and T1/T2 bands with main evidence not in English",
        share,
        0.40,
        "teacher coverage stream",
    )
    for lang in C.COVERAGE_LANGS:
        add(
            f"Bands with main evidence in {lang}",
            sum(1 for b in with_evidence if main_lang[b.ref_id] == lang),
            1,
            "teacher coverage stream",
        )
    add(
        "Bands with a non-Latin-script name",
        sum(1 for b in bands if is_non_latin(b.name)),
        30,
        "teacher coverage stream",
    )
    known_docs = [b for b in bands if b.n_docs is not None]
    add(
        "Thin-evidence bands (< 3 text documents)",
        sum(1 for b in known_docs if (b.n_docs or 0) < 3) if known_docs else None,
        20,
        "spot check: random T0",
    )

    decision_types = sorted({t for b in serious for t in b.basis})
    per_type = Counter(c.claim_type for c in claims if c.has_model_label)
    for claim_type in decision_types:
        add(
            f"Claim items of type {claim_type}",
            per_type.get(claim_type, 0),
            30,
            "claim clicks; spot check: disagreements",
        )
    per_lang = Counter(c.lang for c in claims if c.has_model_label)
    total = sum(per_lang.values())
    for lang, count in sorted(per_lang.items()):
        # The 5% rule refers to chunks in the corpus; the snapshot only knows
        # claim items, so their share stands in for it.
        if total and count / total >= 0.05:
            add(f"Claim items in {lang}", count, 50, "claim clicks; teacher coverage stream")
    return rows


def summary_counts(ref: ReferenceSet) -> dict[str, Any]:
    """Counts per split, class, category and language (as `manifest.json` has)."""
    bands = list(ref.gated_bands().values())
    per_split: dict[str, dict[str, int]] = {}
    for split in C.SPLITS:
        members = [b for b in bands if b.split == split]
        per_split[split] = {
            "bands": len(members),
            "serious": sum(1 for b in members if b.serious),
            "non_serious": sum(1 for b in members if not b.serious),
        }
    claims = ref.live_claims()
    return {
        "bands": len(bands),
        "superseded": sum(1 for b in ref.bands_all if not b.live),
        "inconsistent": len(ref.inconsistent_ref_ids()),
        "per_split": per_split,
        "per_tier": {str(t): sum(1 for b in bands if b.tier == t) for t in C.TIERS},
        "per_origin": dict(sorted(Counter(b.origin for b in bands).items())),
        "hard_negative": {
            c: sum(1 for b in bands if b.hard_negative == c) for c in C.HN_CATEGORIES
        },
        "claims": len(claims),
        "claims_per_lang": dict(sorted(Counter(c.lang for c in claims).items())),
        "traps": sum(1 for c in claims if c.is_trap),
        "er_pairs": len(ref.pairs),
        "groups": len(ref.splits.groups),
        "ci": len(ref.splits.ci),
        "cross_split_links": len(ref.splits.cross_split_links),
        "gate_mode": ref.gate_mode(),
    }
