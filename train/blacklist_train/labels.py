"""Label sets in logit order, heads, thresholds (CONTRACT.md section 2; `bb_core::inference::labels`)."""

from __future__ import annotations

STAGES = ("s1", "s2", "s3", "s4", "s5", "scorer")
CHAIN_STAGES = ("s1", "s2", "s3", "s4", "s5")

S1 = ("not_relevant", "relevant")

S2_KINDS = ("EVIDENCE", "SPEAKER", "REL_ENTITY", "DATE")
S2 = ("O",) + tuple(f"{p}-{k}" for k in S2_KINDS for p in ("B", "I"))

S3_TYPE = (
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
    "none",
)
S3_POLARITY = ("supports", "refutes", "neutral")
S4 = ("yes", "no", "cannot_tell")
S5 = ("entailment", "neutral", "contradiction")

# stage -> [(head name, ONNX output name, labels)], in output order.
HEADS: dict[str, list[tuple[str, str, tuple[str, ...]]]] = {
    "s1": [("relevance", "logits", S1)],
    "s2": [("tags", "logits", S2)],
    "s3": [("type", "logits_type", S3_TYPE), ("polarity", "logits_polarity", S3_POLARITY)],
    "s4": [("subject", "logits", S4)],
    "s5": [("nli", "logits", S5)],
}

# Which side loses tokens when a pair does not fit (calibration.json extra.truncation).
TRUNCATION = {
    "s1": "only_second",
    "s2": "longest_first",
    "s3": "only_second",
    "s4": "only_second",
    "s5": "only_first",
}

# Window overlap in tokens, as the Rust loaders use it (classify.rs: 128, tag.rs: 64, pair.rs: 0).
STRIDE = {"s1": 128, "s2": 64, "s3": 128, "s4": 0, "s5": 0}

# Base checkpoints by their `name` in deploy/models.lock; also the directory
# name under the base-models mount and the value of model_version.base_checkpoint.
BASE_CHECKPOINT = {
    "s1": "xlm-roberta-base",
    "s2": "xlm-roberta-base",
    "s3": "xlm-roberta-base",
    "s4": "xlm-roberta-base",
    "s5": "mdeberta-v3-base-xnli-multilingual-nli-2mil7",
    "scorer": "lightgbm",
}

# Defaults of the Rust chain (`bb_analysis::chain::Thresholds::default`), written
# when the validation data is too thin to fit a threshold.
DEFAULT_THRESHOLDS = {
    "theta_1": 0.5,
    "theta_type": 0.0,
    "theta_subject": 0.5,
    "theta_sup": 0.9,
    "theta_uns": 0.2,
    "theta_con": 0.7,
}

SCORER_OUTPUTS = ("p_serious", "p_explicit", "p_concern")

IGNORE = -100  # label id excluded from the loss


def head_labels(stage: str, head: str) -> tuple[str, ...]:
    for name, _out, labels in HEADS[stage]:
        if name == head:
            return labels
    raise KeyError(f"{stage} has no head {head!r}")


def label_id(labels: tuple[str, ...], label: object) -> int | None:
    """Index of `label` in `labels`, or None when it is not a known label."""
    if not isinstance(label, str):
        return None
    try:
        return labels.index(label)
    except ValueError:
        return None
