import type { ReactElement } from "react";

import type { Band } from "@/shared/api/types";
import { countryName, t } from "@/shared/i18n";
import { list } from "@/shared/lib/misc";
import { ExternalLink, Notice } from "@/shared/ui/basics";
import { Disambiguation, disambiguationText } from "@/shared/ui/Disambiguation";
import { sameNameWarning } from "@/shared/wording";

import { sourceName } from "../../hooks";
import { AppLink, bandRoute } from "../../nav";

export interface BandHeaderProps {
  band: Band;
  /** Heading level content only; the page decides whether this is the `h1`. */
  headingId?: string;
}

/**
 * Name, disambiguation block, external profiles and the same-name warning.
 * Members are not listed (G-12); there are no logos or photos (W-11).
 */
export function BandHeader({ band, headingId }: BandHeaderProps): ReactElement {
  const sameName = list(band.same_name);
  const links = list(band.external_links);
  const aliases = list(band.aliases)
    .map((alias) => alias.alias)
    .filter((alias) => alias !== band.name);
  const about = disambiguationText({
    country: band.country,
    beginYear: band.begin_year,
    endYear: band.end_year,
    descriptor: band.disambiguation,
  });
  return (
    <header className="mb-6">
      <p className="text-sm font-semibold text-muted">{t("band.kicker")}</p>
      <h1 id={headingId} className="font-serif text-4xl font-semibold leading-tight" dir="auto">
        {band.name}
      </h1>
      <Disambiguation
        className="mt-2 text-base text-muted"
        aliases={aliases}
        country={band.country}
        beginYear={band.begin_year}
        endYear={band.end_year}
        descriptor={band.disambiguation}
      />
      {links.length > 0 ? (
        <p className="mt-2 text-sm text-muted">
          {t("band.externalProfiles")}{" "}
          {links.map((link, index) => (
            <span key={`${link.source}-${link.url}`}>
              {index > 0 ? " · " : ""}
              <ExternalLink href={link.url}>{sourceName(link.source)}</ExternalLink>
            </span>
          ))}
        </p>
      ) : null}
      {sameName.length > 0 ? (
        <Notice tone="attention" role="note" className="mt-4">
          <p className="font-semibold">{sameNameWarning(sameName.length, about)}</p>
          <p className="mt-2">{t("band.sameNameOthers")}</p>
          <ul className="mt-1 list-disc pl-5">
            {sameName.map((other) => (
              <li key={other.id}>
                <AppLink route={bandRoute({ id: other.id })}>
                  <span dir="auto">{other.name}</span>
                </AppLink>
                {" — "}
                {[other.disambiguation, countryName(other.country)]
                  .filter((part) => Boolean(part))
                  .join(" · ") || t("band.sameNameNoDetail")}
              </li>
            ))}
          </ul>
        </Notice>
      ) : null}
    </header>
  );
}
