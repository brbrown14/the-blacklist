# Decisions — evaluation

Since 2026-11-24 the run-time LLM is replaced by a chain of small fine-tuned transformers (G-15), training labels come from a local teacher, weak signals and review clicks with no hand-labelling (G-16), and models improve through a gated retrain loop (G-17). ADRs E-01 to E-11 were written for the hand-labelled gold set and the LLM; each is marked below as kept, amended or superseded. E-12 to E-17 are new.

## E-01 The harness runs production code; Python only measures and trains

**Context.** A separate Python evaluation pipeline would drift from the Rust pipeline and measure something that is not deployed.
**Decision.** `bb-cli eval run` calls `bb-analysis` exactly as the worker does, with the `eval` profile. Python reads the run output files.
**Consequences.** Every eval needs a built Rust binary and a Postgres with a restored corpus. In return, a metric always describes the shipped code.
**Amended 2026-11-24.** Python now also *trains* the chain models (under `train/`, G-15). It still never runs pipeline logic: the promotion gate evaluates every trained model through the Rust harness.

## E-02 Frozen corpus in a separate database, identified by content

**Context.** The live corpus changes daily; results must be comparable across weeks.
**Decision.** `bb_eval` database restored from an immutable dump; `corpus_id` is a hash over included document hashes, the reference snapshot and the embedding model.
**Consequences.** Dumps of 1–3 GB to store.
**Amended 2026-11-24.** The weekly learning loop freezes a new corpus with each reference snapshot (formerly at most once per release cycle). Candidate and active models are always compared on the same corpus; trends across corpora are flagged.

## E-03 Three binary heads with monotonic constraints, association excluded from the serious heads

**Context.** Five-class boosting on a few hundred rows over-fits, the tiers are not ordinal, and "association never exceeds T2" must hold of the model too.
**Decision.** Heads `serious`, `explicit`, `concern`; T1 by rule; association features feed only `concern`. Calibration lives outside the ONNX graph.
**Consequences.** The Rust scorer wrapper in 04 must implement the head-to-tier mapping and read `feature_spec.json` and `calibration.json`. **Cross-section item**: `../04-analysis-engine/scoring.md` has to match this interface.
**Amended 2026-11-24 (G-18, OD-10).** Recency features are also excluded from `serious` and `explicit`; they may feed `concern` only, with a non-decreasing constraint. The scorer is trained on reviewed band labels from the reference set and retrained weekly; until enough reviewed bands exist it stays rules-only ([scorer-training.md](scorer-training.md)). Scorer files live in the model registry (role `scorer`).
**Reverse.** A single multi-class model can be exported behind the same three-file interface if the reference set later supports it.

## E-04 The 1% false-positive target is run as a zero-tolerance gate

**Context.** With a few hundred non-T3/T4 bands, one false positive already puts the 95% upper bound above 1% (see [metrics.md](metrics.md)).
**Decision.** Zero T3/T4 false positives on reviewed non-serious bands, end to end: promotion-gate check P2, and Gate R on the test split and on all reviewed negatives. Reports print the bound, not only the rate.
**Consequences.** Thresholds are set conservatively and recall pays for it. The reference set must grow its negative side before any stronger public claim than the printed bound is made.
**Kept 2026-11-24**, with the gold set's pooled 350 replaced by "all reviewed non-serious bands".

## E-05 Splits by related-band group; test split sealed and run-counted

**Context.** Related bands share documents and graph features. Repeated peeking at a test set turns it into a validation set.
**Decision.** Group split as specified in [gold-set-spec.md](gold-set-spec.md); training code refuses test rows; every test run is logged in `TEST_RUNS.md`.
**Consequences.** The test split is small at first, so test intervals are wide; the pooled estimate is printed beside it, with its optimism stated.
**Amended 2026-11-24.** Groups are assigned when their first reviewed item arrives and never move; split assignment is stored in `ref_group` (01), where a trigger forbids changing it; late cross-split links are reported as a leakage warning instead of moving anything. The "spent after five runs" rule is replaced by a quarterly old-vs-new comparison, because weekly promotion candidates would spend the split within weeks.

## E-06 Recorded LLM cassettes for CI; live runs on the box — *superseded by E-17*

**Context.** CI has no GPU. The model was the slow and variable part.
**Decision.** A `ChatModel` decorator recorded and replayed calls keyed by the full request. A cassette miss failed CI and routed the change to a self-hosted GPU job.
**Superseded.** There is no LLM on the run-time path. Cassettes remain only for the teacher (E-17).

## E-07 The reference set is private

**Context.** It lists real bands and persons with the owner's judgements, many of which never passed publication.
**Decision.** Reference snapshots, teacher cassettes and per-band reports live in a private repository (or an encrypted directory if the main repository becomes public). Only aggregate metrics are published.
**Consequences.** Outsiders cannot reproduce the numbers. The methodology page says so and describes how the reference set is built.
**Amended 2026-11-24**: "gold set" → reference set; the decision is unchanged.
**Reverse.** Publish a subset consisting only of bands whose assessments are already published after review.

## E-08 Run output as files, not tables

**Context.** Runs are write-once, analysed in Python, and should outlive `bb_eval`.
**Decision.** JSONL files in a run directory, mirrored to the `exports` bucket.
**Consequences.** No schema change in `01` for runs. Cross-run queries are done in pandas. (The model registry `model_version` is a table, owned by 01; a candidate's gate report is stored with it as `metrics.json`.)

## E-09 Claim precision by a stratified human-judged sample with reuse — *superseded by E-12*

**Context.** Judging every claim on every run was not feasible for one person.
**Decision.** 200 claims per run, stratified by type and language; judgements keyed by `dedup_key` and reused.
**Superseded.** The owner's claim clicks in the console are the claim-level reference items; claim precision is computed from them, and the teacher–student disagreement spot checks cover uncertain claims.

## E-10 Intra-rater agreement is accepted when there is no second labeller — *superseded by E-16*

**Context.** A personal project; no second labeller (OD-4).
**Decision.** Blind re-labelling by the same person after ≥ 21 days counted for an agreement gate.
**Superseded.** There is no labelling and no κ gate. An optional, low-volume blind re-show of reviewed items measures intra-rater consistency without gating (E-16).

## E-11 Draft tiers are what is measured

**Context.** Human review removes errors before publication, which would flatter the numbers.
**Decision.** All metrics use the pipeline's draft tier. Reviewer rejection rate is tracked separately in production.
**Consequences.** Published numbers understate the safety of what the public sees; that is the intended direction of error.
**Kept 2026-11-24.** In review-after mode (G-14) draft T3/T4 tiers are public before review, so a lowered T3/T4 result is also counted as a public false positive with the time it was up.

## E-12 The reference set grows from review clicks and replaces the hand-labelled gold set

**Context.** The owner does not want to hand-label (G-16, OD-8). The 500-band gold set would have taken an estimated 100–130 hours. The owner already reviews every result in review-after mode (G-14).
**Decision.** Every approve, reject (with a model-relevant reason), correction, tier override, mark-reviewed, spot-check verdict and merge decision becomes a reference item, exported to immutable snapshots ([gold-set-spec.md](gold-set-spec.md)). Clicks are the only labels used for evaluation and outrank teacher labels in training. The gold set's hard-negative categories become coverage targets, seeded by weak signals; its group split, sealed test split, changelog and labelling principles are kept.
**Consequences.**
- No labelling block on the critical path; the reference set grows with use.
- Items exist because the system showed something, so precision is measured well and recall only partly. Every item records its `origin`, and recall metrics print the optimistic reference-set figure beside the spot-check estimate.
- The owner sees the system's answer before clicking (anchoring). Stated in every report; not measured.
**Reverse.** A hand-labelled set can still be added later as items with `origin = labelled`, using the same files.

## E-13 Provisional mode until the reference set reaches its minimum size

**Context.** On day one there are no clicks, but models must be trained and results shown.
**Decision.** Below ≥ 30 reviewed T3/T4 and ≥ 100 other reviewed bands in the test split, gate mode is **provisional**: metrics compare the student with the teacher on a held-out random sample and band tiers with strong weak signals; every report and console metric says "provisional"; every promotion needs the owner's approval; the scorer may use weak band labels at low weight.
**Consequences.** Early numbers measure consistency, not accuracy. That is acceptable in personal mode (G-13) and a blocker on the going-public checklist: Gate R for launch must pass in `reviewed` mode.

## E-14 Every model version passes the promotion gate P1–P6

**Context.** Models are retrained weekly (G-17). Without a gate, a retrain could quietly change public tiers.
**Decision.** Each candidate (chain stage or scorer) is evaluated by `model.evaluate` against the active model with all other stages fixed: stage metric not worse (P1), zero T3/T4 false positives on reviewed negatives (P2), reviewed-decision disagreements counted (P3), INT8 parity (P4), churn ≤ 2% with no change in or out of {1, 3, 4} without approval (P5), sealed test last (P6). Per-stage thresholds are in [ci-gates.md](ci-gates.md). Auto-promotion only in `reviewed` mode with no {1, 3, 4} change; otherwise one-click owner approval with a diff.
**Consequences.** The promotion gate, not a CI job, is the main quality gate. CI proves code stability on a fixed CI subset; the gate proves model quality on the reference set. Tier changes caused by promotion are `method_change` in the tier history.

## E-15 No self-training; fine-tune from base checkpoints every time

**Context.** A student trained on its own predictions confirms its own errors; fine-tuning the previous fine-tune compounds drift over generations.
**Decision.** Training data for a stage is teacher labels (`train_label`) plus reference-set train items, never the student's own predictions. Each training run starts from the pinned **base checkpoint** (`deploy/models.lock`) with a fixed seed, and writes a data manifest of every row used.
**Consequences.** Training cost grows with the label pool (bounded by `training_max_minutes`). Any model can be reproduced from its manifest and base checkpoint. Errors of the teacher are still learned; clicks and teacher precision against clicks are the correction.

## E-16 Spot checks measure misses; blind re-show is optional

**Context.** Clicks on flagged results show false positives, not misses. With one reviewer there is no inter-rater agreement.
**Decision.** A small weekly spot-check stream ([continuous-learning.md](continuous-learning.md): random T0 and T2 bands, hard-negative candidates, teacher–student disagreements; about 20 clicks a week, optional in any week) supplies unbiased miss estimates and hard negatives. Optionally (default off, ≤ 2 a week), an item reviewed ≥ 21 days earlier is re-shown blind to measure intra-rater consistency; reported, never gated.
**Consequences.** Recall and the under-call rate get an unbiased but noisy estimate. The review-load trigger of G-16 covers spot checks; reducing them slows the growth of the reference set, which the report shows.

## E-17 Eval runs pin model versions; CI runs the chain on CPU INT8; cassettes only for the teacher

**Context.** With encoders instead of an LLM (G-15), the chain is fast and deterministic per execution provider, and small enough to run on a CI runner's CPU.
**Decision.** Every eval run records the exact version of every stage model and the provider. CI (Gate A) runs the fixed CI subset with the committed `models.json` on CPU INT8 and compares with a committed baseline. GPU FP32 vs CPU INT8 differences are bounded by the parity check (P4), and comparisons always use the same provider on both sides. The teacher keeps a recorded mode on a fixed `teacher-ci` chunk set, for regression-testing teacher prompts (Gate T).
**Consequences.** CI no longer needs cassettes for the run-time path, and a cassette miss no longer blocks ordinary code changes. CI must cache about 1.5 GB of INT8 model files.
**Supersedes** E-06.
