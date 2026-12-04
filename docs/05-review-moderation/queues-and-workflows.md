# Queues and workflows

The console's queues. Each is a SQL query; only spot checks have a table of their own (`spot_check`, R-15), because their items are sampled rather than derived.

| Queue | Source | Default order | Target age |
|---|---|---|---|
| Assessments | `assessment.status = 'in_review'`, newest per entity | see ordering below | 14 days |
| Unreviewed results (after mode) | `status = 'published' AND reviewed_by IS NULL` | results-map order (console-ux.md) | none; progress is shown on the dashboard |
| Merge candidates | `merge_candidate.status = 'pending'` | `score DESC`, then entities with a non-T0 assessment first | 30 days |
| Disputes | `dispute.status IN ('open','investigating')` | `sla_due_at ASC` | 14 days (SLA) |
| Tips | `tip.status = 'new'` | tips about entities with published T2+ first, then `created_at ASC` | 30 days |
| Rejected-subject claims | claims rejected with reason `wrong_subject` in the last 30 days | newest first | — (feeds 03's audit of entity resolution) |
| Spot checks | `spot_check.answered_at IS NULL AND NOT expired` | stream order below, then `issued_at` | optional; unanswered items expire 14 days after issue |
| Model updates | `model_version.status = 'awaiting_approval'` | `created_at ASC` | 14 days (the worker keeps running the active model meanwhile) |
| Dormant ties | published assessments with review reason `dormant_ties` and no review since the reason first appeared | `search_demand DESC`, then latest support oldest first | none |

## Assessment queue ordering

`review_priority` is computed in the query:

```
review_priority =
    40 × has_open_dispute
  + 25 × min(1, search_demand / 50)
  + 15 × currently_published_at_other_tier      -- public page is out of date
  + 10 × (proposed tier = 4)
  +  5 × (proposed tier = 1)                     -- a disavowal is waiting
  +  5 × min(1, age_days / 14)
```

Ties: older `created_at` first. A reviewer can claim an item (soft lock, 30 minutes, stored in the session-side table `review_claim_lock`; see schema requests in [decisions.md](decisions.md)) so that two people do not work the same band.

## Assessment review

In **review-after mode** (`review.mode = "after"`, the personal default, G-14) drafts do not wait here: they are published unreviewed and reviewed afterwards from the results map (console screen 15). The assessments queue then holds only the drafts that still need a decision first: changes to a result the owner already reviewed or overrode, and results with an open dispute. The diagram and rules below describe `before` mode; in `after` mode they apply to those remaining items and to anything the owner opens from the results map.

```mermaid
stateDiagram-v2
  [*] --> draft: assessment.score
  draft --> published: tier 0 or 2, automatic
  draft --> in_review: tier 1, 3 or 4
  in_review --> superseded: re-score after claim decisions or new evidence
  in_review --> awaiting_second: first approval, effective tier 4, second reviewer exists
  awaiting_second --> published: second approval by a different user
  awaiting_second --> in_review: second reviewer sends back with note
  in_review --> published: approval (tier 1 or 3, or tier 4 with a single reviewer)
  in_review --> withdrawn: reviewer rejects the draft
  published --> superseded: newer assessment published
  published --> withdrawn: unpublish
  withdrawn --> [*]
  superseded --> [*]
```

`awaiting_second` is not a database status. It is `status = 'in_review' AND reviewed_by IS NOT NULL AND second_reviewed_by IS NULL`.

Rules:

- **Approve** requires every claim with role `decisive` in `assessment_claim` to be `approved`. Pending supporting claims are allowed; rejected claims are already out of the score.
- **Publish** = approve + status change in one action for T1/T3. For T4 with a second reviewer it is two actions by two users.
- Publishing sets the previous published row to `superseded` and the new row to `published` in one transaction (the partial unique index allows only one).
- **Reject draft** (`withdrawn`) is for a draft that is wrong as a whole, typically a wrong-entity problem. The reviewer must reject the offending claims or file a split request, or the next re-score reproduces the draft. The console says so.
- **Override**: the reviewer sets `override_tier` and `override_reason` (≥ 20 characters). The effective tier is `COALESCE(override_tier, tier)` and all publish rules apply to the effective tier. An override **upward** to 3 or 4 is refused unless the hard rules for that tier are met in `rule_trace` (a reviewer cannot publish T4 without two independent sources). An override downward is always allowed.
- **Unpublish** (`withdrawn`) takes effect at once and needs a reason. The public page falls back to "analysis pending". Any reviewer may unpublish; only an admin may republish the same row.
- While a band has a published assessment and a newer one in review, the public keeps seeing the published one. The existence of a draft is never visible publicly.

## Claim review

```mermaid
stateDiagram-v2
  [*] --> pending: stored by analysis (quote verified, S5 verdict and verify_scores recorded)
  pending --> approved: reviewer confirms
  pending --> rejected: reviewer rejects with reason code
  approved --> rejected: reviewer changes decision (note required)
  rejected --> approved: reviewer changes decision (note required)
```

Reject reason codes: `wrong_subject`, `quote_out_of_context`, `not_supported`, `source_unreliable`, `satire_or_fiction`, `duplicate`, `stale` (the claim is correctly extracted but the owner judges it no longer relevant to the band; note required, R-18), `other` (note required). The code is stored in `review_action.after.reason_code`; `claim.review_note` holds free text.

A reviewer may also **edit the classification** of a claim (type or polarity). That does not mutate the row: it rejects the claim as `not_supported` and creates a new claim with the same quote and offsets, `verdict = NULL`, `review_status = 'approved'`, marked as human-authored with `model_versions = {"author": "human"}` (01 schema). The quote itself can never be edited. For labels, the pair counts as one S3 correction, not as a rejection (table below).

Reviewers see, for each model claim, the S5 **`verify_scores`** (entailment, neutral and contradiction probabilities, the S4 subject distribution, and the templated hypothesis that was tested) instead of an LLM rationale. The hypothesis is the sentence the verifier checked, so a reviewer can see at once whether the claim type was the problem.

A reviewer can also **correct the type or polarity while approving or rejecting**, in the same click: approving with a correction is a reclassification (above); rejecting with a correction keeps the claim rejected but records what the type should have been (for example "not a `statement`, this is a `denial`" when the reviewer does not want the claim used). Both give S3 a corrected label.

**Translation wrong.** Any claim with a machine translation (S6) has a "translation wrong" flag. Setting it hides the translation everywhere (the public page then shows the original only, as when S6's own check fails) and records a `claim.translation_flag` action, which is a faithfulness label for S6's threshold `θ_tr`. It does not change the claim's review status.

Reviewers can add a **manual claim** from the snapshot viewer by selecting text in the chunk view. It goes through the same verbatim-offset check as model claims.

## Review actions as labels

Every action below writes `review_action` as before (R-14). Section 07 exports it into the reference set with high weight (×5 by default) and uses it as the only evaluation label. A later decision on the same item supersedes the earlier label; both stay in `review_action`.

| Action | Label produced | For |
|---|---|---|
| Approve claim | span positive, claim type and polarity confirmed, subject `yes`, verdict `supported` | S2, S3, S4, S5 |
| Reject `wrong_subject` | subject `no` | S4 (and 03's entity-resolution audit) |
| Reject `not_supported`, `quote_out_of_context`, `satire_or_fiction` | verdict not entailed for this hypothesis | S5 (and S3 when the owner adds a type) |
| Reject `source_unreliable`, `duplicate`, `stale`, `other` | **none** for the chain: these judge the source, repetition or time, not the extraction. Kept for audit and scoring | — |
| Reclassify, or approve/reject with a corrected type or polarity | corrected `claim_type` / `polarity` on the same span; the paired rejection is not a negative | S3 |
| Translation wrong | translation unfaithful | S6 (faithfulness threshold) |
| Manual claim | span positive that the chain missed (a false negative), plus type, subject `yes`, `supported` | S2–S5 |
| Approve / publish, mark reviewed, override (with reason) | band-level tier | scorer, end-to-end metrics |
| Merge decision `merged` / `distinct` | entity pair label (`deferred` produces none) | 03 entity resolution |
| Spot-check answer | band-level verdict, or the chosen label on a teacher-vs-student item | scorer, the stage concerned |
| Model update approve / reject | none (a decision about a model, not about data) | — |

## Spot checks

Review clicks on flagged results only measure precision. Spot checks measure what the system misses (`../07-evaluation-gold-set/continuous-learning.md`). Every week `maint.spot_check_plan` samples items into `spot_check` (01 schema); defaults (`[review.spot_checks]`):

| Stream | Per week | Answers (one click each) |
|---|---|---|
| `random_t0`: random T0 bands with ≥ 1 document | 5 | Agree T0 · Should be higher. Optionally approve a dropped claim from the listed S1-positive spans that did not become usable claims |
| `random_t2`: random T2 bands | 3 | Agree · Too high · Too low |
| `hard_negative`: hard-negative candidates (weak signals) | 4 | Agree · Disagree with the tier |
| `teacher_disagreement`: teacher-vs-student disagreements on single claims | 8 | Teacher's label · Student's label · Neither |

About 20 clicks a week. (01 also defines a `consistency_recheck` stream, answered agree/disagree like a hard negative; its sampling is 07's.) Spot checks are **optional**: unanswered items expire 14 days after issue (`expired = true`) and are not carried over, so they never pile up in the backlog. "Should be higher" or "Too low" opens the review workspace for that band; the answer itself does not change a tier.

## Model update approval

The promotion gate (07) auto-promotes a candidate model only in `reviewed` gate mode and only when no tier would move in or out of {1, 3, 4}. Otherwise it creates a **model update** item:

| Shown | Content |
|---|---|
| Header | stage (`s1`…`s6` or scorer), candidate and active version, gate mode (`provisional` / `reviewed`) |
| Metric diff | P1–P6 from the gate report, candidate vs active; provisional metrics labelled "provisional (agreement with the teacher, not accuracy)" |
| Tier changes | the list of bands whose effective tier would change in the dry-run re-score, with old → new tier, grouped T1/T3/T4 first; each row opens the band |
| Disagreements with reviewed decisions | count, with examples (P3) |

One click **Approve** or **Reject** (note optional on approve, required on reject). Approve sets `status = active` through the same path as auto-promotion (re-extract, re-score, history entries with `change_cause = method_change`). Reject sets `status = rejected` and keeps the report. Rollback later is the CLI (`bb-cli model activate <version>`, 08 runbook), not a console button (R-12).

## Dormant ties and trajectory

`rule_trace.temporal` (`../04-analysis-engine/temporal-tracking.md`) gives each result an evidence timeline and a `trajectory` (`contradicted_disavowal`, `disavowed`, `dormant`, `new`, `active`, `none`). A dormant result raises the review reason `dormant_ties`. **The system never lowers a tier for it** (OD-10). The owner's options are the ordinary ones, all audited and shown in the band's tier history as `review_decision`:

- leave it (the public page shows the dormancy note, and the tier stands), and mark it reviewed;
- reject claims they judge stale with reason `stale` (a note is required), which re-scores;
- override the tier downward with a written reason (R-04).

## Entity merge candidates

```mermaid
stateDiagram-v2
  [*] --> pending: 03 scores a pair between the thresholds
  pending --> merged: reviewer confirms same entity
  pending --> distinct: reviewer confirms different entities
  pending --> deferred: not enough information
  deferred --> pending: new evidence changes the feature vector
  merged --> pending: undo within the merge log
```

- `merged` calls `bb_pipeline::er::merge(survivor, merged, actor)`, which re-points rows and writes `entity_merge_log`. The reviewer picks the survivor; default is the entity with a MusicBrainz ID, then the older one.
- `distinct` is remembered: 03 never proposes the pair again.
- A merge that involves an entity with a published T1+ assessment enqueues `analysis.run` for the survivor at priority 90 and **unpublishes** the merged entity's assessment (its page redirects to the survivor).
- **Split** (the reverse problem: one entity is really two bands) is started from the entity screen. v1 implements it as "undo merge" when a merge log exists, and otherwise as a manual procedure: create the second entity, move aliases, external IDs and documents with checkboxes, then re-analyse both.

## Disputes

```mermaid
stateDiagram-v2
  [*] --> open: public POST, sla_due_at = created_at + 14 days
  open --> investigating: reviewer accepts it as substantive
  open --> rejected: spam, abuse, or no specific objection
  investigating --> upheld: rating withdrawn or lowered
  investigating --> partially_upheld: some claims rejected or wording changed
  investigating --> rejected: evidence stands
  upheld --> closed: reply sent
  partially_upheld --> closed: reply sent
  rejected --> closed: reply sent, or no contact given
```

- Moving to `investigating` puts an "under review following a dispute" notice on the public page. Opening a dispute alone does not, so the notice cannot be triggered by brigading.
- Every resolution needs `resolution` text. `upheld` and `partially_upheld` must be linked to at least one concrete action taken in the same session (claim rejected, override, unpublish, merge undone); the console enforces this by offering the resolution only after such an action exists in `review_action` for that entity since the dispute was opened.
- Replies are sent by hand from the project mailbox in v1. The reviewer uses "reveal contact" (audited), sends the reply, and ticks "reply sent". No outbound mail from the system.
- SLA: amber at 10 days, red at 14. Alert `bb_dispute_overdue` when any dispute passes `sla_due_at` unresolved.
- A disavowal supplied in a dispute is not evidence by itself. The reviewer submits the URL as a tip-style ingest; if it yields a `disavowal` claim, T1 becomes possible through the normal path.
- Contact data is deleted (`contact_enc = NULL`) 90 days after `closed`.

## Tips

```mermaid
stateDiagram-v2
  [*] --> new: public POST
  new --> triaged: reviewer links it to an entity and accepts the URL
  new --> discarded: spam, out of scope, excluded domain
  triaged --> ingested: crawl.fetch for the URL completed
  triaged --> discarded: fetch refused by robots or failed permanently
```

- A tip is a lead. The tip text is never shown publicly and never becomes a claim. Only the fetched page can produce claims, through the normal pipeline.
- "Accept" enqueues `crawl.fetch` with the manual-URL connector at priority 70 and adds a `doc_entity` hint. Robots rules apply as for any fetch. Domains that are excluded by policy (X, Instagram, Facebook, RateYourMusic) are refused with a message to the reviewer.
- A new domain from a tip starts with `reputation = 'unknown'`, weight 0.3, until an admin classifies it.

## Bulk actions

Allowed: discard tips, mark merge pairs `distinct`, reject claims from one document with one reason. Not allowed in bulk: approve claims, publish, override.
