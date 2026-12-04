# 04 — Analysis engine (P4)

Crate `bb-analysis`. Turns stored chunks and graph edges into **claims**, and claims into an **assessment** (tier, confidence, rule trace, summary).

## Responsibilities

- Retrieve the chunks that could hold evidence about one entity (hybrid: mentions, dense, lexical), rerank them, and record what was looked at.
- Extract typed claims with verbatim quotes from each chunk with the run-time **chain** of small fine-tuned transformers (S1 relevance → S2 span tagger → S3 claim classifier → S4 subject attribution; G-15). Quotes are byte-offset slices of the chunk.
- Verify every claim: the quote invariant against the stored chunk (Gate 1), then the S5 NLI verifier (Gate 2). Translate non-English quotes for display (S6).
- Re-analyse incrementally when new relevant evidence arrives, and keep an evidence timeline per assessment (temporal block, dormant ties, tier history causes; G-18).
- Compute association features from the graph.
- Score: feature vector → hard rules (+ ONNX scorer once it exists) → tier, confidence, rule trace.
- Build a short **template** summary that cites only usable claims, and validate every citation.
- Own the assessment state machine up to the hand-off to review (05) or auto-publication.

## Not in this section

- Fetching, parsing, chunking, mention tagging, embedding of chunks (02, 03). This section only reads `chunk`, `chunk_mention`, `doc_entity`, `edge`.
- Review decisions, overrides, publishing by a human (05).
- Training the chain models and the scorer, the teacher (Qwen3-8B, offline, G-16), the reference set, metrics targets, the promotion gate (07, `continuous-learning.md`). This section loads and serves the models that 07 promotes.
- Model serving, GPU modes and the embed/rerank servers (00 `model-serving.md`).

## Inputs and outputs

| Reads | Writes |
|---|---|
| `entity`, `entity_alias`, `entity_external_id`, `edge`, `entity_resolved` | `analysis_run`, `run_chunk` |
| `chunk`, `chunk_mention`, `doc_entity`, `source_doc`, `source_domain` | `claim` (and sets `source_doc.pinned`) |
| `lexicon_term` | `assessment`, `assessment_claim` |
| published `assessment` rows of neighbours | jobs: `assessment.score`, `assessment.publish_or_queue` |
| active `model_version` rows (chain stages s1–s6) | stamps: `claim.model_versions`, `assessment.summary_version` |
| `claim.review_status` (set by 05) | — |

| Job kind | Queue | Handler | Doc |
|---|---|---|---|
| `analysis.run` | `analysis` | retrieve → S1–S4 → Gate 1 → S5 → S6 (incremental: new chunks only) | [retrieval.md](retrieval.md), [claim-extraction.md](claim-extraction.md), [verification.md](verification.md), [temporal-tracking.md](temporal-tracking.md) |
| `assessment.score` | `cpu` | graph features → rules/scorer → temporal block → template summary → draft assessment | [graph-propagation.md](graph-propagation.md), [scoring.md](scoring.md), [temporal-tracking.md](temporal-tracking.md), [summary-generation.md](summary-generation.md) |
| `assessment.publish_or_queue` | `cpu` | auto-publish or send to review; tier-history `change_cause` | [assessment-lifecycle.md](assessment-lifecycle.md) |

`assessment.summarise` is retired (A-09 superseded by A-17). `analysis.run` has its own `analysis` queue: the chain runs on whichever provider the current GPU mode allows (GPU FP32 or CPU INT8, `../00-system-architecture/model-serving.md`), so analysis never stops overnight. The `gpu` queue carries only `teacher.label`, `model.train` and `model.evaluate` (07).

## Docs

| Doc | Content |
|---|---|
| [architecture.md](architecture.md) | Modules, stage sequence, chain execution, failure behaviour, metrics |
| [retrieval.md](retrieval.md) | Candidate universe, three rankers, fusion, rerank, S1 gate and short-circuit, lexicon, coverage |
| [claim-extraction.md](claim-extraction.md) | Part A: run-time chain S1–S4, S6, dates, caching, version stamps. Part B: the teacher's prompt and schema |
| [verification.md](verification.md) | Quote invariant (Gate 1), S5 NLI verifier (Gate 2), teacher verification, deduplication |
| [graph-propagation.md](graph-propagation.md) | Association features, damping, caps |
| [scoring.md](scoring.md) | Feature vector, hard rules, scorer, confidence, rule trace |
| [summary-generation.md](summary-generation.md) | Template summary, validator, reviewer edits |
| [assessment-lifecycle.md](assessment-lifecycle.md) | States, triggers, supersession, idempotency |
| [temporal-tracking.md](temporal-tracking.md) | Event-driven incremental runs, effective dates, temporal block, dormant ties, tier history |
| [tech-stack.md](tech-stack.md) | Tools owned by this section |
| [decisions.md](decisions.md) | ADRs A-01 … |
| [implementation-plan.md](implementation-plan.md) | Milestones, acceptance, tests |

## Invariants this section must never break

1. No tier comes from an extraction model. The chain (S1–S6) produces claims and verdicts; rules and the scorer produce tiers. Dormant ties never lower a tier (OD-10).
2. No claim row exists whose quote is not found verbatim in its chunk (`quote_verified` is always true in the table).
3. Scoring reads claims only through the `usable_claim` view.
4. Association features alone give at most T2.
5. A summary sentence without a resolvable citation is never stored.
6. In `review.mode = "before"`, an assessment with effective tier 1, 3 or 4 is never published by this section; it goes to `in_review`. In `after` mode it is published unreviewed (G-14).
