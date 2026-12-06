import { describe, expect, it } from "vitest";

import type { Claim, ResultRow, Tier } from "../api/types";
import {
  activeFilterCount,
  applyClientFilters,
  clamp01,
  compareReviewOrder,
  densityBins,
  describeDot,
  DENSITY_THRESHOLD,
  dotGlyph,
  groupByTier,
  jitter,
  LANE_ORDER,
  laneMode,
  markReviewedBlocker,
  nextUnreviewed,
  parseTier,
  reviewRank,
  SUMMARY_ORDER,
} from "./resultsMap";
import {
  blockingReasons,
  countsOnce,
  flattenClaims,
  moveSelection,
  pendingDecisive,
  reconcileSelection,
  selectionToByteOffsets,
  utf8Length,
} from "./reviewState";
import {
  createShortcutMatcher,
  RESULTS_SHORTCUTS,
  SEQUENCE_TIMEOUT_MS,
  SPOT_CHECK_SHORTCUTS,
  WORKSPACE_SHORTCUTS,
  type KeyInput,
} from "./shortcuts";

function key(k: string, extra: Partial<KeyInput> = {}): KeyInput {
  return {
    key: k,
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    inEditable: false,
    time: 0,
    ...extra,
  };
}

function row(id: string, tier: Tier, extra: Partial<ResultRow> = {}): ResultRow {
  return {
    entity_id: id,
    name: id,
    kind: "band",
    country: null,
    tier,
    confidence: 0.5,
    p: null,
    reviewed: false,
    overridden: false,
    review_reasons: [],
    blocking: false,
    from_unreviewed: false,
    trajectory: "none",
    last_change_cause: null,
    assessment_id: `a-${id}`,
    scored_at: "2026-01-01T00:00:00Z",
    status: "published",
    ...extra,
  };
}

function claim(id: string, extra: Record<string, unknown> = {}): Claim {
  return {
    id,
    role: "supporting",
    review_status: "pending",
    source: { independence_group: "g1" },
    ...extra,
  } as unknown as Claim;
}

describe("shortcuts", () => {
  it("lists exactly the documented keys", () => {
    expect(WORKSPACE_SHORTCUTS.map((b) => b.keys.join(" "))).toEqual([
      "j",
      "k",
      "a",
      "r",
      "c",
      "t",
      "1",
      "2",
      "3",
      "4",
      "g q",
      "?",
    ]);
    expect(RESULTS_SHORTCUTS.map((b) => b.keys.join(" "))).toEqual(["n", "o", "f"]);
    expect(SPOT_CHECK_SHORTCUTS.map((b) => b.keys.join(" "))).toEqual([
      "1",
      "2",
      "3",
      "j",
      "k",
      "o",
    ]);
  });

  it("has no single-key shortcut for publish or override", () => {
    const actions = WORKSPACE_SHORTCUTS.map((b) => b.action as string);
    expect(actions.some((a) => /publish|override|withdraw|assessment/.test(a))).toBe(false);
  });

  it("matches single keys and the g q sequence", () => {
    const matcher = createShortcutMatcher(WORKSPACE_SHORTCUTS);
    expect(matcher.feed(key("j"))).toBe("claim.next");
    expect(matcher.feed(key("g", { time: 10 }))).toBeNull();
    expect(matcher.feed(key("q", { time: 20 }))).toBe("go.queue");
    expect(matcher.feed(key("q", { time: 30 }))).toBeNull();
    expect(matcher.feed(key("?"))).toBe("help");
  });

  it("drops a sequence after the timeout or when another key breaks it", () => {
    const matcher = createShortcutMatcher(WORKSPACE_SHORTCUTS);
    matcher.feed(key("g", { time: 0 }));
    expect(matcher.feed(key("q", { time: SEQUENCE_TIMEOUT_MS + 1 }))).toBeNull();
    matcher.feed(key("g", { time: 5000 }));
    expect(matcher.feed(key("a", { time: 5010 }))).toBe("claim.approve");
    matcher.feed(key("g", { time: 6000 }));
    matcher.reset();
    expect(matcher.feed(key("q", { time: 6010 }))).toBeNull();
  });

  it("ignores keys in text fields and with modifiers, and Shift alone keeps a sequence", () => {
    const matcher = createShortcutMatcher(WORKSPACE_SHORTCUTS);
    expect(matcher.feed(key("a", { inEditable: true }))).toBeNull();
    expect(matcher.feed(key("r", { ctrlKey: true }))).toBeNull();
    expect(matcher.feed(key("a", { metaKey: true }))).toBeNull();
    expect(matcher.feed(key("a", { altKey: true }))).toBeNull();
    matcher.feed(key("g", { time: 0 }));
    expect(matcher.feed(key("Shift", { time: 1 }))).toBeNull();
    expect(matcher.feed(key("q", { time: 2 }))).toBe("go.queue");
  });
});

describe("review state", () => {
  it("treats every reason except tier_requires_review as blocking", () => {
    expect(blockingReasons(["tier_requires_review"])).toEqual([]);
    expect(blockingReasons(["tier_requires_review", "low_confidence"])).toEqual(["low_confidence"]);
  });

  it("finds pending decisive claims across claim types", () => {
    // Keyed by claim type, as the review bundle sends them; listed in CLAIM_TYPES order.
    const all = flattenClaims({
      statement: [claim("3", { role: "decisive", review_status: "approved" })],
      lyrics: [claim("1", { role: "decisive" }), claim("2")],
    } as never);
    expect(all.map((c) => c.id)).toEqual(["1", "2", "3"]);
    expect(pendingDecisive(all).map((c) => c.id)).toEqual(["1"]);
  });

  it("notes when an approved claim from the same independence group exists", () => {
    const a = claim("a");
    const b = claim("b", { review_status: "approved" });
    const c = claim("c", { review_status: "approved", source: { independence_group: "g2" } });
    expect(countsOnce(a, [a, b, c])).toBe(true);
    expect(countsOnce(a, [a, c])).toBe(false);
    expect(countsOnce(b, [b])).toBe(false);
  });

  it("moves and reconciles the claim selection", () => {
    const ids = ["a", "b", "c"];
    expect(moveSelection(ids, null, 1)).toBe("a");
    expect(moveSelection(ids, null, -1)).toBe("c");
    expect(moveSelection(ids, "a", 1)).toBe("b");
    expect(moveSelection(ids, "c", 1)).toBe("c");
    expect(moveSelection(ids, "a", -1)).toBe("a");
    expect(moveSelection(ids, "gone", 1)).toBe("a");
    expect(moveSelection([], "a", 1)).toBeNull();
    expect(reconcileSelection(ids, "b")).toBe("b");
    expect(reconcileSelection(ids, "gone")).toBe("a");
    expect(reconcileSelection([], "b")).toBeNull();
  });

  it("converts a selection to UTF-8 byte offsets", () => {
    expect(utf8Length("é")).toBe(2);
    const text = "Über 😀 band";
    expect(selectionToByteOffsets(text, 0, 4)).toEqual({
      quote_start: 0,
      quote_end: 5,
      quote: "Über",
    });
    // A selection that splits the emoji's surrogate pair is widened to the whole character.
    expect(selectionToByteOffsets(text, 6, 7)).toEqual({
      quote_start: 6,
      quote_end: 10,
      quote: "😀",
    });
    expect(selectionToByteOffsets(text, 4, 5)).toBeNull();
    expect(selectionToByteOffsets(text, 11, 8)).toEqual({
      quote_start: 11,
      quote_end: 14,
      quote: "ban",
    });
    expect(selectionToByteOffsets(text, 3, 3)).toBeNull();
  });
});

describe("results map", () => {
  it("orders lanes T4 on top with T1 in its own lane, and the summary by seriousness", () => {
    expect(LANE_ORDER).toEqual([4, 3, 1, 2, 0]);
    expect(SUMMARY_ORDER).toEqual([0, 2, 1, 3, 4]);
  });

  it("parses a tier from the URL", () => {
    expect(parseTier("3")).toBe(3);
    expect(parseTier(4)).toBe(4);
    expect(parseTier("5")).toBeUndefined();
    expect(parseTier("")).toBeUndefined();
    expect(parseTier(undefined)).toBeUndefined();
  });

  it("encodes state in shape and fill, never colour alone", () => {
    expect(dotGlyph(row("a", 2))).toEqual({
      shape: "circle",
      filled: false,
      heavyOutline: false,
      dashed: false,
      marker: null,
    });
    const busy = row("b", 3, {
      reviewed: true,
      overridden: true,
      review_reasons: ["tier_requires_review", "dormant_ties"],
      from_unreviewed: true,
      trajectory: "contradicted_disavowal",
    });
    expect(dotGlyph(busy)).toEqual({
      shape: "diamond",
      filled: true,
      heavyOutline: true,
      dashed: true,
      marker: "crossed_clock",
    });
    expect(describeDot(busy)).toBe(
      "reviewed, override, has review reasons, association from an unreviewed result, disavowal contradicted",
    );
    expect(dotGlyph(row("c", 2, { trajectory: "dormant" })).marker).toBe("clock");
    expect(dotGlyph(row("d", 3, { review_reasons: ["tier_requires_review"] })).heavyOutline).toBe(
      false,
    );
  });

  it("keeps a dot's place and clamps confidence", () => {
    expect(jitter("abc")).toBe(jitter("abc"));
    expect(jitter("abc")).toBeGreaterThanOrEqual(0);
    expect(jitter("abc")).toBeLessThan(1);
    expect(clamp01(-1)).toBe(0);
    expect(clamp01(2)).toBe(1);
    expect(clamp01(Number.NaN)).toBe(0);
  });

  it("bins confidence in 0.05 steps", () => {
    const bins = densityBins([
      row("a", 0, { confidence: 0 }),
      row("b", 0, { confidence: 0.04 }),
      row("c", 0, { confidence: 0.5 }),
      row("d", 0, { confidence: 1 }),
    ]);
    expect(bins).toHaveLength(20);
    expect(bins[0]).toBe(2);
    expect(bins[10]).toBe(1);
    expect(bins[19]).toBe(1);
  });

  it("collapses T0 and crowded lanes unless the user chose otherwise", () => {
    expect(laneMode(0, 10, undefined)).toBe("density");
    expect(laneMode(0, 10, true)).toBe("dots");
    expect(laneMode(2, 10, undefined)).toBe("dots");
    expect(laneMode(2, DENSITY_THRESHOLD + 1, undefined)).toBe("density");
    expect(laneMode(4, 10, false)).toBe("density");
  });

  it("groups by tier and applies the client-side filter", () => {
    const rows = [row("a", 4), row("b", 2, { from_unreviewed: true }), row("c", 2)];
    const lanes = groupByTier(rows);
    expect(lanes[4].map((r) => r.entity_id)).toEqual(["a"]);
    expect(lanes[2]).toHaveLength(2);
    expect(lanes[0]).toEqual([]);
    expect(applyClientFilters(rows, { unrev: true }).map((r) => r.entity_id)).toEqual(["b"]);
    expect(applyClientFilters(rows, {})).toHaveLength(3);
    expect(activeFilterCount({ tier: 3, reviewed: "no", sel: "a", view: "table" })).toBe(2);
  });

  it("reviews T4, T3, T1, then T2 from unreviewed, then the rest", () => {
    expect([4, 3, 1].map((t) => reviewRank({ tier: t as Tier, from_unreviewed: false }))).toEqual([
      0, 1, 2,
    ]);
    expect(reviewRank({ tier: 2, from_unreviewed: true })).toBe(3);
    expect(reviewRank({ tier: 2, from_unreviewed: false })).toBe(4);
    expect(reviewRank({ tier: 0, from_unreviewed: true })).toBe(4);
    const rows = [
      row("t0", 0),
      row("t2u", 2, { from_unreviewed: true }),
      row("t3hi", 3, { confidence: 0.9 }),
      row("t3lo", 3, { confidence: 0.2 }),
      row("t3why", 3, { confidence: 0.95, review_reasons: ["low_coverage"] }),
      row("t1", 1),
      row("t4", 4),
    ];
    expect([...rows].sort(compareReviewOrder).map((r) => r.entity_id)).toEqual([
      "t4",
      "t3why",
      "t3lo",
      "t3hi",
      "t1",
      "t2u",
      "t0",
    ]);
  });

  it("walks the unreviewed rows in that order", () => {
    const rows = [row("t2", 2), row("t4", 4), row("t3", 3, { reviewed: true }), row("t1", 1)];
    expect(nextUnreviewed(rows, null)?.entity_id).toBe("t4");
    expect(nextUnreviewed(rows, "t4")?.entity_id).toBe("t1");
    expect(nextUnreviewed(rows, "t2")).toBeNull();
    expect(nextUnreviewed(rows, "t3")?.entity_id).toBe("t4");
    expect(nextUnreviewed([row("x", 2, { reviewed: true })], null)).toBeNull();
    expect(rows.map((r) => r.entity_id)).toEqual(["t2", "t4", "t3", "t1"]);
  });

  it("offers mark-reviewed only for unreviewed rows without blocking reasons", () => {
    expect(
      markReviewedBlocker(row("a", 3, { review_reasons: ["tier_requires_review"] })),
    ).toBeNull();
    expect(markReviewedBlocker(row("a", 3, { reviewed: true }))).toBe("Already reviewed.");
    expect(markReviewedBlocker(row("a", 2, { review_reasons: ["dormant_ties"] }))).toContain(
      "dormant_ties",
    );
  });
});
