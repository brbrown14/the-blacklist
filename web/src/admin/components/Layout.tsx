import { useMutation } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import type { ReactElement, ReactNode } from "react";

import { logout } from "../api/endpoints";
import { IDP_LOGOUT_URL } from "../api/urls";
import { staffLabel } from "../api/types";
import type { Dashboard, DashboardQueues, QueueCount } from "../api/types";
import { useDashboard, useMe } from "../lib/me";
import { can, type Permission } from "../lib/permissions";
import { Badge, Button, cx } from "./ui";

type NavPath =
  | "/"
  | "/results"
  | "/queue"
  | "/merges"
  | "/disputes"
  | "/tips"
  | "/spot-checks"
  | "/models"
  | "/lexicon"
  | "/sources"
  | "/upload"
  | "/jobs"
  | "/audit"
  | "/staff";

/** The queues of `GET /dashboard` that carry `{count, oldest_at}`. */
type CountedQueue = {
  [K in keyof DashboardQueues]: DashboardQueues[K] extends QueueCount ? K : never;
}[keyof DashboardQueues];

interface NavItem {
  to: NavPath;
  label: string;
  /** Permission name of crates/bb-api/src/auth/permissions.rs that the screen's routes ask for. */
  permission: Permission;
  /** Dashboard queue whose count is shown next to the label. */
  queue?: CountedQueue;
}

const NAV_GROUPS: readonly { heading: string; items: readonly NavItem[] }[] = [
  {
    heading: "Review",
    items: [
      { to: "/", label: "Dashboard", permission: "view" },
      { to: "/results", label: "Results map", permission: "view", queue: "unreviewed_results" },
      { to: "/queue", label: "Assessment queue", permission: "view", queue: "assessments" },
      { to: "/merges", label: "Merge candidates", permission: "view", queue: "merge_candidates" },
      { to: "/disputes", label: "Disputes", permission: "view", queue: "disputes" },
      { to: "/tips", label: "Tips", permission: "view", queue: "tips" },
      { to: "/spot-checks", label: "Spot checks", permission: "view", queue: "spot_checks" },
      { to: "/models", label: "Model updates", permission: "view", queue: "model_updates" },
    ],
  },
  {
    heading: "Data",
    items: [
      { to: "/lexicon", label: "Lexicon", permission: "view" },
      { to: "/sources", label: "Source domains", permission: "view" },
      // `POST /documents` asks for `review_claim`.
      { to: "/upload", label: "Upload a source", permission: "review_claim" },
    ],
  },
  {
    heading: "System",
    items: [
      { to: "/jobs", label: "Jobs", permission: "view" },
      { to: "/audit", label: "Audit log", permission: "view_audit" },
      { to: "/staff", label: "Staff", permission: "manage_staff" },
    ],
  },
];

function queueCount(
  dashboard: Dashboard | undefined,
  queue: CountedQueue | undefined,
): number | null {
  if (dashboard === undefined || queue === undefined) return null;
  return dashboard.queues[queue].count;
}

function SignOutButton(): ReactElement {
  const signOut = useMutation({
    mutationFn: logout,
    onSettled: () => {
      // `POST /admin/api/v1/auth/logout` deleted the console session (or it was
      // already gone); leave via the identity provider's own logout under `/auth/`.
      window.location.assign(IDP_LOGOUT_URL);
    },
  });
  return (
    <Button
      size="sm"
      busy={signOut.isPending}
      onClick={() => {
        signOut.mutate();
      }}
    >
      Sign out
    </Button>
  );
}

/** The authenticated shell: skip link, role-aware navigation, header, main region. */
export function Layout({ children }: { children: ReactNode }): ReactElement {
  const me = useMe();
  const dashboard = useDashboard();
  const data = dashboard.data;

  return (
    <div className="flex min-h-screen">
      <a href="#main" className="bb-skip-link">
        Skip to content
      </a>
      <nav
        aria-label="Console"
        className="sticky top-0 flex h-screen w-56 shrink-0 flex-col overflow-y-auto border-r border-slate-300 bg-white"
      >
        <p className="border-b border-slate-200 px-3 py-3 text-base font-semibold">
          The Blacklist <span className="font-normal text-slate-600">admin</span>
        </p>
        {NAV_GROUPS.map((group) => {
          const items = group.items.filter((item) => can(me, item.permission));
          if (items.length === 0) return null;
          return (
            <div key={group.heading} className="px-2 py-2">
              <p className="px-1 pb-1 text-xs font-semibold uppercase tracking-wide text-slate-500">
                {group.heading}
              </p>
              <ul>
                {items.map((item) => {
                  const count = queueCount(data, item.queue);
                  return (
                    <li key={item.to}>
                      <Link
                        to={item.to}
                        activeOptions={{ exact: item.to === "/" }}
                        className="flex items-center justify-between rounded px-2 py-1 text-slate-900 hover:bg-slate-100"
                        activeProps={{
                          className: "bg-slate-200 font-semibold shadow-[inset_3px_0_0_#1d4ed8]",
                        }}
                      >
                        <span>{item.label}</span>
                        {count !== null && count > 0 ? (
                          <span
                            className="rounded-full border border-slate-500 px-1.5 text-xs tabular-nums"
                            aria-label={`${count} waiting`}
                          >
                            {count}
                          </span>
                        ) : null}
                      </Link>
                    </li>
                  );
                })}
              </ul>
            </div>
          );
        })}
      </nav>

      <div className="flex min-w-0 flex-1 flex-col">
        <header className="flex items-center justify-between gap-4 border-b border-slate-300 bg-white px-4 py-2">
          <div className="flex items-center gap-2">
            {data ? (
              <>
                {data.review_mode !== null ? (
                  <Badge tone="neutral" mark={false} title="review.mode (G-14)">
                    Review {data.review_mode === "after" ? "after publishing" : "before publishing"}
                  </Badge>
                ) : null}
                {/* The dashboard has the reviewer count but not the R-05 switch
                    (`review.t4_second_approval`), so the T4 rule is not stated here. */}
                <Badge tone="neutral" mark={false} title="Active admins and reviewers">
                  {data.active_reviewers} active{" "}
                  {data.active_reviewers === 1 ? "reviewer" : "reviewers"}
                </Badge>
                {data.overdue_disputes > 0 ? (
                  <Link to="/disputes" search={{ overdue: true }}>
                    <Badge tone="danger">
                      {data.overdue_disputes} overdue{" "}
                      {data.overdue_disputes === 1 ? "dispute" : "disputes"}
                    </Badge>
                  </Link>
                ) : null}
                {data.dead_jobs > 0 ? (
                  <Link to="/jobs">
                    <Badge tone="warn">
                      {data.dead_jobs} dead {data.dead_jobs === 1 ? "job" : "jobs"}
                    </Badge>
                  </Link>
                ) : null}
              </>
            ) : null}
          </div>
          <div className="flex items-center gap-3">
            <span>
              {me.display_name ?? me.email ?? staffLabel(me.id)}{" "}
              {me.dev_bypass ? (
                <Badge tone="warn" title="Development bypass: no sign-in, no CSRF check">
                  dev bypass
                </Badge>
              ) : null}{" "}
              <Badge tone={me.role === "viewer" ? "neutral" : "info"} mark={false}>
                {me.role}
                {me.role === "viewer" ? " (read-only)" : ""}
              </Badge>
            </span>
            <SignOutButton />
          </div>
        </header>
        <main id="main" tabIndex={-1} className={cx("min-w-0 flex-1 p-4")}>
          {children}
        </main>
      </div>
    </div>
  );
}
