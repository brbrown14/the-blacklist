/**
 * Date formatting. Evidence dates carry a precision from the API and are
 * never shown more precisely than that: a `year` date renders as "2004",
 * not "1 Jan 2004". Everything is formatted in UTC so that a date does not
 * shift with the visitor's time zone.
 */

/** Locale of the v1 catalogue (day–month–year order). */
export const DATE_LOCALE = "en-GB";

interface DateParts {
  year: number;
  month: number;
  day: number;
}

/** Parses the leading `YYYY-MM-DD` of a date or RFC 3339 timestamp. */
export function parseDateParts(value: string): DateParts | null {
  const match = /^(\d{4})-(\d{2})-(\d{2})/.exec(value);
  if (!match) return null;
  const year = Number.parseInt(match[1] ?? "", 10);
  const month = Number.parseInt(match[2] ?? "", 10);
  const day = Number.parseInt(match[3] ?? "", 10);
  if (month < 1 || month > 12 || day < 1 || day > 31) return null;
  return { year, month, day };
}

function utcDate(parts: DateParts): Date {
  return new Date(Date.UTC(parts.year, parts.month - 1, parts.day));
}

/**
 * Formats a `YYYY-MM-DD` date at the given precision (`day`, `month`,
 * `year`). Returns null for `unknown` precision, an unknown precision value
 * or an unparseable date; the caller shows its "date unknown" text.
 */
export function formatPartialDate(
  isoDate: string | null | undefined,
  precision: string | null | undefined,
  locale: string = DATE_LOCALE,
): string | null {
  if (!isoDate) return null;
  const parts = parseDateParts(isoDate);
  if (!parts) return null;
  switch (precision) {
    case "year":
      return String(parts.year);
    case "month":
      return new Intl.DateTimeFormat(locale, {
        month: "long",
        year: "numeric",
        timeZone: "UTC",
      }).format(utcDate(parts));
    case "day":
      return new Intl.DateTimeFormat(locale, {
        day: "numeric",
        month: "long",
        year: "numeric",
        timeZone: "UTC",
      }).format(utcDate(parts));
    default:
      return null;
  }
}

/** Machine-readable value for `<time datetime>` at the given precision. */
export function partialDateTimeAttr(
  isoDate: string | null | undefined,
  precision: string | null | undefined,
): string | undefined {
  if (!isoDate) return undefined;
  const parts = parseDateParts(isoDate);
  if (!parts) return undefined;
  const yyyy = String(parts.year).padStart(4, "0");
  const mm = String(parts.month).padStart(2, "0");
  const dd = String(parts.day).padStart(2, "0");
  switch (precision) {
    case "year":
      return yyyy;
    case "month":
      return `${yyyy}-${mm}`;
    case "day":
      return `${yyyy}-${mm}-${dd}`;
    default:
      return undefined;
  }
}

/** Formats an RFC 3339 timestamp as a calendar date in UTC ("2 March 2027"). */
export function formatTimestampDate(
  timestamp: string | null | undefined,
  locale: string = DATE_LOCALE,
): string | null {
  if (!timestamp) return null;
  const ms = Date.parse(timestamp);
  if (Number.isNaN(ms)) return null;
  return new Intl.DateTimeFormat(locale, {
    day: "numeric",
    month: "long",
    year: "numeric",
    timeZone: "UTC",
  }).format(new Date(ms));
}

/** The year of a date or timestamp, or null. */
export function yearOf(value: string | null | undefined): number | null {
  if (!value) return null;
  const parts = parseDateParts(value);
  return parts ? parts.year : null;
}

/** Whole days from `timestamp` to `now` (negative if in the future); null if unparseable. */
export function daysSince(
  timestamp: string | null | undefined,
  now: Date = new Date(),
): number | null {
  if (!timestamp) return null;
  const ms = Date.parse(timestamp);
  if (Number.isNaN(ms)) return null;
  return Math.floor((now.getTime() - ms) / 86_400_000);
}
