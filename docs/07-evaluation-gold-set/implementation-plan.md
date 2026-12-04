# Implementation plan — evaluation and continuous learning

Phases refer to the roadmap in `../../the-blacklist.md` (3 Analysis MVP: teacher labels and first chain models; 4 Learning loop + scorer). There is no labelling phase any more (G-16); the former M2 (100–130 hours of hand-labelling) is gone.

## M1 — Teacher and first training (Phase 3)

| Task | Acceptance |
|---|---|
| Phase 0 checks carried in: PyTorch wheel and ONNX Runtime CUDA provider with sm_61 kernels † | One-line kernel test passes on the card, or the CPU fallback is chosen and recorded |
| Weak-signal vote (`train/weak.py`) and hard-negative candidate lists per `hn_*` category | Each category has ≥ 50 candidates, or the shortfall is recorded |
| `teacher.sample`, `teacher.label` on a first sample; `train_label` rows | One night's quota labelled; quote-mismatch and repair rates under the alert thresholds of 04 |
| `teacher-ci` set and teacher cassette layer (`record`, `recorded`, miss = error) | Round-trip test; a one-character teacher-prompt change produces misses |
| `train/` for S1–S5: datasets with manifest, fine-tune from base checkpoint, ONNX FP32 + INT8 export, `calibration.json` | Two runs with the same seed and data give the same metrics within 0.002; files load in Python `onnxruntime` and Rust `ort` |
| Provisional metrics: student vs teacher on the held-out random stream, weak-signal agreement | Report labelled provisional |

## M2 — Reference set (Phase 4, needs the review console's claim and tier actions from 05)

| Task | Acceptance |
|---|---|
| `bb-cli eval export-reference`: clicks → `bands.jsonl`, `claims.jsonl`, `er_pairs.jsonl`, split assignment copied from `ref_group` / `ref_group_member`, `manifest.json` | Fixture database with each click type produces the expected items; superseded clicks handled; re-export is byte-identical |
| `eval import-reference --check`: schema, ID resolution, sanity checks, cross-split links → leakage warning, coverage report | Rejects a file with each kind of fault (test fixtures) |
| `GUIDE.md` (review guide), `CHANGELOG.md`, `TEST_RUNS.md`, private storage | Guide checked against the teacher prompts in 04 Part B |
| Spot-check stream support in 07 metrics (origins), optional blind re-show | Origins appear in reports; re-show off by default |

## M3 — Harness core (Phase 4)

| Task | Acceptance |
|---|---|
| `eval freeze` / `eval restore`, manifest, `corpus_id` | Restore twice → identical row counts and identical retrieval output for 20 bands |
| `eval` profile enforcement, GPU advisory lock | `gpu` queue idles while the lock is held; `analysis.run` continues on CPU INT8 (integration test) |
| `eval run` with pinned `models.json`, `--candidate`, `--provider`, run directory output, resume | 20-band run completes; kill and resume loses nothing; two CPU runs are identical |
| `eval parity`, `eval churn`, `eval rescore`, `eval export-features`, `eval er` | Each has a fixture test; churn never writes to the main database |

## M4 — Metrics and reports (Phase 4)

| Task | Acceptance |
|---|---|
| `blacklist_eval` package: every metric in [metrics.md](metrics.md), incl. per-stage metrics (seqeval for S2) and provisional/reviewed labelling | pytest fixtures with hand-computed expected values for each metric, incl. interval functions against published tables |
| Report and comparison report | Generated for active vs candidate; T3/T4 FP section lists full evidence |
| `gate` command with gate definitions as data (`eval/gates.toml`), per-stage P1 table | Exit codes tested |
| Teacher noise spread | `noise/teacher-<model>.json` written for Qwen3-8B |

## M5 — Promotion gate and weekly loop (Phase 4)

| Task | Acceptance |
|---|---|
| `model.evaluate` running P1–P6 through the harness entry points | A deliberately worse candidate is rejected; a candidate that changes a T3 tier waits for approval |
| Owner approval item on the console ("model update" with diff, `model_version.status = awaiting_approval`) | One click approves or rejects; audited |
| `maint.retrain_plan`, `maint.reextract_plan`, `maint.drift_report` | One full weekly cycle end to end on the box: sample → label → train → gate → promote → re-extract → re-score with `method_change` |
| Rollback (`bb-cli model activate <version>`) | Restores the previous version and re-extracts |

## M6 — Scorer (Phase 4, once the train split has enough reviewed bands)

| Task | Acceptance |
|---|---|
| Reconcile the head interface with `04/scoring.md` (E-03), recency features out of `serious`/`explicit` | One agreed `feature_spec.json`; date-shift property test passes |
| Training script with grouped CV, baselines, thresholds, isotonic, weak labels while provisional | Reproducible: two runs give byte-identical output files |
| ONNX export and merge, registry role `scorer` | Loads in Python `onnxruntime` and Rust `ort` |
| Parity test | Passes at 1e-5 on 2,000 vectors |
| First scorer vs rules-only through the promotion gate | Report; promoted only if it beats both baselines with zero FP |

## M7 — Gates in CI (Phase 4 → 5)

| Task | Acceptance |
|---|---|
| CI corpus artefact, INT8 model cache, Gate A job incl. template validator | Under 15 minutes; fails on a deliberate tier change without a baseline update |
| Self-hosted runner on the host, restricted to protected branches; Gate B and Gate T jobs | Gate B runs the validation split on GPU; Gate T records teacher cassettes and commits them |
| Gate C job | Runs on a rules-only change in under 2 minutes |
| Gate R procedure and `TEST_RUNS.md` | First full release evaluation done and logged (provisional mode is acceptable in personal mode) |

## M8 — Maintenance (from Phase 6)

| Task | Acceptance |
|---|---|
| Drift dashboard and review-load panel | Shown in Grafana; G-16 revisit trigger raises the console banner in a test |
| Quarterly test-wear comparison (old vs new test items) | First comparison written to `eval/reports/` |
| Coverage report per `hn_*` category and language | Shortfalls feed the teacher coverage stream automatically |

## Dependencies

| Needs | From | By |
|---|---|---|
| Stable external IDs | 02, 03 | M2 |
| Chain stages, `assessment.features`, `model_versions` stamps | 04 | M1, M3 |
| `model_version`, `train_label`, `weak_label`, `ref_group`, `ref_group_member`, `spot_check` tables | 01 | M1, M2 |
| Claim actions, tier override, mark reviewed, spot-check stream, model-approval item | 05 | M2, M5 |
| `eval` profile, `bb_eval` database | 01 | M3 |
| GPU modes (inference, teacher, training) and the scheduler | 00 | M1, M5 |

## Risks for this section

| Risk | Mitigation |
|---|---|
| Too few clicks for a long time; metrics stay provisional | Spot checks give a steady ~20 a week; provisional mode is labelled and requires approval; going public is blocked until `reviewed` mode |
| Teacher errors learned by every stage | Clicks outrank teacher labels; teacher precision against clicks per stage and language; escalation step 2 |
| Anchoring of the single reviewer on the system's answer | Spot-check streams, disagreement stream; stated in every report (E-12) |
| Too few rows for a boosted model | Rules-only until the threshold; logistic baseline behind the same interface |
| Over-fitting to validation through weekly selection | Sealed test (P6), run log, quarterly wear comparison |
| Review load grows beyond what one person does | G-16 revisit trigger and review-load panel |
| Pascal kernels missing from PyTorch or ONNX Runtime † | Phase 0 check; CPU training overnight and CPU INT8 inference as fallbacks |
| Reference set leaks | Private storage (E-07); listed as an asset in `../08-ops-legal-trust/security.md` |
