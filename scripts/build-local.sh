#!/usr/bin/env bash
#
# build-local.sh — build maiTerm.app for scripts/deploy-local-build.sh, as fast as is safe.
#
# A local deploy installs only the .app, so this builds only that: no DMG (whose Finder race
# build-release.sh exists to retry), no updater .tar.gz (so no signing key needed), no
# notarization. `npm run check` runs alongside, since the frontend build (vite) doesn't type-check.
#
# No separate `cargo check`: the release build fails on every error it would catch.
# No `cargo test`: agents run the suite before they push and CI (test.yml, Windows) runs it on
# every push to main, so a deploy doesn't repeat it (Darryl, 2026-12-12; it added ~2 min).
# Instead this REPORTS what that leaves uncovered: commits not yet pushed, and the latest CI
# test run. Nothing here deploys.
#
# USAGE:
#   scripts/build-local.sh            then, if it passed: scripts/deploy-local-build.sh

set -uo pipefail

# It takes no arguments: refuse any (even --help) rather than start a build.
if (($#)); then
  echo "usage: scripts/build-local.sh   (no arguments; builds the .app for deploy-local-build.sh)" >&2
  exit 2
fi

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO"
LOGS="${TMPDIR:-/tmp}/maiterm-build-local"
mkdir -p "$LOGS"
APP="$REPO/src-tauri/target/release/bundle/macos/maiTerm.app"

# Empty APPLE_* still triggers notarization (and fails with a 401), so they must be unset.
unset APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID APPLE_API_KEY APPLE_API_ISSUER APPLE_API_KEY_PATH

start=$(date +%s)
echo "logs: $LOGS"
keychain=$(python3 scripts/check-macos-keychain.py --bundle-config) || exit 1

npm run check >"$LOGS/check.log" 2>&1 &
check_pid=$!

npx tauri build --bundles app --config "$keychain" --config '{"bundle":{"createUpdaterArtifacts":false}}' \
  >"$LOGS/build.log" 2>&1
build_rc=$?
echo "build: exit $build_rc ($(( $(date +%s) - start ))s)"
wait "$check_pid"; check_rc=$?
echo "npm run check: exit $check_rc"

fail=0
if [[ $check_rc -ne 0 ]] || grep -qE 'found [1-9][0-9]* errors?' "$LOGS/check.log"; then
  echo "FAILED: npm run check — see $LOGS/check.log"; tail -20 "$LOGS/check.log"; fail=1
fi
if [[ $build_rc -ne 0 ]]; then
  echo "FAILED: tauri build — see $LOGS/build.log"; tail -20 "$LOGS/build.log"; fail=1
elif ! codesign --verify --deep --strict "$APP" 2>"$LOGS/codesign.log"; then
  echo "FAILED: signature — see $LOGS/codesign.log"; fail=1
elif ! python3 scripts/check-macos-keychain.py "$APP"; then
  echo "FAILED: Keychain provisioning"; fail=1
fi
[[ $fail -ne 0 ]] && exit 1

echo "OK: $APP built $(stat -f '%Sm' "$APP/Contents/MacOS/aiterm"), signed, type-check passed"

# What the tests haven't seen. Report only: the human decides.
unpushed=$(git log --oneline origin/main..HEAD 2>/dev/null)
if [[ -n "$unpushed" ]]; then
  echo "NOT PUSHED (no CI run yet; tested only if their agent ran the suite):"
  echo "$unpushed" | sed 's/^/  /'
fi
ci=$(gh run list --workflow test.yml --branch main --limit 1 \
  --json conclusion,status,headSha,createdAt \
  --jq '.[0] | "\(.status) \(.conclusion) \(.headSha[0:8]) \(.createdAt)"' 2>/dev/null)
echo "latest CI test run (Windows): ${ci:-unavailable}"
