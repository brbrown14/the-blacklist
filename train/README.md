# blacklist-train

The trainer of The Blacklist: fine-tunes the chain stages S1–S5 from their base
checkpoints and trains the scorer, exports ONNX (FP32 for CUDA, INT8 for CPU,
never FP16), calibrates, and registers the result as a `candidate` in
`model_version`. It runs only in the `trainer` container (`bb-trainer` image),
never on the run-time path, and it never promotes a model: that is the worker's
promotion gate.

The interface with the Rust side is [`CONTRACT.md`](CONTRACT.md). Background:
`docs/07-evaluation-gold-set/continuous-learning.md` and `scorer-training.md`.

**Nothing in this package has been run yet.** It was written without a Python
environment; every third-party API call is from memory. The module docstrings
list what is unverified. The first thing to do is `uv lock`, `uv run pytest`,
then a `--dry-run` against a database.

## Command line

```
python -m blacklist_train <stage> [--standalone] [--dry-run] [--force]
        stage: s1 | s2 | s3 | s4 | s5 | scorer
```

| Mode | What happens |
|---|---|
| default | Takes the newest `train_run` row of the stage with `status = 'requested'`, sets it `running`, heartbeats every minute, ends it `succeeded` / `skipped` / `failed`. No such row: exits 0 and does nothing. |
| `--standalone` | No `train_run` row. Parameters come from the config (`[train] seed`, `click_weight`, `[gpu.schedule] training_max_minutes`). Afterwards: `bb-cli model evaluate <version>`. |
| `--dry-run` | Loads the data, prints row / example / class counts and the data fingerprint as JSON. No training, no upload, no database write. |
| `--force` | Trains even when the rows and settings equal those of the newest registered version (otherwise `skipped: nothing changed`). |

Exit code 0 for succeeded, skipped and nothing-to-do; 1 for failed. S6
(opus-mt) is not trained and this package has no command for it.

## Environment

The contract's variable names and the ones `deploy/docker-compose.yml` really
passes differ; both are read, the contract's name first.

| Setting | Contract name | What Compose provides |
|---|---|---|
| Database URL (role `bb_trainer`) | `BB_DATABASE_URL` | `BB_SECRETS_FILE` (YAML) → `database.url` |
| S3 endpoint | `BB_S3_ENDPOINT` | `BB_CONFIG_DIR` + `BB_PROFILE` → `[object_store] endpoint` |
| S3 keys | `BB_S3_ACCESS_KEY`, `BB_S3_SECRET_KEY` | secrets YAML → `secrets.s3_access_key`, `secrets.s3_secret_key` |
| Models bucket | `BB_MODELS_BUCKET` | `[object_store.buckets] models` |
| Base checkpoints | `BB_BASE_MODELS_DIR` | `MODELS_DIR` |
| Scratch directory | `BB_TRAIN_WORKDIR` | `TRAIN_TMP_DIR` |

Trainer-only variables: `TRAIN_JOB_ID` (set by the GPU agent; only logged),
`TRAIN_MODELS_LOCK` (default `/app/deploy/models.lock`),
`TRAIN_ALLOW_UNLOCKED_BASE=1` (accept base files whose hash is still a
placeholder in the lock), `TRAIN_SEED`, `TRAIN_CLICK_WEIGHT`,
`TRAIN_MAX_MINUTES`, and one per hyper-parameter of `config.Hyper`:
`TRAIN_BATCH_SIZE` (8), `TRAIN_GRAD_ACCUM` (4), `TRAIN_EPOCHS` (3), `TRAIN_LR`
(2e-5), `TRAIN_MAX_LENGTH` (512), `TRAIN_MIN_EXAMPLES` (200), `TRAIN_DEVICE`,
`TRAIN_OPSET` (17), `TRAIN_SCORER_MIN_SERIOUS` (40), `TRAIN_SCORER_MIN_OTHER`
(120), …

## Base checkpoints

`<base models dir>/<name>/{config.json, model.safetensors, tokenizer.json}`,
where `<name>` is the entry's name in `deploy/models.lock`:
`xlm-roberta-base` (S1–S4) and `mdeberta-v3-base-xnli-multilingual-nli-2mil7`
(S5). `model.safetensors` and `tokenizer.json` are checked against the lock.
`config.json` is needed by `transformers` but is **not in the lock yet**. Every
run starts from the base checkpoint, never from the previous fine-tune.

## What a chain run does

1. Reads `train_label` (`located.split = 'train'`; `tune` for calibration),
   `ref_example_trainable` (`train` to fit at `click_weight`, `val` for early
   stopping and calibration). The teacher `gate` split and the reference `test`
   split are never read; a row of either aborts the run.
2. Builds examples from the stored `a` / `b` strings (inputs are not rebuilt).
3. Fine-tunes in FP32 (no autocast), batch 8 × accumulation 4, linear warm-up
   and decay, early stopping on the validation loss, at most 60% of
   `max_minutes`.
4. Fits one softmax temperature per head and the stage's thresholds.
5. Exports `model.fp32.onnx`, quantises to `model.int8.onnx`, and checks
   PyTorch ↔ FP32 and INT8 ↔ FP32 (≥ 99% equal argmax; S2 also ≥ 98% identical
   span sets). A failed check fails the run.
6. Writes `tokenizer.json` (the base file, unchanged), `calibration.json`,
   `metrics.json`, `manifest.json`; computes the combined hash; uploads to
   `models/<stage>/<stage>@<hash[:12]>/` (never overwriting); inserts the
   `model_version` row and sets the run `succeeded` in one transaction.

The scorer run trains three LightGBM heads on `ref_band_trainable` and writes
`scorer.onnx`, `feature_spec.json`, `calibration.json`, `parity.jsonl`,
`metrics.json`, `manifest.json`.

## Choices the contract leaves open

- **Nested S2 spans.** One token has one tag, but the teacher's spans nest
  (a `SPEAKER` inside its `EVIDENCE` quote). `EVIDENCE` wins on a shared token,
  then `SPEAKER`, `REL_ENTITY`, `DATE`, so a nested speaker is not learned.
- **Long S1 chunks.** A `relevant` chunk longer than the window is `relevant`
  only in the windows that contain part of a located quote; its other windows
  are left out of training.
- **Early stopping** uses the `val` clicks once there are 50 of them; before
  that it also uses the teacher `tune` rows (the contract names `tune` for
  calibration only; docs/07 asks for this in provisional mode).
- **Thresholds.** `theta_1`: recall ≥ 0.98; `theta_type`: best macro-F1 when a
  below-threshold type counts as `none`; `theta_subject`: best F0.5 of `yes`;
  `theta_sup` / `theta_con`: lowest threshold with precision ≥ 0.95 / 0.90;
  `theta_uns`: the chain's default. With fewer than 20 validation positives the
  chain's default is written; `metrics.json` → `val.threshold_source` says which.
- **Scorer.** Targets are the contract's (`p_serious` = tier 3–4). Isotonic
  calibration, the logistic baseline and weak band labels from
  `scorer-training.md` are not implemented.

## Development

```bash
uv sync
uv run pytest      # hashing, input building, BIO tags, calibration maths, manifest, settings
uv run ruff check
```

The tests need only numpy and pyyaml at import time; torch, transformers, onnx
and lightgbm are imported lazily by `chain`, `export`, `encoding` and `scorer`.

| Module | Role |
|---|---|
| `cli`, `pipeline` | Command line; run lifecycle, artefact assembly, upload, registration |
| `config` | Settings from both env naming schemes, the secrets YAML and the config TOMLs |
| `db`, `store` | Postgres (psycopg 3) and the models bucket (boto3) |
| `examples`, `bio`, `encoding` | Rows → examples → BIO tags → encoder windows |
| `chain`, `stage_eval`, `calibration`, `metrics` | Fine-tuning, temperatures, thresholds, metrics |
| `export` | ONNX FP32, INT8 quantisation, FP16 guard, parity |
| `scorer` | LightGBM heads, merged ONNX graph, `feature_spec.json`, parity file |
| `hashing`, `manifest` | Combined SHA-256 (same as `bb_core::inference::load::combined_sha256`), data manifest |
