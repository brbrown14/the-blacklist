/**
 * Citation markers in template summaries: `[c:<claim_id>]`
 * (04 summary-generation.md). The console turns them into numbered buttons
 * that select the claim.
 */

export type SummaryPart =
  | { kind: "text"; text: string }
  | { kind: "cite"; claimId: string; number: number };

const MARKER = /\[c:([0-9a-fA-F-]{1,64})\]/g;

/** Splits a summary into text and citation parts; the same claim keeps its number. */
export function parseSummary(summary: string): SummaryPart[] {
  const parts: SummaryPart[] = [];
  const numbers = new Map<string, number>();
  let last = 0;
  for (const match of summary.matchAll(MARKER)) {
    const index = match.index ?? 0;
    const claimId = match[1];
    if (claimId === undefined) continue;
    if (index > last) parts.push({ kind: "text", text: summary.slice(last, index) });
    let number = numbers.get(claimId);
    if (number === undefined) {
      number = numbers.size + 1;
      numbers.set(claimId, number);
    }
    parts.push({ kind: "cite", claimId, number });
    last = index + match[0].length;
  }
  if (last < summary.length) parts.push({ kind: "text", text: summary.slice(last) });
  return parts;
}
