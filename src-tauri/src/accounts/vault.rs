//! The credential vault — `docs/login.md` §9.1.
//!
//! The account module holds one kind of secret: the `sk-ant-oat01-…` setup-token minted per managed
//! account for §6's remote propagation. It is the highest-value secret in the whole design — one
//! year, **non-rotating**, unlocks the subscription — and unlike every other credential this
//! feature touches, this one is ours to keep rather than the runtime's.
//!
//! So it goes in the OS keychain, under **maiTerm's own service name**, never Claude Code's item
//! (§5 is emphatic about not touching theirs). `aiterm-state.json` keeps only metadata — which
//! hosts are enabled, `token_minted_at` — because that file is plaintext and is the one we tell
//! people to open when something is wrong.
//!
//! **Three rules this module exists to enforce, none of which the type system can:**
//!
//! 1. **A token never appears in an error, a log line, or a `Debug` print.** Every error here
//!    uses the operation and a fixed description, never the provider's raw error. `Secret` has a
//!    hand-written `Debug` for the same reason — a `#[derive(Debug)]` on a struct holding one is
//!    the easy way to leak it into a panic message.
//! 2. **No plaintext fallback, ever.** If the keychain is unavailable the feature degrades to
//!    local-only (§5) and says so. Writing the token beside `aiterm-state.json` "just to keep
//!    working" would downgrade precisely the secret that least deserves it.
//! 3. **Dev and prod do not share entries.** The service name carries `app_data_slug()`, the same
//!    split the data directory uses. Without it a `tauri:dev` run and the installed app fight
//!    over one keychain item, and clearing setup in one silently revokes the other.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

pub use crate::credentials::{available, Secret, VaultError};
use crate::credentials::Record;

/// How long `read_cached` coalesces a missing-entry or keychain error during a startup tab-spawn
/// burst, so restoring 20 tabs when a keychain item is absent or the user clicks Deny on a macOS
/// ACL prompt hits the keychain once instead of 20 times in a row.
const NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(5);

enum CachedToken {
    Present(Secret),
    MoveRequired(Instant),
    Absent(Instant),
    Failed { at: Instant, detail: String },
}

/// Process-local cache + serializer for OS keychain token operations, keyed by `account_id`.
///
/// **Every keychain operation (`store`, `read`, `read_cached`, `delete`) holds this lock across
/// the syscall and the map update.** Because `CACHE` is a leaf lock (never acquires any other
/// lock) and every caller runs off the UI/async executor (`spawn_blocking`), serializing here
/// prevents an in-flight `read` of an old token from overwriting a concurrent `delete` or `store`
/// of a replacement token, AND collapses concurrent startup `read_cached` misses into one lookup.
static CACHE: LazyLock<Mutex<HashMap<String, CachedToken>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(any(target_os = "macos", test))]
pub(crate) fn after_keychain_move(account_id: &str) {
    // The migration lock is released before acquiring CACHE. Cold readers
    // take these locks in the opposite order.
    CACHE.lock().remove(account_id);
}

impl Secret {
    /// Cheap sanity check on a freshly minted token, so a mint that actually captured an error
    /// message or a truncated line fails at the vault rather than six weeks later on a remote
    /// host, as a fall-through to the wrong identity (§6.1).
    pub fn looks_like_setup_token(&self) -> bool {
        // Already trimmed by `new`, so any whitespace left is INTERIOR — a wrapped line, or
        // stdout that caught a second line of output after the token.
        self.expose().starts_with("sk-ant-oat01-")
            && self.expose().len() > 30
            && !self.expose().contains(char::is_whitespace)
    }
}

/// Store (or replace) the token for an account.
///
/// Rejects anything that does not look like a setup-token. A mint that captured a prompt, an
/// error line or half a token would otherwise be stored happily and then fail on a remote host
/// as a silent fall-through to whatever login that host already had (§6.1) — the single worst
/// failure mode in this design, and the one that is invisible.
pub fn store(account_id: &str, token: &Secret) -> Result<(), VaultError> {
    if !token.looks_like_setup_token() {
        return Err(VaultError::Failed {
            op: "store",
            detail: "that does not look like a setup-token — refusing to store it".into(),
        });
    }
    let mut cache = CACHE.lock();
    Record::ManagedSetup(account_id).store(token)?;
    cache.insert(account_id.to_string(), CachedToken::Present(token.clone()));
    Ok(())
}

/// Read an account's token back directly from the OS keychain. `Ok(None)` means "none stored",
/// which is ordinary. Serialized under `CACHE` so an older read cannot overwrite a newer `store`
/// or resurrect a token after `delete`, while reflecting external Keychain Access edits at once.
pub fn read(account_id: &str) -> Result<Option<Secret>, VaultError> {
    read_fresh(account_id, false)
}

/// Coalesce only the pending marker during bulk SSH restore. Never forward a
/// cached secret or let a cached failure mask a newly accessible Keychain.
pub fn read_for_remote(account_id: &str) -> Result<Option<Secret>, VaultError> {
    read_fresh(account_id, true)
}

fn read_fresh(account_id: &str, reuse_pending: bool) -> Result<Option<Secret>, VaultError> {
    let mut cache = CACHE.lock();
    if reuse_pending && matches!(cache.get(account_id),
        Some(CachedToken::MoveRequired(at)) if at.elapsed() < NEGATIVE_CACHE_TTL)
    {
        return Err(VaultError::MoveRequired);
    }
    match Record::ManagedSetup(account_id).read() {
        Ok(Some(secret)) => {
            cache.insert(account_id.to_string(), CachedToken::Present(secret.clone()));
            Ok(Some(secret))
        }
        Ok(None) => {
            cache.remove(account_id);
            Ok(None)
        }
        Err(VaultError::MoveRequired) => {
            cache.insert(account_id.to_string(), CachedToken::MoveRequired(Instant::now()));
            Err(VaultError::MoveRequired)
        }
        Err(e) => Err(e),
    }
}

/// Read an account's token using the process-local cache first, serializing cold misses so bulk
/// tab spawns (app restart / workspace reload) hit the OS keychain once per account instead of
/// launching N concurrent keychain lookups or N back-to-back macOS ACL prompts on Deny.
pub fn read_cached(account_id: &str) -> Result<Option<Secret>, VaultError> {
    let mut cache = CACHE.lock();
    match cache.get(account_id) {
        Some(CachedToken::Present(secret)) => return Ok(Some(secret.clone())),
        Some(CachedToken::MoveRequired(at)) if at.elapsed() < NEGATIVE_CACHE_TTL => {
            return Err(VaultError::MoveRequired);
        }
        Some(CachedToken::Absent(at)) if at.elapsed() < NEGATIVE_CACHE_TTL => return Ok(None),
        Some(CachedToken::Failed { at, detail }) if at.elapsed() < NEGATIVE_CACHE_TTL => {
            return Err(VaultError::Failed {
                op: "read",
                detail: detail.clone(),
            });
        }
        _ => {}
    }
    match Record::ManagedSetup(account_id).read() {
        Ok(Some(secret)) => {
            cache.insert(account_id.to_string(), CachedToken::Present(secret.clone()));
            Ok(Some(secret))
        }
        Ok(None) => {
            cache.insert(account_id.to_string(), CachedToken::Absent(Instant::now()));
            Ok(None)
        }
        Err(err) => {
            if matches!(err, VaultError::MoveRequired) {
                cache.insert(account_id.to_string(), CachedToken::MoveRequired(Instant::now()));
            } else if let VaultError::Failed { op: "read", ref detail } = err {
                cache.insert(
                    account_id.to_string(),
                    CachedToken::Failed {
                        at: Instant::now(),
                        detail: detail.clone(),
                    },
                );
            }
            Err(err)
        }
    }
}

/// Forget an account's token.
///
/// **This does not revoke anything.** It stops maiTerm handing the token out; a host that
/// already has it keeps working until the token expires or the user revokes it out of band.
/// §9.4 is the reasoning, and callers on the removal path must say so rather than implying the
/// credential is dead.
///
/// Idempotent: removing a token that is not there succeeds, so a half-finished
/// removal can be retried without a spurious error.
pub fn delete(account_id: &str) -> Result<(), VaultError> {
    let mut cache = CACHE.lock();
    Record::ManagedSetup(account_id).delete()?;
    cache.remove(account_id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_reuses_only_pending_markers_and_a_move_immediately_invalidates_them() {
        let id = uuid::Uuid::new_v4().to_string();
        let record = Record::ManagedSetup(&id);
        let token = Secret::new("sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789");
        record.store(&token).unwrap();
        CACHE.lock().insert(id.clone(), CachedToken::MoveRequired(Instant::now()));
        for _ in 0..116 {
            assert!(matches!(read_for_remote(&id), Err(VaultError::MoveRequired)));
        }
        after_keychain_move(&id);
        assert_eq!(read_for_remote(&id).unwrap().unwrap().expose(), token.expose());
        record.fail_next(keyring::Error::NoStorageAccess("locked".into()));
        assert!(matches!(read_for_remote(&id), Err(VaultError::Unavailable(_))));
        record.delete().unwrap();
        assert!(read_for_remote(&id).unwrap().is_none());
    }

    #[test]
    fn a_secret_never_prints_itself() {
        let s = Secret::new("sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789");
        // Covers the panic path too: `assert_eq!` on a struct holding one of these is how a
        // token would otherwise reach a CI log.
        let shown = format!("{s:?}");
        assert_eq!(shown, "Secret(<redacted>)");
        assert!(!shown.contains("abcdef"), "the value leaked into Debug");
        // Not even the length, which is a fingerprint.
        assert!(!shown.contains(&s.expose().len().to_string()));
    }

    #[test]
    fn only_something_shaped_like_a_setup_token_is_accepted() {
        assert!(Secret::new("sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789")
            .looks_like_setup_token());

        // Each of these is a real way a mint goes wrong, and every one of them would otherwise
        // be stored and then fall through to the wrong identity on a remote host (§6.1).
        for bad in [
            "",
            "sk-ant-oat01-",                       // truncated at the prefix
            "sk-ant-api03-abcdefghijklmnopqrstuv", // an API key, not an oat token
            "Error: you must be logged in",        // stdout captured a message
            "sk-ant-oat01-abc def0123456789012345678901234", // a wrapped line
            "sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789\n extra", // trailing output
        ] {
            assert!(
                !Secret::new(bad).looks_like_setup_token(),
                "should have been rejected: {bad:?}"
            );
        }

        // Surrounding whitespace is normal — the token is captured off stdout, which has a
        // trailing newline — and must NOT be a reason to reject.
        assert!(
            Secret::new("  sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789\n")
                .looks_like_setup_token()
        );
    }

    #[test]
    fn what_is_validated_is_what_gets_stored() {
        // The original defect: `looks_like_setup_token` trimmed, `store` wrote `self.expose()` raw,
        // and the Keychain preserves whitespace byte-for-byte — so a token captured off stdout
        // went to the remote host with a newline on it. Per §6.1 that does not error; it falls
        // through to the host's own login and bills the work to the wrong account.
        //
        // Asserting on `expose()` is the point: it is the exact value `store` persists and the
        // exact value that becomes CLAUDE_CODE_OAUTH_TOKEN.
        let raw = "  sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789\n";
        let s = Secret::new(raw);
        assert_eq!(s.expose(), "sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789");
        assert!(!s.expose().contains(char::is_whitespace), "would be injected verbatim");
        assert!(s.looks_like_setup_token());
    }

    #[test]
    fn store_refuses_a_value_that_is_not_a_token() {
        // The guard has to live in `store`, not only in the mint path: a future caller that
        // forgets to check must not be able to poison the vault.
        let err = store("never-written", &Secret::new("not a token")).unwrap_err();
        assert!(matches!(err, VaultError::Failed { op: "store", .. }));
        // And the rejection must not quote what it was given.
        assert!(!format!("{err}").contains("not a token"));
    }

    #[test]
    fn an_empty_account_id_is_refused_before_it_reaches_the_keychain() {
        for result in [read(""), read_cached(""), read_cached("")] {
            assert!(matches!(result, Err(VaultError::Failed { op: "address", .. })));
        }
    }

    #[test]
    fn cache_coalesces_denials_without_hiding_store_or_delete_failures() {
        let id = uuid::Uuid::new_v4().to_string();
        let item = Record::ManagedSetup(&id);
        let token = Secret::new("sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789");
        item.fail_next(keyring::Error::PlatformFailure("denied".into()));
        for _ in 0..2 {
            assert!(matches!(read_cached(&id), Err(VaultError::Failed { op: "read", .. })));
        }
        store(&id, &token).unwrap();
        item.fail_next(keyring::Error::NoDefaultStore);
        assert!(matches!(delete(&id), Err(VaultError::Unavailable(_))));
        assert!(read_cached(&id).unwrap().is_some());
        delete(&id).unwrap();
        assert!(read_cached(&id).unwrap().is_none());
        item.fail_next(keyring::Error::NoStorageAccess("locked".into()));
        assert!(matches!(store(&id, &token), Err(VaultError::Unavailable(_))));
        assert!(read(&id).unwrap().is_none());
        item.fail_next(keyring::Error::NoDefaultStore);
        assert!(matches!(read_cached(&id), Err(VaultError::Unavailable(_))));
        assert!(read_cached(&id).unwrap().is_none());
    }

    #[test]
    fn round_trips_through_the_shared_store() {
        let id = format!("test-{}", uuid::Uuid::new_v4());
        let token = Secret::new("sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789");

        assert!(read(&id).unwrap().is_none(), "a fresh id must hold nothing");
        store(&id, &token).unwrap();
        assert_eq!(read(&id).unwrap().unwrap().expose(), token.expose());
        delete(&id).unwrap();
        assert!(read(&id).unwrap().is_none());
        // Idempotent, so a retried removal is not an error.
        delete(&id).unwrap();
    }
}
