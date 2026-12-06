import { useInfiniteQuery } from "@tanstack/react-query";
import { useEffect, useRef, type ReactElement } from "react";

import { fetchEvidence, queryKeys } from "@/shared/api/public-queries";
import type { ClaimType, EvidenceItem, Meta, Temporal } from "@/shared/api/types";
import { t, tn, type MessageKey } from "@/shared/i18n";
import { claimAnchorId } from "@/shared/lib/citations";
import { yearOf } from "@/shared/lib/dates";
import { list, prefersReducedMotion } from "@/shared/lib/misc";
import { BUTTON_SECONDARY_CLASS, ErrorNotice, Loading, Notice } from "@/shared/ui/basics";
import { EffectiveDate, Quote, SourceLine } from "@/shared/ui/evidence";
import { CHECK_CLASS } from "@/shared/ui/form";
import { dormancyNote, fixed } from "@/shared/wording";

import { claimTypeLabel } from "../../hooks";
import { AppLink } from "../../nav";

const ROLE_KEYS: Record<string, MessageKey> = {
  decisive: "evidence.role.decisive",
  supporting: "evidence.role.supporting",
  context: "evidence.role.context",
};

const POLARITY_KEYS: Record<string, MessageKey> = {
  supports: "evidence.polarity.supports",
  refutes: "evidence.polarity.refutes",
  neutral: "evidence.polarity.neutral",
};

export interface ClaimCardProps {
  item: EvidenceItem;
  bandId: string;
  meta: Meta | undefined;
  /** Citation number used in the summary, if the claim is cited there. */
  citationNumber?: number;
  /** True for the item a citation link pointed at. */
  highlighted: boolean;
}

/**
 * One evidence item: quote, labelled machine translation, claim type, dated
 * with the kind of date, source line, and a link to dispute this claim.
 * Supporting and refuting items use the same card; an allegation that is
 * only reported (`accusation_only`) is labelled as such and drawn with a
 * dashed border.
 */
export function ClaimCard({
  item,
  bandId,
  meta,
  citationNumber,
  highlighted,
}: ClaimCardProps): ReactElement {
  const allegation = item.claim_type === "accusation_only";
  const roleKey = ROLE_KEYS[item.role];
  const polarityKey = POLARITY_KEYS[item.polarity];
  return (
    <article
      id={claimAnchorId(item.claim_id)}
      tabIndex={-1}
      aria-current={highlighted ? "true" : undefined}
      className={[
        "scroll-mt-4 rounded-sm bg-panel p-4",
        allegation ? "border-2 border-dashed border-line-strong" : "border border-line",
        highlighted ? "outline-3 outline-offset-2 outline-focus" : "",
      ].join(" ")}
    >
      <header className="mb-3 flex flex-wrap items-baseline gap-x-3 gap-y-1 text-sm">
        {citationNumber !== undefined ? (
          <span className="font-semibold">{t("citation.label", { number: citationNumber })}</span>
        ) : null}
        <h3 className="text-base font-semibold">
          {allegation
            ? t("evidence.allegation", { source: item.source.domain })
            : claimTypeLabel(meta, item.claim_type)}
        </h3>
        <EffectiveDate
          date={item.effective_date}
          precision={item.effective_precision}
          source={item.effective_source}
          className="text-muted"
        />
      </header>

      <Quote
        text={item.quote}
        lang={item.quote_lang}
        translation={item.translation}
        translationModel={item.translation_model}
      />

      <ul className="mt-3 flex flex-wrap gap-x-4 gap-y-1 text-sm text-muted">
        {polarityKey ? <li>{t(polarityKey)}</li> : null}
        {roleKey ? <li>{t(roleKey)}</li> : null}
        {item.attributed_to ? (
          <li>{t("evidence.attributedTo", { name: item.attributed_to })}</li>
        ) : null}
        {item.related_entity ? (
          <li>
            {item.related_entity.kind === "band" ? (
              <>
                {t("evidence.relatedPrefix")}{" "}
                <AppLink route={{ to: "/band/$id", params: { id: item.related_entity.id } }}>
                  <span dir="auto">{item.related_entity.name}</span>
                </AppLink>
              </>
            ) : (
              t("evidence.related", { name: item.related_entity.name })
            )}
          </li>
        ) : null}
        {item.human_reviewed ? <li>{fixed.reviewed_mark}</li> : null}
      </ul>

      <div className="mt-3 border-t border-line pt-3">
        <SourceLine
          source={item.source}
          archiveLink={(label) => (
            <AppLink
              route={{
                to: "/source/$docId",
                params: { docId: item.source.doc_id },
                search: { band: bandId, claim: item.claim_id },
              }}
            >
              {label}
            </AppLink>
          )}
        />
        <p className="mt-2 text-sm">
          <AppLink route={{ to: "/dispute/new", search: { band: bandId, claim: item.claim_id } }}>
            {t("evidence.disputeClaim")}
          </AppLink>
        </p>
      </div>
    </article>
  );
}

export interface EvidenceTimelineProps {
  bandId: string;
  meta: Meta | undefined;
  /** Count of cited claims per type, for the filter. */
  claimCounts: Readonly<Record<string, number>>;
  temporal: Temporal | null | undefined;
  types: readonly ClaimType[];
  onTypesChange: (types: ClaimType[]) => void;
  citationNumbers: ReadonlyMap<string, number>;
  /** Claim to bring into view and focus. */
  focusClaimId: string | null;
}

/**
 * The cited claims of the published assessment, in the API's order (role,
 * then effective date), with a filter by claim type and a "show more"
 * button. Supporting and refuting evidence share one list.
 */
export function EvidenceTimeline({
  bandId,
  meta,
  claimCounts,
  temporal,
  types,
  onTypesChange,
  citationNumbers,
  focusClaimId,
}: EvidenceTimelineProps): ReactElement {
  const query = useInfiniteQuery({
    queryKey: queryKeys.evidence(bandId, types),
    queryFn: ({ pageParam, signal }) =>
      fetchEvidence({ id: bandId, types, cursor: pageParam }, signal),
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.next_cursor ?? undefined,
    refetchOnWindowFocus: false,
  });

  const items: EvidenceItem[] = [];
  for (const page of list(query.data?.pages)) {
    for (const item of list(page.items)) items.push(item);
  }

  const { hasNextPage, isFetchingNextPage, fetchNextPage } = query;
  const loadedCount = items.length;
  const focusedRef = useRef<string | null>(null);

  // Bring a cited claim into view; load further pages until it is found.
  useEffect(() => {
    if (focusClaimId === null) {
      focusedRef.current = null;
      return;
    }
    if (focusedRef.current === focusClaimId) return;
    const element = document.getElementById(claimAnchorId(focusClaimId));
    if (element) {
      focusedRef.current = focusClaimId;
      element.scrollIntoView({
        block: "center",
        behavior: prefersReducedMotion() ? "auto" : "smooth",
      });
      element.focus({ preventScroll: true });
    } else if (hasNextPage && !isFetchingNextPage) {
      void fetchNextPage();
    }
  }, [focusClaimId, loadedCount, hasNextPage, isFetchingNextPage, fetchNextPage]);

  const filterTypes = Object.keys(claimCounts)
    .filter((type) => (claimCounts[type] ?? 0) > 0)
    .sort();

  const toggle = (type: string, checked: boolean): void => {
    const next = new Set<string>(types);
    if (checked) next.add(type);
    else next.delete(type);
    onTypesChange(filterTypes.filter((entry) => next.has(entry)) as ClaimType[]);
  };

  const dormantYear =
    temporal && temporal.dormant && typeof temporal.latest_support_year === "number"
      ? temporal.latest_support_year
      : null;
  const dormantIndex =
    dormantYear === null
      ? -1
      : items.findIndex(
          (item) => item.polarity === "supports" && yearOf(item.effective_date) === dormantYear,
        );
  const dormancy =
    dormantYear === null ? null : (
      <Notice tone="neutral" role="note">
        <p>{dormancyNote(dormantYear, temporal?.members_departed === true)}</p>
      </Notice>
    );

  return (
    <div>
      {filterTypes.length > 1 ? (
        <fieldset className="mb-5 rounded-sm border border-line p-3">
          <legend className="px-1 text-sm font-semibold">{t("evidence.filterLegend")}</legend>
          <p className="mb-2 text-sm text-muted">{t("evidence.filterHint")}</p>
          <ul className="flex flex-wrap gap-x-5 gap-y-2">
            {filterTypes.map((type) => {
              const id = `filter-${type}`;
              return (
                <li key={type} className="flex items-start gap-2 text-sm">
                  <input
                    id={id}
                    type="checkbox"
                    className={CHECK_CLASS}
                    checked={types.includes(type as ClaimType)}
                    onChange={(event) => toggle(type, event.target.checked)}
                  />
                  <label htmlFor={id}>
                    {t("evidence.filterOption", {
                      label: claimTypeLabel(meta, type),
                      count: claimCounts[type] ?? 0,
                    })}
                  </label>
                </li>
              );
            })}
          </ul>
        </fieldset>
      ) : null}

      {query.isPending ? <Loading label={t("evidence.loading")} /> : null}
      {query.isError ? (
        <ErrorNotice error={query.error} onRetry={() => void query.refetch()} />
      ) : null}

      {query.isSuccess ? (
        <>
          <p role="status" className="mb-3 text-sm text-muted">
            {tn(items.length, "evidence.countOne", "evidence.countOther")}
            {hasNextPage ? ` ${t("evidence.moreAvailable")}` : ""}
          </p>
          {items.length === 0 ? <p>{t("evidence.empty")}</p> : null}
          {dormancy !== null && dormantIndex < 0 ? <div className="mb-4">{dormancy}</div> : null}
          <ol className="space-y-4">
            {items.map((item, index) => (
              <li key={item.claim_id}>
                {index === dormantIndex && dormancy !== null ? (
                  <div className="mb-4">{dormancy}</div>
                ) : null}
                <ClaimCard
                  item={item}
                  bandId={bandId}
                  meta={meta}
                  citationNumber={citationNumbers.get(item.claim_id)}
                  highlighted={focusClaimId === item.claim_id}
                />
              </li>
            ))}
          </ol>
          {hasNextPage ? (
            <p className="mt-5">
              <button
                type="button"
                className={BUTTON_SECONDARY_CLASS}
                disabled={isFetchingNextPage}
                onClick={() => void fetchNextPage()}
              >
                {isFetchingNextPage ? t("state.loading") : t("evidence.loadMore")}
              </button>
            </p>
          ) : null}
        </>
      ) : null}
    </div>
  );
}
