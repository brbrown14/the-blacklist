"""Tokenisation and feature building, mirroring `bb_core::inference::encode`.

The base checkpoint's `tokenizer.json` is loaded with the `tokenizers` library
(the Python bindings of the crate the Rust side uses) and configured the same
way: truncation to `max_length` with the stage's strategy and stride, no
padding, special tokens added. The file itself is copied unchanged into the
artefact.

UNVERIFIED (from memory, not run): `Tokenizer.enable_truncation(max_length,
stride=, strategy=, direction=)`, `Encoding.overflowing`, `.sequence_ids`,
`.offsets` (code points in Python; bytes in Rust).
"""

from __future__ import annotations

import logging
from collections import Counter
from collections.abc import Sequence
from dataclasses import dataclass
from typing import Any

from . import labels as L
from .bio import tag_tokens
from .examples import Example, PairExample, TagExample, s1_window_label

log = logging.getLogger(__name__)


@dataclass
class Window:
    ids: list[int]
    offsets: list[tuple[int, int]]
    seq_ids: list[int | None]


class Encoder:
    """A tokenizer configured for one stage."""

    def __init__(self, tokenizer_path: str, stage: str, max_length: int):
        from tokenizers import Tokenizer

        self.stage = stage
        self.max_length = max_length
        self._main = Tokenizer.from_file(tokenizer_path)
        self._main.enable_truncation(
            max_length=max_length, stride=L.STRIDE[stage], strategy=L.TRUNCATION[stage], direction="right"
        )
        self._main.no_padding()
        # Used when the stage's strategy cannot truncate a pair (the fixed side alone
        # fills the window); the Rust encoder would return an error for such an input.
        self._fallback = Tokenizer.from_file(tokenizer_path)
        self._fallback.enable_truncation(
            max_length=max_length, stride=0, strategy="longest_first", direction="right"
        )
        self._fallback.no_padding()
        self.fallbacks = 0
        pad = None
        for token in ("<pad>", "[PAD]"):
            pad = self._main.token_to_id(token)
            if pad is not None:
                break
        if pad is None:
            raise RuntimeError(f"{tokenizer_path}: no <pad> / [PAD] token")
        self.pad_id = int(pad)

    @staticmethod
    def _windows(enc: Any) -> list[Window]:
        return [Window(list(e.ids), list(e.offsets), list(e.sequence_ids)) for e in [enc, *enc.overflowing]]

    def encode_pair(self, a: str, b: str) -> list[Window]:
        """The leading window, then the overflowing ones."""
        try:
            return self._windows(self._main.encode(a, b))
        except Exception:  # noqa: BLE001
            self.fallbacks += 1
            return self._windows(self._fallback.encode(a, b))

    def encode_single(self, text: str) -> list[Window]:
        return self._windows(self._main.encode(text))


def _second_range(w: Window) -> tuple[int, int] | None:
    """Code-point range of the second sequence that a window covers."""
    spans = [o for o, s in zip(w.offsets, w.seq_ids) if s == 1 and o[0] < o[1]]
    if not spans:
        return None
    return min(s for s, _ in spans), max(e for _, e in spans)


def featurize(
    stage: str, examples: Sequence[Example], encoder: Encoder, for_eval: bool
) -> tuple[list[dict[str, Any]], Counter[str]]:
    """Model inputs for the examples: one feature per encoder window.

    A feature is `{"ids", "weight", "owner"}` plus `"y": {head: label id}` for
    the pair stages, or `"tags"`, `"offsets"`, `"masked"`, `"text"` for S2.
    `owner` is the index of the example. With `for_eval`, every window of an S1
    example is kept and carries the example's label (the run-time decision is
    the maximum over windows).
    """
    feats: list[dict[str, Any]] = []
    stats: Counter[str] = Counter()
    for owner, ex in enumerate(examples):
        if isinstance(ex, TagExample):
            windows = encoder.encode_single(ex.text)
            stats["windows"] += len(windows)
            for w in windows:
                tags = tag_tokens(w.offsets, ex.spans, ex.masked)
                if all(t == L.IGNORE for t in tags):
                    stats["windows_without_supervision"] += 1
                    continue
                feats.append(
                    {
                        "ids": w.ids,
                        "tags": tags,
                        "offsets": w.offsets,
                        "masked": ex.masked,
                        "text": ex.text,
                        "weight": ex.weight,
                        "owner": owner,
                    }
                )
            continue

        assert isinstance(ex, PairExample)
        windows = encoder.encode_pair(ex.a, ex.b)
        if stage != "s1":
            if len(windows) > 1:
                stats["truncated"] += 1
            windows = windows[:1]  # the Rust classifiers score the leading window
        stats["windows"] += len(windows)
        for w in windows:
            y: dict[str, int] = {}
            for head, _out, head_labels in L.HEADS[stage]:
                label = ex.labels.get(head)
                if stage == "s1" and not for_eval and label is not None:
                    label = s1_window_label(label, ex.quotes, _second_range(w), len(windows))
                idx = L.label_id(head_labels, label)
                y[head] = L.IGNORE if idx is None else idx
            if all(v == L.IGNORE for v in y.values()):
                stats["windows_without_supervision"] += 1
                continue
            feats.append({"ids": w.ids, "y": y, "weight": ex.weight, "owner": owner})
    stats["fallback_truncation"] = encoder.fallbacks
    return feats, stats
