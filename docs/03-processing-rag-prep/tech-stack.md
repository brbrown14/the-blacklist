# Tech stack — processing

Exact versions are pinned in Phase 0 (`../00-system-architecture/tech-stack.md`). † = not confirmed against upstream while writing; check before pinning. *unverified* notes say what to check.

## Crates

| Crate | Line | Used for | Why this one | Rejected |
|---|---|---|---|---|
| scraper | current | HTML parsing and DOM walk for generic pages | html5ever underneath; CSS selectors for the boilerplate list | lol_html (streaming rewriter, awkward for scoring nodes) |
| Readability port: `dom_smoothie` † | choose in M2 | Main-content extraction | Port of the well-known Readability algorithm. *unverified*: maintenance state, licence, behaviour on non-English pages. Compare with one alternative port on the 60-page golden set and keep the better; the acceptance check and fallbacks in [normalization.md](normalization.md) apply either way. | Own scorer from scratch; a headless browser's reader mode |
| PDF text: `pdf-extract` † | choose in M2 | Text layer of PDF reports (used by `doc.parse`, listed here because the output contract is ours) | *unverified*: quality on multi-column reports. Fallback: call `pdftotext` (poppler) in the worker image. | OCR (out of scope v1) |
| lingua † | 1 | Language detection | Best published accuracy on short text among Rust options; language set can be restricted. *unverified*: memory with 18 languages in high- vs low-accuracy mode; measure in M2 and pick the mode that fits the budget in [architecture.md](architecture.md). | whatlang (lighter, noticeably weaker on short text; kept as the fallback if memory is a problem) |
| unicode-normalization | current | NFC, NFKC | Standard | — |
| unicode-segmentation | current | Sentence, word and grapheme boundaries (UAX #29) | No model, deterministic | ICU bindings (heavy native dependency) |
| unicode-script, unicode-general-category † | current | Script detection, letter/digit boundary checks | Small tables | regex `\p{…}` classes on the hot path |
| caseless or ICU-free case folding † | current | Unicode case folding for the match form | Must be identical everywhere the match form is built, so it lives in `bb-core::text` | `to_lowercase()` (not full case folding) |
| Unaccent table | own data file | Diacritic stripping in the match form | **Must equal Postgres `unaccent` rules**, since `chunk.tsv` and `name_norm` use them. Generated from the `unaccent.rules` file shipped with the pinned Postgres image; a CI test compares Rust and SQL output on 5,000 strings. | `deunicode` for this purpose (different mapping → mismatches) |
| any_ascii † (or deunicode) | current | Generated transliterations (non-Latin → Latin) | Covers every script with one table. *unverified*: quality for Cyrillic/Greek band names; add a small own table for scholarly vs English romanisation variants. | Full ICU transliterator |
| aho-corasick | 1 | Alias gazetteer, lexicon automaton | Leftmost-longest, contiguous NFA, byte offsets | daachorse (smaller automaton; **evaluate in M4 if memory is tight**), regex sets |
| arc-swap | 1 | Atomic swap of the automaton | Lock-free reads per document | `RwLock` (writer starvation during long builds) |
| tokenizers | current | Token counts with bge-m3's `tokenizer.json`; the encoder-budget check with the XLM-R and mDeBERTa tokenizers ([chunking.md](chunking.md)) | Exact agreement with the model | Character-count heuristics (wrong by 2–4× across scripts) |
| strsim | current | Jaro-Winkler, normalised Levenshtein for ER features | Small, no dependencies | rapidfuzz (not needed at this volume) |
| half | 2 | f32 → f16 conversion | Used by the pgvector crate's `HalfVector` | — |
| pgvector (crate) † | with `halfvec`, `sqlx` | Vector binding | Owned by 01; used here through `bb-db` | — |
| sha2 | current | Block and boilerplate hashes | — | — |
| rayon | 1 | Parallel feature extraction in batch ER; automaton build off the async runtime | — | — |
| proptest, insta | current | Property tests (cleaning, chunk invariants, merge/undo), golden files | — | — |

## Postgres features used

| Feature | For |
|---|---|
| `pg_trgm` (`%` operator, GIN `gin_trgm_ops`, `similarity()`) | ER blocking |
| `unaccent` via `unaccent_immutable()` | Shared match form |
| `phraseto_tsquery('simple', …)` on `chunk.tsv` | Mention and lexicon backfill candidate search |
| `FOR UPDATE` row locks in ID order | Merge safety |
| `halfvec(1024)` | Vector storage |

## Model

| Model | Role | Served by |
|---|---|---|
| BAAI/bge-m3, dense output, CLS pooling, GGUF `Q8_0` or `F16` | Chunk and query embeddings | `embed` (llama-server, CPU, 4 threads) — `../00-system-architecture/model-serving.md` |
| S1 relevance gate (fine-tuned XLM-R-base, ONNX) | Scores new chunks per mentioned entity at embed time, to trigger `analysis.run` (G-18) | in-process in `bb-worker` through `ort` (`bb-core::inference`); GPU FP32 in `inference` mode, CPU INT8 otherwise. Owned by 04 (`claim-extraction.md`) |

No other model is used in this section. In particular there is no NER model and no LLM call. Everything except S1 runs on the CPU; S1 uses the GPU only when the GPU mode allows and otherwise falls back to the CPU, so the section never waits for the GPU.

## Data files (in `crates/bb-pipeline/data/`, versioned with the code)

| File | Content | Source to record |
|---|---|---|
| `boilerplate.toml` | Class/ID patterns removed before extraction | own |
| `link_patterns.toml` | URL → `(source, external_id)` patterns | own |
| `music_cues.toml` | Cue words per language for rule R4 | own |
| `wordfreq/<lang>.txt` | Top 30,000 words per allowed language, for the dictionary-word rule | *unverified*: choose word lists with a licence compatible with the repository's; record origin and licence in the file header |
| `translit/*.toml` | Romanisation variants for Cyrillic and Greek | own, from published standards |
| `unaccent.rules` | Copy of Postgres' rules | pinned Postgres image |

Changing `wordfreq`, `music_cues` or `translit` changes tagging behaviour; a change requires re-running the mention quality checks in [mention-tagging.md](mention-tagging.md).
