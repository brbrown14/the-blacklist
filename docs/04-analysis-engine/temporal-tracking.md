# Temporal tracking

A rating describes the documented record **as of now**, and the record keeps changing. Bands drift towards the far right, break with it, or simply go quiet. This doc specifies how results follow those changes (G-18) instead of fixing one run in stone.

What already existed and is kept: assessments are never overwritten (each change is a new row; [assessment-lifecycle.md](assessment-lifecycle.md)); scheduled refresh; watermark-triggered re-runs; HR-90 (dated disavowal → T1) and `disavowal_contradicted` ([scoring.md](scoring.md)).

## 1. Event-driven, incremental analysis

| Trigger | Action | Priority |
|---|---|---|
| A new chunk has a mention of E (03) **and** S1 `p_relevant ≥ θ₁` | `analysis.run` for E, `trigger = "new_evidence"` | 45 |
| A new chunk mentions E but S1 is below `θ₁` | Nothing now. Picked up by the next scheduled run, which costs only S1 for that chunk | — |
| A T3/T4 neighbour of E is published or withdrawn | Re-score (CPU), as before | 40 / 20 |
| Scheduled refresh (`maint.refresh_plan`) | `analysis.run` as a backstop, catching chunks whose mention tagging arrived late | 30 |

S1 is scored per (chunk, mentioned entity), because its input includes that entity's target card. It is stored in `chunk_relevance` and runs as part of `doc.chunk` → `chunk.embed` (a cheap batched call, CPU or GPU), so "new relevant evidence about E" is known minutes after a page is fetched.

**Incremental runs.** A run processes only chunks newer than the last run's watermark, plus any chunk whose stage-model version has changed since (G-17). Claims from earlier runs stay. Scoring always uses **all** usable claims, old and new.

**Refresh intervals** for analysis are no longer capped by GPU capacity (`maint.refresh_plan` quota is removed): T1/T3/T4 weekly, T2 monthly, T0 monthly. How fresh the underlying *data* is depends on the crawl intervals in `../02-ingestion-connectors/crawl-scheduler.md`. Those are limited by politeness and are unchanged, except that connectors which carry statements (news, Bluesky) get a shorter interval for entities with a published T1–T4 result, so that a disavowal or a relapse is seen soon.

## 2. Effective date of a claim

Every claim gets an `effective_date` (and `effective_precision`, `effective_source`), computed at insert time:

| Order | Source | `effective_source` |
|---|---|---|
| 1 | `event_date` from the S2 `DATE` span | `event` |
| 2 | `source_doc.published_at` | `published` |
| 3 | `source_doc.first_seen_at` (when we first fetched it) | `first_seen` |

The public page shows which kind of date it is ("in 2009" vs "reported in 2015" vs "found 2027").

## 3. The temporal block

`assessment.score` computes `rule_trace.temporal` for every assessment:

```json
{
  "latest_support":  {"date": "2011", "precision": "year", "claim_id": "…"},
  "earliest_support": {"date": "2003", "precision": "year", "claim_id": "…"},
  "latest_refute":   null,
  "by_year": [{"year": 2003, "supports": 2, "refutes": 0}, {"year": 2011, "supports": 1, "refutes": 0}],
  "recent_activity": {"docs_last_24m": 7, "releases_last_24m": 1},
  "implicated_members": [{"person_id": "…", "left_year": 2012, "claim_ids": ["…"]}],
  "dormant": true,
  "trajectory": "dormant"
}
```

| Field | Definition |
|---|---|
| `latest_support` / `earliest_support` | Latest / earliest `effective_date` among usable claims with `polarity = supports` and a direct claim type (not association) |
| `latest_refute` | Latest usable `disavowal`, `denial` or refuting `statement` |
| `recent_activity` | Documents about E with `published_at` in the last 24 months, and releases (from MusicBrainz/Discogs edges) in that period. Shows that "no new evidence" is not just "no data" |
| `implicated_members` | Persons named or implied by decisive member-level claims (`member_org_membership`, `conviction`, `statement`), with the end date of their `member_of` edge to E if one exists |
| `trajectory` | One label, first match wins: `contradicted_disavowal` (support dated after a disavowal) · `disavowed` (HR-90 fired) · `dormant` (below) · `new` (earliest support within the last 24 months) · `active` (any other tier ≥ 2 with direct evidence) · `none` |

## 4. Dormant ties

`dormant = true` when **all** of these hold:

1. The tier is ≥ 2 with at least one direct (non-association) usable claim.
2. `latest_support` is at least `dormancy_years` old (config `rules.temporal.dormancy_years`, default **8**), compared at year precision.
3. There is **no** usable supporting claim whose `effective_source = first_seen` with a `first_seen_at` inside the dormancy window: evidence we only know we found recently could be recent.
4. `recent_activity.docs_last_24m ≥ 3` **or** `releases_last_24m ≥ 1`: the band is still documented, so the silence is informative.

Separately, `members_departed = true` when every person in `implicated_members` has a `member_of` end date. This is reported even when the other conditions fail.

### What dormancy does

| Effect | Yes / no |
|---|---|
| Shown on the band page (summary sentence 6, timeline marker) | **Yes** |
| Shown in the console and on the results map, review reason `dormant_ties` | **Yes** |
| Changes `tier`, `model_tier`, floor or ceiling | **No, never** (OD-10) |
| Changes `confidence` | No |
| Counts as a disavowal | No. Only HR-90 moves a band to T1 |

The owner can act on a dormant band only through the normal review actions: reject claims they judge stale or wrong, or override the tier with a written reason. Both are audited, and both appear in the tier history as `review_decision`.

### Guard in the scorer

The scorer's recency features (`years_since_latest_support`, `years_since_earliest_support`, `years_active_after_last_tie`) are **removed from the `serious` and `explicit` heads**, the same way association features are already removed from them. They stay available to the `concern` head only with a **non-decreasing** monotonic constraint (more years since the evidence can never make `concern` lower), and they remain in `features` for display. A property test asserts that changing only the dates of claims never lowers `model_tier`.

## 5. Tier history

Every published assessment row is kept (`superseded` rows included). The public API exposes a band's history (`GET /bands/{id}/history`, 06) as a list of entries:

| Field | Content |
|---|---|
| `from`, `to` | published_at of this row, and of its successor (or null) |
| `tier` | effective tier |
| `change_cause` | why this row differs from the previous published row |
| `note` | for `method_change`: the model or rules version change, in plain words |

`change_cause` is computed at publish time from the difference between the two rows, first match wins:

| Cause | Condition |
|---|---|
| `review_decision` | the new row has `reviewed_by` or `override_tier` and the previous did not, or a claim review triggered the re-score |
| `disavowal` | HR-90 fired in the new row and not in the old |
| `disavowal_contradicted` | the new row has reason `disavowal_contradicted` and the old did not |
| `new_evidence` | the decisive or supporting claim set gained a claim whose `created_at` is after the previous row |
| `evidence_removed` | a cited claim was rejected, a source was disabled or down-weighted, or an entity was split |
| `association_change` | only the association list changed |
| `method_change` | claims unchanged except for model-version restamps, and a `ruleset_version`, `scorer_version` or stage model version changed (G-17) |
| `dormancy_noted` | only `temporal.dormant` changed (no tier change; a history entry, so the note is dated) |

`method_change` is deliberately separate: a rating that moves because we changed our models is not a statement that the band changed.

## 6. Fingerprint

The fingerprint ([assessment-lifecycle.md](assessment-lifecycle.md)) is: tier, sorted cited `(claim_id, role)`, association list, `ruleset_version`, `scorer_version`, `wording_version`, summary template version, **`temporal.dormant` and `temporal.trajectory`**. The last two are new, so becoming dormant or contradicting a disavowal creates a new published row (and a history entry) even when the tier stays the same. `by_year` and `recent_activity` counts are excluded, so routine new coverage does not create history noise.

## 7. Tests

- Property: shifting all claim dates into the past never lowers `tier` or `model_tier`.
- Property: adding a supporting claim dated after a disavowal always yields `disavowal_contradicted`.
- Fixtures: a band that went quiet (dormant, tier unchanged, note present); a band whose implicated member left (members_departed); a band that disavowed and relapsed; a T0 band that gains new evidence (event trigger → run within one queue cycle).
- History: a promotion of a new S3 model that changes a tier produces `method_change`, not `new_evidence`.
