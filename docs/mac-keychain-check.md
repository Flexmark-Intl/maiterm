# macOS Data Protection Keychain verification

**2026-12-13 · Flexmark signing, restart and upgrade verified with 11 synthetic items.**
The installed maiTerm 3.25.0 passed strict signature verification for Flexmark
International LLC (`DZW3HRLJUU`) and `com.aiterm.app`. It had no embedded profile
or signed application identifier. The six Flexmark profiles found in the local
profile directories covered mobile platforms only. Flexmark now has the
explicit App ID `com.aiterm.app` and a **maiTerm Developer ID** macOS profile
expiring 2044-12-08. Its certificate matches the installed app's signing leaf.
The profile stays outside the repository. Production still uses the existing
backend. Verify the Rust adapter and the packaged app before switching.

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
cloud sync, wrong values, locked, missing and unentitled results. A simulated
universal bundle with a missing Intel app identifier failed the per-slice check.

## Signed results

On macOS 27.2.1 arm64 both temporary app bundles passed strict Developer ID
signature checks, certificate and profile matching, entitlement checks and
launch. With the console confirmed locked, the first device-only synthetic
insert returned `errSecInteractionNotAllowed` (-25308) before any item was
created.

After unlock, build A created 11 synthetic items without specifying a group.
All 11 values and attributes matched on initial read, in a fresh build A
process and in the separately signed build B upgrade. Each read required
`DZW3HRLJUU.com.aiterm.app`, device-only access while unlocked and disabled
sync. Authentication UI was disabled throughout. These results cover new
items using Apple's SecItem API under the same team and app identifier.
Existing file-based Keychain items may still require approval during migration.

The first two-minute read check timed out without observing denied access.
On a second run the console lock flag changed from unlocked to locked and
all 11 reads returned `errSecInteractionNotAllowed`. A verification attempt
while the console still reported locked stopped before cleanup. Once the
console reported unlocked, build B read all 11 values again, deleted each
verified synthetic item and confirmed that every lookup returned
`errSecItemNotFound`.

```sh
python3 scripts/check-macos-keychain.py --self-test
python3 scripts/check-macos-keychain.py /Applications/maiTerm.app
```

## Build two disposable fixtures

Run from the repo root using Bash. Keep the fixtures outside the installed
app. The self-test mode makes no Keychain calls.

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

## Sign and run the probe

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

Use a disposable graphical macOS login or one whose owner explicitly approved
this synthetic check. Set `work` to the directory holding the bundles. The
probe only addresses `org.maiterm.synthetic.protected.<UUID>` with accounts
`synthetic-0` through `synthetic-10`. The UUID confirmation prevents
unintended runs. It does not isolate the login. Retain the UUID for cleanup.

```bash
set -e
run=$(uuidgen)
export MAITERM_KEYCHAIN_PROBE_RUN="$run"
echo "$run"
"$work/A.app/Contents/MacOS/Probe" seed "$run"
"$work/A.app/Contents/MacOS/Probe" verify "$run"
"$work/B.app/Contents/MacOS/Probe" verify "$run"
"$work/B.app/Contents/MacOS/Probe" wait-lock "$run"
```

Unlock the test session. Once the previous test has reported success,
run the following commands separately in the same shell.

```bash
"$work/B.app/Contents/MacOS/Probe" verify "$run"
"$work/B.app/Contents/MacOS/Probe" clean "$run"
unset MAITERM_KEYCHAIN_PROBE_RUN
```

Record OS version, each command result and any prompts. Creation omits the
group. Reads require the private group, device-only unlocked access, disabled
sync and the exact synthetic value for every record. Each invocation starts a
fresh process. Have the operator lock the session when prompted by `wait-lock` and
let it observe access denial before unlocking. The test requires
`errSecInteractionNotAllowed` on all 11 reads. Record a timeout or a different
status as a failed check and investigate before proceeding. If a step fails,
retain the UUID and run `clean` separately after unlocking. Cleanup verifies
the synthetic data before deleting each record.
