# 03 — Processing and RAG preparation (P3)

Crate `bb-pipeline`. Turns parsed records into a resolved entity graph and into embedded, mention-tagged chunks that the analysis engine can retrieve.

## Responsibilities

- **Normalisation**: main-content extraction from HTML, cleaning, Unicode NFC, language detection.
- **Entity resolution**: decide when two entity rows are the same real-world thing; execute, log and undo merges; split wrong merges.
- **Chunking**: split normalised text into chunks of about 512 bge-m3 tokens on structural boundaries.
- **Mention tagging**: find which entities each chunk talks about (alias gazetteer + context rules) and count lexicon hits.
- **Embedding**: call the CPU `embed` server, store `halfvec(1024)` vectors, manage the backlog and re-embedding.
- **S1 at embed time**: run the chain's relevance gate (owned by 04, executed here) on new chunks, store `chunk_relevance`, and enqueue `analysis.run` (`trigger = new_evidence`) when new relevant evidence lands for an entity (G-18).

## Not in this section

- Fetching and per-source parsing (`02`). Connectors hand over structured records and text blocks; this section never sees a network.
- Retrieval, reranking, the run-time transformer chain beyond S1, and the offline teacher (`04`, `07`).
- The merge-queue screens and admin routes (`05`). This section provides the functions those routes call.
- Table DDL (`01/schema.md`), embed server flags (`00/model-serving.md`).

## Job handlers owned

| Kind | Queue | Input | Output | Follow-up jobs |
|---|---|---|---|---|
| `er.resolve` | `cpu` | entity ID or an import batch | `entity_external_id` links, auto-merges, `merge_candidate` rows | `analysis.run` for a survivor that inherited claims |
| `doc.chunk` | `cpu` | `doc_id` + its parsed-text artefact | `chunk`, `chunk_mention`, `doc_entity (mentions)`, `chunk.lexicon_hits` | `chunk.embed` |
| `chunk.embed` | `embed` | ≤64 chunk IDs | `chunk.embedding`, `chunk.embed_model`, `chunk_relevance` (S1) | `analysis.run` (`new_evidence`, priority 45, debounced) for entities with a new chunk over `θ₁` |
| `maint.alias_automaton_rebuild` | `maint` | — | new in-memory gazetteer | `maint.mention_backfill` |
| `maint.mention_backfill` | `maint` | alias watermark or entity IDs | `chunk_mention` rows for aliases added after chunks were tagged | — |
| `maint.embed_backfill` | `maint` | — | `chunk.embed` jobs for pending chunks without a live job | `chunk.embed` |
| `maint.lexicon_recount` | `maint` | `lexicon_version` | refreshed `chunk.lexicon_hits` | — |

## Inputs and outputs

| Consumes | From |
|---|---|
| `entity`, `entity_alias`, `entity_external_id`, `edge` rows upserted by connectors | 02 |
| Parsed-text artefact per document (see [normalization.md](normalization.md)) | 02 |
| `lexicon_term` | 05 (maintained by reviewers), seeded by 04 |
| `Embedder` trait and client | 01 / 00 |

| Provides | To |
|---|---|
| One row per real-world entity (`entity_resolved`), merge candidates | 04, 05, 06 |
| `chunk` with `tsv`, `embedding`, `lexicon_hits`; `chunk_mention` | 04 |
| `bb_pipeline::er::{merge, undo_merge, split}` | 05 admin routes, `bb-cli` |
| `bb_pipeline::text::{match_form_with_offsets}` | 04 (verbatim quote check uses the same offset rules) |

## Docs

| Doc | Content |
|---|---|
| [architecture.md](architecture.md) | Components, job flow, idempotency, memory budget |
| [normalization.md](normalization.md) | Parsed-text contract, HTML extraction, cleaning, language detection |
| [entity-resolution.md](entity-resolution.md) | Stages, features, thresholds, merge, undo, split |
| [chunking.md](chunking.md) | Sizes, boundaries, tables, lists, lyrics |
| [mention-tagging.md](mention-tagging.md) | Gazetteer, ambiguity rules, automaton rebuild, lexicon hits |
| [embedding-pipeline.md](embedding-pipeline.md) | Batching, throughput, ordering, yielding, re-embed, volume filter |
| [tech-stack.md](tech-stack.md) | Crates owned by this section |
| [decisions.md](decisions.md) | ADRs P-01 … |
| [implementation-plan.md](implementation-plan.md) | Milestones and acceptance criteria |

## Changes this section needs in 00 / 01

> **Status: accepted.** C1–C7 have since been applied; see "Additions accepted from the section designs" in `../01-foundation-data-model/schema.md` and `../00-system-architecture/cross-cutting-contracts.md`.

Collected in one place so they can be applied to the reference docs. Until then the reference docs win.

| # | Change | Why | Where used |
|---|---|---|---|
| C1 | Bucket `derived`, key `parsed/<doc_id>.json.zst`; type `bb_core::text::ParsedText` | `doc.parse` (02) and `doc.chunk` (03) are in crates that may not depend on each other; the text blocks need a hand-over | [normalization.md](normalization.md) |
| C2 | `source_doc.chunk_version smallint NULL` | Marks a document as chunked and by which chunker; makes `doc.chunk` idempotent and re-chunking selectable | [chunking.md](chunking.md) |
| C3 | `chunk.embed_status text NOT NULL DEFAULT 'pending'` (`pending`, `done`, `deferred`), and the backlog partial index on `embed_status = 'pending'` instead of `embedding IS NULL` | Deferred chunks (volume filter) must not sit in the backlog index for ever | [embedding-pipeline.md](embedding-pipeline.md) |
| C4 | `entity_merge_log.op text NOT NULL DEFAULT 'merge'` (`merge`, `split`) | Splits are logged and reversible in the same table | [entity-resolution.md](entity-resolution.md) |
| C5 | `er.resolve` payload accepts `{entity_id}` or `{batch: {connector, import_id}}`; `chunk.embed` payload v2 adds `target: "current" \| "next"` | Bulk imports must not create one job per entity (F-10); re-embedding writes to `embedding_next` | [entity-resolution.md](entity-resolution.md), [embedding-pipeline.md](embedding-pipeline.md) |
| C6 | Version stamps `chunker_version` (integer) and `er_ruleset_version` (integer); `embed_model` stamp gains an input-format suffix, `bge-m3@<sha>#i1` | Reproducibility of chunks, merges and vectors | all |
| C7 | `maint.mention_backfill`, `maint.embed_backfill`, `maint.lexicon_recount` named explicitly under `maint.*` | — | [architecture.md](architecture.md) |
