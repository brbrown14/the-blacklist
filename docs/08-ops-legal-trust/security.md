# Security

## Assets

| ID | Asset | Why it matters |
|---|---|---|
| A1 | **Integrity of published assessments and claims** | A forged or altered rating is the worst outcome: harm to a band, loss of all trust |
| A2 | Review state, audit log | Proof of who published what and why |
| A3 | Dispute contact e-mails, tip contents, client hashes | Personal data of people who may be at risk of harassment from either side |
| A4 | Staff identities and sessions | Reviewers are targets |
| A5 | Unpublished drafts, the reference set, teacher labels (`train_label`) and trained models | Serious labels not yet reviewed; defamatory if leaked. The reference set and `train_label` hold judgements about named bands and members; a trained model's data manifest points at them |
| A10 | **Integrity of the model registry** (`model_version`, `models` bucket) | A swapped or poisoned model file changes every result it touches, at scale |
| A6 | Snapshots of cited pages | The evidence itself; must stay available and unaltered |
| A7 | Secrets: database passwords, API tokens, age key, restic password | |
| A8 | Availability of the public site | Lower priority than integrity |
| A9 | The host's good standing with sources (IP reputation, API keys) | A banned crawler loses data |

## Actors

| Actor | Goal | Capability |
|---|---|---|
| Hostile subject (a band, label or fan base that was rated) | Remove or discredit a rating; identify and harass staff or people who filed disputes and tips | Legal threats, coordinated tips and disputes, social engineering, DDoS, moderate technical skill |
| Ideological attackers (far-right actors who oppose the site) | Take the site down, dox staff, plant false evidence | DDoS, credential attacks, web attacks, poisoned pages on sites they control |
| Brigaders (any side) | Get a specific band rated up or down | Mass `request-analysis`, tips and disputes; edits to Wikipedia and other open sources |
| Source poisoner | Make the system produce a false claim, or poison training data | Controls or edits a page we crawl; can embed text aimed at a classifier, or prompt-injection text aimed at the overnight teacher |
| Opportunistic attacker | Any foothold | Scanners, known CVEs, credential stuffing |
| Insider or compromised reviewer account | Publish or suppress wrongly | Valid session |
| Supply chain | Code execution | Malicious crate, npm package, image or model file |

## Threats and controls (STRIDE)

| # | Category | Threat | Controls | Where |
|---|---|---|---|---|
| S1 | Spoofing | Stolen or phished staff login | OIDC with WebAuthn or TOTP required; short sessions (8 h, idle 30 min); admin hostname separate; login alerts | 05 |
| S2 | Spoofing | Someone claims to be a band to dispute or to get a rating withdrawn | Disputes never change a rating by themselves; identity is weighed as evidence, not trusted; verification steps in [public-policies.md](public-policies.md) | 05, policy |
| S3 | Spoofing | Forged `X-Forwarded-For` to dodge rate limits | Caddy sets the client address; `api` trusts it only from the `edge` network peer | 06 |
| T1 | Tampering | Direct change of an assessment or claim in the database | Separate DB roles (public role cannot write review state); publish-guard trigger; hash-chained append-only `audit_log`; chain head exported off-box hourly | 01, 05 |
| T2 | Tampering | Poisoned source page creates false evidence | Verbatim quote + snapshot; source reputation and independence groups; ≥2 independent sources for T4; human review for T1/T3/T4 (before publishing once public; after the automatic first pass in personal mode, G-14); open-edit sources (Wikipedia, tags, forums) are low weight and never decisive alone | 04, 05 |
| T3 | Tampering | Injected text in fetched pages | **Run time:** no generative model, so nothing follows instructions (G-15); what remains is adversarial text written to trip a classifier. Quotes are byte slices of the source (Gate 1 invariant), S5 verifies with a different model, hard rules, review. **Teacher (offline):** prompt injection still applies to Qwen3; text is delimited data with nonce delimiters, schema-constrained output, verbatim locator and the teacher's own entailment pass; chunks flagged by the injection regex are excluded from teacher sampling; teacher labels are only training data and are overridden by clicks. The injected-instruction detector still flags chunks for reviewers | 04, 07 |
| T3a | Tampering | Training-data poisoning (many planted pages to teach the chain a wrong pattern) | No self-training (G-17); per-entity caps in teacher sampling; promotion gate with zero T3/T4 false positives on reviewed negatives and owner approval for any T1/T3/T4 change; data manifest per model makes a poisoned slice traceable; rollback per stage | 07 |
| T4 | Tampering | Snapshot altered after the fact | Content-addressed keys; `content_hash` re-verified on read by the admin view and by a weekly scrub job | 02, 01 |
| T5 | Tampering | Malicious or swapped model file or dependency | Third-party weights hash-locked in `models.lock`; trained models hash-verified against their `model_version` row on every load; the worker refuses any file whose hash is in neither; `models` bucket writable only by the trainer's role; `cargo deny`; lock files; image digests; no install scripts at run time | here |
| R1 | Repudiation | A reviewer denies an action; the project cannot show why a rating was published | `review_action` + `audit_log` with actor, before/after, reason; override requires a written reason (CHECK) | 05 |
| I1 | Information disclosure | Drafts or unreviewed claims leak through the public API | Public router uses role `bb_api_public`, which can read only `public_*` views; admin routes only on the admin hostname and checked in the binary (G-11) | 01, 06 |
| I2 | Information disclosure | Dispute contacts leak | `contact_enc` encrypted with a data key held only by `api`; never logged; shown to admins only; deleted on schedule | 05, here |
| I3 | Information disclosure | Staff identities exposed | No staff names on the public site unless the person chooses; domain registration through a privacy-preserving registrar where lawful (but see OD-5: a publisher identity may be legally required) | policy |
| I4 | Information disclosure | Logs contain personal data or page bodies | Log policy in [observability.md](observability.md); CI test greps log output of the test suite for e-mail and IP patterns | here |
| I5 | Information disclosure | Backup theft | restic encryption; repository password and age key not stored with the repository | here |
| D1 | Denial of service | Volumetric or application-layer flood | Caddy rate limiting and connection limits; cacheable public responses with `Cache-Control` and ETags; static prerendered pages keep working when `api` is saturated; optional upstream DDoS proxy (O-06) | 06, here |
| D2 | Denial of service | `request-analysis` used to burn crawl budget or flood the `analysis` queue | Captcha + per-client and global quotas; requests only raise priority, capped; unknown bands cannot be created by the public. Analysis itself is cheap (seconds per band, G-15) | 06 |
| D3 | Denial of service | Queue or disk exhaustion through crawl expansion | Frontier caps, per-domain budgets, body size cap (10 MB), disk guard job | 02, 01 |
| D4 | Denial of service | Reviewer queue flooding with disputes and tips | Captcha, rate limits, one open dispute per band per claimant, tips are leads only; the tip form can be closed by a config switch | 05, 06 |
| E1 | Elevation of privilege | Web vulnerability in `api` (injection, deserialisation) | Rust, `sqlx` bound parameters only, `deny_unknown_fields`, body size limits, no shell-outs; distroless image, read-only root, no capabilities | 01, 06 |
| E2 | Elevation of privilege | Container escape or lateral movement | `cap_drop: ALL`, `no-new-privileges`, non-root, no Docker socket anywhere, internal networks, per-service DB roles. GPU mode switches are done by the host service `bb-gpu-agent`, which reads only the desired mode from the `gpu_mode` table and can only start or stop `teacher` and run `trainer` (fixed commands, no arguments taken from the database beyond a stage name from a fixed list) | 01 |
| E3 | Elevation of privilege | Crawler used to reach internal services (SSRF) | See "Crawler as SSRF surface" | 02 |
| E4 | Elevation of privilege | Headless Chromium exploited by a hostile page | Feature off by default; when on, runs in its own container with no access to `data` or `model` networks, seccomp default profile, fresh profile per page | 02 |
| E5 | Elevation of privilege | Self-hosted CI runner executes untrusted code on the host | Runner accepts jobs only from protected branches and the owner's pull requests in the private repository; runs as an unprivileged user with access to the `eval` stack only | 07, here |

## Network exposure

| Listener | Bound to | Reachable from | Notes |
|---|---|---|---|
| Caddy 443 (HTTP/2, HTTP/3) | all interfaces | Internet | The only application listener |
| Caddy 80 | all interfaces | Internet | Redirect to HTTPS and ACME HTTP-01 only |
| SSH 22 (or a non-default port) | all or VPN interface | Allow-listed addresses or WireGuard peers | Keys only; no root login; `fail2ban` or equivalent |
| Everything else | Compose internal networks | Other containers on the same network | Nothing published to the host in production |

Host firewall (nftables): default drop inbound; allow established, 80, 443, SSH per the rule above, ICMP echo rate-limited. Docker's own rules are kept from opening anything else by never using `ports:` except on `caddy` (CI checks the Compose file for this).

Outbound: `worker` and `backup` only. A host-level nftables rule on the `egress` bridge drops traffic to private, loopback, link-local and the host's own addresses as a second layer under the application SSRF guard.

## Caddy outline

Two site blocks. Hostnames are placeholders until OD-1.

```
{
    email ops@<domain>
    servers { trusted_proxies static <none unless a DDoS proxy is used> }
}

<public-host> {
    encode zstd gzip
    header {
        Strict-Transport-Security "max-age=63072000; includeSubDomains; preload"
        X-Content-Type-Options "nosniff"
        Referrer-Policy "no-referrer"
        X-Frame-Options "DENY"
        Permissions-Policy "geolocation=(), camera=(), microphone=(), interest-cohort=()"
        Cross-Origin-Opener-Policy "same-origin"
        Cross-Origin-Resource-Policy "same-origin"
        Content-Security-Policy "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"
        -Server
    }
    @api path /api/v1/*
    handle @api {
        request_body { max_size 64KB }
        reverse_proxy api:8000
    }
    @admin path /admin/*
    handle @admin { respond 404 }
    handle {
        root * /srv/web
        try_files {path} {path}/index.html /index.html
        file_server { precompressed zstd br gzip }
    }
    handle /healthz { respond 200 }
    # access log: JSON to stdout, client address removed by a log filter (see the log policy)
    log { output stdout  format json }
}

<admin-host> {
    # same headers; CSP as above
    forward_auth /grafana/* idp:9091 { uri /api/authz/forward-auth }
    handle /admin/api/v1/* { reverse_proxy api:8000 }
    handle /auth/*         { reverse_proxy idp:9091 }
    handle /grafana/*      { reverse_proxy grafana:3000 }
    handle                 { root * /srv/web  try_files {path} /admin/index.html  file_server }
}
```

Notes:

- **CSP** has no `unsafe-inline` and no third-party origins. The web build must not inline scripts or styles (Vite config in 06). If a third-party captcha is chosen (OD-3), its origins are added to `script-src`, `frame-src` and `connect-src` on the pages that need it only; the default answer to OD-3 (self-hosted proof of work) needs no change.
- No third-party fonts, analytics or embeds. Evidence links open with `rel="noopener noreferrer nofollow"`; `Referrer-Policy: no-referrer` keeps visitors' reading habits away from the linked sites.
- Rate limiting at the edge needs a Caddy module that is not in the stock build (*unverified*: which module and whether it is maintained); if not used, `tower_governor` in `api` is the only limiter and Caddy only caps connections and body size. Decided in Phase 6.
- The admin hostname is not linked from the public site and returns nothing useful without a session. It may additionally be restricted to the VPN (O-05).
- TLS: Caddy defaults (TLS 1.2+), OCSP stapling, automatic certificates. CAA record set to the ACME issuer in use.

## Secrets handling

The inventory and rotation periods are in `../01-foundation-data-model/config-and-secrets.md`. Operational rules:

| Rule | Detail |
|---|---|
| One encrypted file | `config/secrets.enc.yaml`, sops with age recipients: the host key and the owner's offline key |
| Decryption | At container start, into tmpfs `/run/secrets/bb.yaml`; never into environment variables |
| Age private key custody | `/etc/blacklist/age.key` (root, 0400) on the host; a copy on an offline medium kept away from the machine; a second offline copy in a different place. Without it, neither secrets nor backups can be read |
| restic password | In the sops file and on the same offline media as the age key |
| No secrets in CI logs | CI uses its own minimal set (no production credentials); secret scanning (`gitleaks`) runs on every push |
| Rotation | Runbook "Key rotation"; all sessions invalidated on session-key rotation after a suspected compromise |
| Staff offboarding | Disable in Authelia, set `staff_user.active = false`, rotate shared secrets the person could read |

## Dependency, image and model policy

| Area | Policy | Check |
|---|---|---|
| Rust crates | `Cargo.lock` committed; `cargo deny`: advisories (deny), licences (allow-list: MIT, Apache-2.0, BSD, ISC, Zlib, Unicode, MPL-2.0), bans (duplicate major versions warned, `openssl-sys` banned in favour of rustls), sources (crates.io only) | CI, plus a weekly scheduled run |
| npm packages | `package-lock.json` committed; `npm ci --ignore-scripts`; `npm audit --omit=dev` (high and critical fail); no post-install scripts | CI |
| Python (eval and training) | `uv.lock`; only in the `bb-trainer` image, which runs as a job container with no network egress except to the object store and Postgres; never in `api` or `worker` images | CI |
| Base and third-party images | Pinned by digest in `deploy/release.lock`; updated by a monthly pull request; scanned with Trivy (critical/high with a fix available fail) | CI |
| Own images | Multi-stage, distroless or slim, non-root, no shell in `api` and `cli` images; SBOM generated (`syft`) and kept with the release | CI |
| llama.cpp | Built from a pinned tag in our Dockerfile (teacher, embed, rerank); tag bumps go through eval Gate B | 00, 07 |
| ONNX Runtime (`ort`), PyTorch | Pinned versions; bumps go through Gate B and the INT8 parity check (runbook 4) | 00, 07 |
| Model files | Third-party weights: downloaded once from the recorded repository, SHA-256 in `deploy/models.lock`. Trained models: hash in `model_version`, artefacts in the `models` bucket. The worker refuses a file whose hash is in neither. Prefer `safetensors` over pickle-based checkpoints for base weights (pickle can execute code when loaded by the trainer); GGUF and ONNX files are data parsed by llama.cpp and ONNX Runtime, so those parsers' CVEs are followed for the pinned versions | 00 |
| Updates | Security updates within 7 days for exposed components (Caddy, `api` dependencies, Authelia), 30 days otherwise | calendar |
| Package routing | The workstation's Artifactory routing must work, or builds run in containers against public registries, before any install (Phase 0 task 0.1) | — |

## Host hardening

| Item | Setting |
|---|---|
| OS | A stable LTS distribution, minimal install, headless (no desktop on the GPU) |
| Updates | Unattended security upgrades **with the NVIDIA driver packages held on branch 580** (ADR G-05). Kernel upgrades are applied manually after checking that the 580 DKMS module builds; a failed `nvidia-smi` raises an alert |
| Disk | Full-disk encryption (LUKS) with the key entered at boot or held in the TPM; protects data at rest against theft of the machine (R-10). Trade-off: unattended reboot needs TPM unlock or remote unlock (O-08) |
| Accounts | One admin user with sudo; SSH keys only; no password login; root login off |
| Docker | Rootful daemon with `userns-remap` where compatible with the NVIDIA runtime (*unverified* with nvidia-container-toolkit; if incompatible, rely on non-root users inside containers); `live-restore` on; daemon socket not exposed; log rotation as in 01 |
| Kernel settings | `kernel.unprivileged_bpf_disabled=1`, `net.ipv4.conf.all.rp_filter=1`, SYN cookies on, no IP forwarding beyond what Docker needs |
| Time | chrony; clock skew alert (audit timestamps and TLS depend on it) |
| Physical | Machine in a locked room; BIOS password; boot from internal disk only |
| Driver exposure | Driver 580 leaves support around mid-2028. The GPU is reachable only from `worker` (ONNX Runtime, in `inference` mode), `teacher` and `trainer`, one at a time; none of them has outbound internet access, and their inputs are built by our own code; that limits the driver's attack surface until the card is replaced (R-02) |
| Auditing | `auditd` rules for changes under `/etc/blacklist`, `/srv/blacklist` ownership and Docker configuration |

## Crawler as SSRF surface

The worker fetches URLs that come from untrusted places: links in crawled pages, redirect targets, and URLs typed into tips. Requirements on the fetch layer (implemented in 02):

1. **Scheme allow-list**: `https` and `http` only. No `file`, `ftp`, `gopher`, `data`.
2. **Port allow-list**: 80 and 443, unless the connector's source definition lists another.
3. **Resolve, check, then connect to the checked address.** The resolver result is validated and the connection is made to that exact IP (custom `reqwest` DNS resolver), which closes DNS-rebinding races.
4. **Deny ranges** (IPv4 and IPv6, including IPv4-mapped IPv6): loopback, RFC 1918 private, link-local (`169.254.0.0/16`, `fe80::/10`, which covers cloud metadata), CGNAT `100.64.0.0/10`, unique local `fc00::/7`, multicast, unspecified, broadcast, documentation ranges, the Docker bridge subnets, and the host's own public address.
5. **Redirects are followed manually**, at most 5, and every hop passes checks 1–4 and robots again. A redirect to a different registrable domain is recorded on the `source_doc`.
6. **Hostnames**: IDNA-normalised; literal IP URLs are rejected unless a connector explicitly allows them; names resolving to more than one address must have every address pass.
7. **Response limits**: 10 MB body (streamed, cut off), 30 s total time, content-type allow-list (`text/html`, `application/xhtml+xml`, `application/json`, `application/xml`, `text/xml`, `application/rss+xml`, `application/atom+xml`, `text/plain`, `application/pdf`), decompression-bomb guard (ratio cap 100:1).
8. **Tip URLs are never fetched automatically.** A staff member triages the tip; only then is a fetch job enqueued, and it goes through the same guard.
9. **No credentials on generic fetches.** API tokens are attached only by the connector for their own host.
10. **Second layer**: the nftables rule on the `egress` bridge (above).
11. **Tests**: a table-driven test suite with rebinding, redirect-to-private, IPv6-mapped, decimal and octal IP forms, and over-long redirect chains. It is part of the robots/politeness compliance suite that gates Phase 2.

## Abuse and brigading

| Pattern | Response |
|---|---|
| Many tips or disputes about one band in a short time | Automatic grouping in the admin queue; rate limits per client hash and per band; no effect on the rating by volume |
| Wikipedia or tag edits made to move a rating | Open-edit sources are low weight; a claim whose only source is an open-edit page revised in the last 30 days is flagged for the reviewer |
| Mass `request-analysis` | Global daily quota for public-triggered analysis (default 200); captcha; priority cap |
| Harassment of staff through the dispute form | Free text is shown to staff with links disabled and no remote content; an abuse flag closes the dispute without reply |
| Scraping the whole site | Allowed within rate limits (the data is public); bulk export is not offered in v1 |

## Incident response (short form)

| Step | Action |
|---|---|
| Detect | Alert, external report to the security contact (`/.well-known/security.txt`), or anomaly in the audit chain |
| Contain | Emergency unpublish if ratings are affected; rotate the secrets in scope; block at Caddy; stop the `worker` if the crawler is misbehaving |
| Assess | Verify the audit chain against the off-box head; compare published assessments with the last backup |
| Recover | Restore affected rows from backup; re-verify snapshots; redeploy from pinned digests |
| Notify | If personal data was exposed, the GDPR breach clock (72 hours to the authority) may apply: counsel question Q-14 in [legal-and-privacy.md](legal-and-privacy.md) |
| Learn | Written post-incident note in `docs/incidents/`; add a test or alert that would have caught it |

## Security testing

| Test | When |
|---|---|
| Permission matrix tests (every admin route × role) | CI (05) |
| Public role cannot read drafts (database-level test) | CI (01) |
| SSRF suite | CI (02) |
| Compose policy check: no extra `ports`, hardening keys present, digests pinned | CI |
| Header and CSP check against the running stack | CI stack job |
| Dependency and image scans | CI + weekly |
| Manual review against OWASP ASVS level 1 for the public API and level 2 for admin | Phase 7 |
| Restore drill | Phase 0, Phase 7, then quarterly |
