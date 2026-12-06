/**
 * Citation markers. An assessment summary carries `[c:<claim_id>]` markers
 * (api-spec.md); the UI turns each into a numbered link to the evidence item.
 * Numbers follow the order of first appearance and a claim keeps its number
 * when it is cited again.
 */

export type SummarySegment =
  | { kind: "text"; text: string }
  | { kind: "citation"; claimId: string; number: number };

/** Claim IDs are UUIDs; the pattern is lenient about case and length. */
const MARKER = /\[c:([0-9A-Za-z_-]{1,64})\]/g;

/** DOM id of the evidence card for a claim (target of citation links). */
export function claimAnchorId(claimId: string): string {
  return `claim-${claimId}`;
}

/** Claim IDs cited in a summary, de-duplicated, in order of first appearance. */
export function citedClaimIds(summary: string): string[] {
  const ids: string[] = [];
  for (const match of summary.matchAll(MARKER)) {
    const id = match[1];
    if (id !== undefined && !ids.includes(id)) ids.push(id);
  }
  return ids;
}

/**
 * Citation numbers for a band page: claims cited in the summary first, then
 * any further claims named by the basis list, each numbered once from 1.
 */
export function numberCitations(
  summary: string,
  furtherClaimIds: readonly string[] = [],
): Map<string, number> {
  const numbers = new Map<string, number>();
  for (const id of citedClaimIds(summary)) {
    numbers.set(id, numbers.size + 1);
  }
  for (const id of furtherClaimIds) {
    if (!numbers.has(id)) numbers.set(id, numbers.size + 1);
  }
  return numbers;
}

/**
 * Splits a summary into text and citation segments. Whitespace between the
 * preceding text and a marker is dropped so that the citation attaches to the
 * word it follows. With no `numbers` map, citations are numbered by first
 * appearance.
 */
export function parseSummary(
  summary: string,
  numbers: ReadonlyMap<string, number> = numberCitations(summary),
): SummarySegment[] {
  const segments: SummarySegment[] = [];
  let cursor = 0;
  for (const match of summary.matchAll(MARKER)) {
    const claimId = match[1];
    const index = match.index;
    if (claimId === undefined || index === undefined) continue;
    const before = summary.slice(cursor, index).replace(/\s+$/, "");
    if (before.length > 0) segments.push({ kind: "text", text: before });
    const number = numbers.get(claimId);
    if (number !== undefined) {
      segments.push({ kind: "citation", claimId, number });
    }
    cursor = index + match[0].length;
  }
  const rest = summary.slice(cursor);
  if (rest.trim().length > 0) segments.push({ kind: "text", text: rest });
  return segments;
}

/** The summary with all markers removed (for `<noscript>`-like plain uses and tests). */
export function stripCitations(summary: string): string {
  return summary
    .replace(/\s*\[c:[0-9A-Za-z_-]{1,64}\]/g, "")
    .replace(/\s{2,}/g, " ")
    .trim();
}
