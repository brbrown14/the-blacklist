"""File and artefact hashes (CONTRACT.md section 6).

`combined_sha256` must stay byte-identical to
`bb_core::inference::load::combined_sha256`: SHA-256 over
`"<relative path>\\0<file sha256 hex>\\n"` for every file under the directory,
sorted by relative path (forward slashes, byte order). The loader recomputes it
and refuses a mismatch.
"""

from __future__ import annotations

import hashlib
import json
import os
from collections.abc import Iterable, Mapping
from pathlib import Path


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: str | os.PathLike[str]) -> str:
    """Lowercase hex SHA-256 of a file's bytes."""
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def _walk(base: Path, directory: Path, out: list[tuple[str, Path]]) -> None:
    with os.scandir(directory) as it:
        for entry in it:
            path = Path(entry.path)
            # Rust uses Path::is_dir, which follows symlinks; so does this.
            if path.is_dir():
                _walk(base, path, out)
            else:
                out.append((path.relative_to(base).as_posix(), path))


def file_hashes(directory: str | os.PathLike[str]) -> dict[str, str]:
    """`{relative path: sha256 hex}` for every file, in the order the combined hash uses."""
    base = Path(directory)
    entries: list[tuple[str, Path]] = []
    _walk(base, base, entries)
    # Rust sorts `String`s, i.e. by UTF-8 bytes.
    entries.sort(key=lambda e: e[0].encode("utf-8"))
    return {rel: sha256_file(path) for rel, path in entries}


def combined_from_hashes(hashes: Mapping[str, str]) -> str:
    """The combined hash from `{relative path: file sha256 hex}`."""
    h = hashlib.sha256()
    for rel in sorted(hashes, key=lambda r: r.encode("utf-8")):
        h.update(rel.encode("utf-8"))
        h.update(b"\x00")
        h.update(hashes[rel].lower().encode("ascii"))
        h.update(b"\n")
    return h.hexdigest()


def combined_sha256(directory: str | os.PathLike[str]) -> str:
    return combined_from_hashes(file_hashes(directory))


def version_for(stage: str, combined: str) -> str:
    """`<stage>@<combined[:12]>`."""
    return f"{stage}@{combined[:12]}"


def canonical_json(obj: object) -> bytes:
    """Stable JSON bytes: sorted keys, no spaces, UTF-8 (not ASCII-escaped)."""
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False, default=str).encode(
        "utf-8"
    )


def json_sha256(obj: object) -> str:
    return sha256_bytes(canonical_json(obj))


def ids_sha256(ids: Iterable[str]) -> str:
    """SHA-256 over the sorted IDs, each followed by a newline."""
    h = hashlib.sha256()
    for i in sorted(str(x) for x in ids):
        h.update(i.encode("utf-8"))
        h.update(b"\n")
    return h.hexdigest()
