# Runbooks

Commands assume the host, in `/srv/blacklist/repo/deploy`, with `dc` = `docker compose`. `bb-cli` runs as `dc run --rm cli …` (profile `tools`). Sub-command names for sections 02–05 are the ones those sections are expected to provide; confirm with `bb-cli --help` when they exist. Every runbook ends by writing one line to the operations log (`docs/ops-log.md` or the `audit_log` through `bb-cli audit note "<text>"`).

## Index

| # | Runbook | Typical trigger |
|---|---|---|
| 1 | Deploy | Release tag |
| 2 | Rollback | Failed smoke check or regression |
| 3 | HNSW build or rebuild | First bulk embed; index bloat; recall drop |
| 4 | Base model or runtime change | New base checkpoint, teacher 14B escalation, llama.cpp / `ort` / PyTorch bump |
| 5 | Metal Archives block | `SourceBlocked` alert for `ma` |
| 6 | Dead jobs | `DeadJobs` alert |
| 7 | Disk full | `DiskWarn` / `DiskCrit` |
| 8 | Emergency unpublish | Criteria U1–U9 in [public-policies.md](public-policies.md) |
| 9 | Restore | Data loss; drill |
| 10 | Key rotation | Schedule, staff change, suspected compromise |
| 11 | GPU missing or driver changed | `GpuMissing`, `DriverBranchChanged` |
| 12 | Audit chain broken | `AuditChainBroken` |
| 13 | Teacher container won't start | `ModelServerDown` (teacher), `GpuModeStuck`, `TeacherNoLabels` |
| 14 | ORT CUDA provider unavailable (chain on CPU) | `ChainOnCpu`, worker `/readyz` degraded |
| 15 | Model rollback | Bad promotion, owner request, `ModelHashRefused` after a bad artefact |
| 16 | Bad promotion | Tier changes after a promotion that look wrong; `method_change` spike; dispute traced to a new model |
| 17 | Drift alert | `DriftAgreement`, `DriftS1Rate`, `TeacherPrecisionLow` |
| 18 | Review backlog trigger | `ReviewLoadTrigger` (G-16), console banner |

## 1. Deploy

Preconditions: CI green on the tag, eval Gate R passed if the analysis path changed (`../07-evaluation-gold-set/ci-gates.md`), release notes list migrations and config changes.

1. `git fetch --tags && git checkout <tag>`; confirm `deploy/release.lock` digests match the CI build.
2. Read the release notes for: migrations marked as long-running, new config keys, new secrets.
3. Pre-deploy backup: `dc run --rm backup --quick` (database dump only). Wait for success.
4. If new secrets: `sops config/secrets.enc.yaml`, commit.
5. `dc pull` (or `dc build` when images are built on the host).
6. `dc run --rm migrate`. On failure: stop; nothing else has changed; fix forward or abandon the release.
7. `dc up -d api worker caddy` (and any other service whose digest changed). The worker receives SIGTERM, finishes or releases its jobs, and the new one starts.
8. Smoke checks:
   - `curl -fsS https://<public-host>/healthz` and `/api/v1/bands?q=test`;
   - `dc ps` all healthy; `bb-cli jobs list --status running` shows consumers leasing;
   - one known band page returns the same published tier as before;
   - Grafana Overview: error rate flat, queues moving.
9. Watch for 30 minutes. If the analysis path changed: `bb-cli analyze --band <canary id> --dry-run` and compare with the eval baseline. Check that the worker loaded the expected active model per stage (`bb_model_active_info`) and on which provider (`bb_analysis_chain_batch_seconds{provider}`).
10. Log the deploy (tag, time, operator).

## 2. Rollback

Migrations are backward compatible by one release (`../01-foundation-data-model/migrations.md`), so rollback never reverts the schema.

1. `git checkout <previous tag>` (for `release.lock` and Compose files).
2. `dc up -d api worker caddy` with the previous digests.
3. Smoke checks as in Deploy.
4. If the bad release **wrote wrong data** (not only served wrong responses): identify the rows by `pipeline_version` or time window; for assessments, `bb-cli assessments withdraw --pipeline-version <v> --reason system_fault` (criterion U9), then re-score after the fix. Use the pre-deploy dump for a partial restore only if rows were destroyed.
5. If a migration itself must be undone (rare): write a new forward migration; never edit or delete the applied one.
6. Log, and open an incident note.

## 3. HNSW build or rebuild

When: first bulk embedding (migration 0007), after a re-embed, or when kNN recall on the eval retrieval metric drops and `REINDEX` is indicated.

1. Announce a maintenance window for analysis (public site stays up; kNN is not on the public path).
2. Pause queues that touch `chunk`: `bb-cli jobs pause --queue embed --queue analysis --queue gpu`. Keep the GPU in `inference` mode for the window (`bb-cli gpu hold inference`, so `bb-gpu-agent` does not start `teacher` or `trainer`).
3. Free memory: `dc stop embed rerank` (and `teacher` if the window is open). The worker's CPU INT8 chain sessions stay loaded but idle.
4. In `psql` as `bb_owner`:
   ```sql
   SET maintenance_work_mem = '7GB';
   SET max_parallel_maintenance_workers = 4;
   -- first build:
   CREATE INDEX CONCURRENTLY chunk_embedding_hnsw ON chunk
     USING hnsw (embedding halfvec_cosine_ops) WITH (m = 16, ef_construction = 128);
   -- rebuild:
   REINDEX INDEX CONCURRENTLY chunk_embedding_hnsw;
   ```
   Note: the Postgres container limit is 9 GB; 7 GB of maintenance memory plus 4 GB `shared_buffers` exceeds it. Raise the container limit to 14 GB for the window (`dc up -d postgres` with the override file `docker-compose.maint.yml`) and restore it afterwards.
5. Monitor `pg_stat_progress_create_index`. Expect tens of minutes at 2M vectors when the graph fits in memory; if the log shows the build spilling ("hnsw graph no longer fits into maintenance_work_mem"), it will take hours: stop, raise memory further or build at a quieter time.
6. Check: `\di+ chunk_embedding_hnsw` (valid, expected size ~6 GB at 2M); run `bb-cli eval run --split ci --stages retrieve --models active --provider cpu-int8` and compare recall@k with baseline.
7. Restore the Postgres limit; `dc start embed rerank`; `bb-cli gpu hold --release`; `bb-cli jobs resume --queue embed --queue analysis --queue gpu`.
8. Log duration and index size.

## 4. Base model or runtime change

Fine-tuned chain models (S1–S6) and the scorer are **not** deployed by hand: they come from the retrain loop and the promotion gate (`../07-evaluation-gold-set/continuous-learning.md`), and a wrong one is undone with runbook 15. This runbook covers what the loop does not: a new **base checkpoint** for a stage, the teacher's escalation to Qwen3-14B (`../00-system-architecture/model-serving.md`, escalation step 2), and bumps of llama.cpp, the `ort` crate / ONNX Runtime, or the PyTorch wheel. All of them change what a model outputs, so all go through eval first.

1. Download the file to the `models` volume; compute SHA-256; add repository, file name and hash to `deploy/models.lock`. The worker refuses any file whose hash is in neither `models.lock` nor the model registry.
2. Runtime bump: rebuild the affected image (`bb-llama-cuda` / `bb-llama-cpu` from the new llama.cpp tag, CUDA 12.x, architecture 61; `bb-worker` for `ort`; `bb-trainer` for PyTorch). Re-run the Phase 0 kernel test on the card: the ONNX Runtime CUDA provider and the PyTorch wheel must still ship sm_61 kernels (*unverified* per release). If not, keep the previous pin.
3. New base checkpoint for a stage: `bb-cli train <stage> --base <checkpoint>`; the result is an ordinary candidate and goes through the promotion gate (which needs owner approval in provisional mode or if a T1/T3/T4 tier would change). Teacher change: run teacher precision against clicks on a sample (07) before switching `[teacher] model`.
4. For `ort` or llama.cpp bumps: eval Gate B on the box (`../07-evaluation-gold-set/ci-gates.md`; `bb-cli eval run --split val --models active --provider gpu-fp32`, then `--provider cpu-int8` for the INT8 vs FP32 parity check, P4). Runs are pinned by per-stage `model_versions`, so a runtime bump is compared with the same model versions. Gate R for anything on the analysis path before release.
5. Record measured VRAM and throughput in `model-serving.md` (the 14B teacher leaves under 1 GB headroom; the scheduler guarantees nothing else holds the GPU in `teacher` mode, confirm with `nvidia-smi`).
6. Deploy as in runbook 1. Check `bb_model_active_info`, `bb_analysis_chain_batch_seconds{provider="cuda"}` moving in `inference` mode, and, for a teacher change, `bb_teacher_labels_total` after the next window.
7. Embedding model change is a different procedure (re-embed with a second column and index, `../01-foundation-data-model/migrations.md`) plus a new eval corpus.
8. Rollback: revert the config or image commit and redeploy; old files stay in `models/` and in `models.lock` until the next release.

## 5. Metal Archives block

Signs: 403, 429 or a Cloudflare challenge page; circuit breaker open (`bb_fetch_circuit_open{connector="ma"} = 1`).

1. **Do nothing to get around it.** No user-agent changes, no proxy rotation, no headless browser to pass a challenge. The breaker has already stopped requests.
2. Confirm scope: `bb-cli crawl status --connector ma` (last statuses, `source_domain.blocked_until`).
3. Check `https://www.metal-archives.com/robots.txt` by hand in a browser for changes; if the rules changed, update nothing by hand — the robots cache refreshes — but note it.
4. Leave the breaker's back-off to run: first block 24 h, then 72 h, then 7 days, doubling to a 30-day ceiling.
5. On the first successful probe after back-off, halve the request rate for 14 days (`source_domain.min_delay_ms` × 2).
6. If blocked three times in 30 days: set `source_domain.enabled = false` for the domain. Metal Archives becomes a user-tip-only source; the graph continues on MusicBrainz, Discogs and Wikidata (risk R-04). Record the decision.
7. Existing snapshots and claims from the source stay valid; band pages show the source's last-checked date, which will age.
8. Outreach to the site is out of scope for now (personal project, source plan); revisit if the project's status changes.

The same runbook applies to any other source, with its own back-off values from `../02-ingestion-connectors/sources/`.

## 6. Dead jobs

1. `bb-cli jobs dead` → list by `kind` with `last_error`.
2. Classify:
   | Pattern | Action |
   |---|---|
   | Upstream outage (5xx, timeouts) now over | `bb-cli jobs retry --kind <k> --since <t>` |
   | Permanent upstream answer (404, 410, robots denied) | leave dead; `bb-cli jobs purge --kind <k> --error-like '404'` after noting counts |
   | Handler bug (panic, deserialisation of an old payload version) | fix, deploy, then retry |
   | Poison input (one document crashes the parser) | keep one as a test fixture, purge the rest, fix |
   | `teacher.label` errors (teacher OOM, schema failures after retries) | check GPU mode and memory, `--ctx-size`; runbook 13; retry after fix. Run-time analysis is unaffected |
   | `analysis.run` errors from a model session (load failure, hash refused, provider error) | runbook 14 or 15; retry after fix |
   | `model.train` / `model.evaluate` failures | read the trainer log in the run directory; a failed candidate is simply not promoted. Retry with `bb-cli train <stage>` |
3. Never bulk-retry without reading the errors: a retry storm against a blocked source makes the block worse.
4. If the same `kind` keeps dying: pause its queue (`bb-cli jobs pause --queue <q>`) while investigating.
5. Log counts and cause.

## 7. Disk full

`maint.disk_guard` pauses the `fetch` queue at 90%. Budgets per volume are in `../01-foundation-data-model/compose-topology.md`.

1. `df -h /srv/blacklist/*` and `du -sh /srv/blacklist/*` → find the volume over budget.
2. By volume:
   | Volume | Action |
   |---|---|
   | `worker-tmp` | Delete finished dump downloads (`bb-cli import status` shows which imports are complete) |
   | `backup-staging` | Keep only the latest dump; confirm the last restic run succeeded first |
   | Docker | `docker image prune -a --filter until=720h`, `docker builder prune` |
   | `garage-data` | Run eviction now: `bb-cli snapshots evict --target-bytes <cap − 10%>` (never touches `pinned`); if pinned data alone approaches the cap, the cap must be raised or storage added |
   | `pgdata` | Check `job` bloat (`VACUUM (VERBOSE) job`), old `done` jobs, WAL (`max_wal_size`), stale replication slots (there should be none), orphaned `chunk` rows of evicted documents; consider the chunk-volume filter above 5M chunks |
   | `prom-data`, `loki-data` | Lower retention |
3. When under 80%: `bb-cli jobs resume --queue fetch`.
4. If a volume hit 100% and Postgres stopped: free space elsewhere first, start Postgres, let it recover; do not delete files under `pgdata` by hand.
5. Log cause and the growth rate, and adjust the budget table or alert if the growth is structural.

## 8. Emergency unpublish

Goal: a wrong or dangerous public rating disappears in under a minute. Authority: any reviewer for a single band (U1, U2, U4), admin for bulk or global.

**One band (admin console):** band page → "Withdraw assessment" → choose reason → confirm. Equivalent CLI:

```
bb-cli assessments withdraw --entity <id> --reason <wrong_subject|quote_invalid|legal|safety|privacy|tamper|system_fault> --note "<text>"
```

Effect: `assessment.status = withdrawn`; the partial unique index frees the "published" slot; the public API returns "No published assessment" for the band; a `review_action` and `audit_log` entry are written. Auto-publication for that entity is blocked until a reviewer clears the hold.

**Then, in order:**

1. Purge caches: the API's responses carry short `max-age`; if a CDN or DDoS proxy is in front (O-06), purge the band URL there. If prerendered pages exist (06), trigger re-render for the band.
2. If search engines matter for the case: the page now returns the neutral state; request removal of the cached copy through the search engines' tools.
3. Many bands: `bb-cli assessments withdraw --pipeline-version <v>` or `--ruleset-version <n>` or `--where "<sql predicate>" --dry-run` first, then without `--dry-run`.
4. Unknown scope (suspected tampering, U8): set `BB_API__PUBLIC_ASSESSMENTS=off` and `dc up -d api`. All ratings show "temporarily unavailable". Then runbook 12.
5. If the cause is a wrong entity merge: undo the merge (`bb-cli entities unmerge --log <entity_merge_log id>`), which re-points claims; re-score both entities.
6. Tell the person who reported it (if a dispute exists) what was done.
7. Incident note within 24 hours: what was public, for how long, cause, fix. Enter it in the transparency log (reason category only).

Republishing needs a fresh human review, whatever the tier.

## 9. Restore

Full and partial procedures and the drill are in [backup-dr.md](backup-dr.md). Short decision table:

| Situation | Go to |
|---|---|
| Host lost | "Full restore onto a new host" |
| Rows damaged | "Partial restores" → scratch database |
| Object missing | "Partial restores" → single object |
| Quarterly drill | "Restore drill" |

Before any restore into production: stop `worker` and `api`, take a dump of the current (damaged) state for forensics, and write down the target time.

## 10. Key rotation

| Secret | Steps |
|---|---|
| **Postgres role passwords** | `ALTER ROLE <r> PASSWORD '<new>'` as `bb_owner`; update sops file; `dc up -d` the services using that role. For zero downtime rotate one role at a time; `api` reconnects on restart (seconds) |
| **Garage keys** | Create a new key with the same bucket rights; update sops; restart `api`, `worker`, `backup`; delete the old key |
| **Third-party API tokens** (Discogs, Last.fm, Reddit, Bluesky) | Create new at the provider; update sops; restart `worker`; revoke old |
| **OIDC client secret** | Change in Authelia config and sops together; restart `idp` then `api` |
| **Session signing key** | Add new key as primary, keep old as secondary for 24 h (config supports two); after 24 h remove old. On suspected compromise: replace at once and drop the old key — all staff are logged out |
| **`contact_enc` data key** | Only with re-encryption: `bb-cli secrets reencrypt-contacts --old-key-file … --new-key-file …` in one transaction; then update sops. Never rotate by replacing the key alone |
| **restic repository password** | `restic key add` (new), verify a backup and a `restic check` with it, `restic key remove` (old); update sops and **both offline copies** |
| **age key (host)** | Generate new; `sops updatekeys` to re-encrypt the secrets file to new host key + owner offline key; install on host; destroy old; update offline copy A |
| **age key (owner offline)** | Same, replacing the offline recipient; update both offline copies |
| **SSH keys** | Add new to `authorized_keys`, test, remove old |
| **TLS** | Automatic (Caddy). Forced re-issue: delete the certificate from `caddy-data` and restart |

After a suspected compromise rotate **everything**, in this order: SSH, age keys, sops file contents (all passwords and tokens), session key, restic key; then verify the audit chain (runbook 12) and review `review_action` since the suspected time.

Scheduled rotation dates are tracked in `docs/ops-calendar.md`; yearly items are done together in one window.

## 11. GPU missing or driver branch changed

1. `nvidia-smi` on the host. If it fails after a kernel update: the 580 DKMS module did not build for the new kernel. Boot the previous kernel (kept by policy), hold the kernel package, investigate later.
2. If the driver branch is not 580: an upgrade slipped past the hold. Reinstall the 580 branch packages, re-apply the hold (`apt-mark hold` or equivalent), reboot. Branch 590+ does not support the 1080 Ti (ADR G-05).
3. Restart `worker` and check that the chain is back on the CUDA provider (runbook 14, step 4). At the next teacher window check `nvidia-smi` inside `teacher` and its `GET /health`.
4. Xid errors or the card falling off the bus repeatedly: check temperature, power, reseat; run with reduced power limit (`nvidia-smi -pl 200`). Persistent hardware failure → risk R-02 fallbacks: the chain stays on CPU INT8 (supported, slower); teacher labelling pauses; training moves to CPU overnight or pauses; replace the card (a newer card goes through Phase 0 checks and eval Gate B). No rented GPU or hosted API (OD-9).
5. While the GPU is down, run-time analysis **continues** on CPU INT8 (the `analysis` queue keeps moving, slower). Crawling, embedding, review and the public site are unaffected. Only the `gpu` queue (`teacher.label`, `model.train`, `model.evaluate`) accumulates, so models stop improving until the card is back.

## 12. Audit chain broken

`bb_audit_chain_ok = 0`: the recomputed hash chain does not match, or the local head does not descend from the last exported head.

1. Treat as a security incident until shown otherwise. Do not "fix" the table.
2. `bb-cli audit verify --verbose` → first broken `id`.
3. Compare with off-box journal exports: find the last exported head that verifies. Everything after it is suspect.
4. Rule out benign causes: a restore without journal replay; a manual SQL session as `bb_owner` (the only role that could modify the table; its use should itself be logged in the ops log).
5. If not explained: follow incident response in [security.md](security.md) — emergency unpublish with unknown scope (runbook 8, step 4), rotate secrets (runbook 10), compare `assessment` and `claim.review_*` rows with the last good backup plus journal, restore the audit table from backup + journal into place, re-verify.
6. Re-open the public ratings only after every published T1/T3/T4 assessment has a matching, verified publish entry in the restored chain.

## 13. Teacher container won't start

The teacher runs only in its window (default 01:00–07:00), started by the host service `bb-gpu-agent` when the worker's GPU scheduler sets the mode to `teacher` (`../01-foundation-data-model/compose-topology.md`). Run-time analysis does not depend on it.

1. `bb-cli gpu status` → `gpu_mode.desired` and `actual`, last switch, last error. If `desired = teacher` and `actual` lags: the agent did not act. `systemctl status bb-gpu-agent`; `journalctl -u bb-gpu-agent --since today`; `systemctl restart bb-gpu-agent` (it re-reads `gpu_mode` and applies the desired mode). The agent is the only thing that runs `docker compose` for these services; no container has the Docker socket, so do not "fix" this by mounting it.
2. `dc --profile teacher logs teacher`. Typical causes: model file missing or hash mismatch (restore from the external disk, verify against `models.lock`); CUDA out of memory (the worker did not release its CUDA sessions: check `gpu_mode.actual` and that the worker logged the switch to CPU; restart `worker`); driver problem (runbook 11).
3. Try by hand: `bb-cli gpu mode teacher --now` (writes `desired`; the agent starts the container), then `GET /health` on `teacher`. As a last resort, on the host: `docker compose --profile teacher up -d teacher`, then set `gpu_mode.actual` by restarting the agent so the worker sees the change.
4. If it cannot be fixed before the window closes: nothing to do for tonight. The scheduler returns to `inference` at the window end; the teacher quota is simply missed. Several missed nights slow the reference loop and drift detection (07), nothing else.
5. Log cause and nights missed.

## 14. ORT CUDA provider unavailable (chain on CPU)

Signs: `ChainOnCpu` alert, worker `/readyz` "degraded", `bb_analysis_chain_batch_seconds{provider="cpu"}` in `inference` mode.

1. This is a **supported fallback**, not an outage: the chain runs INT8 on the CPU (estimate: well under a minute per band). Check that `analysis` queue age is acceptable (`AnalysisQueueOld` not firing).
2. `bb-cli gpu status`: is the mode really `inference`? If `teacher` or `training`, CPU is expected.
3. Worker log at start-up: CUDA provider registration error. Usual causes: driver/CUDA mismatch after an update (runbook 11), a new `bb-worker` image whose ONNX Runtime build lacks sm_61 kernels (roll back the image, runbook 2), or GPU memory still held by a `teacher`/`trainer` container that did not stop (`nvidia-smi`; `dc stop teacher`; `dc rm -f trainer`).
4. After a fix: `dc restart worker`; check `provider="cuda"` series moving and `/readyz` healthy.
5. If CUDA cannot be restored for a while: set `[inference] provider = "cpu"` to silence the alert. Results do not change in kind; the INT8 parity gate (P4) bounds the difference.

## 15. Model rollback

1. `bb-cli model list --stage <stage>` → versions with status (`active`, `retired`, `rejected`, `candidate`) and promotion dates.
2. `bb-cli model activate <version>` (a `retired` version; its artefacts are still under `models/<stage>/<version>/` in the object store). This changes `status` in one transaction, writes `model.activate` to the audit log and sends `NOTIFY model_promoted`; the worker reloads.
3. If artefacts are missing (object-store loss): restore `models/` from backup (backup-dr.md); the worker refuses files whose hash does not match the registry.
4. Re-extraction follows as for a promotion (`maint.reextract_plan`, priority 15); resulting tier changes are recorded as `method_change`. Reviewed claims and reviewed tiers are not changed.
5. Log the version pair and the reason.

## 16. Bad promotion

A promoted model passed the gate but its results look wrong (owner notices on the results map, a dispute points at new claims, or many `method_change` entries move in one direction).

1. Stop the spread: `bb-cli jobs pause --kind analysis.run --trigger version_change` (re-extraction of other bands stops; new-evidence runs continue).
2. Roll back the stage (runbook 15).
3. Find affected results: history entries with `change_cause = method_change` since the promotion (`bb-cli history --cause method_change --since <t>`). Re-extraction under the rolled-back model restores them, again as `method_change`. A public T3/T4 that is clearly wrong meanwhile: emergency unpublish (runbook 8, criterion U9).
4. Keep the bad candidate's gate report and add the failing bands to the reference set by reviewing them, so the next candidate is tested against exactly this failure.
5. Ask whether the gate should have caught it (07): add a check or tighten a threshold, through a reviewed change.
6. Resume the paused jobs. Log.

## 17. Drift alert

1. Open the Learning dashboard: which stage, which language, since when. Look at `bb_drift_s1_positive_rate_fresh` and fetch volume by connector: a new source or a newly enabled connector explains most jumps.
2. If explained by a new source or language: no model action. Let the teacher's coverage and fresh streams label it; the next weekly retrain absorbs it. Optionally raise the fresh-stream share for a week (`[teacher.sampling]`).
3. If unexplained: sample 20 drifted chunks (`bb-cli teacher sample --drifted --stage <s> --limit 20`) and read them. Coded language → lexicon proposal (05). Teacher regression (check `TeacherQuoteMismatch`, `TeacherPrecisionLow`) → model-serving escalation step 2.
4. Retrain on demand if the slice is large: `bb-cli train <stage>`. The candidate goes through the gate as usual.
5. Log.

## 18. Review backlog trigger

`ReviewLoadTrigger` and the console banner (G-16): backlog over 200 items or older than 30 days for two consecutive weeks.

1. Look at the review load panel (05): what is the backlog made of (unreviewed T3/T4, spot checks, model approvals)?
2. The decision is the **owner's**. Options (from `../07-evaluation-gold-set/continuous-learning.md`): fewer spot checks (`[review.spot_checks]` counts down); auto-approve promotions that change ≤ N tiers; a narrower backfill (lower `crawl_priority` threshold for new bands, 02); a second reviewer (05, R-05 then applies).
3. Make the chosen change as a reviewed config change; record it with `bb-cli audit note`.
4. Nothing is changed automatically.
