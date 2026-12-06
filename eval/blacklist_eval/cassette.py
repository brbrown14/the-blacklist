"""Teacher cassettes (harness.md, "Teacher recorded mode").

The record/replay layer itself is a `TeacherModel` decorator in Rust. This
module reads the stored cassettes for checks and diffs:

- **Key**: `sha256(canonical_json({model, messages, response_format,
  temperature, max_tokens, seed}))`.
- **Storage**: `eval/cassettes/teacher/<teacher_model>/<family>@<n>/<first 2
  hex of the key>.jsonl.zst`, one JSON object per line:
  `{"key", "request"?, "response", "prompt_tokens", "completion_tokens",
  "latency_ms"}` (`response` is the raw response body).
"""

from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import zstandard

from blacklist_eval.jsonio import DataError, canonical_json, sha256_bytes

KEY_FIELDS = ("model", "messages", "response_format", "temperature", "max_tokens", "seed")
SHARD_SUFFIX = ".jsonl.zst"


def cassette_key(request: dict[str, Any]) -> str:
    """The cassette key of a teacher request. Only `KEY_FIELDS` take part;
    an absent field counts as null."""
    material = {name: request.get(name) for name in KEY_FIELDS}
    return sha256_bytes(canonical_json(material).encode("utf-8"))


@dataclass(frozen=True)
class Entry:
    """One recorded teacher call."""

    key: str
    response: str
    request: dict[str, Any] | None
    prompt_tokens: int | None
    completion_tokens: int | None
    latency_ms: float | None


def read_shard(path: Path) -> list[Entry]:
    """Reads one `<xx>.jsonl.zst` shard."""
    entries: list[Entry] = []
    with zstandard.open(path, "rt", encoding="utf-8") as fh:
        for lineno, line in enumerate(fh, start=1):
            if not line.strip():
                continue
            try:
                raw = json.loads(line)
            except json.JSONDecodeError as exc:
                raise DataError(f"{path}:{lineno}: invalid JSON: {exc}") from exc
            key, response = raw.get("key"), raw.get("response")
            if not isinstance(key, str) or not isinstance(response, str):
                raise DataError(f"{path}:{lineno}: key and response are required")
            request = raw.get("request")
            entries.append(
                Entry(
                    key,
                    response,
                    request if isinstance(request, dict) else None,
                    raw.get("prompt_tokens"),
                    raw.get("completion_tokens"),
                    raw.get("latency_ms"),
                )
            )
    return entries


def write_shard(path: Path, entries: list[Entry]) -> None:
    """Writes a shard (used by tests and by tools that rewrite cassettes)."""
    path.parent.mkdir(parents=True, exist_ok=True)
    with zstandard.open(path, "wt", encoding="utf-8") as fh:
        for e in sorted(entries, key=lambda e: e.key):
            row = {
                "key": e.key,
                "response": e.response,
                "prompt_tokens": e.prompt_tokens,
                "completion_tokens": e.completion_tokens,
                "latency_ms": e.latency_ms,
            }
            if e.request is not None:
                row["request"] = e.request
            fh.write(json.dumps(row, sort_keys=True, ensure_ascii=False) + "\n")


def load_store(directory: Path) -> tuple[dict[str, Entry], list[str]]:
    """Loads every shard of one `<family>@<n>` directory.

    Returns the entries by key and a list of problems: an entry in the wrong
    shard, a duplicate key, or a stored request whose key does not match.
    """
    store: dict[str, Entry] = {}
    problems: list[str] = []
    if not directory.is_dir():
        raise DataError(f"{directory}: cassette directory not found")
    for shard in sorted(directory.glob(f"*{SHARD_SUFFIX}")):
        prefix = shard.name[: -len(SHARD_SUFFIX)]
        for entry in read_shard(shard):
            if not entry.key.startswith(prefix):
                problems.append(f"{shard.name}: key {entry.key[:12]} is in the wrong shard")
            if entry.key in store:
                problems.append(f"{shard.name}: duplicate key {entry.key[:12]}")
            if entry.request is not None and cassette_key(entry.request) != entry.key:
                problems.append(f"{shard.name}: key {entry.key[:12]} does not match its request")
            store[entry.key] = entry
    return (store, problems)


def diff_stores(old: dict[str, Entry], new: dict[str, Entry]) -> dict[str, list[str]]:
    """Keys added, removed, and kept with a different response."""
    return {
        "added": sorted(set(new) - set(old)),
        "removed": sorted(set(old) - set(new)),
        "changed": sorted(k for k in set(old) & set(new) if old[k].response != new[k].response),
    }


def store_stats(store: dict[str, Entry]) -> dict[str, Any]:
    """Entry count and token totals of a store."""
    return {
        "entries": len(store),
        "prompt_tokens": sum(e.prompt_tokens or 0 for e in store.values()),
        "completion_tokens": sum(e.completion_tokens or 0 for e in store.values()),
    }
