/**
 * Session-side state the HTTP layer and the UI share: the CSRF token from
 * `GET /auth/me` and whether the user must sign in again.
 *
 * A tiny external store (no library): the HTTP layer writes to it from outside
 * React, components read it with `useSyncExternalStore`.
 */

/** Why the sign-in prompt is showing. */
export type SessionPrompt =
  /** The session is gone or expired (401). */
  | "expired"
  /** The action needs a login within the last 15 minutes (401 `reauth_required`). */
  | "reauth";

export interface SessionState {
  csrfToken: string | null;
  prompt: SessionPrompt | null;
}

export interface SessionStore {
  getState(): SessionState;
  subscribe(listener: () => void): () => void;
  setCsrfToken(token: string | null): void;
  requestSignIn(prompt: SessionPrompt): void;
  clearPrompt(): void;
}

export function createSessionStore(): SessionStore {
  let state: SessionState = { csrfToken: null, prompt: null };
  const listeners = new Set<() => void>();

  function set(next: SessionState): void {
    if (next.csrfToken === state.csrfToken && next.prompt === state.prompt) return;
    state = next;
    for (const listener of listeners) listener();
  }

  return {
    getState: () => state,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    setCsrfToken(token) {
      set({ ...state, csrfToken: token });
    },
    requestSignIn(prompt) {
      // A step-up request never downgrades an "expired" prompt.
      if (state.prompt === "expired" && prompt === "reauth") return;
      set({ ...state, prompt });
    },
    clearPrompt() {
      set({ ...state, prompt: null });
    },
  };
}

/** The console's one session store. */
export const sessionStore: SessionStore = createSessionStore();

/** Step-up window from authn-authz.md: `login_at` within the last 15 minutes. */
export const STEP_UP_WINDOW_MS = 15 * 60 * 1000;

/**
 * Whether a step-up action (T4 publish, role change, reveal contact, model
 * approval) would be refused right now. The server decides; this only lets the
 * console say so before the click.
 */
export function needsStepUp(loginAt: string, nowMs: number): boolean {
  const at = Date.parse(loginAt);
  if (Number.isNaN(at)) return true;
  return nowMs - at >= STEP_UP_WINDOW_MS;
}
