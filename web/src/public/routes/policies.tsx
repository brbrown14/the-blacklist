/**
 * Static policy pages: about, privacy, corrections (with the transparency
 * log), takedown criteria, crawler information. Texts are the drafts from
 * docs/08-ops-legal-trust/public-policies.md, kept as translatable content.
 */
import { useQuery } from "@tanstack/react-query";
import type { ReactElement } from "react";

import { t, type MessageKey } from "@/shared/i18n";
import {
  aboutSections,
  correctionsSections,
  crawlerSections,
  privacySections,
  takedownSections,
} from "@/shared/i18n/content/en";
import { formatTimestampDate } from "@/shared/lib/dates";
import { humanise } from "@/shared/lib/misc";
import { ROBOTS_INDEX, pageTitle } from "@/shared/lib/seo";
import { CONTACT_EMAIL } from "@/shared/lib/site";
import { Loading, Page, PageHeading } from "@/shared/ui/basics";
import { ContentSections, type ContentSection } from "@/shared/ui/Content";
import { isKnownTier, tierLabel } from "@/shared/wording";

import { useDocumentHead } from "../layout/useDocumentHead";
import { AppLink } from "../nav";

interface StaticPageProps {
  titleKey: MessageKey;
  descriptionKey: MessageKey;
  path: string;
  sections: readonly ContentSection[];
  children?: ReactElement | null;
}

function ContactLine(): ReactElement {
  return (
    <p className="mb-6">
      {CONTACT_EMAIL ? t("content.contact", { email: CONTACT_EMAIL }) : t("content.contactPending")}
    </p>
  );
}

function StaticPage({
  titleKey,
  descriptionKey,
  path,
  sections,
  children,
}: StaticPageProps): ReactElement {
  useDocumentHead({
    title: pageTitle(t(titleKey)),
    description: t(descriptionKey),
    robots: ROBOTS_INDEX,
    canonicalPath: path,
  });
  return (
    <Page narrow>
      <PageHeading>{t(titleKey)}</PageHeading>
      <p className="mb-6 border-l-4 border-line-strong pl-3 text-sm text-muted">
        {t("content.draft")}
      </p>
      <ContactLine />
      <ContentSections sections={sections} />
      {children}
    </Page>
  );
}

export function AboutPage(): ReactElement {
  return (
    <StaticPage
      titleKey="about.title"
      descriptionKey="about.metaDescription"
      path="/about"
      sections={aboutSections}
    />
  );
}

export function PrivacyPage(): ReactElement {
  return (
    <StaticPage
      titleKey="privacy.title"
      descriptionKey="privacy.metaDescription"
      path="/privacy"
      sections={privacySections}
    />
  );
}

export function TakedownPage(): ReactElement {
  return (
    <StaticPage
      titleKey="takedown.title"
      descriptionKey="takedown.metaDescription"
      path="/takedown"
      sections={takedownSections}
    />
  );
}

export function CrawlerPage(): ReactElement {
  return (
    <StaticPage
      titleKey="crawler.title"
      descriptionKey="crawler.metaDescription"
      path="/crawler"
      sections={crawlerSections}
    />
  );
}

// ---------------------------------------------------------------------------
// Transparency log
// ---------------------------------------------------------------------------

/** Location of the reviewed report file written by `bb-cli report transparency`. */
const TRANSPARENCY_URL = "/data/transparency.json";

interface RatingChange {
  date: string;
  bandId: string | null;
  bandName: string;
  fromTier: number | null;
  toTier: number | null;
  reason: string;
}

interface TransparencyReport {
  month: string;
  counts: [string, number][];
  changes: RatingChange[];
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function numberOrNull(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

/** Tolerant reader: unknown fields are ignored, malformed entries dropped. */
export function parseTransparency(json: unknown): TransparencyReport[] {
  if (!isRecord(json) || !Array.isArray(json.reports)) return [];
  const reports: TransparencyReport[] = [];
  for (const entry of json.reports as unknown[]) {
    if (!isRecord(entry) || typeof entry.month !== "string") continue;
    const counts: [string, number][] = [];
    if (isRecord(entry.counts)) {
      for (const [name, value] of Object.entries(entry.counts)) {
        const count = numberOrNull(value);
        if (count !== null) counts.push([name, count]);
      }
    }
    const changes: RatingChange[] = [];
    if (Array.isArray(entry.changes)) {
      for (const change of entry.changes as unknown[]) {
        if (!isRecord(change) || typeof change.band_name !== "string") continue;
        changes.push({
          date: typeof change.date === "string" ? change.date : "",
          bandId: typeof change.band_id === "string" ? change.band_id : null,
          bandName: change.band_name,
          fromTier: numberOrNull(change.from_tier),
          toTier: numberOrNull(change.to_tier),
          reason: typeof change.reason === "string" ? change.reason : "",
        });
      }
    }
    reports.push({ month: entry.month, counts, changes });
  }
  return reports.sort((a, b) => b.month.localeCompare(a.month));
}

async function fetchTransparency(signal: AbortSignal): Promise<TransparencyReport[]> {
  const response = await fetch(TRANSPARENCY_URL, {
    signal,
    headers: { Accept: "application/json" },
  });
  if (!response.ok) return [];
  const type = response.headers.get("Content-Type") ?? "";
  if (!type.includes("json")) return [];
  return parseTransparency((await response.json()) as unknown);
}

function tierText(tier: number | null): string {
  return isKnownTier(tier) ? tierLabel(tier) : t("transparency.noRating");
}

function TransparencyLog(): ReactElement {
  const query = useQuery({
    queryKey: ["transparency"],
    queryFn: ({ signal }) => fetchTransparency(signal),
    staleTime: 3_600_000,
    retry: false,
  });
  const reports = query.data ?? [];
  const cell = "border-b border-line px-2 py-1.5 align-top";
  const head = "border-b-2 border-line-strong px-2 py-1.5";
  return (
    <section aria-labelledby="transparency-log" className="mb-8">
      <h2 id="transparency-log" className="mb-3 font-serif text-xl font-semibold">
        {t("transparency.title")}
      </h2>
      <p className="mb-4 leading-relaxed">{t("transparency.intro")}</p>
      {query.isPending ? <Loading /> : null}
      {!query.isPending && reports.length === 0 ? <p>{t("transparency.empty")}</p> : null}
      {reports.map((report) => (
        <section key={report.month} aria-labelledby={`report-${report.month}`} className="mb-6">
          <h3 id={`report-${report.month}`} className="mb-2 text-base font-semibold">
            {t("transparency.month", { month: report.month })}
          </h3>
          {report.counts.length > 0 ? (
            <dl className="mb-3 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-sm">
              {report.counts.map(([name, count]) => (
                <div key={name} className="contents">
                  <dt>{humanise(name)}</dt>
                  <dd>{count}</dd>
                </div>
              ))}
            </dl>
          ) : null}
          {report.changes.length > 0 ? (
            <div className="overflow-x-auto">
              <table className="w-full border-collapse text-left text-sm">
                <caption className="mb-1 text-left font-semibold">
                  {t("transparency.changesCaption")}
                </caption>
                <thead>
                  <tr>
                    <th scope="col" className={head}>
                      {t("transparency.colDate")}
                    </th>
                    <th scope="col" className={head}>
                      {t("transparency.colBand")}
                    </th>
                    <th scope="col" className={head}>
                      {t("transparency.colChange")}
                    </th>
                    <th scope="col" className={head}>
                      {t("transparency.colReason")}
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {report.changes.map((change, index) => (
                    <tr key={index}>
                      <td className={cell}>{formatTimestampDate(change.date) ?? change.date}</td>
                      <td className={cell} dir="auto">
                        {change.bandId ? (
                          <AppLink route={{ to: "/band/$id", params: { id: change.bandId } }}>
                            {change.bandName}
                          </AppLink>
                        ) : (
                          change.bandName
                        )}
                      </td>
                      <td className={cell}>
                        {t("transparency.change", {
                          from: tierText(change.fromTier),
                          to: tierText(change.toTier),
                        })}
                      </td>
                      <td className={cell}>{humanise(change.reason)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <p className="text-sm text-muted">{t("transparency.noChanges")}</p>
          )}
        </section>
      ))}
    </section>
  );
}

export function CorrectionsPage(): ReactElement {
  return (
    <StaticPage
      titleKey="corrections.title"
      descriptionKey="corrections.metaDescription"
      path="/corrections"
      sections={correctionsSections}
    >
      <TransparencyLog />
    </StaticPage>
  );
}
