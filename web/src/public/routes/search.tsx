import { useInfiniteQuery } from "@tanstack/react-query";
import { useState, type FormEvent, type ReactElement } from "react";

import { queryKeys, searchBands } from "@/shared/api/public-queries";
import type { BandSearchItem } from "@/shared/api/types";
import { countryName, t, tn } from "@/shared/i18n";
import { list } from "@/shared/lib/misc";
import { ROBOTS_NONE, pageTitle } from "@/shared/lib/seo";
import { isSearchableQuery, normaliseCountry } from "@/shared/lib/validation";
import {
  BUTTON_SECONDARY_CLASS,
  ErrorNotice,
  Loading,
  Page,
  PageHeading,
} from "@/shared/ui/basics";
import { Disambiguation } from "@/shared/ui/Disambiguation";
import { INPUT_CLASS } from "@/shared/ui/form";
import { TierBadge } from "@/shared/ui/TierBadge";

import { SearchBox } from "../features/search/SearchBox";
import { useDocumentHead } from "../layout/useDocumentHead";
import { AppLink, bandRoute, parseSearchPageSearch, useAppNavigate, usePageSearch } from "../nav";

export interface ResultGroup {
  /** Shared name when several results carry it, else null. */
  sharedName: string | null;
  items: BandSearchItem[];
}

/**
 * Groups results that share a name, keeping the API's order (by first
 * appearance). Search never orders or filters by tier (W-08).
 */
export function groupSameName(items: readonly BandSearchItem[]): ResultGroup[] {
  const groups: ResultGroup[] = [];
  const byName = new Map<string, ResultGroup>();
  for (const item of items) {
    const key = item.name.normalize("NFKC").toLowerCase();
    const existing = byName.get(key);
    if (existing) {
      existing.items.push(item);
      existing.sharedName = item.name;
    } else {
      const group: ResultGroup = {
        sharedName: item.same_name_count > 1 ? item.name : null,
        items: [item],
      };
      byName.set(key, group);
      groups.push(group);
    }
  }
  return groups;
}

function ResultRow({ item }: { item: BandSearchItem }): ReactElement {
  return (
    <li className="border-b border-line py-4 last:border-b-0">
      <div className="flex flex-wrap items-start justify-between gap-x-6 gap-y-2">
        <div className="min-w-0">
          <h3 className="text-lg font-semibold">
            <AppLink route={bandRoute(item)}>
              <span dir="auto">{item.name}</span>
            </AppLink>
          </h3>
          <Disambiguation
            country={item.country}
            beginYear={item.begin_year}
            endYear={item.end_year}
            descriptor={item.disambiguation}
            matchedAlias={item.matched_alias}
          />
        </div>
        <TierBadge state={item.analysis_state} tier={item.tier} size="sm" />
      </div>
    </li>
  );
}

export function SearchPage(): ReactElement {
  const search = usePageSearch(parseSearchPageSearch);
  const navigate = useAppNavigate();
  const q = (search.q ?? "").trim();
  const country = search.country ?? null;
  const searchable = isSearchableQuery(q);
  const [countryInput, setCountryInput] = useState(country ?? "");

  useDocumentHead({
    title: pageTitle(q.length > 0 ? t("search.titleFor", { q }) : t("search.title")),
    description: t("search.metaDescription"),
    robots: ROBOTS_NONE,
    canonicalPath: null,
  });

  const query = useInfiniteQuery({
    queryKey: queryKeys.search(q, country),
    queryFn: ({ pageParam, signal }) => searchBands({ q, country, cursor: pageParam }, signal),
    initialPageParam: null as string | null,
    getNextPageParam: (last) => last.next_cursor ?? undefined,
    enabled: searchable,
    staleTime: 30_000,
  });

  const items: BandSearchItem[] = [];
  for (const page of list(query.data?.pages)) {
    for (const item of list(page.items)) items.push(item);
  }
  const groups = groupSameName(items);

  const applyCountry = (event: FormEvent<HTMLFormElement>): void => {
    event.preventDefault();
    const code = normaliseCountry(countryInput);
    navigate({ to: "/search", search: { q, country: code ?? undefined } });
  };

  return (
    <Page>
      <PageHeading>{q.length > 0 ? t("search.titleFor", { q }) : t("search.title")}</PageHeading>
      <div className="max-w-3xl">
        <SearchBox
          label={t("home.searchLabel")}
          initialQuery={q}
          onSubmitQuery={(next) =>
            navigate({ to: "/search", search: { q: next, country: country ?? undefined } })
          }
          onSelectBand={(band) => navigate(bandRoute(band))}
        />
        <form onSubmit={applyCountry} className="mt-4 flex flex-wrap items-end gap-2">
          <div>
            <label htmlFor="country-filter" className="mb-1 block text-sm font-semibold">
              {t("search.countryLabel")}
            </label>
            <input
              id="country-filter"
              type="text"
              maxLength={2}
              autoComplete="off"
              aria-describedby="country-filter-hint"
              value={countryInput}
              onChange={(event) => setCountryInput(event.target.value)}
              className={`${INPUT_CLASS} w-24 uppercase`}
            />
          </div>
          <button type="submit" className={BUTTON_SECONDARY_CLASS}>
            {t("search.countryApply")}
          </button>
          <p id="country-filter-hint" className="basis-full text-sm text-muted">
            {country
              ? t("search.countryActive", { country: countryName(country) ?? country })
              : t("search.countryHint")}
          </p>
        </form>
      </div>

      <section aria-labelledby="results-title" className="mt-8">
        <h2 id="results-title" className="mb-2 font-serif text-xl font-semibold">
          {t("search.resultsTitle")}
        </h2>
        {!searchable ? <p>{t("search.prompt")}</p> : null}
        {searchable && query.isPending ? <Loading label={t("search.loading")} /> : null}
        {searchable && query.isError ? (
          <ErrorNotice error={query.error} onRetry={() => void query.refetch()} />
        ) : null}
        {searchable && query.isSuccess ? (
          <>
            <p role="status" className="mb-2 text-sm text-muted">
              {tn(items.length, "search.countOne", "search.countOther")}
              {query.hasNextPage ? ` ${t("search.moreAvailable")}` : ""}
            </p>
            <p className="mb-4 max-w-3xl text-sm text-muted">{t("search.orderNote")}</p>
            {items.length === 0 ? (
              <div className="max-w-3xl">
                <p className="mb-2">{t("search.empty")}</p>
                <p>
                  <AppLink route={{ to: "/tip/new", search: { name: q } }}>
                    {t("search.emptyTip")}
                  </AppLink>
                </p>
              </div>
            ) : (
              <div className="space-y-4">
                {groups.map((group, index) =>
                  group.sharedName !== null && group.items.length > 1 ? (
                    <section
                      key={index}
                      aria-label={t("search.groupLabel", { name: group.sharedName })}
                      className="rounded-sm border-2 border-line-strong bg-panel px-4"
                    >
                      <p className="border-b border-line py-2 text-sm font-semibold">
                        {tn(group.items.length, "search.groupOne", "search.groupOther", {
                          name: group.sharedName,
                        })}
                      </p>
                      <ul>
                        {group.items.map((item) => (
                          <ResultRow key={item.id} item={item} />
                        ))}
                      </ul>
                    </section>
                  ) : (
                    <ul key={index} className="rounded-sm border border-line bg-panel px-4">
                      {group.items.map((item) => (
                        <ResultRow key={item.id} item={item} />
                      ))}
                      {group.sharedName !== null ? (
                        <li className="pb-3 text-sm text-muted">
                          {tn(
                            Math.max(1, (group.items[0]?.same_name_count ?? 2) - 1),
                            "search.sameNameOne",
                            "search.sameNameOther",
                          )}
                        </li>
                      ) : null}
                    </ul>
                  ),
                )}
              </div>
            )}
            {query.hasNextPage ? (
              <p className="mt-5">
                <button
                  type="button"
                  className={BUTTON_SECONDARY_CLASS}
                  disabled={query.isFetchingNextPage}
                  onClick={() => void query.fetchNextPage()}
                >
                  {query.isFetchingNextPage ? t("state.loading") : t("search.loadMore")}
                </button>
              </p>
            ) : null}
          </>
        ) : null}
      </section>
    </Page>
  );
}
