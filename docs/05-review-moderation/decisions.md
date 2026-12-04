# Decisions — review and moderation

Global decisions G-09 (Authelia), G-11 (two routers, two hostnames), G-12 (no person pages) and open decision OD-4 (second approval) are in `../00-system-architecture/decisions.md`.

## R-01 Authorisation lives in `staff_user`, not in OIDC claims

**Context.** Authelia can emit groups. Mapping groups to roles would put authorisation in a YAML file outside the audit trail.
**Decision.** OIDC proves identity and MFA only. Role and active flag come from `staff_user`, loaded on every request. Unknown `sub` is refused.
**Consequences.** Two places to create a user. Role changes are audited and immediate. Swapping the provider does not touch permissions.

## R-02 Server-side sessions in Postgres

**Context.** Staff sessions must be revocable at once (lost laptop, removed reviewer).
**Decision.** `tower-sessions` with a Postgres store; cookie holds an opaque ID. 30 min idle, 8 h absolute.
**Consequences.** One primary-key read per request. No Redis. Deleting rows logs users out.
**Reverse.** Swap the store implementation.

## R-03 Review changes inputs; it does not edit the tier

**Context.** If reviewers could type a tier freely, the "derived from claims by stored rules" principle would be lost and the public rule trace would be fiction.
**Decision.** Reviewers approve or reject claims, and the tier is recomputed. The only direct lever is the override, which is separate, needs a reason, is shown in the rule trace as an override, and cannot go above what the hard rules allow.
**Consequences.** A reviewer who "knows" a band is T4 but lacks two independent sources cannot publish T4. That is intended.

## R-04 Upward overrides are bounded by the hard rules; downward are free

**Context.** The costly error is a false T3/T4.
**Decision.** Asymmetric: lowering always allowed with a reason; raising only when `rule_trace` shows the target tier's minimum conditions are satisfied.
**Consequences.** Occasional under-rating when evidence exists but is not yet ingested; the remedy is to ingest it (tip accept), not to bypass.

## R-05 Second approval for T4 when a second reviewer exists

**Context.** OD-4 is open. With one reviewer, a two-person rule would block all T4 publication.
**Decision.** Enforced automatically when ≥ 2 active users have reviewer or admin role; otherwise a single approval with step-up re-authentication. The dashboard shows which mode is active.
**Consequences.** Behaviour changes the moment a second reviewer is added. Existing published T4 rows are not retroactively withdrawn; they are listed for a second look.
**Reverse.** Config flag `review.t4_second_approval = "always" | "when_available" | "never"`; default `when_available`.

## R-06 Admin host is on the internet behind OIDC + MFA

**Context.** Alternative is VPN-only access.
**Decision.** Public DNS, TLS, OIDC with mandatory second factor, strict headers, rate-limited login. Caddy config carries a commented allow-list block to restrict by network.
**Consequences.** Larger attack surface than VPN-only; simpler for reviewers on varying networks.
**Reverse.** Enable the allow-list.

## R-07 The extracted text is the authoritative evidence view

**Context.** Quote offsets refer to `chunk.text`. Rendered HTML may differ (hidden text, scripts, reflow).
**Decision.** Default tab shows chunk text with the server-cut highlight. Rendered snapshot is secondary context, sanitised, script-free.
**Consequences.** Reviewers judge the same bytes the model saw. Visual context costs one click.

## R-08 Sanitise on the server and sandbox in the browser

**Context.** Either measure alone has known bypass classes.
**Decision.** Both: `ammonia` allow-list, CSP `sandbox` + `default-src 'none'` on the response, and `sandbox=""` on the iframe. No remote resources at all, including images.
**Consequences.** Rendered pages look bare. No tracking of reviewers by source sites. Imagery cannot be reviewed in the console in v1.

## R-09 Opening a dispute does not mark the public page

**Context.** A visible "disputed" badge on submission would let anyone discredit any rating.
**Decision.** The public notice appears only when a reviewer moves the dispute to `investigating`. The `assessment_status` value `disputed` is not used; the notice is derived from the dispute's state.
**Consequences.** Needs a `under_dispute` column in the `public_assessment` view (schema request below).

## R-10 No outbound email in v1

**Context.** Sending mail needs an SMTP relay, deliverability work and another secret; volume will be a few messages a month.
**Decision.** Replies to disputes are sent by hand from the project mailbox after an audited "reveal contact". Submitters can check status with their `public_ref`.
**Consequences.** Manual step for the reviewer. Contact addresses are decrypted only when needed.

## R-11 Audit chain with off-box anchors

**Context.** A hash chain inside the database can be rewritten by whoever owns the database.
**Decision.** Chain in `audit_log` plus a daily `(id, hash)` anchor stored with the off-box backup and in a host file outside Postgres.
**Consequences.** Tampering after an anchor is detectable. Erasure inside the log needs a documented redaction procedure.

## R-12 Job retry and cancel stay in the CLI

**Context.** A web button that re-runs or cancels jobs is an easy foot-gun and a privilege-escalation target.
**Decision.** The console shows queue state read-only. Operators use `bb-cli jobs` on the host.

## R-13 Results map as the review surface for the automatic first pass

**Context.** With G-14 the first pass publishes every tier without waiting for review. A queue shows one item at a time and hides the overall picture; the owner asked for a diagram of all results to review afterwards.
**Decision.** Console screen 15, `/results`: every current result as a dot, lanes by tier, x by confidence, unreviewed hollow, blocking-type review reasons outlined. It opens into the existing review workspace, so all review actions and their rules (R-03, R-04) are unchanged. A new lightweight action **Mark reviewed** records that the owner looked at a result and agrees with it.
**Consequences.** One more admin route (`GET /admin/api/v1/results`) and one `review_action` value (`marked_reviewed`). Review progress becomes a number on the dashboard.
**Reverse.** The screen can stay in `before` mode as an overview; nothing depends on it.

## R-14 Every review action is also a model label

**Context.** The run-time LLM is replaced by a chain of fine-tuned transformers (G-15). The owner does not hand-label (G-16); review clicks are the ground truth for training and evaluation (OD-8).
**Decision.** No separate labelling tool. The existing review actions (claim approve/reject/reclassify/manual, wrong subject, override, mark reviewed, merge decision, spot-check answer) are exported by 07 into the reference set at high weight. The mapping is fixed in [queues-and-workflows.md](queues-and-workflows.md#review-actions-as-labels). Reject reasons that judge the source, repetition or time (`source_unreliable`, `duplicate`, `stale`, `other`) produce no chain label, because the extraction itself was right.
Two small additions make clicks more useful as labels: a type/polarity correction can be given with any approve or reject (S3), and a "translation wrong" flag on machine-translated quotes (S6).
**Consequences.** Review quality now also affects model quality; reason codes matter more. The console shows reviewers `verify_scores` (NLI probabilities + hypothesis) instead of an LLM rationale. A reclassification is one S3 correction, not a rejection plus a new claim.

## R-15 A small, optional weekly spot-check queue

**Context.** Clicks on flagged results measure precision only. Misses (false T0, too-low T2) would never be seen (G-16).
**Decision.** About 20 items a week sampled into a `spot_check` table (random T0, random T2, hard-negative candidates, teacher-vs-student disagreements; counts in `[review.spot_checks]`). One click per item. Optional: unanswered items expire after 14 days.
**Consequences.** One table, one `maint` job, one screen. Answers never change a tier directly; "should be higher" opens the band for normal review.
**Reverse.** Set all stream counts to 0.

## R-16 Model updates that touch T1/T3/T4 wait for one-click owner approval

**Context.** Models retrain continuously (G-17). A promotion re-scores the corpus; a wrong model could move public tiers.
**Decision.** Candidates the gate cannot auto-promote (provisional gate mode, or any tier change in or out of {1, 3, 4}, or a contradicted reviewed decision) appear on screen 17 with the metric diff and the bands whose tier would change. Approve or reject is one click by an admin, with step-up. Rollback stays in the CLI (R-12).
**Consequences.** Until the reference set is large enough every promotion needs a click; these count towards the review backlog. The approval is audited but produces no data label.

## R-17 Review load is measured and has a revisit trigger

**Context.** OD-8 rests on the review the owner already does. If that becomes too much, the approach must be revisited (G-16).
**Decision.** The dashboard shows weekly clicks, estimated minutes (from server-side action timestamps, no client tracking), spot checks answered and the backlog. A banner appears when the backlog is > 200 items or > 30 days old for two consecutive weeks.
**Consequences.** The system only reports; it never reduces spot checks or auto-approves by itself.

## R-18 Dormant ties are shown and reviewable, never applied automatically

**Context.** G-18 and OD-10: old evidence and departed members are shown but never lower a tier.
**Decision.** The workspace and results map show the evidence timeline, `trajectory` and dormancy; review reason `dormant_ties` lists them. The owner acts only through existing actions: a new reject reason `stale` (note required) or a downward override with a reason. Both appear in the public tier history as `review_decision`.
**Consequences.** One new reason code. No "lower because dormant" button exists, by design.

## Schema and contract requests to 01 / 00

> **Status: accepted.** These requests have since been applied; see "Additions accepted from the section designs" in `../01-foundation-data-model/schema.md` and the job and stamp tables in `../00-system-architecture/cross-cutting-contracts.md`.


These are needed by this section and are **not** yet in `../01-foundation-data-model/schema.md`:

| # | Request | Reason |
|---|---|---|
| 1 | Session tables for `tower-sessions` (schema `tower_sessions`), writable by `bb_api_admin`; job kind `maint.session_gc` | R-02 |
| 2 | Table `review_claim_lock (entity_id PK, staff_user_id, locked_until)` | Soft locks in the assessment queue |
| 3 | `public_assessment` view: add `under_dispute boolean` derived from `dispute.status = 'investigating'`; drop or document as unused the enum value `assessment_status.disputed` | R-09 |
| 4 | `assessment`: add `updated_at` (ETag source); same for `claim`, `merge_candidate`, `dispute`, `tip`, `lexicon_term`, `source_domain`, `staff_user` | `If-Match` on mutating routes |
| 5 | `assessment`: CHECK `override_reason` length ≥ 20 when `override_tier` is set | Invariant 4 |
| 6 | `claim`: allow `llm_model = 'human'` rows with `llm_verdict` NULL to count as usable when `review_status = 'approved'` (adjust `usable_claim`). **Superseded 2026-11-24 (G-15):** applied in 01 as `model_versions = {"author": "human"}` with `verdict` NULL | Manual and reclassified claims |
| 7 | `dispute`: add `reply_sent_at`, `handled_by`, `claim_ids uuid[]`; `review_action` gains optional `dispute_id` to link actions to a dispute | Dispute workflow |
| 8 | `lexicon_term`: add `proposed_by`, and a draft/published distinction (e.g. `published_version integer NULL`) | Propose → publish flow |
| 9 | `audit_log`: trigger must also reject `TRUNCATE`; add config secret `audit_ip_key` | Audit design |
| 10 | Manual-URL connector name and `crawl.fetch` payload for tip ingestion to be confirmed with 02 | Tips |

Requests added 2026-11-24 (R-14 … R-18). 11 and 13 are **applied** in 01 (in the form shown there); 12 and 14 need no schema change if reason codes and actions stay text:

| # | Request | Reason |
|---|---|---|
| 11 | Table `spot_check` (stream, entity / claim / train_label reference, `issued_at`, `answered_at`, `answer`, `review_action_id`, `expired` after 14 days); job kind `maint.spot_check_plan` (weekly). Applied in 01 | R-15 |
| 12 | `claim` reject reason code `stale` (stored in `review_action.after.reason_code`, no enum change if reason codes stay text) | R-18 |
| 13 | `model_version.status = 'awaiting_approval'` for pending approvals, and `approved_by`. Applied in 01 | R-16 |
| 14 | `review_action.action` values `spot_check.answer`, `model.approve`, `model.reject`, `review_load.banner_dismiss`, `claim.translation_flag` | R-14 … R-17 |
