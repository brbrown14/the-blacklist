# Backup and disaster recovery

## Objectives

| Objective | Value | Meaning |
|---|---|---|
| **RPO** (data loss tolerated) | **24 hours** for the database and objects; **1 hour** for the audit chain head and review decisions (see "Hourly journal") | A total loss of the machine loses at most a day of crawling and analysis, which can be re-run, and at most an hour of human decisions |
| **RTO stage 1** | **8 hours** from having replacement hardware and network | Public site serving published assessments read-only, with snapshots of cited pages available |
| **RTO stage 2** | **48 hours** | Admin console, crawling and CPU pipeline running, **including run-time analysis** on the CPU (the chain runs INT8 on CPU, G-15), once the active model artefacts are restored |
| **RTO stage 3** | **7 days** | GPU modes running: chain on the GPU, overnight teacher, training (needs a Pascal-compatible driver set-up or a different GPU plus re-validation through eval Gate B) |
| Backup verification | Every backup: automatic checks. **Quarterly: full restore drill.** | |

Stage 1 can run on any rented server with no GPU. That is a deliberate property: published state lives in Postgres plus pinned snapshots, and the public path needs no model. Stage 2 also needs no GPU: since G-15 analysis runs on the CPU, so only the teacher and training wait for stage 3.

## What is backed up

| Item | Source | Method | Frequency | In restic |
|---|---|---|---|---|
| Postgres, all databases except `bb_eval` | `postgres` | `pg_dump -Fd -j 2 -Z zstd` as role `bb_backup` into `backup-staging/pg/<date>/` | nightly 03:15 UTC | yes |
| Postgres globals (roles, without passwords from the secrets file) | `postgres` | `pg_dumpall --globals-only` | nightly | yes |
| **Pinned snapshots** (cited by any claim) | Garage bucket `snapshots` | `rclone sync` of keys listed by `SELECT snapshot_key FROM source_doc WHERE pinned` into staging; content-addressed, so the sync is incremental | nightly | **yes, always** |
| Unpinned snapshots | Garage | same, for objects fetched in the last 90 days | nightly | yes, while the off-box repository is under its size budget; first thing dropped if not |
| `exports` bucket (eval runs, corpora, reports, reference-set exports) | Garage | `rclone sync` | weekly | yes |
| **Model registry artefacts** (`models` bucket: `models/<stage>/<version>/` ONNX FP32 + INT8, calibration, metrics, data manifest) | Garage | `rclone sync` of the bucket as kept by the retention rule in 01 (`maint.model_prune`): the `active` version and the last 3 `retired` per stage (for rollback), plus `candidate` / `awaiting_approval` versions; `rejected` candidates' artefacts are deleted after 30 days (their reports stay in `model_version`). Budget ~100 GB. Content does not change once written | nightly | **yes, always** (trained models cannot be re-downloaded; retraining needs the GPU, the same labels and days of work, and would not give the same version) |
| **Training and reference data**: `model_version`, `train_label`, `weak_label` tables, and the reference set (exported from `review_action`, with its fixed group-to-split assignment) | Postgres; `exports` | in the nightly dump; `review_action` also in the hourly journal | nightly / hourly | yes |
| Hourly journal | Postgres | see below | hourly | yes (separate small repository path) |
| Configuration | repository checkout at the deployed tag, `deploy/release.lock`, `models.lock`, `config/secrets.enc.yaml` | file copy | nightly | yes |
| Authelia state | `idp-config`, `idp-data` | file copy | nightly | yes |
| Grafana | dashboards are in git; `grafana-data` not backed up | — | — | no |
| Prometheus, Loki data | — | not backed up | — | no |
| Third-party base weights (Qwen3 teacher GGUF, xlm-roberta / mDeBERTa base checkpoints, opus-mt, bge-m3, reranker) | `models` volume | not in restic (tens of GB, re-downloadable); **hash-locked** in `deploy/models.lock` (which is backed up), so a re-download is verified byte-for-byte; a copy on a local external disk in case an upstream file disappears | on change | no |
| Eval cassettes, `TEST_RUNS.md` | private repository | git remote + included via `exports` | on push | partly |
| MusicBrainz / Discogs / Wikidata dump downloads | `worker-tmp` | not backed up (re-downloadable) | — | no |

`pg_dump` and not physical backup: the database is expected to stay under 100 GB, a logical dump restores into any Postgres 16+ and across a major upgrade, and RPO 24 h does not need WAL archiving. If the database outgrows a nightly dump window (more than about 1 hour), move to pgBackRest with WAL archiving (O-02).

The embedding column is the bulk of the dump. It is included: re-embedding 2M chunks on the CPU takes days, which would break RTO stage 2.

### Hourly journal

Human decisions are the data that cannot be recomputed. Since G-16 they are also the models' only ground truth (the reference set), which is one more reason for the hourly RPO. Once an hour a small job (`maint.journal_export`, run by the worker, uploaded by the backup container's timer) writes to the off-box repository:

- all `review_action`, `audit_log`, `dispute`, `tip`, `staff_user` rows and `claim.review_*` / `assessment` status changes since the previous export, as JSONL;
- the current audit chain head: `(id, hash, at)`.

The audit head stored off-box is also the tamper check: the hourly verifier recomputes the chain locally and compares with the last exported head (`bb_audit_chain_ok`). An attacker who rewrites `audit_log` on the host cannot rewrite the exported heads.

## Off-box repository

- **Tool**: restic. Client-side encryption, deduplication, append-friendly.
- **Target (OD-2, decided for personal mode)**: an **external USB drive** mounted on the host at `/mnt/blacklist-backup`; restic uses it as a local repository. The backup job fails loudly, with an alert, if the drive is not mounted, and never writes to the mount point on the internal disk. Limits accepted for now: the drive sits next to the machine, so it does not protect against fire or theft, and a compromised host can delete it. Keep the age key and restic password somewhere other than this drive. For a public deployment the requirement returns to an S3-compatible bucket or SSH host in a different physical location and under a different account, with versioning or object lock.
- **Credentials on the host are append-only** where the backend supports it (restic `rest-server --append-only`, or bucket policy without delete). `forget --prune` then runs from the owner's workstation monthly instead of from the host (*unverified* for the eventual backend). A local USB repository cannot be append-only, so in personal mode pruning runs on the host and the residual risk is accepted.
- **Retention**: 7 daily, 4 weekly, 6 monthly (as in `../00-system-architecture/data-flow.md`). Journal: 14 days of hourly, then merged into the dailies.
- **Size estimate**: database dump 30–60 GB compressed; pinned snapshots tens of GB growing slowly; recent unpinned up to a few hundred GB. Budget the repository at 500 GB and alert at 80%.
- **Bandwidth**: the first upload is large; nightly increments are small because snapshots are content-addressed and `pg_dump` directory format changes mostly in the large tables. restic's dedup works poorly across compressed dump files, so the dump is compressed with `zstd --rsyncable`-like settings where available, or stored uncompressed and left to restic's own compression (decide in Phase 0 by measuring both).

## Keys and custody

| Secret | Needed for | Copies |
|---|---|---|
| restic repository password | Reading any backup | sops file (encrypted to the age keys); offline copy A; offline copy B |
| age private key (host) | Decrypting `secrets.enc.yaml` | host `/etc/blacklist/age.key`; offline copy A |
| age private key (owner, offline recipient) | Same file, if the host key is lost | offline copy A; offline copy B |
| Backend credentials | Reaching the repository | sops file; the backend's own account recovery |
| `contact_enc` data key | Reading dispute contacts after a restore | sops file only (if lost, contacts are unreadable; acceptable) |

Offline copy A and B are on separate media (for example a hardware token or printed paper key plus an encrypted USB stick), in two different places, neither in the same room as the machine. **A restore drill must be done using only what the offline copies and the off-box repository provide**, otherwise it does not prove recovery from loss of the host.

## Backup job

Runs as the `backup` Compose service (profile `tools`) started by a host systemd timer; see the sequence diagram in [architecture.md](architecture.md).

| Step | Check | On failure |
|---|---|---|
| Free space in `backup-staging` ≥ 1.5 × last dump size | — | abort, alert |
| `pg_dump` | exit code; `pg_restore --list` reads the archive; row-count file for 10 key tables written alongside | abort, alert |
| Snapshot sync | every pinned key present in staging; 1% random sample re-hashed against `content_hash` | alert, continue |
| `restic backup` | exit code; snapshot ID recorded | abort, alert |
| `restic check` (metadata) nightly; `restic check --read-data-subset=5%` weekly | — | alert |
| Metrics | textfile: success timestamp, duration, sizes | — |
| Clean staging | keep the latest dump locally for fast restores | — |

Resource limits: 1 GB RAM, 2 CPUs, `ionice`/`nice` low priority, started at 03:15 UTC when public traffic is lowest. The `analysis` and `gpu` queues are not paused (the teacher window overlaps; the backup is I/O, not GPU).

## Restore procedures

### Full restore onto a new host (stage 1 → 3)

1. Install the OS, Docker, Compose; create `/srv/blacklist`. (For stage 3: driver 580, nvidia-container-toolkit.)
2. From offline copy: age key to `/etc/blacklist/age.key`; restic password.
3. `restic restore latest --target /srv/blacklist/restore` (config, dump, objects, Authelia state).
4. Check out the repository at the tag in `release.lock`; place `secrets.enc.yaml`.
5. Start `postgres` and `objstore` only. Bootstrap Garage (layout, bucket, keys) with the script from 01.
6. `pg_restore -j 4` globals then the dump. Run `bb-cli db verify` (migration version matches the tag; row counts match the row-count file).
7. Load objects into Garage with `rclone copy`, including the `models` bucket. Run `bb-cli snapshots verify --pinned` (every pinned `snapshot_key` exists and hashes correctly) and `bb-cli model verify` (every `active` and `retired` version's artefacts exist and match their registry hash).
8. Apply the hourly journal entries newer than the dump: `bb-cli journal replay --from <dump time>` (idempotent upserts of review decisions; audit rows appended in order; chain verified against the exported head).
9. Start `api` and `caddy` with the worker stopped. Point DNS at the new host. **Stage 1 reached.**
10. Restore third-party base weights from the external disk or re-download; verify against `models.lock`. Start `idp`, `embed`, `rerank` and `worker` with `BB_WORKER__QUEUES=fetch,cpu,embed,analysis,maint` and `[inference] provider = "cpu"`; run eval Gate A before enabling `analysis` (`bb-cli eval run --split ci --models active --provider cpu-int8`; per-stage `model_versions` must equal the registry's active versions). **Stage 2.**
11. On a host with a working GPU: driver 580 and nvidia-container-toolkit; run the Phase 0 kernel test; set the provider back to automatic and enable the `gpu` queue. There is no run-time LLM service to start: the `teacher` container is started only by `bb-gpu-agent` in its window, and `trainer` only for a training job. Run Gate B (`bb-cli eval run --split val --models active --provider gpu-fp32`) before the first promotion on the new host. Start `bb-gpu-agent` (systemd) only after this. **Stage 3.**
12. Rebuild the HNSW index if `pg_restore` timing shows it was the slow step (it is rebuilt by the restore; see the HNSW runbook for memory settings).

### Partial restores

| Case | Procedure |
|---|---|
| One table or a few rows damaged (bad migration, operator error) | Restore the dump into a scratch database on the same server (`bb_restore`), copy rows across with SQL, record the action in `audit_log` |
| A snapshot object missing or corrupt | `restic restore --include <key>`; re-put; scrub |
| Garage metadata lost | Re-create the bucket, reload from the last backup; objects are content-addressed, so reloading is idempotent |
| Wrong publish discovered | Not a restore: use "Emergency unpublish" in [runbooks.md](runbooks.md) |

## Restore drill (quarterly, and at Phase 0 and Phase 7)

Target environment: a scratch Compose project (`-p bbdrill`) on the same host with its own volumes, or a rented VM for the annual off-host drill.

| # | Step | Pass criterion |
|---|---|---|
| 1 | Fetch secrets from offline copy only | Repository opens |
| 2 | Restore latest snapshot | Completes; time recorded |
| 3 | `pg_restore` into the scratch Postgres | Completes; time recorded; row counts match |
| 4 | Load pinned snapshots into scratch Garage; verify | 100% of pinned keys present and hashing correctly |
| 5 | Replay journal | Chain head equals the last exported head |
| 6 | Start `api` against the scratch stack | 20 fixed band pages return the same published tier, summary, claim IDs and tier history as production |
| 6a | Start a scratch `worker` (CPU) | Active model of every stage loads with a matching hash; one canary `analysis.run --dry-run` reproduces production's claims |
| 7 | Open 10 cited snapshots through the admin view | All render |
| 8 | Record durations, write `bb_backup_restore_drill_timestamp_seconds`, file a note in `docs/drills/` | Stage 1 time ≤ 8 h |
| 9 | Tear down the scratch project | Volumes removed |

The annual drill is done **on different hardware** to prove the procedure does not depend on anything left on the host.

## Failure scenarios

| Scenario | Loss | Recovery |
|---|---|---|
| SSD failure or theft (R-10) | Up to 24 h of machine work, up to 1 h of decisions | Full restore; disk encryption keeps the stolen data unreadable |
| Ransomware or root compromise | As above, if the off-box repository is append-only | Rebuild from clean media; rotate every secret; restore; verify audit chain against exported heads from before the compromise |
| Accidental `DROP` or bad migration | Since the pre-deploy backup | Partial restore; every deploy takes a dump first |
| Off-box provider loss | No data loss; no backup until replaced | Local staging copy still exists; pick a new target, re-upload |
| Loss of the age key and all offline copies | **Unrecoverable** backups | Prevented by two offline copies in two places; checked at each drill |
| GPU or driver failure | No data loss; analysis continues on CPU INT8; teacher labelling and training stop | Public site unaffected; R-02 fallbacks (runbook 11) |
| `models` bucket lost or corrupted | No data loss if backed up; until restored, the worker refuses to analyse (no active model files) | Restore `models/` from restic; `bb-cli model verify`. Without a backup: retrain every stage from `train_label` + reference set (days, and the versions differ, so every result gets a `method_change` entry) |
| Garage bug corrupting objects | Detected by the weekly scrub | Restore affected objects; fallback store is a plain directory (ADR G-03) |

## Data that is deliberately not recoverable

Prometheus history, Loki logs, unpinned snapshots older than 90 days, dump downloads. Their loss costs convenience, not correctness.
