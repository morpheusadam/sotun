#!/bin/sh
# SEC-1: the container entrypoint migrates with the owner credential but starts `sotun serve` without
# any SOTUN_OWNER_* variable. A stub `sotun` on PATH records its arguments and environment.
#   sh packaging/tests/entrypoint_env.sh
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
ENTRY=$HERE/../entrypoint.sh
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT INT TERM

mkdir "$TMP/bin"
cat > "$TMP/bin/sotun" <<'STUB'
#!/bin/sh
{ echo "ARGS=$*"; env | sort; echo "END"; } >> "$STUB_LOG"
STUB
chmod +x "$TMP/bin/sotun"

fail() { echo "FAIL: $*" >&2; exit 1; }

run() { # run <log> <entrypoint args...>
  log=$1; shift
  : > "$log"
  env -i PATH="$TMP/bin:/usr/bin:/bin" STUB_LOG="$log" \
    SOTUN_APP_PASSWORD=apppw SOTUN_OWNER_PASSWORD=ownerpw SOTUN_DB_HOST=db \
    sh "$ENTRY" "$@"
}

# split the log into one file per recorded invocation
block() { # block <log> <ARGS value> -> prints that invocation's lines
  awk -v want="ARGS=$2" '$0 == want { on = 1; print; next } on && $0 == "END" { exit } on { print }' "$1"
}

# --- serve: migrate (owner) then serve (no owner) -----------------------------------------
run "$TMP/serve.log" serve
migrate=$(block "$TMP/serve.log" migrate)
serve=$(block "$TMP/serve.log" serve)
[ -n "$migrate" ] || fail "sotun migrate was not run"
[ -n "$serve" ] || fail "sotun serve was not run"
echo "$migrate" | grep -q '^SOTUN_OWNER_DATABASE_URL=postgres://sotun_owner:ownerpw@db:5432/sotun$' \
  || fail "migrate has no owner URL"
echo "$serve" | grep -q '^SOTUN_DATABASE_URL=postgres://sotun_app:apppw@db:5432/sotun$' \
  || fail "serve lost the app URL"
if echo "$serve" | grep -q '^SOTUN_OWNER_'; then fail "serve still sees: $(echo "$serve" | grep '^SOTUN_OWNER_')"; fi
if echo "$serve" | grep -q 'ownerpw'; then fail "the owner password leaked into the serve environment"; fi

# --- owner URL given directly (not built from the password) is stripped too -----------------
: > "$TMP/url.log"
env -i PATH="$TMP/bin:/usr/bin:/bin" STUB_LOG="$TMP/url.log" SOTUN_SKIP_MIGRATE=1 \
  SOTUN_DATABASE_URL=postgres://sotun_app:x@h/db SOTUN_OWNER_DATABASE_URL=postgres://sotun_owner:y@h/db \
  sh "$ENTRY" serve
serve=$(block "$TMP/url.log" serve)
[ -n "$serve" ] || fail "serve (skip migrate) was not run"
if echo "$serve" | grep -q '^SOTUN_OWNER_'; then fail "explicit owner URL reached serve"; fi
[ -z "$(block "$TMP/url.log" migrate)" ] || fail "SOTUN_SKIP_MIGRATE=1 still migrated"

# --- provisioner keeps the owner credential ---------------------------------------------------
run "$TMP/prov.log" provisioner
prov=$(block "$TMP/prov.log" provisioner)
[ -n "$prov" ] || fail "sotun provisioner was not run"
echo "$prov" | grep -q '^SOTUN_OWNER_DATABASE_URL=' || fail "provisioner has no owner URL"

# --- other commands are passed through ---------------------------------------------------------
run "$TMP/doc.log" doctor
[ -n "$(block "$TMP/doc.log" doctor)" ] || fail "doctor was not passed through"

echo "ok: serve runs without SOTUN_OWNER_*; migrate and provisioner keep it"
