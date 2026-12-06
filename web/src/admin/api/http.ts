/**
 * The console's fetch wrapper: same-origin credentials, the CSRF header on
 * every non-GET request, and problem+json failures turned into `ProblemError`.
 *
 * It is a plain function over an injected `fetch`, so it can be unit-tested
 * and handed to `openapi-fetch` as its `fetch` option (see client.ts).
 */
import { isSafeMethod } from "./etag";
import { networkProblem, problemFromResponse, type ProblemError } from "./problem";
import type { SessionPrompt } from "./session";

export const CSRF_HEADER = "X-BB-CSRF";

export interface AdminFetchDeps {
  /** The underlying fetch (the browser's, or a fake in tests). */
  fetch: (request: Request) => Promise<Response>;
  /** Current CSRF token from `GET /auth/me`, or null before it is known. */
  getCsrfToken: () => string | null;
  /** Called on 401 (`expired`) and on 401 `reauth_required` (`reauth`). */
  onSignInNeeded: (prompt: SessionPrompt, error: ProblemError) => void;
}

export type AdminFetch = (input: RequestInfo | URL, init?: RequestInit) => Promise<Response>;

/** Paths whose 401 is an answer, not an event (the session probe itself). */
function isSessionProbe(url: string): boolean {
  return /\/auth\/me(?:\?|$)/.test(url);
}

export function createAdminFetch(deps: AdminFetchDeps): AdminFetch {
  return async function adminFetch(input, init) {
    const request = new Request(input, { ...init, credentials: "same-origin" });
    if (!request.headers.has("Accept")) {
      request.headers.set("Accept", "application/json, application/problem+json");
    }
    if (!isSafeMethod(request.method)) {
      const token = deps.getCsrfToken();
      if (token !== null) request.headers.set(CSRF_HEADER, token);
    }

    let response: Response;
    try {
      response = await deps.fetch(request);
    } catch (cause) {
      throw networkProblem(cause);
    }
    if (response.ok) return response;

    const error = await problemFromResponse(response);
    if (error.isReauthRequired) {
      deps.onSignInNeeded("reauth", error);
    } else if (error.isUnauthenticated && !isSessionProbe(request.url)) {
      deps.onSignInNeeded("expired", error);
    }
    throw error;
  };
}
