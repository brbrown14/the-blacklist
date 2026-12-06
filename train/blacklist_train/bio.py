"""BIO tags for S2: spans -> per-token labels, and back.

Offsets here are in whatever unit the caller's tokenizer reports, as long as
spans and token offsets agree. The Python `tokenizers` bindings report Unicode
code points, so the trainer uses `start_char` / `end_char`; the Rust tagger
works in bytes on the same tokens.

One token carries one tag, but the teacher's spans can nest (a SPEAKER inside
its EVIDENCE quote). The quote must stay whole, so the kind listed first in
`labels.S2_KINDS` wins on a shared token (EVIDENCE > SPEAKER > REL_ENTITY >
DATE); among spans of one kind the earlier, then the longer one wins.
CONTRACT.md does not settle this; see the README.
"""

from __future__ import annotations

from collections.abc import Sequence

from . import labels as L

Span = tuple[str, int, int]


def tag_tokens(
    offsets: Sequence[tuple[int, int]],
    spans: Sequence[Span],
    masked: bool = False,
    in_text: Sequence[bool] | None = None,
) -> list[int]:
    """Label ids (indices into `labels.S2`) for the tokens of one window.

    Special tokens (empty offset range, or `in_text[i]` false) get `IGNORE`.
    With `masked`, tokens outside every span get `IGNORE` as well instead of `O`.
    """
    ranked = sorted(
        (s for s in spans if s[0] in L.S2_KINDS and s[1] < s[2]),
        key=lambda s: (L.S2_KINDS.index(s[0]), s[1], -(s[2] - s[1])),
    )
    out: list[int] = []
    prev: Span | None = None
    for i, (start, end) in enumerate(offsets):
        if start >= end or (in_text is not None and not in_text[i]):
            out.append(L.IGNORE)
            continue
        owner = next((s for s in ranked if start < s[2] and end > s[1]), None)
        if owner is None:
            out.append(L.IGNORE if masked else 0)
        else:
            prefix = "I" if owner is prev else "B"
            out.append(L.S2.index(f"{prefix}-{owner[0]}"))
        prev = owner
    return out


def decode_bio(
    tags: Sequence[int], offsets: Sequence[tuple[int, int]], text: str | None = None
) -> list[Span]:
    """Spans from per-token tag ids: the lenient decoding of `bb_core::inference::tag::decode_bio`.

    An `I-X` without an open span of kind `X` opens one. With `text`, span edges
    are trimmed of whitespace like the Rust decoder does (offsets must then be
    code points into `text`).
    """
    spans: list[Span] = []
    open_: list | None = None  # [kind, start, end]

    def close() -> None:
        nonlocal open_
        if open_ is None:
            return
        kind, start, end = open_
        open_ = None
        if text is not None:
            end = min(end, len(text))
            piece = text[start:end]
            start += len(piece) - len(piece.lstrip())
            end -= len(piece) - len(piece.rstrip())
        if start < end:
            spans.append((kind, start, end))

    for tag, (start, end) in zip(tags, offsets):
        if start >= end:
            continue  # special token
        label = L.S2[tag] if 0 <= tag < len(L.S2) else "O"
        prefix, _, kind = label.partition("-")
        if prefix == "B":
            close()
            open_ = [kind, start, end]
        elif prefix == "I":
            if open_ is not None and open_[0] == kind:
                open_[2] = end
            else:
                close()
                open_ = [kind, start, end]
        else:
            close()
    close()
    return spans
