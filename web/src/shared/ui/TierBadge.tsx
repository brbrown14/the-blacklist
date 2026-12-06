import type { ReactElement } from "react";

import { t } from "../i18n";
import { badgeWording, type BadgeVariant, type PublicState } from "../wording";

/**
 * Colour tokens per badge. Colour is never the only signal: every badge also
 * carries its label text and an icon with a distinct shape (see `TierIcon`).
 * Class names are written out in full so Tailwind can see them.
 */
const BADGE_CLASSES: Record<BadgeVariant, string> = {
  t4: "border-solid border-tier4-line bg-tier4-bg text-tier4-ink",
  t3: "border-solid border-tier3-line bg-tier3-bg text-tier3-ink",
  t2: "border-solid border-tier2-line bg-tier2-bg text-tier2-ink",
  t1: "border-solid border-tier1-line bg-tier1-bg text-tier1-ink",
  t0: "border-solid border-tier0-line bg-tier0-bg text-tier0-ink",
  none: "border-dashed border-unrated-line bg-transparent text-muted",
  pending: "border-dotted border-unrated-line bg-transparent text-muted",
};

const SIZE_CLASSES = {
  sm: "gap-1 px-1.5 py-0.5 text-xs",
  md: "gap-1.5 px-2.5 py-1 text-sm",
  lg: "gap-2 px-3 py-1.5 text-lg",
} as const;

export type BadgeSize = keyof typeof SIZE_CLASSES;

export interface TierIconProps {
  variant: BadgeVariant;
  className?: string;
}

/** One shape per tier and state, drawn in the current text colour. */
export function TierIcon({ variant, className }: TierIconProps): ReactElement {
  const common = {
    viewBox: "0 0 16 16",
    width: 16,
    height: 16,
    "aria-hidden": true,
    focusable: false,
    className: className ?? "h-[1em] w-[1em] shrink-0",
  } as const;
  switch (variant) {
    case "t4":
      // Solid square.
      return (
        <svg {...common}>
          <rect x="2" y="2" width="12" height="12" fill="currentColor" />
        </svg>
      );
    case "t3":
      // Solid triangle.
      return (
        <svg {...common}>
          <path d="M8 1.5 15 14H1z" fill="currentColor" />
        </svg>
      );
    case "t2":
      // Two linked rings.
      return (
        <svg {...common}>
          <circle cx="5.5" cy="8" r="4" fill="none" stroke="currentColor" strokeWidth="1.75" />
          <circle cx="10.5" cy="8" r="4" fill="none" stroke="currentColor" strokeWidth="1.75" />
        </svg>
      );
    case "t1":
      // Half-filled circle.
      return (
        <svg {...common}>
          <circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" strokeWidth="1.75" />
          <path d="M8 2a6 6 0 0 0 0 12z" fill="currentColor" />
        </svg>
      );
    case "t0":
      // Empty circle.
      return (
        <svg {...common}>
          <circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" strokeWidth="1.75" />
        </svg>
      );
    case "pending":
      // Clock face.
      return (
        <svg {...common}>
          <circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" strokeWidth="1.5" />
          <path d="M8 4.5V8l2.5 1.5" fill="none" stroke="currentColor" strokeWidth="1.5" />
        </svg>
      );
    case "none":
      // Dashed circle.
      return (
        <svg {...common}>
          <circle
            cx="8"
            cy="8"
            r="6"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.5"
            strokeDasharray="2.5 2"
          />
        </svg>
      );
  }
}

export interface TierBadgeProps {
  /** Public analysis state of the band. */
  state: PublicState;
  /** Published tier; ignored unless `state` is `published`. */
  tier?: number | null;
  size?: BadgeSize;
  className?: string;
}

/**
 * The rating badge. Label and meaning come from the wording contract; an
 * unrated band shows "Not yet analysed" or "Analysis pending", never a tier.
 */
export function TierBadge({ state, tier, size = "md", className }: TierBadgeProps): ReactElement {
  const badge = badgeWording(state, tier);
  const isTier = badge.variant !== "none" && badge.variant !== "pending";
  return (
    <span
      data-variant={badge.variant}
      className={[
        "inline-flex items-center rounded-sm border-2 font-semibold leading-tight",
        SIZE_CLASSES[size],
        BADGE_CLASSES[badge.variant],
        className ?? "",
      ].join(" ")}
    >
      <TierIcon variant={badge.variant} />
      <span className="sr-only">{isTier ? t("badge.ratingPrefix") : t("badge.statusPrefix")} </span>
      <span>{badge.label}</span>
    </span>
  );
}

export interface TierMeaningProps {
  state: PublicState;
  tier?: number | null;
  className?: string;
}

/** The one-line meaning shown under a badge. */
export function TierMeaning({ state, tier, className }: TierMeaningProps): ReactElement {
  return <p className={className ?? "text-sm text-ink"}>{badgeWording(state, tier).meaning}</p>;
}
