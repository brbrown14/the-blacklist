# Mention tagging

Finds which entities each chunk talks about and writes `chunk_mention`. This is the main recall path for analysis ("every chunk that mentions band X"), so it decides which evidence a band is judged on.

Method: a gazetteer built from `entity_alias.alias_norm`, matched with Aho-Corasick, followed by context rules for ambiguous names. No NER model (ADR P-07).

**Bias: prefer missing a mention to attaching a wrong one.** Dense and full-text retrieval can still find an untagged chunk; a wrongly tagged chunk feeds another band's evidence into this band's analysis.

## Three sources of mentions

| Source | How | Base confidence |
|---|---|---|
| **Link** | A hyperlink in the block points at a page we can map to an external ID | 1.00 |
| **Unambiguous alias** | Gazetteer match on an alias with `ambiguous = false` | 0.90 (0.70 for generated transliterations) |
| **Ambiguous alias + context** | Gazetteer match on an alias with `ambiguous = true`, accepted by a context rule | 0.50–0.95 by rule |

Matches below `mention.min_store_confidence` (0.50) are discarded. Retrieval in section 04 chooses its own cut-off (0.60 suggested).

### Link resolution

`TextBlock.links` carry absolute URLs. A pattern table maps them to `(source, external_id)`, which is looked up in `entity_external_id`:

| URL pattern | Source | ID taken from |
|---|---|---|
| `musicbrainz.org/{artist\|label\|release-group\|release}/{uuid}` | `mb` | UUID |
| `wikidata.org/wiki/Q{n}` or `/entity/Q{n}` | `wikidata` | `Q{n}` |
| `discogs.com/artist/{n}…`, `/label/{n}…` | `discogs` | number, with kind prefix |
| `metal-archives.com/bands/{name}/{n}`, `/artists/{name}/{n}`, `/labels/{name}/{n}` | `ma` | number, with kind prefix |
| `last.fm/music/{name}` | `lastfm` | decoded name |
| `{sub}.bandcamp.com` | `bandcamp` | subdomain |
| `bsky.app/profile/{handle-or-did}` | `bluesky` | DID or handle |
| `{lang}.wikipedia.org/wiki/{title}` | — | matched against `entity_external_id.url` (the connector stores sitelink URLs there) |

The table is data (`crates/bb-pipeline/data/link_patterns.toml`) and is also used by entity resolution for cross-links. A link mention covers the anchor text's byte range.

## Gazetteer

### What goes in

| Kind | Included | Notes |
|---|---|---|
| band, label, festival, org | All aliases of active entities | |
| person | Aliases with ≥ 2 tokens, or single tokens ≥ 6 characters | Single-token names are always `ambiguous` |
| release | **Not included** (ADR P-09) | Titles are overwhelmingly common phrases; releases are reached through their band |
| any | Not included: aliases under 2 characters, purely punctuation, or longer than 80 characters | |

About 1.5M patterns from about 3M alias rows.

### Matching form and offsets

The automaton runs over the **match form** of the chunk text (NFKC, case-folded, unaccented), the same transformation that produced `alias_norm`. Since that changes byte lengths, `bb_pipeline::text::match_form_with_offsets` returns the transformed string plus a map from each of its byte positions back to a byte position in the stored NFC text. `chunk_mention.start_byte` / `end_byte` are offsets in `chunk.text`, as the contract requires.

- Match semantics: leftmost-longest, non-overlapping ("Dark Funeral" wins over "Dark").
- **Boundary check**: the character before the match start and after the match end must not be a letter or digit (Unicode categories L, N). Skipped for scripts without word spacing (Han, Hiragana, Katakana, Thai).
- One pattern can map to several entities (name collisions). The automaton stores a pattern ID; a side table maps pattern ID → list of `(entity_id, alias_id, ambiguous)`.

### Multi-script and transliteration

| Situation | Handling |
|---|---|
| Source databases list aliases in several scripts (Cyrillic name with a Latin alias) | All are patterns already |
| Only a non-Latin name exists | The pipeline generates Latin transliterations and stores them as `entity_alias` rows with `kind = 'transliteration'`, `source = 'pipeline'`. Up to 3 variants per alias: a generic any-script-to-ASCII form, plus scholarly-style and English-style romanisation for Cyrillic and Greek where they differ (crate choice in [tech-stack.md](tech-stack.md)). |
| Latin name written in Cyrillic or Greek in local press | Not generated in v1 (the reverse mapping is too ambiguous). Covered by link mentions, dense retrieval and aliases contributed by local-language Wikipedia editions. |
| Stylised spellings (umlauts for decoration, `V` for `U`, leetspeak) | Unaccenting in the match form handles diacritics. Other stylisations rely on upstream aliases; reviewers can add aliases in the console. |
| Full-width forms, ligatures, compatibility characters | NFKC folds them |

Generated transliterations are marked `ambiguous` by the same rules as any alias and carry base confidence 0.70.

## The ambiguous-alias problem

Metal band names are very often ordinary words: Death, Hate, Venom, Sodom, Emperor, Mayhem, Absurd, Graveland, Nile. Tagging every "death" in every article would bury those bands in noise and, worse, attach unrelated extremist content to them.

### When an alias is flagged `ambiguous`

Computed by `maint.alias_automaton_rebuild` and written to `entity_alias.ambiguous`:

| Rule | Detail |
|---|---|
| Collision | The same `alias_norm` belongs to ≥ 2 active entities of any kind |
| Dictionary word | Single token found in the top 30,000 words of any allowed language (frequency lists bundled as data, with their source and licence recorded) |
| Lexicon term | Equals an active `lexicon_term.term_norm` (a band called "Aryan" must not be tagged from the word alone) |
| Short or numeric | ≤ 3 characters, or digits only |
| Person single token | Any single-token person alias |
| Common multi-word phrase | Multi-token alias made only of dictionary words and ≤ 2 tokens ("Black Death", "Old Man") |

Everything else ("Darkthrone", "Peste Noire", "Nokturnal Mortum") is unambiguous.

### Context rules

Tagging is two-pass per **document**: pass 1 collects all matches in all chunks; pass 2 decides the ambiguous ones using what pass 1 found anywhere in the document.

```mermaid
flowchart TB
  m["Ambiguous match, candidates E1…En"] --> c0{"cased script and<br/>original text lowercase?"}
  c0 -->|yes| drop["Drop"]
  c0 -->|no| r1{"document is 'about' a candidate?"}
  r1 -->|yes| a1["Accept that candidate — 0.95"]
  r1 -->|no| r2{"link mention or unambiguous alias<br/>of a candidate elsewhere in the document?"}
  r2 -->|yes| a2["Accept — 0.95"]
  r2 -->|no| r3{"unambiguous mentions of graph<br/>neighbours of a candidate?"}
  r3 -->|"≥ 2 neighbours"| a3["Accept — 0.90"]
  r3 -->|"1 neighbour"| a4["Accept — 0.80"]
  r3 -->|none| r4{"music cue within ± 8 tokens<br/>and domain is a music source?"}
  r4 -->|yes| a5["Accept — 0.50"]
  r4 -->|no| drop
```

| # | Rule | Detail | Confidence |
|---|---|---|---|
| R0 | **Case veto** | In cased scripts the original text at the match must start with an upper-case letter (or be all caps, or be inside quotation marks or a link). "death" mid-sentence is never the band. At sentence start the veto does not apply and the other rules decide. | — |
| R1 | **About** | `doc_entity (relation = 'about')` names a candidate: the page is that entity's own profile | 0.95 |
| R2 | **Anchored elsewhere** | The same document has a link mention or an unambiguous-alias mention of a candidate | 0.95 |
| R3 | **Graph neighbours** | The document has unambiguous or link mentions of entities one hop from a candidate in `edge` (members, labels, split partners, festivals); release titles of the candidate's `released` edges count as neighbours when matched exactly in the text | 0.80 for one, 0.90 for two or more |
| R4 | **Music cue** | A cue word within ± 8 tokens ("band", "album", "Gruppe", "zespół", "группа", "yhtye", "groupe", … per language, as data) **and** `source_domain.reputation` is `reference`, `primary` or a domain on the music-press list | 0.50 |
| R5 | **Collision tie-break** | When several candidates pass, take the highest confidence; if tied, the candidate with more neighbour mentions; if still tied, **no mention is written** | — |
| R6 | **Homonym with a non-entity sense** | For number codes and lexicon terms that are also aliases, only R1–R3 can accept | — |

For collisions between same-named bands (no dictionary word involved), R1–R3 and R5 do the disambiguation: country names, member names, label names and release titles in the text are what separate "Band X (Poland)" from "Band X (Brazil)". When nothing separates them, no mention is written and the chunk is left to retrieval plus S4 (subject attribution) and the S5 verifier, whose target card lists each band's disambiguating facts and same-name entities (section 04).

Unambiguous aliases skip pass 2, with one check: if the document is `about` a different entity that shares no edge with the matched entity and the alias is a transliteration, confidence drops to 0.60.

### What is written

One `chunk_mention` row per accepted match: `chunk_id`, `entity_id` (resolved through `entity_resolved`), `alias_id` (NULL for link mentions that have no alias row), `start_byte`, `end_byte`, `confidence`. Repeated mentions of the same entity in a chunk are all stored (the PK includes `start_byte`); capped at 20 per entity per chunk.

Then, per document: `doc_entity (relation = 'mentions')` for every entity with at least one mention of confidence ≥ 0.60, unless an `about` row exists.

## Lexicon hits

A second, small automaton over active `lexicon_term.term_norm` runs on the same match form, with the same boundary check.

`chunk.lexicon_hits` = number of matches of non-ambiguous terms, plus matches of ambiguous terms (`88`, `14`, "Wotan", "pagan") **only if** the same document has at least one non-ambiguous hit. Capped at 32,767 by the column type; practically under 50.

It is a cheap signal used for embedding priority, the volume filter and analysis triggers. It is not evidence and is never shown publicly. When `lexicon_version` changes, `maint.lexicon_recount` recomputes it: candidate chunks are found through the `tsv` index for the changed terms, so the whole table is not scanned.

## Automaton lifecycle

```mermaid
stateDiagram-v2
  [*] --> Loading: worker start
  Loading --> Ready: full build done
  Ready --> Ready: delta rebuild every 5 min (new aliases only)
  Ready --> Rebuilding: every 6 h, after a bulk import, or on demand
  Rebuilding --> Ready: atomic pointer swap
  Rebuilding --> Ready: build failed — keep the old automaton, alert
```

| Aspect | Design |
|---|---|
| Full build | `maint.alias_automaton_rebuild`: stream `(alias_norm, alias_id, entity_id, ambiguous)` for active entities ordered by `alias_norm`; recompute `ambiguous` flags; build; swap. Runs on a blocking thread. |
| Kind of automaton | Contiguous NFA from the `aho-corasick` crate. A full DFA would be several times larger; the NFA is fast enough for a CPU queue of concurrency 2. |
| Memory | Estimate 300–600 MB for 1.5M patterns averaging about 14 bytes, plus about 40 MB for the pattern → entity side table. Peak during rebuild is old + new. **Measured in milestone M4** and written back here. |
| Build time | Estimate 30–120 s. `doc.chunk` keeps using the old automaton meanwhile. |
| Delta automaton | Aliases with ID greater than the full build's high-water mark (UUIDv7 IDs are time-ordered) are built into a second small automaton every 5 minutes. The tagger runs both and merges matches leftmost-longest. |
| Removed or merged aliases | Not removed from the automaton until the next full build. Harmless: pattern → entity is resolved through `entity_resolved` at write time, and a match for a deleted alias is dropped when its row is not found. |
| Swap | `arc-swap`: handlers load a pointer per document, so one document is always tagged with one consistent automaton |
| If memory does not allow old + new | Build in a short-lived child process (`bb-worker build-automaton`), serialise to `worker-tmp`, drop the old automaton, load the new. Costs a pause of `doc.chunk` for the load time. |
| Start-up | The worker's `cpu` consumer handles `er.resolve` at once; `doc.chunk` returns `Retry { after: 30 s }` until the first build finishes |

## Backfill for aliases added later

Chunks are tagged once, with the aliases known at the time. A band discovered next month has mentions in last month's chunks.

`maint.mention_backfill` (after each delta or full build, for aliases newer than its own watermark, or for explicit entity IDs after an unmerge or split):

1. For each new alias, find candidate chunks: `SELECT id, doc_id FROM chunk WHERE tsv @@ phraseto_tsquery('simple', unaccent_immutable($alias))`, limit 5,000 per alias. Ambiguous single-word aliases are skipped here; they are picked up only when their document is re-tagged for another reason. This keeps a new band called "Hate" from scanning every chunk containing the word.
2. Group by document; re-run the two-pass tagger on those documents' chunks (all chunks of the document are needed for context rules).
3. Insert new rows with `ON CONFLICT DO NOTHING`; never delete existing rows.
4. Advance the watermark in the same transaction.

Bulk imports that add hundreds of thousands of aliases at once skip step 1 and instead schedule a full re-tag by `bb-cli pipeline retag --all`, which streams all documents at low priority (hours of CPU, no model calls).

## Quality checks

| Check | Target | How |
|---|---|---|
| Precision of stored mentions (confidence ≥ 0.60) | ≥ 98% | 500 sampled mentions hand-checked in Phase 2; re-sampled after rule changes |
| Precision on ambiguous-alias mentions specifically | ≥ 95% | 200 sampled, stratified by rule R1–R4 |
| Recall on a tagged fixture set | ≥ 90% for unambiguous, reported (no target) for ambiguous | 100 documents with hand-marked mentions |
| No mention for lowercase dictionary words | 100% | Unit tests with a fixture of common-word band names in running text |
| Offsets | 100% of `chunk.text[start_byte..end_byte]` equals the alias under match form | Property test |

The "wrong subject" rate (S4 `no` and the `wrong_subject` verdict, plus reviewers' wrong-subject clicks; section 04, 05) is the production signal for this component; a rise after an automaton or rule change is a regression.
