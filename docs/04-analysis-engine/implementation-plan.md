# Implementation plan — analysis

Phases refer to `../00-system-architecture/roadmap.md`. Depends on: schema migrations 0008–0009 (01, including `model_version`, `train_label`, `weak_label`, the renamed `claim` columns and `run_chunk.provider`), embedded chunks and mentions (03), the Phase 0 checks in `../00-system-architecture/model-serving.md` (sm_61 kernels for ONNX Runtime CUDA and PyTorch, embed/rerank parity, teacher on the GPU), and the teacher and trainer from 07 (`continuous-learning.md`).

Order of work (roadmap phase 3): the teacher labels a first sample → the first chain models are trained on teacher labels → this section's code runs them. Until the reference set reaches its minimum size, every result is **provisional** (07).

## M1 — Skeleton, schemas, fakes (Phase 3, week 1)

| Task | Acceptance |
|---|---|
| Module layout; `handlers` registered in `bb-worker`; `bb-cli analyze --band <id>` runs the stages inline | CLI runs against fakes end to end |
| Rust types + `schemars` → `schemas/{extract,verify}.v1.json` (teacher only), checked in; CI fails if regenerated output differs | Diff check green |
| Fixture chain: tiny fixed-weight ONNX models for S1–S6 with the real input/output signatures, plus wiremock cassettes for embed, rerank and teacher | A fixture run replays byte-identically in CI, no GPU |
| Phase 0 unverified items for this section resolved: ONNX Runtime CUDA on sm_61, `tokenizers` offset mapping on multi-script text, the Rust greedy-decoding loop for opus-mt (else the CPU sidecar fallback), rerank score range; for the teacher: `json_schema` with `pattern`/`maxLength`, `/no_think`, `cache_prompt` | Each marked verified or the doc amended |

## M2 — Retrieval (Phase 3, weeks 1–2)

| Task | Acceptance |
|---|---|
| `repo::retrieve::{universe, rank_dense, rank_lexical}`; lexicon loader and tsquery builder; concept-query cache | Integration tests on a fixture corpus (200 docs, 6 languages) |
| RRF, diversity caps, reserved slots | Unit tests with hand-computed rankings |
| Rerank client call, `run_chunk` and `stats.retrieval` recording | Coverage object matches fixture counts |
| Seed lexicon v1 (`deploy/seed/lexicon.toml`), 13 languages, ambiguous flags | Reviewed by the owner; loads idempotently |
| Performance | Retrieval without rerank < 500 ms at `|U| = 1,000`; rerank of 100 measured and recorded |

## M3a — Teacher-label bootstrap (Phase 3, weeks 1–2, with 07)

| Task | Acceptance |
|---|---|
| Teacher prompt files `extract/1.md`, `verify/1.md` (+ compact variants), minijinja suffix, target-facts builder incl. "NOT THE TARGET" | Snapshot tests of rendered prompts for 5 fixture bands |
| `TeacherModel` client (`async-openai`), token budgeting, over-budget split, client-side `jsonschema` validation, retry | Cassette tests incl. Cyrillic and Greek chunks |
| Teacher quote locator incl. ellipsis and near-miss repair (A-05, teacher only) → `train_label` spans | Property test: every located span equals `chunk.text[start..end]` on char boundaries |
| Injection handling for the teacher: delimiter escaping, nonce, suspect regexes; flagged chunks excluded from sampling | Test set of 30 injection pages: none changes output shape |
| First `teacher.sample` + `teacher.label` nights on the real corpus | ≥ 1 night of labels (~4,000 chunks, estimate) in `train_label`; teacher `quote_mismatch` < 15% |

## M3b — First chain models, ONNX export and parity (Phase 3, weeks 2–3, with 07)

| Task | Acceptance |
|---|---|
| First S1–S5 models trained on teacher labels (07 trainer), exported to ONNX FP32 + INT8 with `calibration.json`; registered as `model_version` rows | Gate mode `provisional`; owner approves the first promotion |
| `chain` module: load active versions, verify hashes, CUDA/CPU provider by GPU mode, batching | Worker refuses a file whose hash is unknown; provider switch tested |
| Rust vs Python parity per stage | Same argmax, probabilities within 1e-4 (starting tolerance) on 1,000 validation inputs (FP32); INT8 vs FP32 agreement per 07 (P4) |
| S6 opus-mt in `ort` with greedy decoding, bge-m3 faithfulness check | Matches the Python reference translation on 200 fixture quotes, or the sidecar fallback is in place |

## M3c — Extraction (Phase 3, weeks 3–4)

| Task | Acceptance |
|---|---|
| Target card builder (≤ ~96 tokens) | Snapshot tests for 5 fixture bands |
| S1 gate and short-circuit; S1 at `chunk.embed` time for the `new_evidence` trigger | Fixture: an irrelevant band short-circuits; a new relevant chunk enqueues `analysis.run` |
| S2 span decoding from offset mapping, span limits, attachment of `SPEAKER`/`REL_ENTITY`/`DATE` | Property test: every span is a slice of `chunk.text` on UTF-8 boundaries; fuzz with multi-script text |
| S3, S4 heads and rules (`none` dropped, `cannot_tell` → `unclear`) | Fixture tests incl. a same-name band and a pagan band |
| Rule-based date parser and effective date (`effective_date`, `effective_precision`, `effective_source`) | Table tests per language in scope |
| Result cache per stage, incremental runs, invalidation on promotion | Second run of the same band runs zero chain stages; after an S3 promotion, S1–S2 are reused and S3–S5 rerun |

## M4 — Verification and claims (Phase 3, week 4)

| Task | Acceptance |
|---|---|
| Normaliser with offset map; Gate 1 invariant on chain output | Invariant failure is counted and alerted; a deliberately broken span decoder is caught |
| S5 hypothesis templates (`config/hypotheses.v1.toml`), premise windows, verdict mapping, `verify_scores` | Fixture tests for all four verdicts; template snapshot tests |
| Dedup rules, span containment, insert + pin + enqueue in one transaction | Integration tests; re-run inserts nothing new and leaves reviewed rows untouched |
| `bb-cli audit quotes` and `maint.quote_audit` | 100% on fixtures; a deliberately corrupted row is reported |

## M5 — Graph, features, rules (Phase 3, weeks 3–4)

| Task | Acceptance |
|---|---|
| `repo::graph` relation queries; `entity_degree` + `maint.entity_degree` | Worked examples in [graph-propagation.md](graph-propagation.md) reproduce to two decimals |
| Feature builder + `bb-cli eval export-schema` | Schema file stable; golden feature vectors for fixtures |
| `Ruleset` from `config/rules.v1.toml`; HR-00…HR-99; rule trace | One example test per rule variant; the six properties in [scoring.md](scoring.md) pass under proptest (10k cases each) |
| Confidence | Unit tests; monotonicity in each term |
| `assessment.score` handler, cited-claim selection, fingerprint | Integration test from fixture claims to draft assessment |
| `bb-cli explain <assessment>` | Re-derives the stored tier |

## M6 — Summary, temporal tracking and lifecycle (Phase 3, weeks 4–5; temporal block and history in Phase 4)

| Task | Acceptance |
|---|---|
| Template summaries in `assessment.score` (`config/summary_templates.v1.toml`), rendering to `[c:<claim_id>]`, `summary_version = template@<n>` | Every fixture summary passes the validator |
| Validator V2–V10 for templates and reviewer edits | Test corpus of 40 bad summaries: each caught by the intended check |
| `temporal` module: `rule_trace.temporal`, dormant ties, `trajectory`, review reason `dormant_ties` | Fixtures and properties in [temporal-tracking.md](temporal-tracking.md) §7, incl. "shifting dates never lowers `tier` or `model_tier`" |
| `assessment.publish_or_queue` decision table, carry-forward, publishing transaction, neighbour fan-out, `change_cause` at publish | Table-driven test covering every row and every old→new pair; a promotion fixture yields `method_change` |
| History endpoint input: the published rows with `change_cause` and note, as read by `GET /bands/{id}/history` (06) | Query returns the fixture history in order, superseded rows included |
| Refresh planner `maint.refresh_plan` (no GPU quota), `new_evidence` and `version_change` triggers, run-needed check, watermark re-check | Integration tests incl. evidence arriving mid-run |

**Phase 3 exit (from the roadmap):** 20 hand-picked bands give the expected tier in `rules-only` mode with the first chain models (provisional); 100% of stored quotes match their chunk; 100% of summary citations resolve.

## M7 — Scorer integration (Phase 4b)

| Task | Acceptance |
|---|---|
| `scorer` module: `ort` session, manifest check, isotonic interpolation; recency features only in `concern`, monotone non-decreasing (A-20) | Parity test: Rust output equals Python output on 1,000 reference-set feature rows to 1e-6 |
| `scorer.mode = "model"`, thresholds from the manifest, fallback to rules-only | Missing/hash-mismatched file → fallback + alert, no failure |
| `bb-cli rescore --all` | Full re-score of the fixture database; timing recorded |
| Tuning hooks for 07: every threshold in config, eval profile runs the same code | Harness run produces per-tier metrics |

## Test strategy

| Level | What | How |
|---|---|---|
| Unit | Normaliser, locator, RRF, gate, features, rules, confidence, validator, fingerprint | `cargo nextest`, proptest for rules and locator |
| Snapshot | Teacher prompts, hypothesis templates, rule traces, template summaries | `insta`; a template or prompt change shows up as a reviewed diff and requires a new version number |
| Integration | Retrieval SQL, graph SQL, claim insert/dedup, lifecycle transactions | Real Postgres + pgvector via testcontainers, fixture corpus |
| Fixture-model | Whole `analysis.run` → publish-or-queue for ~30 fixture bands | Tiny fixture ONNX models for the chain; embeddings, rerank and teacher replies recorded as cassettes |
| Live smoke (GPU host only, not CI) | 5 bands with the active models after each promotion or ONNX Runtime/llama.cpp change, on both providers | Checks invariant failures (0), `unclear` share, chain latency per stage, CUDA FP32 vs CPU INT8 agreement |
| Evaluation | Reference set (provisional until large enough) | Section 07; this section's code is called unchanged |

Fixture corpus: synthetic and public-domain text only, built to include same-name bands, a history-themed band, a pagan band, a band with a real disavowal pattern, syndicated duplicates, a page with injection text, and documents in German, Polish, Russian, Greek and Finnish.

## Risks for this section

| Risk | Mitigation |
|---|---|
| ONNX Runtime CUDA or PyTorch lacks sm_61 kernels | CPU INT8 inference and CPU training overnight (model-serving.md); Phase 0 check before building on it |
| Teacher labels are poor for some scripts or stages | Teacher repair and mismatch metrics per language, clicks outrank teacher labels, escalation path in model-serving.md |
| Constrained decoding does not support parts of the teacher schema in the pinned llama.cpp | Client-side validation is authoritative; simplify the schema (drop `pattern`) and validate after |
| Chain weak at pronouns, satire, fine type distinctions | These land in `unclear` and reach review; S4 `cannot_tell` is the intended failure mode |
| S1 too strict | `θ₁` set for recall ≥ 0.98; harness asserts zero reviewed-positive bands short-circuited |
| Rule thresholds are guesses until the reference set is large enough | Everything in `rules.v1.toml`; re-score is CPU-only; results are provisional and reviewed afterwards (G-14) |
| Summary validator heuristics (V6, V7) reject a template edit | Templates are fixed text; the validator runs in CI on every template change |
| Re-extraction after a promotion churns tiers | Promotion gate P5 (churn budget, owner approval for {1, 3, 4} changes); history labels it `method_change` |
