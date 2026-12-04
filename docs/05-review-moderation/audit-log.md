# Audit log

Two tables, written together:

| Table | Purpose | Reader |
|---|---|---|
| `review_action` | Structured record of a human action on a target, with `before` and `after`; drives history panels in the console | console |
| `audit_log` | Append-only, hash-chained stream of every security-relevant event, human or system | admins, verification tool, legal |

Every `review_action` has a matching `audit_log` row. `audit_log` also holds events with no `review_action` (logins, automatic publishes, config changes, exports).

## What is logged

| Area | Actions (`action` column) |
|---|---|
| Auth | `auth.login`, `auth.logout`, `auth.denied`, `auth.stepup`, `auth.session_expired` |
| Claims | `claim.approve`, `claim.reject`, `claim.reclassify`, `claim.create_manual`, `claim.bulk_reject`, `claim.translation_flag` |
| Assessments | `assessment.override_set`, `assessment.override_clear`, `assessment.approve_first`, `assessment.approve_second`, `assessment.send_back`, `assessment.publish`, `assessment.publish_auto` (actor `system`), `assessment.withdraw`, `assessment.republish`, `assessment.supersede` |
| Entities | `entity.merge`, `entity.merge_undo`, `entity.mark_distinct`, `entity.hide`, `entity.unhide`, `entity.edit`, `entity.reanalyse` |
| Disputes | `dispute.open` (actor `public`), `dispute.transition`, `dispute.reveal_contact`, `dispute.contact_purged` |
| Tips | `tip.accept`, `tip.discard` |
| Spot checks | `spot_check.answer`, `spot_check.expire` (actor `system`) |
| Models | `model.approve`, `model.reject`, `model.promote_auto` (actor `system`), `model.activate` (CLI rollback, actor the operator) |
| Review load | `review_load.banner_dismiss` |
| Config data | `lexicon.create`, `lexicon.update`, `lexicon.publish`, `source_domain.update`, `source_domain.rescore` |
| Staff | `staff.create`, `staff.role_change`, `staff.deactivate`, `staff.reactivate` |
| Audit | `audit.export`, `audit.verify` |
| Data subject requests | `privacy.erasure`, `privacy.rectification` (procedure in `../08-ops-legal-trust/legal-and-privacy.md`) |

Not logged: read access to ordinary screens (too noisy to be useful). The one read that is logged is `dispute.reveal_contact`.

## Row content

| Column | Content |
|---|---|
| `id` | `bigserial`; defines chain order |
| `at` | Transaction timestamp |
| `actor` | `staff:<staff_user.id>`, `system:<component>`, or `public` |
| `action` | From the table above |
| `target_type`, `target_id` | e.g. `assessment`, UUID |
| `payload` | JSON: `{before, after, reason, request_id, ip_hash, entity_id}`. Only changed fields in `before`/`after`. No dispute contact data, no session IDs, no free text from the public |
| `prev_hash`, `hash` | Chain, 32 bytes each |

`ip_hash` is `sha256(audit_ip_key || ip)` with a long-lived secret key, so repeated use of one address can be correlated in an investigation without storing the address.

## Hash chain

```
canonical = JCS({ "id": id, "at": at_rfc3339_utc_micros, "actor": actor, "action": action,
                  "target_type": target_type, "target_id": target_id, "payload": payload })
hash      = SHA-256( prev_hash || canonical )
```

- **Canonical JSON** is RFC 8785 (JCS): sorted keys, no insignificant whitespace, shortest number form, UTF-8. Implemented once in `bb-db::repo::audit` and covered by test vectors from the RFC.
- **Genesis**: the first row uses `prev_hash` = 32 zero bytes.
- **Serialised appends**: the insert runs `SELECT pg_advisory_xact_lock(<audit key>)`, reads the last row's `hash`, computes the new hash and inserts, all inside the caller's transaction. Appends are rare (human speed), so the lock is not a bottleneck. The automatic-publish path batches: one audit row per publish, still far below contention levels.
- `id` gaps can occur when a transaction rolls back after taking a sequence value. Verification therefore follows `prev_hash` links in `id` order and does not require consecutive IDs.

```mermaid
flowchart LR
  g["genesis<br/>prev = 00…00"] --> r1["row 1<br/>hash h1"]
  r1 -->|"prev = h1"| r2["row 2<br/>hash h2"]
  r2 -->|"prev = h2"| r3["row 3<br/>hash h3"]
  r3 --> anchor["daily anchor<br/>(id, hash) stored off-box"]
```

## Tamper resistance

| Threat | Control |
|---|---|
| Application bug or compromised API updates or deletes rows | Roles `bb_api_admin` and `bb_worker` have `INSERT`, `SELECT` only; trigger rejects `UPDATE`, `DELETE`, `TRUNCATE` |
| Database owner rewrites history and recomputes the chain | **Daily anchor**: the backup job writes `(max id, hash, timestamp)` to the off-box restic repository and appends it to an anchor file outside the database. Verification compares the chain with the anchors |
| Row inserted with a forged hash | Verification recomputes every hash |
| Loss of the log | Included in the nightly backup; anchors stored separately |

The chain makes tampering **detectable**, not impossible. That is the stated goal.

## Verification

```
bb-cli audit verify [--from-id N] [--anchors /srv/blacklist/audit-anchors.jsonl]
```

1. Streams rows in `id` order.
2. For each row, recomputes `hash` and checks `prev_hash` equals the previous row's `hash`.
3. Checks each anchor: the row with that `id` has that `hash`.
4. Prints `OK <rows> rows, <anchors> anchors` or the first failing `id`, and exits non-zero on failure.

Runs nightly as a `maint.audit_verify` job (incremental from the last verified ID, full on Sundays) and exports `bb_audit_chain_ok` (0/1) and `bb_audit_last_verified_id`. A failure pages the owner. `GET /admin/api/v1/audit/verify` runs the same code on the most recent 10,000 rows.

## Export

`bb-cli audit export --from <ts> --to <ts> [--entity <id>]` or the admin endpoint. Output is JSON Lines, one canonical object per row plus `prev_hash` and `hash` in hex, followed by a trailer line with the row count and the hash of the last row. A recipient with the file and the trailer can verify internal consistency without database access. Each export is itself audited.

## Retention

Kept permanently. The payload design keeps personal data out of it (IDs, not names; no contact data), so erasure requests are met by changing the referenced rows, not the log. If a payload is ever found to contain personal data that must go, the procedure is a documented **redaction**: the payload is replaced through a one-off owner-run migration, the chain from that point is recomputed, and a `privacy.erasure` row records the old and new hashes of the affected row. This breaks older anchors by design and is recorded in the anchor file.

## Tests

1. `UPDATE`, `DELETE` and `TRUNCATE` on `audit_log` fail for every application role.
2. Chain verifies after 10,000 concurrent inserts from 8 connections.
3. Flipping one byte of any payload makes verification fail at that `id`.
4. JCS implementation passes the RFC 8785 vectors.
5. For each mutating admin endpoint: exactly one `review_action` and one `audit_log` row per successful call, none on a failed call.
