# Summary generation

A neutral paragraph of 2–6 sentences for the band page, built **only** from the claims cited by the assessment. Since G-15 there is no generative model here: the summary is **assembled from templates**, which were the fallback in the LLM design. Templated text cannot invent a person, a number or a stronger verb than the evidence supports. That matters more for a page that names bands than prose quality does.

The summary is built inside `assessment.score` (CPU) on every draft. The separate `assessment.summarise` job on the GPU queue (former A-09) is retired.

## Inputs

- Tier, cited claims with their roles (`decisive`, `supporting`, `context`), the association list from the rule trace, and the **temporal block** (`rule_trace.temporal`, see [temporal-tracking.md](temporal-tracking.md)).
- The wording contract (`config/wording.toml`, `wording_version`), shared with 06.

## Structure

Sentences in this fixed order. Each sentence carries the citation markers of the claims it rests on, in the contract format `[c:<claim_id>]`.

| # | Block | When | Pattern (examples; full set in `config/summary_templates.v<n>.toml`) |
|---|---|---|---|
| 1 | Opening | always | Tier 0: "No evidence of Nazi or fascist ties was found in the sources checked. {coverage sentence}" · other tiers: the tier's framing sentence from the wording contract |
| 2 | Direct evidence | decisive + supporting claims, one sentence per claim type present, ordered `self_identification`, `lyrics`, `imagery`, `statement`, `member_org_membership`, `conviction`, `label_affiliation`, `festival`, `split` | see the table below |
| 3 | Accusations | `accusation_only` claims cited | "{source domain} has described the band as {short quote ≤ 8 words, or 'far-right'} [c]." |
| 4 | Associations | tier 2 from association, from the trace | "The band has {n} documented links to bands or labels rated T3/T4, including {up to 2 names} (associations, not direct involvement)." |
| 5 | Counter-evidence | denial or disavowal cited | "The band has denied the accusations [c]." · "In {year}, the band distanced itself from this [c]." |
| 6 | Time | `rule_trace.temporal.dormant = true` | "The most recent evidence dates from {year}. {departed sentence}. This does not change the rating." (G-18, OD-10) |

Direct-evidence patterns (one per claim type; several claims of a type are merged into one sentence with all their markers):

| Claim type | Pattern |
|---|---|
| `self_identification` | "{Band} has described itself as {quote ≤ 12 words} [c]." Otherwise: "Statements attributed to the band describe it in national-socialist or fascist terms [c]." |
| `lyrics`, `imagery` | "Sources describe {lyrics \| imagery} with far-right content{, from year}[c]." |
| `statement` | "A member has made statements {supporting \| rejecting} far-right views{, in year}[c]." |
| `member_org_membership` | "A source reports that a member belonged to {related_entity \| an extremist organisation}{, in year}[c]." |
| `conviction` | "A source reports a conviction of a member{ in year}[c]." |
| `label_affiliation`, `festival`, `split` | "Sources report {releases on \| appearances at \| a split with} {related_entity}{, in year}[c]." |

Years come only from `event_date` (or effective date, labelled "reported in {year}"). Names come only from the entity table. Quotes come only from `claim.quote` or a translation that passed S6's check.

## Fingerprint and reuse

Unchanged: if the fingerprint (defined in [temporal-tracking.md](temporal-tracking.md) §6: tier, cited claims and roles, association list, rule/scorer/wording/template versions, `dormant`, `trajectory`) equals the previous assessment's, the previous summary is copied.

## Validator

Runs on templated text, as a regression guard for template edits:

| # | Check |
|---|---|
| V2 | Every marker resolves to a claim in this assessment's cited set that is still in `usable_claim` |
| V3 | No sentence without a marker, except sentences 1, 4 and 6, which cite the trace |
| V4 | No forbidden phrases for the tier (wording contract) |
| V5 | A sentence citing only `accusation_only` claims contains an attribution phrase |
| V6 | Names: every capitalised multi-word name is E, or appears in a cited claim, `related_entity`, or the association list |
| V7 | Every number and year appears in the cited claims' dates or text, or in the temporal block |
| V8 | Counter-evidence cited → a sentence cites it; tier 1 cites the disavowal |
| V9 | English, ≤ 900 characters, no markup, no URLs |
| V10 | No other tier's label |

A template-version change runs the validator over the summaries of every reviewed band and the CI subset in CI (07) before release.

## Reviewer edits

Not in v1. Summaries are deterministic templates, so the console shows them read-only (05). A reviewer changes a summary by changing its inputs: rejecting or correcting claims, or overriding the tier with a reason. That regenerates the template. If free-text edits are wanted later, they would pass V2–V10 on save and be stamped `summary_version = human@<staff id short>`.

## Staleness

Unchanged: the public API checks at read time that every marker resolves to a `public_claim`. A dangling marker hides the summary and raises an alert.

## Version stamp

`summary_version = template@<n>` (template file version), replacing `summary_prompt_version`.
