"""Inspect a signed maiTerm bundle without opening any Keychain items."""

import datetime
import pathlib
import plistlib
import subprocess
import sys
import tempfile

TEAM = "DZW3HRLJUU"
BUNDLE = "com.aiterm.app"
GROUP = f"{TEAM}.{BUNDLE}"
APP_ID = "com.apple.application-identifier"
TEAM_ID = "com.apple.developer.team-identifier"
GROUPS = "keychain-access-groups"


def check(signed, profile, leaf):
    problems = []
    if signed.get(APP_ID) != GROUP or signed.get(TEAM_ID) != TEAM:
        problems.append(f"expected signed {APP_ID}={GROUP} and {TEAM_ID}={TEAM}")
    # With no explicit groups the application identifier is the default.
    # This probe deliberately does not share credentials with another app.
    if signed.get(GROUPS, []) not in ([], [GROUP]):
        problems.append("unexpected signed Keychain access group")
    if not profile:
        return problems + ["missing Contents/embedded.provisionprofile"]
    if "OSX" not in profile.get("Platform", []) or profile.get("ProvisionsAllDevices") is not True:
        problems.append("expected a macOS Developer ID distribution profile")
    if TEAM not in profile.get("TeamIdentifier", []) or leaf not in profile.get("DeveloperCertificates", []):
        problems.append("profile does not match the Flexmark signing team and certificate")
    expires = profile.get("ExpirationDate")
    if not expires or expires <= datetime.datetime.now(datetime.timezone.utc).replace(tzinfo=None):
        problems.append("profile expiration missing or expired")
    allowed = profile.get("Entitlements", {})
    if allowed.get(APP_ID) not in (GROUP, TEAM + ".*") or allowed.get(TEAM_ID) != TEAM:
        problems.append("profile does not authorize the expected app and team")
    if signed.get(GROUPS) and not set(allowed.get(GROUPS, [])).intersection([GROUP, TEAM + ".*"]):
        problems.append("profile does not authorize the claimed group")
    return problems


def audit(app):
    def run(*args):
        return subprocess.check_output(args)

    # Pin the Developer ID Application class and team, not one certificate serial.
    requirement = (
        f'anchor apple generic and identifier "{BUNDLE}" and certificate leaf[subject.OU] = "{TEAM}"'
        " and certificate 1[field.1.2.840.113635.100.6.2.6] exists"
        " and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"
    )
    codesign = "/usr/bin/codesign"
    run(codesign, "--verify", "--strict", "-R=" + requirement, app)
    print(f"Verified Developer ID signature for {BUNDLE} under team {TEAM}", flush=True)
    with tempfile.TemporaryDirectory() as tmp:
        prefix = pathlib.Path(tmp) / "cert"
        raw = run(codesign, "-d", "--entitlements", "-", "--xml", f"--extract-certificates={prefix}", app)
        leaf = (prefix.parent / "cert0").read_bytes()
    path = app / "Contents/embedded.provisionprofile"
    # Profile metadata is a diagnostic. macOS validates the actual entitlement
    # grant at launch, including the authoritative DER representation.
    profile = plistlib.loads(run("/usr/bin/security", "cms", "-D", "-i", path)) if path.is_file() else None
    return check(plistlib.loads(raw) if raw else {}, profile, leaf)


def self_test():
    signed = {APP_ID: GROUP, TEAM_ID: TEAM}
    profile = dict(Platform=["OSX"], ProvisionsAllDevices=True, DeveloperCertificates=[b"test"],
                   TeamIdentifier=[TEAM], Entitlements={**signed, GROUPS: [TEAM + ".*"]},
                   ExpirationDate=datetime.datetime(2099, 1, 1))
    assert not check(signed, profile, b"test")
    assert not check({**signed, GROUPS: [GROUP]}, profile, b"test")
    assert check(signed, None, b"test")
    assert check(signed, profile, b"other")
    for change in [{APP_ID: TEAM + ".other"}, {TEAM_ID: "OTHER"}, {GROUPS: ["shared"]}]:
        assert check({**signed, **change}, profile, b"test")
    for change in [dict(Platform=["iOS"]), dict(ProvisionsAllDevices=False), dict(TeamIdentifier=["OTHER"]),
                   dict(ExpirationDate=datetime.datetime(2000, 1, 1)), dict(Entitlements={})]:
        assert check(signed, {**profile, **change}, b"test")
    print("Synthetic signing checks passed")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"] and __debug__:
        self_test()
    elif len(sys.argv) == 2 and sys.argv[1].endswith(".app"):
        try:
            issues = audit(pathlib.Path(sys.argv[1]).resolve())
        except (subprocess.CalledProcessError, OSError, plistlib.InvalidFileException) as exc:
            sys.exit(f"Unable to verify bundle or profile ({exc})")
        if issues:
            sys.exit("\n".join(issues))
        print(f"Expected private group {GROUP}. Verify access in a disposable login.")
    else:
        sys.exit("usage: check-macos-keychain.py path/to/maiTerm.app | --self-test")
