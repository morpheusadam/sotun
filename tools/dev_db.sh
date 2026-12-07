#!/usr/bin/env bash
# Local dev Postgres without the system superuser password.
# Preferred: rootless Podman postgres:16 (container "sotun-pg" on 127.0.0.1:${SOTUN_PG_PORT:-55432}).
# Fallback (no podman, or the image is not pulled yet, or SOTUN_PG_MODE=initdb): a private cluster made
# with the locally installed PostgreSQL (initdb/pg_ctl) in ./.pgdata on the same port; its unix socket
# lives inside .pgdata (no clash with the system postgres). Both modes keep the superuser password in
# .pgsuper (chmod 600, gitignored) and then run tools/setup_db.sh (writes .env).
#   tools/dev_db.sh          start (idempotent) + setup roles/db
#   tools/dev_db.sh stop     stop it (data kept)
set -euo pipefail
cd "$(dirname "$0")/.."
PORT=${SOTUN_PG_PORT:-55432}; NAME=sotun-pg; VOL=sotun-pgdata; PGDATA=$PWD/.pgdata
MODE=${SOTUN_PG_MODE:-auto}
if [ "$MODE" = auto ]; then
  if [ -d "$PGDATA" ]; then MODE=initdb
  elif command -v podman >/dev/null && podman image exists docker.io/library/postgres:16 2>/dev/null; then MODE=podman
  else MODE=initdb; fi
fi
if [ "${1:-}" = stop ]; then
  if [ "$MODE" = podman ]; then podman stop "$NAME" >/dev/null; else pg_ctl -D "$PGDATA" stop -m fast >/dev/null; fi
  echo stopped; exit 0
fi
[ -f .pgsuper ] || { head -c 24 /dev/urandom | base64 | tr -d '/+=\n' > .pgsuper; chmod 600 .pgsuper; }
if [ "$MODE" = podman ]; then
  if ! podman container exists "$NAME"; then
    podman run -d --name "$NAME" -p 127.0.0.1:"$PORT":5432 -v "$VOL":/var/lib/postgresql/data \
      -e POSTGRES_PASSWORD_FILE=/run/pgsuper -v "$PWD/.pgsuper":/run/pgsuper:ro,Z \
      docker.io/library/postgres:16 >/dev/null
  else
    podman start "$NAME" >/dev/null
  fi
  for _ in $(seq 1 60); do podman exec "$NAME" pg_isready -q -U postgres && break; sleep 1; done
else
  [ -f "$PGDATA/PG_VERSION" ] || initdb -D "$PGDATA" -U postgres --auth=scram-sha-256 --pwfile=.pgsuper -E UTF8 >/dev/null
  pg_ctl -D "$PGDATA" status >/dev/null 2>&1 || pg_ctl -D "$PGDATA" -l "$PGDATA/server.log" -w \
    -o "-p $PORT -c listen_addresses=127.0.0.1 -c unix_socket_directories=$PGDATA" start >/dev/null
fi
PGHOST=127.0.0.1 PGPORT=$PORT tools/setup_db.sh < .pgsuper
