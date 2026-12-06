/**
 * Formatting helpers: dates with their precision, ages, labels for enum
 * values. English only (the console is English only, console-ux.md).
 */
import { wording } from "@/shared/wording/generated";

import type {
  ChangeCause,
  ClaimType,
  DatePrecision,
  EffectiveSource,
  Polarity,
  Reputation,
  Trajectory,
  Verdict,
} from "../api/types";

const DAY_MS = 24 * 60 * 60 * 1000;

function parse(iso: string | null | undefined): Date | null {
  if (iso === null || iso === undefined || iso.length === 0) return null;
  // A bare year ("2019") or year-month ("2019-05") as used in rule_trace.temporal.
  const normalised = /^\d{4}$/.test(iso)
    ? `${iso}-01-01`
    : /^\d{4}-\d{2}$/.test(iso)
      ? `${iso}-01`
      : iso;
  const date = new Date(normalised);
  return Number.isNaN(date.getTime()) ? null : date;
}

const dayFormat = new Intl.DateTimeFormat("en-GB", {
  day: "numeric",
  month: "short",
  year: "numeric",
  timeZone: "UTC",
});
const monthFormat = new Intl.DateTimeFormat("en-GB", {
  month: "long",
  year: "numeric",
  timeZone: "UTC",
});
const dateTimeFormat = new Intl.DateTimeFormat("en-GB", {
  day: "numeric",
  month: "short",
  year: "numeric",
  hour: "2-digit",
  minute: "2-digit",
  timeZone: "UTC",
  timeZoneName: "short",
});

/** A date at its stored precision: "2004", "May 2004" or "3 May 2004". */
export function formatDatePrecise(
  iso: string | null | undefined,
  precision: DatePrecision,
): string {
  const date = parse(iso);
  if (date === null || precision === "unknown") return "date unknown";
  if (precision === "year") return String(date.getUTCFullYear());
  if (precision === "month") return monthFormat.format(date);
  return dayFormat.format(date);
}

/** A calendar day in UTC: "3 May 2027". */
export function formatDate(iso: string | null | undefined): string {
  const date = parse(iso);
  return date === null ? "—" : dayFormat.format(date);
}

/** Date and time in UTC: "3 May 2027, 10:15 UTC". */
export function formatDateTime(iso: string | null | undefined): string {
  const date = parse(iso);
  return date === null ? "—" : dateTimeFormat.format(date);
}

/** Year of a date string, or null. */
export function yearOf(iso: string | null | undefined): number | null {
  const date = parse(iso);
  return date === null ? null : date.getUTCFullYear();
}

/**
 * The effective date with its kind, as on the public page: "in 2009",
 * "reported in 2015", "found 2027" (pages.md).
 */
export function effectiveDateText(
  iso: string | null | undefined,
  precision: DatePrecision,
  source: EffectiveSource,
): string {
  if (parse(iso) === null || precision === "unknown") return "date unknown";
  const template: string = wording.effective_date[source];
  return template.replace("{date}", formatDatePrecise(iso, precision));
}

/** Whole days between two instants (never negative). */
export function daysBetween(fromIso: string, nowMs: number): number {
  const from = Date.parse(fromIso);
  if (Number.isNaN(from)) return 0;
  return Math.max(0, Math.floor((nowMs - from) / DAY_MS));
}

/** "3 days", "5 hours", "12 min": a compact age for queue tables. */
export function formatAge(fromIso: string | null | undefined, nowMs: number): string {
  if (fromIso === null || fromIso === undefined) return "—";
  const from = Date.parse(fromIso);
  if (Number.isNaN(from)) return "—";
  const ms = Math.max(0, nowMs - from);
  const minutes = Math.floor(ms / 60000);
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.floor(minutes / 60);
  if (hours < 48) return `${hours} h`;
  const days = Math.floor(hours / 24);
  return `${days} days`;
}

/** Time left until an instant: "in 12 min", "expired". */
export function formatUntil(untilIso: string | null | undefined, nowMs: number): string {
  if (untilIso === null || untilIso === undefined) return "—";
  const until = Date.parse(untilIso);
  if (Number.isNaN(until)) return "—";
  const ms = until - nowMs;
  if (ms <= 0) return "expired";
  const minutes = Math.ceil(ms / 60000);
  if (minutes < 60) return `in ${minutes} min`;
  const hours = Math.floor(minutes / 60);
  if (hours < 48) return `in ${hours} h`;
  return `in ${Math.floor(hours / 24)} days`;
}

export type ConfidenceBand = "low" | "medium" | "high";

/** Results-map shading bands: < 0.40 low, < 0.70 medium, else high (console-ux.md). */
export function confidenceBand(confidence: number): ConfidenceBand {
  if (confidence < 0.4) return "low";
  if (confidence < 0.7) return "medium";
  return "high";
}

/** Public confidence band: low < 0.5 ≤ medium < 0.75 ≤ high (06 api-spec.md). */
export function publicConfidenceBand(confidence: number): ConfidenceBand {
  if (confidence < 0.5) return "low";
  if (confidence < 0.75) return "medium";
  return "high";
}

export function formatProbability(value: number | null | undefined): string {
  if (value === null || value === undefined || Number.isNaN(value)) return "—";
  return value.toFixed(2);
}

export function formatPercent(part: number, total: number): string {
  if (total <= 0) return "0%";
  return `${Math.round((part / total) * 100)}%`;
}

/** Labels as in `bb_core::enums::ClaimType::label()`. */
export const CLAIM_TYPE_LABELS: Record<ClaimType, string> = {
  self_identification: "Self-identification",
  lyrics: "Lyrics",
  imagery: "Imagery",
  statement: "Statement",
  member_org_membership: "Member's organisation membership",
  conviction: "Conviction",
  label_affiliation: "Label affiliation",
  festival: "Festival appearance",
  split: "Split release",
  disavowal: "Disavowal",
  accusation_only: "Accusation (unsubstantiated)",
  denial: "Denial",
};

export const POLARITY_LABELS: Record<Polarity, string> = {
  supports: "Supports",
  refutes: "Refutes",
  neutral: "Neutral",
};

export const VERDICT_LABELS: Record<Verdict, string> = {
  supported: "Supported",
  unsupported: "Unsupported",
  wrong_subject: "Wrong subject",
  unclear: "Unclear",
};

/** Reputation class in words, as on the public evidence card (pages.md). */
export const REPUTATION_LABELS: Record<Reputation, string> = {
  primary: "the band's own channel",
  reference: "reference database",
  journalism: "journalism",
  research: "research organisation",
  crowd: "crowd-sourced",
  unknown: "unclassified",
};

export const TRAJECTORY_LABELS: Record<Trajectory, string> = {
  contradicted_disavowal: "Disavowal contradicted by later evidence",
  disavowed: "Disavowed",
  dormant: "Dormant",
  new: "New",
  active: "Active",
  none: "None",
};

export function changeCauseLabel(cause: ChangeCause | null): string {
  if (cause === null) return "First assessment";
  return wording.change_causes[cause];
}

/** Review reasons in words (04 scoring.md, HR-99). Unknown codes are shown as they are. */
const REVIEW_REASON_LABELS: Record<string, string> = {
  tier_requires_review: "Tier requires review",
  model_below_rules: "Model below the rules' ceiling",
  model_above_rules: "Model above the rules' ceiling",
  disavowal_contradicted: "Disavowal contradicted",
  disavowal_undated: "Disavowal without a date",
  disavowal_unresolved: "Disavowal unresolved",
  wrong_subject_alarm: "Several wrong-subject verdicts",
  same_name_entities: "Same-name entities",
  single_source_explicit: "Explicit claim from a single source",
  injection_suspect: "Possible prompt injection in a source",
  prior_override: "Published row has an override",
  dormant_ties: "Dormant ties",
};

export function reviewReasonLabel(code: string): string {
  return REVIEW_REASON_LABELS[code] ?? code;
}

/** Fills `{name}` placeholders of a wording template. */
export function fillTemplate(template: string, values: Record<string, string | number>): string {
  return template.replace(/\{(\w+)\}/g, (match: string, name: string) => {
    const value = values[name];
    return value === undefined ? match : String(value);
  });
}

/** Shortens an ID or hash for display; the full value goes in `title`. */
export function shortId(value: string, length = 8): string {
  return value.length <= length ? value : `${value.slice(0, length)}…`;
}

/** Active years of an entity: "1994–present", "1986–1991", "years unknown". */
export function formatYears(begin: number | null, end: number | null): string {
  if (begin === null && end === null) return "years unknown";
  if (begin === null) return `?–${end ?? "present"}`;
  return `${begin}–${end ?? "present"}`;
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}
