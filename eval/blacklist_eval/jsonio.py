"""Small JSON / JSONL helpers with deterministic output."""

from __future__ import annotations

import hashlib
import json
import os
from collections.abc import Iterable, Iterator
from pathlib import Path
from typing import Any


class DataError(ValueError):
    """A file the harness reads is malformed."""


def read_json(path: Path) -> Any:
    """Parses one JSON document."""
    try:
        with path.open("r", encoding="utf-8") as fh:
            return json.load(fh)
    except FileNotFoundError as exc:
        raise DataError(f"{path}: file not found") from exc
    except json.JSONDecodeError as exc:
        raise DataError(f"{path}: invalid JSON: {exc}") from exc


def iter_jsonl(path: Path) -> Iterator[dict[str, Any]]:
    """Yields the objects of a JSON-lines file; blank lines are skipped."""
    try:
        fh = path.open("r", encoding="utf-8")
    except FileNotFoundError as exc:
        raise DataError(f"{path}: file not found") from exc
    with fh:
        for lineno, line in enumerate(fh, start=1):
            text = line.strip()
            if not text:
                continue
            try:
                row = json.loads(text)
            except json.JSONDecodeError as exc:
                raise DataError(f"{path}:{lineno}: invalid JSON: {exc}") from exc
            if not isinstance(row, dict):
                raise DataError(f"{path}:{lineno}: expected a JSON object")
            yield row


def read_jsonl(path: Path) -> list[dict[str, Any]]:
    """Reads a whole JSON-lines file."""
    return list(iter_jsonl(path))


def read_jsonl_optional(path: Path) -> list[dict[str, Any]] | None:
    """As `read_jsonl`, or `None` when the file does not exist."""
    if not path.exists():
        return None
    return read_jsonl(path)


def dumps_pretty(obj: Any) -> str:
    """Stable, human-readable JSON (sorted keys, two-space indent)."""
    return json.dumps(obj, indent=2, sort_keys=True, ensure_ascii=False, allow_nan=False) + "\n"


def canonical_json(obj: Any) -> str:
    """Compact JSON with sorted keys and no insignificant whitespace.

    Used for hashing (cassette keys, label digests). It equals RFC 8785 (JCS)
    for values made of strings, integers, booleans, null, arrays and objects;
    floats are printed in Python's shortest round-trip form.
    """
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False,
                      allow_nan=False)


def _atomic_write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + ".tmp")
    with tmp.open("w", encoding="utf-8", newline="\n") as fh:
        fh.write(text)
    os.replace(tmp, path)


def write_text(path: Path, text: str) -> None:
    """Writes a text file atomically (temporary file, then rename)."""
    _atomic_write(path, text)


def write_json(path: Path, obj: Any) -> None:
    """Writes pretty, stable JSON atomically."""
    _atomic_write(path, dumps_pretty(_jsonable(obj)))


def write_jsonl(path: Path, rows: Iterable[dict[str, Any]]) -> None:
    """Writes JSON lines atomically, one compact object per line."""
    text = "".join(
        json.dumps(_jsonable(row), sort_keys=True, ensure_ascii=False, allow_nan=False) + "\n"
        for row in rows
    )
    _atomic_write(path, text)


def _jsonable(obj: Any) -> Any:
    """Replaces NaN / infinities by `None` so that output is strict JSON."""
    if isinstance(obj, float):
        if obj != obj or obj in (float("inf"), float("-inf")):
            return None
        return obj
    if isinstance(obj, dict):
        return {str(k): _jsonable(v) for k, v in obj.items()}
    if isinstance(obj, (list, tuple)):
        return [_jsonable(v) for v in obj]
    if isinstance(obj, (set, frozenset)):
        return sorted(_jsonable(v) for v in obj)
    return obj


def sha256_bytes(data: bytes) -> str:
    """Lower-case hex SHA-256."""
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    """Lower-case hex SHA-256 of a file's bytes."""
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for block in iter(lambda: fh.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()
