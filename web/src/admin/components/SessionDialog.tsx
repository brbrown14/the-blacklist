import { useSyncExternalStore, type ReactElement } from "react";

import { sessionStore } from "../api/session";
import { loginUrl } from "../api/urls";
import { Dialog } from "./Dialog";
import { Button } from "./ui";

/** The console lives at `/admin.html` with hash routes, so the hash is part of the place. */
function currentPath(): string {
  return `${window.location.pathname}${window.location.search}${window.location.hash}`;
}

/**
 * Shown when the server says the user must sign in again: the session expired
 * (401), or the action is a step-up action and the login is older than 15
 * minutes (401 `reauth_required`). Signing in is a full-page round trip to the
 * identity provider, so the dialog first lets the user copy unsaved text.
 */
export function SessionDialog(): ReactElement | null {
  const state = useSyncExternalStore(sessionStore.subscribe, sessionStore.getState);
  if (state.prompt === null) return null;
  const reauth = state.prompt === "reauth";

  return (
    <Dialog
      open
      onClose={() => {
        sessionStore.clearPrompt();
      }}
      title={reauth ? "Sign in again to continue" : "Your session has ended"}
      footer={
        <>
          <Button
            onClick={() => {
              sessionStore.clearPrompt();
            }}
          >
            Not now
          </Button>
          <Button
            variant="primary"
            onClick={() => {
              window.location.assign(loginUrl(currentPath()));
            }}
          >
            Sign in
          </Button>
        </>
      }
    >
      {reauth ? (
        <p>
          This action (publishing at tier 4, approving a model update, changing a role or revealing
          a dispute contact) needs a sign-in within the last 15 minutes. Nothing was changed. After
          signing in you return to this page; repeat the action then.
        </p>
      ) : (
        <p>
          Sessions end after 30 minutes without activity and after 8 hours at most. Your last action
          was not applied. After signing in you return to this page.
        </p>
      )}
      <p className="mt-2 text-slate-700">
        Text you typed here is not kept across the sign-in. Choose “Not now” to copy it first.
      </p>
    </Dialog>
  );
}

/** A small inline prompt for step-up actions when the login is already too old. */
export function StepUpHint({ what }: { what: string }): ReactElement {
  return (
    <p className="text-sm text-slate-800">
      {what} needs a sign-in within the last 15 minutes.{" "}
      <a className="font-medium text-blue-800 underline" href={loginUrl(currentPath())}>
        Sign in again
      </a>
    </p>
  );
}
