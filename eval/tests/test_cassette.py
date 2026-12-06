"""Teacher cassette keys and shards."""

from __future__ import annotations

from pathlib import Path

from blacklist_eval.cassette import (
    Entry,
    cassette_key,
    diff_stores,
    load_store,
    store_stats,
    write_shard,
)

REQUEST = {
    "model": "fictional-teacher-1",
    "messages": [{"role": "user", "content": "Is this sentence about the band?"}],
    "response_format": {"type": "json_schema"},
    "temperature": 0,
    "max_tokens": 256,
    "seed": 7,
}


def test_key_ignores_field_order_and_other_fields() -> None:
    key = cassette_key(REQUEST)
    assert len(key) == 64
    assert cassette_key(dict(reversed(list(REQUEST.items())))) == key
    assert cassette_key({**REQUEST, "user": "someone", "stream": False}) == key


def test_key_changes_with_the_request() -> None:
    key = cassette_key(REQUEST)
    assert cassette_key({**REQUEST, "seed": 8}) != key
    assert cassette_key({**REQUEST, "temperature": 0.2}) != key
    assert cassette_key({**REQUEST, "messages": []}) != key


def entry(request: dict, response: str) -> Entry:  # type: ignore[type-arg]
    return Entry(cassette_key(request), response, request, 10, 5, 120.0)


def test_shard_round_trip(tmp_path: Path) -> None:
    first = entry(REQUEST, '{"label": "yes"}')
    second = entry({**REQUEST, "seed": 8}, '{"label": "no"}')
    directory = tmp_path / "s4@1"
    for e in (first, second):
        write_shard(
            directory / f"{e.key[:2]}.jsonl.zst",
            [x for x in (first, second) if x.key[:2] == e.key[:2]],
        )
    store, problems = load_store(directory)
    assert problems == []
    assert store == {first.key: first, second.key: second}
    assert store_stats(store) == {"entries": 2, "prompt_tokens": 20, "completion_tokens": 10}


def test_wrong_shard_and_bad_key_are_reported(tmp_path: Path) -> None:
    good = entry(REQUEST, "{}")
    bad = Entry("ff" + "0" * 62, "{}", REQUEST, None, None, None)
    wrong_prefix = "00" if good.key[:2] != "00" else "01"
    directory = tmp_path / "s4@1"
    write_shard(directory / f"{wrong_prefix}.jsonl.zst", [good])
    write_shard(directory / "ff.jsonl.zst", [bad])
    _, problems = load_store(directory)
    assert any("wrong shard" in p for p in problems)
    assert any("does not match its request" in p for p in problems)


def test_diff_stores() -> None:
    a = entry(REQUEST, "one")
    b = entry({**REQUEST, "seed": 8}, "two")
    changed = Entry(a.key, "other", a.request, 10, 5, 120.0)
    assert diff_stores({a.key: a}, {a.key: changed, b.key: b}) == {
        "added": [b.key],
        "removed": [],
        "changed": [a.key],
    }
