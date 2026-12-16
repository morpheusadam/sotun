#!/usr/bin/env bash
# One command before every commit (K2b): unused deps, fmt, clippy, tests, bench smoke.
# The heavy part is tools/check.sh; this wrapper adds the cheap extras around it.
#   scripts/check-all.sh            everything
#   SOTUN_CHECK_WEB=0 scripts/check-all.sh   skip web/ (passed through)
set -euo pipefail
cd "$(dirname "$0")/.."
step() { printf n== %sn "$*"; }
step "unused dependencies"
if command -v cargo-machete >/dev/null 2>&1; then cargo machete; else echo "skip: cargo install cargo-machete"; fi
tools/check.sh
step "bench smoke (authz pattern matcher)"
cargo bench -p sotun-authz --bench pattern >/dev/null
echo "check-all: OK"
