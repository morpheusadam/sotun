#!/usr/bin/env bash
# Private HTTPS address for a local service through Tailscale, without root.
#
#   packaging/user-tailnet.sh install            download the static tailscale build, start the user service
#   packaging/user-tailnet.sh login [HOSTNAME]   print the sign-in link (the owner of the tailnet approves it)
#   packaging/user-tailnet.sh serve PORT         https://HOSTNAME.<tailnet>.ts.net -> 127.0.0.1:PORT, prints the URL
#   packaging/user-tailnet.sh status
#
# tailscaled runs with userspace networking: no system interface, only what "serve" publishes is reachable,
# and only inside your tailnet. TS_VERSION and TS_ARCH override the downloaded build.
set -euo pipefail
VER=${TS_VERSION:-1.106.4}; ARCH=${TS_ARCH:-amd64}
BIN=$HOME/.local/bin; STATE=$HOME/.local/share/tailscale-user; SOCK=$STATE/tailscaled.sock; UNITS=$HOME/.config/systemd/user
ts() { "$BIN/tailscale" --socket="$SOCK" "$@"; }
case "${1:-}" in
  install)
    mkdir -p "$BIN" "$STATE" "$UNITS"; chmod 700 "$STATE"
    if [ ! -x "$BIN/tailscaled" ]; then
      tmp=$(mktemp -d); f=tailscale_${VER}_${ARCH}.tgz
      curl -fsSL -o "$tmp/$f" "https://pkgs.tailscale.com/stable/$f"
      sum=$(curl -fsSL "https://pkgs.tailscale.com/stable/$f.sha256")
      echo "$sum  $tmp/$f" | sha256sum -c - >/dev/null
      tar -xzf "$tmp/$f" -C "$tmp"
      install -m 0755 "$tmp/tailscale_${VER}_${ARCH}/tailscale" "$tmp/tailscale_${VER}_${ARCH}/tailscaled" "$BIN/"
      rm -rf "$tmp"
    fi
    cat > "$UNITS/tailscaled-user.service" <<UNIT
[Unit]
Description=Tailscale (userspace networking)
After=network-online.target
[Service]
ExecStart=$BIN/tailscaled --tun=userspace-networking --statedir=$STATE --socket=$SOCK --port=0
Restart=on-failure
MemoryMax=256M
CPUQuota=50%
[Install]
WantedBy=default.target
UNIT
    systemctl --user daemon-reload; systemctl --user enable --now tailscaled-user.service >/dev/null 2>&1
    echo "tailscaled running" ;;
  login) ts up --timeout=20s ${2:+--hostname="$2"} 2>&1 || true ;;
  serve)
    ts serve --bg --yes "http://127.0.0.1:${2:?port}"
    ts status --json | grep -m1 '"DNSName"' | sed 's/.*: "\(.*\)\.",*/https:\/\/\1/' ;;
  status) ts status ;;
  *) sed -n 2,12p "$0" | sed "s/^# \{0,1\}//"; exit 2 ;;
esac
