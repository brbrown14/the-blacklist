# Analysis architecture

## Modules (`crates/bb-analysis/src/`)

| Module | Purpose | Calls |
|---|---|---|
| `retrieve` | Candidate universe, three rankers, fusion, rerank | Postgres, `Embedder`, `Reranker` |
| `lexicon` | Loads `lexicon_term`, builds `tsquery` strings and concept queries, caches by `lexicon_version` | Postgres |
| `chain` | Loads the active `model_version` per stage (s1–s6), ONNX sessions through `ort`, CUDA or CPU provider by GPU mode, batching, result cache | `SeqClassifier`, `TokenTagger`, `PairClassifier`, `Translator` (`bb-core::inference`) |
| `extract` | Target card, S1 gate, S2 span decoding (offsets into `chunk.text`), S3 type/polarity, S4 subject, date parser, related-entity resolution | `chain`, Postgres |
| `verify` | Gate 1 invariant (quote locator), S5 NLI with hypothesis templates, verdict mapping, dedup, claim insert | `chain`, Postgres |
| `translate` | S6 for stored non-English claims, bge-m3 faithfulness check | `chain`, `Embedder` |
| `graph` | Association contributions from `edge` and neighbours' published assessments | Postgres |
| `features` | Builds the feature vector from `usable_claim` + graph | — |
| `rules` | Ordered hard rules, rule trace | — |
| `scorer` | ONNX session, calibration table | `ort` |
| `temporal` | Effective dates, `rule_trace.temporal` (timeline, dormant ties, trajectory), tier-history `change_cause` | — |
| `summary` | Template summary from cited claims and the temporal block, validator | — |
| `lifecycle` | Fingerprints, supersession, publish-or-queue decision | Postgres |
| `handlers` | The three `JobHandler` implementations (`analysis.run`, `assessment.score`, `assessment.publish_or_queue`) | all of the above |

`features`, `rules`, `scorer`, `temporal` and `summary` are pure functions of their inputs (no I/O, no clock except an injected "as of" date). The eval harness (07) calls them directly.

## Stage sequence

```mermaid
flowchart TB
  subgraph run["analysis.run — analysis queue; chain on GPU (FP32) or CPU (INT8)"]
    r1["Build candidate universe"] --> r2["Rank: mention, dense, lexical"]
    r2 --> r3["RRF fusion, top 100"]
    r3 --> r4["Rerank on CPU, keep top 20"]
    r4 --> inc["Incremental: only chunks new since the watermark<br/>or with a changed stage version; others from cache"]
    inc --> gate{"S1 relevance<br/>any chunk p ≥ θ₁?"}
    gate -->|no| skip["No further stages<br/>stats.short_circuit = true"]
    gate -->|yes| x1["S2 span tagger → S3 type + polarity<br/>→ S4 subject"]
    x1 --> v1["Gate 1: quote invariant"]
    v1 --> v2["S5 NLI verifier"]
    v2 --> v3["Dedup + insert claim<br/>effective_date, pin source_doc"]
    v3 --> v4["S6 translation<br/>(stored non-English claims)"]
  end
  skip --> s0
  v4 --> s0
  subgraph score["assessment.score — cpu queue"]
    s0["Load usable claims<br/>(old and new)"] --> s1["Graph features"]
    s1 --> s2["Feature vector"]
    s2 --> s3["Rules: floor and ceiling"]
    s3 --> s4["Scorer (ONNX) or rules-only"]
    s4 --> s5["Combine, T1 rule, confidence"]
    s5 --> tb["Temporal block<br/>(never changes the tier)"]
    tb --> fp{"Fingerprint equals<br/>published one?"}
    fp -->|yes| touch["Refresh coverage only"]
    fp -->|no| draft["Template summary<br/>+ insert assessment (draft)<br/>+ assessment_claim"]
  end
  draft --> pq["assessment.publish_or_queue — cpu queue<br/>(change_cause on publish)"]
  pq --> auto["published"]
  pq --> rev["in_review (05)"]
```

There is no GPU step after scoring: the summary is a template built inside `assessment.score` (A-17). The run is **incremental** (A-19, [temporal-tracking.md](temporal-tracking.md)): only new chunks, and chunks whose stage-model version changed, go through the chain; scoring always uses all usable claims.

## One run in time

```mermaid
sequenceDiagram
  autonumber
  participant Q as Queue
  participant H as analysis.run handler
  participant DB as Postgres
  participant E as embed
  participant R as rerank
  participant C as chain (ort, in-process)
  Q->>H: lease analysis.run(entity_id, trigger)
  H->>DB: insert analysis_run (status retrieving)
  H->>DB: candidate universe + lexical + mention ranks
  H->>E: embed concept queries (cached per lexicon_version)
  H->>DB: dense rank inside the universe
  H->>R: rerank top 100
  H->>DB: insert run_chunk rows
  H->>C: S1 on kept chunks not in the result cache (one batch)
  H->>C: S2, S3, S4 on gated chunks (batched)
  H->>H: decode spans, Gate 1 invariant, parse dates
  H->>C: S5 on located candidates (batched)
  H->>C: S6 on new non-English claims
  H->>DB: tx: insert claims, pin docs, run done, enqueue assessment.score
```

The whole run holds **no database transaction** while running a model or calling a model server. Results are buffered in memory and written in one transaction at the end, together with the follow-up job.

## Chain execution

- `analysis.run` is on its own `analysis` queue, not the `gpu` queue (which now carries only `teacher.label`, `model.train` and `model.evaluate`). All six stages run in-process in `bb-worker` in one lease. There is no phase batching and no `stage = verify` continuation (retired with G-15).
- The execution provider follows the GPU mode (`../00-system-architecture/model-serving.md`): CUDA FP32 in `inference` mode, CPU INT8 while the `teacher` or `training` mode holds `bb_gpu_exclusive`. The provider is recorded per chunk in `run_chunk.provider`. A run never waits for the GPU.
- The reranker (CPU, 10–25 s) is now the largest step per band (estimate). The one-job retrieval look-ahead of the LLM design is dropped; reintroduce it only if measurements show the chain idling.

## Budgets per run

| Limit | Value | Config key |
|---|---|---|
| Candidate universe cap | 5,000 chunks | `analysis.retrieve.universe_cap` |
| Fused candidates sent to rerank | 100 | `analysis.retrieve.rerank_k` |
| Chunks sent to S1 | 20 | `analysis.retrieve.top_n` |
| `EVIDENCE` spans per chunk | 6 | `analysis.chain.max_spans` |
| Encoder input length | 512 tokens (card ≤ ~96) | fixed by the models |
| S6 output tokens | 256 | `analysis.chain.translate_max_tokens` |
| Wall-clock per run | 10 min, then `Retry` | `analysis.run_timeout` |

## Failure behaviour

| Failure | Behaviour |
|---|---|
| `embed` or `rerank` down | `Retry { after: 2 min }`; run row marked `failed` with the error, a new run row on retry |
| A stage model file missing or hash mismatch at start-up | The worker refuses to load it (`deploy/models.lock` / `model_version` check); `analysis.run` jobs `Retry` and an alert fires. There is no rules-only path for extraction |
| CUDA provider error | The chain switches to the CPU INT8 sessions for the rest of the lease and raises an alert |
| Quote invariant fails (Gate 1) | A bug in span decoding: claim dropped, `bb_analysis_quote_invariant_failed_total` incremented and alerted; never stored |
| Worker killed mid-run | Lease expires; the run restarts from retrieval. Nothing was written, so there is nothing to clean up except the orphan `analysis_run` row, marked `failed` by the sweeper after its lease |
| Entity merged while running | At commit the handler resolves `entity_resolved`; if the survivor differs, claims are written against the survivor and scoring is enqueued for the survivor |
| Scorer file missing or hash mismatch | `assessment.score` falls back to `rules-only` and raises an alert; it does not fail |

## Metrics

| Metric | Type | Labels |
|---|---|---|
| `bb_analysis_runs_total` | counter | `outcome` (`done`, `short_circuit`, `failed`), `trigger` |
| `bb_analysis_run_duration_seconds` | histogram | `stage` (`retrieve`, `rerank`, `s1` … `s6`) |
| `bb_analysis_chain_batch_seconds` | histogram | `stage` (`s1` … `s6`), `provider` (`cuda`, `cpu`) |
| `bb_analysis_candidates` | histogram | `stage` (`universe`, `fused`, `kept`, `gated_in`, `new_chunks`) |
| `bb_analysis_claims_total` | counter | `stage` (`spans`, `type_none`, `subject_no`, `supported`, `unsupported`, `wrong_subject`, `unclear`, `deduplicated`) |
| `bb_analysis_quote_invariant_failed_total` | counter | — |
| `bb_analysis_injection_suspect_total` | counter | — |
| `bb_score_duration_seconds` | histogram | `mode` (`rules-only`, `model`) |
| `bb_score_rule_fired_total` | counter | `rule` |
| `bb_score_model_rule_disagreement_total` | counter | — |
| `bb_assessment_transitions_total` | counter | `from`, `to` |
| `bb_summary_total` | counter | `outcome` (`built`, `copied`, `validator_failed`) |
| `bb_temporal_dormant_entities` | gauge | — |

With extractive spans a run-time quote cannot be paraphrased, so the old `quote_mismatch / extracted` hallucination signal now applies to the **teacher** only (verification.md, monitoring). On the main dashboard it is replaced by `quote_invariant_failed` (must be 0), the `unclear` share, and the student–teacher agreement and drift metrics of `../07-evaluation-gold-set/continuous-learning.md`.
