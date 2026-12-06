import { describe, expect, it } from "vitest";

import {
  citedClaimIds,
  claimAnchorId,
  numberCitations,
  parseSummary,
  stripCitations,
} from "@/shared/lib/citations";

const A = "0193b0aa-0000-7000-8000-000000000001";
const B = "0193b1bb-0000-7000-8000-000000000002";
const C = "0193b2cc-0000-7000-8000-000000000003";

describe("citation markers", () => {
  it("lists cited claims once, in order of first appearance", () => {
    const summary = `One [c:${B}]. Two [c:${A}]. Again [c:${B}].`;
    expect(citedClaimIds(summary)).toEqual([B, A]);
  });

  it("numbers summary claims first, then further claims", () => {
    const numbers = numberCitations(`X [c:${B}] y [c:${A}]`, [A, C]);
    expect(numbers.get(B)).toBe(1);
    expect(numbers.get(A)).toBe(2);
    expect(numbers.get(C)).toBe(3);
  });

  it("splits a summary into text and numbered citations", () => {
    const segments = parseSummary(
      `A member was convicted in 2004 [c:${A}]. The band released two albums [c:${B}].`,
    );
    expect(segments).toEqual([
      { kind: "text", text: "A member was convicted in 2004" },
      { kind: "citation", claimId: A, number: 1 },
      { kind: "text", text: ". The band released two albums" },
      { kind: "citation", claimId: B, number: 2 },
      { kind: "text", text: "." },
    ]);
  });

  it("reuses the number of a repeated claim and keeps adjacent markers", () => {
    const segments = parseSummary(`First [c:${A}][c:${B}] then [c:${A}]`);
    expect(segments.filter((s) => s.kind === "citation")).toEqual([
      { kind: "citation", claimId: A, number: 1 },
      { kind: "citation", claimId: B, number: 2 },
      { kind: "citation", claimId: A, number: 1 },
    ]);
  });

  it("returns plain text untouched when there are no markers", () => {
    expect(parseSummary("No evidence of ties was found in the sources listed below.")).toEqual([
      { kind: "text", text: "No evidence of ties was found in the sources listed below." },
    ]);
    expect(parseSummary("")).toEqual([]);
  });

  it("does not treat malformed markers or markup as citations", () => {
    const text = "See [c:] and [x:abc] and <b>[c:has space]</b>";
    expect(parseSummary(text)).toEqual([{ kind: "text", text }]);
  });

  it("drops a marker that has no number in the supplied map", () => {
    const segments = parseSummary(`Text [c:${A}] more`, new Map());
    expect(segments).toEqual([
      { kind: "text", text: "Text" },
      { kind: "text", text: " more" },
    ]);
  });

  it("strips markers and builds anchor ids", () => {
    expect(stripCitations(`One [c:${A}]. Two [c:${B}].`)).toBe("One. Two.");
    expect(claimAnchorId(A)).toBe(`claim-${A}`);
  });
});
