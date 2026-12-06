/** Pure helpers for the model-update and source screens. */
import type { Tier } from "../api/types";

/**
 * One published tier a model version would change. ASSUMED shape: the API
 * passes `metrics.tier_changes` through as stored and nothing on the server
 * defines its items, so `parseTierChanges` keeps only entries that fit.
 */
export interface TierChange {
  entity_id: string;
  name: string;
  from: Tier;
  to: Tier;
}

function isTier(value: unknown): value is Tier {
  return value === 0 || value === 1 || value === 2 || value === 3 || value === 4;
}

/** The entries of `ModelDetail.tier_changes` that have the assumed shape. */
export function parseTierChanges(raw: readonly unknown[]): TierChange[] {
  const changes: TierChange[] = [];
  for (const item of raw) {
    if (typeof item !== "object" || item === null) continue;
    const row = item as Record<string, unknown>;
    const { entity_id: entityId, name, from, to } = row;
    if (typeof entityId !== "string" || !isTier(from) || !isTier(to)) continue;
    changes.push({
      entity_id: entityId,
      name: typeof name === "string" ? name : entityId,
      from,
      to,
    });
  }
  return changes;
}

const SENSITIVE: readonly Tier[] = [1, 3, 4];

/** A change into or out of T1, T3 or T4: the ones a person must look at first. */
export function isSensitiveChange(change: Pick<TierChange, "from" | "to">): boolean {
  return SENSITIVE.includes(change.from) || SENSITIVE.includes(change.to);
}

/** Sensitive changes first, then by name. Does not mutate the input. */
export function sortTierChanges(changes: readonly TierChange[]): TierChange[] {
  return [...changes].sort((a, b) => {
    const rank = Number(isSensitiveChange(b)) - Number(isSensitiveChange(a));
    return rank !== 0 ? rank : a.name.localeCompare(b.name);
  });
}

/** A stored JSON value as display text: scalars as they are, the rest as JSON. */
export function jsonText(value: unknown): string {
  if (value === null || value === undefined) return "—";
  if (typeof value === "string") return value;
  if (typeof value === "number") return Number.isInteger(value) ? String(value) : value.toFixed(3);
  if (typeof value === "boolean") return value ? "yes" : "no";
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return "—";
  }
}

export const REJECTION_FLAG_RATE = 0.3;
export const REJECTION_FLAG_MIN_DECISIONS = 10;

/** Share of reviewed claims from a domain that were rejected; null without decisions. */
export function rejectionRate(approved: number, rejected: number): number | null {
  const total = approved + rejected;
  return total > 0 ? rejected / total : null;
}

/** Flag a domain when at least 30 % of at least 10 claim decisions were rejections. */
export function highRejection(approved: number, rejected: number): boolean {
  const rate = rejectionRate(approved, rejected);
  return (
    rate !== null &&
    approved + rejected >= REJECTION_FLAG_MIN_DECISIONS &&
    rate >= REJECTION_FLAG_RATE
  );
}
