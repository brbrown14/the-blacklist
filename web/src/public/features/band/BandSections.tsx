/** Coverage tab, actions (with the request-analysis flow) and the method footer. */
import { useQueryClient } from "@tanstack/react-query";
import { useState, type ReactElement } from "react";

import { queryKeys, requestAnalysis } from "@/shared/api/public-queries";
import type { Assessment, Band, Coverage, Meta } from "@/shared/api/types";
import { formatList, formatNumber, languageName, t } from "@/shared/i18n";
import { daysSince, formatTimestampDate } from "@/shared/lib/dates";
import { list } from "@/shared/lib/misc";
import { REANALYSIS_MIN_AGE_DAYS } from "@/shared/lib/site";
import { BUTTON_CLASS, BUTTON_SECONDARY_CLASS, ErrorNotice, Notice } from "@/shared/ui/basics";
import { fixed } from "@/shared/wording";

import { sourceName } from "../../hooks";
import { AppLink } from "../../nav";
import { ContactAlternative, PowStatus } from "../forms/shared";
import { useChallenge, withChallenge } from "../forms/useChallenge";

export function CoveragePanel({ coverage }: { coverage: Coverage }): ReactElement {
  const checked = list(coverage.sources_checked);
  const notChecked = list(coverage.sources_not_checked);
  const head = "border-b-2 border-line-strong px-2 py-1.5";
  const cell = "border-b border-line px-2 py-1.5 align-top";
  return (
    <div className="max-w-3xl">
      <p className="mb-4">
        {t("coverage.summary", {
          documents: formatNumber(coverage.documents_total),
          date: formatTimestampDate(coverage.analysed_at) ?? t("date.unknown"),
        })}
      </p>
      <div className="overflow-x-auto">
        <table className="w-full border-collapse text-left text-sm">
          <caption className="mb-2 text-left font-semibold">{t("coverage.checkedCaption")}</caption>
          <thead>
            <tr>
              <th scope="col" className={head}>
                {t("coverage.colSource")}
              </th>
              <th scope="col" className={head}>
                {t("coverage.colDocuments")}
              </th>
              <th scope="col" className={head}>
                {t("coverage.colLanguages")}
              </th>
              <th scope="col" className={head}>
                {t("coverage.colLastFetched")}
              </th>
            </tr>
          </thead>
          <tbody>
            {checked.map((entry) => (
              <tr key={entry.source}>
                <th scope="row" className={`${cell} font-semibold`}>
                  {sourceName(entry.source)}
                </th>
                <td className={cell}>{formatNumber(entry.documents)}</td>
                <td className={cell}>
                  {list(entry.languages).length > 0
                    ? formatList(list(entry.languages).map((tag) => languageName(tag) ?? tag))
                    : t("graph.none")}
                </td>
                <td className={cell}>
                  {formatTimestampDate(entry.last_fetched_at) ?? t("date.unknown")}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <h3 className="mb-1 mt-6 text-base font-semibold">{t("coverage.notCheckedTitle")}</h3>
      {notChecked.length > 0 ? (
        <ul className="list-disc pl-6">
          {notChecked.map((code) => (
            <li key={code}>{sourceName(code)}</li>
          ))}
        </ul>
      ) : (
        <p className="text-sm text-muted">{t("coverage.notCheckedEmpty")}</p>
      )}
      <p className="mt-4 text-sm text-muted">{t("coverage.limits")}</p>
    </div>
  );
}

export interface RequestAnalysisProps {
  band: Band;
  /** Button text: first analysis or re-analysis. */
  label: string;
}

/**
 * "Request analysis": solves the proof-of-work challenge in the background,
 * then posts. The server answers with one fixed message whatever happened
 * internally (W-01); that message is shown as is.
 */
export function RequestAnalysis({ band, label }: RequestAnalysisProps): ReactElement {
  const challenge = useChallenge();
  const client = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<unknown>(null);

  const submit = async (): Promise<void> => {
    setBusy(true);
    setError(null);
    try {
      const result = await withChallenge(challenge, (token) => requestAnalysis(band.id, token));
      setMessage(result.message);
      if (band.analysis_state === "none" && result.analysis_state === "pending") {
        client.setQueryData<Band>(queryKeys.band(band.id), (current) =>
          current ? { ...current, analysis_state: "pending" } : current,
        );
      }
    } catch (cause) {
      setError(cause);
    } finally {
      setBusy(false);
    }
  };

  if (message !== null) {
    return (
      <Notice tone="info" role="status">
        <p>{message}</p>
      </Notice>
    );
  }
  return (
    <div>
      <button
        type="button"
        className={BUTTON_CLASS}
        disabled={busy}
        onFocus={challenge.prepare}
        onPointerEnter={challenge.prepare}
        onClick={() => void submit()}
      >
        {busy ? t("request.busy") : label}
      </button>
      <p className="mt-2 text-sm text-muted">{t("request.note")}</p>
      <PowStatus status={challenge.status} waiting={busy} />
      {error !== null ? <ErrorNotice error={error} className="mt-2" /> : null}
    </div>
  );
}

export function BandActions({ band }: { band: Band }): ReactElement {
  const assessment = band.assessment ?? null;
  const age = assessment ? daysSince(assessment.published_at) : null;
  const canReanalyse = assessment !== null && age !== null && age >= REANALYSIS_MIN_AGE_DAYS;
  return (
    <section aria-labelledby="actions-title" className="mt-10 border-t border-line pt-6">
      <h2 id="actions-title" className="mb-3 font-serif text-xl font-semibold">
        {t("actions.title")}
      </h2>
      <ul className="flex flex-wrap gap-3">
        {assessment ? (
          <li>
            <AppLink
              route={{ to: "/dispute/new", search: { band: band.id } }}
              className={BUTTON_SECONDARY_CLASS}
            >
              {t("actions.dispute")}
            </AppLink>
          </li>
        ) : null}
        <li>
          <AppLink
            route={{ to: "/tip/new", search: { band: band.id } }}
            className={BUTTON_SECONDARY_CLASS}
          >
            {t("actions.tip")}
          </AppLink>
        </li>
      </ul>
      {canReanalyse ? (
        <div className="mt-5 max-w-3xl">
          <RequestAnalysis band={band} label={t("actions.reanalyse")} />
        </div>
      ) : null}
      <noscript>
        <ContactAlternative />
      </noscript>
    </section>
  );
}

export interface MethodFooterProps {
  assessment: Assessment;
  meta: Meta | undefined;
}

/** Version stamps of the run behind this rating, and the provisional notice while it applies. */
export function MethodFooter({ assessment, meta }: MethodFooterProps): ReactElement {
  const versions = assessment.versions;
  const models = Object.entries(versions.models ?? {}).sort(([a], [b]) => a.localeCompare(b));
  const translation = versions.models?.s6;
  return (
    <footer className="mt-10 border-t border-line pt-6 text-sm text-muted">
      <h2 className="mb-2 text-base font-semibold text-ink">{t("method.title")}</h2>
      {meta?.method_status === "provisional" ? (
        <p className="mb-3 max-w-3xl text-ink">{fixed.provisional_method}</p>
      ) : null}
      <dl className="grid max-w-3xl grid-cols-[auto_1fr] gap-x-4 gap-y-1">
        <dt>{t("method.ruleset")}</dt>
        <dd>{versions.ruleset}</dd>
        <dt>{t("method.scorer")}</dt>
        <dd className="break-all font-mono text-xs">{versions.scorer}</dd>
        <dt>{t("method.models")}</dt>
        <dd className="break-all font-mono text-xs">
          {models.length > 0 ? models.map(([, version]) => version).join(", ") : t("graph.none")}
        </dd>
        {translation ? (
          <>
            <dt>{t("method.translation")}</dt>
            <dd className="break-all font-mono text-xs">{translation}</dd>
          </>
        ) : null}
        <dt>{t("method.summary")}</dt>
        <dd className="break-all font-mono text-xs">{versions.summary}</dd>
      </dl>
      <p className="mt-3">
        <AppLink route={{ to: "/methodology" }}>{t("method.link")}</AppLink>
      </p>
    </footer>
  );
}
