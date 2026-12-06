/**
 * Soft claim lock on a review item (queues-and-workflows.md): 30 minutes,
 * kept alive by a heartbeat while the workspace is open, released on leave.
 * State machine as a pure reducer; the hook is useClaimLock.ts.
 */
/** Re-POST the lock this often; well inside the 30-minute lifetime. */
export const LOCK_HEARTBEAT_MS = 5 * 60 * 1000;

export type LockState =
  | { status: "idle" }
  | { status: "acquiring" }
  | { status: "held"; lockedUntil: string }
  /** 409 `locked`: someone else holds it. `lockedBy` is that user's staff ID. */
  | { status: "blocked"; lockedBy: string | null; lockedUntil: string | null }
  /** The lock call failed for another reason; review continues without it. */
  | { status: "error"; message: string };

export type LockEvent =
  | { type: "acquire" }
  | { type: "acquired"; lockedUntil: string }
  | { type: "conflict"; lockedBy: string | null; lockedUntil: string | null }
  | { type: "failed"; message: string }
  | { type: "released" };

export const INITIAL_LOCK: LockState = { status: "idle" };

export function lockReducer(state: LockState, event: LockEvent): LockState {
  switch (event.type) {
    case "acquire":
      // A heartbeat while held keeps showing "held".
      return state.status === "held" ? state : { status: "acquiring" };
    case "acquired":
      return { status: "held", lockedUntil: event.lockedUntil };
    case "conflict":
      return { status: "blocked", lockedBy: event.lockedBy, lockedUntil: event.lockedUntil };
    case "failed":
      // A failed heartbeat does not throw away a lock that is still valid.
      return state.status === "held" ? state : { status: "error", message: event.message };
    case "released":
      return { status: "idle" };
  }
}

/** Whether review actions should be offered given the lock. */
export function lockAllowsEditing(state: LockState): boolean {
  return state.status !== "blocked";
}
