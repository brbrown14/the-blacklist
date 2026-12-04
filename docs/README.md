# The Blacklist — architecture and implementation docs

Detailed design for the metal band extremism research platform. The project is named **The Blacklist**. It is a **personal project, run privately until further notice** (see G-13 in [00/decisions.md](00-system-architecture/decisions.md)); the public-launch parts of the design are kept but deferred. The high-level plan these docs elaborate is [`../the-blacklist.md`](../the-blacklist.md).

No application code exists yet. These docs are the specification the code will be written against.

## Folders

| Folder | Source-plan section | Covers |
|---|---|---|
| [00-system-architecture](00-system-architecture/README.md) | Architecture overview, hardware, roadmap, risks | System shape, shared contracts, model serving, global decisions, roadmap |
| [01-foundation-data-model](01-foundation-data-model/README.md) | P1 | Schema, migrations, job queue, workspace, Compose, config |
| [02-ingestion-connectors](02-ingestion-connectors/README.md) | P2 | Fetch layer, connectors per source, crawl scheduling, snapshots |
| [03-processing-rag-prep](03-processing-rag-prep/README.md) | P3 | Normalisation, entity resolution, chunking, mentions, embeddings |
| [04-analysis-engine](04-analysis-engine/README.md) | P4 | Retrieval, the run-time transformer chain (claim extraction, verification), graph, scoring, template summaries, temporal tracking |
| [05-review-moderation](05-review-moderation/README.md) | P5 | Review queues, staff auth, admin API, console, audit log |
| [06-public-api-web](06-public-api-web/README.md) | P6 | Public API, abuse protection, web app, wording rules, search |
| [07-evaluation-gold-set](07-evaluation-gold-set/README.md) | P7 | Reference set (from review clicks), metrics, harness, continuous learning (teacher, retrain, promotion gate), scorer training, gates |
| [08-ops-legal-trust](08-ops-legal-trust/README.md) | P8 | Security, observability, backup, legal and privacy input, policies, runbooks |

Every section folder has the same five files, plus its own specs:

| File | Content |
|---|---|
| `README.md` | Scope, boundaries, inputs and outputs, list of docs |
| `architecture.md` | Component design and diagrams |
| `tech-stack.md` | Tools, why each was chosen, what was rejected |
| `decisions.md` | Decision records |
| `implementation-plan.md` | Milestones, tasks, acceptance criteria, tests |

## Reading order

1. [00 README](00-system-architecture/README.md), including the table of **departures from the source plan**.
2. [System context](00-system-architecture/system-context.md) and [data flow](00-system-architecture/data-flow.md).
3. [Cross-cutting contracts](00-system-architecture/cross-cutting-contracts.md) and [schema](01-foundation-data-model/schema.md). Everything else refers to these two.
4. [Global decisions](00-system-architecture/decisions.md), including the open decisions that need an owner.
5. Section folders in pipeline order, 02 → 08.
6. [Roadmap](00-system-architecture/roadmap.md) and [Phase 0 plan](00-system-architecture/implementation-plan.md) when ready to start building.

## Conventions

- Diagrams are Mermaid, inline in the Markdown.
- Decision IDs: `G-` global, `F-` 01, `I-` 02, `P-` 03, `A-` 04, `R-` 05, `W-` 06, `E-` 07, `O-` 08. Open decisions for the owner are `OD-`. Risks are `R-nn` in the [risk register](00-system-architecture/risk-register.md).
- Where a section doc and folder `00` or [`01/schema.md`](01-foundation-data-model/schema.md) disagree, `00` and the schema win.
- A dagger (†) or the word *unverified* marks a fact that could not be confirmed against upstream documentation while writing and must be checked before it is relied on. Versions are pinned in Phase 0.
- Estimates (RAM, VRAM, throughput, sizes) are labelled as estimates. Phase 0 replaces them with measurements.

## Coverage matrix

Each item of the source plan and the doc that details it.

| Source-plan item | Doc |
|---|---|
| Hardware constraint: run-time transformer chain (ONNX, `ort`), Pascal FP32/INT8, teacher (llama.cpp, overnight), training, CPU embeddings, GPU modes, throughput, escalation | [00/model-serving.md](00-system-architecture/model-serving.md), [00/decisions.md](00-system-architecture/decisions.md) G-15, G-05 |
| Host machine RAM and disk budget | [01/compose-topology.md](01-foundation-data-model/compose-topology.md) |
| Vector storage `halfvec(1024)` | [01/schema.md](01-foundation-data-model/schema.md), [01/decisions.md](01-foundation-data-model/decisions.md) F-01 |
| Design principle: evidence engine | [00/README.md](00-system-architecture/README.md), [04/scoring.md](04-analysis-engine/scoring.md) |
| Rating taxonomy and publish rules | [00/cross-cutting-contracts.md](00-system-architecture/cross-cutting-contracts.md), [04/scoring.md](04-analysis-engine/scoring.md), [06/pages.md](06-public-api-web/pages.md) |
| Architecture overview | [00/system-context.md](00-system-architecture/system-context.md), [00/architecture.md](00-system-architecture/architecture.md), [00/data-flow.md](00-system-architecture/data-flow.md) |
| Sub-project layout | [01/workspace-layout.md](01-foundation-data-model/workspace-layout.md) |
| P1 Rust stack | [01/tech-stack.md](01-foundation-data-model/tech-stack.md) |
| P1 core tables | [01/schema.md](01-foundation-data-model/schema.md), [01/migrations.md](01-foundation-data-model/migrations.md) |
| P1 job queue | [01/job-queue.md](01-foundation-data-model/job-queue.md) |
| P1 Compose services | [01/compose-topology.md](01-foundation-data-model/compose-topology.md) |
| P2 shared fetch layer | [02/fetch-layer.md](02-ingestion-connectors/fetch-layer.md) |
| P2 connector trait | [02/connector-trait.md](02-ingestion-connectors/connector-trait.md) |
| P2 source table (each source) | [02/sources/](02-ingestion-connectors/sources/README.md) |
| P2 crawl strategy and re-crawl intervals | [02/crawl-scheduler.md](02-ingestion-connectors/crawl-scheduler.md) |
| P2 snapshots | [02/snapshot-storage.md](02-ingestion-connectors/snapshot-storage.md) |
| P3 normalisation | [03/normalization.md](03-processing-rag-prep/normalization.md) |
| P3 entity resolution | [03/entity-resolution.md](03-processing-rag-prep/entity-resolution.md) |
| P3 chunking and mentions | [03/chunking.md](03-processing-rag-prep/chunking.md), [03/mention-tagging.md](03-processing-rag-prep/mention-tagging.md) |
| P3 embeddings | [03/embedding-pipeline.md](03-processing-rag-prep/embedding-pipeline.md) |
| P4.1 retrieve | [04/retrieval.md](04-analysis-engine/retrieval.md) |
| P4.2 claim extraction (chain S1–S4, S6; teacher prompts) | [04/claim-extraction.md](04-analysis-engine/claim-extraction.md) |
| P4.3 verification (S5 NLI) | [04/verification.md](04-analysis-engine/verification.md) |
| P4.4 graph propagation | [04/graph-propagation.md](04-analysis-engine/graph-propagation.md) |
| P4.5 scoring | [04/scoring.md](04-analysis-engine/scoring.md), [07/scorer-training.md](07-evaluation-gold-set/scorer-training.md) |
| P4.6 summary (templates) | [04/summary-generation.md](04-analysis-engine/summary-generation.md) |
| P4.7 versioning | [00/cross-cutting-contracts.md](00-system-architecture/cross-cutting-contracts.md), [04/assessment-lifecycle.md](04-analysis-engine/assessment-lifecycle.md) |
| P4.8 change over time: event-driven runs, evidence timeline, dormant ties, tier history | [04/temporal-tracking.md](04-analysis-engine/temporal-tracking.md), [00/decisions.md](00-system-architecture/decisions.md) G-18, OD-10 |
| P5 queues | [05/queues-and-workflows.md](05-review-moderation/queues-and-workflows.md) |
| P5 reviewer view | [05/console-ux.md](05-review-moderation/console-ux.md) |
| P5 roles and auth | [05/authn-authz.md](05-review-moderation/authn-authz.md) |
| P5 audit log | [05/audit-log.md](05-review-moderation/audit-log.md) |
| P6 API endpoints | [06/api-spec.md](06-public-api-web/api-spec.md), [06/abuse-protection.md](06-public-api-web/abuse-protection.md), [06/search.md](06-public-api-web/search.md) |
| P6 web app and pages | [06/frontend-architecture.md](06-public-api-web/frontend-architecture.md), [06/pages.md](06-public-api-web/pages.md), [06/seo-prerender.md](06-public-api-web/seo-prerender.md) |
| P7 reference set (replaces the hand-labelled gold set), splits | [07/continuous-learning.md](07-evaluation-gold-set/continuous-learning.md), [07/gold-set-spec.md](07-evaluation-gold-set/gold-set-spec.md) |
| P7 continuous loop: weak signals, teacher, spot checks, retrain, promotion gate, drift | [07/continuous-learning.md](07-evaluation-gold-set/continuous-learning.md), [00/decisions.md](00-system-architecture/decisions.md) G-16, G-17 |
| P7 harness and metrics | [07/harness.md](07-evaluation-gold-set/harness.md), [07/metrics.md](07-evaluation-gold-set/metrics.md) |
| P7 CI runs | [07/ci-gates.md](07-evaluation-gold-set/ci-gates.md) |
| P8 legal | [08/legal-and-privacy.md](08-ops-legal-trust/legal-and-privacy.md), [08/public-policies.md](08-ops-legal-trust/public-policies.md) |
| P8 security | [08/security.md](08-ops-legal-trust/security.md) |
| P8 observability | [08/observability.md](08-ops-legal-trust/observability.md) |
| Backups | [08/backup-dr.md](08-ops-legal-trust/backup-dr.md) |
| Roadmap | [00/roadmap.md](00-system-architecture/roadmap.md), [00/implementation-plan.md](00-system-architecture/implementation-plan.md) |
| Key risks and mitigations | [00/risk-register.md](00-system-architecture/risk-register.md) |
| Coded language lexicon | [04/retrieval.md](04-analysis-engine/retrieval.md), [01/schema.md](01-foundation-data-model/schema.md) `lexicon_term` |
| Verification (end-to-end) steps | [00/roadmap.md](00-system-architecture/roadmap.md) exit criteria, each section's `implementation-plan.md` |
| Open items: name and domain | [00/decisions.md](00-system-architecture/decisions.md) OD-1 |
