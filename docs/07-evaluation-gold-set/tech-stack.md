# Tech stack — evaluation and training

Python is allowed only here, offline: under `eval/` (metrics, reports, scorer training) and under `train/` (teacher sampling helpers, chain training, ONNX export and INT8 quantisation). `train/` runs in the `trainer` container (`bb-trainer` image, `../00-system-architecture/model-serving.md`), started as a run-to-completion job; nothing in this table runs in the always-on production containers. Versions are pinned in `eval/uv.lock` and `train/uv.lock` when the first training milestone starts († = line not confirmed against upstream while writing).

| Tool | Line | Used for | Why | Rejected |
|---|---|---|---|---|
| Python | 3.12 | Offline analysis and training | — | — |
| uv | current | Environments and lock files | Fast, one lock file per directory | pip + venv by hand, Poetry |
| PyTorch | a pinned CUDA 12.x wheel with sm_61 kernels † | Fine-tuning S1–S5 on the 1080 Ti, FP32 | The base checkpoints are PyTorch models. Newer wheels may have dropped Pascal; then pin the last wheel that has it or build from source; fallback is CPU training overnight | JAX, TensorFlow (no reason to differ from the checkpoints' native framework) |
| transformers | 4.x † | Loading base checkpoints (`xlm-roberta-base`, mDeBERTa-v3 NLI, opus-mt), tokenizers, `Trainer` for token and sequence classification | Standard; the base checkpoints are published for it | Hand-written training loops (more code to get wrong) |
| datasets | current | Building training sets from `train_label` rows and reference items, with a data manifest | Arrow-backed, reproducible shuffles with a seed | pandas-only pipelines for token data |
| optimum + onnxruntime tools | matched to the Rust `ort` crate's runtime † | ONNX export of the fine-tuned models; **INT8 dynamic quantisation** (`onnxruntime.quantization`) | Supported export path; the same runtime as production | TorchScript (not loadable by `ort`) |
| seqeval | current | Span F1 for S2 (BIO, strict and default modes); overlap F1 is a few lines in `blacklist_eval` | Standard for BIO tagging | hand-rolled entity matching for the exact metric |
| LightGBM | 4.x † | Scorer heads | Named by the source plan; monotonic constraints; ONNX export exists | XGBoost (equivalent; no reason to differ), deep models (far too little data) |
| scikit-learn | 1.x | Isotonic regression, `GroupKFold`, `StratifiedGroupKFold`, logistic baseline, temperature-scaling fit, metrics | Standard | — |
| onnxmltools + skl2onnx | current † | LightGBM and logistic → ONNX | The supported converters | Hummingbird (adds a tensor runtime we do not need) |
| onnx, onnxruntime (Python) | matched to the Rust `ort` crate's runtime † | Merge graphs; Python side of the scorer parity test; INT8 vs FP32 parity checks during training | Same runtime on both sides | — |
| pandas + pyarrow | 2.x | Tables | — | Polars (fine, but pandas is what the converters' examples use) |
| statsmodels or scipy.stats | current | Wilson and Clopper–Pearson intervals, McNemar test | — | hand-rolled statistics |
| matplotlib | current | Reliability diagrams, confusion matrices in reports | Static PNG/SVG into `report.md` | Plotly (no need for interactivity) |
| pytest | current | Tests for the metric and training code | Metric bugs are silent; they need tests with hand-computed fixtures | — |
| ruff | current | Lint and format | — | — |
| `ort` (Rust) | 2 † | Production chain and scorer, the harness, the Rust side of parity | Owned by 04 | — |
| `bb-cli eval` (Rust, clap) | workspace | Harness commands | Runs the real pipeline code | A Python re-implementation of the pipeline |
| zstd | current | Teacher cassette compression | — | — |
| Self-hosted CI runner on the host | current | Gate B, Gate T and Gate R (GPU needed) | CI providers' runners have no Pascal-compatible GPU set-up | Cloud GPU CI (cost, and evidence text would leave the host, OD-9) |
| Reviewing | the review console (05) | All reference labels | Clicks the owner already makes in review-after mode (G-14, G-16) | Label Studio, Argilla, any separate labelling tool (no hand-labelling) |

## Package installation note

The workstation's package routing through Artifactory was not working when this was written. No Python or Rust package is installed until that is resolved or builds are moved into containers (Phase 0 task 0.1 in `../00-system-architecture/implementation-plan.md`). The PyTorch wheel with sm_61 kernels is a Phase 0 check, like the ONNX Runtime CUDA provider.
