# Deploying The Blacklist

Everything here was written offline and has **not been run**. Expect to fix small things on first start; items marked `UNVERIFIED` in the files are the likely places. Spec: `docs/01-foundation-data-model/compose-topology.md`, `docs/08-ops-legal-trust/`.

All commands run from the repository root. Scripts carry no executable bit: run them with `sh`. Needs Docker Engine with Compose ≥ 2.24.4.

## 1. Development (no GPU, no models, no secrets to set up)

```sh
docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.dev.yml up --build   # or: make dev
```

- Public site: <http://localhost:8080/>; console: <http://localhost:8080/admin.html> (signed in as `dev-admin` by the OIDC dev bypass).
- API directly: <http://localhost:8000/healthz>; Postgres: `localhost:5432` (passwords in `deploy/dev/secrets/`, dev-only and committed on purpose).
- Starts postgres, `migrate` and `db-roles` (one-shots), api, worker (CPU build) and caddy. Models are faked (`inference.fake`, `chain.fake`, `teacher.stub`), fetching replays fixtures, objects go to a volume directory.
- No `.env` is needed. `make dev-reset` deletes the dev volumes.

## 2. Personal or production host

One-time setup, in order:

1. **Host**: NVIDIA driver branch 580 and the NVIDIA Container Toolkit; `sops`, `age`, `python3`. Disk encryption for `DATA_ROOT`.
2. **Variables**: `cp .env.example .env` and fill in every `TODO(owner)` line. Do not add `BB_…` variables (only `BB_PROFILE`): bb-core refuses unknown ones.
3. **Directories**: `sudo sh deploy/host/prepare-host.sh` (creates `/srv/blacklist/*` with the right owners).
4. **Secrets**:
   - `age-keygen -o /etc/blacklist/age.key` (mode 0600, root); put the public key into `.sops.yaml`, plus a second offline recipient.
   - `cp config/secrets.example.yaml config/secrets.enc.yaml`, replace every `change-me`, then `sops --encrypt --in-place config/secrets.enc.yaml`.
   - `sudo sh deploy/secrets/render-secrets.sh` decrypts into tmpfs `/run/blacklist/secrets` (one file per consumer, group `10900`). Install `deploy/host/systemd/blacklist-secrets.service` so this happens at boot.
5. **Models**: download the files listed in `deploy/models.lock` into `/srv/blacklist/models/`, write each real SHA-256 into the lock file, and set `sha256` under `[inference.embed]` / `[inference.rerank]` in the profile TOML. Set `LLAMA_CPP_REF` in `.env`.
6. **Build**: `make build`.
7. **Object store**: `docker compose --env-file .env -f deploy/docker-compose.yml up -d objstore`, then `sh deploy/garage/bootstrap.sh`. It prints the access keys once: put them into the sops file and render the secrets again.
8. **Identity provider**: copy `deploy/authelia/users_database.example.yml` to `/srv/blacklist/idp-data/users_database.yml` (owner `10002`, mode 0600) and set real users.
9. **Start**: `make up`. Order is enforced: postgres → `migrate` → `db-roles` → api, worker → caddy.
10. **Personal mode (local CA)**: after the first start, restart with `COMPOSE_EXTRA="-f deploy/docker-compose.personal.yml"` so the API trusts Caddy's CA, and trust `/srv/blacklist/caddy-data/caddy/pki/authorities/local/root.crt` on your devices.
11. **Host services** (edit `WorkingDirectory=/opt/the-blacklist` to the checkout):
    - GPU agent: `deploy/gpu-agent/` (unit + `/etc/blacklist/gpu-agent.env`). Without it the teacher and trainer never start; analysis still runs.
    - Backups: `deploy/backup/systemd/` (nightly 03:15 UTC, hourly journal). Mount the USB drive at `BACKUP_REPO_DIR`, `touch` the marker `.blacklist-backup-target` on it and `chown 10001:10001` it.
    - Host checks: `deploy/host/systemd/blacklist-host-checks.timer`.
    - Egress filter: `nft -f deploy/host/nftables-egress.nft`.

Profiles: default = core + metrics; `obs-logs` adds Loki and Alloy; `tools` = `cli`, `backup`; `teacher` and `train` are started only by the GPU agent. HNSW build window: add `-f deploy/docker-compose.maint.yml`.

Everyday commands: `make ps`, `make logs S=worker`, `make cli ARGS="gpu status"`, `make backup-quick` (before a migration), `make secrets` after editing the sops file (then restart the affected services).

## 3. What is where

| Path | What |
|---|---|
| `docker-compose.yml` | The topology: services, networks, limits, health checks, secrets |
| `docker-compose.{dev,personal,maint}.yml` | Overrides |
| `images/*/Dockerfile` | All images; build context is the repository root |
| `caddy/` | `Caddyfile` (shared snippets) + one entry file per `EDGE_MODE`; `robots.txt` |
| `postgres/` | Server settings, first-start role bootstrap, role passwords |
| `garage/`, `authelia/`, `prometheus/`, `grafana/`, `loki/`, `alloy/` | Third-party service configuration |
| `backup/` | In-container scripts, host wrapper, timers |
| `gpu-agent/` | Host service that switches GPU mode (protocol in the file header) |
| `host/` | Directory setup, host checks, nftables rules, boot units |
| `secrets/render-secrets.sh` | sops → tmpfs |
| `models.lock` | Hash lock of third-party model files |
| `ci/compose-policy.sh` | Policy check used by CI |

## 4. Design notes

- **Secrets** are files under `/run/secrets`, never environment values. bb-core processes read one YAML (`BB_SECRETS_FILE`); third-party services read one file per value. Containers run as non-root and read them through the supplementary group `SECRETS_GID`.
- **No Docker socket in any container.** GPU mode switching is done by the host agent.
- **Only Caddy publishes ports.** `app`, `data`, `model`, `obs` are internal networks; only `worker` and `backup` are on `egress`.
- **Rust images** build with `cargo build --release --locked -p <crate>`; `REQUIRE_LOCKFILE=true` makes a missing `Cargo.lock` fatal (the dev override relaxes it).
- **Worker image and ONNX Runtime**: two targets, `cpu` (Debian slim) and `cuda` (NVIDIA CUDA 12 + cuDNN runtime, cargo feature `cuda`). The `ort` crate downloads prebuilt ONNX Runtime at build time; the provider libraries are copied next to the binary. Alternative if that fails: bake a chosen ONNX Runtime into the image and set `ORT_DYLIB_PATH`. Details and what is unverified: header of `images/worker/Dockerfile`.
- **Alerts**: conditions are Prometheus rules (`prometheus/rules/`); Grafana sends the notifications (no Alertmanager).

## 5. Open items for the owner

Placeholders to fill (nothing here was invented):

- `.env`: `PUBLIC_HOST`, `ADMIN_HOST`, `EDGE_BIND_ADDR`, `ACME_EMAIL`, `CRAWLER_CONTACT_EMAIL`, `CRAWLER_CONTACT_URL`, `UTC_OFFSET_MINUTES`, `LLAMA_CPP_REF`, `ALERT_*`.
- `.sops.yaml`: both age recipients. `config/secrets.enc.yaml`: every value.
- `deploy/models.lock`: every `sha256`; `repo`/`file` of the GGUF and opus-mt entries. Then the two `sha256` keys in the profile TOML.
- Image digests: every `# TODO(owner): pin by digest` (compose file, Dockerfiles), recorded in `deploy/release.lock`. Third-party tags were chosen from memory and must be checked: Garage `v2.0.0`, Authelia `4.39.1`, Prometheus `v3.4.0`, Grafana `12.0.1`, Loki `3.4.2`, Alloy `v1.8.0`, exporters, `nvidia/cuda`, Rust, uv.
- Grafana: the push channel for `page` alerts (both severities go to e-mail until then), SMTP settings, and a network route for delivery (Grafana is on internal networks only).
- Authelia users file; GitHub Actions pinned by commit SHA; the self-hosted runner for `box-gates.yml`.

Known gaps:

- **Trainer**: `train/` has no entry point yet; the image runs `python -m blacklist_train <stage>`. The agent ↔ worker contract for `model.train` (agent header) must be matched by the worker's handler.
- **OIDC with the local CA**: depends on the API's TLS roots honouring `SSL_CERT_FILE`.
- **`MemoryNearLimit`** needs per-container memory metrics (cAdvisor), which the topology does not include. `SiteDown` needs an off-box heartbeat. `CertExpiry` needs a Caddy certificate metric.
- **CLI commands** used by runbooks and workflows but not in `bb-cli` yet: `seed`, `eval …`, `snapshots verify`, `model verify`, `journal replay`.
- **Dev**: `models/bge-m3/tokenizer.json` is absent, so real chunk token counts are not available in the dev profile; all connectors are disabled there.
- **Restore** is manual, following `docs/08-ops-legal-trust/backup-dr.md`; there is no restore script.
