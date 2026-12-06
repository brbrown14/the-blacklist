"""Shared fixtures: the synthetic example snapshot and run under `eval/examples/`."""

from __future__ import annotations

import json
import shutil
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest

EXAMPLES = Path(__file__).resolve().parent.parent / "examples"
EXAMPLE_REF = EXAMPLES / "reference" / "r2027-01-03"
EXAMPLE_RUN = EXAMPLES / "runs" / "example-val"

B1 = "b-mb-00000000-0000-4000-8000-000000000001"
B2 = "b-mb-00000000-0000-4000-8000-000000000002"
B3 = "b-mb-00000000-0000-4000-8000-000000000003"
B4 = "b-mb-00000000-0000-4000-8000-000000000004"
B5 = "b-mb-00000000-0000-4000-8000-000000000005"
B6 = "b-mb-00000000-0000-4000-8000-000000000006"


def read_rows(path: Path) -> list[dict[str, Any]]:
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line]


def write_rows(path: Path, rows: list[dict[str, Any]]) -> None:
    path.write_text("".join(json.dumps(r) + "\n" for r in rows), encoding="utf-8")


def edit_rows(path: Path, key: str, value: str, **changes: Any) -> None:
    """Sets `changes` on the row of a JSONL file whose `key` equals `value`."""
    rows = read_rows(path)
    hits = [r for r in rows if r.get(key) == value]
    assert hits, f"no row with {key} = {value}"
    for row in hits:
        row.update(changes)
    write_rows(path, rows)


def edit_json(path: Path, change: Callable[[dict[str, Any]], None]) -> None:
    data = json.loads(path.read_text(encoding="utf-8"))
    change(data)
    path.write_text(json.dumps(data), encoding="utf-8")


@pytest.fixture
def snapshot(tmp_path: Path) -> Path:
    """A writable copy of the example reference snapshot."""
    target = tmp_path / "r2027-01-03"
    shutil.copytree(EXAMPLE_REF, target)
    return target


@pytest.fixture
def run_dir(tmp_path: Path) -> Path:
    """A writable copy of the example run directory."""
    target = tmp_path / "example-val"
    shutil.copytree(EXAMPLE_RUN, target)
    return target
