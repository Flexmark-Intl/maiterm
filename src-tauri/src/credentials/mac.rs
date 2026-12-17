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

pub(super) fn entry(service: &str, account: &str) -> keyring::Result<keyring::Entry> {
    if !*PROVISIONED {
        return Err(keyring::Error::NoDefaultStore);
    }
    let inner = Cred::build(
        service,
        account,
        AccessPolicy::WhenUnlockedThisDeviceOnly,
        Some(GROUP.into()),
        false,
    )?;
    Ok(keyring::Entry { inner })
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
