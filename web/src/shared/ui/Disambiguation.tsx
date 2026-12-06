import type { ReactElement } from "react";

import { countryName, formatList, t, yearsText } from "../i18n";

/** Aliases shown before the list is cut to "+n" (pages.md, disambiguation block). */
export const MAX_ALIASES_SHOWN = 3;

export interface DisambiguationProps {
  /** Alias names other than the canonical name. */
  aliases?: readonly string[];
  /** ISO 3166-1 alpha-2. */
  country?: string | null;
  beginYear?: number | null;
  endYear?: number | null;
  /** Genre and descriptor (`entity.disambiguation`); omitted when empty. */
  descriptor?: string | null;
  /** The alias a search hit matched on, when it was not the canonical name. */
  matchedAlias?: string | null;
  className?: string;
}

/** One line of text that tells this band apart from others with the same name. */
export function disambiguationText(props: {
  country?: string | null;
  beginYear?: number | null;
  endYear?: number | null;
  descriptor?: string | null;
}): string {
  const parts: string[] = [];
  if (props.descriptor) parts.push(props.descriptor);
  parts.push(countryName(props.country) ?? t("disambiguation.countryUnknown"));
  parts.push(yearsText(props.beginYear, props.endYear) ?? t("disambiguation.yearsUnknown"));
  return parts.join(" · ");
}

export function aliasesText(aliases: readonly string[]): string | null {
  const unique = Array.from(new Set(aliases.filter((alias) => alias.trim().length > 0)));
  if (unique.length === 0) return null;
  const shown = unique.slice(0, MAX_ALIASES_SHOWN);
  const more = unique.length - shown.length;
  const names = formatList(shown);
  return more > 0
    ? t("disambiguation.aliasesMore", { names, more })
    : t("disambiguation.aliases", { names });
}

/**
 * The disambiguation block: country, active years, genre and descriptor,
 * aliases. Shown at the top of the band page, in every search row and in the
 * dispute form. Members are never listed here (G-12).
 */
export function Disambiguation({
  aliases,
  country,
  beginYear,
  endYear,
  descriptor,
  matchedAlias,
  className,
}: DisambiguationProps): ReactElement {
  const aliasLine = aliases ? aliasesText(aliases) : null;
  return (
    <div className={className ?? "text-sm text-muted"}>
      <ul className="flex flex-wrap gap-x-2 gap-y-0.5">
        {descriptor ? (
          <li className="text-ink" dir="auto">
            {descriptor}
          </li>
        ) : null}
        <li>{countryName(country) ?? t("disambiguation.countryUnknown")}</li>
        <li>{yearsText(beginYear, endYear) ?? t("disambiguation.yearsUnknown")}</li>
      </ul>
      {aliasLine ? <p className="mt-0.5">{aliasLine}</p> : null}
      {matchedAlias ? (
        <p className="mt-0.5">{t("disambiguation.matchedAlias", { alias: matchedAlias })}</p>
      ) : null}
    </div>
  );
}
