/**
 * How a decision will read on the public site.
 *
 * Built only from the wording contract (`@/shared/wording/generated`, which
 * mirrors docs/06-public-api-web/pages.md), so the preview cannot drift from
 * the public page. Pure functions; the component is PublicPreview.tsx.
 */
import { tierWording, wording } from "@/shared/wording/generated";

import type { Coverage, Temporal, Tier } from "../api/types";
import {
  fillTemplate,
  formatDate,
  publicConfidenceBand,
  yearOf,
  type ConfidenceBand,
} from "./format";

export interface PreviewInput {
  /** What the public would see: a published tier, or one of the two empty states. */
  state: "published" | "pending" | "none";
  /** Effective tier (override applied). Ignored unless `state` is `published`. */
  tier: Tier | null;
  /** Whether the row will carry `reviewed_by` after the action. */
  reviewed: boolean;
  underDispute: boolean;
  /** Set when the tier comes from an override. */
  overrideReason: string | null;
  hasAssociationClaims: boolean;
  confidence: number | null;
  coverage: Coverage | null;
  temporal: Pick<Temporal, "dormant" | "latest_support" | "members_departed"> | null;
}

export interface PublicPreviewModel {
  badgeLabel: string;
  meaning: string;
  /** "Reviewed by a person" or the automated notice; null when neither applies. */
  reviewLine: string | null;
  reviewLineKind: "reviewed" | "automated" | null;
  confidenceBand: ConfidenceBand | null;
  /** Fixed notices in page order. */
  notices: string[];
  coverageNote: string | null;
  /** True for T0: the full coverage note is shown above the fold. */
  coverageAboveFold: boolean;
  overrideBasis: string | null;
  dormancyNote: string | null;
  lead: string | null;
}

/** Per-tier rule from pages.md, "Required elements per tier". */
export function reviewLineFor(
  tier: Tier,
  reviewed: boolean,
): { text: string; kind: "reviewed" | "automated" } | null {
  const reviewedMark = { text: wording.fixed.reviewed_mark, kind: "reviewed" as const };
  const automated = { text: wording.fixed.unreviewed_notice, kind: "automated" as const };
  switch (tier) {
    case 4:
    case 3:
    case 1:
      // "always" on the public site; an unreviewed row (review-after mode) can
      // only truthfully carry the automated notice.
      return reviewed ? reviewedMark : automated;
    case 2:
      return reviewed ? reviewedMark : automated;
    case 0:
      return automated;
  }
}

function sourcesList(coverage: Coverage): string {
  const names = coverage.sources_checked.map((s) => s.source.replaceAll("_", " "));
  return names.length > 0 ? names.join(", ") : "no sources";
}

export function coverageNote(coverage: Coverage, full: boolean): string {
  const values = {
    documents_total: coverage.documents_total,
    sources_checked: sourcesList(coverage),
    analysed_at: formatDate(coverage.analysed_at),
    sources_not_checked:
      coverage.sources_not_checked.length > 0
        ? coverage.sources_not_checked.join(", ")
        : "no further sources",
  };
  return fillTemplate(full ? wording.fixed.coverage_full : wording.fixed.coverage_short, values);
}

/** Summary sentence 6 when `temporal.dormant` (pages.md, dormancy note). */
export function dormancyNote(
  temporal: Pick<Temporal, "dormant" | "latest_support" | "members_departed">,
): string | null {
  if (!temporal.dormant || temporal.latest_support === null) return null;
  const year = yearOf(temporal.latest_support.date);
  if (year === null) return null;
  return fillTemplate(wording.fixed.dormancy_note, {
    year,
    departed: temporal.members_departed === true ? wording.fixed.dormancy_departed : "",
  });
}

export function buildPublicPreview(input: PreviewInput): PublicPreviewModel {
  if (input.state !== "published" || input.tier === null) {
    const pending = input.state === "pending";
    return {
      badgeLabel: pending ? wording.states.pending_label : wording.states.none_label,
      meaning: pending ? wording.states.pending_meaning : wording.states.none_meaning,
      reviewLine: null,
      reviewLineKind: null,
      confidenceBand: null,
      notices: [],
      coverageNote: null,
      coverageAboveFold: false,
      overrideBasis: null,
      dormancyNote: null,
      lead: null,
    };
  }

  const tier = input.tier;
  const tw = tierWording(tier);
  const review = reviewLineFor(tier, input.reviewed);
  const notices: string[] = [];
  if (input.underDispute) notices.push(wording.fixed.dispute_notice);
  // T2: always. T1/T3: when association claims are present. T0/T4: never.
  const associationDisclaimer =
    tier === 2 || ((tier === 1 || tier === 3) && input.hasAssociationClaims);
  if (associationDisclaimer) notices.push(wording.fixed.association_disclaimer);

  return {
    badgeLabel: tw.label,
    meaning: tw.meaning,
    reviewLine: review ? review.text : null,
    reviewLineKind: review ? review.kind : null,
    confidenceBand: input.confidence === null ? null : publicConfidenceBand(input.confidence),
    notices,
    coverageNote: input.coverage ? coverageNote(input.coverage, tier === 0) : null,
    coverageAboveFold: tier === 0,
    overrideBasis:
      input.overrideReason !== null && input.overrideReason.trim().length > 0
        ? fillTemplate(wording.fixed.reviewer_override, { reason: input.overrideReason.trim() })
        : null,
    dormancyNote: input.temporal ? dormancyNote(input.temporal) : null,
    lead: tw.lead,
  };
}

/** Badge label for a tier, from the wording contract. */
export function tierLabel(tier: Tier): string {
  return tierWording(tier).label;
}

/** Whether publishing this tier needs a human (T1, T3, T4). */
export function tierRequiresReview(tier: Tier): boolean {
  return tierWording(tier).requires_review;
}

/**
 * Forbidden phrasing for a tier found in free text a reviewer is about to make
 * public (an override reason is shown on the band page). Returns the offending
 * patterns; empty when the text is fine.
 */
export function forbiddenPhrases(text: string, tier: Tier | null): string[] {
  const lower = text.toLowerCase();
  const patterns: string[] = [...wording.forbidden_all.patterns];
  if (tier !== null) patterns.push(...tierWording(tier).forbidden);
  const found = new Set<string>();
  for (const pattern of patterns) {
    const escaped = pattern.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    if (new RegExp(`(^|[^a-z])${escaped}([^a-z]|$)`, "i").test(lower)) found.add(pattern);
  }
  return [...found];
}
