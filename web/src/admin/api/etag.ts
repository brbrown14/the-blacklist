/**
 * Optimistic concurrency helpers (architecture.md invariant 6).
 *
 * Every route marked ⟳ in admin-api.md needs `If-Match: "<etag>"` with the
 * ETag of the last read of the item. Items carry it in their `etag` field; a
 * single-item GET also sends it as the `ETag` response header, which wins when
 * present.
 */

/** Formats an ETag for `If-Match`: quoted, unless it already is (or is weak). */
export function formatIfMatch(etag: string): string {
  const trimmed = etag.trim();
  if (trimmed === "*") return trimmed;
  if (trimmed.startsWith('"') || trimmed.startsWith('W/"')) return trimmed;
  return `"${trimmed}"`;
}

/** Returns the item with the response's `ETag` header stamped in, when there is one. */
export function stampEtag<T extends { etag: string }>(item: T, headers: Headers): T {
  const header = headers.get("ETag");
  if (header === null || header.length === 0 || header === item.etag) return item;
  return { ...item, etag: header };
}

/** HTTP methods that never change state and therefore carry no CSRF token. */
export function isSafeMethod(method: string): boolean {
  const upper = method.toUpperCase();
  return upper === "GET" || upper === "HEAD" || upper === "OPTIONS";
}
