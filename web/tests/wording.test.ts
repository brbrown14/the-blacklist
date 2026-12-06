import { describe, expect, it } from "vitest";

import { en } from "@/shared/i18n/en";
import * as content from "@/shared/i18n/content/en";
import { formatPartialDate, formatTimestampDate, partialDateTimeAttr } from "@/shared/lib/dates";
import { ROBOTS_INDEX, ROBOTS_NOINDEX_FOLLOW, applyHead, robotsFor } from "@/shared/lib/seo";
import { fillTemplate } from "@/shared/lib/template";
import type { ContentSection } from "@/shared/ui/Content";
import {
  associationSentence,
  changeCauseLabel,
  coverageNoteFull,
  coverageNoteShort,
  dormancyNote,
  effectiveDateText,
  sameNameWarning,
  wording,
} from "@/shared/wording";

import { requiredElements } from "../src/public/features/band/RatingPanel";

describe("templates and dates", () => {
  it("fills placeholders and leaves unknown ones visible", () => {
    expect(fillTemplate("in {date}", { date: "2009" })).toBe("in 2009");
    expect(fillTemplate("{a} {b}", { a: 1 })).toBe("1 {b}");
  });

  it("never shows a date more precisely than its precision", () => {
    expect(formatPartialDate("2004-01-01", "year")).toBe("2004");
    expect(formatPartialDate("2015-06-01", "month")).toBe("June 2015");
    expect(formatPartialDate("2015-06-09", "day")).toBe("9 June 2015");
    expect(formatPartialDate("2015-06-09", "unknown")).toBeNull();
    expect(formatPartialDate(null, "year")).toBeNull();
    expect(partialDateTimeAttr("2015-06-09", "month")).toBe("2015-06");
    expect(formatTimestampDate("2027-03-02T10:15:00Z")).toBe("2 March 2027");
  });

  it("words a date by its kind", () => {
    expect(effectiveDateText("event", "2009")).toBe("in 2009");
    expect(effectiveDateText("published", "2015")).toBe("reported in 2015");
    expect(effectiveDateText("first_seen", "2027")).toBe("found 2027");
    expect(effectiveDateText("other", "2027")).toBe("2027");
  });
});

describe("contract sentences", () => {
  it("fills the coverage notes completely", () => {
    const values = {
      documentsTotal: "14",
      sourcesChecked: "Wikipedia and news articles",
      analysedAt: "28 February 2027",
      sourcesNotChecked: "X or Instagram",
    };
    expect(coverageNoteFull(values)).not.toMatch(/[{}]/);
    expect(coverageNoteFull(values)).toContain("We checked 14 documents");
    expect(coverageNoteShort(values)).not.toMatch(/[{}]/);
  });

  it("words dormancy without saying the band changed", () => {
    const plain = dormancyNote(2011, false);
    const departed = dormancyNote(2011, true);
    expect(plain).toBe(
      "The most recent evidence dates from 2011. This does not change the rating.",
    );
    expect(departed).toContain(wording.fixed.dormancy_departed.trim());
    for (const pattern of wording.forbidden_dormancy.patterns) {
      expect(departed.toLowerCase()).not.toContain(pattern);
    }
  });

  it("labels history causes and same-name warnings from the contract", () => {
    expect(changeCauseLabel("method_change")).toBe(wording.change_causes.method_change);
    expect(changeCauseLabel("nonsense")).toBeNull();
    expect(changeCauseLabel(null)).toBeNull();
    expect(sameNameWarning(2, "Polish black metal")).toBe(
      "2 other bands share this name. This page is about: Polish black metal.",
    );
  });

  it("builds association sentences only when every value is present", () => {
    expect(
      associationSentence("released_on", {
        release: "Album",
        year: 2001,
        label: "Example Records",
        tierLabel: "Explicit",
      }),
    ).toBe("Released Album (2001) on Example Records, which is rated Explicit.");
    expect(associationSentence("released_on", { label: "Example Records" })).toBeNull();
    expect(associationSentence("unknown_kind", { band: "X" })).toBeNull();
  });
});

describe("required elements per tier", () => {
  it("follows the table in pages.md", () => {
    expect(requiredElements(4, true, {})).toEqual({
      reviewedMark: true,
      automatedNotice: false,
      associationDisclaimer: false,
      fullCoverageNote: false,
    });
    expect(requiredElements(2, false, {})).toMatchObject({
      reviewedMark: false,
      automatedNotice: true,
      associationDisclaimer: true,
    });
    expect(requiredElements(3, true, { label_affiliation: 2 }).associationDisclaimer).toBe(true);
    expect(requiredElements(3, true, { conviction: 1 }).associationDisclaimer).toBe(false);
    expect(requiredElements(0, true, {})).toEqual({
      reviewedMark: false,
      automatedNotice: true,
      associationDisclaimer: false,
      fullCoverageNote: true,
    });
  });
});

describe("indexing policy", () => {
  it("indexes only reviewed, undisputed ratings of tier 1 to 4", () => {
    const base = { state: "published" as const, underDispute: false };
    expect(robotsFor({ ...base, tier: 4, reviewed: true })).toBe(ROBOTS_INDEX);
    expect(robotsFor({ ...base, tier: 2, reviewed: true })).toBe(ROBOTS_INDEX);
    expect(robotsFor({ ...base, tier: 2, reviewed: false })).toBe(ROBOTS_NOINDEX_FOLLOW);
    expect(robotsFor({ ...base, tier: 0, reviewed: true })).toBe(ROBOTS_NOINDEX_FOLLOW);
    expect(robotsFor({ ...base, tier: 3, reviewed: true, underDispute: true })).toBe(
      ROBOTS_NOINDEX_FOLLOW,
    );
    expect(robotsFor({ state: "pending", tier: null, reviewed: false, underDispute: false })).toBe(
      ROBOTS_NOINDEX_FOLLOW,
    );
    expect(robotsFor({ state: "none", tier: null, reviewed: false, underDispute: false })).toBe(
      ROBOTS_NOINDEX_FOLLOW,
    );
  });

  it("writes head tags, replacing earlier ones", () => {
    const head = {
      title: "A | Site",
      description: "d1",
      robots: ROBOTS_INDEX,
      canonicalPath: "/a",
    } as const;
    applyHead(document, head, "https://example.test");
    applyHead(
      document,
      { ...head, title: "B | Site", canonicalPath: null },
      "https://example.test",
    );
    expect(document.title).toBe("B | Site");
    expect(document.head.querySelectorAll('meta[name="robots"]')).toHaveLength(1);
    expect(document.head.querySelector('link[rel="canonical"]')).toBeNull();
  });
});

describe("static copy follows the wording contract", () => {
  const strings: string[] = [...Object.values(en)];
  for (const sections of Object.values(content) as (readonly ContentSection[])[]) {
    for (const section of sections) {
      strings.push(section.heading);
      for (const block of section.blocks) {
        if (block.kind === "p" || block.kind === "note") strings.push(block.text);
        else if (block.kind === "table")
          strings.push(block.caption, ...block.head, ...block.rows.flat());
        else strings.push(...block.items);
      }
    }
  }

  it("contains none of the phrases forbidden for all tiers", () => {
    for (const pattern of wording.forbidden_all.patterns) {
      const escaped = pattern.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      const regex = new RegExp(`\\b${escaped}\\b`, "i");
      const offenders = strings.filter((text) => regex.test(text));
      expect(offenders, `forbidden phrase "${pattern}"`).toEqual([]);
    }
  });
});
