import { describe, expect, it, vi } from "vitest";

import { formatIfMatch, isSafeMethod, stampEtag } from "./etag";
import { createAdminFetch, CSRF_HEADER } from "./http";
import { ProblemError, problemCode, problemFromResponse, toProblem } from "./problem";
import { createSessionStore, needsStepUp, STEP_UP_WINDOW_MS } from "./session";
import { auditExportUrl, loginUrl, sanitizeReturnTo } from "./urls";

const BASE = "https://admin.test/admin/api/v1";

function problemResponse(
  status: number,
  body: Record<string, unknown>,
  headers: Record<string, string> = {},
): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/problem+json", ...headers },
  });
}

describe("etag", () => {
  it("quotes a bare etag and leaves quoted, weak and * alone", () => {
    expect(formatIfMatch("abc")).toBe('"abc"');
    expect(formatIfMatch('"abc"')).toBe('"abc"');
    expect(formatIfMatch('W/"abc"')).toBe('W/"abc"');
    expect(formatIfMatch("*")).toBe("*");
  });

  it("lets the ETag header override the body field", () => {
    const item = { id: "1", etag: "body" };
    expect(stampEtag(item, new Headers({ ETag: '"header"' }))).toEqual({
      id: "1",
      etag: '"header"',
    });
    expect(stampEtag(item, new Headers())).toBe(item);
  });

  it("knows the safe methods", () => {
    expect(isSafeMethod("get")).toBe(true);
    expect(isSafeMethod("HEAD")).toBe(true);
    expect(isSafeMethod("POST")).toBe(false);
    expect(isSafeMethod("DELETE")).toBe(false);
  });
});

describe("problem", () => {
  it("takes the code from `code`, else from the type's last segment", () => {
    expect(problemCode({ type: "about:blank", code: "reauth-required" })).toBe("reauth_required");
    expect(problemCode({ type: "/problems/rescore-pending" })).toBe("rescore_pending");
    expect(problemCode({ type: "about:blank" })).toBe("unknown");
  });

  it("tolerates non-problem bodies", () => {
    expect(toProblem("gateway down", 502, "Bad Gateway")).toMatchObject({
      status: 502,
      title: "Bad Gateway",
      detail: "gateway down",
    });
    expect(toProblem({ title: "Nope" }, 409, "")).toMatchObject({
      type: "about:blank",
      title: "Nope",
      status: 409,
    });
  });

  it("reads Retry-After and classifies 401 and 412", async () => {
    const limited = await problemFromResponse(
      problemResponse(
        429,
        { type: "/problems/rate-limited", title: "Slow down" },
        { "Retry-After": "30" },
      ),
    );
    expect(limited.retryAfter).toBe(30);
    const stale = new ProblemError({ type: "about:blank", title: "Stale", status: 412 });
    expect(stale.isStale).toBe(true);
    const expired = new ProblemError({ type: "about:blank", title: "No session", status: 401 });
    expect(expired.isUnauthenticated).toBe(true);
    expect(expired.isReauthRequired).toBe(false);
    const reauth = new ProblemError({
      type: "/problems/reauth-required",
      title: "Step up",
      status: 401,
    });
    expect(reauth.isReauthRequired).toBe(true);
    expect(reauth.isUnauthenticated).toBe(false);
  });
});

describe("createAdminFetch", () => {
  function setup(response: () => Response) {
    const seen: Request[] = [];
    const onSignInNeeded = vi.fn();
    const adminFetch = createAdminFetch({
      fetch: (request) => {
        seen.push(request);
        return Promise.resolve(response());
      },
      getCsrfToken: () => "tok",
      onSignInNeeded,
    });
    return { adminFetch, seen, onSignInNeeded };
  }

  it("sends the CSRF header on unsafe methods only, with same-origin credentials", async () => {
    const { adminFetch, seen } = setup(() => new Response("{}", { status: 200 }));
    await adminFetch(`${BASE}/dashboard`);
    await adminFetch(`${BASE}/tips/bulk-discard`, { method: "POST", body: "{}" });
    expect(seen[0]?.headers.has(CSRF_HEADER)).toBe(false);
    expect(seen[1]?.headers.get(CSRF_HEADER)).toBe("tok");
    expect(seen[1]?.credentials).toBe("same-origin");
    expect(seen[0]?.headers.get("Accept")).toContain("application/problem+json");
  });

  it("throws ProblemError and asks for sign-in on 401", async () => {
    const { adminFetch, onSignInNeeded } = setup(() =>
      problemResponse(401, { title: "No session" }),
    );
    await expect(adminFetch(`${BASE}/dashboard`)).rejects.toBeInstanceOf(ProblemError);
    expect(onSignInNeeded).toHaveBeenCalledWith("expired", expect.any(ProblemError));
  });

  it("does not prompt when the session probe itself answers 401", async () => {
    const { adminFetch, onSignInNeeded } = setup(() =>
      problemResponse(401, { title: "No session" }),
    );
    await expect(adminFetch(`${BASE}/auth/me`)).rejects.toBeInstanceOf(ProblemError);
    expect(onSignInNeeded).not.toHaveBeenCalled();
  });

  it("asks for step-up on reauth_required", async () => {
    const { adminFetch, onSignInNeeded } = setup(() =>
      problemResponse(401, { type: "/problems/reauth-required", title: "Step up" }),
    );
    await expect(
      adminFetch(`${BASE}/staff/1`, { method: "PATCH", body: "{}" }),
    ).rejects.toMatchObject({
      code: "reauth_required",
    });
    expect(onSignInNeeded).toHaveBeenCalledWith("reauth", expect.any(ProblemError));
  });

  it("passes a 412 through as a stale problem without a sign-in prompt", async () => {
    const { adminFetch, onSignInNeeded } = setup(() => problemResponse(412, { title: "Changed" }));
    await expect(
      adminFetch(`${BASE}/claims/1/review`, { method: "POST", body: "{}" }),
    ).rejects.toMatchObject({
      isStale: true,
    });
    expect(onSignInNeeded).not.toHaveBeenCalled();
  });

  it("turns a network failure into a ProblemError", async () => {
    const adminFetch = createAdminFetch({
      fetch: () => Promise.reject(new TypeError("offline")),
      getCsrfToken: () => null,
      onSignInNeeded: vi.fn(),
    });
    await expect(adminFetch(`${BASE}/dashboard`)).rejects.toBeInstanceOf(ProblemError);
  });
});

describe("session", () => {
  it("requires step-up once the login is 15 minutes old or unreadable", () => {
    const login = "2026-01-01T10:00:00Z";
    const at = Date.parse(login);
    expect(needsStepUp(login, at + STEP_UP_WINDOW_MS - 1)).toBe(false);
    expect(needsStepUp(login, at + STEP_UP_WINDOW_MS)).toBe(true);
    expect(needsStepUp("not a date", at)).toBe(true);
  });

  it("creates independent stores", () => {
    expect(createSessionStore()).not.toBe(createSessionStore());
  });
});

describe("urls", () => {
  it("only accepts relative return paths on the console", () => {
    expect(sanitizeReturnTo("/admin.html#/queue")).toBe("/admin.html#/queue");
    expect(sanitizeReturnTo("https://evil.test/")).toBe("/");
    expect(sanitizeReturnTo("//evil.test/")).toBe("/");
    expect(sanitizeReturnTo("/\\evil.test")).toBe("/");
    expect(sanitizeReturnTo("/a\nb")).toBe("/");
    expect(sanitizeReturnTo("/auth/logout")).toBe("/");
    expect(sanitizeReturnTo("/admin/api/v1/audit/export")).toBe("/");
    expect(sanitizeReturnTo(null)).toBe("/");
  });

  it("builds the login and export URLs", () => {
    expect(loginUrl("/admin.html#/tips")).toBe(
      "/admin/api/v1/auth/login?return_to=%2Fadmin.html%23%2Ftips",
    );
    expect(auditExportUrl(null, null)).toBe("/admin/api/v1/audit/export");
    expect(auditExportUrl("2026-01-01", "2026-02-01")).toBe(
      "/admin/api/v1/audit/export?from=2026-01-01&to=2026-02-01",
    );
  });
});
