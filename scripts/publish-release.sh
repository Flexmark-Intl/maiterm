#!/usr/bin/env bash
#
# publish-release.sh — the end of a release, as one command.
#
# Run after the tag is pushed and scripts/build-release.sh has built, notarized and stapled
# the Mac artifacts. It waits for the tag's Windows and Linux builds, downloads them, writes
# latest.json from the .sig FILES (a hand-copied signature once broke updates), creates the
# GitHub release with the changelog entry as its notes, uploads every artifact plus the four
# version-less copies maiterm.dev links to, and checks those links answer.
#
# Refuses, before publishing anything, if a Mac artifact is missing, older than the release
# commit, or the DMG isn't notarized, or a CI build failed.
#
# USAGE: scripts/publish-release.sh        (version from package.json; tag vX.Y.Z on origin)
set -uo pipefail
cd "$(dirname "$0")/.."

V=$(node -p "require('./package.json').version")
TAG="v$V"
REPO=Flexmark-Intl/maiterm
B=src-tauri/target/release/bundle
DMG="$B/dmg/maiTerm_${V}_aarch64.dmg"
TGZ="$B/macos/maiTerm.app.tar.gz"
die() { echo >&2 "publish-release: $*"; exit 1; }

git ls-remote --exit-code --tags origin "refs/tags/$TAG" >/dev/null || die "$TAG is not on origin; push the tag first"
gh release view "$TAG" -R "$REPO" >/dev/null 2>&1 && die "release $TAG already exists"

# --- Mac artifacts: present, built after the release commit, DMG notarized -------------------
tagged=$(git log -1 --format=%ct "$TAG")
for f in "$DMG" "$TGZ" "$TGZ.sig"; do
  [[ -f "$f" ]] || die "missing $f (run scripts/build-release.sh)"
  (( $(stat -f %m "$f") > tagged )) || die "$f is older than the $TAG commit: a stale build"
done
# Capture first: `cmd | grep -q` fails under pipefail when grep exits early.
gate=$(spctl -a -t install -vv "$DMG" 2>&1)
[[ "$gate" == *'source=Notarized Developer ID'* ]] || die "$DMG is not notarized"
sig=$(codesign -dv "$B/macos/maiTerm.app" 2>&1)
[[ "$sig" == *'TeamIdentifier=DZW3HRLJUU'* ]] || die "the app is not signed by Flexmark"

# --- Release notes: this version's CHANGELOG section -------------------------------------------
NOTES=$(awk -v h="## $TAG" '$0==h {on=1; next} on && /^## v/ {exit} on' CHANGELOG.md)
[[ -n "${NOTES//[[:space:]]/}" ]] || die "no '## $TAG' section in CHANGELOG.md"
# The updater shows only the opening paragraph.
SUMMARY=$(printf '%s\n' "$NOTES" | awk 'NF {print; found=1; next} found {exit}')

# --- CI builds: wait for the tag's runs, then download ----------------------------------------
W=$(mktemp -d -t maiterm-publish)
trap 'rm -rf "$W"' EXIT
for wf in build-linux.yml build-windows.yml; do
  id=$(gh run list -R "$REPO" --workflow "$wf" --branch "$TAG" --limit 1 --json databaseId --jq '.[0].databaseId')
  [[ -n "$id" ]] || die "no $wf run for $TAG"
  echo "waiting for $wf (run $id)…"
  gh run watch "$id" -R "$REPO" --exit-status --interval 30 >/dev/null || die "$wf run $id failed"
  gh run download "$id" -R "$REPO" --dir "$W/${wf%.yml}" || die "could not download $wf artifacts"
done
one() { # exactly one match, or die
  local m=("$@"); [[ ${#m[@]} -eq 1 && -f "${m[0]}" ]] || die "expected one file, got: ${m[*]}"; echo "${m[0]}"; }
EXE=$(one "$W"/build-windows/*/maiTerm_${V}_x64-setup.exe)
APPIMAGE=$(one "$W"/build-linux/*/maiTerm_${V}_amd64.AppImage)
DEB=$(one "$W"/build-linux/*/maiTerm_${V}_amd64.deb)
# Each signature is its own artifact (…-windows-updater), so not beside the installer.
EXE_SIG=$(one "$W"/build-windows/*/maiTerm_${V}_x64-setup.exe.sig)
APPIMAGE_SIG=$(one "$W"/build-linux/*/maiTerm_${V}_amd64.AppImage.sig)

# --- latest.json, from the signature files -----------------------------------------------------
python3 - "$V" "$SUMMARY" "$TGZ.sig" "$APPIMAGE_SIG" "$EXE_SIG" "$W/latest.json" <<'EOF'
import json, sys, datetime
v, notes, mac, linux, win, out = sys.argv[1:]
sig = lambda p: open(p).read().strip()
base = f"https://github.com/Flexmark-Intl/maiterm/releases/download/v{v}"
json.dump({
    "version": f"v{v}",
    "notes": notes,
    "pub_date": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "platforms": {
        "darwin-aarch64": {"signature": sig(mac), "url": f"{base}/maiTerm.app.tar.gz"},
        "linux-x86_64": {"signature": sig(linux), "url": f"{base}/maiTerm_{v}_amd64.AppImage"},
        "windows-x86_64": {"signature": sig(win), "url": f"{base}/maiTerm_{v}_x64-setup.exe"},
    },
}, open(out, "w"), indent=2)
EOF

# --- Version-less copies: maiterm.dev links to /releases/latest/download/<these names> --------
mkdir -p "$W/fixed"
cp "$DMG" "$W/fixed/maiTerm-macos-aarch64.dmg"
cp "$EXE" "$W/fixed/maiTerm-windows-x64-setup.exe"
cp "$APPIMAGE" "$W/fixed/maiTerm-linux-amd64.AppImage"
cp "$DEB" "$W/fixed/maiTerm-linux-amd64.deb"

# --- Publish -----------------------------------------------------------------------------------
printf '%s\n' "$NOTES" > "$W/notes.md"
gh release create "$TAG" -R "$REPO" --title "$TAG" --notes-file "$W/notes.md" \
  "$DMG" "$TGZ" "$TGZ.sig" "$EXE" "$EXE_SIG" "$APPIMAGE" "$APPIMAGE_SIG" "$DEB" \
  "$W/latest.json" "$W"/fixed/* || die "gh release create failed"

fail=0
for name in maiTerm-macos-aarch64.dmg maiTerm-windows-x64-setup.exe maiTerm-linux-amd64.AppImage maiTerm-linux-amd64.deb latest.json; do
  code=$(curl -sIL -o /dev/null -w '%{http_code}' "https://github.com/$REPO/releases/latest/download/$name")
  echo "latest/download/$name → $code"
  [[ "$code" == 200 ]] || fail=1
done
(( fail )) && die "a maiterm.dev download link does not answer 200"
echo "published: https://github.com/$REPO/releases/tag/$TAG"
