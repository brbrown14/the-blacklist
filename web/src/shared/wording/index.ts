/**
 * The wording contract as the UI uses it. Everything here reads
 * `generated.ts` (written from `config/wording.toml`); no tier label, tier
 * meaning, state text or fixed phrase is typed anywhere else in the app.
 */
import { fillTemplate } from "../lib/template";
import { tierWording, wording, type TierWording } from "./generated";

export { tierWording, wording };
export type { TierWording };

/** The fixed phrases (association disclaimer, dispute notice, …). */
export const fixed = wording.fixed;

export const WORDING_VERSION: number = wording.wording_version;

/** Tiers in the order the legend shows them (4 → 0). */
export const TIERS_DESCENDING: readonly TierWording[] = [...wording.tier].sort(
  (a, b) => b.tier - a.tier,
);

function lookup<T extends Record<string, string>>(table: T, key: string): string | null {
  return Object.prototype.hasOwnProperty.call(table, key) ? table[key as keyof T] : null;
}

export function isKnownTier(tier: number | null | undefined): tier is number {
  return typeof tier === "number" && wording.tier.some((entry) => entry.tier === tier);
}

export function tierLabel(tier: number): string {
  return tierWording(tier).label;
}

export function tierMeaning(tier: number): string {
  return tierWording(tier).meaning;
}

export type PublicState = "published" | "pending" | "none";

/** Which badge a band gets: one of the five tiers, or one of the two unrated states. */
export type BadgeVariant = "t0" | "t1" | "t2" | "t3" | "t4" | "none" | "pending";

export interface BadgeWording {
  variant: BadgeVariant;
  label: string;
  meaning: string;
}

const TIER_VARIANTS: readonly BadgeVariant[] = ["t0", "t1", "t2", "t3", "t4"];

/**
 * Label and meaning for a band's public state. A published state without a
 * usable tier (a withdrawn rating, W-01) is shown as pending, never as a
 * rating and never as "no evidence".
 */
export function badgeWording(state: PublicState, tier: number | null | undefined): BadgeWording {
  if (state === "published" && isKnownTier(tier)) {
    const entry = tierWording(tier);
    return {
      variant: TIER_VARIANTS[entry.tier] ?? "pending",
      label: entry.label,
      meaning: entry.meaning,
    };
  }
  if (state === "none") {
    return {
      variant: "none",
      label: wording.states.none_label,
      meaning: wording.states.none_meaning,
    };
  }
  return {
    variant: "pending",
    label: wording.states.pending_label,
    meaning: wording.states.pending_meaning,
  };
}

/**
 * A date with the kind of date it is: "in 2009", "reported in 2015",
 * "found 2027". An unknown kind returns the bare date.
 */
export function effectiveDateText(source: string | null | undefined, date: string): string {
  const template = source ? lookup(wording.effective_date, source) : null;
  return template === null ? date : fillTemplate(template, { date });
}

/** Public label of a tier-history cause, or null for an unknown cause. */
export function changeCauseLabel(cause: string | null | undefined): string | null {
  return cause ? lookup(wording.change_causes, cause) : null;
}

export interface CoverageNoteValues {
  documentsTotal: string;
  sourcesChecked: string;
  analysedAt: string;
  sourcesNotChecked: string;
}

/** The full coverage note (tier 0, above the fold). */
export function coverageNoteFull(values: CoverageNoteValues): string {
  return fillTemplate(fixed.coverage_full, {
    documents_total: values.documentsTotal,
    sources_checked: values.sourcesChecked,
    analysed_at: values.analysedAt,
    sources_not_checked: values.sourcesNotChecked,
  });
}

/** The short coverage note (tiers 1–4). */
export function coverageNoteShort(
  values: Pick<CoverageNoteValues, "documentsTotal" | "sourcesChecked" | "analysedAt">,
): string {
  return fillTemplate(fixed.coverage_short, {
    documents_total: values.documentsTotal,
    sources_checked: values.sourcesChecked,
    analysed_at: values.analysedAt,
  });
}

/** The dormancy note; it never says the band has changed (OD-10). */
export function dormancyNote(year: number, membersDeparted: boolean): string {
  return fillTemplate(fixed.dormancy_note, {
    year,
    departed: membersDeparted ? fixed.dormancy_departed : "",
  });
}

/** "{n} other bands share this name. This page is about: {disambiguation}." */
export function sameNameWarning(otherBands: number, disambiguation: string): string {
  return fillTemplate(fixed.same_name_warning, { n: otherBands, disambiguation });
}

export type AssociationKind = keyof typeof wording.association;

export function isAssociationKind(kind: string): kind is AssociationKind {
  return Object.prototype.hasOwnProperty.call(wording.association, kind);
}

export interface AssociationValues {
  release?: string | null;
  year?: number | string | null;
  label?: string | null;
  band?: string | null;
  festival?: string | null;
  n?: number | null;
  tierLabel?: string | null;
}

/**
 * The contract sentence for one association ("Released {release} ({year}) on
 * {label}, which is rated {tier_label}."). Returns null when the kind has no
 * pattern or a value the pattern needs is missing; the caller then shows the
 * plain link without rating text.
 */
export function associationSentence(kind: string, values: AssociationValues): string | null {
  if (!isAssociationKind(kind)) return null;
  const template: string = wording.association[kind];
  const available: Record<string, string | number> = {};
  const candidates: Record<string, string | number | null | undefined> = {
    release: values.release,
    year: values.year,
    label: values.label,
    band: values.band,
    festival: values.festival,
    n: values.n,
    tier_label: values.tierLabel,
  };
  for (const [name, value] of Object.entries(candidates)) {
    if (value !== null && value !== undefined && value !== "") available[name] = value;
  }
  const filled = fillTemplate(template, available);
  return /\{[a-z_]+\}/.test(filled) ? null : filled;
}
