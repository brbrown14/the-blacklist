import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import type { ReactElement } from "react";

import { getReviewLoad } from "../api/endpoints";
import { keys } from "../api/keys";
import { tierProgress } from "../api/types";
import type { DashboardQueues, QueueCount } from "../api/types";
import { RevisitBanner } from "../components/Banners";
import { TierBadge } from "../components/TierBadge";
import {
  Badge,
  ErrorNotice,
  Fact,
  Loading,
  PageHeader,
  Panel,
  Progress,
  useNow,
} from "../components/ui";
import { formatAge, formatDateTime } from "../lib/format";
import { useDashboard } from "../lib/me";
import { SUMMARY_ORDER } from "../lib/resultsMap";

type QueuePath =
  | "/queue"
  | "/results"
  | "/merges"
  | "/disputes"
  | "/tips"
  | "/spot-checks"
  | "/models";

/** The queues of `GET /dashboard` that carry `{count, oldest_at}`. */
type AgedQueue = {
  [K in keyof DashboardQueues]: DashboardQueues[K] extends QueueCount ? K : never;
}[keyof DashboardQueues];

interface QueueMeta {
  label: string;
  to: QueuePath;
  targetDays: number | null;
}

/** Labels, target ages (days) and screens of the dashboard's queues, in display order. */
const QUEUES: readonly (QueueMeta & { queue: AgedQueue })[] = [
  { queue: "assessments", label: "Assessments in review", to: "/queue", targetDays: 14 },
  { queue: "unreviewed_results", label: "Unreviewed results", to: "/results", targetDays: null },
  { queue: "merge_candidates", label: "Merge candidates", to: "/merges", targetDays: 30 },
  { queue: "disputes", label: "Disputes", to: "/disputes", targetDays: 14 },
  { queue: "tips", label: "Tips", to: "/tips", targetDays: 30 },
  { queue: "spot_checks", label: "Spot checks (optional)", to: "/spot-checks", targetDays: null },
  { queue: "model_updates", label: "Model updates", to: "/models", targetDays: 14 },
];

const DAY_MS = 24 * 60 * 60 * 1000;

function QueueRow({
  meta,
  count,
  oldestAt,
  now,
}: {
  meta: QueueMeta;
  count: number;
  /** Undefined for the queues the API only counts. */
  oldestAt?: string | null;
  now: number;
}): ReactElement {
  const oldest = typeof oldestAt === "string" ? Date.parse(oldestAt) : Number.NaN;
  const overTarget =
    meta.targetDays !== null && !Number.isNaN(oldest) && now - oldest > meta.targetDays * DAY_MS;
  return (
    <tr>
      <th scope="row" className="font-medium">
        <Link to={meta.to} className="text-blue-800 underline">
          {meta.label}
        </Link>
      </th>
      <td className="tabular-nums">{count}</td>
      <td>{count > 0 && typeof oldestAt === "string" ? formatAge(oldestAt, now) : "—"}</td>
      <td>
        {meta.targetDays !== null ? `${meta.targetDays} days` : "none"}{" "}
        {overTarget ? <Badge tone="warn">over target</Badge> : null}
      </td>
    </tr>
  );
}

function ReviewLoadPanel(): ReactElement {
  const load = useQuery({ queryKey: keys.reviewLoad(12), queryFn: () => getReviewLoad(12) });
  const limits = load.data?.limits ?? { items: 200, days: 30 };
  return (
    <Panel title="Review load, last 12 weeks">
      {load.isPending ? <Loading /> : null}
      {load.isError ? (
        <ErrorNotice
          error={load.error}
          onRetry={() => {
            void load.refetch();
          }}
        />
      ) : null}
      {load.data ? (
        <>
          <table className="bb-table">
            <caption className="sr-only">Review load per week</caption>
            <thead>
              <tr>
                <th scope="col">Week</th>
                <th scope="col">Clicks</th>
                <th scope="col">Minutes reviewing (estimate)</th>
                <th scope="col">Spot checks answered / offered</th>
                <th scope="col">Backlog</th>
                <th scope="col">Oldest backlog item</th>
              </tr>
            </thead>
            <tbody>
              {load.data.weeks.map((week) => (
                <tr key={week.week}>
                  <th scope="row" className="font-medium">
                    {week.week}
                  </th>
                  <td className="tabular-nums">{week.clicks}</td>
                  <td className="tabular-nums">{week.minutes_est}</td>
                  <td className="tabular-nums">
                    {week.spot_checks_answered} / {week.spot_checks_offered}
                  </td>
                  {/* The API has a backlog figure for the current week only. */}
                  <td className="tabular-nums">
                    {week.backlog === null ? (
                      "—"
                    ) : (
                      <>
                        {week.backlog}{" "}
                        {week.backlog > limits.items ? (
                          <Badge tone="warn">over {limits.items}</Badge>
                        ) : null}
                      </>
                    )}
                  </td>
                  <td className="tabular-nums">
                    {week.oldest_backlog_days === null ? (
                      "—"
                    ) : (
                      <>
                        {week.oldest_backlog_days} days{" "}
                        {week.oldest_backlog_days > limits.days ? (
                          <Badge tone="warn">over {limits.days} days</Badge>
                        ) : null}
                      </>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          <p className="mt-2 text-xs text-slate-700">
            Backlog = unreviewed T3/T4 + pending spot checks + pending model approvals. Minutes are
            estimated by the server from the gaps between review actions; the console sends no
            activity tracking. Weeks over the limit in a row: {load.data.trigger.over_limit_weeks}{" "}
            (the banner appears at two).
          </p>
        </>
      ) : null}
    </Panel>
  );
}

/** Screen 1: the dashboard. */
export function DashboardScreen(): ReactElement {
  const dashboard = useDashboard();
  const now = useNow();

  if (dashboard.isPending) return <Loading />;
  if (dashboard.isError) {
    return (
      <ErrorNotice
        error={dashboard.error}
        onRetry={() => {
          void dashboard.refetch();
        }}
      />
    );
  }
  const data = dashboard.data;
  const byTier = tierProgress(data.review_progress);
  const progress = SUMMARY_ORDER.map((tier) => byTier.find((p) => p.tier === tier));

  return (
    <div>
      <PageHeader title="Dashboard" />
      <RevisitBanner />
      <div className="grid grid-cols-2 gap-4">
        <Panel title="Review progress (reviewed / total per tier)">
          <ul className="space-y-2">
            {progress.map((row) =>
              row ? (
                <li key={row.tier} className="flex items-center justify-between gap-3">
                  <Link to="/results" search={{ tier: row.tier, reviewed: "no" }}>
                    <TierBadge tier={row.tier} />
                  </Link>
                  <Progress
                    value={row.reviewed}
                    max={row.total}
                    label={`Tier ${row.tier} reviewed`}
                  />
                </li>
              ) : null,
            )}
          </ul>
        </Panel>

        <Panel title="System">
          <dl>
            <Fact label="Review mode">
              {data.review_mode === null
                ? "not recorded"
                : data.review_mode === "after"
                  ? "after: results are published first and reviewed on the results map"
                  : "before: T1, T3 and T4 wait in the queue for approval"}
            </Fact>
            {/* The dashboard reports the reviewer count, not the `review.t4_second_approval`
                switch, so only the count is shown; the server decides which rule applies. */}
            <Fact label="Active reviewers">
              {data.active_reviewers}
              {data.active_reviewers < 2
                ? " (a second T4 approval cannot be required with fewer than two)"
                : ""}
            </Fact>
            <Fact label="GPU mode">
              {data.gpu_mode === null ? (
                "not recorded"
              ) : (
                <>
                  {data.gpu_mode.actual}
                  {data.gpu_mode.desired !== data.gpu_mode.actual
                    ? ` (switching to ${data.gpu_mode.desired})`
                    : ""}
                  , since {formatDateTime(data.gpu_mode.changed_at)}
                </>
              )}
            </Fact>
            <Fact label="Review backlog">
              {data.review_backlog.items} items, oldest {data.review_backlog.oldest_days} days{" "}
              {data.review_backlog.over_limit_weeks > 0 ? (
                <Badge tone="warn">
                  over the limit for {data.review_backlog.over_limit_weeks} week(s)
                </Badge>
              ) : null}
            </Fact>
            <Fact label="Analysis backlog">{data.analysis_backlog}</Fact>
            <Fact label="Re-score backlog">{data.rescore_backlog}</Fact>
            <Fact label="Overdue disputes">
              {data.overdue_disputes}{" "}
              {data.overdue_disputes > 0 ? <Badge tone="danger">past the 14-day SLA</Badge> : null}
            </Fact>
            <Fact label="Dead jobs">
              {data.dead_jobs}{" "}
              {data.dead_jobs > 0 ? (
                <Link to="/jobs" className="text-blue-800 underline">
                  view
                </Link>
              ) : null}
            </Fact>
            {/* No "last backup" row: `GET /dashboard` does not report backups. */}
          </dl>
        </Panel>

        <Panel title="Queues" className="col-span-2">
          <table className="bb-table">
            <thead>
              <tr>
                <th scope="col">Queue</th>
                <th scope="col">Items</th>
                <th scope="col">Oldest</th>
                <th scope="col">Target age</th>
              </tr>
            </thead>
            <tbody>
              {QUEUES.map((meta) => (
                <QueueRow
                  key={meta.queue}
                  meta={meta}
                  count={data.queues[meta.queue].count}
                  oldestAt={data.queues[meta.queue].oldest_at}
                  now={now}
                />
              ))}
              <QueueRow
                meta={{ label: "Awaiting second approval", to: "/queue", targetDays: null }}
                count={data.queues.awaiting_second}
                now={now}
              />
              <QueueRow
                meta={{ label: "Dormant ties", to: "/results", targetDays: null }}
                count={data.queues.dormant_ties}
                now={now}
              />
            </tbody>
          </table>
        </Panel>

        <div className="col-span-2">
          <ReviewLoadPanel />
        </div>
      </div>
    </div>
  );
}
