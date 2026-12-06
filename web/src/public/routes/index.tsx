import type { ReactElement } from "react";

import { formatNumber, t } from "@/shared/i18n";
import { formatTimestampDate } from "@/shared/lib/dates";
import { ROBOTS_INDEX, websiteJsonLd } from "@/shared/lib/seo";
import { SITE_NAME } from "@/shared/lib/site";
import { Page, Section } from "@/shared/ui/basics";
import { TierBadge } from "@/shared/ui/TierBadge";
import { TIERS_DESCENDING, wording } from "@/shared/wording";

import { SearchBox } from "../features/search/SearchBox";
import { useMeta } from "../hooks";
import { useDocumentHead } from "../layout/useDocumentHead";
import { AppLink, bandRoute, useAppNavigate } from "../nav";

/**
 * Home: search, what the site is and is not, the tier legend and coverage
 * statistics. Deliberately no list or ranking of bands by tier.
 */
export function HomePage(): ReactElement {
  const navigate = useAppNavigate();
  const meta = useMeta();
  const stats = meta.data?.stats;
  const origin = typeof window === "undefined" ? "" : window.location.origin;

  useDocumentHead({
    title: `${SITE_NAME} — ${t("home.titleTagline")}`,
    description: t("home.metaDescription"),
    robots: ROBOTS_INDEX,
    canonicalPath: "/",
    jsonLd: [websiteJsonLd(origin)],
  });

  return (
    <Page>
      <header className="mb-8 max-w-3xl">
        <h1 className="font-serif text-4xl font-semibold leading-tight">{SITE_NAME}</h1>
        <p className="mt-2 text-lg text-muted">{t("home.tagline")}</p>
      </header>

      <div className="max-w-3xl">
        <SearchBox
          label={t("home.searchLabel")}
          autoFocusDesktop
          onSubmitQuery={(q) => navigate({ to: "/search", search: { q } })}
          onSelectBand={(band) => navigate(bandRoute(band))}
        />
      </div>

      <Section id="about-this-site" title={t("home.whatTitle")} className="mt-10 max-w-3xl">
        <p className="mb-2 leading-relaxed">{t("home.what1")}</p>
        <p className="mb-2 leading-relaxed">{t("home.what2")}</p>
        <p className="leading-relaxed">{t("home.what3")}</p>
        <p className="mt-3 text-sm">
          <AppLink route={{ to: "/methodology" }}>{t("home.methodologyLink")}</AppLink>
        </p>
      </Section>

      <Section id="tier-legend" title={t("home.legendTitle")} className="mt-10">
        <p className="mb-4 max-w-3xl text-sm text-muted">{t("home.legendIntro")}</p>
        <dl className="grid gap-4 md:grid-cols-2">
          {TIERS_DESCENDING.map((tier) => (
            <div key={tier.tier} className="rounded-sm border border-line bg-panel p-4">
              <dt>
                <TierBadge state="published" tier={tier.tier} />
              </dt>
              <dd className="mt-2 text-sm leading-relaxed">{tier.meaning}</dd>
            </div>
          ))}
          <div className="rounded-sm border border-line bg-panel p-4">
            <dt>
              <TierBadge state="none" />
            </dt>
            <dd className="mt-2 text-sm leading-relaxed">{wording.states.none_meaning}</dd>
          </div>
          <div className="rounded-sm border border-line bg-panel p-4">
            <dt>
              <TierBadge state="pending" />
            </dt>
            <dd className="mt-2 text-sm leading-relaxed">{wording.states.pending_meaning}</dd>
          </div>
        </dl>
      </Section>

      <Section id="coverage-stats" title={t("home.statsTitle")} className="mt-10 max-w-3xl">
        {stats ? (
          <>
            <p className="text-lg">
              {t("home.statsLine", {
                analysed: formatNumber(stats.bands_analysed),
                total: formatNumber(stats.bands_in_scope),
              })}
            </p>
            <p className="mt-1 text-sm text-muted">
              {t("home.statsUpdated", {
                date: formatTimestampDate(stats.updated_at) ?? t("date.unknown"),
              })}
            </p>
          </>
        ) : meta.isError ? (
          <p className="text-sm text-muted">{t("home.statsUnavailable")}</p>
        ) : (
          <p role="status" className="text-sm text-muted">
            {t("state.loading")}
          </p>
        )}
        <p className="mt-3 text-sm text-muted">{t("home.statsNote")}</p>
      </Section>
    </Page>
  );
}
