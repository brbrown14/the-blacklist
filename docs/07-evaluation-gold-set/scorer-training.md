# Scorer training

Offline, in Python, under `eval/`. The scorer is retrained in the **weekly learning loop** ([continuous-learning.md](continuous-learning.md)) from reviewed band-level labels of the reference set ([gold-set-spec.md](gold-set-spec.md)), and each result is a candidate in the model registry (role `scorer`) that must pass the promotion gate. The output is three files that the Rust side loads with `ort`:

| File | Content |
|---|---|
| `scorer.onnx` | The gradient-boosted model(s) |
| `calibration.json` | Isotonic breakpoints and decision thresholds |
| `feature_spec.json` | Ordered feature names, types, defaults, monotonic direction |

`scorer_version = gbm@<first 12 hex of sha256(scorer.onnx || calibration.json || feature_spec.json)>`.

Until this exists, production runs with `scorer.mode = "rules-only"` (`scorer_version = rules-only`), which is also the baseline every trained scorer must beat.

## When the first scorer is trained

The gold set assumed about 300 training bands on day one. The reference set **grows with clicks**, so early versions are rules-only until enough reviewed bands exist:

| Reviewed bands in the train split | Scorer |
|---|---|
| < 40 serious or < 120 non-serious (estimate) | **rules-only**. The weekly loop skips scorer training and says so in the report |
| above that, gate mode `provisional` | Trained on reviewed band labels **plus weak band labels at low weight** (0.2, configurable; only bands with a strong weak signal and no click). Promotion always needs the owner's approval |
| gate mode `reviewed` | Trained on reviewed band labels only (weak labels dropped). Auto-promotion allowed under the promotion-gate rules |

Each weekly run retrains only when the train split gained ≥ 30 reviewed bands since the active scorer's training, or when `feature_spec.json` changed.

## What the model predicts

The tiers are not one ordered scale (T1 means "was serious, then disavowed"), and the data set is small, especially at first (it grows with clicks). So the model is **three binary heads**, each simple and each with monotonic constraints, instead of one five-class model:

| Head | Positive class | Trained on | Used for |
|---|---|---|---|
| `serious` | reviewed tier ∈ {3, 4}, or tier 1 (the ties were real) | all train bands | `assessment.score` after calibration; proposes T3/T4 |
| `explicit` | reviewed tier 4 | train bands with tier ∈ {3, 4} | splits T4 from T3 |
| `concern` | reviewed tier ≥ 1 | all train bands | splits T2 from T0 when `serious` is low |

T1 is not predicted by a head. Whether past ties count as disavowed is decided by the rules from the presence of a usable `disavowal` claim dated after the latest tie (see `../04-analysis-engine/scoring.md`). The hard rules wrap all of this at run time; the scorer only proposes `model_tier`.

`model_tier` from the heads (thresholds `θ` are in `calibration.json`):

```
if   p_serious ≥ θ_serious:  4 if p_explicit ≥ θ_explicit else 3
elif p_concern ≥ θ_concern:  2
else:                        0
```

This head layout is the interface with section 04 and is listed as a cross-section item in [decisions.md](decisions.md) (E-03).

## Features

Input is `assessment.features` (JSON object) as written by `bb-analysis`. Training reads it from `features.jsonl` (`bb-cli eval export-features`). `feature_spec.json` fixes the order; the Rust side builds the input tensor from the same file, so the two cannot drift silently.

Feature families (names are owned by 04; this table is what training expects):

| Family | Examples | Monotonic direction for `serious` |
|---|---|---|
| Direct claim counts by type, usable claims only | `n_self_identification`, `n_lyrics`, `n_imagery`, `n_statement`, `n_member_org_membership`, `n_conviction` | + |
| Weighted evidence | `w_direct_sum` (Σ source weight), `w_direct_max` | + |
| Independence | `n_independence_groups_direct`, `n_reputation_tiers_direct` | + |
| Source reputation mix | `share_research`, `share_journalism`, `share_crowd` | none |
| Counter-evidence | `n_denial`, `n_disavowal`, `disavowal_after_last_tie` | − for `n_disavowal`; none for `n_denial` |
| Accusation only | `n_accusation_only` | none (must not push up on its own; checked by a rule and by a test) |
| Recency | `years_since_latest_support`, `years_since_earliest_support`, `years_active_after_last_tie` | **excluded from `serious` and `explicit`**; in `concern` only, non-decreasing (+) |
| Association (damped, capped) | `assoc_shared_members_t34`, `assoc_label_t34`, `assoc_splits_t34`, `assoc_festivals_t34` | + for `concern`; **excluded from the `serious` and `explicit` heads** |
| Coverage | `n_docs`, `n_chunks_reviewed`, `n_langs`, `has_ma`, `has_wikipedia` | none |
| Verification quality | `mean_extract_confidence`, `share_reviewer_approved` | + |

Rules for features:

- Association features are not inputs to `serious` or `explicit`. This makes "association alone cannot exceed T2" true of the model itself, in addition to the hard rule.
- Recency features are not inputs to `serious` or `explicit` either (G-18, OD-10), so a band going quiet cannot lower its tier. In `concern` they carry a **non-decreasing** monotonic constraint: more years since the evidence can never make `concern` lower. The property test of `../04-analysis-engine/temporal-tracking.md` (shifting claim dates never lowers `model_tier`) runs on every candidate scorer.
- No identity features: no band name, country, genre tags or embedding of text. The scorer must not learn "Polish black metal ⇒ suspicious".
- Missing values use the defaults in `feature_spec.json` (0 for counts, a sentinel for "years since").
- `share_reviewer_approved` is 0 in eval runs, since no review happens there; it is kept so that production re-scores after review can use it, and it is monotone-increasing.

## Training procedure

```mermaid
flowchart TB
  f["features.jsonl + reference bands.jsonl + splits.json"] --> j["join on ref_id; drop superseded and inconsistent;<br/>add weak band labels at low weight while provisional"]
  j --> cv["grouped 5-fold CV on train<br/>GroupKFold by split group"]
  cv --> hp["small hyper-parameter grid"]
  hp --> fit["fit final heads on all of train"]
  cv --> oof["out-of-fold predictions for train"]
  fit --> valp["predict validation"]
  valp --> iso["isotonic regression for serious<br/>fit on validation"]
  valp --> thr["choose thresholds on validation"]
  fit --> onnx["export heads to one ONNX graph"]
  iso --> cal["calibration.json"]
  thr --> cal
  onnx --> par["parity test: Python vs Rust ort"]
  cal --> par
  par --> rel["candidate scorer → promotion gate"]
```

### Model settings

LightGBM, binary objective, deliberately small:

| Parameter | Value or grid | Reason |
|---|---|---|
| `num_leaves` | {4, 8} | Few rows early on; avoid memorising. Grid revisited when the train split passes 1,000 bands |
| `max_depth` | {2, 3} | |
| `n_estimators` | {50, 100, 200} with early stopping on the CV fold | |
| `learning_rate` | 0.05 | |
| `min_child_samples` | {10, 20} | |
| `reg_lambda` | {1, 10} | |
| `monotone_constraints` | from `feature_spec.json` | Evidence can only raise, disavowal only lower |
| `monotone_constraints_method` | `advanced` | Less loss of accuracy than `basic` |
| `scale_pos_weight` | 1 | Class balance reflects what was reviewed, not the population; thresholds handle the operating point |
| `deterministic`, `seed`, `num_threads = 1` | fixed | Reproducible files |

Baselines trained alongside, always shown in the report: (a) rules-only, (b) L2 logistic regression on the same features. The boosted model ships only if it beats both on validation without any T3/T4 false positive; with this little data, losing to logistic regression is a real possibility, and in that case the logistic model is exported to ONNX instead (same interface).

### Threshold choice (on validation, out-of-fold for train)

- `θ_serious`: the lowest threshold with **zero** T3/T4 false positives on train (out-of-fold) plus validation, then raised by a safety margin of 0.05 in calibrated probability. Recall at that threshold is reported; if serious recall is under 0.80, the gate fails and the fix is upstream (extraction recall), not a lower threshold.
- `θ_explicit`: maximises T4 F1 subject to T4 precision ≥ 0.97.
- `θ_concern`: maximises balanced accuracy for "T2 vs T0" among non-serious bands.

### Calibration

- Isotonic regression (`sklearn.isotonic.IsotonicRegression`, `out_of_bounds = "clip"`) maps raw `p_serious` to calibrated probability. Fit on validation predictions; with ~100 points (early on, fewer) it is coarse, so the fit is constrained to at most 8 steps by pre-binning.
- Stored in `calibration.json` as sorted `(x, y)` breakpoints; the Rust side does piecewise-linear interpolation (about 20 lines, unit-tested against scikit-learn on 1,000 random inputs).
- Calibration is **not** inside the ONNX graph, so thresholds and calibration can be re-fit without touching the model file.
- `explicit` and `concern` are used only against thresholds and are not calibrated.

```json
{
  "version": 1,
  "serious": {"isotonic": [[0.00,0.00],[0.12,0.02],[0.35,0.10],[0.61,0.48],[0.83,0.91],[1.00,0.99]], "threshold": 0.72},
  "explicit": {"threshold": 0.60},
  "concern": {"threshold": 0.40},
  "trained_on": {"reference": "r2027-03-07", "gate_mode": "reviewed", "run_id": "0195…", "n_train": 298, "n_val": 101, "n_weak": 0}
}
```

(Numbers are illustrative.)

## ONNX export

- `onnxmltools.convert_lightgbm` per head with `zipmap = False`, then the three graphs are merged into one model with a shared input `features: float32[N, F]` and outputs `p_serious`, `p_explicit`, `p_concern` (each `float32[N]`). *Unverified*: exact converter options and opset for the pinned versions; settled in the first training milestone.
- Target opset and the `ai.onnx.ml` opset are pinned to what the pinned `ort` crate's bundled ONNX Runtime supports.
- The model file is small (under 1 MB). The three files are stored like the chain models: object store `models/scorer/<version>/`, a `model_version` row with role `scorer`, loaded by the worker when the row is `active`. (`rules-only` needs no files.)

## Parity test (Python ↔ Rust)

A candidate scorer is not usable until this passes. It is the scorer's form of promotion check P4.

1. Python writes `parity.jsonl`: 2,000 feature vectors (all reference bands plus random perturbations within observed ranges, plus edge cases: all zeros, maximum counts, missing values) with raw head outputs, calibrated score and `model_tier`.
2. A Rust test in `bb-analysis` (`cargo test scorer_parity`) loads the three files through the production code path and scores the same vectors.
3. Pass criteria: `|Δp| ≤ 1e-5` for every head, `|Δcalibrated| ≤ 1e-5`, identical `model_tier` for every vector.
4. CI runs the parity test on every change to the scorer files or to `bb-analysis::scorer`.

## Leakage controls

| Risk | Control |
|---|---|
| Related bands across folds | `GroupKFold` on the split groups of [gold-set-spec.md](gold-set-spec.md) |
| Weak labels standing in for truth | Weak band labels only while provisional, at low weight, never in validation or test, never for threshold choice |
| Neighbour reviewed tiers leaking through graph features | Neighbour tiers come from the same split only (see [harness.md](harness.md)); association features are excluded from `serious` and `explicit` anyway |
| Test split used for choices | Thresholds, calibration and hyper-parameters use train and validation only; the training script refuses to read rows whose split is `test` |
| Labels leaking into features | No feature is derived from reference files; `features.jsonl` is produced by the pipeline before the join |
| Reviewer decisions leaking | `share_reviewer_approved` is 0 in eval |
| Origin leaking | `origin`, `system_tier` and `hard_negative` are dropped before training |

## Retraining triggers

| Trigger | Action |
|---|---|
| Weekly loop, ≥ 30 new reviewed train bands | Retrain, candidate → promotion gate |
| Feature definition change in 04 (`feature_spec.json` changes) | Retrain, parity test, promotion gate |
| A chain stage promoted (features shift) | Retrain in the next weekly run on features from the new chain |
| Ruleset change only | No retrain; `eval rescore` and Gate C |

A new scorer reaches production through the promotion gate like any model version: `model_version` row → `active`, `NOTIFY model_promoted`, then a CPU-only re-score (ADR G-02). Tier changes it causes are recorded as `method_change`. Changes into or out of T1/T3/T4 need the owner's approval (P5); nothing is re-published automatically at a more serious tier without it.

## Outputs for explanation

For each reference band the report shows per-feature contributions (LightGBM `pred_contrib`) for the `serious` head. This is for developers. The public explanation of a rating is the rule trace and the cited claims, never model internals.
