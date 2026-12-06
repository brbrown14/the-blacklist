/**
 * `openapi-fetch` client for the public API and the one error type the app
 * handles (`ProblemError`, built from RFC 9457 problem+json).
 */
import createClient from "openapi-fetch";

import type { paths } from "./public";
import type { FieldError } from "./types";

/** Base path of the public API on the public hostname (same origin). */
export const PUBLIC_API_BASE = "/api/v1";

/** Header that carries the solved proof-of-work challenge. */
export const CHALLENGE_HEADER = "X-BB-Challenge";

export const publicApi = createClient<paths>({
  baseUrl: PUBLIC_API_BASE,
  headers: { Accept: "application/json" },
});

export interface ProblemInit {
  status: number;
  slug: string;
  title: string;
  detail?: string | null;
  requestId?: string | null;
  retryAfterSeconds?: number | null;
  fieldErrors?: FieldError[];
}

/**
 * An error response from the API. `status` 0 means the request never got an
 * HTTP answer (offline, DNS, aborted connection).
 */
export class ProblemError extends Error {
  readonly status: number;
  /** Last path segment of the problem `type` (`not-found`, `validation`, …). */
  readonly slug: string;
  readonly title: string;
  readonly detail: string | null;
  readonly requestId: string | null;
  readonly retryAfterSeconds: number | null;
  readonly fieldErrors: FieldError[];

  constructor(init: ProblemInit) {
    super(init.detail && init.detail.length > 0 ? init.detail : init.title);
    this.name = "ProblemError";
    this.status = init.status;
    this.slug = init.slug;
    this.title = init.title;
    this.detail = init.detail ?? null;
    this.requestId = init.requestId ?? null;
    this.retryAfterSeconds = init.retryAfterSeconds ?? null;
    this.fieldErrors = init.fieldErrors ?? [];
  }

  get isNotFound(): boolean {
    return this.status === 404 || this.status === 410;
  }

  get isRateLimited(): boolean {
    return this.status === 429;
  }

  get isUnavailable(): boolean {
    return this.status === 503 || this.status === 0;
  }

  /** 428 (challenge missing) or 422 with the `challenge-invalid` type. */
  get isChallengeFailure(): boolean {
    return (
      this.status === 428 || this.slug === "challenge-required" || this.slug === "challenge-invalid"
    );
  }
}

const DEFAULT_SLUGS: Record<number, string> = {
  0: "network",
  404: "not-found",
  410: "gone",
  422: "validation",
  428: "challenge-required",
  429: "rate-limited",
  503: "unavailable",
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function stringOrNull(value: unknown): string | null {
  return typeof value === "string" && value.length > 0 ? value : null;
}

/** `https://host/problems/rate-limited` → `rate-limited`. */
export function problemSlug(type: unknown, status: number): string {
  if (typeof type === "string" && type.length > 0 && type !== "about:blank") {
    const cleaned = type.replace(/[#?].*$/, "").replace(/\/+$/, "");
    const last = cleaned.slice(cleaned.lastIndexOf("/") + 1);
    if (last.length > 0) return last;
  }
  return DEFAULT_SLUGS[status] ?? "error";
}

/** `Retry-After` as whole seconds; accepts delta-seconds and HTTP dates. */
export function parseRetryAfter(value: string | null, nowMs: number = Date.now()): number | null {
  if (value === null) return null;
  const trimmed = value.trim();
  if (trimmed.length === 0) return null;
  if (/^\d+$/.test(trimmed)) return Number.parseInt(trimmed, 10);
  const at = Date.parse(trimmed);
  if (Number.isNaN(at)) return null;
  return Math.max(0, Math.ceil((at - nowMs) / 1000));
}

function parseFieldErrors(value: unknown): FieldError[] {
  if (!Array.isArray(value)) return [];
  const out: FieldError[] = [];
  for (const entry of value) {
    if (!isRecord(entry)) continue;
    const field = stringOrNull(entry.field);
    const message = stringOrNull(entry.message);
    if (field === null || message === null) continue;
    out.push({ field, code: stringOrNull(entry.code) ?? "invalid", message });
  }
  return out;
}

/** Builds a `ProblemError` from a parsed error body (or anything else) and the response. */
export function problemFromResponse(body: unknown, response: Response): ProblemError {
  const status = response.status;
  const retryAfterSeconds = parseRetryAfter(response.headers.get("Retry-After"));
  const headerRequestId = stringOrNull(response.headers.get("X-Request-Id"));
  if (isRecord(body)) {
    return new ProblemError({
      status,
      slug: problemSlug(body.type, status),
      title: stringOrNull(body.title) ?? `HTTP ${status}`,
      detail: stringOrNull(body.detail),
      requestId: stringOrNull(body.request_id) ?? headerRequestId,
      retryAfterSeconds,
      fieldErrors: parseFieldErrors(body.errors),
    });
  }
  return new ProblemError({
    status,
    slug: problemSlug(null, status),
    title: `HTTP ${status}`,
    detail: null,
    requestId: headerRequestId,
    retryAfterSeconds,
  });
}

function isAbortError(error: unknown): boolean {
  return (
    typeof error === "object" &&
    error !== null &&
    "name" in error &&
    (error as { name: unknown }).name === "AbortError"
  );
}

/** Minimal view of what `openapi-fetch` resolves with. */
export interface ApiResult<T> {
  data?: T;
  error?: unknown;
  response: Response;
}

/**
 * Awaits an `openapi-fetch` call and returns its data, or throws a
 * `ProblemError`. Aborted requests are re-thrown untouched so that TanStack
 * Query can treat them as cancellations.
 */
export async function unwrap<T>(call: Promise<ApiResult<T>>): Promise<Exclude<T, undefined>> {
  let result: ApiResult<T>;
  try {
    result = await call;
  } catch (cause) {
    if (isAbortError(cause)) throw cause;
    throw new ProblemError({
      status: 0,
      slug: "network",
      title: "Network error",
      detail: null,
    });
  }
  if (!result.response.ok) {
    throw problemFromResponse(result.error, result.response);
  }
  if (result.data === undefined) {
    throw new ProblemError({
      status: result.response.status,
      slug: "error",
      title: "Empty response",
      detail: null,
    });
  }
  return result.data as Exclude<T, undefined>;
}
