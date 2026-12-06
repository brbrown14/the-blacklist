import { useEffect, useState, type ReactElement } from "react";

import { loginUrl } from "../api/urls";
import { readLoginAttempt, shouldAutoRedirect, writeLoginAttempt } from "../lib/landing";

function currentPlace(): string {
  return `${window.location.pathname}${window.location.search}${window.location.hash}`;
}

/**
 * Shown when `GET /auth/me` answers 401. Sign-in is a full-page round trip:
 * `GET /admin/api/v1/auth/login?return_to=…` redirects to the identity
 * provider (password and second factor) and back to where the user was.
 *
 * The first time, the console goes there by itself; if that happened within
 * the last 30 seconds it waits for a click instead, so a broken cookie or
 * provider cannot cause a redirect loop.
 */
export function LoginScreen(): ReactElement {
  const target = loginUrl(currentPlace());
  const [redirecting, setRedirecting] = useState(false);

  useEffect(() => {
    const now = Date.now();
    if (!shouldAutoRedirect(readLoginAttempt(window.sessionStorage), now)) return;
    if (!writeLoginAttempt(window.sessionStorage, now)) return;
    setRedirecting(true);
    window.location.assign(target);
  }, [target]);

  return (
    <main className="mx-auto mt-24 max-w-md rounded border border-slate-300 bg-white p-6">
      <h1 className="text-xl font-semibold">The Blacklist — review console</h1>
      {redirecting ? (
        <p role="status" className="mt-3">
          Sending you to sign-in…
        </p>
      ) : (
        <p className="mt-3">
          You are not signed in, or your session has ended. Staff accounts only; sign-in needs a
          second factor.
        </p>
      )}
      <p className="mt-4">
        <a
          href={target}
          className="inline-block rounded border border-blue-800 bg-blue-700 px-3 py-1.5 font-medium text-white"
        >
          Sign in
        </a>
      </p>
      <p className="mt-4 text-xs text-slate-600">
        If sign-in keeps returning here, your account may not be an active staff user, or cookies
        for this site are blocked.
      </p>
    </main>
  );
}
