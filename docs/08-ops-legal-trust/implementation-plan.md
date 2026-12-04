# Implementation plan — operations, legal, trust

Phases refer to `../00-system-architecture/roadmap.md`.

## M1 — Baseline operations (Phase 0)

| Task | Acceptance |
|---|---|
| Host set-up per the hardening table: minimal OS, SSH keys only, nftables default-deny, LUKS, chrony, unattended security updates with NVIDIA 580 packages held | Checklist in `docs/host-setup.md` completed; `nvidia-smi` works; port scan from outside shows only 80, 443 (and SSH if not on VPN) |
| Host checks via systemd timer → textfile collector (`bb_host_nvidia_smi_ok`, driver branch, time offset) | Metrics visible; changing the hold in a test VM fires `DriverBranchChanged` |
| sops + age: host key, owner offline key, two offline copies | A second person (or the owner from the offline copy alone) can decrypt the secrets file |
| CI: fmt, clippy, tests, `sqlx prepare --check`, `cargo deny`, gitleaks, docs link check, Compose policy check (no stray `ports`, hardening keys, digests) | Pipeline green; each check fails on a seeded violation |
| Prometheus, Grafana provisioned from files; exporters; Overview, Host, Postgres, Inference dashboards | Dashboards show live data (Phase 0 task 0.14) |
| First alert rules: disk, Postgres down, GPU missing, driver branch, backup stale, model server down (`embed`, `rerank`, `teacher` in its window), chain on CPU in `inference` mode; contact points | A test alert reaches the owner by both channels |
| `bb-gpu-agent` host service (systemd) with its textfile metrics; Compose policy check that no service mounts the Docker socket | Mode switch `inference` → `teacher` → `inference` completes on the box; a seeded socket mount fails CI |
| Backup container + systemd timer; restic repository at the OD-2 target (or a temporary second disk until OD-2 is decided) | Nightly backup runs; metrics written |
| **First restore drill** into a scratch Compose project | Drill table in [backup-dr.md](backup-dr.md) passes (Phase 0 task 0.13) |
| Caddy with the two site blocks, headers and CSP; `security.txt` | Header check passes in the CI stack job |

## M2 — Crawl-era controls (Phases 1–2)

| Task | Acceptance |
|---|---|
| Requirements for the SSRF guard handed to 02; nftables egress deny rule on the `egress` bridge | SSRF test suite green (02); a container on `egress` cannot reach `169.254.169.254`, RFC 1918 addresses or the host |
| Crawl, Pipeline dashboards; alerts for circuit open, robots-denied spike, SSRF blocked, dead jobs, queue stuck, snapshot cap | Fired once each in a test |
| Snapshot scrub job requirement (weekly re-hash sample) and metric | Mismatch injected in a test bucket is detected |
| Log policy test (no e-mails, IPs or quote text in logs) | Fails on a seeded violation |
| Crawler information page text (for the User-Agent URL) | Published at the contact URL before the first external crawl |
| Source ToS matrix reviewed with 02 | Each source file has a filled "ToS notes" section |

## M3 — Legal preparation (starts Phase 3; calendar-bound)

| Task | Acceptance |
|---|---|
| Decide OD-5 candidates; find counsel with media and data-protection practice | Engagement agreed |
| Send [legal-and-privacy.md](legal-and-privacy.md) with a working demo and the exact tier wording from 06 | Written answers to Q-1…Q-30 |
| Draft DPIA and legitimate-interest assessment from the outlines | Reviewed by counsel |
| Records of processing | Written |
| Apply answers: feature changes per section 7 of the brief | Each change tracked to the section that implements it |
| Processor agreement with the backup provider (and captcha provider if third-party) | Signed or accepted terms archived |

## M4 — Review-era controls (Phase 5)

| Task | Acceptance |
|---|---|
| Audit chain hourly verifier, off-box head export, `AuditChainBroken` alert, runbook 12 | Tampering with one row in a test database is detected within the hour |
| Hourly journal export and `bb-cli journal replay` | Restore drill step 5 passes with journal entries newer than the dump |
| Emergency unpublish: console action, CLI, global switch | Timed test: a published test band disappears from the public API in under 60 s |
| Review dashboard; alerts for backlog, dispute SLA, login failures | Fired in test |
| Schema requests of O-10 agreed with 01 | Migrations planned or the item explicitly declined with an alternative |
| Privacy procedures: `bb-cli privacy export|erase`, suppression list, erasure of training data (O-15) | Exercised on a test entity, including restore-then-replay keeping the erasure; the erased entity's `train_label` rows and reference items are gone and the affected stages are queued for retraining |
| Learning dashboard and alerts (teacher, drift, promotion, model approval waiting, review load trigger); runbooks 13–18 | Each alert fired once in a test; runbooks 15 and 16 exercised with a deliberately worse candidate on the scratch stack |
| `models` bucket in the nightly backup (O-14) | Restore drill step 6a passes |

## M5 — Public-era controls (Phase 6)

| Task | Acceptance |
|---|---|
| Methodology page (generated parts wired to taxonomy, ruleset, sources, eval aggregates, model versions, `method_status`), corrections policy, dispute process, privacy notice, tips page | Counsel-reviewed text live in the beta; provisional status shown while the gate is provisional |
| Transparency log generator | First monthly file produced from beta data |
| Public API dashboard; alerts for error rate, latency, rate-limit flood, tip flood | Fired in test |
| Decide OD-3 (captcha) and edge rate limiting; adjust CSP if needed | CSP check passes with the chosen option |
| Off-box heartbeat for the public `/healthz` | Stopping Caddy pages the owner within 5 minutes |
| `robots.txt` and `noindex` behaviour for disputed pages | Verified in the stack test |

## M6 — Hardening and launch (Phase 7)

| Task | Acceptance |
|---|---|
| Load test with k6: band pages at 200 RPS | p95 < 300 ms; no 5xx; CPU and memory within limits |
| Abuse tests: POST floods on disputes, tips and `request-analysis` | Limits hold; `analysis` and `fetch` queues not flooded; alerts fire |
| Security review against ASVS L1 (public) / L2 (admin); fix findings | No open high-severity finding |
| Image scan and dependency audit clean; SBOM stored with the release | — |
| **DR drill on different hardware**, using offline key copies only | RTO stage 1 ≤ 8 h measured |
| Key rotation exercised once end to end | Runbook 10 corrected where it was wrong |
| All runbooks walked through at least once on a scratch stack | Each has a "last exercised" date |
| Incident response dry run (tabletop: forged publish) | Notes filed |
| Counsel sign-off recorded; OD-1…OD-5 closed | Launch checklist complete |

## After launch (recurring)

| Cadence | Task |
|---|---|
| Daily (automatic) | Backup, backup checks |
| Weekly | Dependency advisories run; `restic check` data subset; snapshot scrub; review of mail-severity alerts |
| Monthly | Base image digest update PR; transparency log; `bb-cli report monthly`; prune from the workstation if the repository is append-only |
| Quarterly | Restore drill; source ToS matrix review; access review (staff accounts, SSH keys); alert threshold review |
| Yearly | Secret rotation window; DR drill on different hardware; legitimate-interest assessment and DPIA review; check driver 580 support status and GPU replacement plan (R-02); Postgres support window (G-10) |

## Dependencies

| Needs | From |
|---|---|
| Compose stack, roles, volumes, `backup` service definition | 01 |
| SSRF guard, circuit breaker, robots enforcement | 02 |
| Audit log, withdraw action, sessions and permissions | 05 |
| Wording strings, cache headers, rate limiting, prerender purge hook | 06 |
| Evaluation aggregates for the methodology page; Gate R; drift, teacher and promotion metrics | 07 |
| Review load numbers, spot-check and model-approval queues | 05 |
| OD-2 is decided (external USB drive). OD-3 (captcha) and OD-5 (publisher) are deferred to the going-public phase (G-13) | owner |

## Risks for this section

| Risk | Mitigation |
|---|---|
| Counsel's answers arrive late or require redesign | Start in Phase 3; the brief lists the system changes per answer so cost is known in advance |
| The one operator is unavailable during an incident | Emergency unpublish is one action; runbooks are written for someone who did not build the system; a trusted second person holds offline copy B and knows runbook 8 |
| Backups silently failing | Stale-backup page alert; nightly verification; quarterly drill |
| Home or small-office uplink DDoS | Cacheable pages, O-06 path prepared, public read path could move off-box |
| Alert fatigue | Two severities only; quarterly threshold review; page-severity list kept short |
