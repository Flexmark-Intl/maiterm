# macOS Data Protection Keychain verification

## Recovery checks before deployment

Builds through `289524f5` lack the following recovery fixes. Run the
loopback OAuth tests in `mcp_proxy::oauth::tests` and the account tests
in `switchPreflight.test.ts` when changing either path.

- Validate a provider response before it can become a pending write.
  With an expired grant, return a blank access token once and a valid one
  on the next request. The second request must reach the provider. A valid
  rotation interrupted by a lock must still retry storage without spending
  the previous refresh token again.
- Evaluate browser login health independently of Keychain availability.
  With an unreadable SSH token and local token use off, switch to an account
  with an expired login or recorded browser authentication failure. Keep
  the diagnosis and **Sign in again** visible alongside the Keychain warning.
  Signing in again clears only the browser warning.

Protected HTTP credentials include a fingerprint of the server name, creation
time, address, authentication mode and OAuth destination. A server recreated
under the same name in an older build cannot use the previous instance's
protected grant or manual client secret. An unbound protected HTTP item
requires a fresh sign-in or token.

## Moving credentials on macOS

The first provisioned build stores new MCP credentials and managed setup
tokens in the Data Protection Keychain. Each record has its own device-only
item in the app's private group. Development profiles still use the login
Keychain. Windows, Linux and runtime-owned login stores are unchanged.

Since 2026-12-17 those items are readable after the first unlock since
startup (`kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`), not only while
the Mac is unlocked. With "when unlocked", a locked screen failed every read:
SSH tabs that reconnected came up on the host's own login and every proxied
MCP server needed a sign-in, while the human worked from the phone. An item
saved by an earlier build changes class the first time it is used while the
Mac is unlocked (`credentials/mac.rs`, `readable_while_locked`); the value is
not read or rewritten for that. The synthetic probe below still checks the old
class and its locked-read denial.

`scripts/mac-keychain-relax-probe.swift` makes the same Keychain calls on
`org.maiterm.synthetic.relax.<UUID>` items (sign it as below; `seed`, then
`wait-lock`, then `clean`). On 2026-12-17, macOS 27.2, signed Flexmark:
- storing with the new access control onto an old-class item succeeds and
  keeps the old class, so the access control in the update query does not
  filter the match;
- the in-place access-control update switches the class and keeps the value;
- an older build's store (old access control) onto a switched item succeeds;
- with the screen locked, the old-class item returns -25308, while switched
  and new items read and store normally. A class lookup or switch on an old
  item while locked returns -25308, which `readable_while_locked` retries.
- Locked-read denial starts some time after the screen locks: a 15-second
  lock was not always seen.

In **Preferences → MCP servers** or **Preferences → Accounts**, choose **Move**
beside a saved credential. This is a one-time choice for each old item.
macOS can request permission for that item. If maiTerm already has access,
the move can succeed without a password prompt. Use the app's verification
message to confirm success. You can stop between items. Until moved, the
affected credential is unavailable.
Move a manual OAuth client secret first if its server also has a sign-in token.
On denial, unlock the Mac if necessary and retry from the same pane.
When an SSH restore needs a pending setup token, the affected window also
offers **Move and continue** before mounting terminals. The move requires
an explicit click. Moving that token releases other windows waiting for it.
**Continue without moving** accepts the host login fallback in this window.

### Repeated warnings during session restore

In the December 16 deployment, one pending setup token produced 116
“Agent account not applied” notifications during SSH restore. The message
“move this login Keychain item in maiTerm Preferences first” means the
item is still waiting for a move. It can appear before anyone has tried
to move the item. Check **Move saved credentials** in **Accounts** first.

An affected SSH session can use the remote host's existing login. Check
the account before continuing work. Moving the setup token only affects
future handoffs. Save work and reopen affected SSH sessions after the move,
then verify the account. For MCP servers showing the same message, use
**Move** in **MCP servers** before attempting a fresh sign-in.

For upgrade testing, restore multiple SSH tabs sharing one pending account.

1. Confirm the window offers the move before the first SSH command. Deny the
   macOS prompt. The original should remain, with retry and deferral available.
2. Defer. Expect no extra move notifications and a warning on each affected
   SSH tab. Outside startup, expect at most one notice per pending account
   per window. A genuine read error must still be visible.
3. Move the token in Accounts. Verify that existing sessions keep their
   warning and the next eligible SSH handoff reads the new item immediately.
4. Repeat with two windows and move the token in one. Both should resume.
   A webview reload with only live PTYs should skip the offer entirely.
5. Include a pending MCP credential. Verify that the server directs the
   operator to **Move**, keeps its tools listed and retries after the move.

### How moves protect the original item

At startup, maiTerm checks login item attributes without asking for the
password data. While a login item exists, ordinary reads and writes for that
address are blocked. A move reads the selected item, compares the protected
copy (including any destination binding) byte for byte and removes the login
item only after verification. If the app exits before removal, repeat the move.
A matching copy can be reused.
Forgetting an item removes any protected copy first.

An older build needs a new sign-in or key for a moved item. If a downgrade
leaves different values in both stores, maiTerm refuses to select a winner.
Remove the saved credential and sign in again or enter a fresh key. Keep the
original recovery information available before doing this. A move does not
revoke credentials with their providers.

If Hive setup left a login key without adding a server, paste the new key
in setup. Choose **Remove the old key** when offered, then paste the new key
again. A configured server uses the Preferences move instead. Moving its key
leaves a stopped server idle until the next request.

Before refreshing a protected OAuth grant, maiTerm checks that it can still
read the saved grant. If the Mac locks during the exchange, leave maiTerm
running and unlock it. The next request or watcher retry saves the replacement
before using it. A quit or crash before the retry loses that in-memory copy
and may require signing in again.

## Packaging

Keep the Developer ID profile outside the repo. Use
`~/Library/Developer/maiTerm/maiTerm_Developer_ID.provisionprofile` or set
`MAITERM_MAC_PROFILE` to its absolute path. Run `scripts/build-local.sh` for
the local app or `npm run tauri:build` for a release. Both supply
`Keychain.entitlements` and embed the profile before signing. A bare
`npx tauri build` omits this configuration. The installation script checks
the bundle before quitting maiTerm. If provisioning fails at runtime,
production credential access stops without falling back to login items.

The local release bundle passed strict signature, entitlement and profile
checks on 2026-12-13. This build did not install or launch the app. The
runtime checks below used disposable signed executables and synthetic data.

## Original signing check

On 2026-12-13 the installed maiTerm 3.25.0 passed strict signature verification for Flexmark
International LLC (`DZW3HRLJUU`) and `com.aiterm.app`. It had no embedded profile
or signed application identifier. The six Flexmark profiles found in the local
profile directories covered mobile platforms only. Flexmark now has the
explicit App ID `com.aiterm.app` and a **maiTerm Developer ID** macOS profile
expiring 2044-12-08. Its certificate matches the installed app's signing leaf.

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

The signed Rust example created 11 new synthetic records. Swift build B
verified their data and protection attributes before and after Rust rotated
each value and restored it. Rust verified all 11 on restart, deleted them
and checked absence. A separate signed test using the migration module moved
one synthetic login item, checked ordinary access was blocked before the move,
verified the new item and confirmed removal from both stores. The fake-store
suite covers refused access, interruptions, conflicting copies and deletion.

To repeat the Rust test, run `cargo build --offline --example keychain_probe`
in `src-tauri`. Use `target/debug/examples/keychain_probe` as the executable of
a third disposable bundle and sign it as below. With a fresh confirmed UUID,
run Rust `seed`, Swift `verify`, Rust `rotate`, Rust `verify`, Swift `verify`
and Rust `clean`. Keep the UUID until cleanup succeeds.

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
