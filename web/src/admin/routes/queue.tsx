import { useInfiniteQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import type { ReactElement } from "react";

import { listAssessmentQueue } from "../api/endpoints";
import { keys } from "../api/keys";
import { staffLabel, TIERS } from "../api/types";
import type { DashboardQueues } from "../api/types";
import { EntityCell } from "../components/ClaimSummary";
import { MaybeTier, TierBadge } from "../components/TierBadge";
import {
  Badge,
  Checkbox,
  EmptyState,
  ErrorNotice,
  LoadMore,
  Loading,
  Notice,
  PageHeader,
  Select,
  useNow,
} from "../components/ui";
import { formatAge } from "../lib/format";
import { useDashboard, useDeployment, useMe } from "../lib/me";
import { parseTier } from "../lib/resultsMap";
import type { QueueSearch } from "../lib/search";

type OtherQueuePath = "/results" | "/merges" | "/disputes" | "/tips" | "/spot-checks" | "/models";

/** The other queues of `GET /dashboard` (`queues.<name>.count`). */
type OtherQueue = Exclude<
  keyof DashboardQueues,
  "assessments" | "awaiting_second" | "dormant_ties"
>;

const OTHER_QUEUES: readonly { queue: OtherQueue; label: string; to: OtherQueuePath }[] = [
  { queue: "unreviewed_results", label: "Unreviewed results", to: "/results" },
  { queue: "merge_candidates", label: "Merge candidates", to: "/merges" },
  { queue: "disputes", label: "Disputes", to: "/disputes" },
  { queue: "tips", label: "Tips", to: "/tips" },
  { queue: "spot_checks", label: "Spot checks", to: "/spot-checks" },
  { queue: "model_updates", label: "Model updates", to: "/models" },
];

/** The other review queues with their counts: one place to see everything that waits. */
function QueueSwitcher(): ReactElement {
  const dashboard = useDashboard();
  return (
    <nav aria-label="Other review queues" className="mb-4">
      <ul className="flex flex-wrap gap-2">
        {OTHER_QUEUES.map((q) => {
          const count = dashboard.data?.queues[q.queue].count;
          return (
            <li key={q.queue}>
              <Link
                to={q.to}
                className="inline-block rounded border border-slate-400 bg-white px-2 py-1 text-blue-800 underline"
              >
                {q.label}
                {count !== undefined ? `: ${count}` : ""}
              </Link>
            </li>
          );
        })}
      </ul>
    </nav>
  );
}

/** Screen 2: the assessment queue, ordered by `review_priority`. */
export function QueueScreen({
  search,
  onSearchChange,
}: {
  search: QueueSearch;
  onSearchChange: (next: QueueSearch) => void;
}): ReactElement {
  const me = useMe();
  const now = useNow();
  const { reviewMode } = useDeployment();
  const serverFilters = {
    tier: search.tier,
    has_dispute: search.dispute,
    awaiting_second: search.second,
  };
  const queue = useInfiniteQuery({
    queryKey: keys.queue(serverFilters),
    queryFn: ({ pageParam }) => listAssessmentQueue({ ...serverFilters, cursor: pageParam }),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (last) => last.next_cursor ?? undefined,
  });

  const items = queue.data?.pages.flatMap((page) => page.items) ?? [];

  return (
    <div>
      <PageHeader
        title="Assessment queue"
        description="Assessments that need a decision before they are published, ordered by review priority (open dispute, search demand, public page out of date, tier, age). Older items first on ties."
      />
      <QueueSwitcher />
      {reviewMode === "after" ? (
        <div className="mb-4">
          <Notice tone="info" title="Review-after mode">
            Drafts are published without waiting here and are reviewed from the{" "}
            <Link to="/results" className="underline">
              results map
            </Link>
            . This queue holds only what still needs a decision first: changes to a result that was
            already reviewed or overridden, and results with an open dispute.
          </Notice>
        </div>
      ) : null}

      <form
        className="mb-3 flex flex-wrap items-end gap-4"
        aria-label="Filters"
        onSubmit={(event) => {
          event.preventDefault();
        }}
      >
        <label className="block">
          <span className="mb-1 block font-medium">Proposed tier</span>
          <Select
            value={search.tier === undefined ? "" : String(search.tier)}
            onChange={(event) => {
              onSearchChange({ ...search, tier: parseTier(event.target.value) });
            }}
          >
            <option value="">All tiers</option>
            {TIERS.map((tier) => (
              <option key={tier} value={tier}>
                T{tier}
              </option>
            ))}
          </Select>
        </label>
        <Checkbox
          label="With an open dispute"
          checked={search.dispute === true}
          onChange={(event) => {
            onSearchChange({ ...search, dispute: event.target.checked ? true : undefined });
          }}
        />
        <Checkbox
          label="Awaiting second approval"
          checked={search.second === true}
          onChange={(event) => {
            onSearchChange({ ...search, second: event.target.checked ? true : undefined });
          }}
        />
      </form>

      {queue.isPending ? <Loading /> : null}
      {queue.isError ? (
        <ErrorNotice
          error={queue.error}
          onRetry={() => {
            void queue.refetch();
          }}
        />
      ) : null}
      {queue.isSuccess && items.length === 0 ? (
        <EmptyState>Nothing is waiting with these filters.</EmptyState>
      ) : null}
      {items.length > 0 ? (
        <table className="bb-table bg-white">
          <caption className="sr-only">Assessments in review</caption>
          <thead>
            <tr>
              <th scope="col">Entity</th>
              <th scope="col">Proposed</th>
              <th scope="col">Published</th>
              <th scope="col">Priority</th>
              <th scope="col">Waiting</th>
              <th scope="col">State</th>
              <th scope="col">
                <span className="sr-only">Open</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {items.map((item) => (
              <tr key={item.assessment_id}>
                <td>
                  <EntityCell entity={item.entity} />
                </td>
                <td>
                  <TierBadge tier={item.proposed_tier} />
                </td>
                <td>
                  <MaybeTier tier={item.published_tier} none="not published" />
                  {item.published_tier !== null && item.published_tier !== item.proposed_tier ? (
                    <div className="mt-1 text-xs text-slate-700">public page out of date</div>
                  ) : null}
                </td>
                <td className="tabular-nums">{item.review_priority.toFixed(1)}</td>
                <td>{formatAge(item.created_at, now)}</td>
                <td>
                  <div className="flex flex-wrap gap-1">
                    {item.awaiting_second ? (
                      <Badge tone="info">awaiting second approval</Badge>
                    ) : null}
                    {item.has_open_dispute ? <Badge tone="warn">open dispute</Badge> : null}
                    {/* The API names the lock holder by staff ID only. */}
                    {item.locked_by !== null ? (
                      <Badge tone={item.locked_by === me.id ? "neutral" : "warn"}>
                        locked by {item.locked_by === me.id ? "you" : staffLabel(item.locked_by)}
                      </Badge>
                    ) : null}
                  </div>
                </td>
                <td>
                  <Link
                    to="/review/$entityId"
                    params={{ entityId: item.entity.id }}
                    className="rounded border border-slate-500 bg-white px-2 py-0.5 font-medium"
                  >
                    Open
                  </Link>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      ) : null}
      <LoadMore
        hasMore={queue.hasNextPage}
        loading={queue.isFetchingNextPage}
        onClick={() => {
          void queue.fetchNextPage();
        }}
      />
    </div>
  );
}
