# Public policies

Texts the site publishes about itself. The wording here is a draft outline; final wording is reviewed by counsel (see [legal-and-privacy.md](legal-and-privacy.md), Q-6) and lives in the web app as translatable content (06).

## 1. Methodology page — outline

| Section | Content |
|---|---|
| What this site is | A research aid that collects published evidence about Nazi and fascist ties of metal bands and shows it with sources. It is not a court and not a statement about anyone's private beliefs |
| What a rating means | The five tiers with their definitions and publish rules, taken from one source of truth (`bb-core::taxonomy`), so the page cannot drift from the system |
| What a rating does not mean | "No evidence found" is not a clearance; it states what was checked and when. "Associations" does not mean the band shares the views of those it is associated with |
| Where the data comes from | The source list with what each is used for and how much weight it carries (reference data, journalism, research organisations, crowd signals), and what is excluded and why |
| How evidence is extracted | Pages are archived. An **automated chain of small task-specific models**, running on our own machine, does the reading: one decides whether a passage is relevant at all, one marks the exact sentence (so a quote is always copied from the page, never rewritten), one classifies what kind of claim it is, one checks whether it is about this band and not a namesake, and a separate verification model checks that the passage really supports the claim. None of these models can write text. The summary is built from fixed sentence templates filled with the cited claims |
| How the models are trained | A larger language model on the same machine labels sample passages overnight (the "teacher"); the reviewer's decisions on real results, plus a small weekly set of random spot checks, are the reference against which the models are trained and measured. Models are retrained regularly and a new version is used only after it passes fixed checks, including zero wrong T3/T4 ratings on reviewed cases; any new version that would change a T1, T3 or T4 rating needs the reviewer's approval. Nothing is sent to outside services |
| Provisional status | Until enough reviewed results exist to measure accuracy, the method is marked **provisional**: the published figures then describe agreement with the teacher model, not accuracy, and the band page footer says so |
| How a rating is derived | Rules first (listed in plain language, including "association alone never exceeds T2" and "T4 needs two independent sources"), a statistical model within those rules, then human review for T1, T3 and T4 |
| Human review | What reviewers check; that they can override with a written reason; that every action is logged |
| How ratings change over time | New evidence about a rated band is picked up when its sources are re-checked and re-analysed straight away. Each band page shows a **tier history**: when the rating changed and why (new evidence, evidence withdrawn, disavowal, reviewer decision, change in associations, or **a change in our method rather than in the band**). When the most recent evidence is old, the page says "The most recent evidence dates from {year} … This does not change the rating." Old evidence alone never lowers a rating; only a documented disavowal or a reviewer's decision with a written reason does |
| Known limits | Coverage is partial and demand-driven; small models make mistakes, especially with satire, quoting an opponent, and pronouns across sentences (those go to review as "unclear"); non-English evidence is harder; sources can be wrong; name collisions; information can be out of date. Each band page shows its own coverage and dates |
| Measured accuracy | Aggregate results against the **reference set** built from review decisions and spot checks: its size and composition, false-positive bound with its confidence interval, recall, last evaluation date and version stamps (from 07). While provisional, this section says so and shows only consistency figures. No per-band evaluation data |
| Translations | Quotes are shown in the original language; translations are made by a local machine-translation model (opus-mt), marked "machine translation", and omitted when an automatic check finds them unfaithful |
| Disavowals | How a band's documented change of position is recorded (T1) and what makes one credible |
| Corrections and disputes | Links to sections 2 and 3 |
| Privacy | Link to the privacy notice: what is stored about persons and what is not (G-12), rights, contact |
| Versions | Current ruleset, scorer, stage model and summary template versions; changelog of methodology changes, including each model promotion (a `method_change` in tier histories) |
| Who runs it | As decided under OD-5 |

The page is generated partly from data (tier table, rule list, source list, version stamps, evaluation numbers) and partly hand-written. A CI check fails if the rule list on the page and the ruleset version in code differ.

## 2. Corrections policy

1. **Anyone can report an error** through "Dispute this" on a band page or the contact address. No account needed.
2. **What counts as an error**: wrong band (namesake), misquoted or mistranslated source, source that does not say what the claim says, outdated information (a later disavowal or correction by the source), factual identity errors, a source that has itself been retracted.
3. **What we do**: a reviewer checks the claim against the archived page and any new material. Outcomes: claim removed; claim kept; claim re-typed; rating changed; band re-analysed.
4. **Speed**: acknowledgement within 3 days; decision within **14 days** (section 3). Clear errors on T3/T4 ratings are corrected at once and the band is unpublished while the rest is checked.
5. **Visibility**: a correction that changes a rating is noted on the band page for 12 months ("Rating changed on <date>: <reason category>") and entered in the transparency log (section 5). Corrections that remove a serious rating entirely leave a neutral note only if the band wants one.
6. **Source corrections**: if a cited source publishes a correction or retraction, the claim is re-reviewed regardless of any dispute; the re-crawl detects changed pages, and claims on a changed page are flagged.
7. **No retaliation, no fees.** Disputes are never published, and the identity of the person disputing is confidential.

## 3. Dispute process and SLA

```mermaid
stateDiagram-v2
  [*] --> open: submitted (captcha, rate-limited)
  open --> investigating: triaged ≤ 3 days, acknowledgement sent
  investigating --> upheld: error confirmed
  investigating --> partially_upheld: some claims changed
  investigating --> rejected: evidence stands
  upheld --> closed: rating updated, reply sent
  partially_upheld --> closed: reply sent
  rejected --> closed: reasons sent
  open --> closed: abusive or duplicate
```

| Step | Deadline | Detail |
|---|---|---|
| Acknowledge | 3 days | Reference number (`public_ref`), what happens next. Sent only if a contact was given |
| Triage | 3 days | Abusive, duplicate, or valid. Category: wrong band, wrong content, outdated, privacy request, legal notice |
| Interim measure | at triage | For T3/T4: if the dispute raises a plausible, specific error, the page shows "under review" (`assessment.status = disputed`) and may be set `noindex`. If it shows a clear error, unpublish at once |
| Decision | **14 days** from submission (`dispute.sla_due_at`) | By a reviewer who did not publish the original assessment, where a second reviewer exists (OD-4) |
| Extension | once, +14 days, with a reason sent to the claimant | For non-English sources or when waiting for a source's own correction |
| Reply | with the decision | Outcome and reasons, citing the claims concerned |
| Further review | 30 days after the reply | One request for a second look, handled by the admin; after that, only new evidence reopens a case |
| Privacy requests | 30 days statutory, 14 days target | Per [legal-and-privacy.md](legal-and-privacy.md) 3.7 |

What a claimant is asked for: which band, which claim (each claim has a "dispute this claim" link), what is wrong, any supporting links, and optionally a contact and their relation to the band. Proof of identity is not required to file; the reviewer weighs unverified statements accordingly. A disavowal sent through the form is **not** itself evidence: it becomes evidence when published on a channel attributable to the band, which the system then cites.

Alerts: 3 days before the SLA and on breach ([observability.md](observability.md)).

## 4. Takedown and unpublish criteria

An assessment is withdrawn from public view (`assessment.status = withdrawn`, band page falls back to "No published assessment") when any of the following holds. Evidence stays stored internally.

| # | Criterion | Who decides | Speed |
|---|---|---|---|
| U1 | Wrong-subject error confirmed or strongly suspected (namesake, wrong merge) | any reviewer | immediately |
| U2 | A decisive claim's quote is not on the archived page, or the snapshot fails its hash check | automatic (scrub job) + reviewer | immediately |
| U3 | A T3/T4 or T1 assessment is found published without a recorded review | automatic invariant check | immediately; incident |
| U4 | The only sources for a T3/T4 rating are retracted, or drop below the independence requirement | reviewer | within 24 h |
| U5 | Credible, specific legal notice (cease-and-desist, court order) | admin, with counsel | within 24 h pending assessment (Q-27) |
| U6 | Credible threat to a person's safety arising from the page | admin | immediately |
| U7 | Erasure or objection upheld | admin | within the statutory period |
| U8 | Suspected tampering with assessments, claims or the audit chain | admin | all affected assessments, immediately |
| U9 | Systemic fault found in a ruleset, scorer, stage model or summary template version | admin | all assessments produced by that version at T3/T4, until re-scored and re-reviewed (a stage model is also rolled back, runbook 15) |

Not grounds for unpublishing by themselves: a bare denial, a threat without specifics, volume of complaints, or pressure campaigns. These are recorded; a denial is shown on the page as a `denial` claim.

Republishing after U1–U9 requires a fresh review, even for tiers that normally auto-publish.

Global switch: `BB_API__PUBLIC_ASSESSMENTS=off` makes every band page show "temporarily unavailable" for ratings while search and methodology stay up. Used for U8 or U9 when the scope is unknown.

## 5. Transparency log

A public page, updated monthly, with counts and a list of rating changes. It contains **no personal data and no dispute details**.

| Content | Source |
|---|---|
| Number of bands with a published assessment, by tier | `public_assessment` |
| Assessments published, changed and withdrawn in the period, by reason category (`correction`, `new evidence`, `dispute upheld`, `disavowal recorded`, `method change`, `legal`, `privacy`, `system fault`) | `review_action`, history `change_cause` |
| List of rating changes: band, old tier → new tier, date, reason category | tier history (`change_cause`, 04 `temporal-tracking.md`) joined to `review_action` (only for bands that still have or had a public page; withdrawals for privacy or safety reasons are counted but not listed) |
| Disputes received, decided, upheld, partially upheld, rejected; median time to decision; SLA breaches | `dispute` |
| Legal notices received (count), outcome categories | `dispute` with category `legal notice` |
| Methodology changes: ruleset, scorer, stage model, summary template and hypothesis template versions with dates and a one-line description; model promotions and rollbacks, with the number of public tiers each changed | version stamps, `model_version`, changelog |
| Evaluation summary for the current versions, labelled provisional where it is | 07 reports (aggregates) |
| Incidents affecting published data | incident notes |

Generated by `bb-cli report transparency --month YYYY-MM` into a JSON file that the web app renders; reviewed by a human before it is published. A read-only database view for the change list would simplify this (see [decisions.md](decisions.md) O-10).

## 6. Privacy notice — outline

Who the controller is (OD-5); what data about musicians is processed and from which public sources; purposes and legal basis (as settled with counsel); what is not collected (G-12); retention; recipients (backup provider; none other by default); rights and how to use them (dispute form, e-mail); right to complain to a supervisory authority; visitors: no cookies, no analytics, no accounts, server logs without IP addresses; dispute and tip data handling; contact.

## 7. Other published items

| Item | Content |
|---|---|
| `/.well-known/security.txt` | Security contact, preferred languages, policy link |
| `robots.txt` of our own site | Allow indexing of band pages with published assessments; disallow admin, API, and pages marked "under review" (also `noindex` header) |
| Crawler information page | The URL in our crawler's User-Agent: who we are, what we fetch, how to ask us to stop, the rate we use. Requests to stop crawling a site are honoured by disabling the domain (`source_domain.enabled = false`) |
| Tips page | What a tip is (a lead, never evidence), what happens to it, that submitting URLs of public pages is preferred to free-text accusations |
| Code of conduct for reviewers (internal, summarised publicly) | Conflicts of interest, no reviewing bands one has a personal connection to, written reasons, confidentiality of disputes |
