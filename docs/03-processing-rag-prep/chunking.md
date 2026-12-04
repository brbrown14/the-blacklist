# Chunking

Splits a normalised document into `chunk` rows. Target size about 512 bge-m3 tokens, cut on structure, with a small overlap.

## Parameters

| Parameter | Value | Reason |
|---|---|---|
| Tokenizer | bge-m3's own (`tokenizer.json`, XLM-RoBERTa SentencePiece), loaded with the `tokenizers` crate | Counts match what the embed and rerank servers see |
| `target_tokens` | 480 | Leaves room for the context header added at embed time |
| `max_tokens` | 512 | Hard ceiling per chunk. The run-time chain (section 04, G-15) uses encoders with a 512-token window, so a chunk must fit one window in their tokenizers too (see "Encoder token budget" below). The offline teacher allows ≤ 1.5k tokens of evidence per call, so one chunk always fits it. |
| `min_tokens` | 64 | Smaller tails are merged into the previous chunk when the sum stays ≤ 600; the ceiling is relaxed to 600 only for this case |
| `overlap_tokens` | 64, rounded to whole sentences, at most 2 sentences | A statement split across a boundary appears whole in one of the two chunks |
| `max_chunks_per_doc` | 400 | Longer documents are truncated; `source_doc.parse_status` stays `parsed` and the truncation is recorded in the job log and a metric |
| `chunker_version` | 1 | Bumped by any change to these rules or to cleaning |

`token_count` stores the count of the chunk text alone (no special tokens, no header). Other tokenizers count differently; section 04 budgets for that rather than re-tokenising here.

### Encoder token budget (run-time chain)

The chain models read a chunk together with a target card and special tokens, and their tokenizers are not all bge-m3's:

| Consumer | Tokenizer | Window | What must fit |
|---|---|---|---|
| S1 relevance, S2 span tagger, S3, S4 (XLM-R-base) | XLM-R SentencePiece. bge-m3 is built on XLM-R and its vocabulary is expected to be the same, but its `tokenizer.json` may differ in special tokens and normalisation (*unverified*) | 512 | S1: card (≤ ~96 tokens) + separators + chunk. A 512-token chunk does **not** fit with the card; S1 then scores two overlapping windows and takes the max. S2 sees the chunk alone |
| S5 verifier (mDeBERTa-v3-base) | mDeBERTa's own SentencePiece, a **different** vocabulary | 512 | card + chunk window around the quote (whole chunk when ≤ 400 tokens, else ±200 tokens) + hypothesis |
| Teacher (Qwen3-8B, offline) | Qwen's tokenizer | 8,192 | not a constraint at 512 bge-m3 tokens |

**Check (Phase 2, then on every `chunker_version` or chain base-model change):** tokenise a sample of 1,000 chunks per script with the XLM-R and mDeBERTa tokenizers and report the ratio to `token_count` (p50, p99, max). If more than 1% of chunks exceed 512 tokens in the XLM-R tokenizer, lower `target_tokens`/`max_tokens` for the affected scripts or make S2 window like S1; the decision is recorded as a P- ADR. Until measured, the windowing in `../04-analysis-engine/claim-extraction.md` is the safety net.

## Algorithm

```mermaid
flowchart TB
  a["Blocks in document order"] --> b["Track heading stack → heading_path"]
  b --> c["Group blocks into sections<br/>(a heading closes the previous section)"]
  c --> d{"section ≤ target?"}
  d -->|yes| e["Pack: add following sections of the same parent<br/>while total ≤ target"]
  d -->|no| f["Split at paragraph boundaries"]
  f --> g{"paragraph ≤ max?"}
  g -->|no| h["Split at sentence boundaries (UAX #29)"]
  h --> i{"sentence ≤ max?"}
  i -->|no| j["Split at whitespace nearest to target"]
  g -->|yes| k["Greedy pack paragraphs to target"]
  i -->|yes| k
  j --> k
  e --> l["Add overlap from previous chunk<br/>(same section only)"]
  k --> l
  l --> m["Merge undersized tail"]
  m --> n["Emit chunk: seq, heading_path, text, lang, token_count"]
```

Rules:

1. **Boundaries in order of preference**: section (heading) → paragraph/block → sentence → whitespace. A cut is never made inside a word, inside a grapheme cluster, or inside a link range.
2. **Packing across sections** happens only between siblings under the same parent heading, and never across an `h1`/`h2`. A short "Controversy" section is not glued to "Discography".
3. **Overlap** is taken from the end of the previous chunk only when both chunks are in the same section. It never crosses a heading, a table, or a lyrics block.
4. **Headings** are not chunk text on their own. They go into `heading_path` (`History > 1994–1999 > Controversy`, at most 4 levels, each truncated to 80 characters). A heading with no body before the next heading is dropped.
5. **Blocks are joined** with `\n\n` between paragraphs and `\n` between list items and lyric lines. The joined string is `chunk.text`.
6. **Language**: chunk language is detected on the final chunk text using the decision order in [normalization.md](normalization.md).
7. Chunks get `seq` 0, 1, 2 … in document order. IDs are UUIDv7 generated at insert.

## `chunk.text` holds source text only

No title, heading or metadata is prepended to `chunk.text` (ADR P-02). Reasons: quotes must be found verbatim in the chunk and must exist in the snapshot; byte offsets must mean something to a reviewer; and the header format can then change without re-chunking.

Context is added at the point of use:

| Consumer | Input composed as |
|---|---|
| Embedding | `{doc title}\n{heading_path}\n\n{chunk.text}` (format `i1`; see [embedding-pipeline.md](embedding-pipeline.md)) |
| Reranker, chain, teacher prompt | Section 04 passes title, source domain, date and `heading_path` as separate labelled fields (to the reranker and the teacher); the chain sees the target card and the chunk text, and only chunk text is quotable |

## Special block kinds

### Profile fields (`Field`)

All `Field` blocks of a structured page form one chunk with `heading_path = "Profile"`, one `Label: value` line each, in source order. Example for a Metal Archives band page: country, location, status, formed in, genre, lyrical themes, current label, years active. If it exceeds `max_tokens` (rare), it is cut between lines.

Keeping fields together matters: "Lyrical themes: …" next to "Genre: …" and "Label: …" is far more useful to retrieval and to the extraction models than three orphan lines.

### Tables

| Case | Handling |
|---|---|
| Small table (≤ target) | One chunk. Each row is linearised as `Header1: cell; Header2: cell; …`, one row per line. |
| Large table | Cut between rows. Every chunk repeats nothing in `text`; the column names are already in each linearised row, so each chunk stands alone. |
| Discography, line-up and tour tables on structured sources | Usually **not** chunked at all: they are already edges (`released_on`, `member_of`, `played_at`). The connector omits them from text blocks unless a cell has free-text notes. |
| Table caption | Becomes the last element of `heading_path` |

### Lists

- Items are kept whole; a cut falls between items.
- The paragraph immediately before a list (its lead-in, e.g. "The following bands played:") is repeated as the first line of every chunk that continues the list. This repetition is real source text, so quotes from it still verify.
- Nested items keep their `- ` / `  - ` prefix.
- Lists of names (festival bills, rosters) are evidence of association, but most come in as edges. When they arrive as text they are chunked like any list; mention tagging then links every band named.

### Lyrics

| Rule | Detail |
|---|---|
| Unit | One song per `Lyrics` block; `heading_path = "Lyrics > {release} > {song title}"` |
| Cuts | Between stanzas (blank line). A stanza longer than `max_tokens` is cut between lines. Never inside a line. |
| Overlap | None. Repeating stanzas would double-count refrains. |
| Packing | Songs are never packed together, even when short. One song, one or more chunks. |
| Language | Detected per chunk, independent of the page language |
| Minimum | A song under `min_tokens` is still its own chunk (the exception to tail merging) |

Line breaks are preserved as `\n`, since a quoted lyric must match the source line for line.

### Quotes and captions

`Quote` blocks are kept whole when ≤ `max_tokens` and are never separated from the paragraph that introduces them (the attribution, "In a 2003 interview the vocalist said:", is what makes the quote usable). `Caption` blocks attach to the preceding paragraph's chunk.

### Short posts (Bluesky, Reddit)

One post is one chunk, regardless of size. A Reddit thread is chunked per comment with `heading_path = "{thread title} > comment by {author handle hash}"`; author handles are not stored in clear in `heading_path` (data minimisation, G-12).

## Writing chunks

In one transaction (see [architecture.md](architecture.md)):

1. `SELECT chunk_version … FOR UPDATE` on the document; stop if already at the current version.
2. Insert chunks: `embedding = NULL`, `embed_status = 'pending'` (or `'deferred'` under the volume filter), `lexicon_hits` from the lexicon counter.
3. Insert `chunk_mention` rows and derived `doc_entity (relation = 'mentions')` rows.
4. `UPDATE source_doc SET chunk_version = $v, language = COALESCE(language, $lang)`.
5. Enqueue `chunk.embed` in batches of ≤ 64 chunk IDs with the priority from [embedding-pipeline.md](embedding-pipeline.md).

`chunk.tsv` is a generated column; Postgres fills it.

## Re-chunking

A new `chunker_version` does not rewrite history.

| Document | Action |
|---|---|
| `pinned = true` (cited by a claim) | **Never re-chunked.** Claims hold `chunk_id` and byte offsets. |
| Not pinned, `is_latest` | `bb-cli pipeline rechunk --from-version N` deletes its chunks (mentions cascade) and enqueues `doc.chunk`. Needs the parsed-text artefact; if it has been evicted, `doc.parse` is enqueued first. |
| Not pinned, superseded | Left alone; it will be evicted |

Mixed chunker versions in the table are therefore normal and harmless: retrieval does not care how a chunk was cut.

## Expected output

| Source type | Typical chunks per document |
|---|---|
| Structured band page (profile + biography note) | 1–4 |
| Wikipedia article | 5–40 |
| News article | 2–8 |
| Watchdog long-form report | 20–150 |
| Lyrics page | 1–3 per song |
| Social post | 1 |

About 2M chunks from about 1.5M documents in year one, consistent with the sizing in `../01-foundation-data-model/schema.md`.

## Tests

| Test | Checks |
|---|---|
| Invariants (property test over generated block lists) | Every chunk ≤ 600 tokens and ≤ `max_tokens` except merged tails; no empty chunk; `seq` contiguous; concatenating chunks minus overlaps reproduces the document text; all cuts on character boundaries |
| Determinism | Same artefact + same version → byte-identical chunks |
| Structure | Golden files for a Wikipedia article, a Metal Archives page, a long PDF report, a lyrics page, a table-heavy page |
| Heading path | Nested headings, skipped levels (`h2` → `h4`), heading with no body |
| Lyrics | No cut inside a line; no overlap; songs not packed |
| Limits | A 5 MB document stops at 400 chunks and reports truncation |
| Encoder budget | On the 60-page golden set, no chunk exceeds 512 tokens in the XLM-R tokenizer; the per-script ratio report runs in CI |
| Idempotency | Running the handler twice leaves row counts unchanged |
