import { useMutation, useQueryClient } from "@tanstack/react-query";
import type { ReactElement } from "react";

import { dismissReviewLoadBanner } from "../api/endpoints";
import { keys } from "../api/keys";
import { useCan, useDashboard } from "../lib/me";
import { Button, ErrorNotice, Notice } from "./ui";

/**
 * The G-16 revisit banner (console-ux.md): shown on the dashboard and the
 * results map when the review backlog was over the agreed limit at two
 * consecutive weekly checks. The system changes nothing by itself; the owner
 * decides. Dismissing it for the week is audited.
 */
export function RevisitBanner(): ReactElement | null {
  const dashboard = useDashboard();
  const queryClient = useQueryClient();
  const canDismiss = useCan("dismiss_banner");
  const dismiss = useMutation({
    mutationFn: dismissReviewLoadBanner,
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: keys.dashboard });
      void queryClient.invalidateQueries({ queryKey: ["review-load"] });
    },
  });

  if (dashboard.data?.revisit_banner !== true) return null;

  return (
    <div className="mb-4">
      <Notice
        tone="warn"
        title="Review load is above the agreed limit for two weeks."
        actions={
          canDismiss ? (
            <Button
              size="sm"
              busy={dismiss.isPending}
              onClick={() => {
                dismiss.mutate();
              }}
            >
              Dismiss for this week
            </Button>
          ) : undefined
        }
      >
        <p>
          Options: fewer spot checks, auto-approve promotions that change ≤ N tiers, a narrower
          backfill, or a second reviewer.
        </p>
        <p className="mt-1 text-sm">
          These are deployment settings (<code>[review.spot_checks]</code>, the promotion gate, the
          backfill scope, staff). Nothing changes until you change them; the banner stays until it
          is dismissed for the week or the backlog falls below both limits (200 items, oldest 30
          days).
        </p>
      </Notice>
      {dismiss.isError ? (
        <div className="mt-2">
          <ErrorNotice error={dismiss.error} />
        </div>
      ) : null}
    </div>
  );
}
