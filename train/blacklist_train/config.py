"""Settings of the trainer process.

Two naming schemes are accepted, because CONTRACT.md (provisional names) and
`deploy/docker-compose.yml` (what the container really gets) differ:

| Setting            | CONTRACT.md           | Compose / bb-core convention                                     |
|--------------------|-----------------------|------------------------------------------------------------------|
| database URL       | `BB_DATABASE_URL`     | `BB_SECRETS_FILE` (YAML) -> `database.url`; `BB_DATABASE__URL`   |
| S3 endpoint        | `BB_S3_ENDPOINT`      | `BB_CONFIG_DIR`/default.toml + `<BB_PROFILE>`.toml -> `[object_store] endpoint`; `BB_OBJECT_STORE__ENDPOINT` |
| S3 keys            | `BB_S3_ACCESS_KEY`, `BB_S3_SECRET_KEY` | secrets YAML -> `secrets.s3_access_key`, `secrets.s3_secret_key`; `BB_SECRETS__S3_*` |
| models bucket      | `BB_MODELS_BUCKET`    | `[object_store.buckets] models`                                  |
| base checkpoints   | `BB_BASE_MODELS_DIR`  | `MODELS_DIR`                                                     |
| scratch directory  | `BB_TRAIN_WORKDIR`    | `TRAIN_TMP_DIR`                                                  |

The first source that has a value wins, left to right. Trainer-only tunables
are `TRAIN_*` (not `BB_*`: bb-core rejects unknown `BB_` variables and the GPU
agent follows the same rule with `TRAIN_JOB_ID`).
"""

from __future__ import annotations

import os
import tempfile
import tomllib
from collections.abc import Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

DEFAULT_SECRETS_FILE = "/run/secrets/bb.yaml"
DEFAULT_CONFIG_DIR = "/app/config"
DEFAULT_MODELS_LOCK = "/app/deploy/models.lock"


@dataclass(frozen=True)
class Hyper:
    """Training hyper-parameters. Defaults fit a GTX 1080 Ti (11 GB, FP32 only)."""

    max_length: int = 512
    batch_size: int = 8  # per step on the GPU; effective batch = batch_size * grad_accum
    grad_accum: int = 4
    eval_batch_size: int = 32
    epochs: int = 3
    lr: float = 2e-5
    weight_decay: float = 0.01
    warmup_ratio: float = 0.06
    max_grad_norm: float = 1.0
    patience: int = 1  # epochs without a better validation loss before stopping
    min_examples: int = 200  # fewer training examples -> the run is skipped
    min_val_clicks: int = 50  # at least this many val clicks -> early stopping uses clicks only
    parity_samples: int = 512  # windows used for the PyTorch/FP32/INT8 parity checks
    opset: int = 17
    device: str = ""  # "" = cuda when available, else cpu
    scorer_min_serious: int = 40
    scorer_min_other: int = 120


@dataclass(frozen=True)
class Settings:
    database_url: str = ""
    s3_endpoint: str = ""
    s3_region: str = "garage"
    s3_path_style: bool = True
    s3_access_key: str = ""
    s3_secret_key: str = ""
    models_bucket: str = "models"
    base_models_dir: str = "/models"
    workdir: str = ""
    models_lock: str = DEFAULT_MODELS_LOCK
    allow_unlocked_base: bool = False
    train_job_id: str = ""
    # Defaults for --standalone (a managed run takes them from train_run.params).
    seed: int = 20261124
    click_weight: float = 5.0
    max_minutes: int = 240
    hyper: Hyper = field(default_factory=Hyper)

    def missing_for_training(self) -> list[str]:
        """Names of settings a real (non dry-run) run cannot do without."""
        missing = []
        if not self.database_url:
            missing.append("database URL (BB_DATABASE_URL or database.url in BB_SECRETS_FILE)")
        if not self.s3_endpoint:
            missing.append("S3 endpoint (BB_S3_ENDPOINT or [object_store] endpoint)")
        if not self.s3_access_key or not self.s3_secret_key:
            missing.append("S3 keys (BB_S3_ACCESS_KEY/BB_S3_SECRET_KEY or secrets.s3_* in BB_SECRETS_FILE)")
        return missing


def _dig(tree: Any, *path: str) -> Any:
    for key in path:
        if not isinstance(tree, Mapping) or key not in tree:
            return None
        tree = tree[key]
    return tree


def _merge(base: dict[str, Any], over: Mapping[str, Any]) -> dict[str, Any]:
    for key, value in over.items():
        if isinstance(value, Mapping) and isinstance(base.get(key), dict):
            _merge(base[key], value)
        else:
            base[key] = dict(value) if isinstance(value, Mapping) else value
    return base


def load_toml_config(config_dir: str, profile: str) -> dict[str, Any]:
    """`default.toml` overlaid with `<profile>.toml`, like bb-core. Missing files are skipped."""
    tree: dict[str, Any] = {}
    for name in ("default.toml", f"{profile}.toml"):
        path = Path(config_dir) / name
        if path.is_file():
            with open(path, "rb") as f:
                _merge(tree, tomllib.load(f))
    return tree


def load_secrets(path: str) -> dict[str, Any]:
    """The sops-decrypted YAML document of the `trainer` service (see config/secrets.example.yaml)."""
    if not path or not Path(path).is_file():
        return {}
    import yaml  # pyyaml; imported here so the pure modules do not need it

    with open(path, encoding="utf-8") as f:
        doc = yaml.safe_load(f)
    return doc if isinstance(doc, dict) else {}


def _first(*values: Any) -> Any:
    for v in values:
        if v is not None and v != "":
            return v
    return None


def _truthy(value: Any) -> bool:
    return str(value).strip().lower() in ("1", "true", "yes", "on")


def _hyper(env: Mapping[str, str]) -> Hyper:
    base = Hyper()
    values: dict[str, Any] = {}
    for name, default in base.__dict__.items():
        raw = env.get(f"TRAIN_{name.upper()}")
        if raw is None or raw == "":
            continue
        values[name] = type(default)(raw)
    return Hyper(**values)


def load_settings(env: Mapping[str, str] | None = None) -> Settings:
    """Resolves the settings from the environment, the secrets file and the config TOMLs."""
    env = os.environ if env is None else env
    profile = env.get("BB_PROFILE") or "personal"
    config_dir = env.get("BB_CONFIG_DIR") or DEFAULT_CONFIG_DIR
    toml = load_toml_config(config_dir, profile)
    secrets_path = env.get("BB_SECRETS_FILE") or DEFAULT_SECRETS_FILE
    secrets = load_secrets(secrets_path)

    path_style = _first(
        env.get("BB_OBJECT_STORE__PATH_STYLE"), _dig(toml, "object_store", "path_style"), True
    )
    workdir = _first(env.get("BB_TRAIN_WORKDIR"), env.get("TRAIN_TMP_DIR"))
    if not workdir:
        workdir = str(Path(tempfile.gettempdir()) / "blacklist-train")

    return Settings(
        database_url=str(
            _first(env.get("BB_DATABASE_URL"), env.get("BB_DATABASE__URL"), _dig(secrets, "database", "url"))
            or ""
        ),
        s3_endpoint=str(
            _first(
                env.get("BB_S3_ENDPOINT"),
                env.get("BB_OBJECT_STORE__ENDPOINT"),
                _dig(toml, "object_store", "endpoint"),
            )
            or ""
        ),
        s3_region=str(
            _first(env.get("BB_OBJECT_STORE__REGION"), _dig(toml, "object_store", "region"), "garage")
        ),
        s3_path_style=path_style if isinstance(path_style, bool) else _truthy(path_style),
        s3_access_key=str(
            _first(
                env.get("BB_S3_ACCESS_KEY"),
                env.get("BB_SECRETS__S3_ACCESS_KEY"),
                _dig(secrets, "secrets", "s3_access_key"),
            )
            or ""
        ),
        s3_secret_key=str(
            _first(
                env.get("BB_S3_SECRET_KEY"),
                env.get("BB_SECRETS__S3_SECRET_KEY"),
                _dig(secrets, "secrets", "s3_secret_key"),
            )
            or ""
        ),
        models_bucket=str(
            _first(env.get("BB_MODELS_BUCKET"), _dig(toml, "object_store", "buckets", "models"), "models")
        ),
        base_models_dir=str(_first(env.get("BB_BASE_MODELS_DIR"), env.get("MODELS_DIR"), "/models")),
        workdir=str(workdir),
        models_lock=str(_first(env.get("TRAIN_MODELS_LOCK"), DEFAULT_MODELS_LOCK)),
        allow_unlocked_base=_truthy(env.get("TRAIN_ALLOW_UNLOCKED_BASE", "")),
        train_job_id=env.get("TRAIN_JOB_ID", ""),
        seed=int(_first(env.get("TRAIN_SEED"), _dig(toml, "train", "seed"), 20261124)),
        click_weight=float(_first(env.get("TRAIN_CLICK_WEIGHT"), _dig(toml, "train", "click_weight"), 5.0)),
        max_minutes=int(
            _first(env.get("TRAIN_MAX_MINUTES"), _dig(toml, "gpu", "schedule", "training_max_minutes"), 240)
        ),
        hyper=_hyper(env),
    )


def standalone_params(stage: str, settings: Settings) -> dict[str, Any]:
    """`train_run.params` for a run without a `train_run` row (CONTRACT.md section 1)."""
    return {
        "v": 1,
        "stage": stage,
        "seed": settings.seed,
        "click_weight": settings.click_weight,
        "teacher_version": None,  # filled from the training rows
        "input_format": "in1",
        "max_minutes": settings.max_minutes,
        "artefact_prefix": f"models/{stage}/",
    }
