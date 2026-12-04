# Global decisions (ADRs)

Format: context → decision → consequences → how to reverse. Section-level decisions are in each section's `decisions.md`. IDs: `G-nn` here; `F-`, `I-`, `P-`, `A-`, `R-`, `W-`, `E-`, `O-` in sections 01–08.

Decisions inherited from the source plan are listed first and are not reopened.

## Inherited (fixed)

| ID | Decision |
|---|---|
| G-00a | Rust back end (tokio, axum, sqlx), React + TypeScript front end |
| G-00b | Postgres + pgvector + pg_trgm as the one database, including vectors and the queue |
| G-00c | Self-hosted open models, everything on the one machine. *Amended by G-15 (2026-11-24): the run-time path uses a chain of small fine-tuned transformers served in-process; llama.cpp and its OpenAI-compatible URL remain only for embeddings, reranking and the offline teacher (G-16)* |
| G-00d | One machine, Docker Compose |
| G-00e | Five-tier taxonomy T0–T4 and its publish rules |
| G-00f | Evidence-first design: claims with quotes and snapshots, tier derived by rules + scorer, human review for T1/T3/T4 (in personal mode the review comes after the automatic first pass: G-14) |
| G-00g | X/Instagram/Facebook and RateYourMusic are excluded |

## G-01 Stages communicate through the queue and tables only

**Context.** Fetching, parsing, embedding and analysis have very different speeds and failure modes, and the GPU is a single scarce resource (since G-15 it is shared by GPU modes rather than reserved for analysis).
**Decision.** Each stage is a job handler. It commits its output and enqueues the next job in the same transaction. No stage calls another stage's code.
**Consequences.** Restartable at any point; each stage can be re-run alone; backpressure is visible as queue depth. Cost: more rows in `job`, and end-to-end latency includes polling (bounded by `LISTEN/NOTIFY` wake-ups).
**Reverse.** Not expected.

## G-02 Scoring is separate from analysis

**Context.** Rules and the scorer will change far more often than prompts, and GPU time is the bottleneck.
**Decision.** `analysis.run` produces claims. `assessment.score` turns stored claims and graph features into a tier. Changing rules or scorer re-scores everything on CPU.
**Consequences.** Claims must carry everything scoring needs (type, polarity, source, verification results). The summary is the one GPU step that follows scoring; it is regenerated only when the set of cited claims or the tier changes. *Amended 2026-11-24 (G-15): summaries are templates built inside `assessment.score` on the CPU; no GPU step follows scoring.*

## G-03 Garage replaces MinIO for snapshots

**Context.** The source plan named MinIO. MinIO's community edition stopped publishing binaries and images in late 2025 and the repository was later archived; only the commercial product continues.
**Decision.** Use **Garage** (single node, S3-compatible) as the `objstore` service. All object access goes through the `object_store` crate, which also has a local-filesystem backend.
**Consequences.** Garage has no lifecycle rules of the kind we need, but our retention rule ("pinned if cited") is application logic anyway. No web console; use the CLI. Single-node Garage has no redundancy: durability comes from the off-box backup.
**Alternatives rejected.** SeaweedFS (more moving parts than one node needs); community MinIO forks (unclear maintenance); plain filesystem (works, and is the fallback: switch `BB_OBJECT_STORE__URL` to `file:///…`).
**Reverse.** Change the URL; copy objects with `rclone`.

## G-04 Hand-rolled Postgres job queue, not apalis

**Context.** The source plan sketched "Postgres + apalis". When checked, apalis and `apalis-postgres` were at 1.0 release candidates, with schema changes between pre-releases. Our needs are specific: priorities raised on duplicate enqueue, per-queue concurrency, transactional enqueue with domain writes, lease expiry.
**Decision.** Implement the queue in `bb-db::queue` on sqlx: one `job` table, `FOR UPDATE SKIP LOCKED` leasing, `LISTEN/NOTIFY` wake-up. About 400 lines plus tests.
**Consequences.** We own the code and its tests. No surprise migrations from a dependency.
**Reverse.** Revisit when apalis 1.0 is stable; the `JobHandler` trait is small enough to adapt.

## G-05 Pin NVIDIA driver 580 and CUDA 12.x

**Context.** CUDA 13 and driver branch 590 dropped Pascal. Branch 580 is the last with support and is an LTS branch.
**Decision.** Hold the host driver on 580; build the llama.cpp CUDA image on a CUDA 12.x base for architecture 61 only; pin the llama.cpp tag.
**Consequences.** Security fixes for the driver end around mid-2028. The GPU is not exposed to untrusted code, which limits the exposure. A GPU replacement is on the roadmap horizon regardless.
**Reverse.** A new GPU (Turing or newer) removes the pin and also allows vLLM/TEI.
**Amended 2026-11-24 (G-15).** The pin now also covers ONNX Runtime's CUDA provider (run-time chain) and the PyTorch wheel used for training. Both must ship sm_61 kernels for CUDA 12.x (*unverified*; Phase 0). If either does not, that workload moves to CPU: INT8 inference, or slower overnight training.

## G-06 Qwen3-8B with thinking off is the default LLM — *superseded by G-15 and G-16*

Qwen3-8B is no longer in the run-time path. It is kept as the **offline teacher** that labels training data (G-16). The settings below still apply to the teacher's extraction pass.

**Context.** The source plan said "Qwen3-8B Instruct". There is no separate Instruct build; Qwen3 models have a per-request thinking switch.
**Decision.** Qwen3-8B Q5_K_M, thinking disabled for all three passes. Sampling: temperature 0 for extraction and verification, 0.3 for the summary. The model is a config value, and the eval harness can compare candidates.
**Consequences.** Faster and compatible with grammar-constrained output. If the gold-set numbers fall short, enabling thinking for the verification pass only is a cheap experiment before moving to 14B.

## G-07 UUIDv7 keys generated in the application

**Context.** Postgres 16 has no native UUIDv7 function.
**Decision.** Generate in Rust. Column type `uuid`.
**Consequences.** Works on any Postgres version; the `id` leaks creation time to the millisecond, which is acceptable for all tables. Disputes and tips use a separate random `public_ref` for anything shown to the submitter.

## G-08 External IDs in their own table

**Context.** The source plan put external IDs in a `jsonb` column on `entity`.
**Decision.** Table `entity_external_id (entity_id, source, external_id)` with `UNIQUE (source, external_id)`.
**Consequences.** The database itself prevents two entities claiming the same MusicBrainz ID, which is the backbone of deterministic entity resolution. Lookups by external ID are a plain B-tree hit.

## G-09 Authelia as the staff OIDC provider

**Context.** The source plan suggested Authentik or Keycloak. Both need 1–2 GB of RAM and, for Authentik, extra containers. There will be a handful of staff accounts.
**Decision.** Authelia as the `idp` service: file-backed users, TOTP and WebAuthn, OIDC provider. `bb-api` is a standard OIDC relying party, so the provider can be swapped.
**Consequences.** No self-service user management UI; users are added in a file. Fine at this scale.
**Reverse.** Point `BB_OIDC__ISSUER` at another provider.

## G-10 Postgres stays at 16

**Context.** Newer major versions exist. The source plan fixed 16.
**Decision.** Keep 16 with pgvector ≥ 0.8 (for `halfvec` and iterative index scans). Nothing in the design needs a newer server.
**Consequences.** PG 16 community support ends in November 2028. Plan one major upgrade (dump/restore or `pg_upgrade`) before then; it is listed in the roadmap backlog.

## G-11 Public API and admin API are one binary, two routers, two hostnames

**Context.** One machine and one team. But the admin surface must not be reachable from the public hostname.
**Decision.** `bb-api` serves `/api/v1/*` (public) and `/admin/api/v1/*` (staff). Caddy routes the public hostname only to the public router and the admin hostname only to the admin router; the binary also checks the `Host`-derived surface, so a routing mistake does not expose admin routes.
**Consequences.** One deployable. Clear failure mode if misrouted (404).

## G-12 No personal data beyond what the evidence requires

**Context.** Members are natural persons. The site publishes statements about their affiliations.
**Decision.** For persons we store: names and aliases as published in music databases, band memberships, and claims with cited sources. We do not store birth dates, addresses, photos, family relations or non-music employment, even when a source offers them. Persons do not get their own public page in v1; they appear only in the context of a band's evidence.
**Consequences.** Smaller GDPR surface and a clearer legitimate-interest argument. See `../08-ops-legal-trust/legal-and-privacy.md`.

## G-13 Personal mode: private deployment until further notice

**Context.** The owner decided (2026-11-19) that The Blacklist is a personal project for now: no domain, no public visitors, one operator who is also the only reviewer.
**Decision.** The system is built as designed, but deployed in **personal mode**:

| Area | Personal mode | Returns when going public |
|---|---|---|
| Exposure | `caddy` listens on the LAN or localhost only; no ports forwarded from the internet; local TLS certificate | Domain, public TLS |
| Public write routes (`disputes`, `tips`, `request-analysis`) | Built, usable only by the operator | Captcha / proof-of-work, public rate limits |
| Captcha | Off (`[api].captcha = "off"` is allowed in the `personal` config profile) | OD-3 reopens |
| Review | One person reviews every tier, including T4. Since G-14 the review comes **after** the automatic first pass instead of gating it; the audit log still records each decision | Review before publish (`review.mode = "before"`), second approval for T4 |
| Staff login | Authelia with one account and MFA stays, since the admin console can change data | Unchanged |
| Legal review, publisher identity, public policies, dispute SLA | Not needed while nothing is published to others. The docs in `08` stay as preparation | **All of it is a precondition for going public** |
| Indexing / SEO | Not applicable | W-03, W-04 |
| Crawling | Unchanged. The crawler still talks to third-party sites, so robots enforcement, rate limits and source terms apply exactly as designed | Unchanged |

**Consequences.** Roadmap phase 7 ("hardening + launch") splits: backups, DR drill and the remaining connectors stay; load testing, counsel review and launch move to a later "going public" phase with its own entry checklist. A `personal` config profile is added beside `dev`, `eval` and `prod`; `prod` keeps refusing captcha-off.
**Caveat.** "Personal" covers what is shown to others. It does not remove obligations that arise from collecting data: source terms of service still bind the crawler, and data-protection law can still apply to stored data about named people even when nothing is published. Sharing results with anyone else, even informally, is the point at which the deferred items come back.
**Reverse.** Switch to the `prod` profile after closing the "going public" checklist in `roadmap.md`.

## G-14 First pass is scored automatically; the owner reviews the results afterwards

**Context.** The owner decided (2026-11-19) that the first pass over the corpus should run without waiting for their input. Under the original publish rule every T1, T3 and T4 draft stops in the review queue, so with one reviewer and tens of thousands of bands the first pass would sit mostly in `in_review` and the owner could not see the overall result. In personal mode (G-13) nobody else sees the results, so the reason for gating no longer applies.
**Decision.** A setting `review.mode` with two values:

| | `before` (original design) | `after` (personal profile default) |
|---|---|---|
| Who sets the tier | Rules + scorer from chain-extracted, NLI-verified claims (G-15) | Same. Nothing about how a tier is computed changes; the hard rules (HR-30 … HR-90) still cap what the model can propose |
| T1 / T3 / T4 drafts | `in_review`, published only after approval | **Published at once, marked unreviewed** (`reviewed_by IS NULL`) |
| Review reasons (HR-99) | Block publishing | Stored and used to order and colour the results map; they do not block |
| Already reviewed or overridden results | Change goes to review | Unchanged: a new draft that would replace a result the owner reviewed or overrode with a **different tier** still goes to `in_review`. The automatic pass never silently undoes a human decision |
| Where the owner reviews | Assessment queue | **Results map** (05 console screen 15): one diagram of every result, reviewed and unreviewed, that opens into the normal review workspace |
| Database guard (F-07) | Rejects published T1/T3/T4 without `reviewed_by` | Allows it; the mode is read from the one-row table `deployment_setting` |

**Consequences.** The owner sees the whole first pass as soon as it is scored and reviews it in their own order. A wrong T3/T4 can stand until it is reviewed; that is accepted because it is visible only to the owner. Association (HR-60, A-07) now also propagates from unreviewed T3/T4 neighbours, so one wrong result can lift its neighbours to T2: such contributions are tagged `from_unreviewed` in the rule trace and shown on the map, and reviewing the source result re-scores its neighbours through the existing triggers. `prod` refuses `review.mode = "after"`.
**Going public.** Switching back to `before` is refused while any published T1/T3/T4 row is unreviewed. `bb-cli review require-all` moves every unreviewed T1/T3/T4 to `in_review` (the public site then shows nothing for them until reviewed). This is an item on the phase 8 checklist.
**Reverse.** Set `review.mode = "before"` after the check above passes.

## G-15 A chain of task-specific transformers replaces the generative LLM at run time

**Context.** The owner decided (2026-11-24) to stop using a general-purpose LLM in the pipeline. Every run-time LLM job in section 04 is a narrow task: copy a span, classify it, decide whom it is about, check entailment, write a constrained summary. Inputs are chunks of ≤ 512 tokens, which fits encoder models. The LLM path cost 1–3 GPU minutes per band (500–1,000 bands/day, risk R-06), could paraphrase quotes (ADR A-05 exists only to repair that), and shared one model's bias between extraction and verification.
**Decision.** `analysis.run` runs a **chain of small fine-tuned transformers** (stages S1–S6 in `../04-analysis-engine/claim-extraction.md` and `verification.md`): relevance gate → span tagger → claim classifier → subject attribution → NLI verifier → machine translation for display. Summaries are **deterministic templates** (`../04-analysis-engine/summary-generation.md`). Models are exported to ONNX and run **in-process** in `bb-worker` through `ort`, the runtime already used for the scorer. bge-m3 and bge-reranker-v2-m3 are unchanged.

| Stage | Model family | Base checkpoint (licence) |
|---|---|---|
| S1 relevance, S3 claim type + polarity, S4 subject | Sequence / cross-encoder classifiers | `FacebookAI/xlm-roberta-base` (MIT) |
| S2 span tagger (evidence, speaker, related entity, date) | Token classification | `FacebookAI/xlm-roberta-base` (MIT) |
| S5 verifier | NLI | `MoritzLaurer/mDeBERTa-v3-base-xnli-multilingual-nli-2mil7` (MIT †), fine-tuned |
| S6 translation (display only) | MarianMT | `Helsinki-NLP/opus-mt-<lang>-en` and `opus-mt-mul-en` (CC-BY 4.0) |

**Consequences.**
- **Quotes are extractive by construction.** S2 returns byte offsets into `chunk.text`, so a quote can only ever be source text. Gate 1 remains as an invariant check; near-miss repair (A-05) is retired.
- **Throughput rises by roughly two orders of magnitude** (estimate: seconds per band). Analysis stops being the bottleneck; crawl politeness becomes it. R-06 is closed and the demand-ordered backlog (A-12) becomes a relevance gate instead of a rationing device.
- The verifier is a different architecture, trained on a different task from the extractor, which closes the "both passes share a bias" gap.
- Outputs are probabilities, calibrated on reviewed data, instead of a `low | medium | high` enum.
- An encoder cannot follow instructions, so prompt injection (R-07) shrinks to adversarial text aimed at a classifier.
- **Weaker at:** pronoun resolution across sentences, satire and quoting an opponent, and the fine distinctions `accusation_only` vs concrete fact and `disavowal` vs `denial`. These land in `unclear` more often, and review covers them.
- The models must be trained. Where the training data comes from is G-16.
- **Pascal:** the 1080 Ti's FP16 throughput is 1/64 of its FP32 throughput, so inference runs **FP32 on GPU or INT8 on CPU**, never FP16. Whether the pinned ONNX Runtime CUDA provider and the pinned PyTorch wheel still ship sm_61 kernels is *unverified* and is a Phase 0 check. CPU INT8 is a fully supported fallback for inference (estimate: still well under a minute per band).
**Reverse.** Not planned. The teacher prompts stay maintained, so an LLM stage could be reinstated per role behind the same `analysis.run` interface.

## G-16 No hand-labelling: a local LLM teacher, weak signals, and review clicks

**Context.** The owner does not want to hand-label data (2026-11-24). The chain (G-15) needs span-level and pair-level training labels. The previous gold set (07) was 500 hand-labelled bands.
**Decision.** Training labels come from three sources, in increasing order of trust:

| Source | What it labels | Weight |
|---|---|---|
| **Weak signals**: watchdog lists, known NSBM/RAC label rosters, Metal Archives "lyrical themes", Last.fm tags, lexicon hits | Band-level priors; chunk sampling; hard-negative candidates (pagan, war, satanic themes; namesakes from 03) | Low. Never a training target for S2–S5 on its own |
| **Teacher**: **Qwen3-8B Q5_K_M on the local 1080 Ti, run overnight** through llama.cpp, using the extraction and verification prompts that were designed for the run-time LLM | Silver labels for S1–S5 on sampled chunks. Only teacher claims that pass the verbatim locator and the teacher's own entailment pass are kept | Medium |
| **Review clicks**: every approve, reject, wrong-subject, tier override and spot-check verdict the owner records in the console, which they already do in review-after mode (G-14) | Gold labels, and the only labels used for evaluation | High; overrides teacher labels on conflict |

Nothing leaves the machine. No rented GPU, no hosted API (owner decision OD-9).
**Consequences.**
- There is no labelling session. The cost to the owner is the review they already do, plus a small weekly **spot-check** stream of random T0/T2 results so that false negatives get measured too (`../07-evaluation-gold-set/continuous-learning.md`).
- Until enough clicks exist, metrics are reported as **provisional**: student vs teacher on a random held-out sample, and band-level agreement with weak signals. These measure consistency, not truth, and reports say so.
- The teacher's errors become the student's errors. Clicks are the correction, and teacher precision is measured against clicks over time.
- Overnight teacher capacity is an estimate of ~4,000 chunk labels a night; sampling decides which chunks get them.
**Revisit trigger (owner).** If review becomes too much: the review backlog (unreviewed T3/T4 plus pending spot checks) is over 200 items or older than 30 days for two weeks running, or the owner says so. The console shows weekly review load. Options then: fewer spot checks, a narrower backfill, or a second reviewer.

## G-17 Models improve continuously through a gated retrain loop

**Context.** Crawlers keep adding text, and the owner wants the models to keep improving instead of being trained once (2026-11-24).
**Decision.** A loop of new chunks → teacher labels on a sample → plus new clicks → scheduled retrain → candidate model → promotion gate → re-extract → re-score, specified in `../07-evaluation-gold-set/continuous-learning.md`. `analysis.run` runs on its own `analysis` queue, not on the single-slot `gpu` queue, so analysis never waits for the teacher or training: it uses whatever provider the current GPU mode allows. Each trained model is a row in a **model registry** (`model_version`, schema in 01) with artefacts in the object store. Rules:
1. **No self-training.** A student is never trained on its own predictions. Labels come only from the teacher and from clicks.
2. **Promotion is gated:** the candidate must beat the active model on the reviewed validation set, keep **zero** T3/T4 false positives on reviewed negatives, and stay within a churn budget on public tiers. If it would change any tier in {1, 3, 4}, or contradict any reviewed decision, it waits for the owner's one-click approval with a diff.
3. On promotion, the whole corpus is re-extracted (cheap with G-15) and re-scored. Tier changes caused by this are recorded as `method_change`, never as a change in the band (G-18).
4. Every claim and assessment records the version of every stage model, so any result can be traced and rolled back.
**Consequences.** The GPU is time-shared between run-time inference, the overnight teacher and training (`model-serving.md`). Drift is visible as falling student–teacher agreement on the nightly random sample.

## G-18 Ratings follow a band over time; dormant ties are shown, never used to lower a tier

**Context.** Bands change, for better or worse, and the owner does not want one run fixed in stone (2026-11-24). The design already writes a new assessment instead of overwriting one, re-analyses on a schedule, and moves a band to T1 on a dated disavowal (HR-90). Gaps: a T0 band could take a quarter to be re-checked; improvement without a statement was invisible; history was kept but not shown. Also, the scorer's recency features could lower `model_tier` for a band that had simply gone quiet.
**Decision.** Specified in `../04-analysis-engine/temporal-tracking.md`:
1. **Event-driven re-analysis:** any new chunk that mentions an entity and passes the S1 relevance gate enqueues that entity's `analysis.run` straight away, whatever its tier or schedule. Analysis is incremental: only new chunks go through the chain.
2. **An evidence timeline** per assessment: effective dates for every claim, latest supporting and refuting dates, and a `trajectory` label.
3. **Dormant ties** (latest supporting evidence old, implicated members departed, while the band is still documented as active) are computed, shown in the console and on the band page, and raise the review reason `dormant_ties`. **They never lower a tier** (owner decision OD-10). Only a credible dated disavowal does (HR-90). Recency features are therefore removed from the scorer's tier-setting heads.
4. **Public tier history** on the band page, with each change labelled by cause: `new_evidence`, `evidence_removed`, `disavowal`, `disavowal_contradicted`, `review_decision`, `association_change`, `method_change` or `dormancy_noted`.
**Consequences.** Getting worse is caught within one crawl cycle of the source that reports it. Getting better is visible but needs either a disavowal or the owner's review decision to change the tier, so a band cannot clear itself just by going quiet.

## Owner decisions (answered 2026-11-24)

| ID | Question | Answer |
|---|---|---|
| OD-8 | How are models evaluated without hand-labelling? | **Review clicks** are the ground truth, plus a small spot-check stream. Revisit if the review load becomes too much (G-16 trigger) |
| OD-9 | Which LLM labels training data? | **Qwen3-8B, local, overnight.** Nothing leaves the machine |
| OD-10 | Can dormant ties lower a tier? | **No.** Shown to the user and sent to review; the tier changes only on a disavowal or a review decision |
| OD-11 | Do the hand-checked QA samples in section 03 (200 ER pairs, 500 mentions, 500 chunks for language) count as hand-labelling? | **No. They are kept as one-off build checks** at their phase exits (and after a rule change), not training data and not an ongoing task |

## Owner decisions (answered 2026-11-19)

| ID | Question | Answer |
|---|---|---|
| OD-1 | Project name and domain | **The Blacklist.** No domain for now. Crate prefix `bb-` and env prefix `BB_` are kept (they still abbreviate the name closely enough and are internal) |
| OD-3 | Captcha provider | Not needed in personal mode. Default for a later public launch stays a self-hosted proof-of-work challenge |
| OD-4 | Reviewers | One person may review and publish, all tiers |
| OD-5 | Jurisdiction and publisher identity | Not applicable while personal. Reopens before any public launch |
| OD-2 | Off-box backup target | **External USB drive** mounted on the host; restic writes to it nightly. Fine for now; revisit if the project goes public (a drive next to the machine does not survive fire or theft) |
| OD-7 | Must the owner approve T1/T3/T4 before they take effect? | **No, not on the first pass.** Scores are assigned automatically and the owner reviews all results afterwards on a results diagram (G-14) |
| OD-6 | Contact in the crawler's User-Agent | **A dedicated email address** created for this purpose (not a personal or work address). To be created before the first crawl in Phase 1 |

## Open decisions (need the owner)

None at present. OD-3 and OD-5 reopen if the project goes public (see G-13 and roadmap phase 8).
