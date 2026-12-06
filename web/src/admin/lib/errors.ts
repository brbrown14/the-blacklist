/**
 * Turns a failed request into what the console says about it
 * (admin-api.md, "Status codes").
 */
import { isProblemError, PROBLEM_CODES, type FieldError } from "../api/problem";

export type ErrorKind =
  /** 412: the item changed since it was read; offer a reload. */
  | "stale"
  /** 401 `reauth_required`. */
  | "reauth"
  /** 401 otherwise. */
  | "signed_out"
  | "forbidden"
  | "not_found"
  /** 409 state conflict. */
  | "conflict"
  /** 422 / 400. */
  | "validation"
  | "rate_limited"
  | "network"
  | "server";

export interface ErrorView {
  kind: ErrorKind;
  title: string;
  message: string;
  fieldErrors: FieldError[];
}

const CONFLICT_MESSAGES: Record<string, string> = {
  [PROBLEM_CODES.rescorePending]:
    "A re-score is pending for this entity. Wait a few seconds; the draft refreshes by itself.",
  [PROBLEM_CODES.decisiveClaimsPending]:
    "Decisive claims are still pending. Approve or reject them first.",
  [PROBLEM_CODES.blockingReviewReasons]:
    "This result has review reasons that need a look. Open it in the review workspace.",
  [PROBLEM_CODES.notUnreviewed]: "This result is already reviewed.",
  [PROBLEM_CODES.notAwaitingApproval]: "This model version is no longer awaiting approval.",
};

export function describeError(error: unknown): ErrorView {
  if (!isProblemError(error)) {
    return {
      kind: "server",
      title: "Something went wrong",
      message: error instanceof Error ? error.message : "Unexpected error.",
      fieldErrors: [],
    };
  }
  const base = { fieldErrors: error.fieldErrors };
  if (error.status === 0) {
    return {
      ...base,
      kind: "network",
      title: "Network error",
      message: "The server could not be reached. Nothing was changed.",
    };
  }
  if (error.isStale) {
    return {
      ...base,
      kind: "stale",
      title: "This item changed",
      message:
        "Someone (or a re-score) changed this item after you loaded it. Reload to see the current state; your action was not applied.",
    };
  }
  if (error.status === 428) {
    return {
      ...base,
      kind: "stale",
      title: "Version missing",
      message: "The item's version was not sent. Reload and try again.",
    };
  }
  if (error.isReauthRequired) {
    return {
      ...base,
      kind: "reauth",
      title: "Fresh sign-in needed",
      message:
        "This action needs a sign-in within the last 15 minutes. Sign in again, then repeat it.",
    };
  }
  if (error.status === 401) {
    return {
      ...base,
      kind: "signed_out",
      title: "Signed out",
      message: "Your session has ended. Sign in again.",
    };
  }
  if (error.status === 403) {
    // Codes of crates/bb-api/src/error.rs; any other 403 shows the server's text.
    const message =
      error.code === PROBLEM_CODES.secondReviewerRequired
        ? "A different reviewer must give the second approval."
        : error.code === "csrf_failed" || error.code === "bad_origin"
          ? "The request was refused as not coming from this console session. Reload the page and try again."
          : error.code === "permission_denied" && typeof error.problem.permission === "string"
            ? `Your role does not allow this action (permission: ${error.problem.permission}).`
            : error.message || "Your role does not allow this action.";
    return { ...base, kind: "forbidden", title: "Not allowed", message };
  }
  if (error.status === 404) {
    return { ...base, kind: "not_found", title: "Not found", message: error.message };
  }
  if (error.status === 409) {
    return {
      ...base,
      kind: "conflict",
      title: "Not possible right now",
      message: CONFLICT_MESSAGES[error.code] ?? error.message,
    };
  }
  if (error.status === 422 || error.status === 400) {
    return { ...base, kind: "validation", title: "Check the input", message: error.message };
  }
  if (error.status === 429) {
    const wait = error.retryAfter !== null ? ` Try again in ${error.retryAfter} s.` : "";
    return {
      ...base,
      kind: "rate_limited",
      title: "Too many requests",
      message: `Slow down.${wait}`,
    };
  }
  return { ...base, kind: "server", title: error.problem.title, message: error.message };
}

/** Whether TanStack Query should retry a failed read. */
export function shouldRetryQuery(failureCount: number, error: unknown): boolean {
  if (failureCount >= 1) return false;
  if (!isProblemError(error)) return true;
  // Client errors do not get better by asking again.
  return error.status === 0 || error.status >= 500;
}
