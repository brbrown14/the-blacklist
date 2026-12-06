# Plan: Metal Band Extremism Research Platform (working name: "Blacklist")

## Context

Fans, venues, labels and promoters want to know whether a metal band has Nazi or fascist ties. The information exists but is scattered across Metal Archives, Wikipedia, Discogs, news articles, antifascist research sites and social media. Much of it is in non-English sources, and a lot of it comes down to *association* (labels, splits, festivals, shared members) rather than explicit statements. We are building a **public website** that:

1. ingests data about bands, members, labels and releases from many sources,
2. uses a retrieval pipeline and a **local chain of small task-specific transformers** to extract cited evidence and judge it,
3. keeps learning and re-checking as the crawlers bring in new data, so a band's rating follows its record over time,
4. presents a determination with its evidence, a confidence level and a dispute path.

> **Revision 2026-11-24.** The run-time LLM (Qwen3-8B) is replaced by a chain of fine-tuned encoder models. Qwen3-8B stays only as a local, overnight **teacher** that labels training data. There is no hand-labelling: the owner's review clicks are the ground truth. Models are re-trained continuously behind a promotion gate. Ratings track change over time, and dormant ties are shown but never lower a tier. Details: `docs/00-system-architecture/decisions.md` G-15 … G-18.

Decisions so far: public site · React/TypeScript front end · Rust back end · self-hosted models, no hosted APIs · single machine with Docker Compose to start · greenfield repo (`/home/komatsu/git/mine` is empty) · **personal project**: no data partnerships or outreach for now · **GPU: one NVIDIA GTX 1080 Ti (11 GB, Pascal sm_61)** · name still to be decided ("Blacklist" is a placeholder).

### Hardware constraint: GTX 1080 Ti
- **No generative LLM at run time.** Each step of the analysis is a narrow task (find the span, classify it, decide whom it is about, check entailment), and chunks are ≤ 512 tokens, so it runs on a **chain of small fine-tuned transformers** (XLM-R-base and mDeBERTa-v3-base NLI, ~280M parameters each) exported to ONNX and served in-process in Rust with `ort`. Summaries are deterministic templates.
- **Pascal:** the 1080 Ti runs FP16 at 1/64 of its FP32 rate, so the chain runs **FP32 on the GPU or INT8 on the CPU**. vLLM and TEI's GPU images still do not support Pascal; we no longer need them.
- **Teacher:** **Qwen3-8B Q5_K_M via llama.cpp**, on the GPU in an **overnight window** only, labels sampled chunks for training (~4,000 chunks a night, estimate). Local only, nothing leaves the box.
- **Training:** fine-tuning runs on the same GPU after the teacher window (PyTorch, FP32), weekly.
- **Embeddings + reranker**: unchanged. bge-m3 and bge-reranker-v2-m3 on CPU via llama.cpp.
- **Throughput expectation**: seconds per band (estimate), so the whole corpus can be analysed and re-analysed. The limit on freshness is crawl politeness, not model time.
- **Escalate only if the gates fall short**, in this order: (1) more teacher labels for the weak stage; (2) a stronger teacher setting (thinking on, or Qwen3-14B Q4) for that stage; (3) a larger encoder (CPU INT8); (4) a newer local GPU. No rented GPUs or hosted APIs.

### Host machine (confirmed)
| Part | Spec | Implications |
|---|---|---|
| CPU | **Intel i7-6800K** (Broadwell-E, 6 cores / 12 threads, AVX2, no AVX-512) | Build llama.cpp CPU paths for AVX2. CPU embedding with bge-m3 runs at roughly 5–15 chunks/s, which is fine as an overnight batch. Use 4 threads for embedding so the API and Postgres stay responsive. |
| RAM | **32 GB DDR4** | Budget: Postgres ~8 GB (`shared_buffers` 4 GB, `effective_cache_size` 12 GB) · embed/rerank ~3 GB · llama.cpp host side ~2 GB · MinIO ~1 GB · api + worker ~2 GB · monitoring ~2 GB (use a lightweight setup: Prometheus + Grafana, add Loki only if needed) · the rest is OS page cache. |
| GPU | **GTX 1080 Ti 11 GB** | See above: time-shared between run-time chain (day), teacher (night) and training (weekly). FP32 only. |
| Storage | **~2 TB SSD** | MusicBrainz dump + DB ~100 GB, Postgres growth ~100–200 GB, zstd-compressed snapshots in MinIO (cap at ~1 TB with a retention policy that keeps every page cited as evidence forever), GGUF models ~30 GB, backups staging ~200 GB. |

**Vector storage**: use pgvector **`halfvec(1024)`** (fp16) to halve the size of the vectors and the HNSW index. At ~2M chunks that comes to ~4 GB of vectors plus a ~6 GB index, which fits in RAM headroom when combined with the page cache. If chunk volume grows past ~5M, add a cheaper first-pass filter (only embed chunks that mention a known entity or match the lexicon).

### Design principle: evidence engine, not a black-box classifier
A public "this band is Nazi" label is a defamation risk and is wrong if the data is weak. So:
- The system's output is a **set of cited, typed claims**. The rating is **derived** from those claims by transparent rules plus a calibrated model. The rating never comes straight from a model's opinion.
- Quotes are **extractive**: the span tagger returns byte offsets into the source, so a quote cannot contain text that is not on the page.
- Ratings are **not fixed in stone**: every change is a new, dated version with its cause, and the band page shows the history.
- Every claim links to a source URL **and an archived snapshot** that we keep.
- **Human review is required** before any band is shown publicly with one of the two most serious ratings.
- We never show "clean". The lowest rating is **"No evidence found"** with a coverage note.
- Direct involvement is kept separate from association. Associations are shown as associations and are never escalated automatically.

---

## Rating taxonomy (public output)

| Tier | Meaning | Publish rule |
|---|---|---|
| **T4 – Explicit** | Self-identified NSBM/RAC, or explicit Nazi/fascist lyrics, imagery or statements by the band | Human-reviewed, ≥2 independent sources |
| **T3 – Documented ties** | A member belongs to an extremist org, has a hate-crime conviction, or there are repeated releases on NSBM labels or plays at NSBM festivals | Human-reviewed |
| **T2 – Associations / concerns** | Splits, shared members, label-mates or festival bills with T3/T4 entities; ambiguous imagery | Auto-publish with "association" wording |
| **T1 – Past ties, disavowed** | Documented past ties plus a credible later disavowal (with date) | Human-reviewed |
| **T0 – No evidence found** | Nothing found within the coverage shown | Auto |

Each band page shows the tier, a confidence score, a one-paragraph summary grounded in the evidence, a timeline of claims, an association graph, the sources checked and their freshness, and a "Dispute this" button.

---

## Architecture overview

```
 ┌──────────── Connectors (Rust) ────────────┐
 │ MusicBrainz · Wikidata · Wikipedia · Discogs│
 │ Metal-Archives · Last.fm · Bandcamp · News │
 │ (GDELT) · Bluesky · Reddit · Watchlists    │
 └───────────────┬───────────────────────────┘
                 ▼  raw docs + snapshots (MinIO)
        ┌─────────────────────┐
        │ Job queue (Postgres │  SKIP LOCKED queue, per-domain rate limiter
        │ + apalis)           │
        └─────────┬───────────┘
                  ▼
  Normalize → Entity resolution → Chunk → Embed (bge-m3, CPU)
                  ▼
  Postgres 16 + pgvector  (entities, graph edges, chunks, claims, ratings)
                  ▼
  Analysis: retrieve → rerank → S1 relevance → S2 span tagger → S3 claim type → S4 subject
           → S5 NLI verify → S6 translate → graph propagation → scorer → template summary
                  ▲                                   │
  Continuous learning: teacher (Qwen3-8B, overnight) + review clicks → retrain → gated promotion
                  ▼
  Review queue (moderators) ──► Published ratings
                  ▼
  axum REST API (OpenAPI) ──► React/TS web app  ·  admin console
```

---

## Sub-projects (one Cargo workspace + one web monorepo)

```
blacklist/
  crates/
    bb-core/         domain types, taxonomy, config, errors
    bb-db/           sqlx models, migrations, queue
    bb-connectors/   one module per source + robots/rate-limit/fetch layer
    bb-pipeline/     normalize, entity resolution, chunking, embedding client
    bb-analysis/     retrieval, transformer chain (ort), claim extraction, scoring, temporal, summaries
    bb-api/          axum HTTP server (public + admin APIs)
    bb-worker/       binary that runs the queue consumers
    bb-cli/          admin CLI (seed, re-crawl, re-score, export eval sets)
  web/               React + TS (Vite) public site + /admin console
  eval/              reference set (from review clicks), eval harness, reports
  train/             teacher sampling, training scripts (Python, offline), ONNX export
  deploy/            docker-compose.yml, Caddy, backups, Grafana dashboards
```

### P1 — Foundation & data model (`bb-core`, `bb-db`, `deploy/`)
- **Rust**: tokio, axum 0.8, sqlx (Postgres, compile-time-checked queries), serde, tracing + OpenTelemetry, figment for config, thiserror/anyhow.
- **Postgres 16 + pgvector + pg_trgm**. Core tables:
  - `entity` (id, kind: band|person|label|festival|release|org, canonical_name, country, active_years, external_ids jsonb: `{mb, wikidata, discogs, ma, lastfm}`)
  - `entity_alias` (multi-script names and transliterations, used for matching)
  - `edge` (src, dst, kind: member_of|released_on|split_with|played_at|member_of_org|collab, start/end dates, source_doc_id)
  - `source_doc` (url, domain, fetched_at, content_hash, snapshot_key, language, connector, http_status, robots_ok)
  - `chunk` (doc_id, text, lang, embedding vector(1024), entity_mentions)
  - `claim` (subject_entity, claim_type, polarity, quote, quote_lang, translation, doc_id, chunk_id, model_versions, confidence, verdict, effective_date, review_status)
  - `model_version` (registry of trained chain models), `train_label` (teacher labels), `weak_label`
  - `assessment` (entity, tier, score, model_version, rule_trace jsonb, summary, status: draft|in_review|published|disputed, reviewed_by)
  - `dispute`, `review_action`, `audit_log`, `job` (queue)
- **Docker Compose** services: postgres, garage (S3-compatible snapshot and model store; replaced MinIO, G-03), teacher (llama.cpp CUDA, started only in the overnight window), trainer (run-to-completion), embed (llama.cpp, CPU), rerank (CPU), worker (runs the ONNX chain, GPU passthrough via nvidia-container-toolkit), api, web (static, served by Caddy), caddy (TLS), prometheus, grafana, loki.
- **Machine**: i7-6800K / 32 GB DDR4 / GTX 1080 Ti 11 GB / ~2 TB SSD (see "Host machine" above). Set Compose memory limits per service to the RAM budget. Nightly `pg_dump` and MinIO backups go off-box.

### P2 — Ingestion / connectors (`bb-connectors`)
A shared fetch layer: `reqwest` with a per-domain token bucket (`governor`), a `robots.txt` parser (`texting_robots`) that is enforced and cannot be bypassed, an honest User-Agent with a contact URL, ETag/If-Modified-Since, retry with jitter, and a snapshot of every fetched page to MinIO plus its content hash. `chromiumoxide` is a headless fallback only for JS-rendered pages where robots/ToS allow it.

Connector trait: `discover(seed) -> Vec<EntityRef>`, `fetch(ref) -> RawDoc`, `parse(RawDoc) -> ParsedRecords{entities, edges, text_blocks}`.

| Source | Access method | What we get | Notes |
|---|---|---|---|
| **MusicBrainz** | Official API / monthly DB dump | Canonical bands, members, releases, labels, relationships | Spine of the entity graph. Mirror the dump locally. |
| **Wikidata** | SPARQL + dumps | IDs, genres, members, "described by" links | Cross-ID resolution |
| **Wikipedia** (all languages) | MediaWiki API | Prose about controversies | Pull de/pl/ru/uk/fi/el/fr/pt/es pages via langlinks |
| **Discogs** | Official API (token, 60 req/min) | Labels, credits, splits, catalogs | Label is a key signal |
| **Metal Archives** | HTML scrape at a low rate, robots-compliant | Lineups, lyrical themes, label, splits, member side-bands | No API and sits behind Cloudflare. Crawl slowly (~1 req / 5–10 s), follow robots.txt and cache aggressively. No outreach for now (personal project). Back off immediately if blocked. The "lyrical themes" field is a strong signal. |
| **Last.fm** | Official API | User tags (e.g. "nsbm", "rac") | A weak crowd signal |
| **Bandcamp** | Public pages, robots-compliant | Label rosters, tags, release text | No official API |
| **News** | GDELT DOC API + publisher RSS | Investigative articles, cancellations | Multilingual |
| **Antifascist / watchdog research** | Curated URL list, manual-assisted ingest | Researched profiles and lists | Highest-value source. Store as "secondary research" with source-reputation weighting. |
| **Bluesky** | AT Protocol (open) | Band/member statements | Fully open |
| **Reddit** | Official API (OAuth, non-commercial tier) | Discussions | Low weight, used as leads only |
| **X / Instagram / Facebook** | Out of scope for v1 | — | API cost or ToS prohibits it. Users can submit tips with URLs instead. |
| **RateYourMusic** | **Excluded** | — | robots/ToS forbid it. Last.fm + Discogs cover genre/tag needs. |

**Crawl strategy**: seed from MusicBrainz + Metal Archives genre lists → BFS outward along graph edges (members → other bands, labels → rosters, splits). The priority queue is weighted by proximity to entities already flagged and by user search demand. Re-crawl intervals by tier (T3/T4 weekly, T0 quarterly); statement-carrying sources (news, Bluesky) are re-checked more often for rated bands. Re-*analysis* is separate and cheap: it runs as soon as new relevant evidence arrives.

### P3 — Processing & RAG prep (`bb-pipeline`)
- **Normalization**: html → text (`readability`-style extraction + `scraper`), language detection (`whatlang`/`lingua`), Unicode NFKC.
- **Entity resolution**: deterministic first (shared MB/Wikidata/Discogs/MA IDs), then fuzzy (trigram name + country + years + shared members) with a match score. Matches below the threshold go to a human merge queue. *Name collisions are the #1 false-positive risk*: there are many bands with the same name.
- **Chunking**: ~512 tokens with overlap, split on section/paragraph boundaries. Each chunk carries entity mentions found with a gazetteer from the alias table (`aho-corasick`).
- **Embeddings**: **BAAI/bge-m3** (multilingual, 1024-d) and **bge-reranker-v2-m3** for reranking, both served on CPU (llama.cpp GGUF or TEI CPU image). Stored in pgvector with an HNSW index. Embedding runs as a background batch job, so CPU speed is acceptable.

### P4 — Analysis engine (`bb-analysis`)
Runs per band, triggered by new data or a user request.

1. **Retrieve**: hybrid retrieval. pgvector kNN with targeted query templates ("nazi", "NSBM", "fascist", "white power", "88", "Hitler", "national socialist", "neo-Nazi", "racist", "antisemitic", plus their translations in ~12 languages), combined with Postgres full-text search, plus every chunk that mentions the entity. Rerank, then keep the top N.
2. **Claim extraction (transformer chain)**: S1 relevance gate (drops chunks with nothing relevant) → S2 token-classification span tagger (`EVIDENCE`, `SPEAKER`, `REL_ENTITY`, `DATE`; quotes are byte-offset slices of the source) → S3 classifier for `claim_type ∈ {self_identification, lyrics, imagery, statement, member_org_membership, conviction, label_affiliation, festival, split, disavowal, accusation_only, denial}` and polarity → S4 cross-encoder deciding whether the span is about *this* band (target facts and same-name entities as input). All models are fine-tuned XLM-R-base, ONNX, run with `ort`.
3. **Verification pass**: S5, a multilingual NLI model (mDeBERTa-v3), checks each claim's quote window against a templated hypothesis per claim type. It is a different architecture from the extractor, so it does not share its blind spots. The verbatim check remains as an invariant.
4. **Graph propagation**: one-hop and two-hop association features from `edge` (shared members with T3/T4 bands, label share, splits, festivals). Damped and capped, so association alone can never produce a rating above T2.
5. **Scoring**: a feature vector (counts and weights per claim type, source reputation, independent-source count, disavowal present, association features) goes to a **gradient-boosted model** trained on reviewed band-level labels (the reference set), retrained in the weekly loop. Recency features do not feed the tier-setting heads, so a band going quiet cannot lower its tier. Train with LightGBM in the `trainer` under `train/` (Python is fine offline; evaluation in `eval/`) and export to **ONNX**; serve it in Rust with `ort`. Then calibrate (isotonic). **Hard rules** wrap the model: e.g. T4 requires ≥1 verified explicit claim from ≥2 independent domains. The rule trace is stored.
6. **Summary**: a neutral paragraph **assembled from templates** using *only* the verified claims, with inline citation markers that must resolve to stored claims. Templates cannot invent people, numbers or stronger wording.
7. **Versioning**: every claim and assessment records the version of every stage model, the rules and the scorer, so any result can be traced, re-derived or rolled back.
8. **Change over time**: new relevant evidence about a band triggers re-analysis immediately (incremental: only new chunks go through the chain). Each assessment carries an evidence timeline (latest supporting and refuting dates, trajectory). A dated disavowal moves a band to T1; new ties after it are flagged `disavowal_contradicted`. **Dormant ties** (old evidence, implicated members gone, band still active) are shown on the page and sent to review but **never lower a tier**. The band page shows its tier history, with each change labelled by cause (new evidence, disavowal, review decision, or `method_change` when only our models changed).

### P5 — Review & moderation console (`web/admin` + `bb-api` admin routes)
- Queues: new T3/T4/T1 assessments, entity-merge candidates, disputes, user tips.
- The reviewer sees claims side by side with the archived snapshot, can approve or reject individual claims, override the tier with a written reason, and publish.
- Roles: admin, reviewer, viewer. Auth: OIDC (e.g. Authentik or Keycloak in Compose) for staff. The public site has no login in v1.
- A full audit log of every publish and override.

### P6 — Public API & web front end (`bb-api`, `web/`)
- **API**: axum, `utoipa` for OpenAPI generation, then `openapi-typescript` / `orval` to generate a typed TS client. Endpoints: `GET /bands?q=` (search with pg_trgm and aliases), `GET /bands/{id}`, `GET /bands/{id}/evidence`, `GET /bands/{id}/graph`, `POST /disputes`, `POST /tips`, `POST /bands/{id}/request-analysis` (rate-limited, behind a captcha). Rate limiting with `tower-governor`.
- **Web**: React 19 + TypeScript + Vite, TanStack Router + Query, Tailwind + shadcn/ui, Cytoscape.js for the association graph, i18n-ready. Pages: search, band profile (tier badge, summary, evidence timeline, graph, sources and coverage), methodology/FAQ, dispute form, about/contact. For SEO, prerender band pages (React Router v7 framework mode, or a static prerender step). Can start as an SPA.

### P7 — Evaluation & continuous learning (`eval/`, `train/`)
- **No hand-labelling.** Training labels come from (1) **weak signals** (watchdog lists, NSBM label rosters, Metal Archives lyrical themes, Last.fm tags) used for sampling and hard negatives; (2) the **teacher**, Qwen3-8B running locally overnight with the extraction and verification prompts, producing silver labels for every stage; (3) the owner's **review clicks** (approve, reject, wrong subject, override, plus ~20 weekly spot checks of random T0/T2 and hard-negative results), which outrank teacher labels and are the only labels used for evaluation.
- **Reference set** (replaces the 500-band hand-labelled gold set): grows from clicks, split by group into train/validation/sealed test. Until it holds ≥ 30 T3/T4 and ≥ 100 other bands, metrics are **provisional** (student vs teacher) and every promotion needs the owner's approval.
- **Continuous loop**: crawl → teacher labels a sample (uncertain, disagreeing, under-covered, fresh and random chunks) → weekly retrain from base checkpoints (never on the model's own predictions) → candidate → **promotion gate** (beats the active model, zero T3/T4 false positives on reviewed negatives, INT8 parity, churn ≤ 2% and no T1/T3/T4 change without the owner's click) → re-extract the corpus → re-score.
- Watch for drift with student–teacher agreement on a random nightly sample, per stage and language.
- **Revisit trigger**: if the review backlog is > 200 items or > 30 days old for two weeks, revisit the review-click approach.

### P8 — Ops, legal & trust
- **Legal**: get counsel review on defamation exposure (US/EU), GDPR (data about *persons*: members are individuals, so we need a lawful-interest assessment, erasure/rectification handling and a data minimisation policy), and source ToS. Publish a methodology page and a corrections policy, with a dispute SLA (e.g. 14 days).
- **Security**: secrets in `.env` with sops/age, Caddy TLS, rate limits, staff-only admin on a separate subdomain, behind OIDC. Expect harassment and brigading: captcha on public POSTs, no public comments.
- **Observability**: tracing → Loki/Tempo, Prometheus metrics (crawl rates, queue depth, chain latency per stage, teacher labels per night, GPU mode and usage, drift metrics, review load), Grafana alerts.

---

## Roadmap

| Phase | Weeks | Deliverable |
|---|---|---|
| **0. Setup** | 1 | Repo, Cargo workspace, Compose with Postgres/object store/llama.cpp (CUDA sm_61 teacher, CPU embeddings), sm_61 checks for ONNX Runtime CUDA and PyTorch, CI, first migrations |
| **1. Graph spine** | 2–4 | MusicBrainz dump + Wikidata + Discogs connectors, entity resolution, admin CLI. ~50k bands in the DB. |
| **2. Text sources** | 4–6 | Wikipedia (multi-language), Metal Archives (slow crawl), news (GDELT), watchdog list ingest, chunking + embeddings |
| **3. Analysis MVP** | 6–9 | Teacher labelling of a first sample → first chain models (S1–S5) trained on teacher labels → retrieval → chain → rule-based tiering → template summaries (provisional results) |
| **4. Learning loop + scorer** | 8–11 | Minimal review screens (claim approve/reject, tier review, spot checks, model-update approval; the full console follows in phase 5) → review clicks → reference set, model registry, promotion gate, weekly retrain, temporal tracking and tier history, LightGBM → ONNX scorer |
| **5. Review console** | 10–12 | Moderation queues, claim approval, publish flow, audit log |
| **6. Public site beta** | 12–15 | Search, band profile, evidence, graph, disputes; closed beta with trusted testers |
| **7. Hardening + launch** | 15–18 | Legal review, load test, backups/DR drill, Bluesky/Reddit/Last.fm connectors, public launch |

---

## Key risks & mitigations
- **False positives / defamation** → evidence-first design, extractive quotes, NLI verification, human review for T1/T3/T4, association capped at T2, zero-FP promotion gate, dispute flow, legal review.
- **Teacher errors learned by the chain** → clicks outrank teacher labels, teacher precision tracked against clicks, provisional metrics labelled as such, owner approval for promotions while provisional.
- **Stale ratings** → event-driven re-analysis, tier history, dormancy shown (never auto-lowering).
- **Name collisions** → ID-based resolution, human merge queue, show disambiguating data (country, years, members) on every page.
- **Metal Archives access** (Cloudflare, no API) → slow polite crawl and caching. MusicBrainz + Discogs give a usable graph if MA access is lost.
- **Multilingual evidence** → bge-m3 + multilingual encoders (XLM-R, mDeBERTa), per-language drift and teacher-precision metrics, the stored quote shown with an opus-mt machine translation.
- **Coded language** (88, 14, Black Sun, "Wotan" symbolism and other dog whistles) → a curated lexicon drawn from ADL/Hope not Hate hate-symbol databases, fed into retrieval, teacher sampling and the teacher's prompts (so the chain learns the terms), maintained by reviewers.
- **GPU limits (1080 Ti)** → small encoders in FP32 (GPU) or INT8 (CPU), teacher only overnight, training weekly. Small models are weaker at pronouns, satire and fine distinctions; those land in `unclear` for review. Pascal support in ONNX Runtime and PyTorch is a Phase 0 check, with a CPU fallback.

## Verification (end-to-end)
1. `docker compose up` brings up all services, and health checks pass (`/healthz` on api and worker, embed and rerank `/health`). `nvidia-smi` inside the worker container shows the 1080 Ti, and the worker reports the ONNX execution provider in use. `bb-cli gpu mode teacher` starts the teacher and `/health` passes.
2. `bb-cli seed --source musicbrainz --limit 1000` creates entities and edges; spot-check entity resolution on known multi-ID bands.
3. `bb-cli analyze --band <known T4 band>` and `--band <known dark-but-not-fascist band>` give the expected tiers, with valid citations that open archived snapshots.
4. The promotion gate passes on the reference set: zero T3/T4 false positives on reviewed negatives, T4 recall ≥85%, citation validity 100% (provisional numbers until the reference set reaches its minimum size).
5. Temporal: a fixture band that goes quiet shows a dormancy note and keeps its tier; a fixture disavowal moves it to T1; new evidence after that yields `disavowal_contradicted`; the history lists each change with its cause.
6. Web: search → band page → evidence → dispute submission shows up in the admin queue; publish flow writes the audit log.
7. Load test (k6) on the public API: p95 < 300 ms for band pages at 200 RPS.

## Open items to confirm later
- Project/brand name and domain (still deciding).
- Export this plan to `/home/komatsu/git/mine/PLAN.md` (this needs plan mode to be off).
- More planning to come (the user has further areas to plan before any coding starts).
