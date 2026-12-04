# 07 — Evaluation and continuous learning (P7)

Directories `eval/` and `train/` in the repository, the `bb-cli eval` sub-commands, the offline Python code that trains the run-time chain (S1–S6, G-15) and the scorer, and the gated loop that keeps improving them (G-17). The directory keeps its old name, `07-evaluation-gold-set`, so that links do not break; there is no hand-labelled gold set any more (G-16).

## Responsibilities

- The **reference set**: band-, claim- and entity-pair-level labels that grow from the owner's review clicks and weekly spot checks, split by group into train / validation / sealed test.
- **Continuous learning**: teacher sampling (Qwen3-8B, local, overnight), chain training from base checkpoints, the **promotion gate** P1–P6, drift monitoring and review load.
- The **harness** that runs the real pipeline code (`bb-analysis`) with pinned model versions on a frozen corpus and reports metrics.
- **Scorer training**: LightGBM → ONNX → isotonic calibration, with a parity test against the Rust `ort` path.
- **Gates**: what must pass for every model version, code, config, template or teacher-prompt change, and the thresholds that trigger each escalation step of `../00-system-architecture/model-serving.md`.

## Not in this section

- How features are computed and how rules wrap the scorer at run time (`../04-analysis-engine/scoring.md`). This section consumes `assessment.features` and produces the model files.
- The chain stages and the teacher prompts (`../04-analysis-engine/claim-extraction.md`, `verification.md`).
- How the owner clicks: console, queues, spot-check UI (`../05-review-moderation/`).
- Load testing and operational alerts (`../08-ops-legal-trust/`).

## Inputs and outputs

| Consumes | From |
|---|---|
| `bb-analysis` pipeline, version stamps | 04, 00 |
| `review_action` (clicks, spot checks), merge decisions | 05, 03 |
| `train_label`, `weak_label`, `model_version` | 01 schema, filled by the jobs in [continuous-learning.md](continuous-learning.md) |
| `eval` config profile (fixed clock, database `bb_eval`, no outbound fetch) | 01 `config-and-secrets.md` |
| Entities with stable external IDs | 02, 03 (Phase 1) |
| `assessment.features`, `rule_trace` | 04 |

| Produces | For |
|---|---|
| Reference snapshots `eval/reference/r<date>/` | everyone in this section |
| Candidate and active chain models (ONNX FP32 + INT8, `calibration.json`) in the model registry | 04 (worker) |
| `scorer.onnx`, `calibration.json`, `feature_spec.json` (hash = `scorer_version`), registry role `scorer` | 04 |
| Eval and gate reports in the `exports` bucket and `eval/reports/` | promotion decisions, release decisions, methodology page (08) |
| Gate results, drift alerts, review-load figures | CI, the console (05), escalation decisions (00) |

## Docs

| Doc | Content |
|---|---|
| [continuous-learning.md](continuous-learning.md) | Label sources, teacher sampling, spot checks, reference set, bootstrap and provisional mode, training, promotion gate P1–P6, drift, review load |
| [architecture.md](architecture.md) | Components and data flow of the evaluation loop |
| [gold-set-spec.md](gold-set-spec.md) | **Reference set** (replaced the gold set): where items come from, coverage targets, file formats, review guide, consistency check, splits |
| [metrics.md](metrics.md) | Definitions, formulas, targets, per-stage and teacher metrics, provisional vs reviewed, what the sample size can prove |
| [harness.md](harness.md) | `bb-cli eval`, frozen corpus, pinned model versions, teacher recorded mode, run storage, determinism |
| [scorer-training.md](scorer-training.md) | Python training, monotonic constraints, ONNX export, calibration, parity |
| [ci-gates.md](ci-gates.md) | Promotion-gate thresholds, CI gates, release gate, escalation triggers |
| [tech-stack.md](tech-stack.md) | Tools |
| [decisions.md](decisions.md) | ADRs E-01 … |
| [implementation-plan.md](implementation-plan.md) | Milestones |

## Ground rules

1. The harness runs **the same code** as production. No re-implementation of pipeline logic in Python; Python measures and trains.
2. The **test split is sealed**. It is never used for training, tuning thresholds, early stopping or choosing between candidates other than through promotion check P6 and release decisions, and every run on it is logged.
3. Labels describe **what the documented public record supports**, with sources, as of the click date. They are not a statement of belief about a band.
4. **No hand-labelling** (G-16). Clicks are the only labels used for evaluation; teacher labels train, never evaluate. A student is never trained on its own predictions (G-17).
5. Until the reference set reaches its minimum size, every number is **provisional** and says so.
6. The reference set contains real names and the owner's judgements. It is kept in a **private** repository or an encrypted directory, never in the public site or in a public repo (E-07).
