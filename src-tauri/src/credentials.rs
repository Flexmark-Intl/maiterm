//! Storage boundary for maiTerm-owned credentials. Runtime login stores are out of scope.
//! Preserve service names and wire formats. Older builds cannot see a moved macOS item.
//! Call from blocking threads. Domain modules own validation, encoding and caching.

use crate::state::persistence::app_data_slug;
#[cfg(all(target_os = "macos", not(test)))]
mod mac;
#[cfg(any(target_os = "macos", test))]
mod migration;
#[cfg(all(target_os = "macos", not(test)))]
pub(crate) mod moves;
#[cfg(test)]
use fake::Entry;
#[cfg(not(test))]
use keyring::Entry;

/// A token in memory. Exists so the value cannot be printed by accident.
///
/// `Debug` is implemented by hand and prints a fixed redaction. Do not add `Display`,
/// `Serialize`, or `#[derive(Debug)]` here: the point of the type is that every route to a
/// string is one someone had to write on purpose. Getting it out is `expose()`, which is
/// deliberately ugly to read at a call site.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    /// Remove surrounding whitespace before validation and persistence. A trailing
    /// newline from setup-token stdout can make a login fall back to another account.
    /// Whitespace inside JSON fields is preserved.
    pub fn new(value: impl Into<String>) -> Self {
        let value = value.into();
        if value.trim().len() == value.len() {
            Self(value)
        } else {
            Self(value.trim().to_owned())
        }
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}
impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Not even the length: it is a fingerprint, and this shows up in panic output.
        f.write_str("Secret(<redacted>)")
    }
}

/// What went wrong, in terms that are safe to log and to show a user.
#[derive(Debug)]
pub enum VaultError {
    /// The login item is still present. No transfer has been attempted by this read.
    MoveRequired,
    /// No usable keychain on this machine — a headless Linux box with no Secret Service
    /// provider, a locked login keychain, a platform with no backend compiled in. **The caller
    /// must degrade to local-only, never to a file.**
    Unavailable(String),
    /// The keychain is there and refused this specific operation.
    Failed { op: &'static str, detail: String },
    /// Asked for a token that was never stored, or has since been removed.
    NotFound,
}

impl std::fmt::Display for VaultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VaultError::MoveRequired => f.write_str("move the saved credential in maiTerm Preferences first"),
            VaultError::Unavailable(why) => write!(f, "no OS keychain is available ({why})"),
            VaultError::Failed { op, detail } => write!(f, "keychain {op} failed: {detail}"),
            VaultError::NotFound => write!(f, "no token stored for that account"),
        }
    }
}

/// A caller supplies a bare id. Only this module constructs keyring suffixes.
#[derive(Clone, Copy)]
pub(crate) enum Record<'a> {
    ManagedSetup(&'a str),
    McpHttp(&'a str),
    McpClientSecret(&'a str),
    McpStdioKey(&'a str),
}

impl Record<'_> {
    fn address(self, profile: &str) -> Result<(String, String), VaultError> {
        let (namespace, id, suffix) = match self {
            Self::ManagedSetup(id) => ("accounts", id, ""),
            Self::McpHttp(id) => ("mcp", id, ""),
            Self::McpClientSecret(id) => ("mcp", id, "#client"),
            // Older builds read the bare id as a bearer token for unknown auth types.
            Self::McpStdioKey(id) => ("mcp", id, "#key"),
        };
        // A raw MCP id must never be able to alias a different kind of record.
        if id.is_empty() || id.contains('\0') || (namespace == "mcp" && id.contains('#')) {
            return Err(VaultError::Failed {
                op: "address",
                detail: "invalid credential id".into(),
            });
        }
        Ok((format!("{profile}.{namespace}"), format!("{id}{suffix}")))
    }

    fn access<T>(
        self,
        operation: impl FnOnce(&Entry) -> Result<T, VaultError>,
    ) -> Result<T, VaultError> {
        let (service, user) = self.address(app_data_slug())?;
        #[cfg(all(target_os = "macos", not(test)))]
        if app_data_slug() == "com.aiterm.app" {
            return migration::access(&service, &user, operation);
        }
        operation(&Entry::new(&service, &user).map_err(|e| map_error("open", e))?)
    }

    pub(crate) fn store(self, value: &Secret) -> Result<(), VaultError> {
        self.access(|entry| {
            entry
                .set_password(value.expose())
                .map_err(|e| map_error("store", e))
        })
    }

    pub(crate) fn read(self) -> Result<Option<Secret>, VaultError> {
        self.access(|entry| match entry.get_password() {
            Ok(value) => Ok(Some(Secret::new(value))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(map_error("read", e)),
        })
    }

    pub(crate) fn delete(self) -> Result<(), VaultError> {
        #[cfg(all(target_os = "macos", not(test)))]
        if app_data_slug() == "com.aiterm.app" {
            let (service, user) = self.address(app_data_slug())?;
            return migration::delete(&service, &user);
        }
        self.access(|entry| match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(map_error("delete", e)),
        })
    }

    #[cfg(test)]
    pub(crate) fn fail_next(self, error: keyring::Error) {
        self.access(|entry| {
            entry.fail_next(error);
            Ok(())
        })
        .unwrap();
    }
}

/// Query initialization only. Probing with a write could cause an ACL prompt.
pub fn available() -> bool {
    #[cfg(all(target_os = "macos", not(test)))]
    if app_data_slug() == "com.aiterm.app" {
        return *mac::PROVISIONED;
    }
    Entry::store_status().is_ok()
}

/// macOS uses PlatformFailure for Deny and Cancel too. Only an unavailable
/// backend should disable remote setup. Never format provider errors, which
/// may include the original data or an untrusted platform message.
fn map_error(op: &'static str, error: keyring::Error) -> VaultError {
    use keyring::Error::*;
    match error {
        NoEntry => VaultError::NotFound,
        NoDefaultStore => {
            VaultError::Unavailable("the platform credential store could not be initialized".into())
        }
        NoStorageAccess(_) => {
            VaultError::Unavailable("the credential store is locked or inaccessible".into())
        }
        other => VaultError::Failed {
            op,
            detail: match other {
                BadEncoding(_) | BadDataFormat(..) => "the stored credential is unreadable",
                TooLong(..) => "the credential exceeds a platform limit",
                Ambiguous(_) => "multiple matching credentials",
                _ => "the OS keychain did not complete the operation",
            }
            .into(),
        },
    }
}

#[cfg(test)]
mod fake {
    use super::Secret;
    use parking_lot::Mutex;
    use std::{collections::HashMap, sync::LazyLock};

    type Address = (String, String);
    static ITEMS: LazyLock<Mutex<HashMap<Address, Secret>>> = LazyLock::new(Default::default);
    static FAILURES: LazyLock<Mutex<HashMap<Address, (usize, keyring::Error)>>> =
        LazyLock::new(Default::default);

    // Mirror the native operations so tests exercise the same addressing,
    // serialization and error paths, including calls from blocking workers.
    pub(super) struct Entry(Address);
    impl Entry {
        pub(super) fn new(service: &str, user: &str) -> Result<Self, keyring::Error> {
            Ok(Self((service.into(), user.into())))
        }
        pub(super) fn store_status() -> Result<(), keyring::Error> {
            Ok(())
        }
        pub(super) fn fail_next(&self, error: keyring::Error) {
            self.fail_after(0, error);
        }
        pub(super) fn fail_after(&self, count: usize, error: keyring::Error) {
            FAILURES.lock().insert(self.0.clone(), (count, error));
        }
        fn check_access(&self) -> Result<(), keyring::Error> {
            let mut failures = FAILURES.lock();
            if let Some((count, _)) = failures.get_mut(&self.0) {
                if *count == 0 {
                    return Err(failures.remove(&self.0).unwrap().1);
                }
                *count -= 1;
            }
            Ok(())
        }
        pub(super) fn set_password(&self, value: &str) -> Result<(), keyring::Error> {
            self.check_access()?;
            ITEMS.lock().insert(self.0.clone(), Secret(value.into()));
            Ok(())
        }
        pub(super) fn get_password(&self) -> Result<String, keyring::Error> {
            self.check_access()?;
            ITEMS
                .lock()
                .get(&self.0)
                .map(|v| v.0.clone())
                .ok_or(keyring::Error::NoEntry)
        }
        pub(super) fn delete_credential(&self) -> Result<(), keyring::Error> {
            self.check_access()?;
            ITEMS
                .lock()
                .remove(&self.0)
                .map(|_| ())
                .ok_or(keyring::Error::NoEntry)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_addresses_preserve_profiles_and_item_names() {
        for profile in ["com.aiterm.app", "com.aiterm.dev", "com.aiterm.dev.other"] {
            for (record, service, user) in [
                (Record::ManagedSetup("same"), "accounts", "same"),
                (Record::McpHttp("same"), "mcp", "same"),
                (Record::McpClientSecret("same"), "mcp", "same#client"),
                (Record::McpStdioKey("same"), "mcp", "same#key"),
            ] {
                assert_eq!(
                    record.address(profile).unwrap(),
                    (format!("{profile}.{service}"), user.to_owned())
                );
            }
        }
        for id in ["", "a\0b", "same#client", "same#key"] {
            assert!(matches!(
                Record::McpHttp(id).read(),
                Err(VaultError::Failed { op: "address", .. })
            ));
        }
    }

    #[test]
    fn missing_locked_denied_and_malformed_are_distinct_and_redacted() {
        let item = Record::McpHttp("error-test");
        assert!(item.read().unwrap().is_none());
        for error in [
            keyring::Error::NoDefaultStore,
            keyring::Error::NoStorageAccess("CANARY".into()),
        ] {
            item.fail_next(error);
            let err = item.read().unwrap_err();
            assert!(matches!(err, VaultError::Unavailable(_)));
            assert!(!format!("{err:?} {err}").contains("CANARY"));
        }
        for error in [
            keyring::Error::PlatformFailure("CANARY".into()),
            keyring::Error::BadDataFormat(b"CANARY".to_vec(), "CANARY".into()),
        ] {
            item.fail_next(error);
            let err = item.read().unwrap_err();
            assert!(matches!(err, VaultError::Failed { op: "read", .. }));
            assert!(!format!("{err:?} {err}").contains("CANARY"));
        }
    }

    /// Optional native smoke test. Even a filtered run needs explicit opt-in
    /// because an unsigned test executable can trigger a macOS prompt.
    #[test]
    fn round_trips_through_the_real_keychain() {
        if std::env::var("VAULT_KEYCHAIN_TEST").as_deref() != Ok("1") {
            return;
        }
        let id = format!("test-{}", uuid::Uuid::new_v4());
        let (service, user) = Record::ManagedSetup(&id).address(app_data_slug()).unwrap();
        let entry = keyring::Entry::new(&service, &user).unwrap();
        assert!(matches!(entry.get_password(), Err(keyring::Error::NoEntry)));
        entry.set_password("synthetic-test-value").unwrap();
        let got = entry.get_password();
        entry.delete_credential().unwrap();
        assert!(got.is_ok_and(|s| s == "synthetic-test-value"));
        assert!(matches!(entry.get_password(), Err(keyring::Error::NoEntry)));
    }
}
