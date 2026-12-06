/**
 * Message catalogue access. English only in v1, i18n-ready: every UI string
 * is looked up by key, sentences are whole templates (no concatenation), and
 * plurals pick between whole messages by `Intl.PluralRules`.
 *
 * Tier labels, tier meanings, state texts and the fixed phrases of the
 * wording contract are NOT in this catalogue; they come from
 * `shared/wording` (generated from `config/wording.toml`).
 */
import { fillTemplate, type TemplateValues } from "../lib/template";
import { en } from "./en";

export type MessageKey = keyof typeof en;

/** BCP 47 tag of the active catalogue; also used for dates, numbers and lists. */
export const LOCALE = "en-GB";

export function t(key: MessageKey, values?: TemplateValues): string {
  const template: string = en[key];
  return values ? fillTemplate(template, values) : template;
}

const pluralRules = new Intl.PluralRules(LOCALE);

/** Plural message: `one` for the singular category, `other` otherwise. `{count}` is filled in. */
export function tn(
  count: number,
  one: MessageKey,
  other: MessageKey,
  values?: TemplateValues,
): string {
  const key = pluralRules.select(count) === "one" ? one : other;
  return t(key, { ...values, count: formatNumber(count) });
}

export function formatNumber(value: number): string {
  return new Intl.NumberFormat(LOCALE).format(value);
}

/** "a, b and c" (conjunction) or "a, b or c" (disjunction). */
export function formatList(
  items: readonly string[],
  type: "conjunction" | "disjunction" = "conjunction",
): string {
  return new Intl.ListFormat(LOCALE, { style: "long", type }).format(items);
}

/** English name of an ISO 3166-1 alpha-2 country code, or the code itself. */
export function countryName(code: string | null | undefined): string | null {
  if (!code) return null;
  const upper = code.toUpperCase();
  if (!/^[A-Z]{2}$/.test(upper)) return upper;
  try {
    const names = new Intl.DisplayNames(LOCALE, { type: "region" });
    return names.of(upper) ?? upper;
  } catch {
    return upper;
  }
}

/** English name of a BCP 47 language tag ("pl" → "Polish"), or the tag itself. */
export function languageName(tag: string | null | undefined): string | null {
  if (!tag) return null;
  try {
    const names = new Intl.DisplayNames(LOCALE, { type: "language" });
    return names.of(tag) ?? tag;
  } catch {
    return tag;
  }
}

/** Active years of a band, or null when neither year is known. */
export function yearsText(
  beginYear: number | null | undefined,
  endYear: number | null | undefined,
): string | null {
  const begin = beginYear ?? null;
  const end = endYear ?? null;
  if (begin !== null && end !== null) return t("years.range", { begin, end });
  if (begin !== null) return t("years.from", { begin });
  if (end !== null) return t("years.until", { end });
  return null;
}
