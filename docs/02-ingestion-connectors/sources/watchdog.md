# Antifascist and watchdog research (curated, manual-assisted)

Researched profiles, lists of bands and labels, monitoring reports and hate-symbol references published by civil-society organisations, research collectives and specialist journalists. The source plan rates this the highest-value source. It is also the one where source quality varies most (risk R-12), so nothing enters without a person deciding the site belongs on the list.

## How a site gets on the list

```mermaid
flowchart LR
  a["Reviewer proposes a site"] --> b["Admin reviews:<br/>who publishes it, how it sources claims,<br/>corrections record, robots.txt"]
  b -->|accepted| c["Row in deploy/seed/watchdog.toml<br/>+ source_domain row"]
  b -->|rejected| x["Not crawled.<br/>Single URLs still possible as tips (reputation unknown)"]
  c --> d["crawl_feed rows for its list/index pages"]
```

`watchdog.toml` entry:

| Field | Meaning |
|---|---|
| `domain` | Registrable domain |
| `publisher` | Who is behind it |
| `reputation` | `research` (or `journalism` for a news outlet's dedicated desk) |
| `weight` | 0–1, starting at 0.7; lowered on upheld disputes that trace to the site |
| `independence_group` | Shared by sites that republish each other's research |
| `languages` | |
| `entry_points` | Index, tag or list pages to poll, each with a link selector and optional pagination rule |
| `profile_pattern` | URL pattern of the pages that hold the actual research |
| `min_delay_ms` | Default 10,000 |
| `mode` | `crawl`, `feed`, or `manual_only` |
| `review_note`, `added_by`, `added_at` | Why it was accepted |

The list is data, reviewed in pull requests, and never grows automatically. The hate-symbol databases named in the source plan (ADL, Hope not Hate) are on it as references for the **lexicon** (maintained in `04`/`05`), in `manual_only` mode unless their robots.txt and terms allow crawling (*unverified*).

## Access

| Mode | Basis | What happens |
|---|---|---|
| `crawl` | `robots` | `crawl_feed` polls each entry point weekly; links matching `profile_pattern` become `crawl.fetch` jobs at priority 50; pages are re-crawled every 90 days (30 if they mention an entity with tier ≥ 3) |
| `feed` | `robots` | RSS/Atom polled every 12 h; items fetched |
| `manual_only` | `manual_upload` | No requests. A reviewer saves the page or PDF themselves and uploads it in the admin console |

Limits: 1 request per 10 s per domain, 1 concurrent, 500 requests/day per domain. Many of these sites are small and volunteer-run; the low rate is deliberate.

### Manual-assisted ingest

For PDFs, reports behind a form, pages that robots.txt disallows for crawlers but that a person may read, and print publications:

1. Reviewer uploads the file (HTML, PDF or plain text; ≤ 25 MiB) with the original URL or bibliographic reference, publication date, and the site it belongs to.
2. The fetch layer records it as a `source_doc` with access basis `manual_upload` and the uploader's ID in the sidecar; it is hashed, compressed and stored exactly like a fetched body. No request is made to the site.
3. `doc.parse` runs as usual. PDF text extraction is `03`'s job.
4. The upload is written to the audit log.

A manual upload is a person exercising ordinary reading access and keeping a private research copy. It is not a way round robots.txt for the crawler: the crawler still never requests a disallowed path. Whether the copy may be kept and quoted is a copyright question covered in `../../08-ops-legal-trust/legal-and-privacy.md`.

## Parsing

| Page type | Output |
|---|---|
| Profile or article | `TextOutput::MainContent`, or site-specific `Blocks` where a selector set is defined in `watchdog.toml` (`content_selector`, `drop_selectors`) |
| List page ("bands that played festival X", "label Y roster") | `Blocks` per list item, `kind = Field`, so each line is individually quotable; no edges are created from prose lists |
| PDF | Passed through as `MainContent` with `content_type = application/pdf` |
| Publication date | Required. From the page, else from the reviewer at upload. A document with no date gets precision `unknown` and a lower retrieval score in `04`. |

No entities or edges are created from watchdog pages. What they assert becomes **claims** in `04`, typically `accusation_only`, `member_org_membership`, `festival`, `label_affiliation`, each needing its quote verified, and for T4 a second independent source.

**Weak signal (G-16).** Separately from claims, an entity that appears on a curated watchdog list gets a low-trust row in `weak_label` (`source = watchdog`, a band-level positive prior). It is used only to sample chunks for the offline teacher, to find likely misses ("on a watchdog list but T0") and for provisional metrics while few review clicks exist (`../../07-evaluation-gold-set/continuous-learning.md`). It never sets a tier and is never the only training label for an extraction or verification example.

## Why claims from here are still checked

A watchdog page saying "band X is a Nazi band" is an accusation by a third party, not an admission. The claim type records that. The reviewer sees the page, and where the page itself cites a primary source (an interview, a court record, a release), that reference is followed like a Wikipedia reference and becomes its own document. The system's value is in walking from the secondary research to the primary evidence.

## Failure modes

| Failure | Handling |
|---|---|
| Site goes offline (common: these sites are attacked and sued) | Snapshots are the record; cited ones are pinned; entry points retire after three failures and an admin is notified |
| Site redesign | Selector drift → falls back to `MainContent` extraction and raises a notice to update `watchdog.toml` |
| A site turns out to be unreliable | Lower its `weight` (re-score is CPU-only) or disable it; existing claims stay but lose weight |
| Mirror sites republishing the same list | Shared `independence_group` |

## Fixtures

Four pages from two fictional watchdog layouts written for the test suite (a profile, a list page, an article with outbound references, a page with no date), plus one small PDF. Real pages are not committed as fixtures: they contain allegations about named people.

## Verify before enabling

- [ ] The initial list (5–15 sites), each with a recorded review note.
- [ ] robots.txt and terms of each site in `crawl` or `feed` mode.
- [ ] Legal view on keeping private copies of manually uploaded documents (`08`).
