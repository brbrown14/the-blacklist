# Implementation plan — processing

Milestones map to roadmap phases 1 and 2 (`../00-system-architecture/roadmap.md`). Entity resolution comes first because teacher labels and the click-built reference set (07) are keyed by entity, so they need stable entity IDs.

```mermaid
flowchart LR
  m1["M1 Text primitives"] --> m2["M2 Normalise + language"]
  m1 --> m3["M3 Entity resolution"]
  m2 --> m4["M4 Chunk + mention tagging"]
  m3 --> m4
  m4 --> m5["M5 Embedding"]
  m5 --> m6["M6 Backfills, re-embed, hardening"]
```

## M1 — Text primitives (Phase 1, week 1)

| Task | Acceptance |
|---|---|
| `bb_core::text`: `nfc`, `match_form`, `match_form_with_offsets`, unaccent table generated from the pinned Postgres image | Rust vs SQL (`unaccent_immutable(lower(normalize(x, NFKC)))`) agree on a 5,000-string corpus; offsets map back to character boundaries (property test) |
| `ParsedText` / `TextBlock` types and zstd JSON codec in `bb-core` | Round-trip test; schema version field honoured |
| Link pattern table and resolver | Unit tests for every pattern incl. malformed URLs |
| Apply contract changes C1–C7 to 00/01 docs and migrations | `xtask schema-check` green |

## M2 — Normalisation and language (Phase 2, week 1)

| Task | Acceptance |
|---|---|
| Boilerplate stripping, Readability-port comparison, fallbacks | 60-page golden set; main text recovered on ≥ 57 of 60; fallback path exercised by tests |
| Cleaning steps with offset maps | Idempotence and NFC property tests |
| PDF text path (with `doc.parse` owner in 02) | 10 sample reports produce paragraph blocks with page headings |
| Language detection with restricted set, inheritance rules | ≥ 97% on the 500-chunk labelled set for chunks ≥ 200 characters; memory measured and written into [architecture.md](architecture.md) |
| Per-domain boilerplate hash set (maint job) | Repeated footer text disappears from chunks on a test domain |

## M3 — Entity resolution (Phase 1, weeks 1–3)

| Task | Acceptance |
|---|---|
| Deterministic linker with guards; transitive links via Wikidata | Three-way join test; each guard produces an `id_conflict` candidate |
| Blocking query, transliteration keys | Finds the true match in top 50 for ≥ 98% of a 300-pair known-match set |
| Feature extractor, scorer, thresholds, `merge_candidate` writer | Worked examples and the 40 collision fixtures in [entity-resolution.md](entity-resolution.md) |
| `er::merge` with full log | Row-level assertions per step of the merge table |
| `er::undo_merge` incl. later-activity rules | Merge → undo round-trip property test green on 1,000 generated graphs |
| `er::split` | Scenario test: conflated upstream record split into two with claims reassigned |
| `er.resolve` handler, single and batch payloads with checkpoint | 50k-entity import resolves in under 30 min on the target host; killed mid-way and resumed without duplicates |
| `bb-cli er {candidates, show, merge, undo, split, audit-sample}` | Manual check |
| **Audit** | 200-pair stratified sample of auto-merges hand-checked: **precision ≥ 99%** (Phase 1 exit). If not met, raise the auto threshold or add a guard; do not ship below target. |

## M4 — Chunking and mention tagging (Phase 2, weeks 2–3)

| Task | Acceptance |
|---|---|
| Chunker with structure rules, overlap, tail merge | Invariant property tests; golden files for five page types |
| Special kinds: fields, tables, lists, lyrics, posts | Dedicated tests per kind in [chunking.md](chunking.md) |
| Alias automaton build, ambiguity flagging, side table, `arc-swap` | Build on the real alias table: **record pattern count, bytes, build time** in [mention-tagging.md](mention-tagging.md); peak memory within the worker limit or the child-process fallback is implemented |
| Two-pass tagger with rules R0–R6 | Unit fixtures per rule; common-word names in lowercase running text yield zero mentions |
| Lexicon automaton and `lexicon_hits` | Fixture with ambiguous-only and mixed documents |
| `doc.chunk` handler (one transaction, idempotent, enqueues embed jobs) | Run twice → identical row counts; killed between commit and ack → no duplicates |
| Delta automaton and `maint.mention_backfill` | New alias added → mentions appear in old chunks within 10 min |
| **Quality sample** | 500 mentions hand-checked: precision ≥ 98% overall, ≥ 95% on ambiguous |

## M5 — Embedding (Phase 2, weeks 3–4)

| Task | Acceptance |
|---|---|
| `chunk.embed` handler: fetch, compose `i1`, sub-batch, validate, normalise, f16, write | Tests with a fake `Embedder`; contract test against the real server (cosine ≥ 0.99 on 20 reference sentences) |
| Priority assignment in `doc.chunk`; `maint.embed_backfill` sweeper | Sweeper respects `max_ready_jobs` and never double-enqueues |
| `CpuModelGate` (with section 04) | Embedding pauses during a held guard; 120 s bound; priority ≥ 70 bypass |
| S1 at embed time and the `new_evidence` trigger with 30-min debounce (S1 itself arrives with the first chain models in Phase 3; until then the lexicon/`about` rule triggers) | Burst of 50 documents about one band → exactly one `analysis.run`; a chunk under `θ₁` triggers nothing; works on the CPU provider |
| Encoder token-budget check ([chunking.md](chunking.md)) | Per-script report of XLM-R and mDeBERTa token counts vs `token_count` on 1,000 chunks per script; PQ-5 answered |
| `bb-cli pipeline {embed-status, embed-backfill, embed-check}` | Manual check |
| First bulk embed, then migration 0007 (HNSW) per the runbook | **≥ 200k chunks embedded; kNN p95 < 100 ms** (Phase 2 exit); measured chunks/s written into [embedding-pipeline.md](embedding-pipeline.md) |

## M6 — Backfills, re-embed and hardening (Phase 2 end, revisited in Phase 7)

| Task | Acceptance |
|---|---|
| `bb-cli pipeline rechunk`, `retag --all` | Pinned documents untouched (test with a cited document) |
| Re-embed path (`target = next`) and swap | Dry run on a 50k-chunk copy: swap with no query errors |
| Volume filter and deferred promotion | Simulated with the threshold lowered to 10k |
| `maint.lexicon_recount` | Changing one term updates only chunks containing it |
| Metrics and alerts from [architecture.md](architecture.md) wired to dashboards (with 08) | Dashboards show live values |
| Load check | 10k documents through `doc.chunk` at steady 2 concurrent jobs without worker memory growth |

## Test strategy

| Level | What | Tool |
|---|---|---|
| Unit | Cleaning, match form, chunk cutting, context rules, scoring | `cargo nextest`, `proptest` |
| Golden | Extraction and chunking on saved pages | `insta` |
| Integration | Handlers, merge/undo/split against real Postgres + pgvector | testcontainers |
| Contract | Embed server parity | Phase 0 check, then nightly |
| Human-checked samples | ER precision (200 pairs), mention precision (500), language (500 chunks) | `bb-cli` sample exporters; results stored under `eval/`. **One-off build checks** at phase exit and after rule changes (OD-11). They are not training labels and not an ongoing task; ongoing quality comes from review clicks (G-16) |

No test in this section needs the GPU or the network. Fixtures are saved pages and parsed-text artefacts; the S1 trigger is tested with a fake classifier or a tiny fixture ONNX model on the CPU provider.

## Dependencies on other sections

| Needs | From | For |
|---|---|---|
| `entity*`, `edge`, `merge_candidate`, `entity_merge_log` migrations (0003–0004) | 01 | M3 |
| `chunk`, `chunk_mention`, `lexicon_term` (0006), HNSW (0007) | 01 | M4, M5 |
| Connectors emitting `ParsedText` and structured records | 02 | M2, M4 (fixtures suffice until then) |
| `embed` server up and verified | 00 Phase 0 | M5 |
| Starting lexicon | 04 / seed data | M4 |
| Rerank guard call sites | 04 | M5 gate (stub until then) |
| Active S1 model, target-card builder and `chunk_relevance` (0008) | 04, 07, 01 | M5 trigger (lexicon rule until then) |
| Merge-queue screens calling `er::merge/undo/split` | 05 | after M3 |

## Risks for this section

| Risk | Sign | Mitigation |
|---|---|---|
| Wrong auto-merge (R-03) | Audit precision < 99%; reviewer "wrong subject" rejections cluster on one entity | Conservative thresholds and guards; reversible merges; audit sample re-run after every rule change |
| Automaton memory peak exceeds the worker limit | OOM kill during rebuild | Child-process build; evaluate a double-array automaton; exclude low-value alias kinds |
| Ambiguous-name noise | Mention precision sample below target | Tighten R4 or drop it (it is the weakest rule); raise retrieval's confidence cut-off |
| Embedding slower than estimated | Phase 0 measurement under 5 chunks/s | Lower-precision quantisation if parity holds; turn the volume filter on early; embed by priority so useful chunks land first |
| Readability port fails on non-English layouts | Golden-set recovery below target | Fallback chain already specified; per-domain selectors for the few high-value watchdog sites |
| Rust and Postgres normalisation drift | CI comparison test fails after an image bump | Regenerate the table; re-normalise affected aliases by maint job |
