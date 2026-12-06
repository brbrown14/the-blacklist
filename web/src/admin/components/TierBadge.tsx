import type { ReactElement } from "react";

import { tierWording } from "@/shared/wording/generated";

import type { Tier } from "../api/types";
import { cx } from "./ui";

const TIER_CLASSES: Record<Tier, string> = {
  4: "border-red-800 bg-red-50 text-red-950",
  3: "border-orange-800 bg-orange-50 text-orange-950",
  2: "border-amber-700 bg-amber-50 text-amber-950",
  1: "border-sky-800 bg-sky-50 text-sky-950",
  0: "border-slate-600 bg-slate-50 text-slate-900",
};

/**
 * One distinct shape per tier, so the tier is never conveyed by colour alone:
 * T4 filled diamond, T3 filled square, T2 triangle, T1 half-filled circle,
 * T0 hollow circle.
 */
export function TierIcon({ tier, size = 12 }: { tier: Tier; size?: number }): ReactElement {
  const common = { width: size, height: size, viewBox: "0 0 12 12", "aria-hidden": true } as const;
  switch (tier) {
    case 4:
      return (
        <svg {...common}>
          <path d="M6 0.5 L11.5 6 L6 11.5 L0.5 6 Z" fill="currentColor" />
        </svg>
      );
    case 3:
      return (
        <svg {...common}>
          <rect x="1.5" y="1.5" width="9" height="9" fill="currentColor" />
        </svg>
      );
    case 2:
      return (
        <svg {...common}>
          <path d="M6 1 L11 10.5 L1 10.5 Z" fill="none" stroke="currentColor" strokeWidth="1.5" />
        </svg>
      );
    case 1:
      return (
        <svg {...common}>
          <circle cx="6" cy="6" r="4.75" fill="none" stroke="currentColor" strokeWidth="1.5" />
          <path d="M6 1.25 A4.75 4.75 0 0 0 6 10.75 Z" fill="currentColor" />
        </svg>
      );
    case 0:
      return (
        <svg {...common}>
          <circle cx="6" cy="6" r="4.75" fill="none" stroke="currentColor" strokeWidth="1.5" />
        </svg>
      );
  }
}

/** Tier badge: shape, "T3" and the public label from the wording contract. */
export function TierBadge({
  tier,
  compact = false,
  prefix,
}: {
  tier: Tier;
  /** Only "T3" and the shape; the label goes in the tooltip and accessible name. */
  compact?: boolean;
  /** E.g. "Proposed" or "Published". */
  prefix?: string;
}): ReactElement {
  const label = tierWording(tier).label;
  return (
    <span
      title={compact ? label : undefined}
      className={cx(
        "inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-xs font-semibold whitespace-nowrap",
        TIER_CLASSES[tier],
      )}
    >
      <TierIcon tier={tier} />
      {prefix ? <span className="font-normal">{prefix}</span> : null}
      <span>T{tier}</span>
      {compact ? (
        <span className="sr-only">{label}</span>
      ) : (
        <span className="font-normal">{label}</span>
      )}
    </span>
  );
}

/** A tier that may be absent ("no published assessment"). */
export function MaybeTier({
  tier,
  none = "none",
  compact = false,
}: {
  tier: Tier | null;
  none?: string;
  compact?: boolean;
}): ReactElement {
  if (tier === null) return <span className="text-slate-600">{none}</span>;
  return <TierBadge tier={tier} compact={compact} />;
}
