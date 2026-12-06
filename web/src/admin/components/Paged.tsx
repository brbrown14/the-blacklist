import { useInfiniteQuery, type QueryKey } from "@tanstack/react-query";
import type { ReactElement, ReactNode } from "react";

import { EmptyState, ErrorNotice, LoadMore, Loading } from "./ui";

/** Any cursor-paged response (`{items, next_cursor}`). */
export interface AnyPage {
  items: unknown[];
  next_cursor: string | null;
}

export interface PagedResult<P extends AnyPage> {
  items: P["items"];
  /** The first page, for list-level fields (counts, versions). */
  first: P | undefined;
  isPending: boolean;
  isSuccess: boolean;
  error: unknown;
  hasMore: boolean;
  loadingMore: boolean;
  loadMore: () => void;
  refetch: () => void;
}

/** Cursor-paged list, loaded page by page. */
export function usePaged<P extends AnyPage>(
  queryKey: QueryKey,
  fetchPage: (cursor: string | undefined) => Promise<P>,
): PagedResult<P> {
  const query = useInfiniteQuery({
    queryKey,
    queryFn: ({ pageParam }) => fetchPage(pageParam),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (last: P) => last.next_cursor ?? undefined,
  });
  const pages: P[] = query.data ? query.data.pages : [];
  const items: unknown[] = [];
  for (const page of pages) items.push(...page.items);
  return {
    items: items as P["items"],
    first: pages[0],
    isPending: query.isPending,
    isSuccess: query.isSuccess,
    error: query.isError ? query.error : null,
    hasMore: query.hasNextPage,
    loadingMore: query.isFetchingNextPage,
    loadMore: () => {
      void query.fetchNextPage();
    },
    refetch: () => {
      void query.refetch();
    },
  };
}

/** Loading, error, empty and "load more" around a paged list's content. */
export function PagedBody({
  list,
  empty,
  children,
}: {
  list: PagedResult<AnyPage>;
  empty: string;
  children: ReactNode;
}): ReactElement {
  return (
    <>
      {list.isPending ? <Loading /> : null}
      {list.error !== null ? <ErrorNotice error={list.error} onRetry={list.refetch} /> : null}
      {list.isSuccess && list.items.length === 0 ? <EmptyState>{empty}</EmptyState> : null}
      {list.items.length > 0 ? children : null}
      <LoadMore hasMore={list.hasMore} loading={list.loadingMore} onClick={list.loadMore} />
    </>
  );
}
