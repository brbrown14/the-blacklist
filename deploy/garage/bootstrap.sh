#!/bin/sh
# One-time Garage setup: cluster layout, buckets, access keys.
# Run on the host from the repository root, after `objstore` is up:
#   sh deploy/garage/bootstrap.sh
# Idempotent: existing layout, buckets and keys are left alone.
#
# It prints each key's id and secret ONCE. Put them into
# config/secrets.enc.yaml (`sops config/secrets.enc.yaml`):
#   bb-api     -> api.secrets.s3_access_key / s3_secret_key
#   bb-worker  -> worker.secrets.…
#   bb-cli     -> cli.secrets.…
#   bb-trainer -> trainer.secrets.…
#   bb-backup  -> ops.backup.s3_access_key / s3_secret_key
#
# UNVERIFIED against Garage 2.x: sub-command spelling follows the 2.0 manual.
set -eu

COMPOSE="${COMPOSE:-docker compose --env-file .env -f deploy/docker-compose.yml}"
CAPACITY="${GARAGE_CAPACITY:-1T}"

garage() {
    # shellcheck disable=SC2086
    $COMPOSE exec -T objstore /garage -c /etc/garage.toml "$@"
}

echo "== layout"
if garage layout show | grep -q "No nodes currently have a role"; then
    node_id="$(garage node id -q | cut -d@ -f1)"
    garage layout assign -z dc1 -c "$CAPACITY" "$node_id"
    garage layout apply --version 1
else
    echo "layout already assigned"
fi

echo "== buckets"
for bucket in snapshots derived exports models; do
    garage bucket info "$bucket" >/dev/null 2>&1 || garage bucket create "$bucket"
done

# key <name>: create when missing (the secret is shown only at creation).
key() {
    if garage key info "$1" >/dev/null 2>&1; then
        echo "key $1 exists (secret not shown again; rotate with: garage key delete / create)"
    else
        echo "-- new key $1: copy the id and the secret into the sops file now"
        garage key create "$1"
    fi
}

# allow <key> <bucket> <flags…>
allow() {
    k="$1"; b="$2"; shift 2
    garage bucket allow "$@" "$b" --key "$k"
}

echo "== keys"
for k in bb-api bb-worker bb-cli bb-trainer bb-backup; do
    key "$k"
done

echo "== permissions"
# api: reads snapshots (evidence views) and exports; writes nothing.
allow bb-api snapshots --read
allow bb-api derived --read
allow bb-api exports --read
# worker: reads and writes everything except models (read-only: only the
# trainer publishes model artefacts).
allow bb-worker snapshots --read --write
allow bb-worker derived --read --write
allow bb-worker exports --read --write
allow bb-worker models --read
# trainer: publishes artefacts, reads training exports.
allow bb-trainer models --read --write
allow bb-trainer exports --read
allow bb-trainer derived --read
# cli: operator tool.
for bucket in snapshots derived exports models; do
    allow bb-cli "$bucket" --read --write
done
# backup: read-only everywhere.
for bucket in snapshots derived exports models; do
    allow bb-backup "$bucket" --read
done

echo "== done"
garage bucket list
