# Tech stack — analysis

Exact versions are pinned in Phase 0 (see `../00-system-architecture/tech-stack.md` for the † convention).

| Tool | Line | Used for | Why this one | Rejected |
|---|---|---|---|---|
| ort (ONNX Runtime) | 2 † | Run-time chain S1–S6 in-process; the LightGBM scorer | No Python at run time; one runtime for chain and scorer; CUDA (FP32) and CPU (INT8) execution providers (G-15) | llama.cpp for the run-time path (generative, minutes per band); `candle` (fewer ready ONNX/encoder paths, own kernels to verify on sm_61) |
| ONNX Runtime CUDA 12 build with sm_61 kernels | pinned with `ort` † | Chain on the GPU in `inference` mode | Pascal support (G-05 amended); *unverified*, Phase 0 kernel test | FP16 anything (1/64 rate on Pascal) |
| xlm-roberta-base fine-tunes (S1–S4), mDeBERTa-v3-base multilingual NLI fine-tune (S5) | per `model_version` | The chain models | Multilingual encoders, ≤ 512 tokens fits chunks; licences MIT (mDeBERTa NLI checkpoint †) | Generative LLM at run time (G-15) |
| opus-mt `<lang>-en`, `mul-en` (MarianMT) | `deploy/models.lock` | S6 display translation | Small, CC-BY 4.0, encoder-decoder runs in `ort` | Translating with an LLM; no translation (non-English quotes unreadable for the owner) |
| tokenizers (Hugging Face, Rust) | † | Tokenising chain inputs; **offset mapping** from tokens to byte offsets in `chunk.text` for S2 spans | The same tokenizer files the models were trained with; offsets make quotes extractive by construction | Hand-written tokenisers (drift from training) |
| Rule-based multilingual date parser (own module, month-name tables per language in scope) | — | `DATE` spans → `event_date`, `event_precision`; effective dates | Deterministic and testable; a small closed set of formats | `dateparser`-style libraries (Python), ML date normalisation |
| llama-server CPU (`embed`, `rerank`) | pinned tag | Concept-query embeddings; reranking; bge-m3 check of S6 translations | Unchanged (00 `model-serving.md`) | TEI CPU image (second serving stack) |
| bge-m3, bge-reranker-v2-m3 | — | Dense retrieval, reranking | Multilingual; the chunk embeddings already use bge-m3 | — |
| async-openai | † | **Teacher only**: `TeacherModel::complete_json` against `TEACHER_BASE_URL` in `teacher.label` jobs (Qwen3-8B, overnight, G-16). Not on the run-time path | OpenAI-compatible llama.cpp endpoint | hand-rolled client |
| schemars | 1 † | **Teacher only**: generate `extract.v1.json` and `verify.v1.json` from Rust types | Schema and parser cannot drift | hand-written schema files |
| jsonschema | † | **Teacher only**: client-side validation of every teacher reply | Does not trust server-side enforcement | serde-only validation (misses `pattern`, `maxLength`) |
| serde / serde_json | 1 | Parsing, `verify_scores`, `model_versions`, rule trace | — | — |
| pgvector via `bb-db` | ≥ 0.8 | Exact and HNSW kNN on `halfvec(1024)` | In-database | external vector DB |
| Postgres FTS (`simple` + `unaccent`) | 16 | Lexical ranker | No extra service; predictable on codes and names | Tantivy/Meilisearch |
| unicode-normalization | current | Quote normalisation with offset map (Gate 1 invariant; teacher quote locator) | — | — |
| strsim (or `triple_accel`) | current | Levenshtein for near-miss repair of **teacher** quotes only (A-05 amended) | Small, pure Rust | — |
| regex, aho-corasick | 1 | Forbidden-phrase and injection pattern checks | — | — |
| sha2 | current | `dedup_key`, fingerprints, cache keys | — | — |
| minijinja | 2 † | Render teacher prompt suffixes, NLI hypothesis templates and summary templates | Logic-light templates kept out of Rust code | `format!` strings (text buried in code) |
| proptest | 1 | Property tests for rules, the locator, span decoding and the temporal guard | The rule invariants are properties, not examples | example tests only |
| insta | current | Snapshot tests for teacher prompts, hypotheses, traces, summaries | Reviewable diffs when a template changes | — |
| Tiny fixture ONNX models + wiremock cassettes | current | Deterministic chain in CI (small fixed-weight models) and recorded embedding/rerank/teacher responses | No GPU in CI | live models in CI |
| metrics | current | Counters and histograms in [architecture.md](architecture.md) | Workspace standard | — |

Training (PyTorch, transformers, optimum for ONNX export) is Python under `train/` and belongs to 07 and `../00-system-architecture/model-serving.md`; it is not part of this crate.

## Not used, on purpose

| Thing | Reason |
|---|---|
| A generative LLM at run time | Replaced by the chain (G-15). Qwen3-8B is used only offline as the teacher (G-16) |
| LangChain-style orchestration frameworks | A fixed chain and two fixed teacher prompts; a framework would hide the parts that must be auditable |
| LLM function/tool calling | The teacher has no tools; it returns data |
| A translation model before extraction | Adds error before the verbatim check; the chain reads originals. S6 translates stored quotes for display only |
| FP16 inference or training | Pascal runs FP16 at 1/64 of FP32 (model-serving.md) |
| Model-as-scorer or model-assigned tier | Excluded by the design principle; the chain produces claims, rules and the scorer produce tiers |
