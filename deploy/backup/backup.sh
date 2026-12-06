#!/bin/sh
# Nightly backup (docs/08-ops-legal-trust/backup-dr.md). Runs inside the
# `backup` container; started by the host timer:
#   docker compose --profile tools run --rm backup            full run
#   docker compose --profile tools run --rm backup --quick    database dump only (before a migration)
#   docker compose --profile tools run --rm backup --journal  hourly journal (journal.sh)
#
# Environment (deploy/docker-compose.yml): PGHOST PGPORT PGUSER PGPASSWORD_FILE
# BACKUP_DATABASES S3_ENDPOINT S3_REGION S3_ACCESS_KEY_FILE S3_SECRET_KEY_FILE
# RESTIC_REPOSITORY RESTIC_PASSWORD_FILE STAGING_DIR TEXTFILE_DIR.
# Optional: SNAPSHOT_RECENT_DAYS (90), KEEP_DAILY (7), KEEP_WEEKLY (4),
# KEEP_MONTHLY (6), EXPORTS_WEEKDAY (7 = Sunday), REPO_BUDGET_BYTES (500 GB).
#
# UNVERIFIED: never run. Table and column names (source_doc.snapshot_key,
# pinned, fetched_at) are from the migrations as of writing.
set -eu

MODE=full
case "${1:-}" in
    --quick) MODE=quick ;;
    --journal) exec /bin/sh /usr/local/lib/bb-backup/journal.sh ;;
    "") ;;
    *) echo "backup: unknown argument: $1" >&2; exit 64 ;;
esac

: "${STAGING_DIR:=/staging}"
: "${TEXTFILE_DIR:=/textfile}"
: "${BACKUP_DATABASES:=blacklist}"
: "${SNAPSHOT_RECENT_DAYS:=90}"
: "${KEEP_DAILY:=7}"
: "${KEEP_WEEKLY:=4}"
: "${KEEP_MONTHLY:=6}"
: "${EXPORTS_WEEKDAY:=7}"
: "${REPO_BUDGET_BYTES:=500000000000}"

START="$(date +%s)"
TODAY="$(date -u +%Y-%m-%d)"
PROM_TMP="$(mktemp)"
WARNINGS=0

log() { printf '%s backup: %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$*"; }
warn() { log "WARNING: $*"; WARNINGS=$((WARNINGS + 1)); }

# Metrics for node-exporter's textfile collector; written atomically.
write_metrics() {
    # $1 = 1 on success, 0 on failure
    # shellcheck disable=SC2015 # log when either the write or the rename fails
    {
        echo "# HELP bb_backup_last_run_ok 1 when the last backup run succeeded."
        echo "# TYPE bb_backup_last_run_ok gauge"
        echo "bb_backup_last_run_ok{mode=\"$MODE\"} $1"
        echo "# TYPE bb_backup_last_run_warnings gauge"
        echo "bb_backup_last_run_warnings $WARNINGS"
        echo "# TYPE bb_backup_duration_seconds gauge"
        echo "bb_backup_duration_seconds $(( $(date +%s) - START ))"
        cat "$PROM_TMP"
    } > "$TEXTFILE_DIR/bb_backup_run.prom.$$" 2>/dev/null \
        && mv "$TEXTFILE_DIR/bb_backup_run.prom.$$" "$TEXTFILE_DIR/bb_backup_run.prom" \
        || log "cannot write metrics to $TEXTFILE_DIR"
    if [ "$1" = 1 ] && [ "$MODE" = full ]; then
        # Its own file so that a failed run does not erase the last success.
        {
            echo "# HELP bb_backup_last_success_timestamp_seconds End of the last successful full backup."
            echo "# TYPE bb_backup_last_success_timestamp_seconds gauge"
            echo "bb_backup_last_success_timestamp_seconds $(date +%s)"
        } > "$TEXTFILE_DIR/bb_backup_success.prom.$$" \
            && mv "$TEXTFILE_DIR/bb_backup_success.prom.$$" "$TEXTFILE_DIR/bb_backup_success.prom"
    fi
}

on_exit() {
    code=$?
    if [ "$code" -ne 0 ]; then
        log "FAILED with exit code $code"
        write_metrics 0
    fi
    rm -f "$PROM_TMP"
}
trap on_exit EXIT

size_metric() {
    # $1 = part label, $2 = directory
    bytes="$(du -sb "$2" 2>/dev/null | cut -f1)"
    echo "bb_backup_size_bytes{part=\"$1\"} ${bytes:-0}" >> "$PROM_TMP"
}

# ---------------------------------------------------------------- guards
if [ "$MODE" = full ] && [ ! -f /repo/.blacklist-backup-target ]; then
    log "the backup drive is not mounted: /repo/.blacklist-backup-target is missing"
    log "(create the marker once on the drive: touch <mount point>/.blacklist-backup-target)"
    exit 2
fi

PGPASSWORD="$(cat "$PGPASSWORD_FILE")"
export PGPASSWORD

mkdir -p "$STAGING_DIR/pg" "$STAGING_DIR/objects" "$STAGING_DIR/meta"

# Free space in staging >= 1.5 x the last dump.
# shellcheck disable=SC2012 # directory names are dates
last_dump="$(ls -1d "$STAGING_DIR"/pg/20* 2>/dev/null | tail -n 1 || true)"
if [ -n "$last_dump" ]; then
    last_kb="$(du -sk "$last_dump" | cut -f1)"
    free_kb="$(df -Pk "$STAGING_DIR" | awk 'NR==2 {print $4}')"
    need_kb=$(( last_kb * 3 / 2 ))
    if [ "$free_kb" -lt "$need_kb" ]; then
        log "not enough space in staging: ${free_kb} KiB free, ${need_kb} KiB needed"
        exit 3
    fi
fi

# ------------------------------------------------------------- database
DUMP_DIR="$STAGING_DIR/pg/$TODAY"
rm -rf "$DUMP_DIR.partial"
mkdir -p "$DUMP_DIR.partial"

log "dumping globals"
pg_dumpall --globals-only --no-role-passwords > "$DUMP_DIR.partial/globals.sql"

for db in $BACKUP_DATABASES; do
    log "dumping database $db"
    nice -n 19 pg_dump -Fd -j 2 -Z zstd -d "$db" -f "$DUMP_DIR.partial/$db"
    # The dump must be readable.
    pg_restore --list "$DUMP_DIR.partial/$db" > "$DUMP_DIR.partial/$db.toc"
    [ -s "$DUMP_DIR.partial/$db.toc" ] || { log "pg_restore --list is empty for $db"; exit 4; }
    # Row counts for `bb-cli db verify` after a restore (estimates would not
    # do: exact counts, read from one snapshot).
    psql -X -At -v ON_ERROR_STOP=1 -d "$db" > "$DUMP_DIR.partial/$db.rowcounts" <<'SQL'
BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;
SELECT format('SELECT %L || E''\t'' || count(*) FROM %I.%I;', schemaname || '.' || tablename, schemaname, tablename)
FROM pg_tables
WHERE schemaname NOT IN ('pg_catalog', 'information_schema')
ORDER BY 1
\gexec
COMMIT;
SQL
    psql -X -At -d "$db" -c "SELECT max(version) FROM _sqlx_migrations" > "$DUMP_DIR.partial/$db.migration" 2>/dev/null \
        || warn "cannot read the migration version of $db"
done

rm -rf "$DUMP_DIR"
mv "$DUMP_DIR.partial" "$DUMP_DIR"
size_metric pg "$DUMP_DIR"

if [ "$MODE" = quick ]; then
    log "quick mode: dump is in $DUMP_DIR (not sent to the repository)"
    write_metrics 1
    exit 0
fi

# -------------------------------------------------------------- objects
# rclone reads its remote from the environment; nothing is written to disk.
export RCLONE_CONFIG_GARAGE_TYPE=s3
export RCLONE_CONFIG_GARAGE_PROVIDER=Other
export RCLONE_CONFIG_GARAGE_ENDPOINT="$S3_ENDPOINT"
export RCLONE_CONFIG_GARAGE_REGION="${S3_REGION:-garage}"
export RCLONE_CONFIG_GARAGE_FORCE_PATH_STYLE=true
RCLONE_CONFIG_GARAGE_ACCESS_KEY_ID="$(cat "$S3_ACCESS_KEY_FILE")"
RCLONE_CONFIG_GARAGE_SECRET_ACCESS_KEY="$(cat "$S3_SECRET_KEY_FILE")"
export RCLONE_CONFIG_GARAGE_ACCESS_KEY_ID RCLONE_CONFIG_GARAGE_SECRET_ACCESS_KEY
RCLONE="nice -n 19 rclone --config /dev/null --transfers 4 --checkers 8 --stats-one-line --stats 5m"

main_db="${BACKUP_DATABASES%% *}"

log "syncing pinned snapshots"
psql -X -At -v ON_ERROR_STOP=1 -d "$main_db" \
    -c "SELECT DISTINCT snapshot_key FROM source_doc WHERE pinned AND snapshot_key IS NOT NULL ORDER BY 1" \
    > "$STAGING_DIR/meta/pinned.keys"
psql -X -At -v ON_ERROR_STOP=1 -d "$main_db" \
    -c "SELECT DISTINCT snapshot_key FROM source_doc WHERE NOT pinned AND snapshot_key IS NOT NULL AND fetched_at > now() - interval '$SNAPSHOT_RECENT_DAYS days' ORDER BY 1" \
    > "$STAGING_DIR/meta/recent.keys"
cat "$STAGING_DIR/meta/pinned.keys" "$STAGING_DIR/meta/recent.keys" | sort -u > "$STAGING_DIR/meta/wanted.keys"

mkdir -p "$STAGING_DIR/objects/snapshots"
# shellcheck disable=SC2086
$RCLONE copy --files-from-raw "$STAGING_DIR/meta/pinned.keys" garage:snapshots "$STAGING_DIR/objects/snapshots" \
    || { log "pinned snapshot sync failed"; exit 5; }

# Every pinned key must now be in staging.
missing=0
while IFS= read -r key; do
    [ -f "$STAGING_DIR/objects/snapshots/$key" ] || missing=$((missing + 1))
done < "$STAGING_DIR/meta/pinned.keys"
echo "bb_backup_pinned_snapshots_missing $missing" >> "$PROM_TMP"
[ "$missing" -eq 0 ] || warn "$missing pinned snapshots are missing from the object store"
# The 1% re-hash sample against content_hash is `bb-cli snapshots verify`
# (the restore drill); this container has no hashing contract with bb-core.

# Unpinned, recent: only while the repository is under its size budget.
repo_bytes="$(du -sb /repo/restic 2>/dev/null | cut -f1)"
if [ "${repo_bytes:-0}" -lt $(( REPO_BUDGET_BYTES * 80 / 100 )) ]; then
    log "syncing unpinned snapshots of the last $SNAPSHOT_RECENT_DAYS days"
    # shellcheck disable=SC2086
    $RCLONE copy --files-from-raw "$STAGING_DIR/meta/recent.keys" garage:snapshots "$STAGING_DIR/objects/snapshots" \
        || warn "recent snapshot sync failed"
else
    warn "repository above 80% of its budget: unpinned snapshots skipped"
    : > "$STAGING_DIR/meta/recent.keys"
    cp "$STAGING_DIR/meta/pinned.keys" "$STAGING_DIR/meta/wanted.keys"
fi
# Drop staged snapshots that are no longer wanted (unpinned and old).
( cd "$STAGING_DIR/objects/snapshots" && find . -type f | sed 's|^\./||' | sort ) > "$STAGING_DIR/meta/have.keys"
comm -23 "$STAGING_DIR/meta/have.keys" "$STAGING_DIR/meta/wanted.keys" | while IFS= read -r key; do
    rm -f "$STAGING_DIR/objects/snapshots/$key"
done
size_metric snapshots "$STAGING_DIR/objects/snapshots"

log "syncing models bucket"
# shellcheck disable=SC2086
$RCLONE sync garage:models "$STAGING_DIR/objects/models" || { log "models sync failed"; exit 5; }
size_metric models "$STAGING_DIR/objects/models"

if [ "$(date -u +%u)" = "$EXPORTS_WEEKDAY" ] || [ ! -d "$STAGING_DIR/objects/exports" ]; then
    log "syncing exports bucket (weekly)"
    # shellcheck disable=SC2086
    $RCLONE sync garage:exports "$STAGING_DIR/objects/exports" || warn "exports sync failed"
fi
size_metric exports "$STAGING_DIR/objects/exports"

# --------------------------------------------------------------- restic
restic cat config >/dev/null 2>&1 || { log "initialising the restic repository"; restic init; }

log "restic backup"
# /staging/host is filled by the host wrapper (deploy/backup/run-backup.sh):
# config/, the sops file, models.lock, Authelia state.
set -- "$DUMP_DIR" "$STAGING_DIR/objects" "$STAGING_DIR/meta"
[ -d "$STAGING_DIR/host" ] && set -- "$@" "$STAGING_DIR/host"
nice -n 19 restic backup --host blacklist --tag nightly --exclude "$STAGING_DIR/.restic-cache" "$@"

log "restic forget"
restic forget --host blacklist --tag nightly --keep-daily "$KEEP_DAILY" --keep-weekly "$KEEP_WEEKLY" --keep-monthly "$KEEP_MONTHLY" --prune \
    || warn "restic forget failed"

log "restic check"
if [ "$(date -u +%u)" = 7 ]; then
    restic check --read-data-subset=5% || warn "restic check (data subset) failed"
else
    restic check || warn "restic check failed"
fi
size_metric repository /repo/restic

# -------------------------------------------------------------- cleanup
# Keep only the latest dump locally (fast restores).
for d in "$STAGING_DIR"/pg/20*; do
    [ "$d" = "$DUMP_DIR" ] || rm -rf "$d"
done

write_metrics 1
log "done in $(( $(date +%s) - START )) s with $WARNINGS warning(s)"
