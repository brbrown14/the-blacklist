# Decisions — operations, legal, trust

Global decisions referenced: G-03 (Garage), G-05 (driver/CUDA pin), G-09 (Authelia), G-11 (two routers, two hostnames), G-12 (data minimisation). Open decisions OD-1…OD-5 are in `../00-system-architecture/decisions.md`.

## O-01 Launch is gated on counsel review and a decided publisher identity

**Context.** The site makes serious statements about real people; the largest risks are legal, not technical (R-01, R-08).
**Decision.** No public launch until [legal-and-privacy.md](legal-and-privacy.md) has been reviewed by counsel, the DPIA is written, and OD-5 is closed. The closed beta (Phase 6) runs behind basic auth with testers who agree not to republish.
**Consequences.** Legal review starts in Phase 3 because it takes calendar time. Answers may change features (table in section 7 of the brief).

## O-02 Logical nightly dumps, no WAL archiving, plus an hourly journal of human decisions

**Context.** Machine-generated data can be regenerated; human review decisions cannot. Point-in-time recovery adds moving parts.
**Decision.** Nightly `pg_dump -Fd`; hourly export of review, dispute and audit rows with the chain head. RPO 24 h for machine data, 1 h for decisions.
**Consequences.** Simple restores into any Postgres 16+. A day of crawl, analysis and teacher labelling can be lost. Review clicks are now also the models' ground truth (G-16), which the hourly journal already covers.
**Reverse.** pgBackRest with WAL archiving when the dump takes longer than about an hour or when a second reviewer makes hourly loss too costly.

## O-03 Pinned snapshots are always backed up; unpinned ones are best effort

**Context.** Up to 1 TB of snapshots is expensive to keep off-box. Cited pages are the evidence.
**Decision.** Every pinned object is in every backup. Unpinned objects from the last 90 days are included while the repository is within budget.
**Consequences.** After a disaster, uncited pages are re-fetched over time. Evidence is never lost.

## O-04 Grafana alerting instead of Alertmanager

**Context.** One operator, a few dozen rules, a tight memory budget.
**Decision.** Alert rules are provisioned in Grafana from files in `deploy/grafana/alerting/`.
**Consequences.** One container fewer. Rules are not in native Prometheus format; acceptable.
**Reverse.** Export the rules to Prometheus rule files and add Alertmanager.

## O-05 Admin hostname is public behind OIDC by default; VPN-only is an option

**Context.** Reviewers may work from several places; a VPN adds friction but removes the admin surface from the internet.
**Decision.** Start with the admin hostname reachable publicly, protected by Authelia with WebAuthn/TOTP, rate-limited, not linked anywhere. If login attacks appear (`LoginFailures` alert) or there is only one reviewer anyway, bind the admin site block to the WireGuard interface.
**Consequences.** One switch in the Caddyfile. Until then the IdP is internet-facing and must be patched within 7 days of a security release.

## O-06 No third-party DDoS proxy at launch; decide on evidence

**Context.** A proxy in front (a CDN) absorbs floods and hides the host IP, but it terminates TLS for visitors, sees all traffic, and adds a processor.
**Decision.** Launch without. Design so it can be added in an hour: cache headers are correct, `trusted_proxies` is configurable, emergency unpublish includes a cache purge step. Add one after the first attack that Caddy and the uplink cannot handle.
**Consequences.** The host IP is discoverable; a home or small-office uplink can be saturated. Hosting the public read path elsewhere (it needs no GPU) is the stronger fix and is noted in the roadmap backlog suggestion below.

## O-07 Images built in CI where possible; host builds allowed

**Context.** There is one deployment target. A registry is one more thing to secure.
**Decision.** CI builds and scans images and pushes them to the repository host's private registry; `release.lock` records digests. The CUDA image (large, host-specific) and, if no registry is available, all images are built on the host from the tag.
**Consequences.** Reproducibility depends on pinned base digests and lock files either way.

## O-08 Full-disk encryption with manual or TPM unlock

**Context.** Theft of the machine would expose drafts, dispute contacts, the reference set, teacher labels and trained models.
**Decision.** LUKS on the data disk. Unlock by TPM if the board supports it reliably, otherwise by passphrase at boot (remote unlock over SSH in the initramfs).
**Consequences.** An unattended reboot may need the owner. Accepted: availability is ranked below confidentiality here.

## O-09 No personal data in logs, metrics labels or alerts; enforced by a test

**Context.** Logs and alerts travel to places with weaker protection than the database.
**Decision.** The policy in [observability.md](observability.md); a CI test scans captured logs for e-mail, IP and fixture-quote patterns.
**Consequences.** Debugging uses IDs and a deliberate, temporary per-run debug dump. Slightly slower investigations.

## O-10 Schema additions requested from section 01

> **Status: accepted**; see "Additions accepted from the section designs" in `../01-foundation-data-model/schema.md`.

**Context.** Three procedures in this section need storage that `01/schema.md` does not have yet.
**Decision.** Request, not make, these changes:
1. `suppression (id, kind text ['entity_external_id','claim_dedup_key','url'], key_hash bytea UNIQUE, reason text, created_by, created_at)` — stops erased or withdrawn data from being silently re-created by re-crawls and re-runs.
2. `claim.public_hidden boolean NOT NULL DEFAULT false` (and its use in the `public_claim` view) — restriction of a single claim while a request is assessed.
3. `assessment.publish_hold boolean` or an `entity.publish_hold` flag — blocks auto-publication after an emergency withdrawal until a reviewer clears it; plus `withdrawn_reason text` on `assessment`.
4. A read-only view `public_rating_change` for the transparency log (derived from `review_action`), optional.
5. `dispute.category text` (`wrong_band`, `wrong_content`, `outdated`, `privacy_request`, `legal_notice`) and a statutory due date distinct from `sla_due_at` for privacy requests, optional.
**Consequences.** Until they exist, the runbooks' erase and hold steps are manual.

## O-11 Full snapshots are not shown to the public

**Context.** `01/architecture.md` lists a "public snapshot view" as a reader of the `snapshots` bucket. Showing full archived copies of third-party pages publicly is a copyright question (Q-21) and can expose personal data of bystanders.
**Decision (recommended, pending counsel).** The public sees the quote, the source link, the capture date and the content hash. Full snapshots are visible to reviewers, and are given to a disputing party or authority on request.
**Consequences.** If a source page disappears, the public cannot check the quote themselves; the methodology page explains that an archived copy exists and how to ask for it. **Cross-section item**: 01 and 06 should drop or gate the public snapshot view.

## O-12 The crawler never evades blocks

**Context.** Blocks by sources (Metal Archives especially) are likely (R-04).
**Decision.** On a block: back off, slow down, and eventually disable the source. No user-agent spoofing, proxy rotation or challenge solving, ever.
**Consequences.** Coverage may shrink. The project keeps a defensible position towards sources and counsel (Q-22).

## O-13 Self-hosted CI runner is restricted to the private repository's protected refs

**Context.** Eval gates need the GPU, so a runner must live on the production host. A runner that executes arbitrary pull-request code would be a direct path to the host.
**Decision.** The runner runs as an unprivileged user, sees only the `eval` Compose project and the `bb_eval` database, and accepts jobs only from protected branches and the owner's own pull requests. No fork pull requests.
**Consequences.** Outside contributors' changes to teacher prompts, hypothesis or summary templates and training code are evaluated only after the owner pushes them to a branch.
**Amended 2026-11-24 (G-15).** Gate A now runs on CPU INT8 in ordinary CI; only Gate B, Gate R and the promotion gate need the box. The runner takes the `bb_gpu_exclusive` lock like any GPU user and never runs during the teacher window.

## O-14 Trained models and training data are backed up; third-party weights are re-downloaded by hash

**Context.** Since G-15/G-17 the run-time path depends on models we train ourselves. They cannot be re-downloaded, and retraining takes GPU nights and would produce different versions (and `method_change` entries on every band).
**Decision.** The `models` bucket (artefacts of `active`, retained `retired` and pending candidate versions; retention per 01: active + last 3 retired per stage, rejected candidates 30 days, `maint.model_prune`) is synced into every nightly backup; `train_label`, `weak_label` and `model_version` are in the dump; the reference set is covered by the dump and the hourly journal. Third-party base weights stay out of restic: they are re-downloadable and hash-locked in `models.lock`, with a local copy on the external disk.
**Consequences.** About 100 GB more in the off-box repository at the budget ceiling (estimate; much less in practice, since artefacts deduplicate poorly but rarely change). Run-time analysis is back at RTO stage 2 on CPU.

## O-15 Training data follows erasure requests, including retraining

**Context.** Training data and models now contain personal data about members (G-16). An erasure that left the person in `train_label` or in a model's training set would be incomplete.
**Decision.** Erasure modes (b) and (d) delete the person's `train_label` rows and reference-set items, exclude the chunks from future sampling, and trigger a retrain of every active model whose data manifest lists an erased row; older artefacts trained on that data are deleted, not kept for rollback ([legal-and-privacy.md](legal-and-privacy.md) 3.7). Pending counsel (Q-29).
**Consequences.** An erasure can cost a training run per affected stage and narrows rollback options for that stage. Data manifests make the affected models findable.

## Notes for the roadmap backlog (not decisions)

- Serving the public read path from a small rented server with a read replica or a nightly published-state export would remove the home uplink and host IP as attack surface and makes RTO stage 1 nearly immediate. It conflicts with "one machine" (G-00d), so it is only noted.
