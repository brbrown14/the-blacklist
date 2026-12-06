"""Vocabulary shared with the Rust side.

Every value here mirrors a Postgres enum (`crates/bb-db/migrations/…0001`),
`bb_core::inference::labels`, or a table in docs/07-evaluation-gold-set.
"""

from __future__ import annotations

from typing import Final

# --- tiers (cross-cutting-contracts.md, "Tiers") ---------------------------

TIERS: Final[tuple[int, ...]] = (0, 1, 2, 3, 4)
#: `S = {3, 4}`, the serious tiers of metrics.md.
SERIOUS: Final[frozenset[int]] = frozenset({3, 4})
#: Tiers whose change needs the owner's approval (P5).
APPROVAL_TIERS: Final[frozenset[int]] = frozenset({1, 3, 4})
TIER_LABELS: Final[dict[int, str]] = {
    4: "Explicit",
    3: "Documented ties",
    2: "Associations / concerns",
    1: "Past ties, disavowed",
    0: "No evidence found",
}

# --- splits -----------------------------------------------------------------

SPLITS: Final[tuple[str, ...]] = ("train", "val", "test")
SPLIT_TARGET_SHARE: Final[dict[str, float]] = {"train": 0.60, "val": 0.20, "test": 0.20}
#: A group larger than this goes to train whole (gold-set-spec.md, Splits 5).
MAX_GROUP_SIZE_OUTSIDE_TRAIN: Final[int] = 25
CI_SUBSET_SIZE: Final[int] = 50

# --- gate modes -------------------------------------------------------------

MODE_PROVISIONAL: Final[str] = "provisional"
MODE_REVIEWED: Final[str] = "reviewed"
PROVISIONAL_BANNER: Final[str] = "provisional: consistency with the teacher, not accuracy"
#: Minimums in the **test** split for `reviewed` mode (`[train]` defaults).
MIN_REFERENCE_SERIOUS: Final[int] = 30
MIN_REFERENCE_OTHER: Final[int] = 100
#: A metric with reviewed items but fewer than this many is printed "thin".
THIN_N: Final[int] = 30
#: Per-language tables are printed for languages with at least this many items.
MIN_LANG_ITEMS: Final[int] = 30

# --- claims -----------------------------------------------------------------

CLAIM_TYPES: Final[tuple[str, ...]] = (
    "self_identification",
    "lyrics",
    "imagery",
    "statement",
    "member_org_membership",
    "conviction",
    "label_affiliation",
    "festival",
    "split",
    "disavowal",
    "accusation_only",
    "denial",
)
S3_NONE: Final[str] = "none"
S3_CLASSES: Final[tuple[str, ...]] = (*CLAIM_TYPES, S3_NONE)
#: Types that do not count as direct supporting evidence.
NON_DIRECT_TYPES: Final[frozenset[str]] = frozenset({"accusation_only", "denial", "disavowal"})
POLARITIES: Final[tuple[str, ...]] = ("supports", "refutes", "neutral")
SUBJECT_LABELS: Final[tuple[str, ...]] = ("yes", "no", "cannot_tell")
VERDICTS: Final[tuple[str, ...]] = ("supported", "unsupported", "wrong_subject", "unclear")
SPAN_TAGS: Final[tuple[str, ...]] = ("EVIDENCE", "SPEAKER", "REL_ENTITY", "DATE")

#: Reject reason codes (05 queues-and-workflows.md).
REASON_CODES: Final[tuple[str, ...]] = (
    "wrong_subject",
    "quote_out_of_context",
    "not_supported",
    "source_unreliable",
    "satire_or_fiction",
    "duplicate",
    "stale",
    "other",
)
#: Reasons that give **no** model label (a source problem is not a model error).
NO_MODEL_LABEL_REASONS: Final[frozenset[str]] = frozenset(
    {"source_unreliable", "duplicate", "stale", "other"}
)

# --- reference items --------------------------------------------------------

EXTERNAL_ID_SOURCES: Final[tuple[str, ...]] = ("mb", "ma", "discogs", "wikidata")
BAND_ORIGINS: Final[tuple[str, ...]] = (
    "review",
    "override",
    "spot_random_t0",
    "spot_random_t2",
    "spot_hard_negative",
    "spot_disagreement",
    "consistency_recheck",
    "dispute",
    "labelled",  # E-12 "Reverse": a hand-labelled item, should one ever be added
)
#: Origins that can show a miss (metrics.md, "What clicks can and cannot see").
MISS_CAPABLE_ORIGINS: Final[frozenset[str]] = frozenset(
    {
        "override",
        "spot_random_t0",
        "spot_random_t2",
        "spot_hard_negative",
        "spot_disagreement",
        "dispute",
        "labelled",
    }
)
#: Hard-negative categories with their long-run targets.
HN_CATEGORIES: Final[dict[str, int]] = {
    "hn_pagan": 25,
    "hn_war": 25,
    "hn_satanic": 20,
    "hn_edgy": 20,
    "hn_namesake": 25,
    "hn_exmember": 15,
    "hn_antifa": 20,
}
ER_LABELS: Final[tuple[str, ...]] = ("same", "different")
ER_CATEGORIES: Final[tuple[str, ...]] = (
    "namesake",
    "transliteration",
    "rename",
    "side_project",
    "other",
)
ER_ORIGINS: Final[tuple[str, ...]] = ("merge_queue", "split_of_auto_merge")

#: Languages the coverage targets name (gold-set-spec.md, "Other coverage targets").
COVERAGE_LANGS: Final[tuple[str, ...]] = (
    "de",
    "pl",
    "ru",
    "uk",
    "fi",
    "el",
    "fr",
    "pt",
    "es",
    "it",
    "sv",
    "cs",
)

# --- models and runs --------------------------------------------------------

CHAIN_STAGES: Final[tuple[str, ...]] = ("s1", "s2", "s3", "s4", "s5", "s6")
ROLES: Final[tuple[str, ...]] = (*CHAIN_STAGES, "scorer")
PROVIDERS: Final[tuple[str, ...]] = ("gpu-fp32", "cpu-int8")
RUN_SPLITS: Final[tuple[str, ...]] = ("val", "train", "test", "ci", "all")
RUN_STAGES: Final[tuple[str, ...]] = ("all", "retrieve", "chain", "score")
SCORER_RULES_ONLY: Final[str] = "rules-only"
TEACHER_STREAMS: Final[tuple[str, ...]] = (
    "uncertainty",
    "disagreement",
    "coverage",
    "fresh",
    "random",
)

#: Default seed for bootstrap draws when `run.json` records none
#: (`[train] seed` default in `bb-core`).
DEFAULT_SEED: Final[int] = 20_261_124
DEFAULT_BOOTSTRAP_DRAWS: Final[int] = 1000

#: Retrieval cut-offs (metrics.md, "Retrieval metrics").
RECALL_K_CANDIDATES: Final[int] = 100
RECALL_K_CHAIN: Final[int] = 20
#: Default thresholds when `run.json` does not carry them.
DEFAULT_THETA_TR: Final[float] = 0.80

#: Errored bands above this share fail the run (harness.md, "Failure handling").
MAX_ERROR_RATE: Final[float] = 0.01
