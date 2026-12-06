"""Settings resolution (both env naming schemes) and the pure parts of the scorer."""

import numpy as np
import pytest

from blacklist_train import scorer as S
from blacklist_train.config import load_settings, standalone_params


@pytest.fixture
def deploy_like(tmp_path):
    """Config directory and secrets file as the trainer container gets them from Compose."""
    cfg = tmp_path / "config"
    cfg.mkdir()
    (cfg / "default.toml").write_text(
        '[object_store]\nregion = "garage"\npath_style = true\n'
        '[object_store.buckets]\nmodels = "models"\n'
        "[gpu.schedule]\ntraining_max_minutes = 240\n"
    )
    (cfg / "personal.toml").write_text('[object_store]\nendpoint = "http://objstore:3900"\n')
    secrets = tmp_path / "bb.yaml"
    secrets.write_text(
        'database:\n  url: "postgres://bb_trainer:pw@postgres:5432/blacklist"\n'
        'secrets:\n  s3_access_key: "GKkey"\n  s3_secret_key: "secret"\n'
    )
    return {
        "BB_PROFILE": "personal",
        "BB_CONFIG_DIR": str(cfg),
        "BB_SECRETS_FILE": str(secrets),
        "MODELS_DIR": "/models",
        "TRAIN_TMP_DIR": "/var/tmp/trainer",
    }


def test_compose_environment(deploy_like):
    s = load_settings(deploy_like)
    assert s.database_url == "postgres://bb_trainer:pw@postgres:5432/blacklist"
    assert (s.s3_endpoint, s.s3_region, s.s3_path_style) == ("http://objstore:3900", "garage", True)
    assert (s.s3_access_key, s.s3_secret_key, s.models_bucket) == ("GKkey", "secret", "models")
    assert (s.base_models_dir, s.workdir, s.max_minutes) == ("/models", "/var/tmp/trainer", 240)
    assert s.missing_for_training() == []


def test_contract_names_win(deploy_like):
    env = {
        **deploy_like,
        "BB_DATABASE_URL": "postgres://other/db",
        "BB_S3_ENDPOINT": "http://s3:1",
        "BB_S3_ACCESS_KEY": "A",
        "BB_S3_SECRET_KEY": "B",
        "BB_MODELS_BUCKET": "m2",
        "BB_BASE_MODELS_DIR": "/base",
        "BB_TRAIN_WORKDIR": "/work",
        "TRAIN_JOB_ID": "0195c6a0-0000-7000-8000-000000000000",
        "TRAIN_BATCH_SIZE": "4",
        "TRAIN_LR": "1e-5",
    }
    s = load_settings(env)
    assert (s.database_url, s.s3_endpoint, s.s3_access_key, s.s3_secret_key) == (
        "postgres://other/db",
        "http://s3:1",
        "A",
        "B",
    )
    assert (s.models_bucket, s.base_models_dir, s.workdir) == ("m2", "/base", "/work")
    assert s.train_job_id.startswith("0195c6a0")
    assert s.hyper.batch_size == 4 and s.hyper.lr == 1e-5 and s.hyper.grad_accum == 4


def test_nothing_configured(tmp_path):
    s = load_settings({"BB_CONFIG_DIR": str(tmp_path), "BB_SECRETS_FILE": str(tmp_path / "missing.yaml")})
    assert s.database_url == "" and len(s.missing_for_training()) == 3
    assert s.models_bucket == "models" and s.workdir


def test_standalone_params(deploy_like):
    p = standalone_params("s4", load_settings(deploy_like))
    assert p["stage"] == "s4" and p["input_format"] == "in1" and p["artefact_prefix"] == "models/s4/"
    assert p["click_weight"] == 5.0 and p["max_minutes"] == 240


# ---- scorer ----

ROWS = [
    {"tier": 4, "features": {"n_lyrics": 3, "has_ma": True, "assoc_label_t34": 1.0}},
    {"tier": 0, "features": {"n_lyrics": 0, "n_disavowal": 2, "junk": "text"}},
    {"tier": 2, "features": None},
]


def test_feature_names_and_matrix():
    names = S.feature_names(ROWS)
    assert names == ["assoc_label_t34", "has_ma", "junk", "n_disavowal", "n_lyrics"]
    x = S.feature_matrix(ROWS, names)
    assert x.dtype == np.float32
    assert x.tolist() == [[1.0, 1.0, 0.0, 0.0, 3.0], [0.0, 0.0, 0.0, 2.0, 0.0], [0.0] * 5]
    # A feature the model does not know is ignored; a known one that is missing is 0.
    assert S.feature_matrix([{"features": {"new": 9, "n_lyrics": 1}}], names).tolist() == [
        [0.0, 0.0, 0.0, 0.0, 1.0]
    ]


def test_targets_follow_the_contract():
    t = S.targets([0, 1, 2, 3, 4])
    assert t["serious"].tolist() == [0, 0, 0, 1, 1]
    assert t["explicit"].tolist() == [0, 0, 0, 0, 1]
    assert t["concern"].tolist() == [0, 1, 1, 1, 1]


def test_constraints_and_hidden_columns():
    names = ["assoc_label_t34", "n_disavowal", "n_lyrics", "share_crowd", "years_since_latest_support"]
    assert S.monotone_constraints("serious", names) == [0, -1, 1, 0, 0]
    assert S.monotone_constraints("concern", names) == [1, -1, 1, 0, 1]
    assert S.hidden_columns("serious", names) == [0, 4] == S.hidden_columns("explicit", names)
    assert S.hidden_columns("concern", names) == []


def test_feature_spec_shape():
    assert S.feature_spec(["a", "b"]) == {
        "format": 1,
        "input": "features",
        "features": ["a", "b"],
        "outputs": ["p_serious", "p_explicit", "p_concern"],
    }


def test_theta_zero_fp_and_parity_rows():
    scores = np.array([0.9, 0.8, 0.3, 0.6])
    positive = np.array([True, True, False, False])
    theta = S.theta_zero_fp(scores, positive)
    assert theta == pytest.approx(0.65, abs=1e-6)
    assert not (scores[~positive] >= theta).any()
    x = np.array([[0.0, 1.0], [2.0, 5.0]], dtype=np.float32)
    rows = S.parity_rows(x, seed=3, n=250)
    assert rows.shape == (250, 2) and rows.dtype == np.float32
    assert rows[:, 0].min() >= 0.0 and rows[:, 0].max() <= 2.0 and rows[:, 1].max() <= 5.0
    assert (rows == S.parity_rows(x, seed=3, n=250)).all()
