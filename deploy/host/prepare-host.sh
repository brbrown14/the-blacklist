#!/bin/sh
# Creates the data directories the Compose volumes bind to, with the owners
# the containers run as. Run once as root, and again after adding a volume:
#   sudo sh deploy/host/prepare-host.sh [DATA_ROOT]
# Idempotent. It creates and chowns directories; it deletes nothing.
set -eu

DATA_ROOT="${1:-${DATA_ROOT:-/srv/blacklist}}"

if [ "$(id -u)" -ne 0 ]; then
    echo "prepare-host: run as root" >&2
    exit 1
fi

# mk <owner> <mode> <name>
mk() {
    mkdir -p "$DATA_ROOT/$3"
    chown "$1" "$DATA_ROOT/$3"
    chmod "$2" "$DATA_ROOT/$3"
}

mkdir -p "$DATA_ROOT"
chmod 0755 "$DATA_ROOT"

mk 999:999     0700 pgdata          # postgres
mk 10003:10003 0700 garage-meta     # objstore
mk 10003:10003 0700 garage-data
mk 10002:10002 0700 idp-data        # authelia
mk 472:0       0750 grafana-data
mk 65534:65534 0750 prom-data
mk 10001:10001 0750 loki-data
mk 10001:10001 0750 caddy-data
mk 10001:10001 0750 caddy-config
mk 10001:10001 0750 worker-tmp
mk 10001:10001 0750 worker-cache
mk 10001:10001 0750 trainer-tmp
mk 10001:10001 0700 backup-staging
mk 10001:10001 0755 models          # base weights; read-only in containers
# Written by the backup container (10001) and by root (gpu agent, host
# checks); read by node-exporter (65534).
mk 10001:10001 0755 textfile

echo "prepare-host: directories are ready under $DATA_ROOT"
echo "Next: sh deploy/secrets/render-secrets.sh   (see deploy/README.md)"
