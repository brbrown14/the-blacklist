# Tech stack — review and moderation

Versions are pinned in Phase 0 (see `../00-system-architecture/tech-stack.md` for the † convention).

| Tool | Line | Used for | Why this one | Rejected |
|---|---|---|---|---|
| Authelia | 4.x † | OIDC provider with TOTP/WebAuthn | Small, file-backed, enough for a handful of users (G-09) | Keycloak, Authentik (RAM); rolling our own passwords |
| openidconnect (crate) | 4 † | Relying party: discovery, code + PKCE, ID-token validation | Maintained, typed | Hand-written OAuth with `reqwest` |
| tower-sessions + tower-sessions-sqlx-store | current † | Server-side sessions in Postgres | No Redis; sessions revocable by deleting a row | JWT sessions (cannot revoke), cookie-only sessions |
| axum extractors | 0.8 | `RequirePermission`, `StaffUser`, `IfMatch` | Declarative per-route checks | Middleware keyed on path patterns |
| ammonia | 4 † | HTML allow-list sanitiser for snapshots | Mature, html5ever-based | Regex stripping; client-side DOMPurify (runs hostile markup in the console origin) |
| chacha20poly1305 (XChaCha20-Poly1305) | current † | Encrypting `dispute.contact_enc` | Misuse-resistant nonce size, pure Rust | pgcrypto (key would sit in SQL text) |
| sha2, subtle | current | Audit hashes, constant-time compare | — | — |
| serde_jcs or own JCS | † | RFC 8785 canonical JSON | Needed for a reproducible hash | Ad-hoc key sorting |
| utoipa | 5 † | Admin OpenAPI document | Same as public API | — |
| React, TanStack Router/Query, shadcn/ui | as in 06 | Console | Shared with the public app | Separate admin framework |
| Playwright | current | Console end-to-end tests | — | — |
