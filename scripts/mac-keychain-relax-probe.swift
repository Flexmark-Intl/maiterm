// Synthetic check of the Keychain calls behind "readable while locked".
// Touches only org.maiterm.synthetic.relax.<run> items. Never prints a value.
import Foundation
import Security
setvbuf(stdout, nil, _IOLBF, 0)

let group = "DZW3HRLJUU.com.aiterm.app"
let args = CommandLine.arguments
guard args.count == 3 else { print("usage: Probe <cmd> <run-uuid>"); exit(2) }
let cmd = args[1], run = args[2]
let service = "org.maiterm.synthetic.relax.\(run)"
let old = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
let new = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly

func base(_ acct: String) -> [String: Any] {
    [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service,
     kSecAttrAccount as String: acct, kSecAttrAccessGroup as String: group,
     kSecUseDataProtectionKeychain as String: true]
}
func control(_ cls: CFString) -> SecAccessControl {
    SecAccessControlCreateWithFlags(nil, cls, [], nil)!
}
func name(_ cls: Any?) -> String {
    guard let s = cls as? String else { return "none" }
    if s == new as String { return "after-first-unlock" }
    if s == old as String { return "when-unlocked" }
    return s
}
// What the Rust crate's set_secret does: add with the access control, and on a
// duplicate update with the access control still in the query.
func store(_ acct: String, _ value: String, _ cls: CFString) -> OSStatus {
    var q = base(acct); q[kSecAttrAccessControl as String] = control(cls)
    var add = q; add[kSecValueData as String] = value.data(using: .utf8)!
    let s = SecItemAdd(add as CFDictionary, nil)
    if s != errSecDuplicateItem { return s }
    return SecItemUpdate(q as CFDictionary, [kSecValueData as String: value.data(using: .utf8)!] as CFDictionary)
}
func read(_ acct: String) -> (OSStatus, String?) {
    var q = base(acct); q[kSecReturnData as String] = true
    var out: CFTypeRef?
    let s = SecItemCopyMatching(q as CFDictionary, &out)
    return (s, (out as? Data).flatMap { String(data: $0, encoding: .utf8) })
}
func cls(_ acct: String) -> (OSStatus, String) {
    var q = base(acct); q[kSecReturnAttributes as String] = true
    var out: CFTypeRef?
    let s = SecItemCopyMatching(q as CFDictionary, &out)
    return (s, name((out as? [String: Any])?[kSecAttrAccessible as String]))
}
// What the Rust relax() sends.
func relax(_ acct: String) -> (OSStatus, OSStatus?) {
    let s = SecItemUpdate(base(acct) as CFDictionary,
                          [kSecAttrAccessControl as String: control(new)] as CFDictionary)
    if s == errSecSuccess || s == errSecItemNotFound { return (s, nil) }
    let s2 = SecItemUpdate(base(acct) as CFDictionary,
                           [kSecAttrAccessible as String: new] as CFDictionary)
    return (s, s2)
}
func check(_ what: String, _ ok: Bool) { print("\(ok ? "PASS" : "FAIL") \(what)"); if !ok { failed = true } }
var failed = false
func valueIs(_ acct: String, _ v: String) -> Bool { let r = read(acct); return r.0 == 0 && r.1 == v }

switch cmd {
case "seed":
    for a in ["old-control", "relaxed", "store-new-on-old", "fresh-new"] { _ = SecItemDelete(base(a) as CFDictionary) }
    check("seed old-class items", store("old-control", "c1", old) == 0 && store("relaxed", "r1", old) == 0
          && store("store-new-on-old", "s1", old) == 0)
    print("class after seed:", cls("relaxed").1, cls("old-control").1)

    // 1. Storing with the NEW access control onto an item still in the OLD class.
    let s = store("store-new-on-old", "s2", new)
    print("store new-AC on old item: status \(s), class \(cls("store-new-on-old").1)")
    check("store with new AC on old item: value updated", valueIs("store-new-on-old", "s2"))
    // 2. Storing with the OLD access control on an old item (today's behaviour).
    check("store with old AC on old item", store("old-control", "c2", old) == 0 && valueIs("old-control", "c2"))
    // 3. The in-place switch.
    let (a, b) = relax("relaxed")
    print("relax: access-control update \(a), class fallback \(b.map(String.init) ?? "-")")
    check("relax switched class", cls("relaxed").1 == "after-first-unlock")
    check("relax kept the value", valueIs("relaxed", "r1"))
    check("relax again is harmless", { let r = relax("relaxed"); return r.0 == 0 || r.1 == 0 }())
    // 4. Stores on a switched item: new AC (this build) and old AC (an older build).
    check("store with new AC on switched item", store("relaxed", "r2", new) == 0 && valueIs("relaxed", "r2"))
    let o = store("relaxed", "r3", old)
    print("older build's store on switched item: status \(o), value r3? \(valueIs("relaxed", "r3")), class \(cls("relaxed").1)")
    _ = store("relaxed", "r2", new); _ = relax("relaxed")
    // 5. A brand-new item stored with the new class.
    check("fresh item with new class", store("fresh-new", "f1", new) == 0 && cls("fresh-new").1 == "after-first-unlock")
    // 6. Relax on an absent item.
    check("relax on absent item reports not found", relax("absent").0 == errSecItemNotFound)
case "wait-lock":
    print("Lock the screen now (Ctrl-Cmd-Q). Waiting up to 30 minutes...")
    let deadline = Date().addingTimeInterval(1800)
    while Date() < deadline {
        if read("old-control").0 == errSecInteractionNotAllowed { print("denial seen at \(Date())"); break }
        Thread.sleep(forTimeInterval: 1)
    }
    let control = read("old-control").0
    check("old-class item denied while locked (status \(control))", control == errSecInteractionNotAllowed)
    check("switched item readable while locked", valueIs("relaxed", "r2"))
    check("fresh new-class item readable while locked", valueIs("fresh-new", "f1"))
    check("store on switched item while locked", store("relaxed", "r2", new) == 0)
    print("class lookup on old item while locked: status \(cls("old-control").0)")
    print("relax on old item while locked: status \(relax("old-control").0)")
case "clean":
    for a in ["old-control", "relaxed", "store-new-on-old", "fresh-new"] {
        print("delete \(a): \(SecItemDelete(base(a) as CFDictionary))")
    }
default:
    print("unknown command"); exit(2)
}
exit(failed ? 1 : 0)
