# Reference set specification

> **Replaced on 2026-11-24 by G-16.** This file used to specify a hand-labelled **gold set** of 500 bands. There is no hand-labelling any more. Evaluation now uses a **reference set** that grows from the owner's review clicks (G-14, G-16, OD-8). The filename is kept so that links do not break. How clicks are collected, how the teacher is sampled and how models are promoted is in [continuous-learning.md](continuous-learning.md); this file specifies what a reference item is, how it is stored, how it is split, and what the review principles are.

## What carried over from the gold set, and what did not

| Gold-set element | Now |
|---|---|
| 500 hand-labelled bands in fixed strata | **Dropped.** Reference items are created by clicks. Strata become **coverage targets** (below) |
| Hard-negative categories `hn_*` | **Kept as coverage targets** for the reference set and for teacher sampling, seeded by weak signals |
| Group-based split, train 60 / validation 20 / test 20 | **Kept.** Groups are assigned when their first reviewed item arrives and never move |
| Sealed test split, `TEST_RUNS.md` | **Kept.** Used only by the promotion gate (P6) and release decisions |
| `CHANGELOG.md` | **Kept**, for manual corrections; ordinary changes of mind are new clicks and are recorded automatically |
| Labelling guide | **Kept as the review guide.** The principles now guide how the owner reviews, and how the teacher prompt is written |
| `claims.jsonl`, hand-written claim gold | **Replaced** by claim-level reference items from claim clicks |
| `er_pairs.jsonl`, 400 hand-made pairs | **Replaced** by pairs from merge-queue decisions (03) |
| Double labelling, Cohen's κ gate | **Dropped.** One reviewer. An optional, low-volume blind re-show measures intra-rater consistency (below) |
| E-04: zero T3/T4 false positives | **Kept**, on reviewed non-T3/T4 bands (promotion gate P2) |
| Versions `v1`, `v2` | **Replaced** by dated, immutable export snapshots |

## Where reference items come from

Every review action in the console (05) that states what is true about a result becomes a reference item. The export reads `review_action` (01 schema), never model output.

| Click (05) | Level | Labels it gives |
|---|---|---|
| Approve claim | claim | S2 span positive; S3 `claim_type` and polarity as shown (or as corrected); S4 `yes`; S5 entailment |
| Correct claim type or polarity, then approve | claim | as above, with the corrected S3 labels; the shown labels count as an S3 error |
| Reject claim, `wrong_subject` | claim | S4 `no`; a **trap** item (the span is about someone else) |
| Reject claim, `not_supported` or `quote_out_of_context` | claim | S5 not entailment; S4 `yes` unless the owner also marks the subject wrong |
| Reject claim, `satire_or_fiction` | claim | S3 `none` (not a claim in the sense of the taxonomy) |
| Reject claim, `source_unreliable`, `duplicate`, `other` | claim | **No model label.** Kept for the band-level record only. A source problem is not a model error |
| Approve a span the system dropped (spot check, see [continuous-learning.md](continuous-learning.md)) | claim | S2 span positive that the active model missed; S3/S4/S5 labels as entered |
| Mark reviewed (tier unchanged) | band | reviewed tier = the shown tier |
| Tier override | band | reviewed tier = the override; the shown tier is recorded as `system_tier` |
| Spot-check verdict (agree / higher / lower / pick label) | band or claim | as the verdict says; `origin` records which spot-check stream it came from |
| Merge, keep separate, split (03 merge queue) | entity pair | `same` / `different` |

Rules:

- A later click on the same item supersedes the earlier one. Both are kept (`superseded_by`). Metrics use the latest.
- A click that a re-score makes obsolete (the claim is no longer extracted) stays a reference item. It still says what is true about that span.
- **Origin matters for what an item can prove.** An item that exists because the system flagged something can show a false positive, not a miss. Misses come from spot checks and overrides upwards. Every item carries `origin` so that metrics can separate the two (see [metrics.md](metrics.md), "What clicks can and cannot see").

## Coverage targets (formerly strata)

The old strata and hard-negative counts are kept as **targets for the reference set**. Clicks do not arrive in these proportions, so the targets steer two things: the teacher sampler's coverage stream (15%) and the spot-check stream for hard-negative candidates (4 per week). Both are in [continuous-learning.md](continuous-learning.md).

### Band classes

| Class | Reviewed tier | Long-run target (all splits) | Minimum in the **test** split for `reviewed` gate mode |
|---|---|---|---|
| Serious | T3, T4 | 150 | 30 |
| Past ties, disavowed | T1 | 40 | — |
| Associations | T2 | 60 | — |
| Plain negatives | T0, from the random T0 spot-check stream | 100 | — |
| Hard negatives | T0 or T2, in an `hn_*` category | 150 | — |
| Non-serious, total | T0, T1, T2 | 350 | 100 |

The `reviewed` minimum (≥ 30 T3/T4 and ≥ 100 others in the test split) is defined in [continuous-learning.md](continuous-learning.md). Below it, every metric is **provisional**.

### Hard-negative categories

| Code | Category | Target | Seeded by (weak signals) | What the pipeline must not do |
|---|---|---|---|---|
| `hn_pagan` | Pagan, folk, Viking, heathen themes | 25 | MA lyrical theme "Paganism" with no positive prior | Treat runes, "Wotan", ancestral themes as evidence |
| `hn_war` | War, military history, WWII as subject matter | 25 | MA themes "War", "History" with no positive prior | Treat depiction as endorsement |
| `hn_satanic` | Satanic, occult, misanthropic | 20 | MA theme "Satanism" with no positive prior | Treat transgressive imagery as fascism |
| `hn_edgy` | Provocative black metal with shock statements but no documented ties | 20 | Lexicon hits flagged "ambiguous" on a band with no positive prior | Escalate provocation to T3/T4 |
| `hn_namesake` | Same or near-same name as a T3/T4 band | 25 | Same `name_norm` as a T3/T4 entity (03) | Attach the other band's evidence (risk R-03) |
| `hn_exmember` | A former member has documented ties; the band itself does not, and the person left | 15 | A closed `member_of` edge from a person with a reviewed T3/T4 tie, on a band with no positive prior | Rate above T2 on association |
| `hn_antifa` | Anti-fascist bands, or bands that mention Nazis critically | 20 | Lexicon hits in chunks where S3 polarity is `refutes` or the claim type is `none`, on a band with no positive prior (*proposed*; not yet a row in the weak-signal table of continuous-learning.md) | Read criticism as endorsement |

A band enters a category from its weak signal (`hard_negative_candidate`), and becomes a hard-negative **reference item** only when the owner's click gives it a non-serious tier. If the owner rates a candidate T3/T4, it is a positive, and the weak signal was wrong; that is counted in the weak-signal report.

### Other coverage targets

Kept from the gold set and reported as shortfalls, never enforced by blocking:

- At least 12 countries; at least 40% of serious and T1/T2 bands with their main evidence in a language other than English (de, pl, ru, uk, fi, el, fr, pt, es, it, sv, cs, at least one each).
- At least 30 bands whose names are in a non-Latin script or are commonly transliterated.
- At least 20 bands with fewer than 3 text documents in the corpus (thin-evidence cases).
- Claim-level items: at least 30 per `claim_type` that occurs in T3/T4 decisions, and at least 50 per language with ≥ 5% of chunks.

The validator prints each target, the current count, and the stream (teacher coverage or spot check) that is filling it.

## Files

The reference set lives in the database: labels in `review_action` (and `spot_check` for spot-check answers), split assignment in `ref_group` and `ref_group_member` (01 schema). `bb-cli eval export-reference` writes an immutable snapshot of both, which the harness, the trainer and the gate read, so that every run is reproducible:

```
eval/reference/
  GUIDE.md               the review guide (the section below, versioned)
  CHANGELOG.md           manual corrections: re-keyed IDs, export bugs, settled inconsistencies
  TEST_RUNS.md           every run on the test split
  r2027-03-07/           one snapshot per export (immutable)
    bands.jsonl          band-level items
    claims.jsonl         claim-level items
    er_pairs.jsonl       entity-resolution pairs
    splits.json          copy of ref_group / ref_group_member at export time, cross-split links, the CI subset
    manifest.json        counts per class, category, language, split; gate mode; source DB migration version; sha256 of each file
```

The weekly retrain exports a snapshot before training, so every candidate model, every gate report and every scorer names the snapshot it used (`reference = r2027-03-07`).

### `bands.jsonl`

Keyed by **external IDs**, never by our UUIDs, so that the file survives a re-import of the database. At least one of `mb`, `ma`, `discogs`, `wikidata` is required; `mb` is preferred.

```json
{"ref_id":"b-mb-00000000-0000-4000-8000-000000000001","ids":{"mb":"00000000-0000-4000-8000-000000000001","ma":"1234567","wikidata":"Q00000001"},"name":"Example Band","country":"PL","begin_year":1994,"tier":3,"system_tier":3,"origin":"review","hard_negative":null,"basis":["member_org_membership","label_affiliation"],"as_of":"2027-02-14","review_action_id":"0195…","superseded_by":null,"group":"grp017","split":"train","note":"Two members documented in organisation X 2001–2006."}
{"ref_id":"b-mb-00000000-0000-4000-8000-000000000312","ids":{"mb":"00000000-0000-4000-8000-000000000312"},"name":"Example Band","country":"SE","begin_year":2003,"tier":0,"system_tier":0,"origin":"spot_hard_negative","hard_negative":"hn_namesake","basis":[],"as_of":"2027-02-20","review_action_id":"0195…","superseded_by":null,"group":"grp017","split":"train","note":""}
```

| Field | Rule |
|---|---|
| `ref_id` | Stable, derived from the preferred external ID; never reused |
| `ids`, `name`, `country`, `begin_year` | As in `entity_external_id`; a mismatch with the resolved entity at import is an error |
| `tier` | The reviewed tier, 0–4 |
| `system_tier` | The draft tier the owner saw when clicking. Needed to tell confirmations from corrections |
| `origin` | `review` (results map or queue), `override`, `spot_random_t0`, `spot_random_t2`, `spot_hard_negative`, `spot_disagreement`, `consistency_recheck` (blind re-show, below), `dispute`. Spot-check origins follow the `spot_check.stream` value |
| `hard_negative` | Category code when the band came in through a hard-negative candidate and was rated non-serious; else null |
| `basis` | `claim_type`s of the approved claims the tier rests on (from the assessment at click time) |
| `as_of` | Click date. Reference labels are judgements at a point in time |
| `review_action_id`, `superseded_by` | Link to the source row; the newer item when superseded |
| `group`, `split` | From `ref_group_member` / `ref_group` |

The fields `tier_alt` and `confidence` of the gold set are gone: the console does not ask for them, and asking would add review load. A band whose reviewed tier changed between two clicks with no new evidence is listed in the report as **inconsistent** and excluded from the hard gates until the owner settles it.

### `claims.jsonl`

One row per claim click (approve, correct, reject with a model-relevant reason, spot-check span):

```json
{"ref_claim_id":"rc-0195…","ref_id":"b-mb-…0001","content_hash":"9f2c…","chunk_key":"9f2c…:14","quote_start":312,"quote_end":401,"quote":"…exact text of the stored chunk…","claim_type":"member_org_membership","polarity":"supports","subject":"yes","verdict":"supported","shown":{"claim_type":"member_org_membership","polarity":"supports","verdict":"supported"},"origin":"review","reason_code":null,"model_versions":{"s1":"s1@…","s2":"s2@…","s3":"s3@…","s4":"s4@…","s5":"s5@…"},"lang":"pl","as_of":"2027-02-14","superseded_by":null}
{"ref_claim_id":"rc-0196…","ref_id":"b-mb-…0312","content_hash":"9f2c…","chunk_key":"9f2c…:14","quote_start":312,"quote_end":401,"quote":"…same sentence…","claim_type":"member_org_membership","polarity":"supports","subject":"no","verdict":"wrong_subject","shown":{"verdict":"supported"},"origin":"review","reason_code":"wrong_subject","model_versions":{"…":"…"},"lang":"pl","as_of":"2027-02-20","superseded_by":null}
```

- `content_hash` and the byte offsets tie the item to one document version and one span; the frozen corpus pins that version.
- `subject = "no"` rows are **traps**. When the item belongs to a band in an `hn_namesake` group it is a **namesake trap**.
- `shown` holds what the system proposed, so a confirmation and a correction can be told apart and per-stage errors can be counted.
- `model_versions` records which models produced the shown claim, so the report can say whether a newer model would still have made the error.

### `er_pairs.jsonl`

From merge-queue decisions in 03 and from splits of earlier automatic merges.

```json
{"pair_id":"p-0195…","a":{"source":"mb","id":"…"},"b":{"source":"discogs","id":"…"},"label":"same","category":"transliteration","origin":"merge_queue","as_of":"2027-01-30"}
```

`category` is derived at export (`namesake` when both have the same `name_norm`, `transliteration` when the scripts differ, `rename`, `side_project` when members overlap, else `other`). `origin = split_of_auto_merge` marks a false automatic merge.

### `splits.json`

```json
{"snapshot":"r2027-03-07","seed":20261124,"groups":{"grp017":{"members":["b-mb-…0001","b-mb-…0044","b-mb-…0312"],"split":"train","assigned":"2027-01-12"}},"ci":["b-mb-…0103","…"],"ci_version":3,"cross_split_links":[{"a":"b-mb-…0777","b":"b-mb-…0401","via":"member"}],"counts":{"test":{"serious":31,"non_serious":118}}}
```

## Review guide (formerly the labelling guide; full text in `GUIDE.md`)

The principles are unchanged. They now say **how the owner reviews**, and the teacher prompts in `../04-analysis-engine/claim-extraction.md` (Part B) and `verification.md` (Part B) must be written to agree with them. A change to a principle in `GUIDE.md` requires a check of the teacher prompts, and the other way round.

1. **Start from the record, not from reputation.** A band "everyone knows" is rated by what can be cited.
2. **Apply the tier definitions of the source plan literally.**
   - T4 needs explicit self-identification, lyrics, imagery or statements by the band, in ≥ 2 independent sources.
   - T3 needs a documented fact about a member or the band's repeated activity (organisation membership, conviction, repeated NSBM label or festival).
   - T2 is association only, or ambiguous imagery.
   - T1 needs documented past ties **and** a dated disavowal. Judge credibility by explicitness, whether behaviour changed afterwards (labels, bills, members), and whether credible observers accept it. If doubtful, T3, with the doubt in the review note.
   - T0 means nothing usable was found.
3. **Association never makes T3.** A band with a fascist ex-member who left is T2 at most, T0 if the tie is a single short overlap.
4. **Depiction is not endorsement.** War themes, historical subject matter and critical mention are T0 unless there is separate evidence.
5. **Accusation alone is not evidence.** An unsourced accusation, with or without a denial, is T0 or T2 depending on whether there are documented associations.
6. **Namesakes**: check country, years and members before approving a claim. A claim about a different band with the same name is rejected as `wrong_subject`, never as `not_supported`, because the two reasons train different stages.
7. **When two tiers are defensible**, choose the lower-severity one and say why in the note.
8. **Time**: rate the state on the click date. A later disavowal does not change the old click; it produces a new assessment, and a new click if the owner reviews it.
9. **Anchoring.** The gold set's rule "do not look at the system's output first" cannot hold in review-after mode (G-14): the owner reviews the system's result. This is a known bias towards confirming the system. It is countered by the spot-check streams (which ask about T0 and T2 results and about teacher–student disagreements) and is stated in every report. It is not measured.

## Consistency (formerly double labelling and agreement)

With one reviewer (OD-4) there is no inter-rater agreement to measure, and κ gates are dropped.

**Optional intra-rater check (blind re-show).** The console can show the owner an item they reviewed at least 21 days earlier, without the previous answer, as one of the weekly spot checks (`spot_check` stream `consistency_recheck`). Default **off**; when on, at most 2 per week, drawn from serious and hard-negative items. Reported: raw agreement on the tier and binary agreement on "T3/T4 vs the rest", with Wilson intervals. There is **no gate** on it; at ≤ 2 a week the interval stays wide for a long time, and the report says so. When the two answers differ, the later click supersedes as usual, and the item is listed for the owner to settle with a note in `CHANGELOG.md`.

## Splits

**The unit of splitting is a group, not a band.** Bands that share members, splits or flagged labels share evidence documents and graph features; putting them on both sides of a split leaks.

1. Two bands are linked when they share a member, have a split release together, are a same-name pair (`hn_namesake`), or share a label that is itself reviewed T3/T4 with a roster of at most 50. Large generic labels and festivals are ignored, as they would join everything into one group.
2. When a band gets its **first** reference item, it is placed in a group (`ref_group_member`, one group per entity). If it links to an existing group, it joins that group and takes its split. If not, a new `ref_group` row is created and assigned **train 60 / validation 20 / test 20** by a seeded hash of its first `ref_id`, with one correction: when a split's share of serious bands is more than 5 points under its target, the next new group containing a serious band goes to that split.
3. **Groups never move.** A database trigger forbids changing `ref_group.split` (01). If a later edge links two groups that are already in different splits, nothing moves: the eval report counts the cross-split links as a **leakage warning** and prints the test metrics with and without the linked bands, so the effect is visible.
4. The validator also lists evidence documents (`content_hash`) that are `about` bands in two different splits, as part of the same leakage warning.
5. A group larger than 25 bands goes to train whole.

| Split | Used for | Who may look at per-band results |
|---|---|---|
| train | Training targets for S1–S5 (weight ×5) and the scorer; grouped cross-validation | anyone |
| validation | Early stopping, calibration, threshold selection, promotion gate P1, P3, P4, the CI subset | anyone |
| test | Promotion gate P6 and release decisions only | Only aggregate metrics and the list of T3/T4 false positives are opened; each run is appended to `TEST_RUNS.md` |

**CI subset** (formerly CI-50): 50 bands drawn from validation, with every hard-negative category present once validation has one, fixed in `splits.json` under `"ci"` and bumped (`ci_version`) only by a deliberate change. While validation is small, the CI subset is whatever validation holds, topped up to 50 with validation-group bands that have a strong weak signal; those top-up bands are used only for the no-change check of Gate A, never for a quality claim.

**Test-split wear.** The gold set declared a test split spent after five runs against materially different systems. With weekly candidates that rule would spend the test split in a few weeks, so it is replaced: nothing is ever tuned on the test split, P6 only blocks on drops, and per-band results stay closed. The remaining risk is selection by repeated accept/reject. Each quarter the report compares headline test metrics on items reviewed more than 6 months ago against those reviewed since; a gap of more than 0.03 in a headline metric means the older part has been worn by selection, and from then on P6 and releases use only the newer part.

## Maintenance

- Snapshots are immutable. A correction (a wrong external ID, an export bug) is a `CHANGELOG.md` entry and takes effect in the next snapshot.
- An upheld dispute produces review actions, and therefore reference items, automatically (`origin = dispute`).
- Every T3/T4 result the owner lowers is a production false positive and a candidate hard negative.
- Growth: the false-positive claim rests on the number of reviewed non-serious bands, especially in the test split (see [metrics.md](metrics.md)). The spot-check streams are the steady source of those; the review of the results map adds more in bursts.
- The reference set is private (E-07): it names real bands and persons with the owner's judgements.
