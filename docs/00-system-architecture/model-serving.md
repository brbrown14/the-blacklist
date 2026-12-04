# Model serving

Three kinds of model work share one machine (G-15, G-16, G-17):

| Workload | What runs | Where | When |
|---|---|---|---|
| **Run-time chain** | Six small fine-tuned transformers (S1–S6), ONNX, in-process in `bb-worker` through `ort` | GPU (FP32), or CPU (INT8) as a fallback | Continuously |
| **Retrieval models** | bge-m3 embeddings, bge-reranker-v2-m3 | CPU, llama.cpp `llama-server` (unchanged) | Continuously |
| **Teacher** | Qwen3-8B Q5_K_M via llama.cpp, labelling sampled chunks for training | GPU | Overnight window |
| **Training** | Fine-tuning the chain models (PyTorch, Python, under `train/`) | GPU | After the teacher window, when a retrain is due |

No generative LLM is on the run-time path. Nothing is sent off the machine (OD-9).

## Host prerequisites (pin these)

| Item | Pin | Reason |
|---|---|---|
| NVIDIA driver | **branch 580** (LTS) | Last branch that supports Pascal (G-05). Supported until about mid-2028 |
| CUDA toolkit in images | **12.x** (12.4 to 12.9) | CUDA 13 dropped pre-Turing GPUs |
| nvidia-container-toolkit | current | GPU passthrough to `worker`, `teacher` and `trainer` |
| llama.cpp | a pinned release tag | Teacher (GPU) and embed/rerank (CPU) |
| ONNX Runtime (bundled with the pinned `ort` crate) | a CUDA 12 build with sm_61 kernels † | Run-time chain on GPU. If none is available, the chain runs on the CPU execution provider |
| PyTorch | a CUDA 12.x wheel with sm_61 kernels † | Training. Newer wheels may have dropped Pascal; if so, pin the last wheel that has it or build from source. Fallback: train on CPU overnight |

† *Unverified*; checked in Phase 0 with a one-line kernel test on the card before anything is built on it.

Hold the driver package (`apt-mark hold`) and alert on a `nvidia-smi` failure.

## Precision on Pascal

The GTX 1080 Ti (GP102) runs FP16 arithmetic at 1/64 of its FP32 rate. **Do not use FP16** for inference or training on this card: it is slower, not faster. Use:

| Workload | Precision |
|---|---|
| Chain on GPU | FP32 |
| Chain on CPU | INT8, dynamic quantisation, exported alongside FP32. INT8 must match FP32 on the reviewed validation set within the tolerance in `../07-evaluation-gold-set/ci-gates.md` |
| Training | FP32, gradient checkpointing if needed |
| Teacher | GGUF Q5_K_M, as before (llama.cpp does its own kernels) |

## Images and services

| Image | Base | Used by |
|---|---|---|
| `bb-worker` | Debian slim + ONNX Runtime CUDA 12 libraries (`nvidia/cuda:12.x-runtime` base when the GPU path is used) | `worker`: queue consumers, run-time chain, scorer |
| `bb-llama-cuda` | `nvidia/cuda:12.x-devel` then `-runtime`; llama.cpp `-DGGML_CUDA=ON -DCMAKE_CUDA_ARCHITECTURES=61` | `teacher` (started only in the teacher window) |
| `bb-llama-cpu` | `debian:stable-slim`; llama.cpp with AVX2, no AVX-512 | `embed`, `rerank` |
| `bb-trainer` | `nvidia/cuda:12.x-runtime` + Python 3.12, uv, pinned PyTorch, transformers, optimum | `trainer` (a run-to-completion job container, `profiles: [train]`) |

The old always-on `llm` service is replaced by `teacher`, which the GPU scheduler starts and stops.

## Models

### Run-time chain

| Stage | Role | Base checkpoint | Size (FP32 / INT8, estimate) |
|---|---|---|---|
| S1 | Relevance gate: does this chunk contain extremism-relevant evidence about anyone? | xlm-roberta-base | ~1.1 GB / ~0.3 GB |
| S2 | Span tagger: BIO tags `EVIDENCE`, `SPEAKER`, `REL_ENTITY`, `DATE` | xlm-roberta-base | ~1.1 / ~0.3 |
| S3 | Claim classifier: `claim_type` (12 + `none`) and `polarity`, two heads | xlm-roberta-base | ~1.1 / ~0.3 |
| S4 | Subject attribution: (target card, span in context) → `yes`/`no`/`cannot_tell` | xlm-roberta-base cross-encoder | ~1.1 / ~0.3 |
| S5 | Verifier: (context window, templated hypothesis) → entailment / neutral / contradiction | mDeBERTa-v3-base multilingual NLI | ~1.1 / ~0.3 |
| S6 | Translation of non-English quotes, display only | opus-mt-`<lang>`-en, opus-mt-mul-en | ~0.3 each / — |

Stage details: `../04-analysis-engine/claim-extraction.md` (S1–S4, S6) and `../04-analysis-engine/verification.md` (S5).

Trained models are rows in the **model registry** (`model_version`, see 01 schema) with ONNX files in the object store under `models/<stage>/<version>/`. The worker loads the version marked `active` for each role at start-up and on a `model_promoted` notification. Third-party base weights (the checkpoints above, bge-m3, the reranker, Qwen3) are recorded with repository, file and SHA-256 in `deploy/models.lock`. The worker refuses to load a file whose hash is in neither place.

### Retrieval models (unchanged)

| Role | Model | File | Where |
|---|---|---|---|
| Embeddings | BAAI/bge-m3 (dense) | `Q8_0` or `F16` GGUF | CPU, `embed` :8081 |
| Reranker | BAAI/bge-reranker-v2-m3 | `Q8_0` GGUF | CPU, `rerank` :8082 |

bge-m3 uses CLS pooling, set explicitly; the Phase 0 parity check (cosine ≥ 0.99 against reference vectors on 20 sentences) stays. bge-m3 is also used to check translation faithfulness (S6).

### Teacher

| Role | Model | Settings |
|---|---|---|
| Silver labels for S1–S5 | Qwen3-8B Q5_K_M GGUF | Prompts and JSON schemas from `../04-analysis-engine/claim-extraction.md` (teacher section) and `verification.md`. Extraction with thinking off and grammar-constrained output; the teacher's verification pass may use thinking on, since overnight throughput matters less than label quality (a config switch, decided by the teacher-precision measurement in 07) |

## GPU time-sharing

One card, three users. The worker's GPU scheduler holds the advisory lock `bb_gpu_exclusive` and runs one **GPU mode** at a time:

```mermaid
stateDiagram-v2
  [*] --> Inference
  Inference --> Teacher: teacher window opens (default 01:00)
  Teacher --> Training: teacher quota done or window closes, and a retrain is due
  Teacher --> Inference: window closes, no retrain due
  Training --> Inference: training job exits
  Inference --> Inference: chain jobs
```

| Mode | GPU holder | VRAM (estimate) | Run-time chain during this mode |
|---|---|---|---|
| `inference` | `worker` (ONNX Runtime CUDA) | ~5–6 GB for S1–S5 resident in FP32 | GPU |
| `teacher` | `teacher` container (llama.cpp, 8k context, 1 slot) | ~7.1 GB | **CPU INT8**: the chain keeps running, slower |
| `training` | `trainer` container | up to ~10 GB | CPU INT8 |

- **Queues:** `analysis.run` is on the `analysis` queue and uses the GPU in `inference` mode and CPU INT8 otherwise, so it never stops. The `gpu` queue (concurrency 1) carries only `teacher.label`, `model.train` and `model.evaluate`. Each of these declares the GPU mode it needs (`teacher`, `training`, `inference`), and the queue consumer only leases jobs whose mode matches the current mode. `model.evaluate` runs in `inference` mode, next to the active chain (a candidate adds ~1 GB of VRAM, estimate).
- Windows and quotas are config (`[gpu.schedule]`): `teacher_window = "01:00-07:00"`, `teacher_quota_chunks = 4000`, `training_max_minutes = 240`. A public or operator request never waits on the GPU, because the chain always has the CPU path.
- Switching mode is starting or stopping a container (tens of seconds). No container mounts the Docker socket: the worker writes the desired mode to the one-row `gpu_mode` table, and a small host service, `bb-gpu-agent` (systemd), starts and stops `teacher` and `trainer` to match (ADR F-12). The scheduler switches at most a few times a day.
- The eval harness takes the same lock.

## Client abstraction

`bb-core::inference`:

| Trait | Method | Implementation |
|---|---|---|
| `SeqClassifier` | `classify(batch) -> Vec<Probs>` | `ort` session; CUDA or CPU provider chosen by GPU mode |
| `TokenTagger` | `tag(batch) -> Vec<Vec<TagSpan>>` with byte offsets | `ort` + `tokenizers` offset mapping |
| `PairClassifier` | `classify_pairs(batch) -> Vec<Probs>` | `ort` |
| `Translator` | `translate(text, src_lang) -> String` | `ort` encoder-decoder with greedy decoding (*unverified*: generation loop in Rust; fallback is a small Python sidecar on CPU) |
| `Embedder`, `Reranker` | unchanged | `reqwest` to `embed` / `rerank` |
| `TeacherModel` | `complete_json<T>(messages, schema)` | `async-openai` pointed at `TEACHER_BASE_URL`. Used only by `teacher.*` jobs |

Every model handle carries its `model_version` stamp. The handler writes those stamps on every row it produces.

## Throughput model (estimates; Phase 0 measures them)

| Step per band | Calls | Time on GPU (FP32) | Time on CPU (INT8, 4 threads) |
|---|---|---|---|
| Rerank ~100 candidates | 1 batch | — (CPU) 10–25 s | same |
| S1 on ~20–100 chunks | batched | < 1 s | 2–10 s |
| S2 + S3 + S4 on gated chunks (~5–20) | batched | < 1 s | 2–6 s |
| S5 on candidate claims (~0–20) | batched | < 1 s | 1–4 s |
| S6 on non-English cited quotes | per quote | 1–3 s | 3–10 s |

So **seconds per band**, and the reranker is now the largest step. Incremental runs (only new chunks, G-18) are smaller still. The practical limit on how fresh results are is crawl politeness (02), not model time.

Teacher: ~3–6 s per chunk with a cached prompt prefix, so ~4,000 chunks per 6-hour night (estimate).

## Escalation path (replaces the LLM escalation path)

Each step is triggered by a gate result in `../07-evaluation-gold-set/ci-gates.md`, not by impression:

1. A stage below target: more teacher labels for that stage, sampled from its uncertain region.
2. Teacher precision against clicks too low for a stage: switch on teacher thinking for that stage, or run the teacher on Qwen3-14B Q4_K_M (fits, 4k context) for that stage.
3. A base encoder too weak: try `microsoft/mdeberta-v3-base` or `xlm-roberta-large` (large needs INT8 on CPU or a newer GPU).
4. A newer local GPU (Turing or newer, 16 GB+): FP16 works, larger encoders and a larger teacher fit.

Hosted APIs and rented GPUs are **not** on this path (OD-9).
