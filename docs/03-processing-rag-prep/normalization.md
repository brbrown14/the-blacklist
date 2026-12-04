# Normalisation

Turns what a connector parsed into clean, NFC, language-tagged blocks ready for chunking. Runs inside the `doc.chunk` handler; nothing here is stored except through the chunks.

## Hand-over from connectors: the parsed-text artefact

`doc.parse` (section 02) writes one object per document: `derived/parsed/<doc_id>.json.zst` (change C1 in the [README](README.md)). The type lives in `bb-core::text` so both crates can use it without depending on each other.

```rust
pub struct ParsedText {
    pub v: u8,                         // artefact schema version, currently 1
    pub doc_id: DocId,
    pub title: Option<String>,
    pub lang_hint: Option<String>,     // e.g. Wikipedia edition, <html lang>, feed language
    pub published_at: Option<OffsetDateTime>,
    pub blocks: Vec<TextBlock>,
}

pub struct TextBlock {
    pub kind: BlockKind,
    pub text: String,                  // plain text, or HTML when kind = RawHtml
    pub heading_level: Option<u8>,     // for Heading
    pub label: Option<String>,         // for Field ("Lyrical themes"), Lyrics (song title)
    pub rows: Option<Vec<Vec<String>>>,// for Table; first row is the header
    pub links: Vec<Link>,              // byte ranges in `text` with their href
}

pub enum BlockKind { Heading, Paragraph, ListItem, Table, Quote, Lyrics, Field, Caption, RawHtml }
```

Two styles of connector output:

| Style | Connectors | What they emit | What normalisation does |
|---|---|---|---|
| **Structured** | Metal Archives, Discogs, MusicBrainz annotations, Bandcamp, Last.fm, Bluesky, Reddit, Wikipedia (from the MediaWiki parse tree) | Typed blocks: `Field` for profile fields, `Lyrics`, `Paragraph`, `Heading`, `Table` | Cleaning only |
| **Generic** | News (GDELT/RSS targets), watchdog pages, tip URLs | One `RawHtml` block with the page body | Main-content extraction, then cleaning |

Structured fields are kept as text on purpose. Metal Archives' "Lyrical themes" or a label's self-description are evidence, and the extraction chain (and the offline teacher) reads them like any other passage. The same field is also a weak signal for training (07). They are rendered as `Label: value`.

## Pipeline

```mermaid
flowchart LR
  a["ParsedText"] --> b{"block kind"}
  b -->|RawHtml| c["Main-content extraction"]
  c --> d["DOM walk → typed blocks"]
  b -->|typed| e["Clean"]
  d --> e
  e --> f["Drop boilerplate + duplicate blocks"]
  f --> g["NFC"]
  g --> h["Document language"]
  h --> i["Blocks → chunker"]
```

## Main-content extraction (generic HTML)

1. Parse with `scraper` (html5ever). Reject bodies over 5 MiB (the fetch layer already caps size; this is a second guard).
2. Remove outright: `script`, `style`, `noscript`, `template`, `svg`, `iframe`, `form`, `nav`, `footer`, `aside`, `header` that is not inside `article`, and elements whose `id`/`class`/`role` match the boilerplate pattern list (`cookie`, `consent`, `newsletter`, `share`, `social`, `related`, `comment`, `sidebar`, `breadcrumb`, `advert`, `banner`). The list is data in `crates/bb-pipeline/data/boilerplate.toml`.
3. Run a Readability-style scorer (crate chosen in M2, see [tech-stack.md](tech-stack.md)) to pick the article node.
4. **Acceptance check**: accept the article node when it has at least 200 characters and at least 25% of the visible text left after step 2. Otherwise fall back to the largest `article`/`main`/`[role=main]` element, then to `body` after step 2. The method used is counted in `bb_pipeline_extract_fallback_total`.
5. Walk the chosen node in document order and emit blocks:

| HTML | Block |
|---|---|
| `h1`–`h6` | `Heading` with level |
| `p`, text-bearing `div` | `Paragraph` |
| `li` | `ListItem` (nesting flattened; the depth is kept as a prefix `- `, `  - `) |
| `blockquote`, `q` longer than 80 characters | `Quote` |
| `table` with ≥2 rows and ≥2 columns | `Table` with `rows`; layout tables (one cell, or nested tables) are unwrapped into paragraphs |
| `figcaption`, `caption` | `Caption` |
| `pre` | `Paragraph` with line breaks kept |
| `a[href]` inside any of the above | recorded in `links` with the absolute URL (resolved against `source_doc.url`) |
| `img[alt]` | alt text of 20+ characters becomes a `Caption`; imagery descriptions are sometimes the evidence |

Comment sections are dropped. Reader comments are not evidence, and they are the most likely place for injected or defamatory text.

### PDFs

Watchdog reports are often PDFs. `doc.parse` extracts text per page (crate choice *unverified*, see [tech-stack.md](tech-stack.md)) and emits `Paragraph` blocks with `Heading` blocks `Page N`. A PDF with no text layer is marked `parse_status = 'skipped'` by `doc.parse` and never reaches this section. OCR is out of scope for v1.

## Cleaning (all blocks)

Applied in this order. The result is what is stored in `chunk.text`, and it is the reference text for verbatim quote matching in section 04, so the rules must be stable; a change bumps `chunker_version`.

| Step | Rule |
|---|---|
| 1 | Decode HTML entities (structured connectors already do this; the step is idempotent) |
| 2 | Replace `\r\n` and `\r` with `\n`; replace tab, non-breaking space (U+00A0), narrow no-break space and other Unicode space separators with a plain space |
| 3 | Remove soft hyphen (U+00AD), zero-width space, word joiner, BOM, and bidirectional control characters. Keep ZWJ and ZWNJ (they carry meaning in some scripts). |
| 4 | Remove other control characters (category Cc) except `\n` |
| 5 | Collapse runs of spaces to one; trim each line; collapse 3+ newlines to 2 |
| 6 | Normalise to **NFC** |
| 7 | Drop the block if it is empty, or under 3 characters and not a `Heading` or `Field` |

Not done, deliberately: no case change, no punctuation or quote-mark normalisation, no accent stripping, no transliteration. Those belong to the *match form* (`bb_core::text::match_form`), which is derived on demand and never stored as chunk text.

Link byte ranges are re-mapped through every step (each step returns an offset map), so `links` still point at the right text afterwards.

## Boilerplate and duplicates within a document

- A block whose cleaned text has already appeared in the same document is dropped (repeated captions, pull quotes).
- For domains with at least 20 stored documents, blocks whose text hash appears in more than 60% of that domain's documents are treated as site boilerplate ("Subscribe to our newsletter…"). The per-domain hash set is kept in worker memory, rebuilt daily by a maint job from a sample of 200 documents, and capped at 500 hashes per domain.

## Language detection

Language is needed for `chunk.lang` (NOT NULL), for choosing query templates in retrieval, and for showing the right translation label.

### Candidate set

The detector is restricted to the languages in `pipeline.lang.allow` (18 to start: the scene's main languages plus English). Restricting the set raises accuracy on short text and cuts memory.

### Decision order

```mermaid
flowchart TB
  s["Chunk text"] --> a{"≥ 40 chars of letters?"}
  a -->|no| inh["Inherit document language"]
  a -->|yes| b["Detect within allowed set"]
  b --> c{"top confidence ≥ 0.70<br/>and margin over 2nd ≥ 0.15?"}
  c -->|yes| ok["Use detected language"]
  c -->|no| d{"script unambiguous?"}
  d -->|"Grek → el, Hira/Kana → ja"| ok2["Use script language"]
  d -->|no| inh
  inh --> e{"document language known?"}
  e -->|yes| ok3["Use it"]
  e -->|no| und["und"]
```

Document language, in order of preference:

1. Detection on the concatenated body (first 20,000 characters), when confidence ≥ 0.70.
2. `lang_hint` from the connector (Wikipedia edition, `<html lang>`, feed language, Bluesky post `langs`).
3. `und`.

`source_doc.language` is written by this step when `doc.parse` left it NULL.

### Why per chunk

Pages mix languages: an English article quoting German lyrics, a Polish forum post with an English statement. The quote's language decides which lexicon terms apply and how it is shown. Lyrics blocks are always detected on their own.

### Known weak spots

| Case | Handling |
|---|---|
| Very short text (posts, fields) | Inherits document language; for Bluesky and Reddit the connector's hint is usually right |
| Cyrillic text, ru vs uk vs bg vs sr | Detector decides when ≥ 40 characters; otherwise inherits. Script alone never picks between them. |
| Scandinavian languages (no/da/sv) | Often confused on short text. Retrieval treats `no`, `da`, `sv` as one group for query templates (section 04), so a confusion costs nothing. |
| Band names, song titles in another language inside a sentence | Ignored; the chunk's majority language wins |
| Transliterated Russian in Latin script | Detected as something else or `und`; covered by dense retrieval and transliterated lexicon variants |

Chunks with `lang = 'und'` are still chunked, tagged, embedded and retrievable. They get the English + all-languages query templates in retrieval.

## Outputs to the chunker

An ordered list of cleaned blocks, each with `kind`, `text`, `lang` (block-level provisional), `links`, plus the document `title` and language. Nothing is written to Postgres by normalisation itself.

## Tests

- Golden files: 60 saved pages (10 per major source type, including Cyrillic, Greek and mixed-language pages) with expected block lists, as `insta` snapshots.
- Property test: cleaning is idempotent (`clean(clean(x)) == clean(x)`) and always yields valid NFC.
- Property test: link ranges after cleaning always fall on character boundaries and inside the text.
- Language: a labelled set of 500 chunks across the allowed languages; target ≥ 97% on chunks of 200+ characters and no hard failure (panic, empty) on any input.
