/**
 * Pure rules of the review workspace: what the action bar may offer and why
 * not, claim navigation, and the "counts once" note. The server enforces the
 * same rules (queues-and-workflows.md); this only explains them up front.
 */
import { CLAIM_TYPES } from "../api/types";
import type { Assessment, BundleClaim, Claim, ClaimType, Tier } from "../api/types";

/** Reasons other than `tier_requires_review` would have blocked publishing in `before` mode. */
export function blockingReasons(reviewReasons: readonly string[] | undefined): string[] {
  return (reviewReasons ?? []).filter((r) => r !== "tier_requires_review");
}

/** One claim type of the review bundle with its claims. */
export interface ClaimTypeGroup {
  claim_type: ClaimType;
  claims: BundleClaim[];
}

/**
 * The bundle's `claims` map (keyed by claim type) as a list of non-empty
 * groups in the fixed order of `CLAIM_TYPES`; unknown keys come last.
 */
export function groupClaims(
  claims: Readonly<Record<string, readonly BundleClaim[]>>,
): ClaimTypeGroup[] {
  const known = CLAIM_TYPES as readonly string[];
  const order = [...known, ...Object.keys(claims).filter((key) => !known.includes(key))];
  const groups: ClaimTypeGroup[] = [];
  for (const key of order) {
    const list = claims[key];
    if (list !== undefined && list.length > 0) {
      groups.push({ claim_type: key as ClaimType, claims: [...list] });
    }
  }
  return groups;
}

/** Every claim of the bundle's `claims` map, in the order of `groupClaims`. */
export function flattenClaims(
  claims: Readonly<Record<string, readonly BundleClaim[]>>,
): BundleClaim[] {
  return groupClaims(claims).flatMap((g) => g.claims);
}

/** Decisive claims that still wait for a decision. */
export function pendingDecisive<T extends Pick<BundleClaim, "role" | "review_status">>(
  claims: readonly T[],
): T[] {
  return claims.filter((c) => c.role === "decisive" && c.review_status === "pending");
}

/**
 * True when another approved claim already comes from the same independence
 * group: this claim adds no independent source ("counts once").
 */
export function countsOnce(claim: Claim, all: readonly Claim[]): boolean {
  return all.some(
    (other) =>
      other.id !== claim.id &&
      other.review_status === "approved" &&
      other.source.independence_group === claim.source.independence_group,
  );
}

export type ApproveMode = "publish" | "first_approval" | "second_approval";

export interface ApproveInput {
  assessment: Pick<
    Assessment,
    | "status"
    | "effective_tier"
    | "reviewed_by"
    | "second_reviewed_by"
    | "awaiting_second"
    | "publish_hold"
  >;
  claims: readonly Pick<BundleClaim, "role" | "review_status">[];
  rescorePending: boolean;
  userId: string;
  canPublish: boolean;
  /** R-05: whether effective tier 4 currently needs two different approvers. */
  secondApprovalActive: boolean;
  /** From `needsStepUp(me.login_at, now)`. */
  stepUpNeeded: boolean;
}

export interface ApproveState {
  mode: ApproveMode;
  label: string;
  /** Null when the button is enabled. */
  disabledReason: string | null;
  /** True when the only obstacle is a fresh sign-in. */
  stepUpOnly: boolean;
}

export function approveState(input: ApproveInput): ApproveState {
  const a = input.assessment;
  const isT4 = a.effective_tier === 4;
  const twoStep = isT4 && input.secondApprovalActive;
  const mode: ApproveMode = !twoStep
    ? "publish"
    : a.reviewed_by === null
      ? "first_approval"
      : "second_approval";
  const label =
    mode === "first_approval"
      ? "Approve (first of two)"
      : mode === "second_approval"
        ? "Second approval and publish"
        : "Approve and publish";

  const blocked = (reason: string): ApproveState => ({
    mode,
    label,
    disabledReason: reason,
    stepUpOnly: false,
  });

  if (!input.canPublish) return blocked("Your role cannot publish.");
  if (a.status !== "in_review") {
    return blocked(
      a.status === "published"
        ? "This assessment is already published."
        : `This assessment is ${a.status.replace("_", " ")}, not in review.`,
    );
  }
  // The bundle always carries the newest draft or in-review assessment; a row
  // that went stale meanwhile is refused by the server (409 `superseded` or
  // `newer_assessment`).
  if (input.rescorePending) {
    return blocked("A re-score is pending. The draft will refresh in a few seconds.");
  }
  const pending = pendingDecisive(input.claims);
  if (pending.length > 0) {
    return blocked(
      pending.length === 1
        ? "1 decisive claim is still pending."
        : `${pending.length} decisive claims are still pending.`,
    );
  }
  if (a.publish_hold) return blocked("A publish hold is set on this assessment. Clear it first.");
  if (mode === "second_approval" && a.reviewed_by !== null && a.reviewed_by.id === input.userId) {
    return blocked("You gave the first approval. A different reviewer must give the second.");
  }
  // Who set an override is not part of the assessment the API returns, so the
  // "not your own override" rule is left to the server (403
  // `second_reviewer_required`).
  // Publishing at tier 4 needs a login within the last 15 minutes.
  const publishesT4 = isT4 && mode !== "first_approval";
  if (publishesT4 && input.stepUpNeeded) {
    return {
      mode,
      label,
      disabledReason: "Publishing at tier 4 needs a sign-in within the last 15 minutes.",
      stepUpOnly: true,
    };
  }
  return { mode, label, disabledReason: null, stepUpOnly: false };
}

export interface MarkReviewedInput {
  assessment: Pick<Assessment, "status" | "reviewed_by" | "effective_tier" | "rule_trace">;
  claims: readonly Pick<BundleClaim, "role" | "review_status">[];
  canPublish: boolean;
}

export interface MarkReviewedState {
  /** False when the action does not apply at all (not a published, unreviewed row). */
  applicable: boolean;
  disabledReason: string | null;
  /** T3/T4 need a confirmation (console-ux.md). */
  needsConfirmation: boolean;
}

/** "Mark reviewed" (G-14): a published, unreviewed row the owner agrees with. */
export function markReviewedState(input: MarkReviewedInput): MarkReviewedState {
  const a = input.assessment;
  const applicable = a.status === "published" && a.reviewed_by === null;
  const needsConfirmation = a.effective_tier === 3 || a.effective_tier === 4;
  if (!applicable)
    return { applicable, disabledReason: "Not an unreviewed published result.", needsConfirmation };
  if (!input.canPublish)
    return {
      applicable,
      disabledReason: "Your role cannot mark results reviewed.",
      needsConfirmation,
    };
  const blocking = blockingReasons(a.rule_trace.review_reasons);
  if (blocking.length > 0) {
    return {
      applicable,
      disabledReason: `Review reasons need a look first: ${blocking.join(", ")}.`,
      needsConfirmation,
    };
  }
  if (pendingDecisive(input.claims).length > 0) {
    return { applicable, disabledReason: "Decisive claims are still pending.", needsConfirmation };
  }
  return { applicable, disabledReason: null, needsConfirmation };
}

/** Moves a selection through an ordered list of IDs; clamps at the ends. */
export function moveSelection(
  ids: readonly string[],
  current: string | null,
  delta: 1 | -1,
): string | null {
  if (ids.length === 0) return null;
  const first = ids[0];
  const last = ids[ids.length - 1];
  if (first === undefined || last === undefined) return null;
  if (current === null) return delta === 1 ? first : last;
  const index = ids.indexOf(current);
  if (index === -1) return first;
  const next = Math.min(ids.length - 1, Math.max(0, index + delta));
  return ids[next] ?? current;
}

/** Keeps a selection valid when the claim list refreshes after a re-score. */
export function reconcileSelection(ids: readonly string[], current: string | null): string | null {
  if (current !== null && ids.includes(current)) return current;
  return ids[0] ?? null;
}

/** Tiers a user may pick in the override dialog, most serious first. */
export const OVERRIDE_TIERS: readonly Tier[] = [4, 3, 1, 2, 0];

// ── manual claims: text selection → UTF-8 byte offsets ─────────────────────

const encoder = new TextEncoder();

/** UTF-8 length in bytes. */
export function utf8Length(text: string): number {
  return encoder.encode(text).length;
}

function isLowSurrogate(code: number): boolean {
  return code >= 0xdc00 && code <= 0xdfff;
}

/**
 * Converts a selection in the chunk text (UTF-16 code-unit offsets, as the
 * DOM reports them) to the UTF-8 byte offsets `POST /claims` expects. Offsets
 * that would split a surrogate pair are widened to the whole character.
 * Returns null for an empty or out-of-range selection.
 */
export function selectionToByteOffsets(
  text: string,
  start: number,
  end: number,
): { quote_start: number; quote_end: number; quote: string } | null {
  let s = Math.max(0, Math.min(start, end));
  let e = Math.min(text.length, Math.max(start, end));
  if (s > 0 && s < text.length && isLowSurrogate(text.charCodeAt(s))) s -= 1;
  if (e > 0 && e < text.length && isLowSurrogate(text.charCodeAt(e))) e += 1;
  // Trim surrounding whitespace so the quote is exactly the words selected.
  while (s < e && /\s/.test(text.charAt(s))) s += 1;
  while (e > s && /\s/.test(text.charAt(e - 1))) e -= 1;
  if (e <= s) return null;
  return {
    quote_start: utf8Length(text.slice(0, s)),
    quote_end: utf8Length(text.slice(0, e)),
    quote: text.slice(s, e),
  };
}
