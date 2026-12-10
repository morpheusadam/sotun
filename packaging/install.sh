#!/usr/bin/env bash
# Install Sotun as a systemd service from a built source tree (or a release tarball laid out the same way).
#
#   sudo packaging/install.sh                 system service: /opt/sotun, /etc/sotun, /var/lib/sotun, user `sotun`
#   packaging/install.sh --user               per-user service: ~/.local/share/sotun, ~/.config/sotun
#   packaging/install.sh --uninstall [--user] remove binary, web files and unit; config and data are kept
#
# Options:
#   --from DIR    source tree holding target/release/sotun, apps/ and web/dist (default: the repo of this script)
#   --binary FILE use this sotun binary instead of DIR/target/release/sotun
#   --enable      enable and start sotun and sotun-provisioner after installing (only if both env files have no CHANGE_ME left)
#   --name NAME   instance name: folders and units are NAME and NAME-provisioner (default sotun)
#   --apps DIR    app definitions of your product; replaces the installed apps/ on every run
#   --web DIR     built web files (default DIR/web/dist)
#   --no-apps     do not copy the reference apps (crm, accounting, portal); an existing apps/ is never overwritten
# Environment: DESTDIR=/path stages a system install into that folder (no user creation, no systemctl).
set -euo pipefail

MODE=system; FROM=""; BIN=""; ENABLE=0; APPS=1; UNINSTALL=0; NAME=sotun; APPS_SRC=""; WEB_SRC=""
while [ $# -gt 0 ]; do
  case "$1" in
    --user) MODE=user ;;
    --from) FROM=${2:?--from needs a directory}; shift ;;
    --binary) BIN=${2:?--binary needs a file}; shift ;;
    --enable) ENABLE=1 ;;
    --no-apps) APPS=0 ;;
    --name) NAME=${2:?--name needs a value}; shift ;;
    --apps) APPS_SRC=${2:?--apps needs a directory}; shift ;;
    --web) WEB_SRC=${2:?--web needs a directory}; shift ;;
    --uninstall) UNINSTALL=1 ;;
    -h|--help) sed -n 2,16p "$0" | sed "s/^# \{0,1\}//"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done

HERE=$(cd "$(dirname "$0")" && pwd)
FROM=${FROM:-$(cd "$HERE/.." && pwd)}
DESTDIR=${DESTDIR:-}
[[ $NAME =~ ^[a-z][a-z0-9-]*$ ]] || { echo "--name: lowercase letters, digits and - only" >&2; exit 2; }
[ -z "$APPS_SRC" ] || [ -d "$APPS_SRC" ] || { echo "no such directory: $APPS_SRC" >&2; exit 2; }
if [ "$MODE" = user ]; then
  [ -z "$DESTDIR" ] || { echo "DESTDIR is for system installs only" >&2; exit 2; }
  APP=$HOME/.local/share/$NAME; CONF=$HOME/.config/$NAME; UNITDIR=$HOME/.config/systemd/user
  UNIT_SRC=$HERE/systemd/sotun.user.service; PROV_SRC=$HERE/systemd/sotun-provisioner.user.service; SC="systemctl --user"; OWNER=""; STATE=$APP/data
else
  APP=$DESTDIR/opt/$NAME; CONF=$DESTDIR/etc/$NAME; UNITDIR=$DESTDIR/etc/systemd/system
  UNIT_SRC=$HERE/systemd/sotun.service; PROV_SRC=$HERE/systemd/sotun-provisioner.service; SC="systemctl"; OWNER=sotun; STATE=$DESTDIR/var/lib/$NAME
  if [ -z "$DESTDIR" ] && [ "$(id -u)" -ne 0 ]; then echo "system install needs root (use sudo), or pass --user" >&2; exit 1; fi
fi
live() { [ -z "$DESTDIR" ]; }   # true when touching the real system

# Empty the web/dist folder of an earlier install (stale hashed assets), without removing anything else.
clear_web() { if [ -d "${APP:?}/web/dist" ]; then find "$APP/web/dist" -mindepth 1 -delete; fi; return 0; }

if [ "$UNINSTALL" = 1 ]; then
  if live; then $SC disable --now "$NAME" "$NAME-provisioner" 2>/dev/null || true; fi
  rm -f "${UNITDIR:?}/$NAME.service" "${UNITDIR:?}/$NAME-provisioner.service" "${APP:?}/bin/sotun"
  clear_web
  if live; then $SC daemon-reload || true; fi
  echo "removed the binary, web files and unit. Kept: $CONF (config), $STATE (data), $APP/apps (definitions)."
  exit 0
fi

BIN=${BIN:-$FROM/target/release/sotun}
WEB_SRC=${WEB_SRC:-$FROM/web/dist}
[ -x "$BIN" ] || { echo "no binary at $BIN; build first: cargo build --release -p sotun-cli" >&2; exit 1; }
[ -d "$WEB_SRC" ] || echo "note: $WEB_SRC is missing, the web app will not be served (API, MCP and CLI still work)" >&2

if [ "$MODE" = system ] && live && ! id -u sotun >/dev/null 2>&1; then
  useradd --system --home-dir /var/lib/sotun --shell /usr/sbin/nologin --user-group sotun
  echo "created system user sotun"
fi

install -d -m 0755 "$APP" "$APP/bin" "$UNITDIR"
install -d -m 0750 "$CONF"; install -d -m 0700 "$STATE"
install -m 0755 "$BIN" "$APP/bin/sotun"
if [ -d "$WEB_SRC" ]; then
  install -d -m 0755 "$APP/web" "$APP/web/dist"; clear_web; cp -r "$WEB_SRC/." "$APP/web/dist/"
fi
if [ -n "$APPS_SRC" ]; then
  install -d -m 0755 "$APP/apps"; find "${APP:?}/apps" -mindepth 1 -delete; cp -r "$APPS_SRC/." "$APP/apps/"
elif [ "$APPS" = 1 ] && [ -d "$FROM/apps" ] && [ ! -e "$APP/apps" ]; then
  cp -r "$FROM/apps" "$APP/apps"; echo "copied the reference apps to $APP/apps (edit or replace them there)"
fi
[ -e "$APP/apps" ] || install -d -m 0755 "$APP/apps"
# the unit templates are written for the instance "sotun"; rename its folders and unit names
unit() {
  sed -e "s#sotun-provisioner\.service#$NAME-provisioner.service#g" -e "s#sotun\.service#$NAME.service#g" \
      -e "s#\(\.local/share\|\.config\|/opt\|/etc\|/var/lib\)/sotun\([/ ]\|\$\)#\1/$NAME\2#g" "$1" > "$2"
  sed -i "s#^StateDirectory=sotun\$#StateDirectory=$NAME#" "$2"
  chmod 0644 "$2"
}
unit "$UNIT_SRC" "$UNITDIR/$NAME.service"
unit "$PROV_SRC" "$UNITDIR/$NAME-provisioner.service"
if [ ! -e "$CONF/sotun.env" ]; then
  install -m 0640 "$HERE/systemd/sotun.env.example" "$CONF/sotun.env"
  if [ "$MODE" = user ]; then chmod 0600 "$CONF/sotun.env"; fi
  echo "wrote $CONF/sotun.env from the template: fill in the app database password"
fi
# The owner (DDL) credential lives only here, readable by root (systemd reads it) and nobody else.
if [ ! -e "$CONF/provisioner.env" ]; then
  install -m 0600 "$HERE/systemd/provisioner.env.example" "$CONF/provisioner.env"
  echo "wrote $CONF/provisioner.env from the template: fill in both database passwords"
fi
if live && [ -n "$OWNER" ]; then
  chown -R root:sotun "$CONF"; chown -R sotun:sotun "$STATE"
  chmod 0750 "$CONF"; chmod 0640 "$CONF/sotun.env"
  chown root:root "$CONF/provisioner.env"; chmod 0600 "$CONF/provisioner.env"
fi
if grep -qs '^SOTUN_OWNER_' "$CONF/sotun.env"; then
  echo "warning: $CONF/sotun.env still holds an owner credential. Move it to provisioner.env; the web server no longer uses it." >&2
fi

if live; then
  $SC daemon-reload
  if [ "$ENABLE" = 1 ]; then
    if grep -q CHANGE_ME "$CONF/sotun.env" "$CONF/provisioner.env"; then
      echo "not starting: $CONF/sotun.env or $CONF/provisioner.env still contains CHANGE_ME" >&2
    else
      $SC enable "$NAME-provisioner" "$NAME"; $SC restart "$NAME-provisioner" "$NAME"; echo "$NAME and $NAME-provisioner enabled and started"
    fi
  else
    echo "installed. Next: edit $CONF/sotun.env and $CONF/provisioner.env, then: $SC enable --now $NAME-provisioner $NAME"
  fi
else
  echo "staged into $DESTDIR (no users created, nothing started)"
fi
