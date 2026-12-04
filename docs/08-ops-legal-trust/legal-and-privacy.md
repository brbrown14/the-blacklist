# Legal and privacy — brief for counsel

> **This document is not legal advice.** It was written by the engineering side to give a lawyer the facts, the controls already designed, and the questions that need a legal answer. Statements about what the law requires are the authors' working understanding and are marked as assumptions to be confirmed. Public launch is blocked until counsel has reviewed this document and open decision OD-5 (publisher identity and jurisdiction) is closed.

## 1. What the service does (facts for counsel)

- A public website that shows, for a metal band, one of five ratings (T0–T4, defined in the source plan) about documented Nazi or fascist ties, with the evidence: verbatim quotes, links to sources, and a short summary.
- Evidence is gathered automatically from public sources and extracted by a chain of small task-specific models (classifiers and a span tagger that copies quotes from the source; they cannot write free text), all running on the operator's own machine. A rating is derived by fixed rules plus a statistical scorer. The summary is assembled from fixed sentence templates.
- The models are trained on the same machine: a locally hosted language model (Qwen3-8B) labels sample passages overnight, and the reviewer's decisions are used as the reference labels. Nothing is sent to an outside service (OD-9). The models are retrained regularly, and a rating can change when a model changes; the band page then says so ("our method changed, not the evidence").
- T1, T3 and T4 ratings are published only after a human reviewer approves them. T0 and T2 are published automatically.
- Band members are natural persons. Claims can concern individuals (membership of an organisation, a conviction, a statement).
- It is a personal, non-commercial project run from one machine. No advertising, no accounts for the public, no data partnerships.
- Operator location, legal form and the audience's main jurisdictions are **not yet decided** (OD-5). The subjects are worldwide, with many in the EU.

## 2. Defamation and related claims

### Exposure as the authors understand it (assumption)

Publishing that a band or person has Nazi ties is a serious factual allegation. If false, or if an opinion is presented as fact without basis, it may be actionable in most jurisdictions; standards, burdens of proof and defences differ widely (for example between the United States, England and Wales, Germany, Poland). Automated generation does not remove publisher responsibility.

### Controls already designed, mapped to system features

| Risk | Control | Where specified |
|---|---|---|
| False statement of fact | The site shows **what a named source says**, quoted verbatim with a link, not an unsourced assertion. Every quote is machine-checked to exist in the stored page | 04 `verification.md`, 01 `schema.md` (`claim`) |
| Wrong band (namesake) | ID-based entity resolution, human merge queue, the verification pass asks "about this band?", disambiguation shown on every page | 03 `entity-resolution.md` |
| Automated error on a serious rating | Human review before publishing T1, T3, T4 once public (personal mode reviews afterwards, G-14, and going public requires every such result to be reviewed first); enforced in the application and by a database trigger; T4 needs ≥2 independent sources | 05, 01 (`assessment_publish_guard`) |
| Guilt by association | Associations are shown as associations; association can never produce more than T2 (hard rule and scorer design) | 04 `graph-propagation.md`, 07 `scorer-training.md` |
| Overstated wording | Fixed wording per tier; forbidden phrases per tier (for example "is a Nazi band" for T2) rejected automatically in summaries | 06 `pages.md`, 00 contracts |
| Implying innocence or guilt beyond evidence | Lowest rating is "No evidence found" with a coverage note, never "clean"; accusations without evidence are typed `accusation_only` and cannot raise a tier | source plan, 04 |
| Stale information | Re-crawl schedule (statement sources re-checked weekly for rated bands); new evidence triggers re-analysis at once; `as of` dates and source freshness on every page; every claim shows what kind of date it has; disavowals are a first-class claim type and produce T1; when the latest evidence is old the page says so (dormancy note) and the reviewer is alerted; public tier history with the cause of each change | 02, 04 `temporal-tracking.md`, 06 |
| No right of reply | "Dispute this" on every page; 14-day SLA; denials are stored and shown (`denial` claim type) | 05, [public-policies.md](public-policies.md) |
| Inability to act fast | Emergency unpublish in under a minute; per-band withdrawal state | [runbooks.md](runbooks.md) |
| No proof of diligence | Archived snapshot of every cited page; audit log of every publish and override with reasons; version stamps on every assessment; evaluation results with false-positive bounds | 02, 05, 07 |
| Unreliable sources | Source reputation weights; independence groups; watchdog sources weighted, not trusted blindly (R-12) | 04 `scoring.md` |
| Machine translation errors | Original-language quote always shown; translation labelled as a machine translation | 01 (`claim.translation`), 06 |

### Residual risks the authors see

- T2 is auto-published. It is worded as association, but "label-mate of X" next to a band's name may still be damaging. Should T2 also require review, at least for the first N months? (Q-3)
- The one-paragraph summary is no longer written by a language model: it is assembled from fixed templates filled only with cited claims, entity names and dates (G-15). It is still automatically composed prose about real people. (Q-4)
- **Old evidence never lowers a rating by itself** (OD-10): a band whose ties are many years old keeps its tier, with a note saying how old the latest evidence is, until a disavowal or a reviewer decision. That protects against a band "clearing itself" by going quiet, but it is also a choice to keep publishing old allegations about people who may have changed. Is the dormancy note plus the dispute path enough for the balancing test? (Q-28)
- A source we quote may itself be defamatory; republication liability varies by jurisdiction. (Q-5)
- Reviewer capacity is one person at the start (R-13).

## 3. Data protection (GDPR and similar)

### 3.1 Why GDPR is assumed to apply

Band members are identifiable natural persons; many are in the EU; the site is offered to EU visitors. Assumption: GDPR applies regardless of where the operator is, unless counsel says otherwise. Where a band is a one-person project, band-level data is personal data too.

### 3.2 Roles

| Role | Who (assumption) |
|---|---|
| Controller | The project owner (identity per OD-5) |
| Processors | Off-box backup provider (encrypted data; still a processor); DNS/TLS providers see no personal data beyond visitor IPs; a captcha provider if a third-party one is chosen (OD-3). **No model or training provider**: inference, teacher labelling and training all run on the host (OD-9) |
| Joint controllers | None intended |
| Data subjects | Band members and other persons named in evidence; people who file disputes or tips; staff; site visitors (minimal) |

### 3.3 Categories of personal data

| Data | About | Sensitivity | Stored where |
|---|---|---|---|
| Names, stage names, aliases, band memberships with dates | Members | Ordinary | `entity`, `entity_alias`, `edge` |
| **Claims about political views or affiliations** (ideology, membership of organisations) | Members | **Special category (Art. 9: political opinions; possibly also philosophical beliefs)** | `claim` |
| **Claims about criminal convictions** (`conviction` claim type) | Members | **Art. 10 data** (criminal convictions and offences) | `claim` |
| Quotes from sources that mention persons | Members and third parties named in passing | Mixed | `chunk`, `claim`, snapshots |
| **Training data**: teacher labels on passages (with located quotes, speaker and subject), weak signals about bands, and the reference set exported from review decisions | Members and persons named in passages | **Special category and Art. 10 data**, as for claims | `train_label`, `weak_label`, reference-set exports in `exports` |
| **Trained models** and their data manifests (IDs and hashes of every training row) | Indirectly, the same persons | A fine-tuned classifier is not designed to reproduce its inputs, but memorisation of rare strings cannot be ruled out (*assumption*) | `models` bucket, `model_version` |
| Dispute contact e-mail (encrypted), dispute text | Claimants | Ordinary, but at-risk individuals | `dispute` |
| Tip text and URLs | Tipsters (no identity collected) and persons named | Mixed | `tip` |
| Daily-salted client hash | Visitors who request analysis | Pseudonymous | `analysis_request` |
| Staff e-mail, OIDC subject, actions | Staff | Ordinary | `staff_user`, `review_action`, `audit_log` |

By decision G-12 the system does **not** store birth dates, addresses, photos, family relations or non-music employment, and persons have no public page of their own in v1.

### 3.4 Lawful basis — candidates for counsel to assess

| Processing | Candidate basis | Notes |
|---|---|---|
| Ordinary personal data of members | Art. 6(1)(f) legitimate interests | Needs the assessment outlined in 3.5 |
| Special-category data (political opinions) | Art. 9(2)(e) data manifestly made public by the data subject — fits self-identification, own lyrics, own statements; **does not obviously fit** claims by third parties about a person | For third-party-sourced claims the authors see only: the journalistic exemption under Art. 85 as implemented nationally, or Art. 9(2)(g) substantial public interest under national law. Both depend on jurisdiction (Q-7, Q-8) |
| Criminal-conviction data | Art. 10: only under official authority or where Union or Member State law authorises it | Likely the hardest point. Journalistic exemption again the main candidate. Fallback: drop the `conviction` claim type for natural persons, or show only convictions reported by court records or mainstream press, at band level without naming the person (Q-9) |
| Dispute handling | Art. 6(1)(f) or (c) | Contact data used only to answer |
| Staff data | Art. 6(1)(b)/(f) | — |
| Security logs, rate limiting | Art. 6(1)(f) | No raw IPs stored by the application |

### 3.5 Legitimate-interest assessment — outline to be completed with counsel

1. **Purpose test.** Interest pursued: informing fans, venues, labels and promoters about documented extremist ties in a music scene; an interest also of the public (countering the spread and funding of extremist content). Is it lawful, specific, real?
2. **Necessity test.** Could the purpose be met with less data? Measures taken: band-level focus; persons appear only as part of band evidence; no person pages; no data beyond music-related identity and cited claims; no profiling of fans; no tracking of visitors. Is naming individuals necessary where the claim concerns an individual (membership, conviction)? Alternative: role-only wording ("a founding member") — weaker evidence, less intrusion (Q-10).
3. **Balancing test.** Factors against: stigmatising nature of the label; risk of error; risk of harassment or violence against a named person; persistence and search-engine visibility; data about past conduct of people who have changed. Factors for: the data subjects are public performers acting in a public role; the claims are sourced from public material; safeguards (human review, sources shown, dispute path, T1 for disavowal, corrections policy, association cap). Reasonable expectations: a performing musician expects scrutiny of public statements and releases; less so of private associations.
4. **Safeguards to record.** All controls in section 2; data minimisation G-12; retention rules 3.8; `noindex` option for pages under dispute; evaluation false-positive bounds.
5. **Outcome and review date.** To be written with counsel; reviewed yearly and after any upheld dispute that reveals a systemic issue.

### 3.6 Further GDPR items

| Item | Position / assumption | Question |
|---|---|---|
| **DPIA (Art. 35)** | Assumed **required**: large-scale processing of special-category and conviction data, systematic evaluation of persons, new technology (machine-learning models trained on that data, and a local language model labelling it) | Q-11 |
| **Information to data subjects (Art. 14)** | Data is not collected from the subjects. Individual notification of thousands of musicians is assumed to be disproportionate (Art. 14(5)(b)); a public privacy notice and methodology page would be the measure. Is that sufficient? Should bands rated T3/T4 be notified where a contact is known, before or at publication? | Q-12 |
| Automated decision-making (Art. 22) | The rating is not a decision with legal effect taken about a person by the controller, but it may "similarly significantly affect" (lost bookings). T1/T3/T4 have human review; T0/T2 do not | Q-13 |
| Breach notification (Art. 33/34) | Incident procedure in [security.md](security.md); 72-hour clock assumed | Q-14 |
| EU representative (Art. 27) | Needed if the controller is outside the EU and none of the exemptions apply | Q-15 |
| Records of processing (Art. 30) | Will be kept; the tables in this document are the starting point | — |
| International transfers | None while everything runs on one host in a known country; the backup provider's location matters (OD-2) | Q-16 |
| Children | Not targeted; no accounts | — |
| Cookies / ePrivacy | Public site sets no cookies and uses no analytics. Admin site sets a session cookie (strictly necessary). A third-party captcha could change this (OD-3) | — |

### 3.7 Data subject requests — procedure as designed

Entry point: the dispute form with type "privacy request", and a published e-mail address. Tracked in `dispute` with `claimant_role` and a 30-day due date (one month under Art. 12; the 14-day dispute SLA is the internal target).

| Request | Handling |
|---|---|
| **Access (Art. 15)** | Verify identity proportionately (see below). Export from the database everything linked to the person's `entity_id`: aliases, edges, claims with sources, assessments that cite them, review actions about them. `bb-cli privacy export --entity <id>` |
| **Rectification (Art. 16)** | Treated as a dispute on the specific claim: reviewer checks the source; wrong-subject or wrong-content claims are rejected (`review_status = rejected`), assessment re-scored; factual identity errors (name, membership dates) corrected at the edge or alias, with a note that upstream databases may re-introduce them (a suppression entry prevents that) |
| **Erasure (Art. 17) / objection (Art. 21)** | Reviewer + owner decide with the balancing test; counsel consulted for T3/T4. Possible outcomes: (a) refuse with reasons where the journalistic / public-interest basis holds; (b) remove person-level claims and keep band-level evidence that does not identify the person; (c) remove the person's name from public display (role-only wording) while keeping the evidence internally; (d) full removal and suppression. `bb-cli privacy erase --entity <id> --mode b|c|d`. For (b) and (d) the erasure also covers **training data**: the matching `train_label` rows and reference-set items are deleted (or the person's spans removed), the chunks are excluded from future teacher sampling, and every **active model whose data manifest lists an erased row is retrained** without it at the next weekly retrain (or on demand), then promoted through the normal gate; the old version's artefacts are deleted rather than kept for rollback. Until then the erasure is recorded as pending on the request. Whether retraining is required at all, or deleting the training rows is enough, is a question for counsel (Q-29) |
| **Restriction (Art. 18)** | While a request is assessed, the affected claims are hidden from the public page (assessment status `disputed`, claims flagged), unless the owner records a reason not to |
| Suppression list | A removed person or claim is recorded as a hash of `(source, external_id)` or of the claim `dedup_key`, so re-crawling does not silently re-create it. This list is itself minimal personal data kept under Art. 17(3)/legitimate interest (Q-17) |
| Backups | Erased data remains in encrypted backups until they age out (maximum 6 months monthly retention); it is not restored into production: the journal replay step re-applies erasures and the suppression list after any restore, including deletions of training rows and of model artefacts trained on erased data |
| Identity verification | Enough to avoid acting on an impostor's request that would harm the real person (for erasure, the risk of a false request is low; for access, the risk of disclosure to the wrong person is higher). Preferred: a message from an official band channel or a verified account. No copies of identity documents are requested unless counsel advises it |

Schema note: the `suppression` table and the per-claim `public_hidden` flag were requested in [decisions.md](decisions.md) O-10 and are now part of `01/schema.md` ("Additions accepted from the section designs").

### 3.8 Retention

| Data | Retention |
|---|---|
| Published claims, assessments, cited snapshots | While the assessment is published, and afterwards as needed to defend a legal claim (period per counsel, Q-18) |
| Rejected claims | 24 months (needed to stop re-extraction and to audit reviewers), then the quote text is cleared and the `dedup_key` kept |
| Unpinned snapshots and their chunks | Evicted by the size cap; at most 24 months |
| Dispute contact e-mail | Deleted 90 days after the dispute closes; dispute text 24 months, then anonymised |
| Tips | 12 months after triage |
| `analysis_request` client hashes | 30 days (the salt is rotated daily and discarded, so they are not re-identifiable after a day) |
| Audit log | Indefinite (integrity record); contains staff IDs and entity IDs, no free text about persons beyond reasons written by reviewers |
| Staff accounts | Deactivated on departure; audit entries retained |
| Backups | 6 months maximum |
| Logs | 14 days; no personal data by policy |
| Teacher labels (`train_label`), weak labels | While the chunk they label is retained; deleted with it (snapshot eviction, erasure). A model's data manifest keeps only IDs and hashes |
| Reference set (from review decisions) | As `review_action` (needed as evaluation ground truth); person-level items follow erasure requests |
| Trained model artefacts | Active version plus the last 3 retired per stage (for rollback); rejected candidates 30 days, then deleted (reports kept). Versions trained on erased data are deleted |

### 3.9 The models and personal data

- **All processing stays on the host** (OD-9): run-time inference (the S1–S6 chain), the overnight teacher (Qwen3-8B) and training. No evidence text, label or model leaves the machine except inside the encrypted backup. Rented GPUs and hosted model APIs are not on the escalation path any more (`../00-system-architecture/model-serving.md`), so Q-19 is moot unless that decision is reopened.
- **Training on personal data is a processing purpose of its own.** We train models on passages that name members and on the reviewer's decisions about them, for the same purpose as the site (finding documented evidence accurately). Counsel should confirm this is compatible with the original purpose (Art. 6(4)) and covered by the same legitimate-interest assessment and DPIA (Q-30).
- The models extract, classify and check; they do not decide a tier and they do not write text. Rules, the scorer and review decide. Bias in the models (for example against non-English sources, or towards flagging pagan themes) is a quality risk measured against reviewed decisions and spot checks (07), not a separate processing.
- Third-party base models (Qwen3, XLM-RoBERTa, mDeBERTa, opus-mt, bge-m3) were trained by others on their own data; we use them under their licences and do not process that data.

## 4. Sources: terms of use, copyright, database rights

- The per-source terms matrix (API terms, robots rules, rate limits, licence of the data, attribution duties) is maintained in `../02-ingestion-connectors/sources/` — one file per source with a "ToS notes" section — and summarised in that section's README. It is reviewed quarterly (risk R-11).
- Points for counsel:
  - **Quotation**: the site shows short verbatim quotes with attribution and link. Assumed to fall under quotation exceptions / fair use; lyrics quotes are short excerpts. (Q-20)
  - **Archived snapshots**: full copies of pages are stored. Design position: the **public** sees the quote, the link and the snapshot's hash and capture date; the **full snapshot is shown to reviewers only**, and to a disputing party or a court on request. Public display of full archived pages would be a copyright question. `01/architecture.md` mentions a "public snapshot view"; this document recommends against it until counsel has answered. (Q-21, and O-11)
  - **Scraping without an API** (Metal Archives, Bandcamp): robots.txt is honoured and the rate is very low; contract-by-terms and database-right exposure in the EU to be assessed. (Q-22)
  - **Licensed data** (MusicBrainz CC0 core / CC BY-NC-SA supplementary, Wikidata CC0, Wikipedia CC BY-SA, Discogs CC0 dumps vs restricted API data): attribution and share-alike duties on what the site displays; non-commercial limits. (Q-23)
  - **Display of unlawful symbols or texts**: some jurisdictions restrict displaying Nazi symbols or certain statements even in reporting (for example Germany's §86a StGB with its exceptions for education and reporting). The site shows no images in v1 and quotes text as evidence. Is quoting explicit lyrics as evidence within the exceptions? (Q-24)

## 5. Other regimes to check

| Topic | Note |
|---|---|
| Publisher identification (imprint duties) | Several EU states require a named, reachable publisher on websites. Conflicts with staff safety (threat model). OD-5, Q-1 |
| EU Digital Services Act | The site hosts no user content publicly (tips and disputes are private). Assumed mostly out of scope beyond basic points of contact. Q-25 |
| Anti-SLAPP protections | Which jurisdictions offer them to a publisher like this. Q-2 |
| Insurance | Media liability insurance for a private individual: available and affordable? Q-26 |
| Legal entity | Whether to publish as an association or company to separate liability. Q-1 |
| Product disclaimers | The methodology page states limits; disclaimers do not replace diligence. — |

## 6. Questions for counsel

| # | Question |
|---|---|
| Q-1 | Who should the publisher be (individual, association, company), in which jurisdiction, and what identification must the site show? (OD-5) |
| Q-2 | In the chosen jurisdiction and the main target jurisdictions, what are the defamation standards, burdens and defences for (a) T4/T3 statements, (b) T2 association statements, (c) "No evidence found"? |
| Q-3 | Is auto-publication of T2 acceptable, or should it be reviewed? |
| Q-4 | Does an automatically composed summary (fixed templates filled with verified cited claims) and human-reviewed for T1/T3/T4, create additional exposure compared with listing the claims only? |
| Q-5 | Republication liability when quoting a third-party source that later proves wrong; effect of prompt correction. |
| Q-6 | Is the fixed tier wording in `06/pages.md` appropriately framed as sourced fact vs opinion? Please review the exact strings. |
| Q-7 | Does the journalistic exemption (Art. 85 and national law) cover this project in the chosen jurisdiction? What conditions apply? |
| Q-8 | For third-party-sourced claims about a person's political affiliation, which Art. 9(2) condition can be relied on? |
| Q-9 | Can conviction data about named persons be processed and published at all (Art. 10)? If only in limited form, which? |
| Q-10 | Should individuals be named in public evidence, or referred to by role, by default? |
| Q-11 | Confirm a DPIA is required; review the draft. Is prior consultation with the authority (Art. 36) needed? |
| Q-12 | Is a public notice enough for Art. 14, and should T3/T4 subjects be notified individually? |
| Q-13 | Does Art. 22 apply to T0/T2 auto-publication? |
| Q-14 | Breach notification duties and the competent authority. |
| Q-15 | Is an EU representative required? |
| Q-16 | Constraints on the location of the backup provider. |
| Q-17 | Is keeping a hashed suppression list after erasure acceptable? |
| Q-18 | Retention period for evidence after an assessment is withdrawn, for defence of claims. |
| Q-19 | Conditions for using a rented GPU or a hosted LLM API with this data. *Moot while OD-9 stands (everything local).* |
| Q-20 | Limits on quoting (length, lyrics) under the applicable copyright exceptions. |
| Q-21 | May full archived snapshots be shown publicly, to disputing parties, or only kept as internal proof? |
| Q-22 | Exposure from robots-compliant low-rate scraping of sites without an API, under their terms and database right. |
| Q-23 | Attribution, share-alike and non-commercial duties for the listed data licences as the site uses them. |
| Q-24 | Quoting extremist lyrics or slogans as evidence: any criminal-law limits in the target jurisdictions? |
| Q-25 | DSA obligations, if any. |
| Q-26 | Insurance options. |
| Q-27 | How to respond to a cease-and-desist: who answers, in what time, and should the band be unpublished pending assessment? (feeds the takedown criteria in [public-policies.md](public-policies.md)) |
| Q-28 | Old evidence never lowers a rating by itself (OD-10); the page shows a dormancy note instead. Is that defensible under the balancing test and defamation law for people who may have changed? |
| Q-29 | After an erasure, is deleting the person's training rows enough, or must models trained on them be retrained (and old versions deleted), as designed? |
| Q-30 | Is training models on passages and review decisions about named persons compatible with the original purpose (Art. 6(4)), and covered by the same LIA and DPIA? |

## 7. What changes in the system depending on the answers

| Answer | System change | Cost |
|---|---|---|
| T2 must be reviewed | Publish rule and trigger extended to tier 2 | Small code change; much larger reviewer load (R-13) |
| No naming of individuals | Public claim view replaces names with roles; internal data unchanged | Moderate (06, 04 summary templates) |
| No conviction data | Remove `conviction` from extraction for persons, or restrict to band-level wording | Small; re-score |
| Individual notification required for T3/T4 | Notification step and waiting period in the review workflow | Moderate (05) |
| No public snapshots | Already the recommended default | None |
| Review must be by two people for T4 | Already supported (`second_reviewed_by`, OD-4) | Needs a second reviewer |
| Geo-restriction for certain jurisdictions | Caddy geo rule; weak control | Small |
| Retraining not required after erasure (Q-29) | Delete training rows only; keep model versions for rollback | Saves a retrain per request |
| Dormant ties must lower or hide a rating (Q-28) | Reverses OD-10: a time-decay rule in 04 and a different note | Moderate; owner decision first |
