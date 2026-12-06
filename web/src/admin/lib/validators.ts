/**
 * Client-side checks that mirror the server's rules, so the console can say
 * what is missing before the click. The server enforces all of them again.
 */
import type { ClaimType, DisputeStatus, Polarity, RejectReasonCode, Tier } from "../api/types";

/** Invariant 4: a tier override always has a reason of at least 20 characters. */
export const OVERRIDE_REASON_MIN = 20;

/** Characters counted the way the reviewer sees them (code points, trimmed). */
export function reasonLength(reason: string): number {
  return Array.from(reason.trim()).length;
}

export function overrideReasonError(reason: string): string | null {
  const length = reasonLength(reason);
  if (length >= OVERRIDE_REASON_MIN) return null;
  return `The reason needs at least ${OVERRIDE_REASON_MIN} characters (${length} so far).`;
}

/** Remaining characters for the counter in the override dialog; 0 when satisfied. */
export function overrideReasonRemaining(reason: string): number {
  return Math.max(0, OVERRIDE_REASON_MIN - reasonLength(reason));
}

export interface RejectReason {
  code: RejectReasonCode;
  label: string;
  /** `stale` and `other` need a note (queues-and-workflows.md). */
  noteRequired: boolean;
  /**
   * False for codes that judge the source, repetition or time rather than the
   * extraction: they produce no model label (R-14).
   */
  countsAsModelError: boolean;
}

export const REJECT_REASONS: readonly RejectReason[] = [
  {
    code: "wrong_subject",
    label: "Wrong subject (about another entity)",
    noteRequired: false,
    countsAsModelError: true,
  },
  {
    code: "quote_out_of_context",
    label: "Quote out of context",
    noteRequired: false,
    countsAsModelError: true,
  },
  {
    code: "not_supported",
    label: "Not supported by the quote",
    noteRequired: false,
    countsAsModelError: true,
  },
  {
    code: "satire_or_fiction",
    label: "Satire or fiction",
    noteRequired: false,
    countsAsModelError: true,
  },
  {
    code: "source_unreliable",
    label: "Source unreliable",
    noteRequired: false,
    countsAsModelError: false,
  },
  { code: "duplicate", label: "Duplicate", noteRequired: false, countsAsModelError: false },
  {
    code: "stale",
    label: "Stale (no longer relevant to the band)",
    noteRequired: true,
    countsAsModelError: false,
  },
  { code: "other", label: "Other", noteRequired: true, countsAsModelError: false },
];

export function rejectReason(code: RejectReasonCode): RejectReason {
  const found = REJECT_REASONS.find((r) => r.code === code);
  if (!found) throw new Error(`unknown reject reason ${code}`);
  return found;
}

export interface ClaimDecisionDraft {
  decision: "approved" | "rejected";
  reasonCode: RejectReasonCode | null;
  note: string;
  /** True when the claim already has a decision that this one changes. */
  changesEarlierDecision: boolean;
}

/** Null when the decision can be sent; otherwise what is missing. */
export function claimDecisionError(draft: ClaimDecisionDraft): string | null {
  const note = draft.note.trim();
  if (draft.decision === "rejected") {
    if (draft.reasonCode === null) return "Choose a reason code.";
    if (rejectReason(draft.reasonCode).noteRequired && note.length === 0) {
      return `A note is required for the reason "${draft.reasonCode}".`;
    }
  }
  if (draft.changesEarlierDecision && note.length === 0) {
    return "A note is required when changing an earlier decision.";
  }
  return null;
}

/** Whether a type/polarity selection differs from the model's values. */
export function isCorrection(
  original: { claim_type: ClaimType; polarity: Polarity },
  selected: { claim_type: ClaimType; polarity: Polarity },
): boolean {
  return original.claim_type !== selected.claim_type || original.polarity !== selected.polarity;
}

/** Direction of an override relative to the computed tier, by seriousness. */
export function overrideDirection(computed: Tier, target: Tier): "up" | "down" | "same" {
  const a = tierSeverity(computed);
  const b = tierSeverity(target);
  if (b > a) return "up";
  if (b < a) return "down";
  return "same";
}

/**
 * Seriousness order used for lanes and "upward" (`taxonomy::severity()`):
 * T0 < T2 < T1 < T3 < T4. T1 is not "between" T0 and T2.
 */
export function tierSeverity(tier: Tier): number {
  switch (tier) {
    case 0:
      return 0;
    case 2:
      return 1;
    case 1:
      return 2;
    case 3:
      return 3;
    case 4:
      return 4;
  }
}

/** Resolutions need text; closing needs nothing more. */
export function disputeTransitionError(
  to: DisputeStatus,
  resolution: string,
  hasLinkedAction: boolean,
): string | null {
  const needsResolution = to === "upheld" || to === "partially_upheld" || to === "rejected";
  if (needsResolution && resolution.trim().length === 0) return "Resolution text is required.";
  // The API asks for at least 10 characters (`required_text("resolution", …, 10)`).
  if (needsResolution && resolution.trim().length < 10) {
    return "The resolution needs at least 10 characters.";
  }
  if ((to === "upheld" || to === "partially_upheld") && !hasLinkedAction) {
    return "An upheld resolution needs at least one action taken since the dispute was opened (claim rejected, override, unpublish or merge undone).";
  }
  return null;
}

/** Loose check for a domain name typed by an admin. */
export function isDomainName(value: string): boolean {
  return /^(?=.{1,253}$)([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}$/i.test(value.trim());
}

/** Manual uploads: HTML, PDF or plain text, at most 25 MiB (02 watchdog.md). */
export const UPLOAD_MAX_BYTES = 25 * 1024 * 1024;
export const UPLOAD_TYPES: readonly string[] = ["text/html", "application/pdf", "text/plain"];

export function uploadFileError(file: { size: number; type: string; name: string }): string | null {
  if (file.size === 0) return "The file is empty.";
  if (file.size > UPLOAD_MAX_BYTES) return "The file is larger than 25 MiB.";
  const byExtension = /\.(html?|pdf|txt)$/i.test(file.name);
  if (!UPLOAD_TYPES.includes(file.type) && !byExtension) {
    return "Only HTML, PDF or plain-text files can be uploaded.";
  }
  return null;
}
