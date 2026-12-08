#!/usr/bin/env bash
# Database for the integration tests: `sotun_test` next to the dev database, same two roles.
#
#   tools/test_db.sh                      create/refresh sotun_test (idempotent), print how to run
#   tools/test_db.sh cargo test -p sotun-server   run any command with the test URLs exported
#
# Needs the dev Postgres (tools/dev_db.sh), `.env` and `.pgsuper` (both gitignored). Passwords are
# never printed. Without SOTUN_TEST_DATABASE_URL the DB tests skip with a message; this script also
# exports SOTUN_REQUIRE_DB=1 (CI counts the same), so under it a DB test that cannot run fails.
set -euo pipefail
cd "$(dirname "$0")/.."
PORT=${SOTUN_PG_PORT:-55432}; DB=${SOTUN_TEST_DB:-sotun_test}
[ -f .env ] && [ -f .pgsuper ] || { echo "need .env and .pgsuper: run tools/dev_db.sh first" >&2; exit 1; }
url() { sed -n "s#^$1=\(postgres://[^/]*\)/.*#\1#p" .env | head -1; }
APP=$(url SOTUN_DATABASE_URL); OWN=$(url SOTUN_OWNER_DATABASE_URL)
[ -n "$APP" ] && [ -n "$OWN" ] || { echo ".env has no database URLs" >&2; exit 1; }
export PGPASSWORD; PGPASSWORD=$(head -1 .pgsuper)
q() { psql -X -q -v ON_ERROR_STOP=1 -h 127.0.0.1 -p "$PORT" -U postgres -d "${2:-postgres}" -tAc "$1"; }
[ "$(q "select 1 from pg_database where datname='$DB'")" = 1 ] || q "create database $DB owner sotun_owner" >/dev/null
q "revoke all on database $DB from public; grant connect on database $DB to sotun_app; revoke create on schema public from public" "$DB" >/dev/null
unset PGPASSWORD
# Test databases only: commits do not wait for the WAL flush (D-PERF-6). A crash can lose the last
# few test transactions, never corrupt them; production URLs never carry this.
SC="?options=-c%20synchronous_commit%3Doff"
export SOTUN_TEST_DATABASE_URL="$APP/$DB$SC" SOTUN_TEST_OWNER_DATABASE_URL="$OWN/$DB$SC" SOTUN_REQUIRE_DB=1
if [ $# -eq 0 ]; then
  echo "database '$DB' ready. Run: tools/test_db.sh cargo test --workspace -j 4"
else
  exec "$@"
fi
