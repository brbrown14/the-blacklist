from blacklist_train.hashing import ids_sha256, json_sha256
from blacklist_train.manifest import build_manifest, same_data

PARAMS = {
    "seed": 1,
    "click_weight": 5.0,
    "input_format": "in1",
    "teacher_version": "qwen@x/extract@1+verify@1",
}
TEACHER = [{"id": "b", "located": {"v": 1, "split": "train"}}, {"id": "a", "located": {"v": 1, "s1": {}}}]
TUNE = [{"id": "t", "located": {"v": 1, "split": "tune"}}]
CLICKS = [
    {"claim_id": "c2", "review_action_id": "ra2", "split": "val", "labels": {"s4": {}}, "inputs": {}},
    {"claim_id": "c1", "review_action_id": "ra1", "split": "train", "labels": {"s4": {}}, "inputs": {}},
]


def build(**over):
    kwargs = {"teacher_train": TEACHER, "teacher_tune": TUNE, "clicks": CLICKS, "train_run": "run-1"}
    kwargs.update(over)
    return build_manifest("s4", PARAMS, "xlm-roberta-base", **kwargs)


def test_summary_has_the_contract_fields():
    _doc, summary = build()
    assert summary["train_label_ids_sha256"] == ids_sha256(["a", "b"])
    assert summary["n_teacher"] == 2 and summary["n_clicks"] == 2
    assert summary["n_clicks_train"] == 1 and summary["n_clicks_val"] == 1 and summary["n_teacher_tune"] == 1
    assert summary["ref_example_ids"] == ["c1", "c2"]
    assert summary["train_run"] == "run-1"


def test_document_lists_rows_with_hashes_and_no_run_id():
    doc, _summary = build()
    assert [e["id"] for e in doc["train_label"]] == ["a", "b"]
    assert doc["train_label"][1]["sha256"] == json_sha256({"v": 1, "split": "train"})
    assert doc["ref_example"][0] == {
        "id": "c1",
        "review_action_id": "ra1",
        "split": "train",
        "sha256": json_sha256({"labels": {"s4": {}}, "inputs": {}}),
    }
    assert doc["teacher_version"] == PARAMS["teacher_version"]
    # The artefact hash covers manifest.json: neither the run nor the version may be in it.
    assert "train_run" not in doc and "version" not in doc and "combined" not in doc


def test_fingerprint_ignores_row_order_and_run_but_not_content():
    _d, a = build()
    _d, b = build(teacher_train=list(reversed(TEACHER)), clicks=list(reversed(CLICKS)), train_run="run-2")
    assert a["fingerprint"] == b["fingerprint"]
    assert same_data(a, b)

    changed = [{"id": "a", "located": {"v": 1, "s1": {"label": "relevant"}}}, TEACHER[0]]
    _d, c = build(teacher_train=changed)
    assert not same_data(a, c)
    _d, d = build_manifest(
        "s4",
        {**PARAMS, "click_weight": 3.0},
        "xlm-roberta-base",
        teacher_train=TEACHER,
        teacher_tune=TUNE,
        clicks=CLICKS,
    )
    assert not same_data(a, d)


def test_same_data_needs_a_fingerprint():
    _d, a = build()
    assert not same_data(None, a)
    assert not same_data({}, a)
    assert not same_data({"n_teacher": 2}, a)


def test_scorer_manifest_lists_bands():
    bands = [
        {"entity_id": "e2", "split": "val", "tier": 0, "features": {}},
        {"entity_id": "e1", "split": "train", "tier": 4, "features": {"n_lyrics": 2}},
    ]
    doc, summary = build_manifest("scorer", {"seed": 1}, "lightgbm", bands=bands)
    assert summary["ref_band_entity_ids"] == ["e1", "e2"] and summary["n_bands"] == 2
    assert doc["ref_band"][0]["sha256"] == json_sha256({"tier": 4, "features": {"n_lyrics": 2}})
