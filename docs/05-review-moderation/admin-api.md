# Admin API

Base path `/admin/api/v1`, admin hostname only. JSON in and out. Errors are RFC 9457 problem documents. All non-GET requests need the session cookie, `X-BB-CSRF` and, where marked ⟳, `If-Match: "<etag>"` from the last read of the item. Generated into a separate OpenAPI document (`/admin/api/v1/openapi.json`, staff only) and a separate typed client.

Lists use cursor pagination: `?limit=` (default 25, max 100) and `?cursor=`; responses are `{ "items": [...], "next_cursor": "…" | null }`.

## Auth

| Method and path | Permission | Request | Response |
|---|---|---|---|
| GET `/auth/login?return_to=` | none | — | 302 to the provider |
| GET `/auth/callback?code&state` | none | — | 302 to `return_to` |
| GET `/auth/me` | any role | — | `{id, display_name, email, role, csrf_token, login_at, permissions[]}` |
| POST `/auth/logout` | any role | — | 204 |

## Queues and dashboard

| Method and path | Permission | Response |
|---|---|---|
| GET `/dashboard` | view | Counts and oldest age per queue, overdue disputes, dead jobs, re-score backlog, current GPU mode, `revisit_banner: bool` |
| GET `/review-load?weeks=12` | view | Per week: `{week, clicks, minutes_est, spot_checks_answered, spot_checks_offered, backlog, oldest_backlog_days}`; `trigger: {over_limit_weeks, banner}` (G-16; console-ux.md) |
| POST `/review-load/banner/dismiss` | view | 204; dismisses the revisit banner for the current week; audited |
| GET `/queue/assessments?tier=&has_dispute=&locked=` | view | Items `{assessment_id, entity{id,name,disambiguation,country}, proposed_tier, published_tier, review_priority, created_at, awaiting_second, locked_by}` |
| GET `/results?tier=&reviewed=&reason=&kind=&country=&trajectory=&change_cause=&changed_since=&cursor=` | view | Results map rows (console screen 15, R-13): `{entity_id, name, kind, tier, confidence, p, reviewed, overridden, review_reasons[], from_unreviewed, trajectory, last_change_cause, assessment_id, scored_at}`; summary block with reviewed / total per tier. Streams in pages of 10,000 |
| GET `/results/next-unreviewed?after=` | view | The next result in results-map review order |
| POST `/queue/assessments/{entity_id}/lock` | claim item | `{locked_until}`; 409 if held by someone else |
| DELETE `/queue/assessments/{entity_id}/lock` | claim item | 204 |

## Entities and assessments

| Method and path | Permission | Request | Response / notes |
|---|---|---|---|
| GET `/entities/{id}` | view | — | Entity with aliases, external IDs, disambiguation, merge history, all assessments (any status), open disputes and tips |
| GET `/entities/{id}/review` | view | — | The review bundle: newest draft or in-review assessment, `rule_trace` (including `temporal`: evidence timeline, `trajectory`, `dormant`, `members_departed`), `features`, `coverage`, claims grouped by type with source, `verdict`, `verify_scores`, `effective_date`/`effective_precision`/`effective_source` and `model_versions`, association features with the neighbouring entities' tiers |
| GET `/entities/{id}/history` | view | — | Tier history, as the public `GET /bands/{id}/history` (06) plus unpublished and withdrawn rows, reviewer and `assessment_id` per entry: `[{from, to, tier, change_cause, note, assessment_id, reviewed_by?}]` |
| GET `/assessments/{id}` | view | — | One assessment in full, with ETag |
| POST `/assessments/{id}/override` ⟳ | override | `{tier: 0..4, reason}` | 200 assessment. 422 if reason < 20 chars or an upward override fails the hard rules |
| DELETE `/assessments/{id}/override` ⟳ | override | — | 200 assessment |
| POST `/assessments/{id}/approve` ⟳ | publish | `{note?}` | T1/T3: publishes. T4: records first or second approval; publishes on the second. 409 `rescore_pending`, 409 `decisive_claims_pending`, 403 `second_reviewer_required` |
| POST `/assessments/{id}/mark-reviewed` ⟳ | publish | `{note?}` | Published, unreviewed row only (G-14): sets `reviewed_by`/`reviewed_at`, writes `review_action` `marked_reviewed`. 409 `blocking_review_reasons`, 409 `decisive_claims_pending`, 409 `not_unreviewed` |
| POST `/assessments/{id}/send-back` ⟳ | publish | `{note}` | Clears the first approval |
| POST `/assessments/{id}/withdraw` ⟳ | unpublish | `{reason}` | Draft → withdrawn, or published → withdrawn |
| POST `/assessments/{id}/republish` ⟳ | republish | `{reason}` | Admin only |
| POST `/entities/{id}/reanalyse` | re-analysis | `{reason}` | 202 `{job_id}`; enqueues `analysis.run` priority 90 |
| POST `/entities/{id}/rescore` | re-analysis | — | 202 `{job_id}` |
| PATCH `/entities/{id}` ⟳ | decide merge | `{disambiguation?, in_scope?, status?: "active"\|"hidden"}` | `hidden` removes the entity from the public site |

Example `approve` response:

```json
{
  "id": "0193a1…",
  "entity_id": "01939f…",
  "status": "in_review",
  "tier": 4,
  "effective_tier": 4,
  "reviewed_by": {"id": "0193…", "display_name": "R. One"},
  "second_reviewed_by": null,
  "awaiting_second": true,
  "etag": "\"a-7f3c\""
}
```

## Claims

| Method and path | Permission | Request | Response / notes |
|---|---|---|---|
| GET `/claims/{id}` | view | — | Claim with `verdict`, `verify_scores` (probabilities + hypothesis), `model_versions`, effective date, source, and context: `{before, quote, after}` split server-side from `chunk.text` by byte offsets |
| POST `/claims/{id}/review` ⟳ | review claim | `{decision: "approved"\|"rejected", reason_code?, note?, corrected?: {claim_type, polarity}}` | 200 claim; enqueues `assessment.score`. `reason_code` includes `stale` (note required). `corrected` with `approved` behaves as reclassify (201 with the new claim); with `rejected` it records the correct type for S3 only |
| POST `/claims/{id}/translation-flag` ⟳ | review claim | `{wrong: bool, note?}` | 200; hides or restores the translation publicly; writes `claim.translation_flag` (S6 label) |
| POST `/claims/{id}/reclassify` ⟳ | review claim | `{claim_type, polarity, note}` | 201 new claim; old one rejected |
| POST `/claims` | review claim | `{subject_entity_id, chunk_id, quote_start, quote_end, claim_type, polarity, event_date?, event_precision?, attributed_to?, related_entity_id?, note}` | 201. Offsets are byte offsets into the chunk text; 422 if they do not fall on character boundaries |
| POST `/documents/{doc_id}/claims/reject` | review claim | `{reason_code, note}` | Bulk reject of all pending claims from one document |

## Spot checks

| Method and path | Permission | Request | Response / notes |
|---|---|---|---|
| GET `/spot-checks?pending=true` | view | — | Pending items (R-15; `answered_at IS NULL AND NOT expired`): `{id, stream: "random_t0"\|"random_t2"\|"hard_negative"\|"teacher_disagreement"\|"consistency_recheck", entity?, claim?, payload, issued_at, expires_at}`. For `teacher_disagreement`, the two labels are returned as `option_a`/`option_b` in random order |
| POST `/spot-checks/{id}/answer` ⟳ | review claim | `{answer, claim_id?, note?}`; `answer` per stream: `agree`/`higher` (`random_t0`), `agree`/`too_high`/`too_low` (`random_t2`), `agree`/`disagree` (`hard_negative`, `consistency_recheck`), `a`/`b`/`neither` (`teacher_disagreement`). `claim_id` approves a dropped S1-positive span on a T0 card | 200; sets `answered_at`, `answer` and `review_action_id` (the `spot_check.answer` action, a reference-set label). Does not change any tier |

## Models

| Method and path | Permission | Request | Response / notes |
|---|---|---|---|
| GET `/models?status=` | view | — | `model_version` rows per stage: `{version, stage, status, gate_mode, created_at, promoted_at?, approved_by?}`; `status=awaiting_approval` lists pending model updates |
| GET `/models/{version}` | view | — | Gate report: P1–P6 candidate vs active with thresholds, `provisional: bool`, `tier_changes: [{entity_id, name, from, to}]` (T1/T3/T4 first), `reviewed_disagreements: {count, examples[]}` |
| POST `/models/{version}/approve` ⟳ | approve model update (admin) | `{note?}` | Step-up required. Only for `status = awaiting_approval`. 200; sets `active` and `approved_by`, retires the previous version, enqueues `maint.reextract_plan`. 409 `not_awaiting_approval` |
| POST `/models/{version}/reject` ⟳ | approve model update (admin) | `{note}` | Step-up required. 200; `status = rejected` |

Rollback to an earlier version is CLI-only (`bb-cli model activate <version>`, R-12).

## Snapshots and documents

| Method and path | Permission | Response |
|---|---|---|
| GET `/documents/{doc_id}` | view | Metadata, versions (`supersedes` chain), chunks list, domain reputation |
| GET `/documents/{doc_id}/chunks/{chunk_id}?highlight=claim_id` | view | `{heading_path, segments: [{text, claim_id?}]}`; the server cuts the chunk at claim offsets, so the client never converts byte offsets |
| GET `/documents/{doc_id}/snapshot/rendered` | view | Sanitised HTML with a restrictive CSP, for the sandboxed iframe |
| GET `/documents/{doc_id}/snapshot/raw` | view | `text/plain` body, `Content-Disposition: attachment` |
| GET `/documents/{doc_id}/snapshot/verify` | view | `{stored_hash, computed_hash, match}` |

## Merges

| Method and path | Permission | Request | Response |
|---|---|---|---|
| GET `/merge-candidates?status=pending` | view | — | Pairs with both entities side by side and `features` |
| POST `/merge-candidates/{id}/decide` ⟳ | decide merge | `{decision: "merged"\|"distinct"\|"deferred", survivor_id?, note?}` | 200; `merged` returns `{merge_log_id}` |
| POST `/merges/{merge_log_id}/undo` | undo merge | `{reason}` | 200 |

## Disputes and tips

| Method and path | Permission | Request | Response |
|---|---|---|---|
| GET `/disputes?status=&overdue=` | view | — | List without contact data |
| GET `/disputes/{id}` | view | — | Detail without contact data; `has_contact: bool` |
| POST `/disputes/{id}/reveal-contact` | reveal contact | `{reason}` | `{email}`; step-up required; audited |
| POST `/disputes/{id}/transition` ⟳ | resolve dispute | `{to, resolution?, reply_sent?}` | 200; 422 if the transition is not in the state machine or an upheld resolution has no linked action |
| GET `/tips?status=new` | view | — | List |
| POST `/tips/{id}/triage` ⟳ | triage tip | `{decision: "accept"\|"discard", entity_id?, note?}` | 200; `accept` returns `{job_id}` |
| POST `/tips/bulk-discard` | triage tip | `{ids[], note}` | 200 `{discarded}` |

## Configuration data

| Method and path | Permission | Request |
|---|---|---|
| GET `/lexicon?lang=&category=&active=` | view | — |
| POST `/lexicon` | edit lexicon (reviewer: created inactive) | `{term, lang, category, weight, ambiguous, notes}` |
| PATCH `/lexicon/{id}` ⟳ | edit lexicon | any of the above, `active` |
| POST `/lexicon/publish` | edit lexicon (admin) | — ; bumps `lexicon_version`, enqueues the automaton rebuild |
| GET `/source-domains?reputation=&q=` | view | — |
| PATCH `/source-domains/{domain}` ⟳ | edit source reputation | `{reputation?, weight?, independence_group?, enabled?, min_delay_ms?, notes?}`; returns the count of entities whose score is affected and offers a re-score |
| POST `/source-domains/{domain}/rescore` | edit source reputation | 202; enqueues `assessment.score` for affected entities at priority 20 |

## Staff and audit

| Method and path | Permission | Request |
|---|---|---|
| GET `/staff` | manage staff | — |
| POST `/staff` | manage staff | `{oidc_sub, email, display_name, role}` |
| PATCH `/staff/{id}` ⟳ | manage staff | `{role?, active?}`; step-up required; an admin cannot demote or deactivate themself, and the last active admin cannot be removed |
| GET `/audit?actor=&action=&target_type=&target_id=&from=&to=` | view audit | Paged, newest first |
| GET `/audit/verify` | view audit (admin) | `{checked, ok, first_bad_id?}`; runs on a recent window (default 10k rows); the full check is the CLI command |
| GET `/audit/export?from=&to=` | export audit | JSON Lines stream |

## Status codes

| Code | Meaning here |
|---|---|
| 401 | No session, expired session, or `reauth_required` (problem `type` distinguishes them) |
| 403 | Role lacks the permission, or a row-level rule fails |
| 404 | Unknown ID, or admin route requested on the wrong surface |
| 409 | State conflict: lock held, re-score pending, decisive claims pending, model not awaiting approval |
| 412 | `If-Match` does not match |
| 422 | Validation or state-machine violation |
| 428 | `If-Match` missing on a ⟳ route |
