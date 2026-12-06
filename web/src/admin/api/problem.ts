/**
 * RFC 9457 problem documents as one error class.
 *
 * The admin API answers every failure with `application/problem+json`
 * (crates/bb-api/src/error.rs). The `type` is `/problems/<slug>` or an absolute
 * URL ending in that; the slug (with `-` normalised to `_`) is the machine
 * code the console switches on, unless the document carries an explicit `code`.
 */
import type { components } from "@/shared/api/admin";

export type Problem = components["schemas"]["Problem"];
export type FieldError = components["schemas"]["FieldError"];

/** Codes the console reacts to specifically (admin-api.md, "Status codes"). */
export const PROBLEM_CODES = {
  reauthRequired: "reauth_required",
  rescorePending: "rescore_pending",
  decisiveClaimsPending: "decisive_claims_pending",
  secondReviewerRequired: "second_reviewer_required",
  blockingReviewReasons: "blocking_review_reasons",
  notUnreviewed: "not_unreviewed",
  notAwaitingApproval: "not_awaiting_approval",
} as const;

/** Extracts the machine code of a problem document. */
export function problemCode(problem: Pick<Problem, "type" | "code">): string {
  if (typeof problem.code === "string" && problem.code.length > 0) {
    return problem.code.replaceAll("-", "_");
  }
  const type = typeof problem.type === "string" ? problem.type : "";
  const withoutQuery = type.split(/[?#]/)[0] ?? "";
  const segments = withoutQuery.split("/").filter((s) => s.length > 0);
  const slug = segments.length > 0 ? segments[segments.length - 1] : undefined;
  if (slug === undefined || slug === "about:blank") return "unknown";
  return slug.replaceAll("-", "_");
}

export class ProblemError extends Error {
  readonly status: number;
  readonly code: string;
  readonly problem: Problem;
  /** Seconds from `Retry-After`, when the response had one. */
  readonly retryAfter: number | null;

  constructor(problem: Problem, retryAfter: number | null = null) {
    super(problem.detail && problem.detail.length > 0 ? problem.detail : problem.title);
    this.name = "ProblemError";
    this.status = problem.status;
    this.code = problemCode(problem);
    this.problem = problem;
    this.retryAfter = retryAfter;
  }

  get fieldErrors(): FieldError[] {
    return this.problem.errors ?? [];
  }

  /** 401 that is not a step-up request: no session or an expired one. */
  get isUnauthenticated(): boolean {
    return this.status === 401 && this.code !== PROBLEM_CODES.reauthRequired;
  }

  /** 401 `reauth_required`: the action needs a login within the last 15 minutes. */
  get isReauthRequired(): boolean {
    return this.status === 401 && this.code === PROBLEM_CODES.reauthRequired;
  }

  /** 412: the `If-Match` ETag is stale; the item changed since it was read. */
  get isStale(): boolean {
    return this.status === 412;
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Builds a problem from any parsed body, tolerating non-problem bodies. */
export function toProblem(body: unknown, status: number, statusText: string): Problem {
  if (isRecord(body)) {
    const title =
      typeof body["title"] === "string" ? body["title"] : statusText || "Request failed";
    const problem: Problem = {
      ...(body as Partial<Problem>),
      type: typeof body["type"] === "string" ? body["type"] : "about:blank",
      title,
      status,
    };
    return problem;
  }
  return {
    type: "about:blank",
    title: statusText.length > 0 ? statusText : `HTTP ${status}`,
    status,
    detail: typeof body === "string" && body.length > 0 && body.length < 300 ? body : undefined,
  };
}

/** Reads a failed response into a `ProblemError`. Never throws. */
export async function problemFromResponse(response: Response): Promise<ProblemError> {
  let body: unknown = null;
  try {
    const text = await response.text();
    if (text.length > 0) {
      try {
        body = JSON.parse(text) as unknown;
      } catch {
        body = text;
      }
    }
  } catch {
    body = null;
  }
  const retryHeader = response.headers.get("Retry-After");
  const retryParsed = retryHeader === null ? Number.NaN : Number.parseInt(retryHeader, 10);
  const retryAfter = Number.isFinite(retryParsed) && retryParsed >= 0 ? retryParsed : null;
  return new ProblemError(toProblem(body, response.status, response.statusText), retryAfter);
}

/** A problem for failures that never reached the server. */
export function networkProblem(cause: unknown): ProblemError {
  const detail = cause instanceof Error ? cause.message : "The request could not be sent.";
  return new ProblemError({
    type: "/problems/network",
    title: "Network error",
    status: 0,
    detail,
  });
}

export function isProblemError(value: unknown): value is ProblemError {
  return value instanceof ProblemError;
}
