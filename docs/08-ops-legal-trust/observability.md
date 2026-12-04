# Observability

Prometheus scrapes every service; Grafana shows dashboards and sends alerts; logs go to stdout as JSON and, with the `obs-logs` profile, to Loki. Traces are optional (OTLP endpoint in config) and off by default.

## Metric conventions

- Names: `bb_<area>_<name>_<unit>`; counters end in `_total`; durations are histograms in seconds; sizes in bytes. Gauges without a natural unit (queue depth) carry none, as in `bb_job_ready`.
- **Label rules**: low cardinality only. Allowed label values come from fixed sets: `queue`, `kind`, `connector`, `stage`, `tier`, `status`, `route` (the route template, never the path), `model`, `lang` (top 15 + `other`), `domain_class` (the connector name or `other`; **never the raw domain** except for the fixed set of configured API hosts). Never an entity ID, URL, user, e-mail or IP address.
- Histogram buckets: HTTP `0.005 … 5` s; jobs `0.1 … 900` s; chain batches `0.005 … 30` s; teacher calls `0.5 … 300` s.

## Catalogue

### Queue and worker (emitted by `bb-db::queue`, `bb-worker`; names fixed in `../01-foundation-data-model/job-queue.md`)

| Metric | Type | Labels |
|---|---|---|
| `bb_job_ready` | gauge | queue |
| `bb_job_running` | gauge | queue |
| `bb_job_oldest_ready_seconds` | gauge | queue |
| `bb_job_duration_seconds` | histogram | kind |
| `bb_job_retries_total` | counter | kind |
| `bb_job_dead_total` | counter | kind |
| `bb_worker_consumer_idle_seconds_total` | counter | queue |
| `bb_worker_lease_expired_total` | counter | queue |

### Ingestion (02)

| Metric | Type | Labels |
|---|---|---|
| `bb_fetch_requests_total` | counter | connector, status_class (`2xx`,`3xx`,`4xx`,`5xx`,`error`) |
| `bb_fetch_duration_seconds` | histogram | connector |
| `bb_fetch_bytes_total` | counter | connector |
| `bb_fetch_robots_denied_total` | counter | connector |
| `bb_fetch_ssrf_blocked_total` | counter | reason |
| `bb_fetch_rate_limit_wait_seconds_total` | counter | connector |
| `bb_fetch_not_modified_total` | counter | connector |
| `bb_fetch_circuit_open` | gauge (0/1) | connector |
| `bb_fetch_blocked_responses_total` | counter | connector, kind (`403`,`429`,`challenge`) |
| `bb_crawl_frontier_size` | gauge | connector |
| `bb_crawl_due_overdue` | gauge | connector |
| `bb_snapshot_stored_bytes` | gauge | pinned (`true`,`false`) |
| `bb_snapshot_evicted_total` | counter | — |
| `bb_snapshot_scrub_mismatch_total` | counter | — |
| `bb_import_records_total` | counter | connector, kind |

### Processing (03)

| Metric | Type | Labels |
|---|---|---|
| `bb_parse_docs_total` | counter | connector, status |
| `bb_chunk_created_total` | counter | lang |
| `bb_embed_chunks_total` | counter | — |
| `bb_embed_backlog_chunks` | gauge | — |
| `bb_embed_duration_seconds` | histogram | — (per batch) |
| `bb_er_decisions_total` | counter | decision (`auto_merge`,`queued`,`distinct`) |
| `bb_er_merge_queue_pending` | gauge | — |
| `bb_mention_tagged_total` | counter | — |

### Analysis (04) — run-time chain

Names and labels as fixed in `../04-analysis-engine/architecture.md` (Metrics); repeated here so the alert rules have one reference.

| Metric | Type | Labels |
|---|---|---|
| `bb_analysis_runs_total` | counter | outcome (`done`,`short_circuit`,`failed`), trigger (`new_evidence`,`scheduled`,`version_change`,`cross_reference`,`request`, …) |
| `bb_analysis_run_duration_seconds` | histogram | stage (`retrieve`,`rerank`,`s1` … `s6`) — **per-stage chain latency** |
| `bb_analysis_chain_batch_seconds` | histogram | stage (`s1` … `s6`), provider (`cuda`,`cpu`) — throughput per stage and **which execution provider** ran it |
| `bb_analysis_candidates` | histogram | stage (`universe`,`fused`,`kept`,`gated_in`,`new_chunks`) |
| `bb_analysis_claims_total` | counter | stage (`spans`,`type_none`,`subject_no`,`supported`,`unsupported`,`wrong_subject`,`unclear`,`deduplicated`) |
| `bb_analysis_quote_invariant_failed_total` | counter | — (must stay 0) |
| `bb_analysis_injection_suspect_total` | counter | — |
| `bb_analysis_bands_per_day` | gauge (rolling 24 h) | — |
| `bb_score_duration_seconds` | histogram | mode (`rules-only`,`model`) |
| `bb_score_rule_fired_total` | counter | rule |
| `bb_score_model_rule_disagreement_total` | counter | — |
| `bb_assessment_transitions_total` | counter | from, to |
| `bb_summary_total` | counter | outcome (`built`,`copied`,`validator_failed`) |
| `bb_temporal_dormant_entities` | gauge | — |
| `bb_rerank_duration_seconds` | histogram | — |
| `bb_model_load_refused_total` | counter | stage (a model file whose hash is in neither `models.lock` nor the registry) |
| `bb_model_active_info` | gauge (1) | stage (`s1` … `s6`, `scorer`), version (the active `model_version`; low cardinality, one series per stage) |

### GPU modes, teacher, training and promotion (00 model-serving, 07 continuous learning)

| Metric | Type | Labels |
|---|---|---|
| `bb_gpu_mode` | gauge (1 for the current mode) | mode (`inference`,`teacher`,`training`) — from `../01-foundation-data-model/job-queue.md` |
| `bb_gpu_mode_switches_total` | counter | — |
| `bb_gpu_mode_seconds_total` | counter | mode |
| `bb_gpu_agent_switch_failed_total` | counter | to_mode (`bb-gpu-agent` could not start or stop `teacher` / `trainer`) |
| `bb_teacher_labels_total` | counter | stage, status (`kept`,`negative`,`discarded`) — **teacher labels per night** is its daily increase |
| `bb_teacher_quote_mismatch_ratio` | gauge (last night) | — (verification.md monitoring) |
| `bb_teacher_quote_repaired_ratio` | gauge (last night) | — |
| `bb_teacher_precision_vs_clicks` | gauge (weekly) | stage |
| `bb_train_runs_total` | counter | stage, outcome (`candidate`,`failed`,`timeout`) |
| `bb_model_promotions_total` | counter | stage, outcome (`auto`,`approved`,`rejected`,`gate_failed`,`rollback`) — **promotion events** |
| `bb_model_awaiting_approval` | gauge | — |
| `bb_drift_student_teacher_agreement` | gauge (nightly) | stage, lang (top 15 + `other`) |
| `bb_drift_s1_positive_rate_fresh` | gauge (daily) | — |
| `bb_model_weeks_since_promotion` | gauge | stage |
| `bb_models_bucket_bytes` | gauge | — (`models` bucket size after `maint.model_prune`; budget ~100 GB, 01) |
| `bb_reference_set_items` | gauge | split (`train`,`val`,`test`), level (`claim`,`band`,`pair`); plus `bb_gate_mode{mode}` (1 for `provisional` or `reviewed`) |

Plus llama-server's own metrics from `teacher` (`--metrics`) while the teacher window is open, and from `embed` / `rerank` always: tokens per second, slots busy. Exact metric names depend on the pinned tag (*unverified*). Tokens per second is a teacher health signal only; it no longer says anything about run-time analysis.

### Review (05)

| Metric | Type | Labels |
|---|---|---|
| `bb_review_queue_pending` | gauge | queue (`assessment`,`merge`,`dispute`,`tip`,`spot_check`,`model_update`,`dormant_ties`) |
| `bb_review_queue_oldest_seconds` | gauge | queue |
| `bb_review_actions_total` | counter | action |
| `bb_review_draft_rejected_total` | counter | tier (rejected T3/T4 drafts: the production false-positive signal for 07) |
| `bb_review_load_clicks` | gauge (last full week) | — (G-16 review load, as on the console panel) |
| `bb_review_load_minutes` | gauge (last full week, estimate) | — |
| `bb_review_backlog_items` | gauge | — (unreviewed T3/T4 + pending spot checks + pending model approvals) |
| `bb_review_backlog_oldest_seconds` | gauge | — |
| `bb_review_backlog_over_limit_weeks` | gauge | — (consecutive weekly checks over the G-16 limit) |
| `bb_spot_checks_answered_total` | counter | stream |
| `bb_dispute_open` | gauge | — |
| `bb_dispute_sla_remaining_seconds_min` | gauge | — |
| `bb_dispute_sla_breached_total` | counter | — |
| `bb_auth_login_total` | counter | result |
| `bb_audit_chain_ok` | gauge (0/1) | — (set by the hourly verifier) |
| `bb_audit_head_export_timestamp_seconds` | gauge | — |

### Public API and web (06)

| Metric | Type | Labels |
|---|---|---|
| `bb_http_requests_total` | counter | surface (`public`,`admin`), route, method, status |
| `bb_http_request_duration_seconds` | histogram | surface, route |
| `bb_http_rate_limited_total` | counter | route |
| `bb_http_captcha_total` | counter | result |
| `bb_public_analysis_requests_total` | counter | result (`accepted`,`duplicate`,`quota`) |
| `bb_public_search_empty_total` | counter | — |
| `bb_assessment_published` | gauge | tier |
| `bb_assessment_withdrawn_total` | counter | reason |

### Platform

| Source | What |
|---|---|
| node-exporter | CPU, memory, disk space and I/O per mount under `/srv/blacklist`, network, temperature; textfile collector for backup metrics |
| postgres-exporter + `pg_stat_statements` | connections, transaction rate, replication not used, table and index sizes, dead tuples (notably `job`), slow statements, cache hit ratio |
| nvidia-exporter | GPU utilisation, memory used, temperature, power, Xid errors; read together with `bb_gpu_mode` (which container holds the card) |
| Caddy | request counts, TLS handshake errors, certificate expiry |
| Garage | disk usage, request errors (admin metrics endpoint; *unverified* exact names) |
| Backup (textfile) | `bb_backup_last_success_timestamp_seconds`, `bb_backup_duration_seconds`, `bb_backup_size_bytes{part}`, `bb_backup_restore_drill_timestamp_seconds` |
| Host checks (textfile, cron) | `bb_host_nvidia_smi_ok`, `bb_host_driver_branch` (label `branch`), `bb_host_time_offset_seconds` |

## Dashboards

Stored as JSON under `deploy/grafana/dashboards/`, provisioned read-only.

| Dashboard | Main panels |
|---|---|
| **Overview** | Site up, request rate and p95, queue depths, bands analysed today, review queue ages and review load, disk, GPU mode and temperature, last backup age, open alerts |
| **Pipeline** | Jobs by queue and kind, durations, retries, dead jobs, oldest ready per queue, end-to-end flow rates (fetched → parsed → chunked → embedded → analysed) |
| **Crawl** | Requests by connector and status class, robots denials, blocked responses, circuit state, rate-limit wait, frontier and overdue, bytes |
| **Inference** | Per-stage chain latency and batch throughput (S1–S6) split by execution provider (`cuda` / `cpu`), share of runs on CPU, runs by trigger (`new_evidence`, `version_change`, …), gate pass-through (S1 gated-in, S3 `none`, S4 `no`), verdict mix and `unclear` share, quote-invariant failures (must be 0), active model version per stage, GPU mode timeline, GPU memory and temperature, embed backlog, rerank time |
| **Learning** | Teacher labels per night by stage and status, teacher quote mismatch / repair ratios, teacher precision against clicks, training runs, candidates and promotion events by outcome, models awaiting approval, gate mode (provisional / reviewed), reference set size, student–teacher agreement per stage and language (drift), S1 positive rate on fresh chunks, weeks since last promotion |
| **Quality signals** | Tier mix of new drafts, rule firings, reviewer rejection rate of T3/T4 drafts, summary validator failures, claims per band, history entries by `change_cause` (a spike of `method_change` follows a promotion); week-over-week change |
| **Review** | Queue sizes and ages, actions per day, review load (clicks, minutes, backlog, weeks over the G-16 limit), spot checks answered, dormant entities, dispute SLA countdown, logins |
| **Public API** | Rate, errors, latency by route, rate-limited, captcha outcomes, analysis requests |
| **Postgres** | Connections, slow statements, table sizes, bloat of `job`, kNN latency (statement group), cache hit |
| **Host** | CPU by container, memory against limits, disk by volume against the budgets in 01, temperatures |
| **Backups** | Age, size, duration, last drill |

## Alerts

Severity: **page** = push/SMS to the owner now; **mail** = e-mail, look within a day. `for` is how long the condition must hold.

| Alert | Condition | For | Severity |
|---|---|---|---|
| SiteDown (external) | Off-box heartbeat fails for the public `/healthz` | 3 min | page |
| ApiErrors | 5xx share of `bb_http_requests_total{surface="public"}` > 2% | 10 min | page |
| ApiSlow | p95 of public band-page route > 0.5 s | 15 min | mail |
| CertExpiry | certificate expires in < 14 days | 1 h | mail |
| PostgresDown | exporter cannot connect | 2 min | page |
| PostgresConnections | connections > 50 of 60 | 10 min | mail |
| DiskWarn / DiskCrit | any `/srv/blacklist` mount > 75% / > 90% | 15 min | mail / page |
| SnapshotCap | `bb_snapshot_stored_bytes` total > 0.95 TB | 1 h | mail |
| BackupStale | `time() − bb_backup_last_success_timestamp_seconds` > 30 h | — | page |
| RestoreDrillStale | last drill older than 100 days | — | mail |
| AuditChainBroken | `bb_audit_chain_ok == 0` | — | **page** |
| AuditHeadExportStale | head export older than 3 h | — | mail |
| DeadJobs | increase of `bb_job_dead_total` > 0 in 1 h | — | mail |
| QueueStuck | `bb_job_oldest_ready_seconds{queue=~"cpu|embed|fetch"}` > 6 h while `bb_job_running == 0` | 30 min | mail |
| AnalysisQueueOld | `bb_job_oldest_ready_seconds{queue="analysis"}` > 2 h (analysis is seconds per band and never waits for the GPU, so age here means the worker or a model is broken) | 30 min | mail |
| AnalysisDemandOld | oldest `analysis` job with priority ≥ 70 (public or reviewer request) older than 1 h | — | mail |
| GpuQueueOld | `bb_job_oldest_ready_seconds{queue="gpu"}` > 36 h (teacher, training and evaluation jobs not progressing across a whole night) | — | mail |
| ModelServerDown | `embed` or `rerank` health check failing; or `teacher` failing while `bb_gpu_mode{mode="teacher"} == 1` | 15 min | mail |
| ChainOnCpu | share of `bb_analysis_chain_batch_seconds_count{provider="cpu"}` > 90% while `bb_gpu_mode{mode="inference"} == 1` (CUDA provider unavailable, silent fallback) | 1 h | mail |
| GpuModeStuck | `bb_gpu_mode{mode=~"teacher|training"} == 1` for longer than the window plus `training_max_minutes`, or `bb_gpu_agent_switch_failed_total` increases | — | mail |
| ModelHashRefused | any increase of `bb_model_load_refused_total` (hash in neither `models.lock` nor the registry) | — | page |
| GpuMissing | `bb_host_nvidia_smi_ok == 0` | 5 min | page |
| DriverBranchChanged | `bb_host_driver_branch{branch!="580"}` present | — | page |
| GpuHot | GPU temperature > 85 °C | 10 min | mail |
| GpuXid | any Xid error | — | mail |
| ThroughputLow | `bb_analysis_bands_per_day` < 300 while the **`analysis`** queue is non-empty (R-06 is closed by G-15; this now means the chain is broken or stuck on a slow provider, not that the GPU is too small) | 24 h | mail |
| QuoteInvariantFailed | any increase of `bb_analysis_quote_invariant_failed_total` (span decoding bug) | — | mail |
| UnclearShare | `unclear / verified` > 30% over 24 h (verification.md) | 24 h | mail |
| WrongSubjectCluster | ≥ 3 `wrong_subject` for one entity in a run (raised as an event; the entity is flagged for 03 review) | — | mail |
| TeacherQuoteMismatch | `bb_teacher_quote_mismatch_ratio` > 15% or `bb_teacher_quote_repaired_ratio` > 20% for a night (teacher prompt or model regression) | — | mail |
| TeacherNoLabels | daily increase of `bb_teacher_labels_total` = 0 on a night with a teacher window | — | mail |
| TeacherPrecisionLow | `bb_teacher_precision_vs_clicks{stage=~"s3|s5"}` < 0.85 (escalation step 2 in model-serving.md) | — | mail |
| DriftAgreement | student–teacher agreement for a stage drops > 5 points vs its 4-week median, or a language with ≥ 50 samples drops > 10 points | — | mail |
| DriftS1Rate | S1 positive rate on fresh chunks doubles or halves vs its 4-week median | 24 h | mail |
| ModelPromoted | any increase of `bb_model_promotions_total{outcome=~"auto|approved|rollback"}` | — | mail (information: re-extraction and `method_change` history entries follow) |
| ModelsBucketFull | `bb_models_bucket_bytes` > 90 GB (prune not keeping up; retention is active + last 3 retired per stage, rejected after 30 days) | 1 h | mail |
| ModelApprovalWaiting | `bb_model_awaiting_approval` > 0 for 7 days | — | mail |
| SourceBlocked | `bb_fetch_circuit_open == 1` | 30 min | mail (page for Metal Archives is not needed; the breaker already backed off) |
| RobotsDeniedSpike | robots denials > 5× the 7-day mean for a connector | 1 h | mail |
| SsrfBlocked | any increase of `bb_fetch_ssrf_blocked_total` | — | mail (review what tried) |
| ReviewBacklog | oldest `assessment` review item > 14 days | — | mail (R-13) |
| ReviewLoadTrigger | `bb_review_backlog_over_limit_weeks` ≥ 2 (backlog > 200 items or oldest > 30 days at two consecutive weekly checks; G-16 revisit trigger, same as the console banner) | — | mail |
| DisputeSlaSoon | `bb_dispute_sla_remaining_seconds_min` < 3 days | — | mail |
| DisputeSlaBreached | increase of `bb_dispute_sla_breached_total` | — | page |
| LoginFailures | failed logins > 10 in 10 min | — | mail |
| AdminLoginNewDevice | emitted as an event by the IdP | — | mail |
| RateLimitFlood | rate-limited requests > 1,000 in 5 min | 5 min | mail |
| TipFlood | tips or disputes > 30 per hour | — | mail (R-09) |
| MemoryNearLimit | any container > 90% of its limit | 15 min | mail |
| ClockSkew | `abs(bb_host_time_offset_seconds)` > 2 | 10 min | mail |
| PrometheusSelf | scrape target down (any) | 10 min | mail |

Alert routing: Grafana contact points for e-mail and one push channel. Alerts carry no entity names or personal data, only IDs and counts, since they travel through third-party messaging.

## Logs

### Format

JSON lines on stdout: `ts`, `level`, `service`, `target`, `msg`, `request_id` or `job_id`, `trace_id`, `kind`, `queue`, plus event-specific fields. Docker rotates at 50 MB × 5 files (`../01-foundation-data-model/compose-topology.md`). With `obs-logs`, Alloy ships to Loki, retention 14 days.

### Log policy (binding on every crate)

| Never logged | Instead |
|---|---|
| Fetched page bodies, chunk text, quotes, teacher prompts and responses, chain inputs | IDs (`doc_id`, `chunk_id`, `run_id`, `train_label` ID), sizes, hashes, probabilities. Full teacher I/O lives in `train_label` and eval cassettes; chain outputs per chunk are in `run_chunk`. In production a debug switch writes the inputs of one named `run_id` to a file on tmpfs |
| Dispute or tip text, contact e-mails | `dispute_id`, `tip_id` |
| Client IP addresses, full user agents | `client_hash` (daily-salted) where rate limiting needs correlation; Caddy access logs have the address field dropped by a log filter |
| Staff e-mail addresses | `staff_user.id` |
| Secrets, tokens, `Authorization` and `Cookie` headers | `Secret<T>` prints `***`; header allow-list in the request-logging layer |
| Search queries typed by visitors | Only a counter; a query can itself be a statement about a person |
| Person names | `entity_id` |

Allowed: entity IDs, URLs of **fetched sources** at `debug` level only (they are public pages, but logs at `info` keep to `doc_id` and connector), error chains, timings.

Enforcement: a CI test runs the integration suite with logs captured and fails on matches for e-mail patterns, IPv4/IPv6 literals outside an allow-list, and a sample of fixture quote text.

### Levels

`error`: needs a human. `warn`: degraded but handled (retry, circuit open). `info`: one line per job and per request at most. `debug`: off in production; can be raised per target at run time by `SIGHUP`-reloaded config.

## Health endpoints

Per the contract in `../00-system-architecture/cross-cutting-contracts.md`: `/healthz` (process alive), `/readyz` (database, object store and — for the worker — active chain models loaded with verified hashes, and `embed` / `rerank` reachable; a model server being down, or the chain running on the CPU provider in `inference` mode, makes the worker "degraded", reported in the body, not "not ready". `teacher` is not checked outside its window), `/metrics`.

## Retention and sizing

| Store | Retention | Budget |
|---|---|---|
| Prometheus | 30 days, 15 s scrape | ~10 GB |
| Loki (optional) | 14 days | ~15 GB |
| Grafana | dashboards from files; alert history 30 days | small |
| Docker logs | 250 MB per container | — |

Long-term trends that matter (bands per day, tier mix, reviewer rejection rate, dispute counts, review load, promotions and drift per stage) are written monthly by `bb-cli report monthly` into `exports/reports/`, so they do not depend on Prometheus retention.
