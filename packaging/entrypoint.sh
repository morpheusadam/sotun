#!/bin/sh
# Container entrypoint.
#   serve (default)  wait for the database, apply migrations (with the owner credential), then run the
#                    server WITHOUT any SOTUN_OWNER_* variable in its environment
#   provisioner      run `sotun provisioner` (the only long-running process that holds the owner credential)
#   anything else    passed to the CLI: `podman run --rm sotun doctor`, `... validate`, `... caps`
# Database settings: either give SOTUN_DATABASE_URL / SOTUN_OWNER_DATABASE_URL, or give the two
# passwords (URL-safe, for example `openssl rand -hex 24`) and the host:
#   SOTUN_APP_PASSWORD, SOTUN_OWNER_PASSWORD, SOTUN_DB_HOST (db), SOTUN_DB_PORT (5432), SOTUN_DB_NAME (sotun)
# Other switches: SOTUN_SKIP_MIGRATE=1 (do not migrate), SOTUN_MIGRATE_TRIES=20 (3 s apart).
set -eu

if [ -z "${SOTUN_DATABASE_URL:-}" ] && [ -n "${SOTUN_APP_PASSWORD:-}" ]; then
  SOTUN_DATABASE_URL="postgres://sotun_app:${SOTUN_APP_PASSWORD}@${SOTUN_DB_HOST:-db}:${SOTUN_DB_PORT:-5432}/${SOTUN_DB_NAME:-sotun}"
  export SOTUN_DATABASE_URL
fi
if [ -z "${SOTUN_OWNER_DATABASE_URL:-}" ] && [ -n "${SOTUN_OWNER_PASSWORD:-}" ]; then
  SOTUN_OWNER_DATABASE_URL="postgres://sotun_owner:${SOTUN_OWNER_PASSWORD}@${SOTUN_DB_HOST:-db}:${SOTUN_DB_PORT:-5432}/${SOTUN_DB_NAME:-sotun}"
  export SOTUN_OWNER_DATABASE_URL
fi

# Run `sotun migrate` until the database answers (it may still be starting).
migrate_with_retry() {
  tries=${SOTUN_MIGRATE_TRIES:-20}; n=1
  until sotun migrate; do
    if [ "$n" -ge "$tries" ]; then echo "sotun: migrate failed after $n tries, giving up" >&2; exit 1; fi
    echo "sotun: migrate failed (try $n of $tries), the database may still be starting; retrying in 3 s" >&2
    n=$((n + 1)); sleep 3
  done
}

case "${1:-serve}" in
  serve)
    if [ "${SOTUN_SKIP_MIGRATE:-0}" != 1 ]; then migrate_with_retry; fi
    # The server never holds the DDL owner credential: a bug or an app that reaches the process
    # environment cannot read it. Schema work for new workspaces is done by the provisioner.
    exec env -u SOTUN_OWNER_DATABASE_URL -u SOTUN_OWNER_PASSWORD sotun serve
    ;;
  provisioner)
    if [ "${SOTUN_SKIP_MIGRATE:-0}" != 1 ]; then migrate_with_retry; fi
    exec sotun provisioner
    ;;
  *) exec sotun "$@" ;;
esac
