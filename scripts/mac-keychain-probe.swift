// Standalone macOS fixture for docs/mac-keychain-check.md. Never part of maiTerm.
import Foundation
import LocalAuthentication
import Security

let group = "DZW3HRLJUU.com.aiterm.app"
let count = 11
#if UPGRADE
let build = "B"
#else
let build = "A"
#endif

func require(_ condition: Bool, _ reason: String) {
    if !condition {
        FileHandle.standardError.write(Data(("FAILED: " + reason + "\n").utf8))
        exit(1)
    }
}

enum ResultState: Equatable {
    case verified, locked, missing, failed
}

typealias Attributes = [String: Any]
let policy = kSecAttrAccessibleWhenUnlockedThisDeviceOnly as String

func classify(_ status: OSStatus, _ attrs: Attributes?, _ expected: Data) -> ResultState {
    switch status {
    case errSecInteractionNotAllowed: return .locked
    case errSecItemNotFound: return .missing
    case errSecSuccess:
        guard let attrs,
              attrs[kSecAttrAccessGroup as String] as? String == group,
              attrs[kSecAttrAccessible as String] as? String == policy,
              attrs[kSecAttrSynchronizable as String] as? Bool != true,
              attrs[kSecValueData as String] as? Data == expected else { return .failed }
        return .verified
    default: return .failed
    }
}

func value(_ i: Int) -> Data {
    Data("SYNTHETIC-ONLY-\(i)-\(String(repeating: "x", count: 1024))".utf8)
}

func selfTest() {
    for i in 0..<count {
        let attrs: Attributes = [
            kSecAttrAccessGroup as String: group,
            kSecAttrAccessible as String: policy,
            kSecValueData as String: value(i),
        ]
        require(classify(errSecSuccess, attrs, value(i)) == .verified, "synthetic record")
        require(classify(errSecSuccess, attrs, value(i + 1)) == .failed, "wrong value")
        for (key, bad) in [(kSecAttrAccessGroup, "other" as Any), (kSecAttrAccessible, "other" as Any),
                           (kSecAttrSynchronizable, true as Any)] {
            var changed = attrs
            changed[key as String] = bad
            require(classify(errSecSuccess, changed, value(i)) == .failed, "attribute drift")
        }
        require(classify(errSecInteractionNotAllowed, nil, value(i)) == .locked, "locked")
        require(classify(errSecItemNotFound, nil, value(i)) == .missing, "missing")
        require(classify(errSecMissingEntitlement, nil, value(i)) == .failed, "entitlements")
    }
    print("Build \(build) offline checks passed for \(count) synthetic responses. No Keychain access.")
}

let args = Array(CommandLine.arguments.dropFirst())
if args == ["self-test"] {
    selfTest()
    exit(0)
}
require(args.count == 2 && ["seed", "verify", "wait-lock", "clean"].contains(args[0]),
        "expected self-test or MODE UUID")
guard let run = UUID(uuidString: args[1]) else { exit(2) }
let approved = ProcessInfo.processInfo.environment["MAITERM_KEYCHAIN_PROBE_RUN"]
require(approved.flatMap(UUID.init(uuidString:)) == run,
        "authorize this synthetic run by UUID")
require(Bundle.main.bundleIdentifier == "com.aiterm.app" &&
        FileManager.default.fileExists(atPath: Bundle.main.bundlePath + "/Contents/embedded.provisionprofile"),
        "provisioned probe bundle required")
let appKey = "com.apple.application-identifier"
let groupsKey = "keychain-access-groups"
guard let task = SecTaskCreateFromSelf(nil),
      let grants = SecTaskCopyValuesForEntitlements(task, [appKey, groupsKey] as CFArray, nil)
          as? Attributes else { exit(2) }
require(grants[appKey] as? String == group &&
        (grants[groupsKey] == nil || grants[groupsKey] as? [String] == [group]),
        "unexpected app identifier or access groups")
let service = "org.maiterm.synthetic.protected.\(run.uuidString)"

func query(_ i: Int) -> Attributes {
    let context = LAContext()
    context.interactionNotAllowed = true
    return [
        kSecClass as String: kSecClassGenericPassword,
        kSecUseDataProtectionKeychain as String: true,
        kSecUseAuthenticationContext as String: context,
        kSecAttrService as String: service,
        kSecAttrAccount as String: "synthetic-\(i)",
        kSecAttrSynchronizable as String: false,
    ]
}

func read(_ i: Int) -> ResultState {
    var request = query(i)
    request[kSecAttrAccessGroup as String] = group
    request[kSecReturnAttributes as String] = true
    request[kSecReturnData as String] = true
    var output: CFTypeRef?
    let status = SecItemCopyMatching(request as CFDictionary, &output)
    let state = classify(status, output as? Attributes, value(i))
    require(state != .failed, "record \(i) returned OSStatus \(status) or unexpected attributes")
    return state
}

if args[0] == "seed" {
    for i in 0..<count {
        var item = query(i)
        // Leave the group unset on creation to test the app's actual default.
        item[kSecAttrAccessible as String] = policy
        item[kSecValueData as String] = value(i)
        let status = SecItemAdd(item as CFDictionary, nil)
        require(status == errSecSuccess, "create \(i) returned OSStatus \(status)")
    }
}
if args[0] == "clean" {
    for i in 0..<count {
        let state = read(i)
        if state == .missing { continue }
        require(state == .verified, "refusing to remove unverified record")
        var item = query(i)
        item[kSecAttrAccessGroup as String] = group
        require(SecItemDelete(item as CFDictionary) == errSecSuccess && read(i) == .missing,
                "cleanup \(i)")
    }
} else {
    for i in 0..<count { require(read(i) == .verified, "read \(i)") }
    if args[0] == "wait-lock" {
        print("Lock the test session now. Waiting up to 120 seconds for access to stop.")
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(120))
        while true {
            let state = read(0)
            require(clock.now < deadline, "timed out waiting for locked access")
            if state == .locked { break }
            require(state == .verified, "record disappeared before lock")
            Thread.sleep(forTimeInterval: 0.5)
        }
        for i in 1..<count {
            require(read(i) == .locked, "expected interaction denied for \(i)")
            require(clock.now < deadline, "timed out checking locked access")
        }
    }
}
print("Build \(build) \(args[0]) passed for \(count) synthetic records")
