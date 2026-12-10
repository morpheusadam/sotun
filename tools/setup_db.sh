#!/usr/bin/env bash
# Create the Sotun database and its two roles on a local Postgres, then write .env (chmod 600).
#
#   sotun_owner  LOGIN NOBYPASSRLS, owns database + schema, runs migrations (`sotun migrate`)
#   sotun_app    LOGIN, runtime role of the server; RLS applies (no BYPASSRLS, not owner)
#
# The Postgres superuser password is read from stdin (never from argv, never printed):
#   tools/setup_db.sh < /path/to/superuser-password-file
# SOTUN_ENV_FILE=/path writes the two URLs there instead of the repo .env (for installed instances).
# Options via env: PGHOST (127.0.0.1) PGPORT (5432) PGSUPER (postgres) SOTUN_DB (sotun)
# Re-running is safe: roles/db are created only when missing; existing .env passwords are reused.
set -euo pipefail
cd "$(dirname "$0")/.."
PGHOST=${PGHOST:-127.0.0.1}; PGPORT=${PGPORT:-5432}; PGSUPER=${PGSUPER:-postgres}; DB=${SOTUN_DB:-sotun}
IFS= read -r PGPASSWORD || true
export PGPASSWORD PGHOST PGPORT
q() { psql -X -q -v ON_ERROR_STOP=1 -U "$PGSUPER" -d "${2:-postgres}" -tAc "$1"; }
q "select 1" >/dev/null || { echo "cannot connect as $PGSUPER@$PGHOST:$PGPORT" >&2; exit 1; }

ENVF=${SOTUN_ENV_FILE:-.env}
old() { [ -f "$ENVF" ] && sed -n "s#^$1=postgres://[^:]*:\([^@]*\)@.*#\1#p" "$ENVF" | head -1 || true; }
OWNER_PW=$(old SOTUN_OWNER_DATABASE_URL); APP_PW=$(old SOTUN_DATABASE_URL)
[ -n "$OWNER_PW" ] && [ "$OWNER_PW" != CHANGE_ME ] || OWNER_PW=$(head -c 24 /dev/urandom | base64 | tr -d '/+=\n')
[ -n "$APP_PW" ] && [ "$APP_PW" != CHANGE_ME ] || APP_PW=$(head -c 24 /dev/urandom | base64 | tr -d '/+=\n')

for r in sotun_owner sotun_app; do
  pw=$([ "$r" = sotun_owner ] && echo "$OWNER_PW" || echo "$APP_PW")
  if [ "$(q "select 1 from pg_roles where rolname='$r'")" = 1 ]; then verb=alter; else verb=create; fi
  q "$verb role $r with login nobypassrls password '$pw'" >/dev/null
done
[ "$(q "select 1 from pg_database where datname='$DB'")" = 1 ] || q "create database $DB owner sotun_owner" >/dev/null
q "revoke all on database $DB from public; grant connect on database $DB to sotun_app; revoke create on schema public from public" "$DB" >/dev/null

[ -f "$ENVF" ] || { [ "$ENVF" = .env ] && cp .env.example .env || (umask 077; : > "$ENVF"); }
tmp=$(mktemp)
grep -v -E '^SOTUN_(OWNER_)?DATABASE_URL=' "$ENVF" > "$tmp" || true
{ echo "SOTUN_DATABASE_URL=postgres://sotun_app:$APP_PW@$PGHOST:$PGPORT/$DB"
  echo "SOTUN_OWNER_DATABASE_URL=postgres://sotun_owner:$OWNER_PW@$PGHOST:$PGPORT/$DB"; cat "$tmp"; } > "$ENVF"
rm -f "$tmp"; chmod 600 "$ENVF"
echo "database '$DB' ready; $ENVF written (passwords not shown). Next: sotun migrate && sotun serve"
