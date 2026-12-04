# 05 — Review and moderation (P5)

Admin routes of `bb-api` (`/admin/api/v1/*`), the staff console in `web/` (admin entry point), and the audit trail.

## Responsibilities

- Staff sign-in (OIDC against Authelia), sessions, roles and permissions.
- Review queues: assessments that need a human (T1, T3, T4), entity-merge candidates, disputes, tips.
- Claim-level approve/reject, tier override with a written reason, publish, unpublish.
- **Review clicks as ground truth** (G-16, OD-8): every review action is also recorded as a high-weight training and evaluation label for the run-time model chain (the reference set in `../07-evaluation-gold-set/continuous-learning.md`).
- The weekly **spot-check** queue, **model update approval** (promotion gate items that need the owner), the **review load** panel and the G-16 revisit banner.
- Showing how a result changes over time: dormancy and trajectory (G-18), tier history per band.
- Management screens for the lexicon and for source reputation.
- The audit log: what is written, how the hash chain works, how it is verified and exported.

## Not in this section

- How claims and tiers are produced (04). This section only changes `review_status`, override fields and assessment status, and asks 04 to re-score.
- How a merge is executed on the data (03, `entity-resolution.md`). This section decides; 03's function does the work.
- Public endpoints, including dispute and tip submission (06). This section handles them after they arrive.
- Authelia deployment hardening and secrets (08).

## Inputs and outputs

| Reads | Writes |
|---|---|
| `assessment`, `claim`, `assessment_claim`, `run_chunk`, `chunk`, `source_doc`, snapshots | `claim.review_*`, `assessment` status/override/reviewer fields |
| `model_version` (gate reports), `train_label` (teacher labels, for disagreement spot checks) | `model_version.status` on an approval decision; `spot_check` answers |
| `merge_candidate`, `entity*` | `merge_candidate.status`, calls 03's merge/undo |
| `dispute`, `tip` | their status and resolution fields |
| `lexicon_term`, `source_domain` | same (admin only) |
| `staff_user` | `staff_user` (admin only), `review_action`, `audit_log` |
| — | jobs: `assessment.score`, `analysis.run`, `crawl.fetch` |
| — | `review_action` rows, which 07 exports into the reference set (labels) |

## Docs

| Doc | Content |
|---|---|
| [architecture.md](architecture.md) | Components, request path, invariants |
| [queues-and-workflows.md](queues-and-workflows.md) | State machines and queue ordering |
| [authn-authz.md](authn-authz.md) | OIDC flow, sessions, CSRF, permission matrix |
| [admin-api.md](admin-api.md) | Endpoint reference |
| [console-ux.md](console-ux.md) | Screens, snapshot viewer |
| [audit-log.md](audit-log.md) | Hash chain, verification, export |
| [tech-stack.md](tech-stack.md) | Tools |
| [decisions.md](decisions.md) | ADRs R-01 … |
| [implementation-plan.md](implementation-plan.md) | Milestones |
