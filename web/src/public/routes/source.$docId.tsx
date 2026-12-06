import { useQuery } from "@tanstack/react-query";
import type { ReactElement } from "react";

import { ProblemError } from "@/shared/api/client";
import { fetchSource, queryKeys } from "@/shared/api/public-queries";
import { languageName, t } from "@/shared/i18n";
import { formatTimestampDate } from "@/shared/lib/dates";
import { list } from "@/shared/lib/misc";
import { ROBOTS_NOINDEX_FOLLOW, pageTitle } from "@/shared/lib/seo";
import { CONTACT_EMAIL } from "@/shared/lib/site";
import { ErrorNotice, ExternalLink, Loading, Notice, Page, PageHeading } from "@/shared/ui/basics";

import { useBand } from "../hooks";
import { NotFoundPage } from "../layout/RootLayout";
import { useDocumentHead } from "../layout/useDocumentHead";
import { AppLink, bandRoute, parseSourceSearch, usePageSearch, useRouteParams } from "../nav";

/**
 * Source record: what we archived, when, its hash, and the cited excerpts
 * with the quote marked. The full archived page is not shown (ADR W-06).
 */
export function SourcePage(): ReactElement {
  const docId = useRouteParams().docId ?? "";
  const search = usePageSearch(parseSourceSearch);
  const query = useQuery({
    queryKey: queryKeys.source(docId),
    queryFn: ({ signal }) => fetchSource(docId, signal),
    enabled: docId.length > 0,
    staleTime: 3_600_000,
  });
  const band = useBand(search.band ?? null);
  const record = query.data;

  useDocumentHead({
    title: pageTitle(t("sourcePage.title")),
    description: t("sourcePage.metaDescription"),
    robots: ROBOTS_NOINDEX_FOLLOW,
    canonicalPath: null,
  });

  if (query.isPending) {
    return (
      <Page narrow>
        <Loading />
      </Page>
    );
  }
  if (query.isError || !record) {
    if (query.error instanceof ProblemError && query.error.isNotFound) return <NotFoundPage />;
    return (
      <Page narrow>
        <PageHeading>{t("sourcePage.title")}</PageHeading>
        <ErrorNotice error={query.error} onRetry={() => void query.refetch()} />
      </Page>
    );
  }

  const archived = formatTimestampDate(record.archived_at) ?? t("date.unknown");
  const published = formatTimestampDate(record.published_at);
  const language = languageName(record.language);
  return (
    <Page narrow>
      <PageHeading lead={record.domain}>
        <span dir="auto">{record.title ?? t("sourcePage.untitled")}</span>
      </PageHeading>
      {band.data ? (
        <p className="mb-4 text-sm">
          <AppLink route={bandRoute(band.data)}>
            {t("sourcePage.backToBand", { name: band.data.name })}
          </AppLink>
        </p>
      ) : null}

      <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-2 text-sm">
        <dt className="font-semibold">{t("sourcePage.url")}</dt>
        <dd className="break-all">
          <ExternalLink href={record.url}>{record.url}</ExternalLink>
        </dd>
        <dt className="font-semibold">{t("sourcePage.published")}</dt>
        <dd>{published ?? t("source.publishedUnknown")}</dd>
        <dt className="font-semibold">{t("sourcePage.archived")}</dt>
        <dd>{archived}</dd>
        {language ? (
          <>
            <dt className="font-semibold">{t("sourcePage.language")}</dt>
            <dd>{language}</dd>
          </>
        ) : null}
        <dt className="font-semibold">{t("sourcePage.hash")}</dt>
        <dd className="break-all font-mono text-xs">{record.content_sha256}</dd>
      </dl>

      <Notice tone="neutral" role="note" className="mt-5">
        <p>{t("sourcePage.statement", { date: archived })}</p>
        <p className="mt-1">
          {CONTACT_EMAIL
            ? t("sourcePage.inspect", { email: CONTACT_EMAIL })
            : t("sourcePage.inspectPending")}
        </p>
        {!record.still_latest ? <p className="mt-1">{t("sourcePage.changed")}</p> : null}
      </Notice>

      <section aria-labelledby="excerpts-title" className="mt-8">
        <h2 id="excerpts-title" className="mb-3 font-serif text-xl font-semibold">
          {t("sourcePage.excerptsTitle")}
        </h2>
        <p className="mb-4 text-sm text-muted">{t("sourcePage.excerptsNote")}</p>
        <ol className="space-y-4">
          {list(record.excerpts).map((excerpt) => (
            <li
              key={excerpt.claim_id}
              aria-current={search.claim === excerpt.claim_id ? "true" : undefined}
              className={[
                "rounded-sm bg-panel p-4",
                search.claim === excerpt.claim_id
                  ? "border-2 border-ink"
                  : "border border-line",
              ].join(" ")}
            >
              {excerpt.heading_path ? (
                <p className="mb-2 text-xs text-muted" dir="auto">
                  {t("sourcePage.section", { path: excerpt.heading_path })}
                </p>
              ) : null}
              <p
                lang={record.language ?? undefined}
                dir="auto"
                className="font-serif leading-relaxed whitespace-pre-line"
              >
                <span className="text-muted">{excerpt.before}</span>
                <mark>{excerpt.quote}</mark>
                <span className="text-muted">{excerpt.after}</span>
              </p>
            </li>
          ))}
        </ol>
      </section>
    </Page>
  );
}
