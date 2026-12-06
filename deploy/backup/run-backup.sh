#!/bin/sh
# Host wrapper for the backup container. Run as root from the repository
# root (the systemd units in deploy/backup/systemd/ do):
#   sh deploy/backup/run-backup.sh nightly   full backup
#   sh deploy/backup/run-backup.sh quick     database dump only
#   sh deploy/backup/run-backup.sh journal   hourly: audit anchor + journal upload
#
# UNVERIFIED: never run.
set -eu

MODE="${1:-nightly}"
REPO_DIR="${BLACKLIST_REPO_DIR:-$(pwd)}"
cd "$REPO_DIR"

# DATA_ROOT and friends from .env (plain KEY=VALUE lines only).
if [ -f .env ]; then
    DATA_ROOT="$(sed -n 's/^DATA_ROOT=//p' .env | tail -n 1)"
fi
DATA_ROOT="${DATA_ROOT:-/srv/blacklist}"
HOST_STAGING="$DATA_ROOT/backup-staging/host"
TEXTFILE="$DATA_ROOT/textfile"
COMPOSE="docker compose --env-file .env -f deploy/docker-compose.yml --profile tools"

mkdir -p "$HOST_STAGING"

case "$MODE" in
nightly)
    # Small host-side files that belong in the backup: configuration, the
    # encrypted secrets file (never the decrypted ones), the model lock,
    # Authelia state.
    rm -rf "$HOST_STAGING/config" "$HOST_STAGING/idp-data"
    mkdir -p "$HOST_STAGING/config"
    cp -p config/*.toml "$HOST_STAGING/config/" 2>/dev/null || true
    [ -f config/secrets.enc.yaml ] && cp -p config/secrets.enc.yaml "$HOST_STAGING/config/"
    [ -f .env ] && cp -p .env "$HOST_STAGING/config/dot-env"
    [ -f .sops.yaml ] && cp -p .sops.yaml "$HOST_STAGING/config/dot-sops.yaml"
    cp -p deploy/models.lock "$HOST_STAGING/config/" 2>/dev/null || true
    [ -f deploy/release.lock ] && cp -p deploy/release.lock "$HOST_STAGING/config/"
    cp -a "$DATA_ROOT/idp-data" "$HOST_STAGING/idp-data" 2>/dev/null || true
    chown -R 10001:10001 "$HOST_STAGING"
    chmod -R go-rwx "$HOST_STAGING"
    # shellcheck disable=SC2086
    exec ionice -c 3 $COMPOSE run --rm -T backup
    ;;
quick)
    # shellcheck disable=SC2086
    exec $COMPOSE run --rm -T backup --quick
    ;;
journal)
    HEADS="$HOST_STAGING/audit-heads.jsonl"
    ok=1
    # 1. The chain must still match every head exported earlier. Those heads
    #    are also in the off-box repository, where the host cannot edit them.
    if [ -s "$HEADS" ]; then
        # shellcheck disable=SC2086
        if ! $COMPOSE run --rm -T cli audit verify --anchors /dev/stdin < "$HEADS" >/dev/null; then
            ok=0
            echo "audit chain does not match the exported heads" >&2
        fi
    fi
    # 2. Export the current head.
    # shellcheck disable=SC2086
    head="$($COMPOSE run --rm -T cli audit head | tail -n 1)"
    case "$head" in
        '{'*'}') printf '%s\n' "$head" | sed "s/}\$/,\"at\":\"$(date -u +%Y-%m-%dT%H:%M:%SZ)\"}/" >> "$HEADS" ;;
        *) ok=0; echo "audit head: unexpected output" >&2 ;;
    esac
    chown 10001:10001 "$HEADS" 2>/dev/null || true
    {
        echo "# HELP bb_host_audit_anchors_ok 1 when the audit chain matches every exported head."
        echo "# TYPE bb_host_audit_anchors_ok gauge"
        echo "bb_host_audit_anchors_ok $ok"
        echo "# TYPE bb_host_audit_anchor_check_timestamp_seconds gauge"
        echo "bb_host_audit_anchor_check_timestamp_seconds $(date +%s)"
    } > "$TEXTFILE/bb_host_audit.prom.$$"
    mv "$TEXTFILE/bb_host_audit.prom.$$" "$TEXTFILE/bb_host_audit.prom"
    # 3. Carry journal files and heads off the machine.
    # shellcheck disable=SC2086
    $COMPOSE run --rm -T backup --journal
    [ "$ok" -eq 1 ]
    ;;
*)
    echo "usage: sh deploy/backup/run-backup.sh nightly|quick|journal" >&2
    exit 64
    ;;
esac
