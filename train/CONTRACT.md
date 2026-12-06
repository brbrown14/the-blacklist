# Trainer contract

What the `trainer` container (Python, `train/`) must read, write and signal so that the Rust side
(`crates/bb-analysis/src/learning/`, `crates/bb-core/src/inference/`) can run, gate and load its models.
This file is the whole interface. The Rust worker never runs Python and the trainer never promotes a model.

Rust sources of truth, when in doubt: `bb_core::inference` (`Calibration`, `labels`, `load.rs`, `scorer.rs`,
`translate.rs`), `bb_analysis::teacher::{inputs, label}`, `bb_analysis::learning::{train, refset, gate}`,
migration `crates/bb-db/migrations/20261201000017_learning.sql`.

## 1. How a run starts and ends

```
maint.retrain_plan ──► job model.train(stage) ──► train_run row (status=requested)
                                               └► gpu_mode.note = 'train:<stage>' + NOTIFY bb_gpu_mode,'train'
bb-gpu-agent (host) sees desired=actual='training' and note 'train:<stage>'
        └► docker compose --profile train run --rm trainer <stage>
trainer ──► train_run.status: running ──► succeeded | failed | skipped
model.train (polling train_run) ──► enqueues model.evaluate(<version>) ──► promotion gate
```

1. The worker leases `model.train` only while the GPU mode row is confirmed `training`
   (`gpu_mode.desired = actual = 'training'`). The handler **does not start the trainer**. It inserts a
   `train_run` row (`id` = the job ID, `status = 'requested'`, `params` below), writes
   `gpu_mode.note = 'train:<stage>'` and issues `NOTIFY bb_gpu_mode, 'train'`.
2. **`bb-gpu-agent` starts the trainer.** On that notification (and on its normal poll) it reads `gpu_mode`;
   when `desired = actual = 'training'` and `note` matches `^train:(s1|s2|s3|s4|s5|scorer)$` it runs
   `docker compose --profile train run --rm trainer <stage>`, one run at a time. The stage name from the fixed
   list is the only value taken from the database. Notes `train:idle` and `scheduler` mean "do nothing".
3. The trainer finds its run: the newest `train_run` with `stage = <stage>` and `status = 'requested'`.
   If there is none it exits 0 without doing anything (this makes a repeated start harmless).
   It then sets `status = 'running', started_at = now()` with
   `UPDATE … WHERE id = $1 AND status = 'requested'` and proceeds only if one row was updated.
4. While training it sets `heartbeat_at = now()` at least every 5 minutes.
5. It ends the run with exactly one of:
   - `status = 'succeeded', model_version = '<version>', finished_at = now()`, after the artefact is
     uploaded **and** the `model_version` row is inserted (section 7);
   - `status = 'skipped', error = '<reason>'` (not enough data, nothing changed);
   - `status = 'failed', error = '<short message>'`.
6. The handler polls `train_run` every 15 s. On `succeeded` it checks that `model_version.version` exists and
   enqueues `model.evaluate`. A run still open after `params.max_minutes` + 15 minutes is closed as `failed`
   by the worker; a trainer that finds its run no longer `running` must stop and must not register a model.

With `[gpu] enabled = false` the worker never leases `model.train`. Training is then manual: run the trainer
with `--standalone` (no `train_run` row), then `bb-cli model evaluate <version>`.

### Invocation

```
trainer <stage> [--standalone] [--dry-run]        stage ∈ s1 s2 s3 s4 s5 scorer
```

| Env var | Meaning |
|---|---|
| `BB_DATABASE_URL` | Postgres URL for role `bb_trainer` |
| `BB_S3_ENDPOINT`, `BB_S3_ACCESS_KEY`, `BB_S3_SECRET_KEY` | Object store; the trainer's key may write the `models` bucket only |
| `BB_MODELS_BUCKET` | Bucket name (default `models`) |
| `BB_BASE_MODELS_DIR` | Read-only mount with the base checkpoints listed in `deploy/models.lock` |
| `BB_TRAIN_WORKDIR` | Scratch directory |

Exit code 0 for `succeeded` and `skipped`, non-zero for `failed` (the row is still the signal).

`train_run.params` (written by Rust, read by the trainer; unknown keys must be ignored):

```json
{"v": 1, "stage": "s4", "seed": 20261124, "click_weight": 5.0,
 "teacher_version": "qwen3-8b-q5_k_m@3f9c2a7d1b0e/extract@1+verify@1",
 "input_format": "in1", "max_minutes": 240, "artefact_prefix": "models/s4/"}
```

### What `bb_trainer` may do

`SELECT` on `train_label`, `weak_label`, `claim`, `usable_claim`, `chunk`, `chunk_mention`, `chunk_relevance`,
`analysis_run`, `run_chunk`, `entity`, `entity_alias`, `entity_resolved`, `edge`, `review_action`,
`model_version`, `ref_group`, `ref_group_member`, `train_run`, and the views `ref_example_trainable`,
`ref_band_trainable`. `INSERT` on `model_version` (a trigger forces `status = 'candidate'`).
`UPDATE (status, started_at, heartbeat_at, finished_at, model_version, error)` on `train_run`.
Nothing else: no `assessment`, `spot_check`, `job`, `gpu_mode`, `source_doc`, and not the base tables
`ref_example` / `ref_band`. **The `test` split is sealed.** Use only the `*_trainable` views for review
labels; never rebuild reference labels from `claim` + `review_action` + `ref_group`.

## 2. Label sets and order (`bb_core::inference::labels`)

| Stage | Head | Labels in logit order |
|---|---|---|
| S1 | `relevance` | `not_relevant`, `relevant` |
| S2 | `tags` | `O`, then `B-`/`I-` for `EVIDENCE`, `SPEAKER`, `REL_ENTITY`, `DATE`: `O, B-EVIDENCE, I-EVIDENCE, B-SPEAKER, I-SPEAKER, B-REL_ENTITY, I-REL_ENTITY, B-DATE, I-DATE` |
| S3 | `type` | `self_identification, lyrics, imagery, statement, member_org_membership, conviction, label_affiliation, festival, split, disavowal, accusation_only, denial, none` |
| S3 | `polarity` | `supports`, `refutes`, `neutral` |
| S4 | `subject` | `yes`, `no`, `cannot_tell` |
| S5 | `nli` | `entailment`, `neutral`, `contradiction` |

The order actually used is whatever `calibration.json` lists in `heads[].labels`; write the order above.
Threshold names (`labels::theta`): `theta_1` (S1), `theta_type` (S3), `theta_subject` (S4), `theta_sup`,
`theta_uns`, `theta_con` (S5), `theta_tr` (S6).

## 3. Model inputs (`bb_analysis::teacher::inputs`, format `in1`)

Every training row stores its input strings ready-made. **Do not rebuild inputs in Python**; tokenise the
stored `a` / `b` strings as a sequence pair. The span marker is `⟨e⟩ ` … ` ⟨/e⟩` (U+27E8, U+27E9).

| Stage | `a` | `b` |
|---|---|---|
| S1 | target card (`located.card`) | whole chunk text (`chunk.text`) |
| S2 | chunk text (single sequence) | — |
| S3 | target card | chunk text ±600 bytes around the span, span marked |
| S4 | target card | last 600 bytes of the previous chunk, newline, the S3 window |
| S5 | the S3 window (premise) | hypothesis sentence about the target |

All offsets are **byte offsets into `chunk.text` (UTF-8)**, end exclusive; `start_char` / `end_char` are the
same positions in Unicode code points.

## 4. Training data

### 4.1 Teacher labels: `train_label`

Columns: `id uuid`, `chunk_id`, `entity_id`, `card_hash bytea`, `teacher_version text`,
`stream` (`uncertainty|disagreement|coverage|fresh|random`), `status`
(`queued|kept|negative|discarded|superseded_by_review`), `payload jsonb`, `located jsonb`, `lang`,
`sampled_at`, `labelled_at`, `superseded_by`.

Use rows with `status IN ('kept','negative')`, `located->>'v' = '1'`,
`located->>'input_format' = params.input_format` and **`located->>'split' = 'train'`**.
`split = 'tune'` rows (half of the `random` stream) are for threshold and temperature calibration only;
`split = 'gate'` rows are the promotion gate's hold-out and **must not be read for training or calibration**.
Never use `discarded` or `superseded_by_review` rows. `payload` is the raw teacher output, kept for audit:

```json
{"extract": {"claims": [ … teacher_extract_v1 … ]},
 "verify": [{"claim": 0, "result": {"rationale": "…", "subject_is_target": "yes", "verdict": "supported"}}],
 "schema": {"extract": "teacher_extract_v1", "verify": "teacher_verify_v1"}, "teacher": "qwen3-8b-q5_k_m@3f9c2a7d1b0e"}
```

`located` (version 1) is the training document. Full example (`status = 'kept'`):

```json
{
  "v": 1, "input_format": "in1", "split": "train",
  "card": "Ashen Verdict (band, Norway, active 1994–) …", "card_hash": "9f…", "target_name": "Ashen Verdict",
  "prev_tail": "…last 600 bytes of the previous chunk…",
  "s1": {"label": "relevant", "use": true},
  "s2": {"complete": true, "spans": [
    {"label": "EVIDENCE", "start": 18, "end": 82, "start_char": 18, "end_char": 82},
    {"label": "SPEAKER",  "start": 18, "end": 23, "start_char": 18, "end_char": 23},
    {"label": "DATE",     "start": 3,  "end": 7,  "start_char": 3,  "end_char": 7}]},
  "claims": [
    {"i": 0, "status": "located", "about_target": true,
     "quote": {"start": 18, "end": 82, "start_char": 18, "end_char": 82, "how": "exact"},
     "verdict": "supported",
     "s3": {"claim_type": "statement", "polarity": "supports"},
     "s4": {"label": "yes"},
     "s5": {"label": "entailment", "hypothesis": "A member of Ashen Verdict made a statement endorsing far-right, racist or antisemitic views."},
     "use": {"s2": true, "s3": true, "s4": true, "s5": true},
     "inputs": {"s3": {"a": "<card>", "b": "…⟨e⟩ Hrafn said: … ⟨/e⟩…"},
                "s4": {"a": "<card>", "b": "<prev_tail>\n…⟨e⟩ … ⟨/e⟩…"},
                "s5": {"a": "…⟨e⟩ … ⟨/e⟩…", "b": "<hypothesis>"}},
     "s5_extra": []},
    {"i": 1, "status": "rejected", "reject": "quote_not_found", "about_target": true}
  ],
  "counts": {"claims": 2, "located": 1, "rejected": 1}
}
```

How to read it, per stage:

| Stage | Examples |
|---|---|
| S1 | One per row with `s1.use = true`: pair (`card`, `chunk.text`), label `s1.label`. `negative` rows are `not_relevant`. |
| S2 | One per row with `s2.complete = true`: tag `chunk.text` with the `spans` (BIO), everything else `O`. `negative` rows are all-`O`. Rows with `complete = false` may be used only with the loss masked outside the listed spans. |
| S3 | Per claim with `use.s3`: `inputs.s3`, labels `s3.claim_type` (may be `none`) and `s3.polarity`. |
| S4 | Per claim with `use.s4`: `inputs.s4`, label `s4.label`. |
| S5 | Per claim with `use.s5`: `inputs.s5`, label `s5.label`; plus every `s5_extra[]` item (`{"a","b","label"}`, used for `contradiction`). |

Facts behind the fields: a quote that the locator could not find verbatim is `status = "rejected"` and has no
targets (it is never repaired). `verdict` is the teacher's verification verdict; a claim the extractor marked
as about someone else gets `verdict = "wrong_subject"`, `s4.label = "no"` without a verification call.
`supported` → S5 `entailment`; `unsupported` → S5 `neutral` and S3 `none`; `wrong_subject` → S4 `no`
(S3 keeps the type); `unclear` → no S3/S5 example. Polarity is normalised: `disavowal`, `denial` → `refutes`;
`accusation_only` → `supports`.

### 4.2 Review clicks: `ref_example_trainable` (weight `params.click_weight`)

One row per reviewed claim, built by Rust from `claim.review_status` and the latest `review_action`
(`after.reason_code`). Columns: `claim_id`, `entity_id`, `chunk_id`, `lang`,
`decision` (`approved|rejected|manual`), `reason_code`, `labels jsonb`, `inputs jsonb`, `review_action_id`,
`as_of`, `updated_at`, `group_id`, `split` (`train|val`; use `train` to fit, `val` for early stopping and
calibration). Join `chunk` for the text.

```json
labels: {"s1": {"label": "relevant", "use": true},
         "s2": {"span": {"start": 18, "end": 82, "start_char": 18, "end_char": 82}, "label": "EVIDENCE", "use": true},
         "s3": {"claim_type": "statement", "polarity": "supports", "use": true},
         "s4": {"label": "yes", "use": true},
         "s5": {"label": "entailment", "use": true},
         "corrected_from": null}
inputs: {"input_format": "in1", "card": "<card>", "target_name": "Ashen Verdict",
         "s3": {"a": "…", "b": "…"}, "s4": {"a": "…", "b": "…"}, "s5": {"a": "…", "b": "…"}}
```

Use a stage only when its `use` is true. Mapping applied by Rust:

| Click | S2 span | S3 | S4 | S5 |
|---|---|---|---|---|
| approve, or a claim written by the reviewer (`manual`) | yes | type + polarity | `yes` | `entailment` |
| reject `wrong_subject` | yes | type + polarity | `no` | — |
| reject `not_supported`, `quote_out_of_context` | — | — | — | `neutral` |
| reject `satire_or_fiction` | — | `none` | — | — |
| reject `source_unreliable`, `duplicate`, `stale`, `other` | no row | | | |

A reclassification shows as the corrected `s3.claim_type` with the old type in `corrected_from`. For S2 a
click gives one positive span only: mask the loss outside it. A click that contradicts a teacher row has
already turned that row into `superseded_by_review`.

The raw clicks are also readable in `review_action` (`id, actor_id, action, target_type, target_id, reason,
before, after, at`; e.g. `{"action": "claim.reject", "target_type": "claim", "after": {"reason_code":
"wrong_subject"}}`), for the data manifest only.

### 4.3 Band labels (scorer): `ref_band_trainable`

Columns: `entity_id`, `tier` (reviewer-confirmed, 0–4), `system_tier`, `origin` (`review|spot_check`),
`hard_negative bool`, `assessment_id`, `features jsonb` (object: feature name → number or boolean; missing = 0),
`as_of`, `group_id`, `split` (`train|val`). Targets: `p_serious` = tier ∈ {3,4}, `p_explicit` = tier 4,
`p_concern` = tier ≥ 1.

### 4.4 Weak labels: `weak_label`

`(id, entity_id | chunk_id, source, signal, value real, observed_at)`, e.g.
`{"entity_id": "…", "source": "metal_archives", "signal": "hn_pagan", "value": 1.0}`. Signals:
`positive_prior`, `association_prior`, `hn_pagan`, `hn_war`, `hn_satanic`, `hn_namesake`, `uncertain`.
Low trust: allowed for sampling weights, hard-negative mining and provisional metrics; **never the only label
of a training example** and never a scorer target.

### 4.5 Splits

`ref_group(id, split, assigned_at, seed)` and `ref_group_member(group_id, entity_id)`; a group's split never
changes and linked bands share a group. Teacher rows of an entity whose group is `val` or `test` must be
left out of training: `LEFT JOIN ref_group_member m ON m.entity_id = train_label.entity_id LEFT JOIN
ref_group g ON g.id = m.group_id WHERE g.split IS NULL OR g.split = 'train'`.

## 5. Artefacts: `models/<stage>/<version>/` in the `models` bucket

Never overwrite an existing prefix.

| File | Stages | Content |
|---|---|---|
| `model.fp32.onnx` | S1–S5 | FP32 graph (CUDA provider) |
| `model.int8.onnx` | S1–S5 | INT8 graph (CPU provider); must agree with FP32 on ≥ 99% of argmax decisions (S2: ≥ 99% of tokens, ≥ 98% identical span sets) |
| `tokenizer.json` | S1–S5 | Hugging Face `tokenizers` file |
| `calibration.json` | S1–S5, optional for scorer | below |
| `metrics.json` | all | free-form training and validation metrics |
| `manifest.json` | all | training-row IDs and hashes (also stored in `model_version.data_manifest`) |
| `scorer.onnx`, `feature_spec.json` | scorer | below |

`calibration.json`, exactly as `bb_core::inference::Calibration` parses it:

```json
{
  "format": 1,
  "stage": "s3",
  "inputs": ["input_ids", "attention_mask"],
  "heads": [
    {"name": "type", "output": "logits_type", "temperature": 1.31,
     "labels": ["self_identification", "lyrics", "imagery", "statement", "member_org_membership", "conviction",
                "label_affiliation", "festival", "split", "disavowal", "accusation_only", "denial", "none"]},
    {"name": "polarity", "output": "logits_polarity", "temperature": 1.12,
     "labels": ["supports", "refutes", "neutral"]}
  ],
  "thresholds": {"theta_type": 0.55},
  "max_length": 512,
  "pad_token_id": 0,
  "extra": {"truncation": "only_second"}
}
```

- `inputs`: graph input names in feed order (default `["input_ids","attention_mask"]`).
- `heads[].output`: the graph output holding that head's logits (default `"logits"`); `[batch, n_labels]`,
  for S2 `[batch, seq, n_tags]`. S1, S4, S5 and S2 have exactly one head; S3 has `type` then `polarity`.
- `heads[].temperature`: softmax temperature fitted on `val` / `tune` (default 1.0).
- `thresholds`: S1 `theta_1` (chosen for recall ≥ 0.98); S3 `theta_type`; S4 `theta_subject`;
  S5 `theta_sup`, `theta_uns`, `theta_con`. `[chain.thresholds]` in the config may override them.
- `pad_token_id`: default 1 (XLM-R); 0 for mDeBERTa.
- `extra.truncation`: `only_second` (S1, S3, S4: card first), `only_first` (S5: premise first) or `longest_first`.
- `extra.positive_index` (S1, optional): index of `relevant` when the labels are not in the default order.
- S6 is not trained here. Its bundle keeps `"stage": "s6"`, `thresholds.theta_tr` and
  `extra.languages`: `{"pl": {"model": "opus-mt-pl-en", "dir": "pl", "decoder_start_token_id": 63429,
  "eos_token_id": 0, "pad_token_id": 63429}, …}` with files `<dir>/encoder_model.{fp32,int8}.onnx`,
  `<dir>/decoder_model.{fp32,int8}.onnx`, `<dir>/tokenizer.json`.

Scorer: `scorer.onnx` takes `features: float32[N, F]` and returns `p_serious`, `p_explicit`, `p_concern`
(each `float32[N]` or `[N, 1]`). `feature_spec.json`, exactly as `FeatureSpec` parses it:

```json
{"format": 1, "input": "features",
 "features": ["n_claims_supported", "max_severity", "…"],
 "outputs": ["p_serious", "p_explicit", "p_concern"]}
```

Feature names are the keys of `ref_band_trainable.features`; the order in `features` is the column order.
An optional scorer `calibration.json` (same format, `"stage": "scorer"`, `"heads": []`) may carry
`thresholds.theta_serious` (the gate uses 0.5 without it). Also write `parity.jsonl`
(`{"features": […], "p_serious": …, …}` per line, ≥ 200 rows; the ONNX output must match the source model
within 1e-5).

## 6. Version stamp and hashes

- file hash = lowercase hex SHA-256 of the file bytes;
- `combined` = SHA-256 over the concatenation, for **every** file under the artefact directory sorted by
  relative path (forward slashes), of `"<relative path>\0<file sha256 hex>\n"`
  (same as `bb_core::inference::load::combined_sha256`; the loader re-computes it and refuses a mismatch);
- `version = "<stage>@<combined[:12]>"`, prefix `models/<stage>/<version>/`.

Because the hash covers every file, `manifest.json` and `metrics.json` cannot contain the version or the
combined hash. Compute hashes last, then upload.

## 7. The `model_version` row

Insert after the upload has finished, before closing the run:

```sql
INSERT INTO model_version (id, role, version, base_checkpoint, sha256, artefact_prefix, metrics, data_manifest, teacher_version)
VALUES (gen_random_uuid(), 's4', 's4@0123456789ab', 'mdeberta-v3-base',
        '{"combined": "<64 hex>", "files": {"model.fp32.onnx": "<hex>", "model.int8.onnx": "<hex>",
          "tokenizer.json": "<hex>", "calibration.json": "<hex>", "metrics.json": "<hex>", "manifest.json": "<hex>"}}',
        'models/s4/s4@0123456789ab/',
        '{"train": {…}, "val": {…}}',
        '{"train_label_ids_sha256": "<hex>", "n_teacher": 18234, "n_clicks": 212, "ref_example_ids": ["…"], "train_run": "<uuid>"}',
        'qwen3-8b-q5_k_m@3f9c2a7d1b0e/extract@1+verify@1');
```

`role` ∈ `s1…s6, scorer`; `version` is unique (a second insert of the same artefact fails: treat it as
`skipped`, "identical artefact"); `status` is forced to `candidate`. Keep `metrics` free of a top-level
`gate` key: the worker stores the promotion-gate report there (`metrics.gate`: `gate_mode`
`provisional|reviewed`, checks P1–P6, `outcome`).

## 8. What happens next (for orientation)

`model.evaluate` loads the candidate through `bb_core::inference`, compares it with the active model on the
teacher `gate` hold-out (provisional mode) or the `val` clicks (reviewed mode), checks INT8/FP32 parity,
churn and the sealed test split, then sets `rejected`, `awaiting_approval`, or activates it and re-extracts.
Headline metrics: S1 `recall`, `pass_rate`↓; S2 `f1_overlap`, `f1_exact`; S3 `macro_f1`, `polarity_accuracy`;
S4 `accuracy`, `trap_rate`↓; S5 `supported_precision`, `supported_recall`; scorer
`serious_recall_at_zero_fp`, `t4_recall`, `ece`↓.
