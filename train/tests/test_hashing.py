import hashlib

from blacklist_train.hashing import (
    canonical_json,
    combined_from_hashes,
    combined_sha256,
    file_hashes,
    ids_sha256,
    sha256_file,
    version_for,
)


def _sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def test_sha256_file(tmp_path):
    p = tmp_path / "f.bin"
    p.write_bytes(b"abc")
    assert sha256_file(p) == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"


def test_combined_matches_the_rust_definition(tmp_path):
    # "<relative path>\0<file sha256 hex>\n" for every file, sorted by path.
    (tmp_path / "model.fp32.onnx").write_bytes(b"fp32")
    (tmp_path / "calibration.json").write_bytes(b"{}")
    (tmp_path / "pl").mkdir()
    (tmp_path / "pl" / "tokenizer.json").write_bytes(b"tok")

    expected = hashlib.sha256()
    for rel, data in [
        ("calibration.json", b"{}"),
        ("model.fp32.onnx", b"fp32"),
        ("pl/tokenizer.json", b"tok"),
    ]:
        expected.update(rel.encode() + b"\x00" + _sha(data).encode() + b"\n")

    assert combined_sha256(tmp_path) == expected.hexdigest()
    assert list(file_hashes(tmp_path)) == ["calibration.json", "model.fp32.onnx", "pl/tokenizer.json"]


def test_sort_is_by_path_bytes(tmp_path):
    # '.' (0x2e) sorts before '/' (0x2f): "a.txt" comes before "a/b", as in Rust's String order.
    (tmp_path / "a").mkdir()
    (tmp_path / "a" / "b").write_bytes(b"1")
    (tmp_path / "a.txt").write_bytes(b"2")
    (tmp_path / "Z").write_bytes(b"3")
    assert list(file_hashes(tmp_path)) == ["Z", "a.txt", "a/b"]


def test_combined_changes_with_content_and_name(tmp_path):
    (tmp_path / "x").write_bytes(b"1")
    first = combined_sha256(tmp_path)
    (tmp_path / "x").write_bytes(b"2")
    second = combined_sha256(tmp_path)
    (tmp_path / "x").rename(tmp_path / "y")
    third = combined_sha256(tmp_path)
    assert len({first, second, third}) == 3


def test_combined_from_hashes_ignores_dict_order_and_case():
    a = combined_from_hashes({"b": "AA", "a": "bb"})
    b = combined_from_hashes({"a": "bb", "b": "aa"})
    assert a == b


def test_version_stamp():
    assert version_for("s4", "0123456789abcdef" * 4) == "s4@0123456789ab"


def test_ids_sha256_is_order_independent():
    assert ids_sha256(["b", "a"]) == ids_sha256(["a", "b"]) == _sha(b"a\nb\n")


def test_canonical_json_is_stable():
    assert canonical_json({"b": 1, "a": "⟨e⟩"}) == '{"a":"⟨e⟩","b":1}'.encode()
