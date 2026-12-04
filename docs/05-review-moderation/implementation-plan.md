# Implementation plan — review and moderation

Roadmap phase 4 (M0, minimal review screens) and phase 5 (M1–M8, the full console, weeks 10–12). The learning loop in phase 4 needs review clicks before the full console exists, so M0 comes first. Depends on: 01 M7 (analysis and review schema), 04 producing `in_review` assessments, 03's merge function, and the web project skeleton from 06 (the admin entry point can be built first if 06 has not started).

## M0 — Minimal review screens (Phase 4)

Just enough for review clicks to start growing the reference set (G-16) and for the promotion gate to get its approvals. It needs sign-in (M1) and the audit and `review_action` writer (M2) first, so those two milestones are pulled forward into phase 4; the rest of the console stays in phase 5.

| Task | Acceptance |
|---|---|
| Claim view with quote in context, `verify_scores`, translation; approve / reject with reason code, type/polarity correction, translation-wrong flag | Each action writes one `review_action` + `audit_log` row and re-scores; 07's export reads the labels |
| Tier review of one band: rule trace, decisive claims, temporal block; mark reviewed, override with reason | Same invariants as the full console (R-03, R-04); dormancy shown, no lower-for-dormancy control |
| Spot-check list with one-click answers | Answers land in `spot_check` with `review_action_id` |
| Model-update approval: gate report and tier-change list; approve / reject | A provisional candidate cannot become `active` without approval |

M0 screens are replaced by the full console in M5; the routes they use are the M3/M8 admin API routes, so nothing is thrown away except the minimal UI.

## M1 — Sign-in and sessions

| Task | Acceptance |
|---|---|
| Authelia in Compose with one test user and the `blacklist-admin` client | Discovery document reachable from `api` |
| OIDC code + PKCE flow, ID-token validation, `staff_user` lookup | Integration test against a mock provider (wiremock): happy path, wrong state, wrong nonce, expired token, unknown `sub`, inactive user |
| Read a real Authelia ID token; settle the `amr` check | *Unverified* item in [authn-authz.md](authn-authz.md) closed |
| Session store, cookie attributes, idle and absolute expiry, rotation, logout, step-up | Tests for each timeout; cookie flags asserted |
| CSRF: Origin check + token header | Cross-origin POST and missing token both rejected |
| `bb-cli staff add/list/deactivate` | First admin can be created on the host |

## M2 — Permissions and audit

| Task | Acceptance |
|---|---|
| `Permission` enum, `allowed()`, `RequirePermission` extractor | Matrix test equals the table in the doc; router test finds no unprotected admin route |
| Audit writer with JCS and advisory lock; `review_action` writer | The five tests in [audit-log.md](audit-log.md) |
| `bb-cli audit verify/export`; `maint.audit_verify`; daily anchor in the backup job | Tampered row detected; anchor mismatch detected |

## M3 — Assessment and claim review API

| Task | Acceptance |
|---|---|
| Queue query with `review_priority`; soft locks | Ordering test on fixtures |
| Review bundle endpoint | Returns everything the workspace needs in ≤ 2 requests; p95 < 200 ms |
| Claim review, reclassify, manual claim, bulk reject | State-machine tests; re-score enqueued once per transaction (dedup key) |
| Override with asymmetric rule; approve, second approval, send back, withdraw, republish | Tests: unreviewed T3 publish fails in service and in the database; same-user second approval refused; upward override without rule support refused; stale `If-Match` → 412 |
| "Re-score pending" guard | Publish during a pending re-score → 409 |

## M4 — Snapshot viewer back end

| Task | Acceptance |
|---|---|
| Chunk segments endpoint (server-cut highlight) | Correct on multi-byte fixtures (Cyrillic, Greek, combining marks) |
| Rendered snapshot endpoint with sanitiser and headers | Test corpus of hostile HTML (scripts, handlers, CSS `url()`, meta refresh, SVG scripts, nested iframes): zero network requests and zero script execution in Playwright |
| Hash verify endpoint | Detects a modified object |

## M5 — Console

| Task | Acceptance |
|---|---|
| Admin entry point, login redirect handling, layout, typed admin client | Loads only on the admin host |
| Dashboard, queue, review workspace with keyboard shortcuts | Playwright: review and publish a T3 end to end; T4 needs two users |
| Document viewer with three tabs | Quote visible in text tab for all fixtures |
| Entity screen | — |

## M6 — Merges, disputes, tips

| Task | Acceptance |
|---|---|
| Merge compare, decide, undo | Merge re-points claims; undo restores exactly (`entity_merge_log.moved`); published assessment of the merged entity is withdrawn |
| Dispute list, detail, transitions, reveal contact, SLA colours, overdue alert | State-machine tests; upheld without linked action refused; reveal is audited and needs step-up |
| Contact purge job (90 days after close) | Row has `contact_enc IS NULL` after the job |
| Tip triage and accept → fetch | Accepted tip produces a `source_doc`; excluded domain refused |

## M7 — Lexicon, sources, staff, audit screens

| Task | Acceptance |
|---|---|
| Lexicon CRUD, proposals, dry-run match counts, publish version | One version bump per publish; rebuild job enqueued once |
| Source domain edit with affected-entity count and explicit re-score | Counts match a direct SQL check |
| Staff management with last-admin protection | Cannot remove the last admin |
| Audit screen with filters, verify, export | Export verifies with the standalone check |

## M8 — Labels, spot checks, model approval, review load, temporal display (G-15 … G-18)

| Task | Acceptance |
|---|---|
| Review bundle shows `verify_scores`, `model_versions`, effective dates, evidence timeline, trajectory and dormancy | Fixture with a dormant band shows the note; no control lowers its tier |
| Reject reason `stale`; label mapping documented and exported fields present in `review_action` | 07's export test reads every action kind in the mapping table; `stale`/`duplicate`/`source_unreliable` produce no chain label |
| Spot-check sampler, screen 16, answer/expire | 20 items sampled on a fixture week with the configured stream counts; unanswered items expire after 14 days |
| Model update screen 17 and approve/reject routes with step-up | A provisional candidate cannot become `active` without `model.approve`; reject keeps the report |
| Tier history in the entity screen (`/entities/{id}/history`) | Matches the public history for published rows, with `change_cause` |
| Review load panel and revisit banner | Synthetic backlog of 201 items for two weekly checks raises the banner; one week does not |

## Test strategy

| Level | Scope | Tool |
|---|---|---|
| Unit | Permissions, state machines as pure functions, JCS, priority formula | `cargo nextest` |
| Integration | Every admin endpoint against real Postgres, mock OIDC provider | testcontainers, wiremock |
| Security | Hostile snapshot corpus; CSRF; session fixation; surface check (admin route on public host → 404) | Playwright + integration |
| End to end | Review → publish → visible on public API; dispute → resolution | Playwright on the dev Compose stack |

## Exit criteria (from the roadmap)

A T3 assessment is reviewed and published end to end; the audit chain verifies; the permission matrix tests pass.

## Risks

| Risk | Mitigation |
|---|---|
| Rendered-snapshot quote search often fails | Text tab is authoritative; measure match rate in M4 |
| Single reviewer backlog (R-13 in the risk register) | Priority ordering by demand; drafts are never public, so delay causes no wrong label. Review load panel and the G-16 revisit banner (R-17) make the load visible; spot checks are optional per week |
| Careless clicks become training labels (R-14) | Reason codes required on rejection; changed decisions supersede the earlier label; 07 measures label agreement over time |
| Authelia claim details differ from assumptions | M1 task reads a real token before the check is finalised |
| Review bundle too slow for bands with hundreds of claims | Claims paged by type; summary counts first |
