#!/usr/bin/env bash
#
# build-local.sh — build maiTerm.app for scripts/deploy-local-build.sh, as fast as is safe.
#
# A local deploy installs only the .app, so this builds only that: no DMG (whose Finder race
# build-release.sh exists to retry), no updater .tar.gz (so no signing key needed), no
# notarization. Checks overlap the release build instead of preceding it:
#
#   - npm run check   alongside; the frontend build (vite) does not type-check
#   - cargo test      compiled alongside, run after; in its own target dir, because cargo
#                     locks a whole target dir, so sharing src-tauri/target would serialize
#
# No separate `cargo check`: the release build fails on every error it would catch.
# Any failure exits non-zero, naming the step and its log. Nothing here deploys.
#
# USAGE:
#   scripts/build-local.sh            then, if it passed: scripts/deploy-local-build.sh

set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO"
LOGS="${TMPDIR:-/tmp}/maiterm-build-local"
mkdir -p "$LOGS"
APP="$REPO/src-tauri/target/release/bundle/macos/maiTerm.app"

# Empty APPLE_* still triggers notarization (and fails with a 401), so they must be unset.
unset APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID APPLE_API_KEY APPLE_API_ISSUER APPLE_API_KEY_PATH

start=$(date +%s)
echo "logs: $LOGS"

npm run check >"$LOGS/check.log" 2>&1 &
check_pid=$!

run_tests() {
  (cd src-tauri && CARGO_TARGET_DIR="$REPO/src-tauri/target/local-tests" cargo test --lib "$@")
}

# Only COMPILE the tests alongside the build. Running them there too was measured on
# 2026-12-12 to slow the release compile from 2m30 to 5m02 (CPU contention), so the
# suite itself runs after the build.
run_tests --no-run >"$LOGS/test-build.log" 2>&1 &
test_build_pid=$!

npx tauri build --bundles app --config '{"bundle":{"createUpdaterArtifacts":false}}' \
  >"$LOGS/build.log" 2>&1
build_rc=$?
echo "build: exit $build_rc ($(( $(date +%s) - start ))s)"

wait "$check_pid"; check_rc=$?
echo "npm run check: exit $check_rc"
wait "$test_build_pid"
run_tests >"$LOGS/test.log" 2>&1; test_rc=$?
echo "cargo test: exit $test_rc ($(( $(date +%s) - start ))s)"

fail=0
if [[ $check_rc -ne 0 ]] || grep -qE 'found [1-9][0-9]* errors?' "$LOGS/check.log"; then
  echo "FAILED: npm run check — see $LOGS/check.log"; tail -20 "$LOGS/check.log"; fail=1
fi
if [[ $test_rc -ne 0 ]]; then
  echo "FAILED: cargo test — see $LOGS/test.log"
  grep -E '^test .* FAILED|^failures:|panicked|^error' "$LOGS/test.log" | head -30; fail=1
fi
if [[ $build_rc -ne 0 ]]; then
  echo "FAILED: tauri build — see $LOGS/build.log"; tail -20 "$LOGS/build.log"; fail=1
elif ! codesign --verify --deep --strict "$APP" 2>"$LOGS/codesign.log"; then
  echo "FAILED: signature — see $LOGS/codesign.log"; fail=1
fi
[[ $fail -ne 0 ]] && exit 1

grep -E '^test result:' "$LOGS/test.log" | tail -1
echo "OK: $APP built $(stat -f '%Sm' "$APP/Contents/MacOS/aiterm"), signed, checks and tests passed"
