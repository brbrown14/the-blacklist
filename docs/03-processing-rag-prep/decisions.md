# Decisions — processing

Format: context → decision → consequences → how to reverse. Global decisions are in `../00-system-architecture/decisions.md`; schema decisions F-01 … F-05 are in `../01-foundation-data-model/decisions.md`.

## P-01 Parsed text is handed over as an object; normalise, chunk and tag run in one job

**Context.** `bb-connectors` (which parses) and `bb-pipeline` (which chunks) may not depend on each other, and the job chain is `doc.parse` → `doc.chunk`. Something has to carry the text blocks between them. Mention disambiguation needs the whole document in view.
**Decision.** `doc.parse` writes a `ParsedText` artefact to `derived/parsed/<doc_id>.json.zst`; the type is in `bb-core`. `doc.chunk` reads it and does normalisation, language detection, chunking, mention tagging and lexicon counting in memory, then writes everything in one transaction.
**Consequences.** One job and one commit per document; no intermediate tables. Re-chunking does not need the connector. The artefact is derived data: it can be evicted and regenerated from the snapshot. Needs a second bucket (change C1).
**Alternatives rejected.** A `doc_text` table (duplicates chunk text in Postgres, several GB); re-parsing the snapshot inside `doc.chunk` (breaks the crate rule).
**Reverse.** Move the artefact into a table; the handler interface does not change.

## P-02 `chunk.text` is source text only; context headers are added at use

**Context.** Prepending title and headings to the chunk improves embeddings. But claims quote the chunk verbatim with byte offsets, and reviewers compare quotes to the snapshot.
**Decision.** Store only cleaned source text. Compose `title + heading_path + text` at embed time (format `i1`); pass context as labelled fields to the reranker and the offline teacher (the run-time chain gets the target card and the chunk text).
**Consequences.** A quote can never come from text we added. The header format is versioned in the embed stamp and can change by re-embedding, without re-chunking. Slightly more work at embed time (a join to the document title).

## P-03 Token-based chunks, 480 target / 512 max / 64 overlap, cut on structure

**Context.** The source plan says about 512 tokens with overlap on section and paragraph boundaries. *Amended 2026-11-24 (G-15):* the run-time extractors are now 512-token encoders (XLM-R-base, mDeBERTa-v3-base), not an 8k-context LLM; the teacher keeps the 8k context.
**Decision.** Count with the bge-m3 tokenizer. Cut at section → paragraph → sentence → whitespace. Overlap ≤ 2 sentences within a section only. Special rules for profile fields, tables, lists and lyrics.
**Consequences.** Chunks are self-contained and one chunk fills one encoder window. The chain's tokenizers are not bge-m3's exactly, and S1 prepends a target card, so the encoder token budget is checked per script ([chunking.md](chunking.md)); S1 and S5 window over long chunks (04). Overlap adds about 10% to chunk volume. Sentence splitting uses UAX #29 with no language model, so abbreviations occasionally cause an early cut; harmless since paragraphs are the usual boundary.
**Reverse.** Parameters are config; a change bumps `chunker_version` and applies to unpinned documents on re-chunk.

## P-04 Entity resolution uses hand-weighted features with a conservative auto-merge band

**Context.** Name collisions are the top false-positive risk (R-03). There is no labelled pair data at the start. Reviewers must be able to see why a pair was proposed.
**Decision.** A point-based score over named features, mapped to `p` by a logistic. Auto-merge only at `p ≥ 0.90` with at least one strong feature (shared members, shared releases, or a cross-link), no negative feature, and neither side protected. `0.10 ≤ p < 0.90` goes to the human queue.
**Consequences.** More pairs in the review queue than a tuned model would produce, and some duplicates stay unmerged for a while; both are acceptable costs. The features and points are stored per candidate, so decisions are explainable and become training data. *Since G-16:* every merge-queue decision (merge, distinct, split) is also exported as an **entity pair in the reference set** (`../07-evaluation-gold-set/continuous-learning.md`), so ER precision is measured from clicks as well as from the 200-pair audit sample.
**Reverse.** Replace the scorer behind `er::score()` with a learned model trained on `merge_candidate` decisions; thresholds and guards stay.

## P-05 Persons and releases are only matched within a resolved band

**Context.** Stage names and release titles repeat across the scene. A wrong person merge moves an organisation membership or conviction onto another human being.
**Decision.** Fuzzy candidates for persons are generated only among members of the same band; for releases only among releases of the same band. Across bands, persons are joined only by deterministic external IDs.
**Consequences.** A musician who appears in two bands under one name, with no shared ID in any source, stays two rows. Association features lose that link until a reviewer merges them or a source supplies an ID. That under-linking is the safe direction.

## P-06 Merges are logged row by row and exactly reversible

**Context.** Any merge policy will sometimes be wrong, and the cost of a wrong merge grows with every claim attached afterwards.
**Decision.** A merge re-points rows and records every changed primary key and the full content of every row it deletes in `entity_merge_log.moved`. The merged entity row stays, with `status = 'merged'`. `undo_merge` replays the log in reverse and has defined rules for rows created after the merge. Splits use the same log (`op = 'split'`).
**Consequences.** Larger log rows (kilobytes to a few megabytes for big entities). The round-trip property (merge then undo = original state) is testable and tested. Undo after much later activity needs reviewer attention for a listed set of rows.

## P-07 Gazetteer matching, not an NER model

**Context.** Mentions must be linked to *our* entity IDs, across a dozen languages, on a CPU that is already busy with embedding and reranking.
**Decision.** Aho-Corasick over the alias table, with boundary checks and context rules.
**Consequences.** Fast (hundreds of MB/s), deterministic, no model to host, works in every script the alias table covers. Cannot find a band we have no alias for; those surface through dense retrieval and tips. Needs 300–600 MB of worker memory.
**Alternative rejected.** Multilingual NER + entity linking: another model on the CPU, weak on band names (which look like common nouns), and it would still need the alias table to link.

## P-08 Ambiguous aliases need context; when in doubt, no mention

**Context.** Many band names are dictionary words or are shared by several bands.
**Decision.** Aliases are flagged `ambiguous` by explicit rules (collision, dictionary word, lexicon term, short, single-token person). An ambiguous match is stored only when a context rule accepts it (page is about the entity, anchored elsewhere in the document, graph neighbours present, or a music cue on a music source), with a case veto first. Unresolvable ties produce no row.
**Consequences.** Recall for common-word band names in general news is lower; those chunks are still reachable by dense and full-text retrieval, and S4 (subject attribution) and the S5 verifier check the subject. Precision target ≥ 95% on ambiguous mentions.

## P-09 Release titles are not in the gazetteer

**Context.** There are far more releases than bands, and titles are mostly ordinary phrases.
**Decision.** Releases are excluded from the automaton. A band's release titles are used only as *neighbour evidence* in context rule R3 (exact match, checked against that candidate's own releases).
**Consequences.** Halves the automaton. No `chunk_mention` rows for releases; a claim about a release is attached to its band, which is what the public page shows anyway.

## P-10 Embedding yields to reranking through an in-process gate

**Context.** Two 4-thread model servers, Postgres and the worker share 12 threads. Reranks are on the critical path of analysis; embedding backfill is not. *Since G-15* the worker also runs the chain on the CPU (INT8) whenever the GPU is in `teacher` or `training` mode, which adds CPU load at night.
**Decision.** `CpuModelGate`: section 04 holds a guard during each rerank call; `chunk.embed` waits for the gate before each 16-input request, for at most 120 s. Jobs at priority ≥ 70 do not wait.
**Consequences.** Embedding loses an estimated 10–20% of wall time (an upper bound from the LLM design, where analysis ran continuously; to be re-measured); analysis latency is protected. Works only within one worker process, which is the deployment today.
**Reverse.** Swap the gate for a Postgres advisory lock if queues are split across processes.

## P-11 Language is detected per chunk within a restricted set, inheriting from the document

**Context.** Pages mix languages; short text defeats detectors; `chunk.lang` is NOT NULL.
**Decision.** Detect within 18 allowed languages. A chunk under 40 letters, or with confidence < 0.70 or margin < 0.15, inherits the document language; the document falls back to the connector's hint, then `und`.
**Consequences.** Fewer confident errors on short text. Languages outside the set are reported as the nearest allowed language or `und`; the set is config and is extended when the `und` share for a domain is high.

## P-12 The backlog lives in `chunk.embed_status`, not in the job table

**Context.** The first embedding pass covers about 2M chunks over several days. One job row per chunk, or even per 64 chunks all enqueued up front, bloats `job` and makes re-prioritising impossible.
**Decision.** `doc.chunk` enqueues jobs for its own chunks; a sweeper tops the queue up to 200 ready jobs from pending chunks in priority order. Under the volume filter (above 5M chunks) ineligible chunks are `deferred` and re-evaluated by the sweeper.
**Consequences.** The queue stays small; priorities can change by changing the sweeper's ordering. Needs the `embed_status` column (change C3).

## P-13 The match form is defined once and must equal Postgres' `unaccent`

**Context.** Names are matched in Rust (automaton, features) and in SQL (`name_norm`, `alias_norm`, `tsv`). If the two disagree on one character, lookups silently miss.
**Decision.** `bb_core::text::match_form` = NFKC → Unicode case fold → unaccent using a table generated from the pinned Postgres image's `unaccent.rules`. A CI test compares Rust and SQL results on a 5,000-string corpus covering every allowed language.
**Consequences.** Upgrading Postgres can change the rules; the CI test catches it, and the fix is to regenerate the table and re-normalise affected aliases.

## P-14 S1 runs at embed time and triggers analysis on new relevant evidence

**Context.** G-18 asks that new evidence about any band, whatever its tier, triggers re-analysis within one crawl cycle. Before, `chunk.embed` enqueued `analysis.run` only for T2+ entities or neighbours of T3/T4 ones, on a lexicon rule, so a T0 band could wait a quarter.
**Decision.** `chunk.embed` runs the S1 relevance gate (04) on each new chunk for each entity it mentions, stores the score in `chunk_relevance`, and enqueues `analysis.run` (`trigger = new_evidence`, priority 45, 30-min debounce) when `p_relevant ≥ θ₁` ([embedding-pipeline.md](embedding-pipeline.md), `../04-analysis-engine/temporal-tracking.md` §1). S1 runs in-process on the GPU in `inference` mode and on the CPU (INT8) otherwise.
**Consequences.** The section is no longer model-free: it depends on the active S1 version owned by 04 and trained in 07. Embedding jobs take a little longer (estimate: seconds per 64-chunk job on the CPU). Before the first S1 model exists, the old lexicon/`about` rule is the trigger.
**Reverse.** Move S1 into `analysis.run` only and go back to the lexicon rule here; new-evidence triggering becomes coarser.

## Open questions for this section

| ID | Question | Needed by | Default |
|---|---|---|---|
| PQ-1 | Which Readability port and which PDF extractor | M2 | Decide on the golden set |
| PQ-2 | Detector accuracy mode vs memory | M2 | High accuracy if it fits in 400 MB, else low accuracy |
| PQ-3 | Retention of parsed-text artefacts | Phase 2 | Keep for pinned and latest documents; evict with the snapshot otherwise |
| PQ-4 | Is the 0.90 / 0.10 band right | Phase 1 exit | Tune on the 200-pair sample; widen the human band before lowering precision |
| PQ-5 | Do chunks fit the chain's 512-token encoders in every script | Phase 2 (before the first chain models, Phase 3) | Keep 480 / 512 and rely on S1/S5 windowing; lower the limits for a script where > 1% of chunks overflow the XLM-R tokenizer ([chunking.md](chunking.md)) |
