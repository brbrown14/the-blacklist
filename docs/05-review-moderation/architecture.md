# Review architecture

## Components

```mermaid
flowchart LR
  rev["Reviewer browser"] -->|"admin hostname, TLS"| caddy["caddy"]
  caddy -->|"/admin/api/v1/*"| adm["bb-api admin router"]
  caddy -->|"/auth/*"| idp["idp (Authelia)"]
  caddy -->|"static admin bundle"| assets["web/dist/admin"]
  subgraph api["bb-api process"]
    adm --> authmw["session + CSRF + permission middleware"]
    authmw --> h["handlers"]
    h --> svc["review services<br/>claims, assessments, merges, disputes, tips"]
    svc --> aud["audit writer"]
  end
  svc -->|"pool: bb_api_admin"| pg[("postgres")]
  aud --> pg
  h -->|"GET snapshot body"| obj[("objstore")]
  svc -->|"enqueue in same tx"| q[["job"]]
```

The admin router is mounted only for requests whose surface is `admin` (ADR G-11). Surface is derived from the `Host` header matched against `api.admin_host`; a request for `/admin/api/v1/*` on the public hostname gets 404 from Caddy, and from the binary if Caddy is misconfigured.

## Request path for a state-changing action

```mermaid
sequenceDiagram
  autonumber
  participant B as Browser
  participant A as admin router
  participant S as Session store (Postgres)
  participant V as Review service
  participant DB as Postgres (bb_api_admin)
  B->>A: POST /admin/api/v1/claims/{id}/review (cookie + X-BB-CSRF)
  A->>S: load session, check idle and absolute expiry
  A->>A: Origin check, CSRF token check
  A->>DB: load staff_user, must be active
  A->>A: permission check (role × action)
  A->>V: review_claim(actor, id, decision, note)
  V->>DB: BEGIN
  V->>DB: SELECT … FOR UPDATE (optimistic version check)
  V->>DB: UPDATE claim SET review_status …
  V->>DB: INSERT review_action
  V->>DB: INSERT audit_log (hash chained)
  V->>DB: enqueue assessment.score(entity_id)
  V->>DB: COMMIT
  A-->>B: 200 with new state
```

## Invariants

| # | Invariant | Enforced by |
|---|---|---|
| 1 | Every state change by a human writes one `review_action` and one `audit_log` row in the same transaction as the change | review services are the only writers; integration test per endpoint counts rows |
| 2 | An assessment with effective tier 1, 3 or 4 is never `published` without `reviewed_by` | service check + database trigger (F-07) |
| 3 | Effective tier 4 needs `second_reviewed_by ≠ reviewed_by` whenever two or more active users hold the reviewer or admin role (OD-4) | service check |
| 4 | A tier override always has a reason of at least 20 characters | service check + CHECK constraint on `override_reason` |
| 5 | The person who set an override cannot be the only approver of the publish that uses it, when a second reviewer exists | service check |
| 6 | Reviewers never see or act on stale state | every mutating request carries `If-Match` with the row's `updated_at`-derived ETag; mismatch → 412 |
| 7 | The contact address of a dispute is decrypted only on an explicit "reveal" action, which is audited | dedicated endpoint; never included in list or detail responses |
| 8 | Archived third-party HTML never executes in the console origin | sandboxed iframe + response CSP (see [console-ux.md](console-ux.md)) |
| 9 | A candidate model in `awaiting_approval` (provisional gate mode, or a T1/T3/T4 tier would change) is never activated without a `model.approve` action by an admin | model service check; `model_version` status transition guarded in the same transaction (R-16) |
| 10 | Nothing in review lowers a tier because evidence is old. Dormancy is shown and raises a review reason; only a review action (claim rejection or override with a reason) or a disavowal changes the tier | no automatic action exists for `dormant_ties` (G-18, OD-10) |

## What review does to scoring

Review never edits a tier directly except through the override fields. A claim decision changes `claim.review_status`, which changes the `usable_claim` view, and the service enqueues `assessment.score`. Section 04 then writes a **new** `assessment` row (status `in_review` if it needs review) and marks the old draft `superseded`. The console follows the entity, not the assessment row, so the reviewer sees the refreshed draft within seconds (CPU-only re-score).

```mermaid
flowchart LR
  d1["claim approved / rejected"] --> j["assessment.score"]
  j --> n["new assessment row"]
  n --> c{"needs review?"}
  c -->|"T1, T3, T4"| ir["in_review"]
  c -->|"T0, T2"| ap["published automatically"]
  ir --> pub["reviewer publishes"]
```

Reviewer decisions on claims carry over, since claims are stable rows (F-05). A model promotion re-extracts the corpus (G-17), but reviewed claims keep their review status and are never deleted.

## Review actions are also labels

Each `review_action` is the owner's judgement on a model output, so it doubles as **ground truth** (G-16, OD-8): a high-weight training label for the run-time chain (S2–S5) and the scorer, and the only label used for evaluation. The review service does nothing extra for this; section 07 reads `review_action` and exports it into the reference set (`../07-evaluation-gold-set/continuous-learning.md`). Which action becomes which label is in [queues-and-workflows.md](queues-and-workflows.md#review-actions-as-labels). Consequence for the console: a careless click teaches the models, so actions keep their reason codes and notes, and a changed decision supersedes the earlier label instead of adding a second one. Publishing checks that the assessment being published is the newest for its entity and that no `assessment.score` job for the entity is `ready` or `running`; otherwise it returns 409 "re-score pending".

## Failure behaviour

| Failure | Behaviour |
|---|---|
| `idp` down | Existing sessions keep working until they expire; new logins fail with a clear page |
| Object store down | Review continues on chunk text; the snapshot tab shows "unavailable" |
| Audit insert fails | The whole transaction rolls back; no unaudited change is possible |
| Two reviewers act on the same item | Second request gets 412 and the console reloads the item |
