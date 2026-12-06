/**
 * Dispute workflow rules (queues-and-workflows.md): the state machine, the
 * SLA clock (amber at 10 days, red at 14), and which review actions count as
 * the "concrete action" an upheld resolution must be linked to.
 */
import type { DisputeListItem, DisputeStatus, DisputeTimelineEntry } from "../api/types";

/** The server's minimum length of a written resolution. */
export const RESOLUTION_MIN = 10;
/** The server's minimum length of the reason for revealing a contact address. */
export const REVEAL_REASON_MIN = 5;

/** What the list shows when no status is chosen. */
export const UNRESOLVED_STATUSES: readonly DisputeStatus[] = ["open", "investigating"];

export const CLAIMANT_ROLE_LABELS: Record<DisputeListItem["claimant_role"], string> = {
  band_member: "Band member",
  representative: "Representative",
  third_party: "Third party",
};

const TRANSITIONS: Record<DisputeStatus, readonly DisputeStatus[]> = {
  open: ["investigating", "rejected"],
  investigating: ["upheld", "partially_upheld", "rejected"],
  upheld: ["closed"],
  partially_upheld: ["closed"],
  rejected: ["closed"],
  closed: [],
};

export function allowedTransitions(from: DisputeStatus): readonly DisputeStatus[] {
  return TRANSITIONS[from];
}

export function canTransition(from: DisputeStatus, to: DisputeStatus): boolean {
  return TRANSITIONS[from].includes(to);
}

export const DISPUTE_STATUS_LABELS: Record<DisputeStatus, string> = {
  open: "Open",
  investigating: "Investigating",
  upheld: "Upheld",
  partially_upheld: "Partially upheld",
  rejected: "Rejected",
  closed: "Closed",
};

/** What a transition means, shown next to the button. */
export const TRANSITION_HINTS: Record<DisputeStatus, string> = {
  open: "",
  investigating:
    "Accept as substantive. The public page shows the notice “under review following a dispute”.",
  upheld: "The rating was withdrawn or lowered.",
  partially_upheld: "Some claims were rejected or the wording changed.",
  rejected: "Spam, abuse, no specific objection, or the evidence stands.",
  closed: "The reply was sent, or no contact was given.",
};

/**
 * Actions that count as a concrete action for an upheld resolution
 * (`linked_action_count` in crates/bb-db/src/repo/dispute.rs).
 */
export const LINKABLE_ACTIONS: readonly string[] = [
  "claim.reject",
  "claim.bulk_reject",
  "claim.reclassify",
  "assessment.override_set",
  "assessment.withdraw",
  "entity.merge_undo",
];

export function hasLinkedAction(
  timeline: readonly Pick<DisputeTimelineEntry, "action">[],
): boolean {
  return timeline.some((entry) => LINKABLE_ACTIONS.includes(entry.action));
}

export type SlaLevel = "ok" | "amber" | "red" | "done";

/** The server's `sla_state` as the console's level. */
export function slaLevel(state: DisputeListItem["sla_state"]): SlaLevel {
  switch (state) {
    case "none":
      return "done";
    case "green":
      return "ok";
    case "amber":
      return "amber";
    case "red":
      return "red";
  }
}

const DAY_MS = 24 * 60 * 60 * 1000;
export const SLA_AMBER_DAYS = 10;
export const SLA_RED_DAYS = 14;

export interface SlaClock {
  level: SlaLevel;
  /** Whole days since the dispute was opened. */
  ageDays: number;
  /** Whole days until `sla_due_at`; negative when overdue. */
  daysLeft: number;
  /** Text for the badge; the level is never conveyed by colour alone. */
  label: string;
}

export function slaClock(
  dispute: { status: DisputeStatus; created_at: string; sla_due_at: string | null },
  nowMs: number,
): SlaClock {
  const created = Date.parse(dispute.created_at);
  const due = dispute.sla_due_at === null ? Number.NaN : Date.parse(dispute.sla_due_at);
  const ageDays = Number.isNaN(created) ? 0 : Math.max(0, Math.floor((nowMs - created) / DAY_MS));
  const daysLeft = Number.isNaN(due) ? 0 : Math.ceil((due - nowMs) / DAY_MS);
  const resolved = dispute.status !== "open" && dispute.status !== "investigating";
  if (resolved) return { level: "done", ageDays, daysLeft, label: "Resolved" };
  if (!Number.isNaN(due) && nowMs >= due) {
    const overdueDays = Math.floor((nowMs - due) / DAY_MS);
    const label = overdueDays >= 1 ? `Overdue by ${overdueDays} d` : "Overdue";
    return { level: "red", ageDays, daysLeft, label };
  }
  if (ageDays >= SLA_RED_DAYS) return { level: "red", ageDays, daysLeft, label: "Overdue" };
  // Without a due date there is nothing to count down to.
  const label = Number.isNaN(due) ? "No due date" : `Due in ${daysLeft} d`;
  if (ageDays >= SLA_AMBER_DAYS) return { level: "amber", ageDays, daysLeft, label };
  return { level: "ok", ageDays, daysLeft, label };
}
