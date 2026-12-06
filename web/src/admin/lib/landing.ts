/**
 * Entry rules: where the console lands, and when it may send the browser to
 * the identity provider without asking.
 */
import type { ReviewMode } from "../api/types";

/**
 * In review-after mode the results map is the default landing page
 * (console-ux.md, screen 15). Only the first arrival at `/` is redirected, so
 * the dashboard stays reachable from the navigation.
 */
export function landsOnResults(
  /** `review_mode` of the dashboard: null when not recorded, undefined until loaded. */
  mode: ReviewMode | null | undefined,
  pathname: string,
  alreadyLanded: boolean,
): boolean {
  return mode === "after" && pathname === "/" && !alreadyLanded;
}

/** Do not bounce to the provider again within this long (guards against a redirect loop). */
export const LOGIN_RETRY_GUARD_MS = 30_000;

/**
 * Whether to redirect to sign-in automatically when the first `GET /auth/me`
 * says there is no session. `lastAttemptMs` is when this tab last did so.
 */
export function shouldAutoRedirect(lastAttemptMs: number | null, nowMs: number): boolean {
  if (lastAttemptMs === null || Number.isNaN(lastAttemptMs)) return true;
  return nowMs - lastAttemptMs > LOGIN_RETRY_GUARD_MS;
}

const ATTEMPT_KEY = "bb_admin_login_attempt";

export function readLoginAttempt(storage: Pick<Storage, "getItem">): number | null {
  try {
    const raw = storage.getItem(ATTEMPT_KEY);
    if (raw === null) return null;
    const parsed = Number.parseInt(raw, 10);
    return Number.isNaN(parsed) ? null : parsed;
  } catch {
    return null;
  }
}

/** Records the attempt; false when storage is unavailable (then do not auto-redirect). */
export function writeLoginAttempt(storage: Pick<Storage, "setItem">, nowMs: number): boolean {
  try {
    storage.setItem(ATTEMPT_KEY, String(nowMs));
    return true;
  } catch {
    return false;
  }
}
