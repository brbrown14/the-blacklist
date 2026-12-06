/**
 * Policy texts in English, as structured content for `ui/Content.tsx`.
 *
 * Source: docs/08-ops-legal-trust/public-policies.md (methodology outline,
 * corrections policy, dispute process, unpublishing criteria, transparency
 * log, privacy notice outline, crawler page) and legal-and-privacy.md
 * (retention, rights). These are DRAFTS pending review by counsel; the
 * publisher identity (OD-5) is still open and is not stated here.
 *
 * The same wording rules as the catalogue apply: describe evidence and
 * process, never characterise a band, never imply absence of ties.
 */
import type { ContentSection } from "../../ui/Content";

export const methodologyBeforeTiers: readonly ContentSection[] = [
  {
    id: "what-this-is",
    heading: "What this site is",
    blocks: [
      {
        kind: "p",
        text: "The Blacklist is a research aid. It collects published evidence about Nazi and fascist ties of metal bands and shows it with its sources. It is not a court, and it makes no statement about anyone's private beliefs.",
      },
      {
        kind: "p",
        text: "Every band page shows what named sources say, quoted word for word and linked, together with what was checked and when. The rating is a short label for that evidence; it is read on the page, next to the evidence, and not on its own.",
      },
    ],
  },
];

export const methodologyAfterTiers: readonly ContentSection[] = [
  {
    id: "not-meant",
    heading: "What a rating does not mean",
    blocks: [
      {
        kind: "ul",
        items: [
          '"No evidence found" is a statement about a search, not about a band. It says what was checked and when, and it does not mean that no ties exist.',
          '"Associations / concerns" records documented links, such as a shared label or a split release. It does not mean that the band shares the views of those it is linked to.',
          "A band that has not been analysed has no rating at all. Nothing can be concluded from that.",
          "Confidence describes how complete and consistent the evidence is, not how serious the rating is.",
        ],
      },
    ],
  },
  {
    id: "sources",
    heading: "Where the data comes from",
    blocks: [
      {
        kind: "table",
        caption: "Sources and what they are used for",
        head: ["Source", "Used for", "Weight"],
        rows: [
          [
            "MusicBrainz, Wikidata",
            "Identity of bands, members, labels and releases",
            "Reference data",
          ],
          ["Discogs", "Labels, credits, split releases", "Reference data"],
          ["Metal Archives", "Line-ups, labels, splits, lyrical themes", "Reference data"],
          [
            "Wikipedia (many languages)",
            "Prose about controversies, with its own references",
            "Reference data",
          ],
          ["News articles", "Reporting, court coverage, cancellations", "Journalism"],
          [
            "Research organisations",
            "Researched profiles of scenes and groups",
            "Research; weighted, not trusted blindly",
          ],
          [
            "Bandcamp, Bluesky",
            "Label rosters and the band's own statements",
            "The band's own channel",
          ],
          ["Last.fm tags, Reddit", "Leads for research only", "Crowd signal; low weight"],
        ],
      },
      {
        kind: "p",
        text: "Each band page lists the sources that were checked for that band, how many documents each gave, and when each was last fetched.",
      },
    ],
  },
  {
    id: "extraction",
    heading: "How evidence is extracted",
    blocks: [
      {
        kind: "p",
        text: "Pages are archived as they were when we read them. The reading is done by an automated chain of small, task-specific models that run on our own machine:",
      },
      {
        kind: "ol",
        items: [
          "one decides whether a passage is relevant at all;",
          "one marks the exact sentence, so a quote is always copied from the page and never rewritten;",
          "one classifies what kind of claim it is;",
          "one checks whether the passage is about this band and not a namesake;",
          "a separate model checks that the passage really supports the claim.",
        ],
      },
      {
        kind: "p",
        text: "None of these models can write text. The summary on a band page is assembled from fixed sentence templates filled with the cited claims.",
      },
    ],
  },
  {
    id: "training",
    heading: "How the models are trained",
    blocks: [
      {
        kind: "p",
        text: "A larger language model on the same machine labels sample passages overnight. The reviewer's decisions on real results, plus a small weekly set of random spot checks, are the reference against which the models are trained and measured.",
      },
      {
        kind: "p",
        text: "Models are retrained regularly. A new version is used only after it passes fixed checks, including zero wrong tier 3 or tier 4 ratings on reviewed cases, and any new version that would change a tier 1, 3 or 4 rating needs the reviewer's approval. Nothing is sent to outside services.",
      },
    ],
  },
  {
    id: "provisional",
    heading: "Provisional status",
    blocks: [
      {
        kind: "p",
        text: "Until enough reviewed results exist to measure accuracy, the method is marked provisional. Published figures then describe agreement with the labelling model, not accuracy, and the footer of each band page says so.",
      },
    ],
  },
  {
    id: "derivation",
    heading: "How a rating is derived",
    blocks: [
      {
        kind: "p",
        text: "Rules come first, a statistical model works within those rules, and a person reviews tiers 1, 3 and 4. The main rules in plain words:",
      },
      {
        kind: "ul",
        items: [
          'Association alone never produces more than "Associations / concerns".',
          '"Explicit" needs explicit material from the band itself, documented by at least two independent sources.',
          '"Documented ties" needs a direct tie, such as a member\'s membership of an extremist organisation, a relevant conviction, or repeated releases or appearances with explicitly Nazi labels or festivals.',
          '"Past ties, disavowed" needs documented past ties and a later, dated, public disavowal by the band.',
          "An allegation that a source merely reports, without evidence, is shown as an allegation and cannot raise a rating.",
          "A denial or disavowal is shown wherever the related claim is shown.",
        ],
      },
      {
        kind: "p",
        text: 'Each band page lists, under "Why this rating", the rules that applied and the evidence items they rest on.',
      },
    ],
  },
  {
    id: "review",
    heading: "Human review",
    blocks: [
      {
        kind: "p",
        text: "A reviewer reads each claim side by side with the archived page, can reject single claims, and can override a rating with a written reason. Every action is logged. Pages say whether a rating was reviewed by a person or is an automated assessment that was not individually reviewed.",
      },
    ],
  },
  {
    id: "over-time",
    heading: "How ratings change over time",
    blocks: [
      {
        kind: "p",
        text: "New evidence about a rated band is picked up when its sources are re-checked, and the band is analysed again straight away. Each band page shows a tier history: when the rating changed and why — new evidence, evidence withdrawn, a disavowal, a reviewer's decision, a change in associations, or a change in our method and not in the evidence.",
      },
      {
        kind: "p",
        text: "When the most recent evidence is old, the page says from which year it dates and that this does not change the rating. Old evidence alone never lowers a rating; only a documented disavowal or a reviewer's decision with a written reason does.",
      },
    ],
  },
  {
    id: "limits",
    heading: "Known limits",
    blocks: [
      {
        kind: "ul",
        items: [
          "Coverage is partial and follows demand.",
          "Small models make mistakes, especially with satire, with someone quoting an opponent, and with pronouns across sentences. Such cases go to review as unclear.",
          "Evidence in languages other than English is harder to process.",
          "Sources can be wrong.",
          "Several bands can share one name; the page states which band it is about.",
          "Information can be out of date. Each band page shows its own coverage and dates.",
        ],
      },
    ],
  },
  {
    id: "accuracy",
    heading: "Measured accuracy",
    blocks: [
      {
        kind: "p",
        text: "Accuracy is measured against a reference set built from review decisions and spot checks. Aggregate results (size of the set, the bound on false positives, recall, the date and versions of the last evaluation) are published in the transparency log. While the method is provisional only consistency figures are shown. No evaluation data about single bands is published.",
      },
    ],
  },
  {
    id: "translations",
    heading: "Translations",
    blocks: [
      {
        kind: "p",
        text: "Quotes are shown in their original language, which is the authoritative text. Translations are made by a local machine-translation model, are marked as machine translations, and are left out when an automatic check finds them unfaithful.",
      },
    ],
  },
  {
    id: "disavowals",
    heading: "Disavowals",
    blocks: [
      {
        kind: "p",
        text: "A band's documented change of position is recorded as a claim of its own, with its date and source, and is shown beside the ties it answers. To count, it has to be public, attributable to the band, and later than the ties it concerns. A statement sent to us privately is not evidence until it is published on a channel that belongs to the band.",
      },
    ],
  },
  {
    id: "disputes",
    heading: "Corrections and disputes",
    blocks: [
      {
        kind: "p",
        text: 'Anyone can report an error with "Dispute this" on a band page, without an account. Disputes are decided within 14 days. The corrections page describes the process and lists rating changes.',
      },
    ],
  },
];

export const aboutSections: readonly ContentSection[] = [
  {
    id: "purpose",
    heading: "What this project is",
    blocks: [
      {
        kind: "p",
        text: "The Blacklist documents published evidence about Nazi and fascist ties of metal bands, so that fans, venues, labels and promoters can read the sources for themselves. It is a personal, non-commercial project: no advertising, no accounts, no data partnerships.",
      },
      {
        kind: "p",
        text: "It is an evidence record. It does not rank bands, has no lists by rating, shows no band logos or photos, and has no pages about individual people.",
      },
    ],
  },
  {
    id: "who",
    heading: "Who runs it",
    blocks: [
      {
        kind: "p",
        text: "The publisher's identity and legal details will be stated here before the site opens to the public.",
      },
    ],
  },
  {
    id: "reach-us",
    heading: "How to reach us",
    blocks: [
      {
        kind: "ul",
        items: [
          'An error in a rating or an evidence item: use "Dispute this" on the band page.',
          "A source we should read: use the tip form.",
          "A privacy request: use the dispute form and say so in your text, or write to the contact address.",
          "Security reports and requests to stop crawling a site: write to the contact address.",
        ],
      },
    ],
  },
];

export const correctionsSections: readonly ContentSection[] = [
  {
    id: "policy",
    heading: "Corrections policy",
    blocks: [
      {
        kind: "ol",
        items: [
          'Anyone can report an error through "Dispute this" on a band page or the contact address. No account is needed.',
          "What counts as an error: the wrong band (a namesake), a misquoted or mistranslated source, a source that does not say what the claim says, outdated information (a later disavowal or a correction by the source), factual identity errors, and a source that has itself been retracted.",
          "What we do: a reviewer checks the claim against the archived page and any new material. Outcomes: claim removed, claim kept, claim re-typed, rating changed, or band analysed again.",
          "Speed: acknowledgement within 3 days, decision within 14 days. Clear errors on tier 3 or tier 4 ratings are corrected at once, and the rating is unpublished while the rest is checked.",
          "Visibility: a correction that changes a rating is noted on the band page for 12 months and entered in the transparency log.",
          "Source corrections: if a cited source publishes a correction or retraction, the claim is reviewed again whether or not anyone disputed it.",
          "No retaliation, no fees. Disputes are never published, and the identity of the person disputing is confidential.",
        ],
      },
    ],
  },
  {
    id: "process",
    heading: "Dispute process and deadlines",
    blocks: [
      {
        kind: "table",
        caption: "Steps of a dispute",
        head: ["Step", "Deadline", "What happens"],
        rows: [
          [
            "Acknowledgement",
            "3 days",
            "You receive what happens next, if you gave a contact address. The reference is shown when you submit.",
          ],
          [
            "Triage",
            "3 days",
            "The dispute is sorted: wrong band, wrong content, outdated, privacy request or legal notice. Abusive and duplicate submissions are closed.",
          ],
          [
            "Interim measure",
            "At triage",
            "For tier 3 and tier 4: if the dispute raises a plausible, specific error, the page shows that the rating is under review. If it shows a clear error, the rating is unpublished at once.",
          ],
          [
            "Decision",
            "14 days from submission",
            "Taken by a reviewer who did not publish the original rating, where a second reviewer exists.",
          ],
          [
            "Extension",
            "Once, 14 more days",
            "Only with a reason sent to you, for example for sources in other languages or while waiting for a source's own correction.",
          ],
          [
            "Reply",
            "With the decision",
            "The outcome and the reasons, naming the claims concerned.",
          ],
          [
            "Further review",
            "30 days after the reply",
            "One request for a second look. After that, only new evidence reopens a case.",
          ],
          [
            "Privacy requests",
            "30 days by law, 14 days as our target",
            "Handled as described in the privacy notice.",
          ],
        ],
      },
      {
        kind: "p",
        text: "You are asked which band and which claim is concerned, what is wrong, any supporting links, and optionally a contact address and your relation to the band. Proof of identity is not required to file; the reviewer weighs unverified statements accordingly.",
      },
      {
        kind: "p",
        text: "The states you may see on the status page: received, being investigated, upheld, partially upheld, not upheld, closed.",
      },
    ],
  },
];

export const takedownSections: readonly ContentSection[] = [
  {
    id: "criteria",
    heading: "When a rating is withdrawn from public view",
    blocks: [
      {
        kind: "p",
        text: "A rating is withdrawn, and the band page falls back to showing no published rating, when any of the following holds. The evidence stays stored internally.",
      },
      {
        kind: "table",
        caption: "Unpublishing criteria",
        head: ["Criterion", "Who decides", "Speed"],
        rows: [
          [
            "An error about the subject is established or strongly suspected (a namesake, a wrong merge of two bands)",
            "Any reviewer",
            "Immediately",
          ],
          [
            "The quote of a decisive claim is not on the archived page, or the archived copy fails its integrity check",
            "Automatic check and a reviewer",
            "Immediately",
          ],
          [
            "A tier 1, 3 or 4 rating is found published without a recorded review",
            "Automatic check",
            "Immediately",
          ],
          [
            "The only sources for a tier 3 or tier 4 rating are retracted, or no longer meet the independence requirement",
            "Reviewer",
            "Within 24 hours",
          ],
          [
            "A credible, specific legal notice (cease-and-desist letter, court order)",
            "Administrator, with counsel",
            "Within 24 hours, pending assessment",
          ],
          [
            "A credible threat to a person's physical security arising from the page",
            "Administrator",
            "Immediately",
          ],
          [
            "An erasure request or objection is upheld",
            "Administrator",
            "Within the statutory period",
          ],
          [
            "Suspected tampering with ratings, claims or the audit record",
            "Administrator",
            "All affected ratings, immediately",
          ],
          [
            "A systemic fault is found in a version of the rules, a model or the summary templates",
            "Administrator",
            "All tier 3 and tier 4 ratings produced by that version, until re-scored and reviewed again",
          ],
        ],
      },
    ],
  },
  {
    id: "not-grounds",
    heading: "What is not a ground by itself",
    blocks: [
      {
        kind: "p",
        text: "A bare denial, a threat without specifics, the number of complaints, or a pressure campaign do not lead to unpublishing by themselves. They are recorded, and a denial is shown on the page as a denial beside the claim it answers.",
      },
    ],
  },
  {
    id: "republishing",
    heading: "Republishing",
    blocks: [
      {
        kind: "p",
        text: "After a withdrawal under any of these criteria, a rating is published again only after a fresh review by a person, even for tiers that are normally published automatically.",
      },
    ],
  },
];

export const privacySections: readonly ContentSection[] = [
  {
    id: "controller",
    heading: "Who is responsible",
    blocks: [
      {
        kind: "p",
        text: "The controller's name and address will be stated here before the site opens to the public.",
      },
    ],
  },
  {
    id: "musicians",
    heading: "Data about musicians",
    blocks: [
      {
        kind: "p",
        text: "We process names, stage names and band memberships with their dates, and claims found in public sources that concern a band or its members: statements, lyrics, memberships of organisations, convictions reported by sources, label and festival links, denials and disavowals. Each claim is stored with its quote, its source and an archived copy of the source page.",
      },
      {
        kind: "p",
        text: "The purpose is to inform the public about documented extremist ties in a music scene. The legal basis is being settled with counsel and will be stated here.",
      },
      {
        kind: "p",
        text: "We do not store birth dates, addresses, photos, family relations or employment outside music, and there are no pages about individual people. People are named only inside word-for-word quotes and where a source attributes a statement to them.",
      },
      {
        kind: "p",
        text: "The same passages and the reviewer's decisions about them are used to train the models that extract evidence. That happens on our own machine; nothing is sent to an outside service.",
      },
    ],
  },
  {
    id: "visitors",
    heading: "Visitors",
    blocks: [
      {
        kind: "ul",
        items: [
          "No cookies, no analytics, no accounts, no content from third parties.",
          "Server logs do not contain IP addresses and are kept for 14 days.",
          "When you request an analysis, a hash of your network address with a salt that changes daily is stored for 30 days to limit repeated requests. The salt is discarded each day, so the hash cannot be traced back after that.",
          "The spam-protection check on the forms runs in your browser and sets nothing on your device.",
        ],
      },
    ],
  },
  {
    id: "forms",
    heading: "Disputes and tips",
    blocks: [
      {
        kind: "ul",
        items: [
          "Dispute contact address: stored encrypted, used only to answer the dispute, deleted 90 days after the dispute is closed.",
          "Dispute text: kept for 24 months, then anonymised. Disputes are never published.",
          "Tips: read by staff only, never published, deleted 12 months after triage. No identity is collected with a tip.",
        ],
      },
    ],
  },
  {
    id: "retention",
    heading: "How long data is kept",
    blocks: [
      {
        kind: "ul",
        items: [
          "Published claims, ratings and cited archived pages: while the rating is published, and afterwards as long as needed to defend a legal claim.",
          "Rejected claims: 24 months, then the quote text is deleted.",
          "Archived pages that are not cited: at most 24 months.",
          "Backups: at most 6 months. Erased data is not restored into the live system.",
        ],
      },
    ],
  },
  {
    id: "recipients",
    heading: "Who receives data",
    blocks: [
      {
        kind: "p",
        text: "Nobody by default. Encrypted backups may be held by a backup provider. No data is passed to model, analytics or advertising providers.",
      },
    ],
  },
  {
    id: "rights",
    heading: "Your rights",
    blocks: [
      {
        kind: "p",
        text: "If data about you is processed here, you can ask for access, rectification, erasure or restriction, and you can object. Use the dispute form and say that it is a privacy request, or write to the contact address. We answer within one month; our own target is 14 days. While a request is assessed, the affected claims can be hidden from the public page.",
      },
      {
        kind: "p",
        text: "We ask only for as much proof of identity as is needed to avoid acting on a request made by someone else; a message from an official band channel is preferred. You also have the right to complain to a data-protection authority.",
      },
    ],
  },
];

export const crawlerSections: readonly ContentSection[] = [
  {
    id: "what",
    heading: "What the crawler does",
    blocks: [
      {
        kind: "p",
        text: "If this address appeared in your server logs: our crawler fetches public pages about metal bands, labels and festivals so that quotations on this site can be checked against their source. It identifies itself honestly in its User-Agent.",
      },
      {
        kind: "ul",
        items: [
          "It obeys robots.txt and cannot be configured to ignore it.",
          "It fetches slowly: for sites without an API, about one request every 5 to 10 seconds, and it backs off at once when a site answers with errors.",
          "It uses conditional requests and caches, so unchanged pages are not downloaded again.",
          "It keeps an archived copy of each page it cites. The public sees only short cited excerpts, never the full copy.",
        ],
      },
    ],
  },
  {
    id: "stop",
    heading: "How to make it stop",
    blocks: [
      {
        kind: "p",
        text: "Disallow it in your robots.txt, or write to the contact address. A request to stop crawling a site is honoured by switching that site off in the crawler.",
      },
    ],
  },
];
