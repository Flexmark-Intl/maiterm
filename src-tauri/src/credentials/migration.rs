//! The login item itself is the migration marker. Until it is removed, no
//! background reader or writer can consume the copy, including after a crash.
//! After removal, an older build needs a fresh sign-in. If it recreates the
//! login item, never silently choose between conflicting refresh tokens.
use super::{map_error, Entry, VaultError};

#[cfg(test)]
mod tests;

fn failed(detail: &str) -> VaultError {
    VaultError::Failed {
        op: "migration",
        detail: detail.into(),
    }
}

fn remove(entry: &Entry) -> Result<(), VaultError> {
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(map_error("delete", e)),
    }
}

struct Pair {
    login: Entry,
    protected: Entry,
}

impl Pair {
    fn access<T>(
        &self,
        pending: bool,
        operation: impl FnOnce(&Entry) -> Result<T, VaultError>,
    ) -> Result<T, VaultError> {
        if pending {
            return Err(VaultError::MoveRequired);
        }
        operation(&self.protected)
    }

    fn delete(&self, pending: bool) -> Result<(), VaultError> {
        // Delete any staged copy first. Otherwise removing the login item
        // could activate a credential the user intended to forget.
        remove(&self.protected)?;
        if pending {
            remove(&self.login)?;
        }
        Ok(())
    }

    fn transfer(&self, prefix: &str) -> Result<(), VaultError> {
        let value = self
            .login
            .get_password()
            .map_err(|e| map_error("read", e))?;
        if value.is_empty() {
            return Err(failed("the login Keychain item is empty"));
        }
        // Only protected HTTP records carry an instance binding. Preserve
        // the login document verbatim, including fields a newer build added.
        let value = format!("{prefix}{value}");
        match self.protected.get_password() {
            Ok(copy) if copy != value => {
                return Err(failed(
                    "two different copies exist. Remove the saved credential and sign in again",
                ))
            }
            Ok(_) => (), // Retry after verification or removal was interrupted.
            Err(keyring::Error::NoEntry) => self
                .protected
                .set_password(&value)
                .map_err(|e| map_error("store", e))?,
            Err(e) => return Err(map_error("read", e)),
        }
        let saved = self
            .protected
            .get_password()
            .map_err(|e| map_error("verify", e))?;
        if saved != value {
            return Err(failed("the protected copy could not be verified"));
        }
        self.login
            .delete_credential()
            .map_err(|e| map_error("delete", e))
    }
}

#[cfg(not(test))]
mod native {
    use super::*;
    use crate::credentials::mac;
    use parking_lot::Mutex;
    use std::{
        collections::HashMap,
        sync::{Arc, LazyLock, Weak},
    };

    // No unrelated account or proxy waits for another item's approval.
    type Locks = HashMap<(String, String), Weak<Mutex<()>>>;
    static LOCKS: LazyLock<Mutex<Locks>> = LazyLock::new(Default::default);

    fn with_pair<T>(
        service: &str,
        user: &str,
        f: impl FnOnce(Pair, bool) -> Result<T, VaultError>,
    ) -> Result<T, VaultError> {
        let lock = {
            let mut locks = LOCKS.lock();
            locks.retain(|_, l| l.strong_count() > 0);
            let slot = locks.entry((service.into(), user.into())).or_default();
            slot.upgrade().unwrap_or_else(|| {
                let lock = Arc::new(Mutex::new(()));
                *slot = Arc::downgrade(&lock);
                lock
            })
        };
        let _guard = lock.lock();
        let protected = mac::entry(service, user).map_err(|e| map_error("open", e))?;
        let login = Entry::new(service, user).map_err(|e| map_error("open", e))?;
        let pending = mac::legacy_exists(service, user).map_err(|e| map_error("inspect", e))?;
        f(Pair { login, protected }, pending)
    }

    pub(crate) fn access<T>(
        service: &str,
        user: &str,
        op: impl FnOnce(&Entry) -> Result<T, VaultError>,
    ) -> Result<T, VaultError> {
        with_pair(service, user, |pair, pending| {
            // Before the operation and under the item's lock, so a store-first caller
            // switches it too and no write races the class change.
            if !pending {
                mac::readable_while_locked(service, user);
            }
            pair.access(pending, op)
        })
    }

    pub(crate) fn delete(service: &str, user: &str) -> Result<(), VaultError> {
        with_pair(service, user, |pair, pending| pair.delete(pending))
    }

    pub(crate) fn pending(service: &str, user: &str) -> Result<bool, VaultError> {
        with_pair(service, user, |_, pending| Ok(pending))
    }

    pub(crate) fn transfer(service: &str, user: &str, prefix: &str) -> Result<(), VaultError> {
        with_pair(service, user, |pair, pending| {
            if !pending {
                return Err(failed("the login item is no longer available"));
            }
            pair.transfer(prefix)?;
            if mac::legacy_exists(service, user).map_err(|e| map_error("inspect", e))? {
                return Err(failed("the login item still exists. Retry the move"));
            }
            Ok(())
        })
    }
}

#[cfg(not(test))]
pub(super) use native::{access, delete, pending, transfer};
