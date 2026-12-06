#!/bin/sh
# Gives the application roles LOGIN, CONNECT and their passwords.
#
# Migration 0001 creates bb_worker, bb_api_public, bb_api_admin, bb_trainer,
# bb_backup and bb_metrics as NOLOGIN; this script finishes the job. It is
# idempotent and is also how a rotated password reaches Postgres (runbook 10:
# change the value in the sops file, render the secrets, `up -d`).
#
# Runs as the one-shot Compose service `db-roles` after `migrate`:
#     docker compose run --rm db-roles
# When bb_owner lacks ADMIN OPTION on the roles (for example after a restore
# from `pg_dumpall --globals-only`, where the superuser created them), run it
# once as the superuser instead:
#     docker compose run --rm -e PGUSER=postgres \
#       -e PGPASSWORD_FILE=/run/secrets/pg_superuser_password db-roles
# (add `pg_superuser_password` to the service's secrets for that run), or use
# `ALTER ROLE … PASSWORD` by hand in `docker compose exec postgres psql -U postgres`.
#
# Environment (libpq): PGHOST, PGPORT, PGDATABASE, PGUSER (bb_owner), and
#   PGPASSWORD_FILE    file with PGUSER's password (optional)
#   ROLE_PASSWORD_DIR  directory holding one file per role, named
#                      pg_role_<role> (default /run/secrets)
#   ROLE_WAIT_SECS     how long to wait for the server (default 60)
#
# Passwords are never put on a command line: psql reads each one from its
# file. The server stores SCRAM verifiers (password_encryption =
# scram-sha-256); the ALTER ROLE statement itself carries the password, so
# it travels only inside the internal `data` network.
set -eu

roles="bb_worker bb_api_public bb_api_admin bb_trainer bb_backup bb_metrics"
dir="${ROLE_PASSWORD_DIR:-/run/secrets}"
wait_secs="${ROLE_WAIT_SECS:-60}"

if [ -n "${PGPASSWORD_FILE:-}" ]; then
  if [ ! -r "$PGPASSWORD_FILE" ]; then
    echo "set-role-passwords: cannot read $PGPASSWORD_FILE" >&2
    exit 1
  fi
  PGPASSWORD="$(cat "$PGPASSWORD_FILE")"
  export PGPASSWORD
fi
export PGCONNECT_TIMEOUT="${PGCONNECT_TIMEOUT:-5}"
export PGAPPNAME="bb-set-role-passwords"

# Wait for the server (the service starts after `migrate`, so normally at once).
waited=0
until psql -v ON_ERROR_STOP=1 -Atqc "SELECT 1" >/dev/null 2>&1; do
  waited=$((waited + 2))
  if [ "$waited" -ge "$wait_secs" ]; then
    echo "set-role-passwords: database not reachable as ${PGUSER:-?} after ${wait_secs}s" >&2
    exit 1
  fi
  sleep 2
done

failed=0
for role in $roles; do
  file="$dir/pg_role_$role"
  if [ ! -r "$file" ]; then
    echo "set-role-passwords: no password file for $role ($file); role left unchanged" >&2
    failed=1
    continue
  fi
  password="$(cat "$file")"
  if [ -z "$password" ]; then
    echo "set-role-passwords: $file is empty; role $role left unchanged" >&2
    failed=1
    continue
  fi
  exists="$(psql -v ON_ERROR_STOP=1 -Atq -v role="$role" <<'SQL'
SELECT count(*) FROM pg_roles WHERE rolname = :'role';
SQL
)"
  if [ "$exists" != "1" ]; then
    echo "set-role-passwords: role $role does not exist (has migration 0001 run?)" >&2
    failed=1
    continue
  fi
  if BB_ROLE_PW_FILE="$file" psql -v ON_ERROR_STOP=1 -q -v role="$role" <<'SQL'
\set password `cat "$BB_ROLE_PW_FILE"`
ALTER ROLE :"role" WITH LOGIN PASSWORD :'password';
SQL
  then
    echo "set-role-passwords: $role can log in"
  else
    echo "set-role-passwords: could not alter $role" >&2
    failed=1
  fi
done

# CONNECT was revoked from PUBLIC by the init script. GRANT … ON DATABASE can
# be issued from any database; bb_eval may not exist on a restored cluster.
for db in blacklist bb_eval; do
  has_db="$(psql -v ON_ERROR_STOP=1 -Atq -v db="$db" <<'SQL'
SELECT count(*) FROM pg_database WHERE datname = :'db';
SQL
)"
  [ "$has_db" = "1" ] || continue
  for role in $roles; do
    # bb_metrics and bb_backup only need the main database plus what their
    # predefined roles give them; granting CONNECT on both is harmless.
    psql -v ON_ERROR_STOP=1 -q -v db="$db" -v role="$role" <<'SQL' || failed=1
GRANT CONNECT ON DATABASE :"db" TO :"role";
SQL
  done
done

# Statement-level limits that do not depend on the client setting them.
psql -v ON_ERROR_STOP=1 -q <<'SQL' || failed=1
ALTER ROLE bb_api_public SET statement_timeout = '5s';
ALTER ROLE bb_api_public SET idle_in_transaction_session_timeout = '30s';
ALTER ROLE bb_metrics SET statement_timeout = '10s';
SQL

if [ "$failed" -ne 0 ]; then
  echo "set-role-passwords: finished with errors" >&2
  exit 1
fi
echo "set-role-passwords: all roles ready"
