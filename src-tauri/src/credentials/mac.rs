//! The installed app must never fall back to legacy ACLs on a signing failure.
//! The build audit checks every slice and the profile. Check the running image
//! too, including the entitlement that authorizes the explicit private group.
use apple_native_keyring_store::protected::{AccessPolicy, Cred};
use security_framework::os::macos::code_signing::{Flags, SecCode, SecRequirement};
use std::sync::LazyLock;

const GROUP: &str = "DZW3HRLJUU.com.aiterm.app";

fn provisioned() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    if !exe
        .parent()
        .and_then(|dir| dir.parent())
        .is_some_and(|contents| contents.join("embedded.provisionprofile").is_file())
    {
        return false;
    }
    let requirement = format!(
        r#"anchor apple generic and identifier "com.aiterm.app"
        and certificate leaf[subject.OU] = "DZW3HRLJUU"
        and certificate 1[field.1.2.840.113635.100.6.2.6] exists
        and certificate leaf[field.1.2.840.113635.100.6.1.13] exists
        and entitlement["com.apple.application-identifier"] = "{GROUP}"
        and entitlement["com.apple.developer.team-identifier"] = "DZW3HRLJUU""#
    );
    let Ok(req) = requirement.parse::<SecRequirement>() else {
        return false;
    };
    SecCode::for_self(Flags::NONE)
        .and_then(|code| code.check_validity(Flags::NONE, &req))
        .is_ok()
}

pub(super) static PROVISIONED: LazyLock<bool> = LazyLock::new(provisioned);

/// Readable once the Mac has been unlocked after startup, including while the screen is
/// locked: an SSH reconnect or an MCP refresh while the human works from the phone needs it.
/// "When unlocked" made every such read fail (2026-12-16). Still device-only, never synced.
const POLICY: AccessPolicy = AccessPolicy::AfterFirstUnlockThisDeviceOnly;

pub(super) fn entry(service: &str, account: &str) -> keyring::Result<keyring::Entry> {
    if !*PROVISIONED {
        return Err(keyring::Error::NoDefaultStore);
    }
    let inner = Cred::build(service, account, POLICY, Some(GROUP.into()), false)?;
    Ok(keyring::Entry { inner })
}

/// Items saved by earlier builds are "when unlocked". The first time one is used while the
/// Mac is unlocked, give it `POLICY`'s class in place: the value is never read or rewritten.
/// Settled once per item per launch; until it settles it is tried on each use, and the item
/// stays exactly as readable as it was. Checked on signed test items (2026-12-17): the switch
/// keeps the value, and stores from this build and from older builds work on either class.
pub(super) fn readable_while_locked(service: &str, account: &str) {
    use parking_lot::Mutex;
    use std::collections::HashSet;
    static DONE: LazyLock<Mutex<HashSet<(String, String)>>> = LazyLock::new(Default::default);
    const LOCKED: i32 = -25308; // errSecInteractionNotAllowed: an old item while the Mac is locked
    let key = (service.to_owned(), account.to_owned());
    if !*PROVISIONED || DONE.lock().contains(&key) {
        return;
    }
    match relax(service, account) {
        Ok(outcome) => {
            if let Relaxed::Changed = outcome {
                log::info!("credentials: {service}/{account} is now readable while the Mac is locked");
            }
            DONE.lock().insert(key);
        }
        Err(LOCKED) => {}
        Err(status) => {
            // Logged once; still retried, in case the next attempt goes through.
            static WARNED: LazyLock<Mutex<HashSet<(String, String)>>> = LazyLock::new(Default::default);
            if WARNED.lock().insert(key) {
                log::warn!(
                    "credentials: could not make {service}/{account} readable while the Mac is locked (OSStatus {status})"
                );
            }
        }
    }
}

enum Relaxed {
    Changed,
    Already,
    Absent,
}

fn relax(service: &str, account: &str) -> Result<Relaxed, i32> {
    use core_foundation::{
        base::{CFType, TCFType},
        boolean::CFBoolean,
        dictionary::{CFDictionary, CFMutableDictionary},
        string::CFString,
    };
    use security_framework_sys::{access_control::*, item::*, keychain_item::*};

    const NOT_FOUND: i32 = -25300;
    // Not in security-framework-sys. The protection class an item reports, e.g. "cku".
    extern "C" {
        static kSecAttrAccessible: core_foundation::string::CFStringRef;
    }
    let key = |k| unsafe { CFString::wrap_under_get_rule(k) };
    let query = |extra: &[(CFString, CFType)]| {
        let mut pairs = vec![
            (key(unsafe { kSecClass }), key(unsafe { kSecClassGenericPassword }).as_CFType()),
            (key(unsafe { kSecAttrService }), CFString::new(service).as_CFType()),
            (key(unsafe { kSecAttrAccount }), CFString::new(account).as_CFType()),
            (key(unsafe { kSecAttrAccessGroup }), CFString::new(GROUP).as_CFType()),
            (key(unsafe { kSecUseDataProtectionKeychain }), CFBoolean::true_value().as_CFType()),
        ];
        pairs.extend_from_slice(extra);
        CFDictionary::from_CFType_pairs(&pairs)
    };
    let wanted = key(unsafe { kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly });

    // Attributes only: this never returns the value.
    let mut found: core_foundation::base::CFTypeRef = std::ptr::null();
    let lookup = query(&[(key(unsafe { kSecReturnAttributes }), CFBoolean::true_value().as_CFType())]);
    match unsafe { SecItemCopyMatching(lookup.as_concrete_TypeRef(), &mut found) } {
        0 => {}
        NOT_FOUND => return Ok(Relaxed::Absent),
        status => return Err(status),
    }
    let attrs = unsafe { CFDictionary::<CFString, CFType>::wrap_under_create_rule(found as _) };
    let class = attrs
        .find(key(unsafe { kSecAttrAccessible }))
        .and_then(|v| v.downcast::<CFString>());
    if class.as_ref() == Some(&wanted) {
        return Ok(Relaxed::Already);
    }

    // The item was made with an access control (protection, no flags), so change that.
    let control = unsafe {
        SecAccessControlCreateWithFlags(
            std::ptr::null(),
            wanted.as_CFTypeRef(),
            0,
            std::ptr::null_mut(),
        )
    };
    if control.is_null() {
        return Err(-50);
    }
    let control = unsafe { CFType::wrap_under_create_rule(control as _) };
    let mut update = CFMutableDictionary::<CFString, CFType>::new();
    update.add(&key(unsafe { kSecAttrAccessControl }), &control);
    let target = query(&[]);
    let status = unsafe { SecItemUpdate(target.as_concrete_TypeRef(), update.as_concrete_TypeRef()) };
    // Should the OS refuse a new access control on an existing item, the bare class is the
    // other documented way to say the same thing.
    let status = match status {
        0 | NOT_FOUND => status,
        _ => {
            let mut update = CFMutableDictionary::<CFString, CFType>::new();
            update.add(&key(unsafe { kSecAttrAccessible }), &wanted.as_CFType());
            unsafe { SecItemUpdate(target.as_concrete_TypeRef(), update.as_concrete_TypeRef()) }
        }
    };
    match status {
        0 => Ok(Relaxed::Changed),
        NOT_FOUND => Ok(Relaxed::Absent),
        status => Err(status),
    }
}

/// Match only the login Keychain used by keyring v4. No password data or
/// authenticated item searches at startup. Only -25300 means absent.
pub(super) fn legacy_exists(service: &str, account: &str) -> keyring::Result<bool> {
    use apple_native_keyring_store::keychain::decode_error;
    use security_framework::item::{ItemClass, ItemSearchOptions};
    use security_framework::os::macos::keychain::{SecKeychain, SecPreferencesDomain};
    let login = SecKeychain::default_for_domain(SecPreferencesDomain::User)
        .map_err(|e| keyring::Error::NoStorageAccess(Box::new(e)))?;
    match ItemSearchOptions::new()
        .keychains(&[login])
        .class(ItemClass::generic_password())
        .service(service)
        .account(account)
        .load_attributes(true)
        .search()
    {
        Ok(_) => Ok(true),
        Err(e) if e.code() == -25300 => Ok(false),
        Err(e) => Err(decode_error(e)),
    }
}
