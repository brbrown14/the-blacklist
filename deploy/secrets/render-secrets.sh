#!/bin/sh
# Decrypts config/secrets.enc.yaml (sops + age) into one file per consumer in
# a tmpfs directory. Compose mounts those files at /run/secrets/.
# Run as root from the repository root, at boot (blacklist-secrets.service)
# and after every edit of the sops file:
#   sudo SOPS_AGE_KEY_FILE=/etc/blacklist/age.key sh deploy/secrets/render-secrets.sh
# then restart the services whose secrets changed.
#
# Nothing decrypted touches a disk: the target must be on tmpfs (/run is).
# Files are 0440 root:<SECRETS_GID>; containers get that group through
# `group_add` and run as non-root users.
#
# Environment: SECRETS_FILE (config/secrets.enc.yaml), SECRETS_DIR
# (/run/blacklist/secrets), SECRETS_GID (10900), SOPS_AGE_KEY_FILE.
# UNVERIFIED: never run.
set -eu
umask 077

SECRETS_FILE="${SECRETS_FILE:-config/secrets.enc.yaml}"
SECRETS_DIR="${SECRETS_DIR:-/run/blacklist/secrets}"
SECRETS_GID="${SECRETS_GID:-10900}"
export SOPS_AGE_KEY_FILE="${SOPS_AGE_KEY_FILE:-/etc/blacklist/age.key}"

die() { echo "render-secrets: $*" >&2; exit 1; }

[ "$(id -u)" -eq 0 ] || die "run as root"
command -v sops >/dev/null 2>&1 || die "sops is not installed"
[ -f "$SECRETS_FILE" ] || die "$SECRETS_FILE not found (see config/secrets.example.yaml)"
[ -f "$SOPS_AGE_KEY_FILE" ] || die "age key $SOPS_AGE_KEY_FILE not found"

mkdir -p "$SECRETS_DIR"
fstype="$(df -P -T "$SECRETS_DIR" 2>/dev/null | awk 'NR==2 {print $2}')"
case "$fstype" in
    tmpfs|ramfs) ;;
    *) die "$SECRETS_DIR is on '$fstype', not tmpfs: refusing to write decrypted secrets to disk" ;;
esac
chown "root:$SECRETS_GID" "$SECRETS_DIR"
chmod 0750 "$SECRETS_DIR"

# Decrypt once to check the key works before touching existing files.
sops --decrypt "$SECRETS_FILE" >/dev/null || die "cannot decrypt $SECRETS_FILE"

# put <target file name> <sops path> [optional]
# Scalars are written as they are, without a trailing newline; maps as YAML.
put() {
    tmp="$SECRETS_DIR/.$1.tmp"
    if sops --decrypt --extract "$2" "$SECRETS_FILE" > "$tmp" 2>/dev/null; then
        :
    elif [ "${3:-}" = optional ]; then
        : > "$tmp"
    else
        rm -f "$tmp"
        die "missing key $2 in $SECRETS_FILE"
    fi
    chown "root:$SECRETS_GID" "$tmp"
    chmod 0440 "$tmp"
    mv -f "$tmp" "$SECRETS_DIR/$1"
}

# bb-core processes and the trainer: a YAML document each.
for svc in api worker cli trainer; do
    put "$svc.yaml" "[\"$svc\"]"
done

put pg_superuser_password '["ops"]["postgres"]["superuser_password"]'
for role in bb_owner bb_worker bb_api_public bb_api_admin bb_trainer bb_backup bb_metrics; do
    put "pg_role_$role" "[\"ops\"][\"postgres\"][\"roles\"][\"$role\"]"
done

put garage_rpc_secret    '["ops"]["garage"]["rpc_secret"]'
put garage_admin_token   '["ops"]["garage"]["admin_token"]'
put garage_metrics_token '["ops"]["garage"]["metrics_token"]'

put backup_s3_access_key '["ops"]["backup"]["s3_access_key"]'
put backup_s3_secret_key '["ops"]["backup"]["s3_secret_key"]'
put restic_password      '["ops"]["backup"]["restic_password"]'

put authelia_jwt_secret                '["ops"]["authelia"]["jwt_secret"]'
put authelia_session_secret            '["ops"]["authelia"]["session_secret"]'
put authelia_storage_encryption_key    '["ops"]["authelia"]["storage_encryption_key"]'
put authelia_oidc_hmac_secret          '["ops"]["authelia"]["oidc_hmac_secret"]'
put authelia_oidc_jwks_key             '["ops"]["authelia"]["oidc_jwks_private_key"]'
put authelia_oidc_client_secret_digest '["ops"]["authelia"]["oidc_client_secret_digest"]'

put grafana_admin_password '["ops"]["grafana"]["admin_password"]'
put grafana_smtp_password  '["ops"]["grafana"]["smtp_password"]' optional

# Placeholders must not reach a live stack.
if grep -l -i -e 'change-me' -e 'CHANGE_ME' "$SECRETS_DIR"/* >/dev/null 2>&1; then
    echo "render-secrets: WARNING: these files still contain placeholder values:" >&2
    grep -l -i -e 'change-me' -e 'CHANGE_ME' "$SECRETS_DIR"/* >&2 || true
fi

echo "render-secrets: wrote $(find "$SECRETS_DIR" -maxdepth 1 -type f | wc -l) files to $SECRETS_DIR"
