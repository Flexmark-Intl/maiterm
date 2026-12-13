# macOS Data Protection Keychain verification

**2026-12-13 · Awaiting the macOS Developer ID profile and a disposable test login.**
The installed maiTerm 3.25.0 passed strict signature verification for Flexmark
International LLC (`DZW3HRLJUU`) and `com.aiterm.app`. It had no embedded profile
or signed application identifier. The six Flexmark profiles found in the local
profile directories covered mobile platforms only. Leave production on the
existing backend until the signed test passes.

Apple's [TN3137](https://developer.apple.com/documentation/technotes/tn3137-on-mac-keychains)
explains why the protected store follows the macOS login and the app's
provisioned access groups. A temporary HOME or a separate file-based Keychain
cannot isolate this test. With no explicit keychain groups the expected
[private group](https://developer.apple.com/documentation/security/ksecattraccessgroup)
is the signed application identifier `DZW3HRLJUU.com.aiterm.app`. Treat a
change in that group as a migration decision. A team change can remove access.

## Verified offline

The bundle check recognized the installed signer and rejected the missing
entitlements and profile. It also rejected ad hoc test bundles including one
that claimed the right entitlements. The profile fixtures cover team, expiry,
certificate, platform and access-group changes. Profile metadata is diagnostic.
macOS checks the actual grant at launch, as described in
[TN3125](https://developer.apple.com/documentation/technotes/tn3125-inside-code-signing-provisioning-profiles).

Two different Swift binaries compiled on Apple silicon. Both passed offline
classification of 11 synthetic responses, including incorrect access groups,
cloud sync, wrong values, locked, missing and unentitled results. No live
Keychain records were accessed. Signed restart, upgrade, lock and prompt
behavior are **unverified**. The fixture tests Apple's SecItem API directly.
Repeat with the Rust adapter before rollout.

```sh
python3 scripts/check-macos-keychain.py --self-test
python3 scripts/check-macos-keychain.py /Applications/maiTerm.app
```

## Build two disposable fixtures

Run from the repo root using Bash. Keep the fixtures outside the installed
app. Only the self-test mode is suitable for a normal login.

```bash
set -e
work=$(mktemp -d)
xcrun swiftc scripts/mac-keychain-probe.swift -o "$work/A"
xcrun swiftc -D UPGRADE scripts/mac-keychain-probe.swift -o "$work/B"
for variant in A B; do
    app="$work/$variant.app"
    mkdir -p "$app/Contents/MacOS"
    cp "$work/$variant" "$app/Contents/MacOS/Probe"
    info="$app/Contents/Info.plist"
    plutil -create xml1 "$info"
    plutil -insert CFBundleIdentifier -string com.aiterm.app "$info"
    plutil -insert CFBundleExecutable -string Probe "$info"
    plutil -insert CFBundlePackageType -string APPL "$info"
    version=1
    if [[ $variant == B ]]; then version=2; fi
    plutil -insert CFBundleVersion -string "$version" "$info"
    "$app/Contents/MacOS/Probe" self-test
done
```

## Signed test still required

On the signing Mac, set `PROFILE` to a Flexmark **macOS Developer ID** profile
covering this app and signing certificate. Keep the signing identity on that
Mac. Copy just the two finished app bundles to the isolated Mac if required.

```bash
set -e
grants="$work/grants.plist"
plutil -create xml1 "$grants"
plutil -insert 'com\.apple\.application-identifier' -string DZW3HRLJUU.com.aiterm.app "$grants"
plutil -insert 'com\.apple\.developer\.team-identifier' -string DZW3HRLJUU "$grants"
for app in "$work/A.app" "$work/B.app"; do
    cp "$PROFILE" "$app/Contents/embedded.provisionprofile"
    codesign --force --options runtime --entitlements "$grants" \
        --sign 'Developer ID Application: Flexmark International LLC (DZW3HRLJUU)' "$app"
    python3 scripts/check-macos-keychain.py "$app"
done
```

In a **disposable graphical macOS login only**, set `work` to the directory
holding the bundles and explicitly set `MAITERM_DISPOSABLE_LOGIN` to the
disposable account's short name. This is an operator confirmation. It does
not create isolation. Use a fresh UUID and retain it for cleanup.

```bash
set -e
run=$(uuidgen)
echo "$run"
"$work/A.app/Contents/MacOS/Probe" seed "$run"
"$work/A.app/Contents/MacOS/Probe" verify "$run"
"$work/B.app/Contents/MacOS/Probe" verify "$run"
"$work/B.app/Contents/MacOS/Probe" wait-lock "$run"
# After unlocking
"$work/B.app/Contents/MacOS/Probe" verify "$run"
"$work/B.app/Contents/MacOS/Probe" clean "$run"
```

Record OS version, each command result and any prompts. Creation omits the
group. Reads require the private group, device-only unlocked access, disabled
sync and the exact synthetic value for every record. Each invocation starts a
fresh process. Lock the disposable session when prompted by `wait-lock` and
let it observe access denial before unlocking. The test requires
`errSecInteractionNotAllowed` on all 11 reads. Record a timeout or a different
status as a failed check and investigate before proceeding. If a step fails,
retain the UUID and run `clean` separately after unlocking. Cleanup verifies
the synthetic data before deleting each record.
