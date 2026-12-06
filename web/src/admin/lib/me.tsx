import { useQuery, type UseQueryResult } from "@tanstack/react-query";
import { createContext, useContext, type ReactElement, type ReactNode } from "react";

import { getDashboard } from "../api/endpoints";
import { keys } from "../api/keys";
import type { Dashboard, Me, ReviewMode } from "../api/types";
import { can, type Permission } from "./permissions";

const MeContext = createContext<Me | null>(null);

export function MeProvider({ me, children }: { me: Me; children: ReactNode }): ReactElement {
  return <MeContext.Provider value={me}>{children}</MeContext.Provider>;
}

/** The signed-in staff user. Only usable below the authenticated shell. */
export function useMe(): Me {
  const me = useContext(MeContext);
  if (me === null) throw new Error("useMe() used outside the authenticated shell");
  return me;
}

/** Whether to offer an action to the signed-in user. */
export function useCan(permission: Permission): boolean {
  return can(useMe(), permission);
}

export function useDashboard(): UseQueryResult<Dashboard> {
  return useQuery({
    queryKey: keys.dashboard,
    queryFn: getDashboard,
    staleTime: 30_000,
    refetchInterval: 60_000,
  });
}

export interface Deployment {
  /** `review.mode` (G-14); undefined until the dashboard has loaded. */
  reviewMode: ReviewMode | undefined;
  /** R-05: effective tier 4 currently needs two different approvers. */
  secondApprovalActive: boolean;
}

/** Deployment-level switches the console adapts to, read from the dashboard. */
export function useDeployment(): Deployment {
  const dashboard = useDashboard();
  return {
    reviewMode: dashboard.data?.review_mode ?? undefined,
    // The server applies the rule when `review.t4_second_approval` is set and
    // at least two reviewers are active. The dashboard carries only the
    // second half, so this is a hint for the wording: the server decides
    // (403 `second_reviewer_required`).
    secondApprovalActive: (dashboard.data?.active_reviewers ?? 0) >= 2,
  };
}
