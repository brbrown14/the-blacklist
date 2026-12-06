/**
 * Results map (console screen 15): lane order, dot encoding, density strips,
 * review order and the URL-kept filters. Pure functions; the SVG is drawn in
 * routes/results.tsx.
 */
import type { ResultsQuery } from "../api/endpoints";
import type { ChangeCause, EntityKind, ResultRow, Tier, Trajectory } from "../api/types";
import { blockingReasons } from "./reviewState";

/** Lanes by seriousness, T4 on top; T1 is its own lane, not between T0 and T2. */
export const LANE_ORDER: readonly Tier[] = [4, 3, 1, 2, 0];
/** Summary strip order from console-ux.md. */
export const SUMMARY_ORDER: readonly Tier[] = [0, 2, 1, 3, 4];

/**
 * Pages of `GET /results` (100 rows each) the map loads on its own; beyond
 * that the reviewer asks for more or narrows the filters.
 */
export const AUTO_LOAD_PAGES = 50;

/** Above this many dots a lane becomes a density strip. */
export const DENSITY_THRESHOLD = 5000;
export const DENSITY_BIN_WIDTH = 0.05;
export const DENSITY_BINS = 20;

// ── filters kept in the URL ────────────────────────────────────────────────

export interface ResultsSearch {
  tier?: Tier;
  reviewed?: "yes" | "no";
  reason?: string;
  kind?: EntityKind;
  country?: string;
  trajectory?: Trajectory;
  cause?: ChangeCause;
  /** ISO timestamp; "changed since last visit" fills it in. */
  since?: string;
  /** Only results with an association contribution from an unreviewed neighbour. */
  unrev?: boolean;
  // No ruleset, scorer or model version filters: `GET /results` has no such parameters.
  /** Selected entity (side panel). */
  sel?: string;
  view?: "map" | "table";
}

const KINDS: readonly EntityKind[] = ["band", "person", "label", "festival", "release", "org"];
const TRAJECTORIES: readonly Trajectory[] = [
  "contradicted_disavowal",
  "disavowed",
  "dormant",
  "new",
  "active",
  "none",
];
const CAUSES: readonly ChangeCause[] = [
  "new_evidence",
  "evidence_removed",
  "disavowal",
  "disavowal_contradicted",
  "review_decision",
  "association_change",
  "method_change",
  "dormancy_noted",
];

function text(value: unknown, max = 200): string | undefined {
  if (typeof value === "number") return String(value);
  if (typeof value !== "string") return undefined;
  const trimmed = value.trim();
  return trimmed.length > 0 && trimmed.length <= max ? trimmed : undefined;
}

function oneOf<T extends string>(value: unknown, allowed: readonly T[]): T | undefined {
  return typeof value === "string" && (allowed as readonly string[]).includes(value)
    ? (value as T)
    : undefined;
}

export function parseTier(value: unknown): Tier | undefined {
  if (typeof value === "string" && value.trim().length === 0) return undefined;
  const n = typeof value === "number" ? value : typeof value === "string" ? Number(value) : NaN;
  switch (n) {
    case 0:
      return 0;
    case 1:
      return 1;
    case 2:
      return 2;
    case 3:
      return 3;
    case 4:
      return 4;
    default:
      return undefined;
  }
}

/** Validates the router's raw search object; unknown or malformed keys are dropped. */
export function parseResultsSearch(raw: Record<string, unknown>): ResultsSearch {
  const search: ResultsSearch = {};
  const tier = parseTier(raw["tier"]);
  if (tier !== undefined) search.tier = tier;
  const reviewed = oneOf(raw["reviewed"], ["yes", "no"] as const);
  if (reviewed) search.reviewed = reviewed;
  const reason = text(raw["reason"], 64);
  if (reason) search.reason = reason;
  const kind = oneOf(raw["kind"], KINDS);
  if (kind) search.kind = kind;
  const country = text(raw["country"], 2);
  if (country && /^[A-Za-z]{2}$/.test(country)) search.country = country.toUpperCase();
  const trajectory = oneOf(raw["trajectory"], TRAJECTORIES);
  if (trajectory) search.trajectory = trajectory;
  const cause = oneOf(raw["cause"], CAUSES);
  if (cause) search.cause = cause;
  const since = text(raw["since"], 40);
  if (since && !Number.isNaN(Date.parse(since))) search.since = since;
  if (raw["unrev"] === true || raw["unrev"] === "true") search.unrev = true;
  const sel = text(raw["sel"], 64);
  if (sel) search.sel = sel;
  const view = oneOf(raw["view"], ["map", "table"] as const);
  if (view) search.view = view;
  return search;
}

/** The server-side part of the filters (`GET /results`). */
export function toResultsQuery(search: ResultsSearch): ResultsQuery {
  return {
    tier: search.tier,
    reviewed: search.reviewed === undefined ? undefined : search.reviewed === "yes",
    reason: search.reason,
    kind: search.kind,
    country: search.country,
    trajectory: search.trajectory,
    change_cause: search.cause,
    changed_since: search.since,
    from_unreviewed: search.unrev === true ? true : undefined,
  };
}

/**
 * Every filter is a parameter of `GET /results`. This repeats the
 * `from_unreviewed` one on the loaded rows, so rows cached under another
 * filter never show through.
 */
export function applyClientFilters(rows: readonly ResultRow[], search: ResultsSearch): ResultRow[] {
  if (search.unrev !== true) return [...rows];
  return rows.filter((row) => row.from_unreviewed);
}

/** Number of active filters (selection and view are not filters). */
export function activeFilterCount(search: ResultsSearch): number {
  const { sel: _sel, view: _view, ...filters } = search;
  void _sel;
  void _view;
  return Object.values(filters).filter((v) => v !== undefined).length;
}

// ── dot encoding ───────────────────────────────────────────────────────────

export interface DotGlyph {
  /** Diamond: the tier comes from an override. */
  shape: "circle" | "diamond";
  /** Filled = reviewed, hollow = unreviewed (shape of the fill carries the state). */
  filled: boolean;
  /** Review reasons beyond `tier_requires_review`. */
  heavyOutline: boolean;
  /** An association contribution comes from an unreviewed neighbour. */
  dashed: boolean;
  marker: "clock" | "crossed_clock" | null;
}

export function dotGlyph(row: ResultRow): DotGlyph {
  return {
    shape: row.overridden ? "diamond" : "circle",
    filled: row.reviewed,
    heavyOutline: blockingReasons(row.review_reasons).length > 0,
    dashed: row.from_unreviewed,
    marker:
      row.trajectory === "dormant"
        ? "clock"
        : row.trajectory === "contradicted_disavowal"
          ? "crossed_clock"
          : null,
  };
}

/** The same encoding in words, for the table view and `aria-label`s. */
export function describeDot(row: ResultRow): string {
  const glyph = dotGlyph(row);
  const parts: string[] = [glyph.filled ? "reviewed" : "unreviewed"];
  if (glyph.shape === "diamond") parts.push("override");
  if (glyph.heavyOutline) parts.push("has review reasons");
  if (glyph.dashed) parts.push("association from an unreviewed result");
  if (glyph.marker === "clock") parts.push("dormant");
  if (glyph.marker === "crossed_clock") parts.push("disavowal contradicted");
  return parts.join(", ");
}

/** Deterministic value in [0, 1) from an ID, so a dot keeps its place between renders. */
export function jitter(id: string): number {
  let hash = 2166136261;
  for (let i = 0; i < id.length; i += 1) {
    hash ^= id.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return (hash >>> 0) / 4294967296;
}

export function clamp01(value: number): number {
  if (Number.isNaN(value)) return 0;
  return Math.min(1, Math.max(0, value));
}

/** Counts per 0.05 confidence bin (20 bins; 1.0 falls in the last). */
export function densityBins(rows: readonly ResultRow[]): number[] {
  const bins = new Array<number>(DENSITY_BINS).fill(0);
  for (const row of rows) {
    const index = Math.min(
      DENSITY_BINS - 1,
      Math.floor(clamp01(row.confidence) / DENSITY_BIN_WIDTH),
    );
    bins[index] = (bins[index] ?? 0) + 1;
  }
  return bins;
}

export function groupByTier(rows: readonly ResultRow[]): Record<Tier, ResultRow[]> {
  const lanes: Record<Tier, ResultRow[]> = { 0: [], 1: [], 2: [], 3: [], 4: [] };
  for (const row of rows) lanes[row.tier].push(row);
  return lanes;
}

export type LaneMode = "dots" | "density";

/**
 * A lane is a density strip above the threshold, and T0 starts collapsed.
 * `expanded` is the user's explicit choice for the lane, when they made one.
 */
export function laneMode(tier: Tier, count: number, expanded: boolean | undefined): LaneMode {
  if (expanded === true) return "dots";
  if (expanded === false) return "density";
  if (count > DENSITY_THRESHOLD) return "density";
  return tier === 0 ? "density" : "dots";
}

// ── review order ───────────────────────────────────────────────────────────

/** Group rank: T4, T3, T1, then T2 by association from an unreviewed neighbour, then the rest. */
export function reviewRank(row: Pick<ResultRow, "tier" | "from_unreviewed">): number {
  if (row.tier === 4) return 0;
  if (row.tier === 3) return 1;
  if (row.tier === 1) return 2;
  if (row.tier === 2 && row.from_unreviewed) return 3;
  return 4;
}

/**
 * Results-map review order: group rank, then blocking-type review reasons
 * first, then lowest confidence first. (`search_demand`, the last term, is
 * only known to the server; `GET /results/next-unreviewed` is authoritative.)
 */
export function compareReviewOrder(a: ResultRow, b: ResultRow): number {
  const rank = reviewRank(a) - reviewRank(b);
  if (rank !== 0) return rank;
  const blockA = blockingReasons(a.review_reasons).length > 0 ? 0 : 1;
  const blockB = blockingReasons(b.review_reasons).length > 0 ? 0 : 1;
  if (blockA !== blockB) return blockA - blockB;
  if (a.confidence !== b.confidence) return a.confidence - b.confidence;
  return a.entity_id < b.entity_id ? -1 : a.entity_id > b.entity_id ? 1 : 0;
}

/** Client-side fallback for "next unreviewed" among the loaded rows. */
export function nextUnreviewed(
  rows: readonly ResultRow[],
  afterEntityId: string | null,
): ResultRow | null {
  const ordered = rows.filter((r) => !r.reviewed).sort(compareReviewOrder);
  if (ordered.length === 0) return null;
  if (afterEntityId === null) return ordered[0] ?? null;
  const index = ordered.findIndex((r) => r.entity_id === afterEntityId);
  if (index === -1) return ordered[0] ?? null;
  return ordered[index + 1] ?? null;
}

/** Why "Mark reviewed" is not offered from the side panel; null when it is. */
export function markReviewedBlocker(row: ResultRow): string | null {
  if (row.reviewed) return "Already reviewed.";
  const blocking = blockingReasons(row.review_reasons);
  if (blocking.length > 0) {
    return `Has review reasons (${blocking.join(", ")}). Open it in the review workspace.`;
  }
  return null;
}
