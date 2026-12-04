# Verification

Two gates between an extracted candidate and a `claim` row. Gate 1 is mechanical and absolute. Gate 2 is the S5 NLI model's judgement, stored as `verdict` (column formerly `llm_verdict`).

With the run-time chain (G-15), S2 returns spans as byte offsets into the chunk, so Gate 1 cannot fail for a run-time candidate. It stays as an **invariant check**: a failure is a bug and raises `bb_analysis_quote_invariant_failed_total`. The locator's full matching logic, including near-miss repair, is still used to locate **teacher** quotes when building training labels.

```mermaid
flowchart LR
  x["Extracted item"] --> g0{"about_target?"}
  g0 -->|no| drop0["Not stored<br/>maybe cross-reference job"]
  g0 -->|"yes / cannot_tell"| g1{"Quote slice<br/>matches chunk?"}
  g1 -->|"exact"| g2["S5 NLI"]
  g1 -->|"no (bug)"| bug["Alert, not stored"]
    g2 --> d{"dedup_key exists?"}
  d -->|yes| keep["Keep existing row<br/>(see dedup rules)"]
  d -->|no| ins["Insert claim<br/>quote_verified = true"]
```

## Gate 1 — verbatim quote locator

### Normalisation (applied to both chunk text and model quote, for matching only)

| Step | Rule |
|---|---|
| 1 | Unicode NFC (stored text is already NFC) |
| 2 | Remove soft hyphen U+00AD, zero-width U+200B–U+200D, U+FEFF |
| 3 | Map typographic quotes `“ ” „ « » ‘ ’ ‚` to `"` / `'`; dashes `– — ‒ ―` to `-`; non-breaking and thin spaces to space |
| 4 | Collapse every whitespace run (including newlines) to one space; trim |
| 5 | **No** case folding, **no** accent stripping, **no** transliteration |

The normaliser keeps an **offset map** from each normalised byte to the original byte in `chunk.text`, so a match in normalised space converts back to exact `(quote_start, quote_end)` byte offsets on UTF-8 character boundaries.

### Acceptance

| Case | Action |
|---|---|
| Normalised quote occurs in normalised chunk exactly once | Accept. Stored `quote` = `chunk.text[quote_start..quote_end]` (the **source** bytes, not the model's string) |
| Occurs more than once | Accept the first occurrence; offsets point there |
| Model quote contains `…` or `[...]` | Split at the ellipsis; if each part is found and the parts are in order within 600 bytes, accept the span from the first part's start to the last part's end; otherwise reject |
| No exact match, but exactly one span of the same token length has normalised Levenshtein similarity ≥ 0.95 | **Teacher labels only**: accept that source span (ADR A-05). Counted as `teacher_quote_repaired`. Never reached by run-time candidates |
| Anything else | Reject. Counted as `quote_mismatch`. No row is written |
| Quote shorter than 12 characters or 3 words after normalisation, or longer than 600 characters | Reject |
| Quote found only in the `<context>` block, not in the evidence chunk | Reject |

Because the stored quote is always sliced from the chunk, **`claim.quote` cannot contain text that is not in the snapshot-derived chunk**. This is the property the `quote_verified = true` CHECK encodes.

The property is re-checkable at any time: `bb-cli audit quotes` re-slices every claim and compares; it runs nightly (`maint.quote_audit`) and in the eval harness (citation validity must be 100%).

## Gate 2 — S5 NLI verifier

Model: the active `s5` version, an mDeBERTa-v3-base multilingual NLI model fine-tuned on teacher verdicts and clicks (G-15). It is a different architecture from S1–S4 and is trained on a different task, so it does not share the extractor's blind spots the way a second call to the same LLM did.

### Input

One pair per located candidate, batched:

| Part | Content |
|---|---|
| Premise | the target card (claim-extraction.md) + the chunk window around the quote (whole chunk when ≤ 400 tokens, otherwise ±200 tokens) with the quote marked `⟨e⟩ … ⟨/e⟩` |
| Hypothesis | a **template** per `claim_type`, filled with the target name and S2 fields, in English. Examples below. The premise stays in its source language; the multilingual NLI model is trained cross-lingually |

| `claim_type` | Hypothesis template |
|---|---|
| `self_identification` | "{band} describes itself as a national socialist, NSBM, RAC, fascist or white-power band." |
| `lyrics` | "Songs or titles by {band} express Nazi, fascist, racist or antisemitic content." |
| `imagery` | "{band} uses Nazi or fascist symbols." |
| `statement` (supports) | "A member of {band} expressed Nazi, fascist or racist views." |
| `statement` (refutes) | "A member of {band} rejected Nazi, fascist or racist views." |
| `member_org_membership` | "A member of {band} belongs or belonged to {related_entity \| an extremist organisation}." |
| `conviction` | "A member of {band} was convicted of a hate crime or related violence." |
| `label_affiliation` | "{band} released music on {related_entity \| a label} described as Nazi, NSBM or RAC." |
| `festival` | "{band} played {related_entity \| an event} described as Nazi, NSBM or RAC." |
| `split` | "{band} shared a release with {related_entity \| a band} described as Nazi, NSBM or RAC." |
| `disavowal` | "{band} or its members renounced their own earlier far-right ties or views." |
| `denial` | "{band} or its members denied an accusation of far-right ties." |
| `accusation_only` | "{attributed_to \| a source} calls {band} Nazi, fascist or racist." |

Templates live in `config/hypotheses.v<n>.toml`. A template change bumps the `s5` input version and triggers re-verification (cheap).

### Output and verdict mapping

S5 returns `p_entail`, `p_neutral`, `p_contra`. With S4's result:

| Condition (first match wins) | `verdict` |
|---|---|
| S4 = `no` | `wrong_subject` |
| S4 = `cannot_tell` | `unclear` |
| `p_entail ≥ θ_sup` | `supported` |
| `p_entail ≤ θ_uns` or `p_contra ≥ θ_con` | `unsupported` |
| otherwise | `unclear` |

Thresholds are in `calibration.json` for `s5`, chosen on the reviewed validation set (07) so that `supported` has precision ≥ 0.95. `verify_rationale` is not generated any more. It is replaced by `verify_scores` (jsonb: the three probabilities, the S4 distribution and the hypothesis used), which the console shows to reviewers.

`translation_faithful` is no longer decided here; see S6 in [claim-extraction.md](claim-extraction.md).

### Part B — Teacher verification (offline)

The former LLM entailment pass is the **teacher's** second step (G-16). It uses the prompt and schema below, unchanged, and its verdict becomes the S5 and S4 training label (`supported` → entailment; `unsupported` → neutral or contradiction by polarity; `wrong_subject` → S4 `no`; `unclear` → excluded from training).

Fixed prefix (`prompts/verify/<n>.md`, ~700 tokens): task, verdict definitions, a security rule, three examples. Output schema (`schemas/verify.v1.json`):

```json
{
  "type": "object", "additionalProperties": false,
  "required": ["rationale", "subject_is_target", "verdict"],
  "properties": {
    "rationale":         { "type": "string", "maxLength": 240 },
    "subject_is_target": { "enum": ["yes", "no", "cannot_tell"] },
    "verdict":           { "enum": ["supported", "unsupported", "wrong_subject", "unclear"] }
  }
}
```

### Verdict definitions

| Verdict | Meaning | Effect |
|---|---|---|
| `supported` | The quote, read in its context, states the claim of that type about the target | Usable (subject to review status) |
| `unsupported` | The quote does not state this; it is about a theme, a history topic, another kind of fact, or the type is wrong | Stored, not usable |
| `wrong_subject` | The quote is about a different entity (same-name band, another band in a list, the label rather than the band) | Stored, not usable; counted for entity-resolution monitoring |
| `unclear` | Cannot be decided from the text shown | Stored, not usable; visible to reviewers as a lead |

Non-supported items **are stored** (with `quote_verified = true` and the verdict). They cost little, they stop the same item being re-verified on every run, and reviewers can promote one by approving it, an explicit action in 05 that records a `review_action`. **Every such action is also a high-weight training label** for S3, S4 and S5 (G-16). The `usable_claim` view excludes them.

## Deduplication

`dedup_key = sha256(subject_entity_id ‖ claim_type ‖ doc_id ‖ match_form(quote))` where `match_form` is the Gate 1 normalisation plus case folding (ADR F-05). Insert uses `ON CONFLICT (dedup_key) DO NOTHING`.

| Existing row state | New item with the same key |
|---|---|
| `review_status` = `approved` or `rejected` | Untouched. Human decisions are never overwritten by a re-run |
| `pending`, verified with the current `s4`/`s5` model and hypothesis-template version | Untouched |
| `pending`, verified with an older `s4`/`s5` model or hypothesis-template version | `verdict`, `verify_scores` and the verify stamps are updated |

Near-duplicates that dedup does **not** merge, by design:

- The same sentence in two documents (syndication, mirrors): two claims. They count once in scoring through `independence_group`.
- A longer and a shorter quote of the same passage in the same document: at insert, an item whose span is fully inside an existing claim's span (same subject, type, chunk) is dropped; one whose span contains an existing pending claim's span replaces nothing and is dropped too. First writer wins, which keeps reviewed rows stable.
- The same quote with a different `claim_type`: a different assertion, a new claim (F-05).

## Side effects of inserting a claim

In the same transaction as the insert: `UPDATE source_doc SET pinned = true WHERE id = $doc_id` (the snapshot is now evidence and is never evicted), and `enqueue(assessment.score)`.

## What the two gates do not catch

| Gap | Covered by |
|---|---|
| The source itself is wrong or malicious | Source reputation and independence rules in [scoring.md](scoring.md); human review |
| Quote is accurate but out of context beyond the window (satire, quoting an opponent) | Verify window; reviewer sees the snapshot; `attributed_to` |
| Extractor and verifier share a bias | Different architecture and task (S5 vs S2/S3); trained partly on clicks; claim precision on the reviewed set (07) |
| Teacher bias passed on to every stage | Clicks outrank teacher labels; teacher precision against clicks is tracked per stage and language (07) |
| Target facts are wrong (bad merge upstream) | 03 merge queue; `wrong_subject` rate alarm per entity |

## Monitoring thresholds

| Signal | Alert when |
|---|---|
| `quote_invariant_failed` | any (a bug in span decoding) |
| teacher `quote_mismatch / teacher claims` | > 15% over a night (teacher prompt or model regression) |
| teacher `quote_repaired / teacher claims` | > 20% (teacher is paraphrasing) |
| `wrong_subject / verified` for one entity | ≥ 3 in a run → entity flagged for merge/split review in 03 |
| `unclear / verified` | > 30% over 24 h |
