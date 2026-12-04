# Assessment lifecycle

An `assessment` row is immutable in its judgement fields (tier, features, rule trace, cited claims) once written. Change happens by writing a **new** row and moving statuses. Only `status`, the review/override fields, `summary` (until published), `coverage` and the timestamps are ever updated.

## States

```mermaid
stateDiagram-v2
  [*] --> draft: assessment.score
  draft --> published: auto-publish (T0/T2 without review reason, any tier in review-after mode)
  draft --> in_review: tier 1, 3, 4 or any review reason
  draft --> superseded: newer draft for the same entity
  in_review --> published: reviewer publishes (05)
  in_review --> withdrawn: reviewer rejects
  in_review --> superseded: newer draft replaces it in the queue
  published --> superseded: successor published
  published --> withdrawn: unpublish switch
  published --> withdrawn: dispute upheld, nothing to replace it yet
  superseded --> [*]
  withdrawn --> [*]
```

| Status | Public? | Who moves it | Notes |
|---|---|---|---|
| `draft` | no | 04 | Exists between scoring and publish-or-queue (seconds; the summary is built inside `assessment.score`, A-17) |
| `in_review` | no | 04 in, 05 out | At most one per entity; a newer draft supersedes it and takes its queue position (keeps the original queue-entry time) |
| `published` | yes | 04 (auto) or 05 | At most one per entity (partial unique index) |
| `disputed` | — | — | **Not used.** A dispute under investigation does not change the assessment's status; the public notice is `public_assessment.under_dispute`, derived from `dispute.status = 'investigating'` (ADRs A-15, R-09). The enum value is kept reserved |
| `superseded` | no | 04/05 | Kept for history and audit |
| `withdrawn` | no | 05 | Entity shows "under review" (if a successor is in review) or nothing |

While a successor is `in_review`, the current `published` row **stays public**. A delay in review never produces a wrong new label; it can leave an old one up, which is why the queue is ordered by demand and severity (05) and why the unpublish switch exists.

## `assessment.publish_or_queue`

Input: a draft with its template summary (built by `assessment.score`; `assessment.summarise` is retired). Let `new` = effective tier of the draft, `old` = effective tier of the currently public assessment of E (none → `∅`).

| # | Condition (first match wins) | Action |
|---|---|---|
| 1 | Draft is no longer the newest for E | → `superseded` |
| 2 | Fingerprint equals the public assessment's fingerprint | Draft deleted; public row's `coverage` refreshed. No status change, no audit noise |
| 3 | `rule_trace.review_reasons` contains anything other than `tier_requires_review` | → `in_review` |
| 4 | `new ∈ {1, 3, 4}` and **carry-forward** applies (below) | Publish, superseding the old row; `reviewed_by` copied; `review_action` `carried_forward` written |
| 5 | `new ∈ {1, 3, 4}` | → `in_review` |
| 6 | `old ∈ {1, 3, 4}` and `new ∈ {0, 2}` | → `in_review` (a downgrade from a human-reviewed tier is also a human decision) |
| 7 | Public assessment has a dispute in `investigating` (`under_dispute`) | → `in_review` |
| 8 | `new ∈ {0, 2}` and `old ∈ {∅, 0, 2}` | **Auto-publish** |

### Carry-forward (row 4)

All must hold: `old = new`; the old row was published by a reviewer and has no `override_tier`; every `decisive` claim of the draft has `review_status = 'approved'`; the set of decisive claims is equal to, or a superset of, the old set (new approved evidence added, none lost). Then the reviewed judgement still stands and re-review would be busywork. Anything else (tier change, a decisive claim replaced by an unapproved one, a decisive claim lost) goes to review.

### Review-after mode (`review.mode = "after"`, G-14)

The personal profile's default. The first pass needs no human input: every draft is published as soon as it is scored, and the owner reviews the results afterwards on the results map (`../05-review-moderation/console-ux.md`, screen 15). The table above is applied with these changes:

| # | In `after` mode |
|---|---|
| 1, 2 | Unchanged |
| 3 | Publish, unreviewed. The review reasons stay in `rule_trace` and order the results map |
| 4 | Unchanged (carry-forward keeps the earlier reviewer) |
| 5 | Publish, unreviewed |
| 6 | → `in_review` **only if** the public row was reviewed (`reviewed_by IS NOT NULL`); otherwise publish, unreviewed |
| 7 | Unchanged (disputes are operator-only in personal mode, but a dispute still holds the row) |
| 8 | Unchanged |
| new | Public row has `override_tier`, or was reviewed and the effective tier changes → `in_review`, as in `before` mode. The automatic pass never replaces a human decision |

"Unreviewed" is not a new status: it is `status = 'published' AND reviewed_by IS NULL`. For T0 and T2 that was already the normal state; the results map shows them too, so the owner can check them as well. When the owner reviews a result and leaves the tier as it is, **Mark reviewed** sets `reviewed_by`/`reviewed_at` on the published row (a `review_action` `marked_reviewed` and an audit entry, no new assessment). Claim decisions and overrides work as in `before` mode and re-score as usual.

Association contributions whose neighbour is an unreviewed T3/T4 carry `"from_unreviewed": true` in `rule_trace.association`. When such a neighbour is reviewed, withdrawn or changes tier, the existing "neighbour crossed the T3/T4 boundary" trigger re-scores its neighbours; marking it reviewed with no change also enqueues them at priority 20 so the flag clears.

### Publishing transaction

```sql
BEGIN;
UPDATE assessment SET status = 'superseded', superseded_at = now()
 WHERE entity_id = $e AND status = 'published';
UPDATE assessment SET status = 'published', published_at = now() WHERE id = $new;
INSERT INTO audit_log …;
-- change_cause computed from the difference to the superseded row (tier history)
-- enqueue neighbour re-scores if the 3/4 boundary was crossed
COMMIT;
```

Order matters for the partial unique index. The database trigger `assessment_publish_guard` (ADR F-07) rejects the second update for tier 1/3/4 without `reviewed_by`; in `before` mode this handler never attempts it outside carry-forward; in `after` mode the trigger allows it (G-14).

## Tier changes of an already-published band: when is review needed?

| Old → new | Review? | Why |
|---|---|---|
| ∅ → 0, ∅ → 2, 0 ↔ 2 | no | Auto tiers by the source plan |
| any → 1, 3, 4 | yes | Publish rule |
| 3 → 4, 4 → 3 | yes | Different public statement |
| 1, 3, 4 → 0, 2 | yes | Reversal of a reviewed judgement (usually after claim rejection or source down-weighting) |
| same tier in {1, 3, 4}, decisive evidence only grew, all approved | no | Carry-forward |
| same tier in {1, 3, 4}, otherwise | yes | Basis changed |
| same tier in {0, 2}, different claims/associations | no | Auto |
| anything while the old row has `override_tier` | yes | A human overrode the system; the system does not silently undo or redo that |

## What triggers `analysis.run` (`analysis` queue)

`analysis.run` runs on the `analysis` queue with the chain on whichever provider the current GPU mode allows (GPU FP32 or CPU INT8), so it never waits for the GPU and does not stop overnight. Priorities as in `../00-system-architecture/data-flow.md`, plus the triggers added by G-17 and G-18:

| Trigger | Source | Priority |
|---|---|---|
| `new_evidence`: a new chunk mentions E and S1 `p_relevant ≥ θ₁` | pipeline (`chunk.embed`), [temporal-tracking.md](temporal-tracking.md) §1 | 45 |
| `version_change`: a stage model was promoted; re-extract every entity with ≥ 1 S1-positive chunk | `maint.reextract_plan` (07 `continuous-learning.md`) | 15 |
| `cross_reference` | another entity's run (A-11) | 50 |
| Scheduled refresh (backstop) | `maint.refresh_plan` | 30 |

The handler first decides whether a run is needed:

| Check | Result |
|---|---|
| Trigger is `reviewer`, `version_change`, `new_evidence` or `public_request` with no prior run | Always run |
| Watermark unchanged (newest chunk ID in the universe ≤ `stats.watermark` of the last `done` run) **and** `lexicon_version`, hypothesis-template version and active stage model versions unchanged | Skip: job `Done`, `entity.last_analysed_at` touched, `assessment.score` still enqueued if the scheduled refresh asked for it |
| Otherwise | Run **incrementally**: only chunks newer than the watermark and chunks whose stage-model version changed go through the chain; the rest are served from the per-stage result cache ([claim-extraction.md](claim-extraction.md)). Claims from earlier runs stay |

Chunk IDs are UUIDv7, so "newest chunk ID" is a cheap, monotone watermark. Before committing, the handler re-reads the watermark; if it moved during the run, it enqueues itself again (contracts doc: handlers must not miss updates that arrive while running).

## What triggers `assessment.score` (CPU)

| Trigger | Scope | Priority |
|---|---|---|
| `analysis.run` finished (claims or short-circuit) | E | inherits the run's |
| `claim.review_status` changed (05) | the claim's subject | 85 |
| Reviewer override, dispute resolution | E | 90 |
| Neighbour crossed the T3/T4 boundary | hop-1 neighbours (40), hop-2 (20) | |
| `edge` added or removed touching E, and E has ≥ 1 flagged entity within 2 hops | E | 40 |
| `source_domain` weight, reputation, group or `enabled` changed | every entity with a usable claim citing that domain | 40 |
| Entity merge or split (03) | survivor / both parts | 60 |
| `ruleset_version` or `scorer_version` changed | all entities with ≥ 1 claim or assessment (`bb-cli rescore --all`) | 20 |
| Re-extraction after a model promotion (`version_change` run finished) | E | inherits the run's (15) |
| Scheduled refresh | E | 30 |

Dedup key `assessment.score:<entity_id>`: a burst of triggers for one band collapses into one job.

## Scheduled refresh

`entity.last_analysed_at` + effective public tier decide the next `analysis.run`: **T1/T3/T4 weekly, T2 monthly, T0 monthly**, no assessment yet → by backfill priority. Planned by `maint.refresh_plan` (daily). There is no GPU quota any more (G-15: a run costs seconds, estimate); the scheduled refresh is a backstop behind the `new_evidence` trigger, catching chunks whose mention tagging arrived late ([temporal-tracking.md](temporal-tracking.md) §1). Queue priorities still keep public requests ahead of refresh and backfill.

## Versioning and reproducibility

Every assessment stores `ruleset_version`, `scorer_version`, `summary_version` (`template@<n>`, or `human@<id>` after a reviewer edit; replaces `summary_prompt_version`), plus `features` and `rule_trace` (including `rule_trace.temporal`). Every claim stores `model_versions` (jsonb, one stamp per stage `s1` … `s6`; replaces `llm_model` + `prompt_version`) and `run_chunk.provider` records whether a chunk ran on CUDA or CPU; every run stores all stamps. Stage models are rows in `model_version` (G-17), so any claim can be traced to the exact model files. Given an assessment ID, `bb-cli explain <id>` re-computes the tier from the stored features and the stored ruleset/scorer version and must get the same tier; this is a nightly audit (`maint.assessment_audit`, sample of 500) and part of the eval harness.

Old ruleset files, scorer files and retired chain models are kept in the repository / object store (`exports/scorer/<version>/`, `models/<role>/<version>/`), never overwritten. `bb-cli explain` re-derives the tier from stored claims, so it does not need to re-run the chain.

## Idempotency

| Handler | Why a second execution is harmless |
|---|---|
| `analysis.run` | Writes happen in one final transaction; claims are `ON CONFLICT (dedup_key) DO NOTHING`; `run_chunk` keyed by `(run_id, chunk_id)`; pinning is idempotent; a crashed run leaves only a `failed` run row |
| `assessment.score` | Pure function of stored state; the fingerprint check drops a draft identical to the newest non-terminal assessment of E |
| `assessment.publish_or_queue` | Row 1 of the decision table; status updates are conditional (`WHERE status = 'draft'`) and check the affected row count; `change_cause` is a pure function of the two rows |

## Fingerprint

`sha256(effective inputs)` over: tier, sorted `(claim_id, role)` list, sorted association `(neighbour, relation, rounded contribution)` list, `ruleset_version`, `scorer_version`, wording version, summary template version (replacing the summary prompt version), `temporal.dormant` and `temporal.trajectory`. Stored in `rule_trace.fingerprint`. Confidence, coverage and the temporal counts (`by_year`, `recent_activity`) are excluded on purpose: a refresh that only finds the same evidence again does not create a new public version. Becoming dormant or contradicting a disavowal does, so it gets a dated history entry ([temporal-tracking.md](temporal-tracking.md) §6).

## Tier history

Every published row, `superseded` ones included, forms the band's public tier history (`GET /bands/{id}/history`, 06). `assessment.publish_or_queue` computes each row's `change_cause` at publish time (`review_decision`, `disavowal`, `disavowal_contradicted`, `new_evidence`, `evidence_removed`, `association_change`, `method_change`, `dormancy_noted`). A change caused only by a model or ruleset version is `method_change`, never news about the band (A-21). Rules and fields: [temporal-tracking.md](temporal-tracking.md) §5.

## Entities other than bands

Labels, festivals, organisations and persons run through the same pipeline with kind-specific TARGET facts and the same rules. Differences: persons get no public page (ADR G-12) and their assessments are never auto-published, in either review mode; labels and festivals matter mainly as flagged neighbours, so their T3/T4 review is prioritised by how many in-scope bands hang off them (05 queue ordering input: `n_dependent_bands`, provided in `rule_trace`).

## Withdrawal and the unpublish switch

`bb-cli assessment withdraw <entity>` or the admin action sets the public row to `withdrawn`, writes the audit entry, and enqueues neighbour re-scores if the boundary was crossed. It needs no successor and takes effect on the next API read (public responses are cached for at most 60 s; see 06).
