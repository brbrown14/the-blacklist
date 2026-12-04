# Tech stack — operations, security, trust

Versions are pinned by digest or lock file in Phase 0 (see `../00-system-architecture/tech-stack.md`; † = line not confirmed against upstream while writing).

| Tool | Line | Used for | Why | Rejected |
|---|---|---|---|---|
| Caddy | 2.x | TLS, static files, reverse proxy, security headers | Automatic certificates, one small config | nginx + certbot |
| Caddy rate-limit module | † | Edge rate limiting (optional) | Second layer in front of `tower_governor` | Relying on it alone; *unverified* which module to use |
| Authelia | 4.x † | Staff OIDC, forward-auth for Grafana | Small footprint (ADR G-09) | Keycloak, Authentik |
| Prometheus | current | Metrics store, scraping | Standard pull model | VictoriaMetrics (fine, no need) |
| Grafana | current | Dashboards **and alerting** | One container less than Prometheus + Alertmanager (O-04) | Alertmanager |
| node-exporter, postgres-exporter | current | Host and database metrics | — | — |
| NVIDIA GPU exporter | † (`nvidia_gpu_exporter` using `nvidia-smi`, or DCGM exporter if it supports Pascal on driver 580 — *unverified*) | GPU metrics, read together with `bb_gpu_mode` (which of `worker`, `teacher`, `trainer` holds the card) | An `nvidia-smi`-based exporter has the fewest requirements | — |
| Loki + Alloy | current, optional profile | Log search | Only when needed; Docker logs suffice at first | ELK |
| Off-box heartbeat | any external uptime checker, or a cron job on another machine | Detect whole-host outage | Monitoring on the host cannot report its own death | — |
| restic | current | Encrypted, deduplicated off-box backups | Client-side encryption; many backends | borg (SSH only), rsync |
| rclone | current | Sync between Garage and backup staging | S3 → directory with checksums | `aws s3 sync` |
| `pg_dump` / `pg_restore` | 16 | Logical backups | Portable, simple at this size | pgBackRest (later, if the database outgrows nightly dumps) |
| sops + age | current | Secret file encryption | No server | Vault |
| gitleaks | current | Secret scanning in CI | — | — |
| cargo-deny, cargo-audit | current | Rust advisories, licences, bans | — | — |
| npm audit | bundled | JS advisories | — | — |
| Trivy | current | Image vulnerability scan | — | Grype (equivalent) |
| syft | current | SBOM per release | — | — |
| nftables | distro | Host firewall, egress deny rules | — | ufw (thin wrapper; fine as an alternative) |
| fail2ban or sshguard | distro | SSH brute-force damping | — | — |
| WireGuard (optional) | kernel | Private path to SSH and the admin hostname | O-05 | Public admin hostname only |
| LUKS | distro | Disk encryption at rest | R-10 | none |
| chrony | distro | Time sync | — | — |
| systemd timers and services | distro | Backup, host checks, journal upload; `bb-gpu-agent` (starts/stops `teacher` and `trainer` on the worker's request, 01) | Runs even if Compose services are down; keeps the Docker socket out of every container | cron in a container; mounting the Docker socket into `worker` |
| k6 | current | Load test (p95 < 300 ms at 200 RPS for band pages) | Source plan | — |
| CI system | the repository host's CI + one self-hosted runner on the box for GPU jobs | Build, test, scan, eval gates (Gate A on CPU INT8 in ordinary CI; Gate B/R on the box) | — | — |
| Upstream DDoS proxy (optional) | — | Absorb volumetric attacks | O-06; decision deferred | — |
