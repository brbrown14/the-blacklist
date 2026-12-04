# Continuous learning

How the run-time chain (G-15) and the scorer are trained, re-trained and promoted while the crawlers keep adding data, **without hand-labelling** (G-16, G-17).

```mermaid
flowchart TB
  crawl["crawlers (02) → new chunks (03)"] --> samp["teacher sampler<br/>(nightly)"]
  weak["weak signals<br/>watchdog lists, NSBM rosters,<br/>MA themes, tags, lexicon"] --> samp
  student["active chain<br/>uncertainty + disagreement"] --> samp
  samp --> teacher["teacher.label<br/>Qwen3-8B, local, overnight"]
  teacher --> tl[("train_label")]
  console["owner's review clicks (05)<br/>+ weekly spot checks"] --> ra[("review_action")]
  ra --> ref[("reference set<br/>train / val / sealed test")]
  tl --> train["trainer (weekly, or on demand)"]
  ref --> train
  train --> cand["candidate models<br/>model_version status=candidate"]
  cand --> gate{"promotion gate"}
  ref --> gate
  gate -->|"pass, no 1/3/4 tier change"| promote["promote"]
  gate -->|"pass, would change a 1/3/4 tier<br/>or a reviewed decision"| owner["owner approves diff (05)"] --> promote
  gate -->|fail| rej["rejected, report kept"]
  promote --> rex["re-extract corpus → re-score<br/>history cause: method_change"]
```

## Label sources

| Source | Table | Trust | Used for |
|---|---|---|---|
| Weak signals | `weak_label` (entity- or chunk-level; `source`, `signal`, `value`, `observed_at`) | low | Sampling, hard-negative discovery, provisional band-level metrics. Never the only label for an S2–S5 example |
| Teacher | `train_label` (chunk-level; `teacher_version`, teacher JSON, located spans, `status`) | medium | Training targets for S1–S5 |
| Clicks | `review_action` (05), exported into the **reference set** | high | Training targets (weight ×5, configurable) and **all evaluation** |

When a click and a teacher label disagree on the same item, the click wins and the teacher label is marked `superseded_by_review`. The disagreement is counted towards teacher precision.

### Weak signals

| Signal | From | Suggests |
|---|---|---|
| On a curated watchdog list | watchdog connector (02) | band-level positive prior |
| Released on a label whose roster is known NSBM/RAC | `edge` + curated label list | association prior (T2-ish), positive-chunk sampling |
| Metal Archives lyrical themes: "National Socialism", "Racism", "White pride" … | MA connector | positive prior |
| MA themes "Paganism", "War", "Satanism", "History" with **no** positive prior | MA connector | hard-negative candidate (`hn_pagan`, `hn_war`, `hn_satanic`) |
| Last.fm tags `nsbm`, `rac` | Last.fm connector | weak positive prior (crowd) |
| Same `name_norm` as a T3/T4 entity | 03 | namesake hard-negative candidate (`hn_namesake`) |
| A former member (ended `member_of` edge) has T3/T4-level claims; the band itself has none | `edge` + claims | `hn_exmember` candidate |
| Anti-fascist lexicon hits ("anti-fascist", "Good Night White Pride", "NSBM out" and translations) | 03 lexicon | `hn_antifa` candidate |
| Ambiguous-lexicon hits plus shock-themed MA themes, with no positive prior | MA + lexicon | `hn_edgy` candidate |
| Lexicon hit with an "ambiguous" flag | 03 | uncertain chunk for sampling |

Weak signals are combined by a documented weighted vote (`train/weak.py`), not a learned label model. They are too few and too correlated to fit one honestly.

## Teacher sampling (nightly)

The teacher can label about 4,000 chunks a night (estimate). Which chunks matter more than how many:

| Share | Stream | Why |
|---|---|---|
| 35% | **Uncertainty**: chunks where an active stage's probability is near its threshold (S1 near `θ₁`, S3 low margin, S5 near `θ_sup`) | Labels where the student is least sure teach it the most |
| 20% | **Disagreement**: the student's band-level outcome contradicts a strong weak signal (e.g. on a watchdog list but T0; or a hard-negative candidate with a T3+ claim) | Finds systematic misses and false alarms |
| 15% | **Coverage**: languages, sources and hard-negative categories below their target count in `train_label` | Keeps non-English and hard negatives represented |
| 10% | **Fresh**: chunks first seen in the last 7 days | Tracks new vocabulary and sources (drift) |
| 20% | **Random**: uniform over chunks that pass mention tagging | The only unbiased sample. Used for the student–teacher agreement metric and for drift monitoring |

Chunks flagged by the injection regex are excluded. Per-band caps (≤ 50 chunks per entity per night) stop one prolific band from dominating.

## Spot checks: measuring what the system misses

Clicks on results the system flagged only measure precision. To see misses, the console (05) shows the owner a small **spot-check stream**:

| Stream | Per week (default) | What the owner answers |
|---|---|---|
| Random T0 bands that have ≥ 1 document | 5 | "Agree T0" or "This should be higher". Optionally approve a claim the system dropped (the console lists S1-positive spans that did not become usable claims). "Should be higher" queues **all** of that band's chunks for the teacher the next night, including chunks S1 gated out: this is how S1's misses become visible, since a chunk no model passed is never shown to the owner |
| Random T2 bands | 3 | Agree / too high / too low |
| Hard-negative candidates (weak signals above) | 4 | Agree / disagree with the tier |
| Teacher-vs-student disagreements on single claims | 8 | Pick the right label (one click per item) |
| `consistency_recheck` (optional, off by default) | 0–2 | An item the owner already reviewed months ago, shown blind again. Measures the owner's own consistency; no gate |

About 20 clicks a week, configurable (`[review.spot_checks]`). Spot checks are optional in any given week. The reference set just grows more slowly.

## Reference set (replaces the hand-labelled gold set)

Every click becomes a reference item:

| Level | Item | Labels |
|---|---|---|
| Claim | an approved or rejected claim, or a corrected claim type/subject | S2 span (approved = positive), S3 type/polarity, S4 subject, S5 verdict |
| Band | a reviewed tier, an override, a spot-check verdict | band-level tier for the scorer and the end-to-end metrics |
| Entity pair | a merge or split decision (03 queue) | entity-resolution pairs |

- **Splits by group, as before** ([gold-set-spec.md](gold-set-spec.md)): bands linked by shared members, splits or small flagged labels form a group; groups are assigned train 60 / validation 20 / test 20 at the time their first reviewed item arrives, and **never move**.
- The **test split is sealed**: used only by the promotion gate and releases, never for threshold tuning.
- Each reviewed item records `as_of` (the click date). A later click on the same item supersedes it; both are kept.

### Bootstrap: before there are enough clicks

| Reference set size (test split, bands) | Gate mode | What metrics mean |
|---|---|---|
| < 30 T3/T4 and < 100 others | **provisional** | Student vs teacher on the random teacher stream (consistency, not truth), plus band-level agreement with strong weak signals. Every report and console metric is labelled "provisional". Promotions in provisional mode always need the owner's approval |
| ≥ 30 T3/T4 and ≥ 100 others | **reviewed** | Precision and recall against clicks, as in [metrics.md](metrics.md) |

The first models are trained purely on teacher labels, and the first published results are therefore provisional. That is acceptable in personal mode (G-13); it is a blocker on the going-public checklist.

## Training

| | |
|---|---|
| Where | `trainer` container (`bb-trainer` image), Python under `train/`, GPU training mode (`model-serving.md`) |
| When | Weekly (`maint.retrain_plan`, Sunday after the teacher window), and only for stages with ≥ 500 new teacher labels or ≥ 30 new clicks since their last training. On demand: `bb-cli train <stage>` |
| Data | All `train_label` rows for the stage (status `kept`) + reference-set **train** items (weighted) for the stage. Never the student's own predictions |
| Procedure | Fine-tune from the **base checkpoint** each time (not from the previous fine-tune), so errors do not compound across generations. Fixed seed. Early stopping on reference-set validation (provisional mode: a held-out slice of the random teacher stream) |
| Outputs | ONNX FP32 + INT8, `calibration.json` (temperature scaling, thresholds), `metrics.json`, data manifest (row IDs and hashes of all training data) → object store `models/<stage>/<version>/`; a `model_version` row with `status = candidate` |
| Scorer | The LightGBM scorer ([scorer-training.md](scorer-training.md)) is retrained in the same weekly loop from reviewed band-level labels, plus weak band labels at low weight while provisional |

`model_version.version = <stage>@<sha256 of ONNX + calibration>[:12]`.

## Promotion gate

Run by `model.evaluate` on each candidate, against the active model of the same stage, with all other stages fixed at their active versions:

| # | Check | Pass when |
|---|---|---|
| P1 | Stage metric on the reference validation split (provisional: teacher hold-out) | candidate ≥ active − 0.01, and at least one headline metric better (thresholds per stage in [ci-gates.md](ci-gates.md)) |
| P2 | **T3/T4 false positives** on reviewed non-T3/T4 bands, end to end | **0** (unchanged from E-04) |
| P3 | Reviewed decisions | no reviewed claim verdict and no reviewed tier would be contradicted. (Reviewed rows are never changed by a re-run anyway; this check counts how many the candidate *disagrees* with, as a quality signal) |
| P4 | INT8 parity | INT8 vs FP32 agreement ≥ 99% on argmax over the validation split |
| P5 | Churn | dry-run re-score of a sample (all T1/T3/T4 published + 2,000 random others). Share of public tiers that change ≤ 2%, and **no change in or out of {1, 3, 4}** without approval |
| P6 | Sealed test | run only when P1–P5 pass; logged in `TEST_RUNS.md`. To avoid wearing out the test split with weekly runs, P6 reports only pass/fail against the active model (the per-band results stay sealed); a full test-split report is opened quarterly ([gold-set-spec.md](gold-set-spec.md), E-05). A drop of > 0.02 in any headline metric blocks |

Outcome:

| Result | Action |
|---|---|
| P1–P6 pass and P5 shows no change touching {1, 3, 4} | **Auto-promote** (in `reviewed` gate mode only) |
| P1–P6 pass but P5 shows such changes, or gate mode is `provisional` | **Owner approval**: a "model update" item on the console with the metric diff and the list of bands whose tier would change. One click approves or rejects |
| Any check fails | `status = rejected`; the report stays in the registry |

**S6 (translation)** is used off the shelf and is not in the retrain loop. It has no INT8 build, so P4 does not apply. Its faithfulness is measured from the console's "translation wrong" flag; a high rate is handled by changing the opus-mt model for that language or by tightening `θ_tr`.

## After promotion

1. `model_version` row → `active`; the previous one → `retired` (kept; rollback = `bb-cli model activate <version>`).
2. `NOTIFY model_promoted` → the worker reloads.
3. `maint.reextract_plan` enqueues `analysis.run` (`trigger = "version_change"`, priority 15) for every entity with ≥ 1 S1-positive chunk. The stage's cache is invalidated (claim-extraction.md); stages before it are reused.
4. Re-scores publish through the normal lifecycle; history entries get `change_cause = method_change` ([temporal-tracking.md](../04-analysis-engine/temporal-tracking.md)).
5. Reviewed claims keep their review status. A claim that the new model would no longer extract is **not deleted**; it stays with its review decision.

## Drift and health

| Signal | Source | Alert when |
|---|---|---|
| Student–teacher agreement on the random stream, per stage | nightly | drops > 5 points vs its 4-week median |
| Same, per language | nightly | any language with ≥ 50 samples drops > 10 points |
| Teacher precision against clicks, per stage | weekly | < 0.85 for S3/S5 → escalation step 2 in model-serving.md |
| S1 positive rate on fresh chunks | daily | doubles or halves vs 4-week median (new source or vocabulary) |
| Weeks since last promotion per stage | weekly | informational |

## Review load (G-16 revisit trigger)

The console shows, per week: clicks made, minutes in the review workspace, spot checks answered, and the backlog (unreviewed T3/T4 + pending spot checks + pending model approvals). **Trigger to revisit the review-click approach:** backlog > 200 items, or oldest item > 30 days, for two consecutive weeks. Then the console raises a banner and the options are: fewer spot checks, auto-approve promotions that change ≤ N tiers, narrower backfill, or a second reviewer. The owner decides.

## Jobs added (contracts in 00)

| Kind | Queue | Purpose |
|---|---|---|
| `teacher.sample` | maint | Nightly: pick chunks by the streams above, write `train_label` rows with `status = queued` |
| `teacher.label` | gpu (teacher mode) | Label a batch of queued chunks with Qwen3-8B; locate spans; set `status = kept / negative / discarded` |
| `model.train` | gpu (training mode) | Run the trainer container for one stage |
| `model.evaluate` | gpu (inference mode) | Promotion gate for a candidate |
| `maint.retrain_plan`, `maint.reextract_plan`, `maint.drift_report`, `maint.spot_check_plan`, `maint.model_prune` | maint | Schedule training, re-extraction after promotion, nightly drift metrics, weekly spot checks, artefact retention |

## Storage

| What | Where (01 schema) |
|---|---|
| Pending and answered spot checks | `spot_check` |
| Pending model approvals | `model_version.status = awaiting_approval` |
| Reference-set split assignment | `ref_group`, `ref_group_member` (split never changes) |
| Model artefacts | `models` bucket, `models/<stage>/<version>/`. Retention (`maint.model_prune`): keep every `active` version and the last 3 `retired` per stage; delete `rejected` candidates after 30 days, keeping their reports; total budget 100 GB (estimate) |
