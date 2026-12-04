# Authentication and authorisation

Staff only. The public site has no accounts.

## Identity provider

Authelia (`idp`, ADR G-09) on `https://<admin_host>/auth/`, acting as an OpenID Connect provider. `bb-api` is a confidential client using the authorisation-code flow with PKCE (S256). Users are defined in Authelia's users file; there is no self-registration.

| Setting | Value |
|---|---|
| Client ID | `blacklist-admin` |
| Redirect URI | `https://<admin_host>/admin/api/v1/auth/callback` |
| Scopes | `openid profile email` |
| Token endpoint auth | `client_secret_basic` |
| Authelia policy for this client | `two_factor` (TOTP or WebAuthn) |
| ID token signing | RS256, keys from the discovery document, cached 1 h |
| Authelia session | 1 h inactivity, 8 h maximum, no "remember me" |

## Login flow

```mermaid
sequenceDiagram
  autonumber
  participant B as Browser
  participant A as bb-api (admin)
  participant I as Authelia
  participant DB as Postgres
  B->>A: GET /admin/api/v1/auth/login?return_to=/queue
  A->>DB: create pre-login session {state, nonce, pkce_verifier, return_to}
  A-->>B: 302 to I /authorize (state, nonce, code_challenge S256) + Set-Cookie
  B->>I: authenticate (password + second factor)
  I-->>B: 302 to callback?code&state
  B->>A: GET /auth/callback?code&state
  A->>DB: load pre-login session, compare state
  A->>I: POST /token (code, code_verifier, client secret)
  I-->>A: id_token
  A->>A: verify signature, iss, aud, exp, nonce, amr
  A->>DB: SELECT staff_user WHERE oidc_sub = sub AND active
  alt known and active
    A->>DB: rotate session ID, store {staff_user_id, role, csrf_token, login_at}
    A->>DB: audit auth.login
    A-->>B: 302 to return_to
  else unknown or inactive
    A->>DB: audit auth.denied
    A-->>B: 403 page
  end
```

Checks on the ID token:

- `iss`, `aud`, `exp`, `iat` (≤ 5 min skew), `nonce`.
- **MFA**: the `amr` claim must show a second factor. The exact values Authelia emits are *unverified* and are fixed in Phase 5 by reading a real token; if `amr` proves unreliable, the fallback is that the client's Authelia policy is `two_factor` and no weaker policy can issue tokens for this client.
- `return_to` must be a relative path on the admin host. Anything else becomes `/`.

## Provisioning

Authelia answers "who is this"; `staff_user` answers "what may they do". A successful OIDC login for a `sub` that is not in `staff_user` is refused. Accounts are created in two steps by an admin:

1. Add the user to Authelia's users file (password set through Authelia's reset flow, second factor enrolled at first login).
2. `bb-cli staff add --oidc-sub <sub> --email … --role reviewer`, or the Staff screen.

Roles are not read from OIDC claims. Deactivating `staff_user.active` takes effect on the user's next request, since the row is loaded on every request (one primary-key lookup).

The first admin is created by `bb-cli staff add --role admin` on the host.

## Sessions

`tower-sessions` with a Postgres store (table in schema `tower_sessions`, role `bb_api_admin`).

| Property | Value |
|---|---|
| Cookie name | `__Host-bb_admin` |
| Attributes | `Secure; HttpOnly; SameSite=Lax; Path=/` (no `Domain`, so it is bound to the admin host) |
| Content | Random 128-bit session ID only; data stays server-side |
| Idle timeout | 30 minutes, sliding |
| Absolute lifetime | 8 hours |
| Rotation | New session ID at login and at any role change |
| Logout | `POST /auth/logout` deletes the server-side row and clears the cookie; the console then sends the browser to Authelia's logout URL |
| Step-up | Publish at tier 4, role changes and "reveal contact" require `login_at` within the last 15 minutes; otherwise 401 with `reauth_required`, and the console sends the user through login again |
| Cleanup | Expired rows deleted by a `maint.session_gc` job hourly |

`SameSite=Lax` and not `Strict`: the callback is a cross-site top-level navigation from the provider path and must carry the pre-login cookie.

## CSRF

Three layers; a request must pass all of them.

1. **SameSite=Lax** cookie: not sent on cross-site POST.
2. **Origin check**: for every non-GET request, `Origin` (or `Referer` when `Origin` is absent) must equal `https://<admin_host>`.
3. **Token header**: the session holds a random `csrf_token`, returned by `GET /auth/me`. Every non-GET request must send it in `X-BB-CSRF`. Compared in constant time.

All admin endpoints accept `application/json` only, which also blocks plain HTML form posts. GET endpoints never change state, with one named exception: "reveal contact" is a POST for that reason.

## Permission matrix

`A` = allowed, `–` = denied. `own` = only on items the user has not acted on in the conflicting role.

| Action | admin | reviewer | viewer |
|---|---|---|---|
| View queues, drafts, claims, snapshots | A | A | A |
| View audit log | A | A (own actions and entity history) | – |
| Claim an item (soft lock) | A | A | – |
| Approve / reject claim | A | A | – |
| Add manual claim, reclassify claim | A | A | – |
| Set tier override (downward) | A | A | – |
| Set tier override (upward, rules permitting) | A | A | – |
| Publish T1 / T3 | A | A | – |
| First approval T4 | A | A | – |
| Second approval T4 | A (not own first approval) | A (not own first approval) | – |
| Unpublish | A | A | – |
| Republish a withdrawn assessment | A | – | – |
| Decide merge candidate | A | A | – |
| Undo merge | A | A (within 7 days of the merge) | – |
| Triage tip, accept URL | A | A | – |
| Move dispute to investigating / resolve | A | A | – |
| Reveal dispute contact | A | A (only for disputes they are handling) | – |
| Request re-analysis (`analysis.run`) | A | A | – |
| Answer a spot check | A | A | – |
| Approve or reject a model update (step-up) | A | – | – |
| Dismiss the review-load banner for the week | A | A | – |
| Edit lexicon | A | propose (creates inactive term) | – |
| Edit source reputation, independence groups, enable/disable domain | A | – | – |
| Manage staff users and roles | A | – | – |
| Export audit log | A | – | – |
| View Grafana | A | – | – |

Implementation: an enum `Permission` and a function `allowed(role, permission) -> bool` in `bb-api::auth::permissions`, the only place the matrix exists in code. Handlers declare their permission through an extractor: `RequirePermission<{ Permission::PublishAssessment }>`. A unit test iterates role × permission against a table copied from this document; a router test fails if any admin route lacks the extractor.

Row-level conditions ("not own first approval", "own disputes") are checked in the review service, since they need the row.

## Brute force and lockout

Handled by Authelia (regulation: 3 failed attempts in 2 minutes → 5-minute ban, *unverified* defaults to be set explicitly). `bb-api` adds a rate limit on `/auth/login` and `/auth/callback` of 10 per minute per IP.

## Headers on the admin host

`Strict-Transport-Security: max-age=63072000; includeSubDomains`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `X-Robots-Tag: noindex, nofollow`, `Cache-Control: no-store` on all API responses, and the CSP in [console-ux.md](console-ux.md).

## Network exposure

The admin hostname is public DNS with TLS, protected by OIDC. Option recorded in R-06: restrict it to a WireGuard or Tailscale interface in Caddy if staff are few and fixed. Default is OIDC + MFA without a network restriction.
