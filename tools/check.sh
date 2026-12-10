#!/usr/bin/env bash
# The full Sotun gate: fmt, clippy (all features, and the no-plugin build), every test in parallel
# (cargo-nextest, database tests included through tools/test_db.sh) and the web app.
#
#   tools/check.sh            full gate
#   SOTUN_CHECK_WEB=0 tools/check.sh   skip web/ (pnpm test + build)
#
# Compiles take /tmp/sotun-build.lock themselves (other worktrees share the machine), so never wrap
# this script in flock. Falls back to `cargo test` when cargo-nextest is not installed.
set -euo pipefail
cd "$(dirname "$0")/.."
JOBS=${SOTUN_JOBS:-4}
LOCK=${SOTUN_BUILD_LOCK:-/tmp/sotun-build.lock}
locked() { flock "$LOCK" "$@"; }
step() { printf '\n== %s\n' "$*"; }
t0=$(date +%s)

step "fmt"
cargo fmt --all -- --check

step "clippy (all features)"
locked cargo clippy --workspace --all-targets --all-features -j "$JOBS" -- -D warnings
step "clippy (no plugin runtime)"
locked cargo clippy -p sotun-wasm -p sotun-engine --all-targets -j "$JOBS" -- -D warnings

step "tests"
if cargo nextest --version >/dev/null 2>&1; then
  locked cargo nextest run --workspace --all-features --build-jobs "$JOBS" --no-run >/dev/null
  tools/test_db.sh cargo nextest run --workspace --all-features --build-jobs "$JOBS" \
    --test-threads "${SOTUN_TEST_THREADS:-num-cpus}" --no-fail-fast --status-level fail \
    --final-status-level fail
else
  locked cargo test --workspace --all-features -j "$JOBS" --no-run >/dev/null
  tools/test_db.sh cargo test --workspace --all-features -j "$JOBS"
fi

if [ "${SOTUN_CHECK_WEB:-1}" = 1 ] && [ -d web ]; then
  step "web"
  (cd web && pnpm install --frozen-lockfile --silent && pnpm test && pnpm build)
fi

if [ "${SOTUN_CHECK_WEB:-1}" = 1 ] && [ -d js/kit ]; then
  step "js/kit"
  (cd js/kit && pnpm install --frozen-lockfile --silent && pnpm typecheck && pnpm test)
fi

printf '\ncheck.sh: all green in %ss\n' "$(( $(date +%s) - t0 ))"
