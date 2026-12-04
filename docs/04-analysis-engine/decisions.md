# Decisions — analysis

Global decisions that bind this section: G-01 (stages talk through queue and tables), G-02 (scoring separate from analysis), G-15 (run-time chain of small transformers), G-16 (offline teacher, review clicks as ground truth), G-17 (gated retrain loop), G-18 (ratings over time), plus F-02, F-05, F-07 in section 01. G-06 (Qwen3-8B, thinking off) is superseded and now applies to the teacher only.

## A-01 Retrieval is bounded to chunks connected to the entity

**Context.** Searching the corpus for extremist vocabulary and then attributing hits to a band is how name collisions turn into false positives.
**Decision.** The candidate universe is mention chunks, profile-document chunks and their immediate neighbours. Ranking happens inside that set. Dense ranking uses exact search inside the universe; the HNSW index is for corpus-wide lead discovery and evaluation.
**Consequences.** Recall depends on mention tagging and `doc_entity` (section 03). Perfect dense recall within the set and predictable latency. Evidence that never names the band is not found, which is acceptable: it could not be attributed safely anyway.

## A-02 Reciprocal rank fusion, then a cross-encoder

**Context.** Three rankers with incomparable scores; no training data at the start.
**Decision.** RRF (`k = 60`, weights 1.0 / 1.0 / 0.5), top 100 → bge-reranker-v2-m3 → top 20 with per-document and per-source diversity caps.
**Consequences.** No normalisation or training needed. The reranker costs 10–25 s of CPU per band with evidence.
**Reverse.** Learned fusion weights from the reference set (07) once it is large enough; the interface (three ranked lists in, one out) stays.

## A-03 One quotable chunk per extraction call — *superseded by G-15 / A-17*

The chain has no calls to pack: S2 tags each chunk on its own and returns offsets into it, so `chunk_id` and offsets are exact by construction. The rule still holds for the **teacher's** extraction prompt.


**Context.** Packing several chunks per call saves prompt evaluations but makes "which chunk does this quote belong to" ambiguous, and long evidence degrades small models.
**Decision.** One evidence chunk per call plus ≤ 300 tokens of non-quotable preceding context.
**Consequences.** Up to 20 calls per band; the fixed 1,900-token prefix is cached, so the marginal cost is the suffix. Offsets and `chunk_id` are exact.

## A-04 Quote-first field order and enum confidence — *amended by G-15: teacher only*

Run-time confidence is the calibrated probability of the chosen S3 class (and S5's `p_entail`), not an enum. Quote-first order and the 0.3 / 0.6 / 0.9 enum apply only to the teacher's output.


**Context.** Thinking is off; grammar-constrained decoding fixes field order; small models emit arbitrary decimals.
**Decision.** `quote` (extraction) and `rationale` (verification) are the first fields. Confidence is `low | medium | high` mapped to 0.3 / 0.6 / 0.9.
**Consequences.** The model grounds before it labels. `extract_confidence` is coarse; it is one weak feature, not a gate.

## A-05 Near-miss quotes are repaired to the source span, not rejected — *amended by G-15: teacher labels only*

Run-time quotes are byte-offset slices (S2) and cannot be near misses. Repair now applies only when locating teacher quotes to build S2 training spans (verification.md); the repair-rate alert is a teacher alert.


**Context.** An 8B model sometimes changes a comma, a diacritic or a hyphen when copying, especially in non-English text. Rejecting all of those loses real evidence; accepting the model's string would store text that is not in the source.
**Decision.** If exactly one same-length span has normalised Levenshtein similarity ≥ 0.95, the **source span** becomes the quote. Otherwise reject. The stored quote is always sliced from `chunk.text`.
**Consequences.** `quote_verified` keeps its meaning. The entailment pass judges the real text. The repair rate is monitored (alert > 20%).
**Reverse.** Set the threshold to 1.0 in config.

## A-06 Non-supported items are stored as claims with their verdict

**Context.** Dropping them means re-verifying the same items on every run and hiding leads from reviewers.
**Decision.** Store with `verdict` (formerly `llm_verdict`) in `unsupported | wrong_subject | unclear`. `usable_claim` excludes them.
**Consequences.** More rows in `claim` (estimated 2–3× the usable count). Reviewers can inspect model misses; the `wrong_subject` rate becomes an entity-resolution signal.

## A-07 Only published T3/T4 neighbours propagate; one pass, no iteration

**Context.** Iterative propagation (PageRank-style) lets association chain through unflagged bands and makes results depend on evaluation order.
**Decision.** Contributions come only from neighbours whose published effective tier is 3 or 4. Two hops at most, second hop damped by 0.3 and capped at 0.30 in total, hubs excluded.
**Consequences.** Deterministic, explainable arithmetic stored in the trace. A change in one band's tier causes one bounded wave of CPU re-scores. Guilt cannot spread through chains of associations.

## A-08 Rules set a floor and a ceiling; the model is clamped between them

**Context.** The source plan says hard rules wrap the model. There are two ways to read that: the model decides and rules veto, or rules decide and the model advises.
**Decision.** Eligibility rules compute `[floor, ceiling]` from cited evidence. `tier = clamp(model_tier, floor, ceiling)`. The model can withhold T3/T4 (→ review with reason `model_below_rules`) and can flag (`model_above_rules`), but can never raise a tier past what rule-satisfying evidence supports. Reviewer-approved evidence outranks the model (HR-85).
**Consequences.** Every public tier has a rule that explains it. The model's main effects are precision at T3/T4, reviewer prioritisation and confidence. In `rules-only` mode the same code runs with `model_tier := ceiling`.

## A-09 New job kind `assessment.summarise` on the `gpu` queue — *retired; superseded by A-17*

The summary is a template built inside `assessment.score` on the CPU. `assessment.summarise` is retired; `assessment.score` enqueues `assessment.publish_or_queue` directly.


**Context.** G-02 puts the summary after scoring, but `assessment.score` runs on the `cpu` queue and only `gpu`-queue jobs may call `llm`.
**Decision.** Add `assessment.summarise` (`gpu` queue, payload `{assessment_id}`, dedup key `assessment.summarise:<assessment_id>`), between `assessment.score` and `assessment.publish_or_queue`. Skipped (publish-or-queue enqueued directly) when a template or a copied summary suffices.
**Consequences.** Needs an entry in the contracts doc's job-kind table (requested from section 00). T0 and unchanged assessments never wait for the GPU.

## A-10 Structured summary with grammar-constrained citations — *superseded by A-17 (template summaries)*

No model writes the summary any more. Templates place `[c:<claim_id>]` markers from the cited set directly, so invalid citations are still impossible; the validator now guards template edits and reviewer edits (summary-generation.md).


**Context.** Free text with `[c:<uuid>]` markers invites invented or mangled IDs and uncited sentences.
**Decision.** The model returns `{sentences: [{text, cites: [alias…]}]}` where the alias enum is generated per call. The client renders the contract format `[c:<claim_id>]`.
**Consequences.** Invalid citations are impossible by construction; the validator concentrates on wording and invented entities.

## A-11 Claims about entities other than the target are not stored from that run

**Context.** A chunk in band E's run often asserts something about label L or band F. Storing it would attach a claim extracted without L's or F's disambiguation facts.
**Decision.** Drop it; if the named subject resolves uniquely within two hops, enqueue that entity's own `analysis.run` (priority 50, trigger `cross_reference`).
**Consequences.** Some duplicated chain work (cheap since G-15); cleaner subject attribution. With the chain, "not about the target" is S4 = `no`.

## A-12 Evidence gate with a no-LLM short-circuit — *superseded by A-17: the gate is S1*

The loose hand-set gate is replaced by the S1 relevance model (threshold `θ₁` for recall ≥ 0.98). The short-circuit stays: no chunk over `θ₁` → no further stages, score from what exists. With seconds per band (G-15) it is a relevance filter, not a rationing device for GPU time (R-06 closed).


**Context.** Most bands have no relevant text. Spending 1–3 GPU minutes on each makes the backlog unreachable (risk R-06).
**Decision.** If no kept chunk passes a loose gate (rerank score, non-ambiguous lexicon hit, dense similarity, or watchdog profile), skip the LLM and score from what exists.
**Consequences.** Throughput for empty bands is bounded by CPU retrieval. Risk of skipping a true positive; the eval harness requires zero gold-positive bands short-circuited, and ambiguous terms alone cannot open the gate but ambiguous terms with dense similarity can.

## A-13 Fingerprints prevent version churn

**Context.** Scheduled refreshes mostly find the same evidence.
**Decision.** A draft whose fingerprint equals the public assessment's is discarded; only `coverage` is refreshed.
**Consequences.** Public history shows real changes only. Confidence can drift slightly without a new version; it is recomputed at the next real change.

## A-14 The prompt glossary is a static, curated subset of the lexicon — *amended by G-16: teacher prompt only*

The glossary now lives only in the teacher's extraction prompt. Adding coded language to extraction means new teacher labels and a retrain (07), not a GPU re-run of the corpus.


**Context.** Injecting the live lexicon into the prompt would change the fixed prefix whenever a reviewer edits a term, invalidating the prompt cache and the `prompt_version` stamp.
**Decision.** About 40 glossary entries live in the prompt file. The full `lexicon_term` table drives retrieval only.
**Consequences.** Adding coded language to extraction needs a new prompt version (and a GPU re-run); adding it to retrieval is a lexicon edit.

## A-15 Assessments under dispute stay public

**Context.** The enum has `disputed`, but the partial unique index and `public_assessment` view in `01/schema.md` cover `published` only. Hiding a rating the moment anyone disputes it would let any actor take down any rating.
**Decision.** A dispute never changes `assessment.status`. When staff move a dispute to `investigating`, the assessment stays `published` and the public view shows a notice through `public_assessment.under_dispute` (same decision as R-09 in section 05). The enum value `disputed` is reserved and unused, so the partial unique index on `status = 'published'` stands as specified.
**Consequences.** One public assessment per entity still holds. Staff can withdraw at any time if a dispute looks well-founded.

## A-16 Sampling: temperature 0 for extraction and verification, no repetition penalty — *amended by G-16: teacher only*

Encoders do not sample. The rule applies to the teacher; S6 uses greedy decoding.


**Decision.** As stated. A repetition penalty would push the model away from copying source text verbatim.
**Consequences.** Deterministic runs (with fixed seed) and a usable result cache.

## A-17 The run-time path is the chain S1–S6; summaries are templates inside `assessment.score`

**Context.** G-15 replaces the generative LLM with small fine-tuned transformers. Section 04 has to fix the order of stages, what each stage may decide, and where the summary is built.
**Decision.** `analysis.run` runs, batched over the kept chunks: S1 relevance gate → S2 span tagger (`EVIDENCE`, `SPEAKER`, `REL_ENTITY`, `DATE`, offsets into `chunk.text`) → S3 claim type + polarity → S4 subject attribution → Gate 1 invariant → S5 NLI verifier → S6 translation of stored non-English claims (claim-extraction.md, verification.md). Each stage keeps its full probability distribution in `run_chunk` or `verify_scores`. Every claim records `model_versions` (`s1` … `s6`). The summary is a deterministic template built inside `assessment.score`; `assessment.summarise` and phase batching are retired. `analysis.run` moves to its own `analysis` queue and runs the chain on whichever provider the GPU mode allows (GPU FP32 or CPU INT8); the `gpu` queue keeps only `teacher.label`, `model.train` and `model.evaluate`.
**Consequences.** Quotes are extractive by construction; a run costs seconds (estimate); there is no GPU step after scoring. Confidence features come from calibrated probabilities. Pronouns across sentences, satire and fine type distinctions land in `unclear` more often and reach review. A stage promotion invalidates that stage's cache and the stages after it.
**Reverse.** Per G-15: an LLM stage could be reinstated for one role behind the same interfaces, using the teacher prompts.

## A-18 S5 checks entailment against a hypothesis template per claim type

**Context.** An NLI model needs a premise and a hypothesis. Generating the hypothesis with a model would bring back paraphrase risk; using the quote alone would not test the claim type.
**Decision.** One English hypothesis template per `claim_type` (and per polarity for `statement`), filled only with the target name and S2 fields (`related_entity`, `attributed_to`), in `config/hypotheses.v<n>.toml`. The premise is the target card plus the chunk window in its source language. Verdict thresholds `θ_sup`, `θ_uns`, `θ_con` are calibrated on the reviewed validation set (verification.md).
**Consequences.** The verifier tests "does the text say *this kind of thing* about *this band*", independently of how S3 reached its label. Templates are reviewable text; a template change bumps the `s5` input version and re-verifies (cheap). Cross-lingual premises rely on the multilingual NLI training; per-language precision is tracked in 07.
**Reverse.** Per-type hypotheses can be refined or split without code changes; dropping templates means a different S5 design.

## A-19 Analysis is event-driven and incremental

**Context.** With the LLM, analysis was rationed by GPU time, so a T0 band could wait a quarter for new evidence to be read (G-18).
**Decision.** A new chunk that mentions E and passes S1 (`p_relevant ≥ θ₁`) enqueues `analysis.run` for E with `trigger = "new_evidence"` (priority 45). A run processes only chunks newer than the last run's watermark plus chunks whose stage-model version changed; claims from earlier runs stay, and scoring uses all usable claims. Promotion of a stage model enqueues `trigger = "version_change"` re-extraction (priority 15, `maint.reextract_plan`). Scheduled refresh stays as a backstop without a GPU quota: T1/T3/T4 weekly, T2 and T0 monthly (temporal-tracking.md).
**Consequences.** A band getting worse is seen within one crawl cycle of the source that reports it. Runs are small. The watermark re-check at commit (assessment-lifecycle.md) still catches chunks that arrive mid-run.
**Reverse.** Lower the `new_evidence` priority or disable the trigger in config; the scheduled refresh alone still works.

## A-20 Dormant ties are shown and reviewed, never used to lower a tier; recency features leave the tier heads

**Context.** Bands go quiet. The scorer's recency features could lower `model_tier` for a band that simply has no new coverage, and a band could clear itself by silence (G-18, owner decision OD-10).
**Decision.** `assessment.score` computes `rule_trace.temporal` after the rules (timeline, `dormant`, `trajectory`). `dormant = true` adds the review reason `dormant_ties` and sentence 6 of the summary, and changes nothing else: not `tier`, `model_tier`, floor, ceiling or confidence. Only HR-90 (a credible dated disavowal) or a review decision moves a band down. The recency features (`years_since_latest_support`, `years_since_earliest_support`, `years_active_after_last_tie`) are removed from the scorer's `serious` and `explicit` heads and allowed in `concern` only with a non-decreasing monotonic constraint.
**Consequences.** Improvement without a statement is visible but needs the owner to act. A property test asserts that shifting claim dates never lowers `tier` or `model_tier`. The scorer needs retraining with the new head inputs (07).
**Reverse.** Only by a new owner decision replacing OD-10.

## A-21 Tier history records why each change happened, and model changes are `method_change`

**Context.** Every published row is kept, but the history did not say whether a tier moved because the band changed or because we changed our models (G-17, G-18).
**Decision.** At publish time `assessment.publish_or_queue` computes `change_cause` from the difference between the new row and the previous published row, first match wins: `review_decision`, `disavowal`, `disavowal_contradicted`, `new_evidence`, `evidence_removed`, `association_change`, `method_change`, `dormancy_noted` (temporal-tracking.md §5). A change where claims differ only by model-version restamps and a `ruleset_version`, `scorer_version` or stage model version changed is `method_change`. The history is served by `GET /bands/{id}/history` (06).
**Consequences.** A promotion that re-extracts the corpus shows up as `method_change`, never as news about the band. The fingerprint gains `temporal.dormant` and `temporal.trajectory`, so dormancy becomes a dated history entry.
**Reverse.** The cause is derived data; the rule order can change without migrating rows.

## Open points for the owner

| ID | Question | Default |
|---|---|---|
| A-OD-1 | Should a single qualifying-source accusation with nothing else be public at T2? | No: HR-50 needs two groups; a single one is a lead (HR-75) |
| A-OD-2 | Should unused leads be mentioned on the public page? | Only as a count in the coverage note |
| A-OD-3 | Enable thinking for verification before moving to 14B? | *Moved to the teacher (G-16)*: decided by the teacher-precision measurement against clicks in 07 (model-serving.md escalation step 2) |
