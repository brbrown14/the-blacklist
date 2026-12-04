# Operational architecture

## Exposure

```mermaid
flowchart LR
  net(("Internet")) -->|"443, 80 → redirect"| caddy["caddy<br/>TLS, headers, static web"]
  subgraph host["Host: firewall default-deny inbound except 80, 443, SSH from allow-list"]
    caddy -->|"public host: /api/v1/*"| apiP["api — public router<br/>role bb_api_public"]
    caddy -->|"admin host: /admin/api/v1/*"| apiA["api — admin router<br/>role bb_api_admin"]
    caddy -->|"admin host: /auth/*"| idp["idp (Authelia)"]
    caddy -->|"admin host: /grafana/* behind OIDC"| graf["grafana"]
    worker["worker"] -->|"egress via SSRF guard"| net
    backup["backup (timer)"] -->|"restic, encrypted"| off[("off-box repository")]
  end
```

Only Caddy listens on the network. SSH is key-only and limited to an allow-list (or reachable only over a WireGuard tunnel). Everything else is on internal Compose networks as defined in `../01-foundation-data-model/compose-topology.md`.

## Monitoring flow

```mermaid
flowchart LR
  api -->|"/metrics"| prom["prometheus"]
  worker -->|"/metrics"| prom
  teacher -->|"/metrics (window only)"| prom
  embed -->|"/metrics"| prom
  agent["bb-gpu-agent (host)"] -->|"textfile: mode switches"| nodex
  pgx["postgres-exporter"] --> prom
  nodex["node-exporter"] --> prom
  gpux["nvidia-exporter"] --> prom
  caddy -->|"/metrics (admin listener)"| prom
  prom --> rules["alert rules"]
  rules --> am["Grafana alerting"]
  am -->|"e-mail / push"| owner(("owner"))
  prom --> graf["grafana dashboards"]
  hb["external heartbeat check<br/>off-box, hits /healthz"] --> owner
  subgraph optional["profile obs-logs"]
    alloy["alloy"] --> loki["loki"] --> graf
  end
```

Alerting is done by Grafana's built-in alerting rather than a separate Alertmanager container (O-04). An **off-box** heartbeat is needed because a monitoring stack on the same machine cannot report that the machine is down.

## Backup flow

```mermaid
sequenceDiagram
  participant T as systemd timer (host, 03:15 UTC)
  participant B as backup container
  participant P as postgres
  participant G as objstore (Garage)
  participant R as restic repo (off-box)
  T->>B: docker compose run --rm backup
  B->>P: pg_dump -Fd -j 2 as bb_backup → backup-staging
  B->>B: verify dump (pg_restore --list)
  B->>G: list snapshots bucket, sync pinned + recent objects to staging manifest
  B->>G: sync models bucket (active, retired, candidate artefacts)
  B->>R: restic backup (dump incl. train_label / model_version, objects, model artefacts, config, models.lock, audit head)
  B->>R: restic forget --prune (7 daily, 4 weekly, 6 monthly)
  B->>B: write bb_backup_last_success_timestamp_seconds to textfile collector
```

Details in [backup-dr.md](backup-dr.md).

## Deploy flow

```mermaid
flowchart LR
  pr["pull request"] --> ci["CI: fmt, clippy, tests, sqlx check, cargo deny, eval Gate A, image build + scan"]
  ci --> main["main"]
  main --> tag["release tag"]
  tag --> build["images built, tagged with git SHA, digests recorded in deploy/release.lock"]
  build --> box["on host: bb-deploy <tag>"]
  box --> bk["pre-deploy backup"]
  bk --> mig["migrate (one-shot)"]
  mig --> up["compose up -d api worker caddy"]
  up --> smoke["smoke checks"]
  smoke -->|fail| rb["rollback: previous digests"]
```

Images are built in CI and pulled on the host, or built on the host from the tag when no registry is in use (single machine; O-07). Migrations are backward compatible by one release (`../01-foundation-data-model/migrations.md`), so rollback is "start the previous images".

## Ownership map

| Concern | Requirement set here | Implemented in |
|---|---|---|
| Container hardening | [security.md](security.md) | 01 `compose-topology.md` |
| SSRF guard, robots, politeness | [security.md](security.md) | 02 `fetch-layer.md` |
| Adversarial text (run-time chain) and prompt injection (teacher only) | [security.md](security.md) | 04 `claim-extraction.md`, 07 `continuous-learning.md` |
| Model file integrity (hash-locked weights, registry hashes) | [security.md](security.md) | 00 `model-serving.md`, 01 `schema.md` (`model_version`) |
| GPU mode switching (`bb-gpu-agent`, no Docker socket in containers) | [security.md](security.md), [runbooks.md](runbooks.md) | 01 `compose-topology.md` |
| Learning metrics and alerts (drift, promotions, review load) | [observability.md](observability.md) | 07 `continuous-learning.md`, 05 |
| Staff auth, sessions, permissions | [security.md](security.md) | 05 `authn-authz.md` |
| Public rate limits, captcha | [security.md](security.md) | 06 `abuse-protection.md` |
| Metrics emitted | [observability.md](observability.md) | every crate |
| Audit chain verification | [backup-dr.md](backup-dr.md), [runbooks.md](runbooks.md) | 05 `audit-log.md` |
| Wording rules shown to the public | [public-policies.md](public-policies.md) | 06 `pages.md` |
