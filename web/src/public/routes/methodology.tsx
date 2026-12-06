import type { ReactElement } from "react";

import { formatList, t } from "@/shared/i18n";
import { methodologyAfterTiers, methodologyBeforeTiers } from "@/shared/i18n/content/en";
import { ROBOTS_INDEX, pageTitle } from "@/shared/lib/seo";
import { DEFAULT_EXCLUDED_SOURCES } from "@/shared/lib/validation";
import { Notice, Page, PageHeading } from "@/shared/ui/basics";
import { ContentSections } from "@/shared/ui/Content";
import { TierBadge } from "@/shared/ui/TierBadge";
import { TIERS_DESCENDING, WORDING_VERSION, fixed } from "@/shared/wording";

import { sourceName, useMeta } from "../hooks";
import { useDocumentHead } from "../layout/useDocumentHead";
import { AppLink } from "../nav";

/**
 * Methodology. The tier table is read from the wording contract so that the
 * page cannot drift from the system; the prose is the draft from
 * public-policies.md §1.
 */
export function MethodologyPage(): ReactElement {
  const meta = useMeta().data;
  const excluded = meta?.excluded_sources ?? DEFAULT_EXCLUDED_SOURCES;

  useDocumentHead({
    title: pageTitle(t("methodology.title")),
    description: t("methodology.metaDescription"),
    robots: ROBOTS_INDEX,
    canonicalPath: "/methodology",
  });

  return (
    <Page narrow>
      <PageHeading lead={t("methodology.lead")}>{t("methodology.title")}</PageHeading>
      <p className="mb-6 border-l-4 border-line-strong pl-3 text-sm text-muted">
        {t("content.draft")}
      </p>

      {meta?.method_status === "provisional" ? (
        <Notice tone="attention" role="note" className="mb-6">
          <p className="font-semibold">{t("methodology.provisionalTitle")}</p>
          <p className="mt-1">{fixed.provisional_method}</p>
        </Notice>
      ) : null}

      <ContentSections sections={methodologyBeforeTiers} contents={false} />

      <section aria-labelledby="tiers" className="mb-8">
        <h2 id="tiers" className="mb-3 font-serif text-xl font-semibold">
          {t("methodology.tiersTitle")}
        </h2>
        <p className="mb-4 leading-relaxed">{t("methodology.tiersIntro")}</p>
        <dl className="space-y-4">
          {TIERS_DESCENDING.map((tier) => (
            <div key={tier.tier} className="rounded-sm border border-line bg-panel p-4">
              <dt>
                <TierBadge state="published" tier={tier.tier} />
              </dt>
              <dd className="mt-2 leading-relaxed">{tier.meaning}</dd>
              <dd className="mt-1 text-sm text-muted">
                {tier.requires_review
                  ? t("methodology.publishReviewed")
                  : t("methodology.publishAutomatic")}
                {tier.tier === 4 ? ` ${t("methodology.publishTwoSources")}` : ""}
              </dd>
            </div>
          ))}
        </dl>
      </section>

      <ContentSections sections={methodologyAfterTiers} contents={false} />

      <section aria-labelledby="excluded" className="mb-8">
        <h2 id="excluded" className="mb-3 font-serif text-xl font-semibold">
          {t("methodology.excludedTitle")}
        </h2>
        <p className="leading-relaxed">
          {t("methodology.excludedBody", {
            sources: formatList(excluded.map((code) => sourceName(code))),
          })}
        </p>
      </section>

      <section aria-labelledby="versions" className="mb-8">
        <h2 id="versions" className="mb-3 font-serif text-xl font-semibold">
          {t("methodology.versionsTitle")}
        </h2>
        <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-sm">
          <dt>{t("methodology.versionMethodology")}</dt>
          <dd>{meta?.methodology_version ?? t("graph.none")}</dd>
          <dt>{t("methodology.versionWording")}</dt>
          <dd>{meta?.wording_version ?? WORDING_VERSION}</dd>
          <dt>{t("methodology.versionStatus")}</dt>
          <dd>
            {meta
              ? meta.method_status === "provisional"
                ? t("methodology.statusProvisional")
                : t("methodology.statusReviewed")
              : t("graph.none")}
          </dd>
        </dl>
        <p className="mt-3 text-sm text-muted">{t("methodology.versionsNote")}</p>
      </section>

      <p>
        <AppLink route={{ to: "/corrections" }}>{t("nav.correctionsLong")}</AppLink>
        {" · "}
        <AppLink route={{ to: "/privacy" }}>{t("nav.privacy")}</AppLink>
        {" · "}
        <AppLink route={{ to: "/about" }}>{t("nav.about")}</AppLink>
      </p>
    </Page>
  );
}
