#!/bin/bash
# Runs once, when the Postgres data directory is first created (docker-entrypoint-initdb.d).
# Mirrors tools/setup_db.sh: two login roles (neither can bypass row level security), the database
# owned by sotun_owner, and no default rights for PUBLIC.
set -euo pipefail
: "${SOTUN_OWNER_PASSWORD:?set SOTUN_OWNER_PASSWORD}" "${SOTUN_APP_PASSWORD:?set SOTUN_APP_PASSWORD}"
DB=${SOTUN_DB_NAME:-sotun}

psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname postgres -v owner_pw="$SOTUN_OWNER_PASSWORD" -v app_pw="$SOTUN_APP_PASSWORD" -v db="$DB" <<SQL
create role sotun_owner with login nobypassrls password :owner_pw;
create role sotun_app   with login nobypassrls password :app_pw;
create database :"db" owner sotun_owner;
revoke all on database :"db" from public;
grant connect on database :"db" to sotun_app;
SQL
psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$DB" <<SQL
revoke create on schema public from public;
SQL
echo "sotun: roles sotun_owner and sotun_app and database $DB created"
