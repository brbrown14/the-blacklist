import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useMemo, type ReactElement } from "react";

import { ProblemError } from "@/shared/api/client";
import { fetchHistory, queryKeys } from "@/shared/api/public-queries";
import type { Band, ClaimType } from "@/shared/api/types";
import { countryName, t, yearsText } from "@/shared/i18n";
import { numberCitations } from "@/shared/lib/citations";
import { list } from "@/shared/lib/misc";
import { bandJsonLd, bandPath, pageTitle, robotsForBand, type HeadSpec } from "@/shared/lib/seo";
import { ErrorNotice, Loading, Page, Section } from "@/shared/ui/basics";
import { disambiguationText } from "@/shared/ui/Disambiguation";
import { TabList, TabPanel, type TabItem } from "@/shared/ui/Tabs";
import { TierBadge, TierMeaning } from "@/shared/ui/TierBadge";

import { BandHeader } from "../features/band/BandHeader";
import {
  BandActions,
  CoveragePanel,
  MethodFooter,
  RequestAnalysis,
} from "../features/band/BandSections";
import { BasisList, RatingPanel, Summary } from "../features/band/RatingPanel";
import { TierHistory } from "../features/band/TierHistory";
import { EvidenceTimeline } from "../features/evidence/EvidenceTimeline";
import { Associations } from "../features/graph/Associations";
import { useBand, useMeta } from "../hooks";
import { NotFoundPage } from "../layout/RootLayout";
import { useDocumentHead } from "../layout/useDocumentHead";
import {
  AppLink,
  bandRoute,
  parseBandSearch,
  useAppNavigate,
  usePageSearch,
  useRouteParams,
  type BandSearch,
  type BandTab,
} from "../nav";

const TABS_ID = "band";

/** Title and description never carry the tier (seo-prerender.md). */
function bandHead(band: Band): HeadSpec {
  const paren = [countryName(band.country), yearsText(band.begin_year, band.end_year)]
    .filter((part): part is string => Boolean(part))
    .join(", ");
  const name = paren.length > 0 ? `${band.name} (${paren})` : band.name;
  const about = disambiguationText({
    country: band.country,
    beginYear: band.begin_year,
    endYear: band.end_year,
    descriptor: band.disambiguation,
  });
  const robots = robotsForBand(band);
  const neutral =
    band.analysis_state === "published" ? t("band.metaPublished") : t("band.metaUnpublished");
  const origin = window.location.origin;
  return {
    title: pageTitle(t("band.metaTitle", { name })),
    description: t("band.metaDescription", { name: band.name, about, neutral }),
    robots,
    canonicalPath: bandPath(band.id, band.slug),
    ogTitle: t("band.metaTitle", { name: band.name }),
    jsonLd: bandJsonLd(band, origin, t("nav.home")),
  };
}

function UnratedBand({ band }: { band: Band }): ReactElement {
  const state = band.analysis_state === "none" ? "none" : "pending";
  return (
    <section aria-labelledby="rating-title" className="rounded-sm border border-line bg-panel p-5">
      <h2 id="rating-title" className="sr-only">
        {t("band.ratingTitle")}
      </h2>
      <TierBadge state={state} size="lg" />
      <TierMeaning state={state} className="mt-3 max-w-3xl text-base leading-relaxed" />
      {state === "none" ? (
        <div className="mt-5 max-w-3xl">
          <RequestAnalysis band={band} label={t("actions.request")} />
          <p className="mt-4 text-sm">
            <AppLink route={{ to: "/tip/new", search: { band: band.id } }}>
              {t("actions.tip")}
            </AppLink>
          </p>
        </div>
      ) : null}
    </section>
  );
}

interface PublishedBandProps {
  band: Band;
  search: BandSearch;
  setSearch: (next: BandSearch, push?: boolean) => void;
}

function PublishedBand({ band, search, setSearch }: PublishedBandProps): ReactElement | null {
  const assessment = band.assessment ?? null;
  const meta = useMeta();
  const history = useQuery({
    queryKey: queryKeys.history(band.id),
    queryFn: ({ signal }) => fetchHistory(band.id, signal),
    staleTime: 300_000,
    refetchOnWindowFocus: false,
  });
  const historyItems = list(history.data?.items);

  const numbers = useMemo(() => {
    const further = list(assessment?.basis).flatMap((item) => list(item.claim_ids));
    return numberCitations(assessment?.summary ?? "", further);
  }, [assessment]);

  if (assessment === null) return null;

  const tabs: TabItem<BandTab>[] = [{ id: "evidence", label: t("tabs.evidence") }];
  // The history tab is hidden while there is only one entry (pages.md).
  if (historyItems.length > 1) tabs.push({ id: "history", label: t("tabs.history") });
  tabs.push({ id: "associations", label: t("tabs.associations") });
  tabs.push({ id: "coverage", label: t("tabs.coverage") });
  const requested = search.tab ?? "evidence";
  const active: BandTab = tabs.some((tab) => tab.id === requested) ? requested : "evidence";

  const openTab = (tab: BandTab): void => {
    setSearch({ ...search, tab: tab === "evidence" ? undefined : tab, claim: undefined });
  };
  const cite = (claimId: string): void => {
    setSearch({ depth: search.depth, claim: claimId }, true);
  };
  const openCoverage = (): void => {
    setSearch({ ...search, tab: "coverage", claim: undefined }, true);
    document.getElementById("band-tabs")?.scrollIntoView({ block: "start" });
  };

  return (
    <>
      <RatingPanel assessment={assessment} onOpenCoverage={openCoverage} />

      <Section id="summary" title={t("band.summaryTitle")}>
        <Summary summary={assessment.summary} numbers={numbers} onCite={cite} />
      </Section>

      <Section id="basis" title={t("band.basisTitle")}>
        <BasisList basis={assessment.basis} numbers={numbers} onCite={cite} />
      </Section>

      <section id="band-tabs" aria-label={t("tabs.label")} className="mt-10 scroll-mt-4">
        <TabList
          idPrefix={TABS_ID}
          label={t("tabs.label")}
          tabs={tabs}
          active={active}
          onChange={openTab}
        />
        <TabPanel idPrefix={TABS_ID} id={active}>
          <h2 className="sr-only">{tabs.find((tab) => tab.id === active)?.label}</h2>
          {active === "evidence" ? (
            <EvidenceTimeline
              bandId={band.id}
              meta={meta.data}
              claimCounts={assessment.claim_counts ?? {}}
              temporal={assessment.temporal}
              types={search.types ?? []}
              onTypesChange={(types: ClaimType[]) =>
                setSearch({
                  ...search,
                  types: types.length > 0 ? types : undefined,
                  claim: undefined,
                })
              }
              citationNumbers={numbers}
              focusClaimId={search.claim ?? null}
            />
          ) : null}
          {active === "history" ? <TierHistory items={historyItems} /> : null}
          {active === "associations" ? (
            <Associations
              bandId={band.id}
              depth={search.depth === 2 ? 2 : 1}
              onDepthChange={(depth) =>
                setSearch({ ...search, depth: depth === 2 ? 2 : undefined })
              }
            />
          ) : null}
          {active === "coverage" ? <CoveragePanel coverage={assessment.coverage} /> : null}
        </TabPanel>
      </section>

      <BandActions band={band} />
      <MethodFooter assessment={assessment} meta={meta.data} />
    </>
  );
}

/** Band page for `/band/$id/$slug` and `/band/$id`. The ID is authoritative. */
export function BandPage(): ReactElement {
  const params = useRouteParams();
  const id = params.id ?? "";
  const slug = params.slug ?? null;
  const search = usePageSearch(parseBandSearch);
  const navigate = useAppNavigate();
  const client = useQueryClient();
  const query = useBand(id.length > 0 ? id : null);
  const band = query.data;

  // Canonical URL: a merged band answers with its survivor, and the slug may be stale or missing.
  useEffect(() => {
    if (!band) return;
    if (band.id !== id || (band.slug || null) !== slug) {
      client.setQueryData(queryKeys.band(band.id), band);
      navigate(bandRoute(band, search), { replace: true, resetScroll: false });
    }
  }, [band, id, slug, search, navigate, client]);

  useDocumentHead(band ? bandHead(band) : null);

  if (query.isPending) {
    return (
      <Page>
        <Loading label={t("band.loading")} />
      </Page>
    );
  }
  if (query.isError || !band) {
    if (query.error instanceof ProblemError && query.error.isNotFound) {
      return <NotFoundPage />;
    }
    return (
      <Page>
        <h1 className="mb-4 font-serif text-3xl font-semibold">{t("band.errorTitle")}</h1>
        <ErrorNotice error={query.error} onRetry={() => void query.refetch()} />
      </Page>
    );
  }

  const setSearch = (next: BandSearch, push = false): void => {
    navigate(bandRoute(band, next), { replace: !push, resetScroll: false });
  };

  return (
    <Page>
      <article aria-labelledby="band-name">
        <BandHeader band={band} headingId="band-name" />
        {band.analysis_state === "published" && band.assessment ? (
          <PublishedBand band={band} search={search} setSearch={setSearch} />
        ) : (
          <UnratedBand band={band} />
        )}
      </article>
    </Page>
  );
}
