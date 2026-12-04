# Gates

The main gate is the **promotion gate** (P1–P6, specified in [continuous-learning.md](continuous-learning.md)): every new model version, chain stage or scorer, passes it before it becomes active. Code, config and template changes go through CI gates. CI runners have **no GPU**, so CI runs the chain on CPU INT8; anything that needs the GPU runs on the host ("the box") through a self-hosted job.

```mermaid
flowchart TB
  chg["Change"] --> kind{"What changed?"}
  kind -->|"new model version<br/>(weekly retrain or bb-cli train)"| p["Promotion gate P1–P6<br/>model.evaluate on the box"]
  kind -->|"code, docs, config, summary templates"| a["Gate A: CI, CI subset on CPU INT8"]
  kind -->|"chunking, retrieval, target card,<br/>hypothesis templates, lexicon"| b["Gate B: box, validation split on GPU"]
  kind -->|"rules only"| c["Gate C: CI, rescore on stored claims"]
  kind -->|"teacher prompt or teacher model"| t["Gate T: CI recorded, then box record on teacher-ci"]
  p --> prom["promote (auto, or owner approval)"]
  a --> merge["merge allowed"]
  b --> merge
  c --> merge
  t --> merge
  merge --> relq{"release?"}
  relq -->|yes| d["Gate R: box, full reference set incl. test split"]
  d --> ship["deploy"]
```

In **provisional** gate mode (reference set below its minimum, see [gold-set-spec.md](gold-set-spec.md)) every gate runs, every metric is labelled provisional, and every promotion needs the owner's approval.

## Promotion gate (P1–P6) — every model version

Run by `model.evaluate` on the `gpu` queue, against the active model of the same stage, all other stages fixed at their active versions. The checks P1–P6 and the outcome rules (auto-promote, owner approval, reject) are in [continuous-learning.md](continuous-learning.md). This section fixes the per-stage thresholds that P1 and P4 refer to.

### P1 headline metrics and floors

P1 passes when the candidate is ≥ active − 0.01 on **every** headline metric of its stage, and better on at least one (continuous-learning.md). Floors are the targets of [metrics.md](metrics.md):

| Stage | Headline metrics | Floor |
|---|---|---|
| S1 | recall at `θ₁`; pass rate (lower is better, at equal recall) | recall ≥ 0.98 |
| S2 | span F1 overlap; span F1 exact | overlap F1 ≥ 0.80 |
| S3 | macro-F1 over `claim_type`; polarity accuracy | macro-F1 ≥ 0.75; polarity ≥ 0.90 |
| S4 | accuracy; namesake trap rate (lower is better) | accuracy ≥ 0.90; namesake trap rate ≤ 0.02 |
| S5 | supported precision; supported recall at `θ_sup` | supported precision ≥ 0.95 |
| S6 | faithfulness rate | not more than 5 points below active |
| Scorer | serious recall at zero FP; T4 recall; ECE (lower is better) | serious recall ≥ 0.80; ECE ≤ 0.05 |

- A floor is a target, not a P1 condition. A candidate under its floor can still pass P1 if it beats an active model that is also under it, otherwise learning could never start. The console then marks the stage **below target**, which is escalation trigger 1.
- **Exception:** S5 supported precision < 0.95 and S4 namesake trap rate > 0.02 **block** in `reviewed` mode, because those two feed false positives directly.
- In provisional mode the headline metrics are computed against the teacher hold-out, as continuous-learning.md says.

### P4 INT8 parity

| Stage | Compared | Pass |
|---|---|---|
| S1, S3, S4, S5 | argmax of INT8 (CPU) vs FP32 (GPU) on the validation split | ≥ 99% agreement |
| S2 | token-level BIO argmax; additionally `EVIDENCE` span offsets | ≥ 99% token agreement; ≥ 98% identical spans |
| S6 | — | not applicable (no INT8 export) |
| Scorer | Python vs Rust `ort` ([scorer-training.md](scorer-training.md)) | `|Δp| ≤ 1e-5`, identical `model_tier` |

### P2, P3, P5, P6

As in continuous-learning.md: **zero** T3/T4 false positives on reviewed non-serious bands end to end (E-04); reviewed-decision disagreements counted; churn ≤ 2% with no change in or out of {1, 3, 4} without approval; sealed test run only after P1–P5, logged in `TEST_RUNS.md`, a drop of > 0.02 in any headline metric blocks. Each hard-negative category must also stay at **zero** T3/T4 false positives (part of P2).

## Gate A — CI, every pull request (no GPU)

Runs in the normal CI pipeline against a Postgres container with the CI corpus restored (the CI subset bands and their neighbourhood, a few hundred MB, stored as a CI artefact) and the active INT8 model files (about 1.5 GB, cached by version).

| Check | Pass condition |
|---|---|
| `bb-cli eval run --split ci --models <committed models.json> --provider cpu-int8` | completes; ≤ 1% errored bands |
| Tier and claim changes vs the committed baseline `eval/baselines/ci.json` | none, unless the PR updates the baseline file and explains each change |
| Citation validity, quote invariant | 100%, 0 failures |
| T3/T4 false positives on reviewed CI-subset bands | 0 |
| Association-cap invariant, temporal property tests (dates never lower a tier) | hold |
| **Template validator** (V2–V10) over the templated summaries of every CI-subset band, and over the summaries of every reference band when `config/summary_templates.v*.toml` changes | 100% pass |
| Teacher cassette replay on `teacher-ci` (`eval teacher --mode recorded`) | zero misses, identical `train_label` output |
| Scorer parity test | passes |
| Reference validation (`eval import-reference --check` on the committed snapshot) | passes |
| Duration | under 15 minutes |

Gate A runs on documentation-only changes too: it is cheap, and a design doc change that alters a config default should be caught. What Gate A proves: the code still produces the same result from the same models. It does not prove anything about model quality.

The CI subset is the reference validation split's fixed 50-band subset ([gold-set-spec.md](gold-set-spec.md); formerly CI-50). `models.json` is committed and bumped by the promotion step, so a model promotion produces a baseline update commit, not a red CI.

## Gate B — on the box, for changes to what the models see

Triggered by a label on the pull request, or automatically when the chunking, retrieval or target-card modules, `config/hypotheses.v*.toml`, the lexicon seed or `deploy/models.lock` change. Runs as a self-hosted job on the host with the active models and takes the GPU advisory lock `bb_gpu_exclusive` (it is not a queue job: the `gpu` queue carries only `teacher.label`, `model.train` and `model.evaluate`). Production analysis continues on CPU INT8 meanwhile.

| Check | Pass condition |
|---|---|
| `eval run --split val --provider gpu-fp32` | completes, ≤ 1% errored bands |
| Citation validity | 100% |
| T3/T4 false positives, hard-negative FPs | 0 |
| Per-stage headline metrics | none more than 0.01 below the baseline run |
| T4 recall | not lower than baseline by more than one band |
| Median time per band | not more than 20% above baseline |

A hypothesis-template change invalidates the S5 cache (04) and is cheap to re-verify. A chunking change also invalidates the teacher cassettes and is followed by Gate T. The self-hosted runner executes only jobs from the private repository's protected branches and from pull requests by the owner; it never runs code from forks (see `../08-ops-legal-trust/security.md`).

## Gate C — CI, rules change

`bb-cli eval rescore` on the stored claims of the latest full run (kept as a CI artefact, CPU only, under a minute).

| Check | Pass condition |
|---|---|
| T3/T4 false positives, train (out-of-fold) + validation | 0 |
| T4 recall on validation | ≥ 0.85 or not below baseline |
| Association-cap invariant | holds for every band |
| Every tier change vs baseline | listed in the PR description |

The test split is not touched by Gate C. A scorer change is a model version and goes through the promotion gate.

## Gate T — teacher prompt or teacher model

1. CI: `eval teacher --mode recorded` misses (expected) → the PR needs the box job.
2. Box, teacher GPU mode: `eval teacher --set teacher-ci --mode record`. Pass: teacher precision against the clicked items in the set not lower than the previous cassette by more than the recorded noise spread, no language down by more than 0.05, schema failures ≤ 0.5%. The label diff is attached to the PR. On pass the job commits the cassettes.
3. A teacher change does not change any run-time model by itself. Its effect reaches production only through the next retrain and the promotion gate.

## Gate R — release (full reference set, on the box)

Before each release that changes anything in the analysis path. For the going-public checklist (phase 8), Gate R must pass in **`reviewed`** gate mode; provisional mode is acceptable only in personal mode (G-13).

| Metric | Threshold |
|---|---|
| Citation validity | 100% |
| T3/T4 false positives, test split | 0 |
| T3/T4 false positives, all reviewed non-serious bands | 0 (bound printed, see [metrics.md](metrics.md)) |
| T4 recall, test and pooled | ≥ 0.85 |
| Serious recall, pooled | ≥ 0.80 |
| Under-call rate (T3/T4 shown as T0) | ≤ 0.05; random T0 spot-check estimate printed beside it |
| Stage floors (P1 table) | met, or the stage is on the escalation path with a dated entry |
| Claim precision (reviewed) | ≥ 0.90, `wrong_subject` ≤ 0.02 |
| Namesake trap rate | ≤ 0.02 |
| Retrieval recall@20 after rerank | ≥ 0.85, no language under 0.70 |
| Entity-resolution merge precision | ≥ 0.99, namesake false merges 0 |
| ECE (validation, out-of-fold) | ≤ 0.05 |
| Template validator, forbidden-phrase rate | 100%, 0 |
| Projected throughput, CPU INT8 | ≥ 500 bands/day |
| Teacher precision against clicks, S3 and S5 | ≥ 0.85 |

Each Gate R run on the test split is appended to `TEST_RUNS.md`. A failed Gate R is fixed using train and validation only; the test split's per-band details stay closed except for the list of T3/T4 false positives.

## Escalation triggers

The escalation steps are those of `../00-system-architecture/model-serving.md` (escalation path, steps 1–4). They are all local: hosted APIs and rented GPUs are **not** on the path (OD-9). A step is taken when its trigger holds **after** the cheaper remedies listed with it have been tried.

| Step | Trigger | Try first |
|---|---|---|
| 1 More teacher labels for a stage, from its uncertain region | A stage under its P1 floor for two consecutive weekly runs | Check that the stage had ≥ 500 new teacher labels since its last training; re-choose its threshold on validation |
| 2 Teacher thinking on for that stage, then Qwen3-14B Q4_K_M as teacher for that stage | Teacher precision against clicks < 0.85 for S3 or S5 (or any stage in one language with ≥ 50 clicks) for two weekly reports | Two teacher-prompt revisions through Gate T |
| 3 Stronger base encoder (`microsoft/mdeberta-v3-base` or `xlm-roberta-large`) | After steps 1 and 2: a stage still under its floor for four weekly runs while teacher precision for it is ≥ 0.85 and student–teacher agreement on the random stream is < 0.85 (the student cannot learn what the teacher knows) | Check training data volume and the stage's input truncation |
| 4 A newer local GPU (Turing or newer, 16 GB+) | Step 3 needs `xlm-roberta-large` and CPU INT8 throughput falls under 500 bands/day; or the teacher at step 2 cannot meet 3,000 labels a night; or the 1080 Ti fails (R-02) | — |

Rules that hold at every step:

- A **false-positive gate failure is never answered by lowering review or by relaxing a rule.** It is answered by fixing the cause or by raising thresholds, accepting lower recall.
- Each escalation is itself evaluated through the promotion gate (a new base encoder is a new candidate) or Gate T (a new teacher).
- The decision, the numbers behind it and the date are recorded in `eval/reports/escalations.md`.

## What blocks what

| Failing | Blocks |
|---|---|
| Promotion gate | the candidate (`status = rejected`, report kept); the active model stays. A pass that needs approval leaves it at `status = awaiting_approval` |
| Gate A, B, C or T | merge |
| Gate R | deploy of analysis-path changes; public launch |
| Gate mode `provisional` | auto-promotion (owner approval required); public launch |
| Parity test | use of the scorer; production stays on the previous `scorer_version` or `rules-only` |
