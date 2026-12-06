#!/bin/sh
# First-initialisation script for the postgres container
# (/docker-entrypoint-initdb.d). Runs once, as the superuser, on an empty
# data directory.
#
# Creates what migration 0001 expects to find:
#   - role bb_owner (LOGIN, CREATEROLE) with the password from
#     $OWNER_PASSWORD_FILE; it owns the databases and runs migrations;
#   - databases `blacklist` and `bb_eval` (the eval profile), owned by bb_owner;
#   - extensions vector, pg_trgm, unaccent and pg_stat_statements in both
#     (created here because `vector` is not a trusted extension, so a
#     non-superuser owner could not create it; the migration's
#     CREATE EXTENSION IF NOT EXISTS is then a no-op);
#   - bb_owner's right to grant pg_read_all_data and pg_monitor, which
#     migration 0001 gives to bb_backup and bb_metrics.
#
# The other roles (bb_worker, bb_api_public, bb_api_admin, bb_trainer,
# bb_backup, bb_metrics) are created NOLOGIN by migration 0001 and get LOGIN,
# CONNECT and passwords from deploy/postgres/set-role-passwords.sh (service
# db-roles).
#
# The image's entrypoint *sources* this file when it is not executable (the
# repository does not rely on the executable bit), so everything runs in a
# subshell: `set -eu` and `exit` must not leak into the entrypoint's shell.

bb_init_roles() (
  set -eu

  owner_password_file="${OWNER_PASSWORD_FILE:-/run/secrets/pg_role_bb_owner}"
  if [ ! -r "$owner_password_file" ]; then
    echo "01-roles.sh: cannot read $owner_password_file (bb_owner password)" >&2
    exit 1
  fi
  owner_password="$(cat "$owner_password_file")"
  if [ -z "$owner_password" ]; then
    echo "01-roles.sh: $owner_password_file is empty" >&2
    exit 1
  fi

  superuser="${POSTGRES_USER:-postgres}"

  # psql reads the password from the file itself (backquotes run `cat`), so
  # it is never on a command line; :'owner_password' quotes it as a literal.
  BB_OWNER_PW_FILE="$owner_password_file" \
    psql -v ON_ERROR_STOP=1 --username "$superuser" --dbname postgres <<'SQL'
\set owner_password `cat "$BB_OWNER_PW_FILE"`
SELECT NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'bb_owner') AS need_owner \gset
\if :need_owner
  CREATE ROLE bb_owner LOGIN CREATEROLE PASSWORD :'owner_password';
\else
  ALTER ROLE bb_owner LOGIN CREATEROLE PASSWORD :'owner_password';
\endif

-- So that bb_owner (not a superuser) may grant these two predefined roles in
-- migration 0001. Postgres 16 requires ADMIN OPTION on the granted role.
GRANT pg_read_all_data TO bb_owner WITH ADMIN OPTION;
GRANT pg_monitor TO bb_owner WITH ADMIN OPTION;

SELECT NOT EXISTS (SELECT 1 FROM pg_database WHERE datname = 'blacklist') AS need_db \gset
\if :need_db
  CREATE DATABASE blacklist OWNER bb_owner ENCODING 'UTF8' TEMPLATE template0;
\endif
SELECT NOT EXISTS (SELECT 1 FROM pg_database WHERE datname = 'bb_eval') AS need_eval \gset
\if :need_eval
  CREATE DATABASE bb_eval OWNER bb_owner ENCODING 'UTF8' TEMPLATE template0;
\endif

-- Nobody connects without an explicit grant; the application roles get
-- CONNECT from set-role-passwords.sh.
REVOKE ALL ON DATABASE blacklist FROM PUBLIC;
REVOKE ALL ON DATABASE bb_eval FROM PUBLIC;
SQL

  for db in blacklist bb_eval; do
    psql -v ON_ERROR_STOP=1 --username "$superuser" --dbname "$db" <<'SQL'
CREATE EXTENSION IF NOT EXISTS vector;
CREATE EXTENSION IF NOT EXISTS pg_trgm;
CREATE EXTENSION IF NOT EXISTS unaccent;
CREATE EXTENSION IF NOT EXISTS pg_stat_statements;
SQL
  done

  echo "01-roles.sh: bb_owner, databases blacklist and bb_eval, extensions ready"
)

bb_init_roles
