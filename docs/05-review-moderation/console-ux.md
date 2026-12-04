# Console UX

The admin console is the second entry point of the `web/` project (`admin.html`), served only on the admin hostname. Desktop-first (minimum width 1280 px), keyboard-driven, English only.

## Screen inventory

| # | Screen | Route | Main content | Key actions |
|---|---|---|---|---|
| 1 | Dashboard | `/` | Review progress (reviewed / total per tier), queue counts and oldest item, overdue disputes, dead jobs, analysis backlog and current GPU mode (`inference` / `teacher` / `training`), last backup, the **review load** panel and, when triggered, the G-16 revisit banner (below) | Jump to queue |
| 2 | Assessment queue | `/queue` | Table ordered by review priority; filters by tier, dispute, awaiting second approval | Open, lock |
| 3 | **Review workspace** | `/review/{entity_id}` | See layout below | Claim decisions, override, approve, withdraw |
| 4 | Entity | `/entities/{id}` | Identity, aliases, external IDs, edges, assessment history with the **tier history** timeline (each change labelled by `change_cause`, as on the public page), merge history | Edit disambiguation, hide, re-analyse, undo merge |
| 5 | Merge queue | `/merges` | Pair list | Open pair |
| 6 | Merge compare | `/merges/{id}` | Two entities side by side: names, country, years, members, labels, releases, external IDs, feature scores, shared and conflicting facts highlighted | Merge (pick survivor), distinct, defer |
| 7 | Disputes | `/disputes`, `/disputes/{id}` | List by SLA; detail with the disputed assessment and claims, timeline of actions since opening | Transition, reveal contact, link actions |
| 8 | Tips | `/tips` | List with URL, domain reputation, suggested entity | Accept, discard, bulk discard |
| 9 | Document viewer | `/documents/{id}` | Tabs: extracted text, rendered snapshot, raw source, metadata and versions | Add manual claim, verify hash |
| 10 | Lexicon | `/lexicon` | Terms by language and category, pending proposals, unpublished changes | Add, edit, activate, publish version |
| 11 | Source domains | `/sources` | Domains with reputation, weight, independence group, document and claim counts, dispute hits | Edit, disable, re-score affected |
| 12 | Staff | `/staff` | Users, roles, last login | Add, change role, deactivate |
| 13 | Audit | `/audit` | Filterable log, chain status | Verify recent, export |
| 14 | Jobs | `/jobs` | Read-only view of queue depth and dead jobs | Link to runbook (retry is CLI-only in v1) |
| 15 | **Results map** | `/results` | Diagram of every scored result, reviewed and unreviewed (G-14). Default landing page in review-after mode | Filter, open in review workspace, next unreviewed, mark reviewed |
| 16 | **Spot checks** | `/spot-checks` | This week's sampled items (R-15), one card each with the question and the evidence needed to answer it | One-click answer, open band |
| 17 | **Model updates** | `/models`, `/models/{version}` | Candidate models waiting for approval (R-16): metric diff and the bands whose tier would change; history of promotions, rejections and rollbacks per stage | Approve, reject (admin) |

## Review workspace layout

```mermaid
flowchart LR
  subgraph left["Left column 38%"]
    h["Header: band, disambiguation block,<br/>proposed tier, published tier, confidence"]
    r["Rule trace: which rules fired, with inputs"]
    tl["Evidence timeline: claims by effective year,<br/>trajectory, dormancy, members departed"]
    c["Claims grouped by type<br/>each: quote, translation, source, weight,<br/>effective date, S5 verdict + verify_scores, review status"]
    a["Associations: neighbours, edge kinds, their tiers"]
    s["Draft summary with citation markers"]
  end
  subgraph right["Right column 62%"]
    t["Tabs: Extracted text | Rendered snapshot | Raw | Source info"]
    v["Viewer with the selected claim's quote highlighted"]
  end
  subgraph bar["Action bar (sticky)"]
    b["Approve claim · Reject claim · Override · Approve and publish · Withdraw"]
  end
  c -->|"select claim"| v
```

Behaviour:

- Selecting a claim loads its chunk in the right column, scrolled to the quote. The highlight comes from the server-cut `segments` (see [admin-api.md](admin-api.md)); the client does no byte-offset arithmetic, which avoids UTF-8 versus UTF-16 errors on Cyrillic, Greek and other multi-byte text.
- The **extracted text** tab is the default and is the authoritative view: the quote was matched against this text. The **rendered snapshot** tab is for context (layout, images, whether the text is a comment, a caption or article body). In that tab the quote is located by a text search inside the frame's document on a best-effort basis; when it is not found the tab says so and the reviewer falls back to the text tab.
- The disambiguation block (country, years, members, label, external IDs) is pinned at the top of the left column for every claim decision. Wrong-entity evidence is the main error the reviewer is there to catch.
- Each claim shows the source's reputation tier, weight and independence group, and whether another approved claim already comes from the same group ("counts once").
- Translation (S6, opus-mt) is labelled "machine translation" and shown under the original, never instead of it. A **Translation wrong** toggle (key `t`) hides it from the public page and records an S6 label.
- The approve and reject actions open a small inline type/polarity selector, pre-set to the model's values; changing it records the correction with the decision (S3 label). Approving with a changed type is a reclassification.
- Each model claim shows its S5 **`verify_scores`**: the templated hypothesis that was tested ("A member of {band} belongs or belonged to …") and the entailment / neutral / contradiction probabilities as a small bar, plus the S4 subject probabilities. There is no free-text model rationale any more (G-15). Each claim also shows its `model_versions` on hover, so the owner can tell whether a claim came from the current models.
- Each claim shows its **effective date** and which kind it is ("in 2009" from the text, "reported in 2015" from publication, "found 2027" from first fetch).
- The **evidence timeline** (from `rule_trace.temporal`) plots supporting and refuting claims by year, marks the latest support, and shows the `trajectory` label. When `dormant = true` the header shows "Dormant ties: latest evidence {year}" and, if set, "implicated members departed". This is information only: there is no button that lowers the tier for dormancy (OD-10). The owner uses claim rejection with reason `stale` or an override with a reason ([queues-and-workflows.md](queues-and-workflows.md#dormant-ties-and-trajectory)).
- The draft summary is read-only. It is rebuilt from templates by 04 when the cited claim set or the temporal block changes; citation markers are links that select the claim.
- A small footer line reminds the owner that decisions here are also training and evaluation labels (R-14), and the reject reason menu says which codes do not count as a model error (`source_unreliable`, `duplicate`, `stale`, `other`).
- **Approve and publish** is disabled with a reason shown when: decisive claims are pending, a re-score is pending, the item is stale, the user gave the first T4 approval, or step-up is required.
- **Override** opens a dialog: target tier, reason (counter shows the 20-character minimum), and a preview of the public wording for that tier.
- **Withdraw / unpublish** asks for a reason and shows what the public page will display afterwards.

Keyboard (results map): `n` next unreviewed, `o` open in review workspace, `f` focus filters.

Keyboard (workspace): `j`/`k` next/previous claim, `a` approve, `r` reject (opens reason menu), `c` correct type/polarity, `t` translation wrong, `1`–`4` switch tabs, `g q` queue, `?` help. No single-key shortcut for publish or override.

## Results map (screen 15)

The place where the owner reviews the automatic first pass (G-14, `review.mode = "after"`). It shows **all** current results at once, so the owner can see the shape of the whole run, spot clusters that look wrong, and work through them in any order. It is available in `before` mode too, as an overview.

### Layout

```mermaid
flowchart TB
  subgraph top["Summary strip"]
    k["Per tier: count · reviewed / total · progress bar<br/>T0 · T2 · T1 · T3 · T4"]
  end
  subgraph main["Main diagram"]
    direction LR
    y["One horizontal lane per tier<br/>T4 · T3 · T1 · T2 · T0<br/>(T1 is its own lane, not between T0 and T2)"]
    x["x axis: confidence 0 → 1<br/>one dot per entity"]
    y --- x
  end
  subgraph side["Side panel (selected dot)"]
    d["Band, disambiguation, tier, confidence, p,<br/>fired rules, review reasons, decisive quotes (first 3)"]
    act["Open in review workspace · Mark reviewed · Next unreviewed"]
  end
  subgraph filt["Filters"]
    f["Tier · reviewed / unreviewed · review reason ·<br/>kind · country · ruleset / scorer / model version ·<br/>trajectory · changed since last visit ·<br/>change cause (incl. method_change) · association from unreviewed"]
  end
  top --> main
  filt --> main
  main -->|"click dot"| side
  act -->|"open"| ws["Review workspace (screen 3)"]
```

### Encoding

| Channel | Meaning |
|---|---|
| Lane (y) | Effective tier. Lanes are ordered by seriousness, T4 on top, and T1 is drawn as a separate lane because it is not "between" other tiers (`taxonomy::severity()`) |
| Position (x) | Confidence (0–1). The low / medium / high bands (< 0.40, < 0.70, ≥ 0.70) are shaded behind the dots. Within a lane dots are jittered vertically so they do not overlap |
| Fill | Filled = reviewed, hollow = unreviewed. Never colour alone: the hollow/filled shape carries the state (WCAG note below) |
| Outline | Has review reasons other than `tier_requires_review` (the ones that would have blocked publishing in `before` mode): heavier outline and a small marker. These are where an automatic result most likely went wrong |
| Diamond instead of circle | Tier comes from an override |
| Dashed outline | Association includes a contribution `from_unreviewed` |
| Small clock marker | `trajectory = dormant` (review reason `dormant_ties`); a crossed clock for `contradicted_disavowal`. Information only; the dot stays in its tier lane |

Above about 5,000 dots in a lane the lane switches to a density strip (counts per 0.05 confidence bin) and dots appear when the owner zooms in or filters. Most of the corpus is T0, so the T0 lane starts collapsed to its density strip.

### Review order

**Next unreviewed** walks unreviewed results in this order: T4, then T3, then T1, then T2 by association from an unreviewed neighbour, then everything else; within each, results with blocking-type review reasons first, then lowest confidence first (the least sure automatic calls), then `search_demand`. The order is the assessment queue's `review_priority` (queues-and-workflows.md) with the tier and reason terms first, so the queue and the map agree.

### Data

`GET /admin/api/v1/results?fields=map` returns one compact row per entity with a current published or in-review assessment: `entity_id`, name, kind, effective tier, confidence, `p`, reviewed flag, override flag, `review_reasons`, `from_unreviewed`, `trajectory`, `last_change_cause`, `assessment_id`, `scored_at`. About 40 bytes per row compressed; the side panel fetches detail on selection. Rendered as SVG with canvas fallback for the density strips. Filters are kept in the URL so a view can be bookmarked.

**Mark reviewed** is allowed from the side panel only when the result has no review reasons beyond `tier_requires_review` and no pending decisive claims; otherwise the button says why and offers the review workspace. It needs a confirmation for T3/T4.

## Spot checks (screen 16)

One card per item, about 20 a week (R-15). Each card shows only what the question needs: for a band, the disambiguation block, tier, decisive or top claims and the coverage line; for a teacher-vs-student item, the quote in context, the target card and the two labels side by side (which is which is hidden until answered, so the owner does not lean towards either). Keys `1`–`3` answer, `j`/`k` move between cards (leaving one unanswered is fine), `o` opens the band in the review workspace. A header line says "Optional. N of M answered". Unanswered cards expire 14 days after they were issued.

## Model updates (screen 17)

Lists candidates that the promotion gate could not auto-promote (07): stage, versions, gate mode, number of tier changes, age. The detail page shows the metric diff (P1–P6) as a table with the active value, the candidate value and the gate threshold, and the list of bands whose tier would change, T1/T3/T4 changes first, each opening the band's review workspace in a read-only "what if" view of the dry-run result. Provisional metrics carry the label "provisional". **Approve** and **Reject** are one click each (reject asks for a note) and need step-up re-authentication, like a T4 approval. The page also lists past promotions and rollbacks per stage.

## Review load panel and revisit banner

On the dashboard, per week for the last 12 weeks (`GET /admin/api/v1/review-load`):

| Measure | Source |
|---|---|
| Clicks | count of `review_action` rows by the owner |
| Minutes reviewing | sum of gaps between consecutive `review_action` rows of one session that are ≤ 5 minutes (an estimate from the server; the console sends no activity tracking) |
| Spot checks answered / offered | `spot_check` |
| Backlog | unreviewed T3/T4 + pending spot checks + pending model approvals, and the age of the oldest item |

**Revisit banner (G-16).** When the backlog is over 200 items, or its oldest item is over 30 days old, at two consecutive weekly checks, the dashboard and the results map show a banner: "Review load is above the agreed limit for two weeks. Options: fewer spot checks, auto-approve promotions that change ≤ N tiers, a narrower backfill, or a second reviewer." The banner links to the settings and stays until the owner dismisses it for the week (audited) or the backlog falls below both limits. The system changes nothing by itself; the owner decides.

## Rendering archived HTML safely

Snapshots are hostile input: arbitrary third-party HTML, possibly crafted to attack the reviewer. Defence in depth:

| Layer | Measure |
|---|---|
| Server sanitisation | `GET /documents/{id}/snapshot/rendered` decompresses the snapshot and passes it through an allow-list sanitiser (`ammonia`): scripts, event handlers, `iframe`, `object`, `embed`, `form`, `meta refresh`, `link`, `base` removed; `style` attributes and `<style>` kept after stripping `url(...)` and `@import`; all `src`, `srcset`, `href` to remote resources rewritten (images to a placeholder box with the original URL as text, links to inert `data-href`) |
| Response headers | `Content-Security-Policy: sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src 'none'; form-action 'none'; base-uri 'none'`, `X-Content-Type-Options: nosniff`, `Cross-Origin-Resource-Policy: same-origin`, `Referrer-Policy: no-referrer`, `Cache-Control: no-store` |
| Frame | `<iframe sandbox="" referrerpolicy="no-referrer" loading="lazy">` with an empty `sandbox` attribute: no scripts, no same-origin, no forms, no navigation, no popups. The frame's content has an opaque origin and cannot read the console's cookies or DOM |
| No remote loads | Nothing in the frame can fetch from the network: CSP `default-src 'none'` plus rewritten URLs. This also stops the original site from learning that a reviewer opened the page |
| Size limits | Rendered view refuses bodies over 5 MB after decompression and offers the text tab |
| Non-HTML | PDFs and other types are never rendered inline; text tab and raw download only |
| Raw view | Served as `text/plain` with `Content-Disposition: attachment` |

Images are not loaded, by design. Imagery evidence (`claim_type = imagery`) in v1 is always based on text describing imagery; reviewers who need to see an image open the original URL in a separate, deliberate step (the link is shown as text, not as an anchor).

Because the sandbox blocks scripts inside the frame, the in-frame quote search runs in the server: the endpoint accepts `?highlight=<claim_id>` and wraps the first text match in a `<mark>` before sanitising output. *Unverified*: match rate on real pages; measured in Phase 5.

## Console CSP

```
default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:;
connect-src 'self'; frame-src 'self'; frame-ancestors 'none'; base-uri 'none';
form-action 'self'; object-src 'none'
```

## Lexicon screen

- Columns: term, language, category, weight, ambiguous flag, active, hits in the corpus (count of chunks, from `lexicon_hits` recomputation), notes, last editor.
- Reviewers propose; admins activate. Changes accumulate as a draft set; **Publish version** bumps `lexicon_version` once and triggers the automaton rebuild and the affected re-retrieval, so ten edits do not cause ten rebuilds.
- Before publishing, a dry run shows for each new or changed term the number of chunks it matches and ten sample contexts, so an over-broad term ("88", "pagan") is seen before it floods retrieval.
- Terms flagged `ambiguous` show the rule that applies to them (never sufficient alone; see `../04-analysis-engine/retrieval.md`).

## Source domains screen

- Columns: domain, reputation tier, weight, independence group, enabled, documents, claims (approved / rejected), disputes that cited the domain, circuit-breaker state.
- Editing weight or group shows "N entities would be re-scored, M of them published" before saving. Saving does not re-score by itself; the admin starts it explicitly.
- A high rejection rate (≥ 30% of claims from a domain rejected, minimum 10 decisions) is flagged for a reputation review.

## Accessibility and safety of the reviewer

- WCAG 2.2 AA for the console: focus order, visible focus, contrast, no colour-only status.
- Content warnings are not applied (reviewers expect the material), but slurs and symbols are never rendered larger than body text, and the rendered-snapshot tab is opt-in per session.
