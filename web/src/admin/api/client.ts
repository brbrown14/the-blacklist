/**
 * The typed admin client: `openapi-fetch` over the console's fetch wrapper.
 *
 * `credentials: "same-origin"`, `X-BB-CSRF` on non-GET requests, and
 * problem+json handling all live in http.ts; this file only wires them to the
 * session store and the path types.
 */
import createClient from "openapi-fetch";

import type { paths } from "@/shared/api/admin";

import { createAdminFetch, type AdminFetch } from "./http";
import { sessionStore } from "./session";
import { ADMIN_API_BASE } from "./urls";

export const adminFetch: AdminFetch = createAdminFetch({
  fetch: (request) => globalThis.fetch(request),
  getCsrfToken: () => sessionStore.getState().csrfToken,
  onSignInNeeded: (prompt) => {
    sessionStore.requestSignIn(prompt);
  },
});

export const client = createClient<paths>({
  baseUrl: ADMIN_API_BASE,
  credentials: "same-origin",
  fetch: adminFetch,
});
