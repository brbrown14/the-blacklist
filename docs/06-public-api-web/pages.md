# Pages and the wording contract

This file owns the public language of the site. The summary templates and validator in 04 (`../04-analysis-engine/summary-generation.md`; there is no summary prompt since G-15), the web app and the API's `/meta` all take their tier wording from the tables below (through `wording.toml`, see [frontend-architecture.md](frontend-architecture.md)). `wording_version` is bumped on any change to the tables.

## Principles

1. Say what the evidence shows and where it comes from. Do not characterise the band.
2. The subject of a sentence is the evidence or the action ("A 2004 court record states …", "The band released …"), not a label on the people ("The band is …").
3. Association is described as association, with the specific link named.
4. Never state or imply absence of ties. The floor is "no evidence found in the sources checked".
5. Denials and disavowals are shown wherever the related claim is shown.

## Tier wording table

| Tier | Badge label | One-line meaning (shown under the badge) | Lead sentence template for the summary |
|---|---|---|---|
| 4 | **Explicit** | "The band's own lyrics, imagery or statements are explicitly Nazi or fascist, or the band identifies itself that way, according to at least two independent sources." | "Sources document explicit … by the band: …" |
| 3 | **Documented ties** | "Sources document direct ties, such as a member's membership of an extremist organisation, a relevant conviction, or repeated releases or appearances with explicitly Nazi labels or festivals." | "Sources document the following ties: …" |
| 2 | **Associations / concerns** | "The band is linked to other rated entities (for example through a shared label, a split release, a festival bill or shared members), or has imagery that sources describe as ambiguous. This is not a finding about the band's own views." | "Records show the following associations: …" |
| 1 | **Past ties, disavowed** | "Sources document past ties, and a later public disavowal by the band." | "Sources document past ties (…), and the band publicly disavowed them in …: …" |
| 0 | **No evidence found** | "No evidence of Nazi or fascist ties was found in the sources checked. This is not a statement that none exist." | "No evidence of ties was found in the sources listed below." |
| — | **Not yet analysed** | "This band has not been analysed yet." | — |
| — | **Analysis pending** | "An analysis has been requested or is in progress." | — |

## Allowed and forbidden phrasing

The summary validator in 04 rejects a summary that contains a forbidden pattern for its tier (case-insensitive, with the listed inflections and translations of the patterns). The web app's static copy follows the same table.

| Tier | Allowed | Forbidden |
|---|---|---|
| All | "sources document", "according to [source]", "a [year] article in [outlet] reports", "the band stated", "records show" | "is a Nazi band", "are Nazis", "is fascist", "is racist", "neo-Nazi band" as the site's own characterisation (allowed only inside a verbatim quote or as a named source's description: "X describes the band as …"); "proven", "confirmed", "guilty" (except quoting a court outcome with its source); "clean", "safe", "cleared", "innocent", "nothing to worry about"; "probably", "likely", "seems to be" about ideology; any statement about a named person's beliefs not attributed to a source |
| 4 | "explicitly", "self-identifies as", "describes itself as", "lyrics include" | Adjectives beyond the evidence ("notorious", "infamous", "vile") |
| 3 | "member of", "convicted of", "released on", "performed at" with the specific entity and date | "explicit", "self-identified" (those are T4 terms); generalising from a member to the band ("the band belongs to …") |
| 2 | "is linked to", "shares a label with", "released a split with", "appeared on the same bill as", "shares members with", "imagery that [source] describes as ambiguous" | "ties to Nazism", "connected to Nazis", "Nazi links", "sympathiser", "supports", "endorses", "affiliated with" (unqualified); "documented ties"; any wording that states or implies the band's own views |
| 1 | "past", "formerly", "until [year]", "disavowed in [year]", "stated that" | "reformed", "redeemed", "no longer Nazi", "ex-Nazi"; presenting the disavowal as verified sincerity |
| 0 | "no evidence found in the sources checked" | "no ties", "not Nazi", "not fascist", "clean", "safe", "verified", "cleared" |

## Required elements per tier

| Element | T4 | T3 | T2 | T1 | T0 |
|---|---|---|---|---|---|
| "Reviewed by a person" mark | always | always | when reviewed | always | — |
| "Automated assessment, not individually reviewed" notice | — | — | when not reviewed | — | always |
| Association disclaimer (below) | — | when association claims are present | always | when present | — |
| Coverage note (below) | short | short | short | short | **full, above the fold** |
| Disavowal shown beside the ties | if any | if any | if any | always, with date and source | — |
| Denial shown beside the accusation | always when one exists | same | same | same | — |
| "Dispute this" action | yes | yes | yes | yes | yes |
| Dispute notice when `under_dispute` | yes | yes | yes | yes | yes |

### Fixed texts

**Association disclaimer.** "An association listed here records a documented link, such as a shared label or a split release. It is not evidence that this band shares the views of the linked entity."

**Coverage note, full (T0).** "We checked {documents_total} documents from {sources_checked} for this band, most recently on {analysed_at}. We did not check {sources_not_checked}. Sources in languages or places we do not cover may contain information we have not seen. 'No evidence found' describes the result of this search only."

**Coverage note, short.** "Based on {documents_total} documents from {sources_checked}; last analysed {analysed_at}. See coverage."

**Dispute notice.** "This rating is under review following a dispute."

**Machine translation label.** "Machine translation. The original text is authoritative." Shown on every translated quote (S6, opus-mt). The method footer names the translation model. A quote whose translation failed the faithfulness check is shown in the original only, with "No reliable machine translation available."

**Dormancy note** (summary sentence 6, when `temporal.dormant`; shared with 04's templates). "The most recent evidence dates from {year}. {departed sentence} This does not change the rating." Departed sentence, when `members_departed`: "The members named in this evidence have since left the band." The note never uses "no longer", "reformed", "inactive" or any wording that suggests the band has changed (OD-10).

**Effective-date wording.** A date is always shown with what kind of date it is:

| `effective_source` | Wording | Example |
|---|---|---|
| `event` | "in {date}" | "in 2009" |
| `published` | "reported in {date}" | "reported in 2015" |
| `first_seen` | "found {date}" (the source carried no date; this is when we first saw it) | "found 2027" |

Precision follows `effective_precision`: year only, month and year, or full date.

**Tier history labels** (`/meta.change_causes`):

| `change_cause` | Label |
|---|---|
| `new_evidence` | "New evidence" |
| `evidence_removed` | "Evidence withdrawn or corrected" |
| `disavowal` | "Public disavowal" |
| `disavowal_contradicted` | "Later evidence contradicts the disavowal" |
| `review_decision` | "Reviewer decision" |
| `association_change` | "Change in associations" |
| `method_change` | "Our method changed, not the evidence" (plus the `note`) |
| `dormancy_noted` | "Note added: no recent evidence found" |

**Provisional method notice** (method footer and methodology, while `/meta.method_status = "provisional"`). "Our automated method is still being calibrated against reviewed results, so its accuracy has not yet been measured."

**Same-name warning** (when `same_name_count > 1`). "{n} other bands share this name. This page is about: {disambiguation}."

**Site-wide footer line.** "Ratings are derived from cited sources by a published method. They can be wrong. See methodology and corrections."

## How associations are worded

One sentence pattern per edge kind, always naming the link and its date, never the conclusion:

| Edge | Pattern |
|---|---|
| `released_on` | "Released {release} ({year}) on {label}, which is rated {tier label}." |
| `split_with` | "Released a split, {release} ({year}), with {band}, which is rated {tier label}." |
| `played_at` | "Appeared at {festival} ({year}), which is rated {tier label}." |
| shared members | "Shares {n} member(s) with {band}, which is rated {tier label}." (no names) |
| `collab` | "Collaborated with {band} on {release} ({year})." |

Only links to entities with a **published** tier ≥ 3 are listed as association evidence. Links to unrated or lower-rated entities appear in the graph as plain facts without rating text.

## Disambiguation block

Shown at the top of the band page, in search rows, in the dispute form and in page metadata.

| Field | Source | Fallback |
|---|---|---|
| Name and aliases (up to 3, then "+n") | `entity`, `entity_alias` | — |
| Country | `entity.country` | "country unknown" |
| Active years | `begin_year`–`end_year` | "years unknown" |
| Genre and descriptor | `entity.disambiguation` | omitted |
| External profiles | `entity_external_id` (MusicBrainz, Metal Archives, Discogs, Wikidata) | — |
| Same-name warning | `same_name` list | — |

Members are not listed in this block (G-12).

## Page by page

### Home `/`

| Block | Data | Notes |
|---|---|---|
| Search box | — | Autofocus on desktop only |
| What this is / is not | static | Three sentences: evidence record, not a verdict; how ratings are derived; how to dispute |
| Tier legend | `/meta.tiers` | All five with one-line meanings |
| Coverage statistics | `/meta.stats` | "N of M bands analysed". No "top T4 bands" list, no browse-by-tier |

### Search `/search?q=`

Rows: name, disambiguation, country, years, matched alias, tier badge **or** "Not yet analysed" / "Analysis pending". Same-name groups are visually grouped. Empty state: suggest checking spelling and offer the tip form. No ordering or filtering by tier.

### Band `/band/{id}/{slug}`

| Order | Block | Data | Notes |
|---|---|---|---|
| 1 | Header + disambiguation | band | Same-name warning if applicable |
| 2 | Tier badge, meaning line, confidence band, reviewed mark or automated notice, dispute notice | assessment | T0: full coverage note here |
| 3 | Summary | `assessment.summary` | Citation markers become numbered links to evidence cards |
| 4 | Why this rating | `assessment.basis` | Plain list of rules that applied, each with its claims |
| 5 | Evidence timeline (tab) | `/evidence` | Cards by effective date, with the date wording above; filters by claim type; supporting and refuting evidence in one list; denials adjacent to accusations. When dormant, a marker at the latest supporting year repeats the dormancy note |
| 5a | Tier history (tab) | `/history` | A horizontal timeline of tier periods (badge + dates), each change labelled with its cause; `method_change` entries visually distinct and carrying their note. Table alternative for screen readers. Hidden when there is only one entry |
| 6 | Associations (tab) | `/graph` | Table first, graph on demand; association disclaimer above |
| 7 | Coverage (tab) | `assessment.coverage` | Sources checked with counts, languages, last fetch; sources not checked |
| 8 | Actions | — | Dispute this · Send a tip · Request re-analysis (if older than 30 days) |
| 9 | Method footer | `assessment.versions`, `/meta.method_status` | Rules, stage model and summary template versions, the provisional notice when applicable, link to methodology |

States: `none` → header, "Not yet analysed", request-analysis button, tip link. `pending` → header, "Analysis pending", no further detail. Withdrawn → treated as `pending`.

Confidence is shown as a band (low / medium / high) with the explanation "how complete and consistent the evidence is, not how serious the rating is".

### Evidence card

Quote (original language), machine translation (labelled), claim type label, effective date with its kind and precision ("in 2009" / "reported in 2015" / "found 2027"), source line (outlet or domain, title, publication date, reputation class in words: "the band's own channel", "reference database", "journalism", "research organisation", "crowd-sourced"), "archived {date}" link to the source record, "original" link, reviewed mark.

`accusation_only` claims are labelled "Allegation reported by {source}" and are visually distinct from documented facts.

### Source record `/source/{docId}`

Title, URL, domain, publication date, archive date, SHA-256 of the archived content, the cited excerpts with the quote highlighted, the bands whose published assessments cite it. Statement: "We keep an archived copy of this page as it was on {date} so that the quotation can be verified. Contact us to inspect it."

### Methodology `/methodology`

Sources used and excluded; how claims are extracted and verified (a chain of small task-specific models that copy, classify and check quotes; they cannot write text, and summaries are assembled from fixed templates); how those models are trained (a local language model labels examples overnight, and the reviewer's decisions are the reference they are measured against; no data leaves the machine); what "provisional" means; the tier rules in plain language; what human review covers; association cap at tier 2; how ratings change over time (tier history and its causes, including "our method changed"; the dormancy note, and why old evidence never lowers a rating by itself); known limits (languages, coverage, small models, machine translation); versions; how to dispute; corrections log link. Content is owned by 08 (`public-policies.md`); this section provides the page.

### Dispute `/dispute/new`, `/dispute/{ref}`

Form fields as in [api-spec.md](api-spec.md). Before the form: what a dispute can achieve, the 14-day target, what happens to the contact address (encrypted, used only to reply, deleted 90 days after closing). After submit: the reference, shown once, with a prompt to save it. Status page: state, dates, and the resolution summary when closed.

### Tip `/tip/new`

URL and note. States plainly: tips are leads for research, are not published, and excluded platforms cannot be accepted.

### Static pages

`/about` (who runs it, contact; depends on OD-5), `/privacy`, `/corrections` (public list of upheld disputes and corrections: date, band, what changed; no claimant data).

## Things the site deliberately does not have

Lists or rankings by tier; "worst bands" pages; per-person pages; band logos or photos; comments; share buttons with pre-filled text; embeddable badges; any wording generated outside the templated, validated summary.
