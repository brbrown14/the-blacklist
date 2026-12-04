# Metrics

"Predicted tier" is the pipeline's **draft** tier (`assessment.tier`, after rules, before any human review). Review is a further safety layer and is not counted in these numbers, so they are conservative for what the public sees (E-11).

"Reference" means the **reviewed** label from the owner's clicks ([gold-set-spec.md](gold-set-spec.md)). Notation: `g` reviewed tier, `p` predicted tier, `S = {3, 4}` the serious tiers, `N` bands in the evaluated split, `1[·]` indicator.

## Provisional and reviewed reporting

Every metric is reported in one of two modes ([continuous-learning.md](continuous-learning.md), bootstrap):

| Mode | When | What the numbers compare | Label in every report and console view |
|---|---|---|---|
| **provisional** | test split has < 30 reviewed T3/T4 or < 100 other reviewed bands | Student vs **teacher** on a held-out slice of the random teacher stream; band tiers vs **strong weak signals** (watchdog list → serious expected; hard-negative candidate → non-serious expected) | "provisional: consistency with the teacher, not accuracy" |
| **reviewed** | both minimums met | Predictions vs **clicks**, as defined below | — |

A metric that has reviewed items but fewer than 30 of them is printed with its interval and the word "thin". Provisional and reviewed numbers are never mixed in one row or one trend line.

## Tier metrics (end to end)

| Metric | Formula | Target |
|---|---|---|
| Precision of tier `t` | `Σ 1[p=t ∧ g=t] / Σ 1[p=t]` | T4 ≥ 0.97, T3 ≥ 0.95 |
| Recall of tier `t` | `Σ 1[p=t ∧ g=t] / Σ 1[g=t]` | **T4 ≥ 0.85**; T3 ≥ 0.70; T1 ≥ 0.60 |
| **T3/T4 false positives** | `FP_S = Σ 1[p∈S ∧ g∉S]` over reviewed non-serious bands, `N_neg = Σ 1[g∉S]` | **0** (E-04; promotion gate P2) |
| Serious recall | `Σ 1[p∈S ∧ g∈S] / Σ 1[g∈S]` | ≥ 0.80 |
| Hard-negative FP, per category | `FP_S` within each `hn_*` category | 0 in every category |
| Under-call rate | `Σ 1[g∈S ∧ p=0] / Σ 1[g∈S]` | ≤ 0.05 (a T4 band shown as "No evidence found" is the second-worst error) |
| Under-call rate, random spot checks | share of random-T0 spot checks (`spot_check`)  the owner rated "should be higher" | reported, with interval; the only unbiased miss estimate |
| Association cap violations | `Σ 1[p∈S ∧ no usable direct claim]` | 0, by construction; tested as an invariant |
| Confusion matrix | 5×5 counts | reported |

Gated metrics leave out superseded and inconsistent items. Cross-split links are a leakage warning; test metrics are also printed without the linked bands ([gold-set-spec.md](gold-set-spec.md)).

### What clicks can and cannot see

Reference items exist because something was shown to the owner. That shapes what each metric can prove:

| Question | Can clicks answer it? |
|---|---|
| Is a flagged result right? (precision, false positives) | **Yes.** The owner reviews every T1/T3/T4 result and the results map shows the rest |
| Did the system miss a serious band? (recall) | **Partly.** Reviewed serious bands mostly entered because the system flagged them, so recall on the reference set is **optimistic**. Misses appear only through overrides upwards and the random T0/T2 spot checks. Both numbers are printed |
| Did S1 drop a relevant chunk? | **No**, not from clicks: a chunk that no model passed is never shown. S1 recall is measured against teacher labels on the random stream, and against clicks only for chunks that an earlier or candidate model surfaced. A band-level "should be higher" on a spot check queues all of that band's chunks for the teacher (disagreement stream), which is how such misses become measurable |
| Did S2 miss a span? | **Partly**: through the spot-check list of S1-positive spans that did not become usable claims |

So: **precision-side numbers are measured; recall-side numbers are bounded from both sides** (optimistic from the reference set, noisy from spot checks), and the report shows both.

### What n can and cannot prove about the false-positive rate

The exact one-sided 95% upper bound (Clopper–Pearson) on a rate after observing `x` false positives in `n` trials, for `x = 0`, is `1 − 0.05^(1/n)`.

| Reviewed non-serious bands (`n`) | FPs observed | 95% upper bound on the true FP rate | Supports "< 1%"? |
|---|---|---|---|
| 100 (test split at the `reviewed` minimum) | 0 | 2.95% | no |
| 250 | 0 | 1.19% | no |
| 299 | 0 | 0.997% | yes, just |
| 350 | 0 | 0.85% | yes |
| 350 | 1 | 1.35% | no |
| 1,000 | 4 | 0.91% | yes |

Consequences, stated plainly:

- When the reference set first reaches `reviewed` mode, **even a perfect result cannot demonstrate a rate below 1%**: 100 negatives give a 2.95% bound. Hence E-04: the target is run as a **zero-tolerance** gate (P2), and the report prints the bound, never the point estimate alone.
- The bound tightens only as reviewed negatives accumulate. Spot checks alone add about 12 a week (5 random T0, 3 random T2, 4 hard-negative candidates; estimate), so roughly 300 pooled negatives take about half a year from spot checks alone, less with results-map review. The report prints the current `n` and the date at which the bound would pass 1% at the current rate.
- Reviewed negatives are not a random sample: hard-negative candidates are over-represented and the owner reviews what they choose to. The measured rate is meant to be pessimistic for a random band. We do not correct for that; the pessimistic number is the one we publish.

### Pooled false-positive estimate

The test split alone is small. The report therefore shows three rows, and the gate uses them as follows:

| Row | Optimism | Used by |
|---|---|---|
| test only | none (never trained or tuned on) | P6, releases |
| validation + test | small (thresholds and early stopping use validation) | report |
| all reviewed non-serious bands | larger: train items are training targets for the chain (×5 weight) and the scorer is scored out of fold | P2 counts FPs here, end to end; any one blocks |

- **Scorer**: train-split bands are scored by grouped 5-fold cross-validation (each band scored by a model that did not see its group).
- **Chain models**: no cross-validation (too expensive per week). The optimism of the pooled row is stated, not corrected.
- **Production evidence**: in review-after mode, T3/T4 drafts are published before review (G-14), so every T3/T4 result the owner lowers is a **public** false positive for the time it was up. `reviewer_rejection_rate = lowered T3/T4 results / reviewed T3/T4 results` and the time each was public are tracked monthly. This measures precision among flagged bands, a different quantity from the FP rate, and is reported as such.

## Per-stage metrics (run-time chain)

Measured on claim-level reference items of the evaluated split (provisional mode: on teacher labels of the held-out random stream). Stage definitions are in `../04-analysis-engine/claim-extraction.md` and `verification.md`.

| Stage | Headline metric | Definition | Target |
|---|---|---|---|
| S1 relevance | **Recall at `θ₁`** | share of positive chunks (chunks of approved claims, spot-check spans and teacher-positive chunks) with `p_relevant ≥ θ₁` | ≥ 0.98 (the threshold is chosen for it) |
| | Pass rate | share of all chunks with `p_relevant ≥ θ₁` | reported; a cost signal |
| S2 span tagger | **Span F1, exact** | `EVIDENCE` spans with identical byte offsets after whitespace trimming (seqeval, strict mode on BIO tags) | reported; tracked for regressions |
| | **Span F1, overlap** | a predicted span matches a reference span when they overlap by ≥ 50% of the reference span's bytes | ≥ 0.80 (initial target, estimate) |
| | `SPEAKER`, `REL_ENTITY`, `DATE` F1 | overlap F1 per tag | reported |
| S3 claim classifier | **Macro-F1 over `claim_type`** | unweighted mean of per-type F1, `none` included | ≥ 0.75 (initial target, estimate) |
| | Per-type F1 | table, with `n` per type | reported; types with n < 30 marked thin |
| | Polarity accuracy | on items with a reviewed polarity | ≥ 0.90 |
| S4 subject attribution | **Accuracy** | on reviewed `yes` / `no` items; `cannot_tell` counts as wrong for `yes` items and as right for `no` items (it keeps the claim out of the usable set) | ≥ 0.90 |
| | **Namesake trap rate** | share of namesake traps (`subject = no` items in `hn_namesake` groups) that S4 scores `yes` | ≤ 0.02 |
| | Trap rate, all | same, over all `subject = no` items | ≤ 0.02 |
| S5 verifier | **Supported precision** | among items S5 labels `supported`, share the owner approved | **≥ 0.95** (`θ_sup` is chosen for it) |
| | Supported recall at that precision | among approved items, share S5 labels `supported` | reported |
| | `unclear` share | | reported; > 30% is an alert in 04 |
| S6 translation | **Faithfulness rate** | share of translated quotes whose bge-m3 cosine with the source is ≥ `θ_tr` | reported; a fall of > 5 points vs the active model blocks |
| | Reviewed faithfulness | share of translations the owner did not flag as wrong, where the console offers that flag | reported (*depends on 05 offering the flag*) |

Every per-stage table is also printed **per language** (`chunk.lang`) for languages with ≥ 30 items. The stage under test runs with all other stages at their active versions, so a stage metric isolates that stage.

## Teacher and loop metrics

| Metric | Definition | Target or alert |
|---|---|---|
| **Teacher precision against clicks**, per stage and language | among clicked items that also have a teacher label, share where the teacher agreed with the click (S2: overlap match; S3: type; S4: subject; S5: verdict) | < 0.85 for S3/S5 → escalation step 2 ([ci-gates.md](ci-gates.md)) |
| **Student–teacher agreement**, per stage and language | agreement on the random teacher stream (never trained on) | drop > 5 points vs 4-week median (per language: > 10 points with ≥ 50 samples) → drift alert |
| Teacher schema failures | teacher replies that failed JSON-schema validation after retries | ≤ 0.5% |
| Teacher quote mismatch / repair | per night, from `../04-analysis-engine/verification.md` | > 15% / > 20% alert |
| **INT8 parity** | agreement of argmax between INT8 (CPU) and FP32 (GPU) on the validation split; S2 at token level | ≥ 99% (P4) |
| **Churn** | share of public tiers that change in a dry-run re-score of all published T1/T3/T4 plus 2,000 random others; plus the count of changes into or out of {1, 3, 4} | ≤ 2%; changes touching {1, 3, 4} need approval (P5) |
| Reviewed-decision disagreement | count of reviewed claim verdicts and tiers the candidate disagrees with | reported (P3) |
| Weak-signal agreement | band tiers vs strong weak signals (provisional mode's band-level metric) | reported |

## Claim-level invariants

| Metric | Definition | Target |
|---|---|---|
| **Citation validity** | Share of stored claims whose `quote` equals `chunk.text[quote_start..quote_end]` byte for byte, and whose `doc_id` snapshot exists with a matching `content_hash`. Plus: share of summary markers `[c:<id>]` that resolve to a claim in `assessment_claim` | **100%** (invariant; a single failure fails the run) |
| Quote invariant failures | Gate 1 failures for run-time candidates (`bb_analysis_quote_invariant_failed_total`) | **0** (a failure is a bug in span decoding) |
| Claim precision (reviewed) | share of reviewed usable claims that were approved, overall and by `claim_type` and language, Wilson 95% interval | ≥ 0.90 overall; `wrong_subject` ≤ 0.02 |
| Claim recall (reference) | share of approved reference claims (and spot-check spans) matched by a usable claim with the same `claim_type` and ≥ 50% byte overlap in the same document | ≥ 0.70; for `basis` types of T4 bands ≥ 0.85. Optimistic, see "What clicks can and cannot see" |

Claim precision used to be a 200-claim sample judged by hand per run (E-09, superseded). The owner's claim clicks replace it; they are biased towards decisive claims of flagged bands, and the 8-per-week teacher–student disagreement spot checks cover the uncertain middle.

## Retrieval metrics

Evaluated on the evidence chunks of approved reference claims (the chunk containing the quote).

| Metric | Formula | Target |
|---|---|---|
| Recall@k before rerank | `evidence chunks in the top k candidates / all evidence chunks`, k = 100 | ≥ 0.95 |
| Recall@k after rerank | same, k = top-N passed to the chain (default 20) | ≥ 0.85 |
| MRR of the first evidence chunk | mean of `1 / rank` per band | reported |
| Per-language recall@20 | as above, by `chunk.lang` | no language under 0.70 |
| Source mix | share of evidence chunks found by `knn`, `fts`, `mention` (from `run_chunk.sources`) | reported |

Approved claims were, by construction, retrieved by some earlier retrieval configuration. These numbers are therefore a **regression check** for retrieval changes, not an absolute recall.

## Entity-resolution metrics

On `er_pairs.jsonl` (merge-queue decisions and splits of automatic merges).

| Metric | Formula | Target |
|---|---|---|
| Merge precision (automatic) | `1 − splits of automatic merges / automatic merges` | ≥ 0.99 (Phase 1 exit criterion). An upper bound: an unnoticed false merge is not counted |
| Queue decision agreement | share of queue pairs where the resolver's proposed decision matched the owner's | reported |
| Namesake false-merge count | wrong merges among `category = namesake` | 0 |

Automatic merges that are never questioned do not reach the queue, so merge recall can no longer be measured from pairs; the hand-checked 200-pair sample of the Phase 1 exit criterion (03) stays the measurement for that.

## Calibration

`score` is the calibrated probability that the band is T3 or T4.

| Metric | Definition | Target |
|---|---|---|
| Expected calibration error | 10 equal-mass bins: `ECE = Σ_b (n_b / N) · |mean(score)_b − mean(1[g∈S])_b|` | ≤ 0.05 on validation (out-of-fold), reported on test |
| Brier score | `mean((score − 1[g∈S])²)` | reported; must not get worse than the active scorer by more than 0.01 |
| Reliability diagram | plot per run | in the report |
| Stage calibration | ECE of each stage's temperature-scaled probabilities (S1, S3, S5) on validation | reported |
| Confidence usefulness | accuracy of the tier in the top third of `assessment.confidence` minus accuracy in the bottom third | > 0 |

With about 100 validation bands the ECE estimate is noisy (standard error around 0.03), so it is a regression signal, not a precise measurement. It improves as the reference set grows.

## Cost and latency

Taken from `analysis_run.stats` and the job tables. Budgets are estimates until Phase 0 measures them (`../00-system-architecture/model-serving.md`).

| Metric | Definition | Budget |
|---|---|---|
| Wall time per band, GPU mode | `finished_at − started_at`, median and p95 | median ≤ 40 s, p95 ≤ 90 s |
| Wall time per band, CPU INT8 mode | same, while the GPU is in teacher or training mode | median ≤ 60 s, p95 ≤ 180 s |
| Stage time per band | S1–S6 separately, by provider | reported |
| Rerank seconds per band | CPU | ≤ 25 s |
| Projected bands per day | `86,400 × 0.9 / mean wall time`, CPU mode | ≥ 500 |
| Teacher labels per night | `train_label` rows written per teacher window | ≥ 3,000 (quota 4,000) |
| Training minutes per stage | per `model.train` job | ≤ `training_max_minutes` (240) |

## Summary-text metrics

Summaries are templates (`../04-analysis-engine/summary-generation.md`).

| Metric | Definition | Target |
|---|---|---|
| Validator pass rate, templated summaries | V2–V10 over the summaries of every reference band | **100%** (a template that fails the validator is a template bug) |
| Forbidden-phrase rate in stored summaries | per the wording contract in `../06-public-api-web/pages.md` | 0 |
| Reviewer-edit rejection rate | reviewer edits rejected on save by V2–V10 | reported |

## Reporting rules

- Every rate is printed as `x / n = r (95% CI lo–hi)`; Wilson intervals for proportions, exact bound when `x = 0`.
- Every report states the gate mode (provisional or reviewed), the reference snapshot, the corpus ID, the split, the version of **every** stage model and the scorer, the execution provider (GPU FP32 or CPU INT8), and the seed.
- Comparisons against the active model use paired tests on per-item outcomes (McNemar for tier and per-stage correctness); a change is called an improvement or a regression only when p < 0.05 or when a gate flips.
