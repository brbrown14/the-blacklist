# Configuration and secrets

## Layers

| Order | Source | Committed | Contains |
|---|---|---|---|
| 1 | Defaults compiled into `bb-core::Config` | yes | Safe defaults |
| 2 | `config/default.toml` | yes | Everything that is not a secret and not environment-specific |
| 3 | `config/<profile>.toml` (`BB_PROFILE` = `dev`, `prod`, `eval`) | yes | URLs, concurrency, feature switches per environment |
| 4 | Environment `BB_…` | no | Overrides in Compose |
| 5 | `config/secrets.enc.yaml`, decrypted by sops at container start into `/run/secrets/bb.yaml` (tmpfs) | encrypted | Secrets |

Loaded once with `figment`, deserialised into typed structs with `#[serde(deny_unknown_fields)]`, then validated (URLs parse, concurrency > 0, tier thresholds ordered, every enabled connector has its credentials). A failed validation stops the process with the full list of problems.

## Config tree (top level)

```toml
[database]      # url, pool sizes, statement timeout
[object_store]  # url (s3://… or file://…), buckets (snapshots, derived, exports, models), region, path-style
[queue]         # per-queue concurrency and lease lengths: fetch, cpu, embed, analysis, gpu, maint (job-queue.md)
[fetch]         # user_agent, contact_url, global concurrency, body size cap, default delay
[connectors.<name>]   # enabled, credentials reference, per-source limits
[pipeline]      # chunk size/overlap, embed batch size, language allow-list
[inference.embed] [inference.rerank]                         # base_url, model, batch (CPU llama.cpp, unchanged)
[chain]         # run-time S1–S6: provider = "auto" | "cuda" | "cpu", batch sizes, cpu_threads,
                #   models_prefix = "models/<stage>/<version>/" (object store), local cache dir;
                #   the active version per stage comes from the model_version registry, not from config
[chain.thresholds]   # overrides only; defaults come from each model's calibration.json (θ₁, θ_sup, θ_tr …)
[gpu.schedule]  # teacher_window = "01:00-07:00", teacher_quota_chunks = 4000, training_max_minutes = 240
[teacher]       # base_url (TEACHER_BASE_URL), model file + sha256, context = 8192, slots = 1
[teacher.extract] [teacher.verify]   # prompt version, temperature = 0, seed, max_tokens, thinking on/off
[teacher.sampling]   # stream shares (uncertainty 35, disagreement 20, coverage 15, fresh 10, random 20), per-entity cap = 50
[train]         # min new labels per stage (500 teacher / 30 clicks), click weight = 5, seed, schedule (weekly, Sunday)
[review.spot_checks]   # per week: t0 = 5, t2 = 3, hard_negative = 4, disagreement = 8
[rules.temporal]       # dormancy_years = 8
[analysis]      # retrieval limits, top-N, graph damping, rule thresholds file,
                #   hypotheses file (config/hypotheses.v<n>.toml), summary templates file (config/summary_templates.v<n>.toml)
[scorer]        # path to ONNX file, calibration file, mode = "rules-only" | "model"
[api]           # bind, public_host, admin_host, rate limits, captcha
[oidc]          # issuer, client_id, redirect_url
[telemetry]     # log level, OTLP endpoint (optional), metrics bind
```

The `[inference.extract]`, `[inference.verify]` and `[inference.summary]` sections of the LLM design are gone (G-15): the teacher's settings moved to `[teacher.*]`, and summaries are templates. Defaults above are the values in `../00-system-architecture/model-serving.md`, `../07-evaluation-gold-set/continuous-learning.md` and `../04-analysis-engine/temporal-tracking.md`; those docs own them.

Every key, its type, default and owner section is documented by doc-comments on the config structs; `bb-cli config schema` prints the reference, which is checked into `docs/` as generated output in Phase 0.

## Secrets

| Secret | Used by | Rotation |
|---|---|---|
| Postgres passwords (roles below) | api, worker, cli, trainer, backup | on staff change, yearly otherwise |
| Garage access key + secret | api (read), worker (read/write; read-only on `models`), trainer (write on `models` only), backup | yearly |
| Discogs token, Last.fm key, Reddit client ID/secret, Bluesky app password | worker | per provider policy |
| OIDC client secret | api, idp | yearly |
| Session signing key | api | yearly; old key accepted for 24 h |
| `challenge_hmac_key` (proof-of-work challenges), cursor signing key, `audit_ip_key` (keyed hash of staff IPs in the audit log) | api | yearly |
| `contact_enc` data key (dispute contact emails) | api | never rotated without re-encrypting |
| restic repository password, backup target credentials | backup | on staff change |
| age private key (decrypts the file above) | host only, `/etc/blacklist/age.key`, mode 0400, root | on host rebuild |

Rules:

- Secrets are never in environment variables listed in Compose files, never in images, never in logs. `Config`'s `Debug` implementation prints `***` for any field of type `Secret<T>`.
- The age private key exists on the host and in the owner's offline backup. Without it the encrypted file and the restic repository are unreadable, so it is part of the DR checklist.

## Database roles

| Role | Rights | Used by |
|---|---|---|
| `bb_owner` | Owns the schema; runs migrations | `migrate` only |
| `bb_worker` | Read/write on all tables except: no `UPDATE`/`DELETE` on `audit_log`; no write on `staff_user` | worker, cli |
| `bb_api_public` | `SELECT` on `entity`, `entity_alias` and the `public_*` views; `EXECUTE` on `public_excerpt`, `enqueue_public_job`, `bump_search_demand`, `count_analysis_requests`; `INSERT` on `dispute`, `tip`, `analysis_request`. No direct access to `job`, `chunk`, `claim` or `assessment` | public router |
| `bb_api_admin` | Read all; write on review tables, `claim.review_*`, `assessment` status fields, `merge_candidate`, `lexicon_term`, `source_domain`, `staff_user`; `INSERT` on `audit_log`, `job` | admin router |
| `bb_trainer` | `SELECT` on `train_label`, `weak_label`, `review_action`, `claim`, `chunk`, `entity`, `entity_alias`, `edge`, `model_version`; `INSERT` on `model_version` (a trigger forces `status = 'candidate'` for this role). Cannot promote: activation is done by the worker after the gate | trainer |
| `bb_backup` | `pg_read_all_data` | backup |
| `bb_metrics` | `pg_monitor` | postgres-exporter |

`bb-api` holds two pools, one per role, and the router decides which a handler gets. A bug in a public handler therefore cannot write to review tables or read unpublished assessments.

## Profiles

| Profile | Differences |
|---|---|
| `dev` | `teacher-stub` allowed; chain on the CPU provider; fetch layer in **replay mode** by default (serves recorded fixtures, makes no network calls); captcha off |
| `eval` | Fixed clock, fixed seeds, separate database `bb_eval`, no outbound fetch at all; model versions pinned by the eval run, not taken from the registry's `active` rows |
| `personal` | As `prod`, but captcha may be off, `caddy` binds to the LAN only, and single-reviewer publishing of T4 is allowed (G-13) |
| `prod` | Everything on; validation refuses `teacher-stub`, replay mode or captcha off |
