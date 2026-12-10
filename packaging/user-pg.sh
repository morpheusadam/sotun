#!/usr/bin/env bash
# A private PostgreSQL cluster for one installed instance, as a user service (no root needed).
#
#   packaging/user-pg.sh --name NAME --port PORT [--dumps-every 2h]
#
# Creates ~/.local/share/NAME/pg (listens on 127.0.0.1 only), unit NAME-pg.service, the database "sotun"
# with its two roles (URLs in ~/.config/NAME/db.env, chmod 600) and NAME-dump.timer, which writes
# ~/.local/share/NAME/dumps/db.dump. Point your file backup at that dump, never at the cluster folder.
# Re-running is safe: nothing existing is recreated.
set -euo pipefail
NAME=""; PORT=""; EVERY=2h
while [ $# -gt 0 ]; do
  case "$1" in
    --name) NAME=${2:?}; shift ;;
    --port) PORT=${2:?}; shift ;;
    --dumps-every) EVERY=${2:?}; shift ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done
[[ $NAME =~ ^[a-z][a-z0-9-]*$ ]] && [[ $PORT =~ ^[0-9]+$ ]] || { echo "usage: user-pg.sh --name NAME --port PORT" >&2; exit 2; }
REPO=$(cd "$(dirname "$0")/.." && pwd)
APP=$HOME/.local/share/$NAME; CONF=$HOME/.config/$NAME; UNITS=$HOME/.config/systemd/user
PGDATA=$APP/pg; SOCK=$APP/run
PGBIN=$(dirname "$(readlink -f "$(command -v pg_ctl)")")
umask 077
mkdir -p "$APP/dumps" "$SOCK" "$CONF" "$UNITS"
[ -f "$CONF/pgsuper" ] || head -c 24 /dev/urandom | base64 | tr -d '/+=\n' > "$CONF/pgsuper"
[ -f "$PGDATA/PG_VERSION" ] || initdb -D "$PGDATA" -U postgres --auth=scram-sha-256 --pwfile="$CONF/pgsuper" -E UTF8 >/dev/null

cat > "$UNITS/$NAME-pg.service" <<UNIT
[Unit]
Description=PostgreSQL for $NAME
[Service]
Type=notify
ExecStart=$PGBIN/postgres -D $PGDATA -p $PORT -c listen_addresses=127.0.0.1 -c unix_socket_directories=$SOCK
KillMode=mixed
KillSignal=SIGINT
Restart=on-failure
[Install]
WantedBy=default.target
UNIT

# written to a temporary file first: a failed dump keeps the last good one
cat > "$UNITS/$NAME-dump.service" <<UNIT
[Unit]
Description=Database dump of $NAME
Requires=$NAME-pg.service
After=$NAME-pg.service
[Service]
Type=oneshot
UMask=0077
ExecStart=/bin/sh -c 'PGPASSWORD="\$\$(cat $CONF/pgsuper)" $PGBIN/pg_dump -h 127.0.0.1 -p $PORT -U postgres -Fc -f $APP/dumps/db.part sotun && mv $APP/dumps/db.part $APP/dumps/db.dump'
UNIT
cat > "$UNITS/$NAME-dump.timer" <<UNIT
[Unit]
Description=Database dump of $NAME every $EVERY
[Timer]
OnStartupSec=5min
OnUnitActiveSec=$EVERY
[Install]
WantedBy=timers.target
UNIT

systemctl --user daemon-reload
systemctl --user enable --now "$NAME-pg.service" >/dev/null 2>&1
for _ in $(seq 1 30); do pg_isready -q -h 127.0.0.1 -p "$PORT" && break; sleep 1; done
SOTUN_ENV_FILE=$CONF/db.env PGHOST=127.0.0.1 PGPORT=$PORT "$REPO/tools/setup_db.sh" < "$CONF/pgsuper"
systemctl --user enable --now "$NAME-dump.timer" >/dev/null 2>&1
