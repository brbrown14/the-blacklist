import { useQuery } from "@tanstack/react-query";
import { useState, type FormEvent, type ReactElement } from "react";

import { ProblemError } from "@/shared/api/client";
import { fetchDisputeStatus, queryKeys } from "@/shared/api/public-queries";
import { t, type MessageKey } from "@/shared/i18n";
import { formatTimestampDate } from "@/shared/lib/dates";
import { ROBOTS_NONE, pageTitle } from "@/shared/lib/seo";
import { normaliseDisputeRef } from "@/shared/lib/validation";
import { BUTTON_CLASS, ErrorNotice, Loading, Notice, Page, PageHeading } from "@/shared/ui/basics";
import { Field, INPUT_CLASS } from "@/shared/ui/form";

import { useDocumentHead } from "../layout/useDocumentHead";
import { AppLink, useAppNavigate, useRouteParams } from "../nav";

const STATUS_KEYS: Record<string, MessageKey> = {
  open: "disputeStatus.open",
  investigating: "disputeStatus.investigating",
  upheld: "disputeStatus.upheld",
  partially_upheld: "disputeStatus.partiallyUpheld",
  rejected: "disputeStatus.rejected",
  closed: "disputeStatus.closed",
};

function LookupForm({ initial }: { initial: string }): ReactElement {
  const navigate = useAppNavigate();
  const [value, setValue] = useState(initial);
  const [error, setError] = useState<string | null>(null);
  const onSubmit = (event: FormEvent<HTMLFormElement>): void => {
    event.preventDefault();
    const ref = normaliseDisputeRef(value);
    if (ref === null) {
      setError(t("disputeStatus.refInvalid"));
      document.getElementById("dispute-ref")?.focus();
      return;
    }
    setError(null);
    navigate({ to: "/dispute/$ref", params: { ref } });
  };
  return (
    <form noValidate onSubmit={onSubmit}>
      <Field
        id="dispute-ref"
        label={t("disputeStatus.refLabel")}
        hint={t("disputeStatus.refHint")}
        error={error}
        required
      >
        {(control) => (
          <input
            {...control}
            type="text"
            autoComplete="off"
            autoCapitalize="characters"
            spellCheck={false}
            maxLength={24}
            value={value}
            onChange={(event) => setValue(event.target.value)}
            className={`${INPUT_CLASS} max-w-xs font-mono uppercase`}
          />
        )}
      </Field>
      <button type="submit" className={BUTTON_CLASS}>
        {t("disputeStatus.lookup")}
      </button>
    </form>
  );
}

/** `/dispute`: enter a reference to see the state of a dispute. */
export function DisputeLookupPage(): ReactElement {
  useDocumentHead({
    title: pageTitle(t("disputeStatus.title")),
    description: t("disputeStatus.metaDescription"),
    robots: ROBOTS_NONE,
    canonicalPath: null,
  });
  return (
    <Page narrow>
      <PageHeading lead={t("disputeStatus.lead")}>{t("disputeStatus.title")}</PageHeading>
      <LookupForm initial="" />
      <p className="mt-6 text-sm">
        <AppLink route={{ to: "/dispute/new" }}>{t("disputeStatus.newLink")}</AppLink>
      </p>
    </Page>
  );
}

/** `/dispute/$ref`: state, dates and, once closed, the resolution summary. */
export function DisputeStatusPage(): ReactElement {
  const raw = useRouteParams().ref ?? "";
  const ref = normaliseDisputeRef(raw);
  // The reference is a bearer secret and misses are rate-limited hard: no retries, no caching.
  const query = useQuery({
    queryKey: queryKeys.dispute(ref ?? ""),
    queryFn: ({ signal }) => fetchDisputeStatus(ref ?? "", signal),
    enabled: ref !== null,
    retry: false,
    staleTime: 0,
    gcTime: 0,
    refetchOnWindowFocus: false,
  });
  const status = query.data;

  useDocumentHead({
    title: pageTitle(t("disputeStatus.title")),
    description: t("disputeStatus.metaDescription"),
    robots: ROBOTS_NONE,
    canonicalPath: null,
  });

  const notFound = ref === null || (query.error instanceof ProblemError && query.error.isNotFound);
  const statusKey = status ? STATUS_KEYS[status.status] : undefined;

  return (
    <Page narrow>
      <PageHeading>{t("disputeStatus.title")}</PageHeading>
      {ref !== null && query.isPending ? <Loading /> : null}
      {notFound ? (
        <>
          <Notice tone="attention" role="alert" className="mb-6">
            <p>{t("disputeStatus.notFound")}</p>
          </Notice>
          <LookupForm initial={raw} />
        </>
      ) : null}
      {!notFound && query.isError ? (
        <ErrorNotice error={query.error} onRetry={() => void query.refetch()} />
      ) : null}
      {status ? (
        <>
          <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-2">
            <dt className="font-semibold">{t("disputeStatus.reference")}</dt>
            <dd className="font-mono">{status.public_ref}</dd>
            <dt className="font-semibold">{t("disputeStatus.state")}</dt>
            <dd>{statusKey ? t(statusKey) : status.status}</dd>
            <dt className="font-semibold">{t("disputeStatus.created")}</dt>
            <dd>{formatTimestampDate(status.created_at) ?? t("date.unknown")}</dd>
            <dt className="font-semibold">{t("disputeStatus.due")}</dt>
            <dd>{formatTimestampDate(status.sla_due_at) ?? t("date.unknown")}</dd>
            {status.resolved_at ? (
              <>
                <dt className="font-semibold">{t("disputeStatus.resolved")}</dt>
                <dd>{formatTimestampDate(status.resolved_at) ?? t("date.unknown")}</dd>
              </>
            ) : null}
          </dl>
          {status.resolution_summary ? (
            <section aria-labelledby="resolution-title" className="mt-6">
              <h2 id="resolution-title" className="mb-2 font-serif text-xl font-semibold">
                {t("disputeStatus.resolutionTitle")}
              </h2>
              <p className="leading-relaxed whitespace-pre-line">{status.resolution_summary}</p>
            </section>
          ) : null}
          <p className="mt-6 text-sm text-muted">{t("disputeStatus.process")}</p>
          <p className="mt-2 text-sm">
            <AppLink route={{ to: "/corrections" }}>{t("nav.correctionsLong")}</AppLink>
          </p>
        </>
      ) : null}
    </Page>
  );
}
