#!/bin/sh
# Hourly journal upload (docs/08-ops-legal-trust/backup-dr.md, "Hourly
# journal"). Runs inside the `backup` container:
#   docker compose --profile tools run --rm backup --journal
#
# The worker's `maint.journal_export` job writes
#   exports/journal/<yyyy>/<mm>/<dd>/journal-<unix seconds>.jsonl.zst
# into the object store; this script carries those files, and the audit
# heads collected by the host wrapper (/staging/host/audit-heads.jsonl), to
# a separate small restic repository on the backup drive.
#
# UNVERIFIED: never run.
set -eu

: "${STAGING_DIR:=/staging}"
: "${TEXTFILE_DIR:=/textfile}"
: "${JOURNAL_REPOSITORY:=/repo/restic-journal}"
: "${JOURNAL_KEEP_HOURLY:=336}" # 14 days
: "${JOURNAL_KEEP_DAILY:=30}"
: "${JOURNAL_STAGING_DAYS:=20}"

log() { printf '%s journal: %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$*"; }

if [ ! -f /repo/.blacklist-backup-target ]; then
    log "the backup drive is not mounted: /repo/.blacklist-backup-target is missing"
    exit 2
fi

export RCLONE_CONFIG_GARAGE_TYPE=s3
export RCLONE_CONFIG_GARAGE_PROVIDER=Other
export RCLONE_CONFIG_GARAGE_ENDPOINT="$S3_ENDPOINT"
export RCLONE_CONFIG_GARAGE_REGION="${S3_REGION:-garage}"
export RCLONE_CONFIG_GARAGE_FORCE_PATH_STYLE=true
RCLONE_CONFIG_GARAGE_ACCESS_KEY_ID="$(cat "$S3_ACCESS_KEY_FILE")"
RCLONE_CONFIG_GARAGE_SECRET_ACCESS_KEY="$(cat "$S3_SECRET_KEY_FILE")"
export RCLONE_CONFIG_GARAGE_ACCESS_KEY_ID RCLONE_CONFIG_GARAGE_SECRET_ACCESS_KEY

JOURNAL_DIR="$STAGING_DIR/journal"
mkdir -p "$JOURNAL_DIR"

# `copy`, not `sync`: a file deleted from the bucket stays here until it ages out.
rclone --config /dev/null copy --max-age "${JOURNAL_STAGING_DAYS}d" garage:exports/journal "$JOURNAL_DIR"
find "$JOURNAL_DIR" -type f -mtime "+$JOURNAL_STAGING_DAYS" -delete
find "$JOURNAL_DIR" -mindepth 1 -type d -empty -delete

newest="$(find "$JOURNAL_DIR" -type f -name 'journal-*.jsonl.zst' | sed 's/.*journal-\([0-9]*\)\.jsonl\.zst/\1/' | sort -n | tail -n 1)"

export RESTIC_REPOSITORY="$JOURNAL_REPOSITORY"
restic cat config >/dev/null 2>&1 || { log "initialising $JOURNAL_REPOSITORY"; restic init; }

set -- "$JOURNAL_DIR"
[ -f "$STAGING_DIR/host/audit-heads.jsonl" ] && set -- "$@" "$STAGING_DIR/host/audit-heads.jsonl"
restic backup --host blacklist --tag journal "$@"
restic forget --host blacklist --tag journal --keep-hourly "$JOURNAL_KEEP_HOURLY" --keep-daily "$JOURNAL_KEEP_DAILY" --prune \
    || log "WARNING: restic forget failed"

{
    echo "# HELP bb_backup_journal_last_success_timestamp_seconds End of the last successful journal upload."
    echo "# TYPE bb_backup_journal_last_success_timestamp_seconds gauge"
    echo "bb_backup_journal_last_success_timestamp_seconds $(date +%s)"
    echo "# HELP bb_backup_journal_newest_file_timestamp_seconds Time in the name of the newest journal file."
    echo "# TYPE bb_backup_journal_newest_file_timestamp_seconds gauge"
    echo "bb_backup_journal_newest_file_timestamp_seconds ${newest:-0}"
} > "$TEXTFILE_DIR/bb_backup_journal.prom.$$"
mv "$TEXTFILE_DIR/bb_backup_journal.prom.$$" "$TEXTFILE_DIR/bb_backup_journal.prom"
log "done"
