/**
 * URLs the browser navigates to or embeds directly (not JSON calls).
 */

export const ADMIN_API_BASE = "/admin/api/v1";

/**
 * The identity provider's own logout page. The API's `POST /auth/logout`
 * only deletes the console session; `/auth/*` on the admin host belongs to
 * the provider (crates/bb-api/src/admin/mod.rs). ASSUMED path below `/auth/`:
 * the deployment's proxy configuration fixes it, not the API.
 */
export const IDP_LOGOUT_URL = "/auth/logout";

/**
 * `return_to` must be a path on the admin host; anything else becomes `/`
 * (`safe_return_to` in crates/bb-api/src/auth/oidc.rs enforces the same).
 */
export function sanitizeReturnTo(candidate: string | null | undefined): string {
  if (typeof candidate !== "string" || candidate.length === 0) return "/";
  if (!candidate.startsWith("/")) return "/";
  // `//host` is a scheme-relative URL; the server refuses any backslash.
  if (candidate.startsWith("//") || candidate.includes("\\")) return "/";
  for (let i = 0; i < candidate.length; i += 1) {
    // Control characters have no place in a path.
    const code = candidate.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) return "/";
  }
  if (candidate.startsWith(ADMIN_API_BASE) || candidate.startsWith("/auth/")) return "/";
  return candidate;
}

/**
 * Where the browser goes to sign in: `GET /admin/api/v1/auth/login`, which
 * redirects to the identity provider and, after the callback, to `return_to`.
 * Called by a signed-in user it is a step-up (the provider asks again).
 */
export function loginUrl(returnTo: string): string {
  return `${ADMIN_API_BASE}/auth/login?return_to=${encodeURIComponent(sanitizeReturnTo(returnTo))}`;
}

/**
 * Sanitised snapshot for the sandboxed iframe. The route takes no parameters:
 * it cannot mark a claim's quote (the chunk view does that).
 */
export function renderedSnapshotUrl(docId: string): string {
  return `${ADMIN_API_BASE}/documents/${encodeURIComponent(docId)}/snapshot/rendered`;
}

/** `text/plain` attachment download of the stored body. */
export function rawSnapshotUrl(docId: string): string {
  return `${ADMIN_API_BASE}/documents/${encodeURIComponent(docId)}/snapshot/raw`;
}

/** JSON Lines export of the audit log (admin only; itself audited). */
export function auditExportUrl(from: string | null, to: string | null): string {
  const params = new URLSearchParams();
  if (from) params.set("from", from);
  if (to) params.set("to", to);
  const query = params.toString();
  return `${ADMIN_API_BASE}/audit/export${query.length > 0 ? `?${query}` : ""}`;
}
