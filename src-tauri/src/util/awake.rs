//! Keeping macOS from throttling maiTerm while someone is using it from elsewhere.
//!
//! App Nap moves an app whose windows nobody can see to background priority: every thread at
//! priority 4, on the slow cores, with its timers held back. That is maiTerm's state exactly when
//! its human is away from the Mac and on their phone. Measured 2026-12-24: the transcript parse
//! behind opening a chat takes 54 ms at normal priority and 500 ms at background.

/// maiTerm runs at normal priority while one of these is held. Holders add up; the last one
/// dropped lets the Mac throttle it again. Does not keep the Mac itself from sleeping.
#[must_use]
pub struct Awake {
    #[cfg(target_os = "macos")]
    activity: objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2::runtime::NSObjectProtocol>>,
}

// SAFETY: the token is opaque and only ever handed back to `endActivity:`; NSProcessInfo is
// thread-safe, and an activity may end on another thread than it began on.
#[cfg(target_os = "macos")]
unsafe impl Send for Awake {}

impl Awake {
    /// `reason` is for whoever debugs this; `pmset -g assertions` does not list it. To see whether
    /// it holds, `ps -o pri= -p <pid>`: 4 is throttled, 20 and up is not.
    #[cfg(target_os = "macos")]
    pub fn hold(reason: &str) -> Self {
        use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
        let activity = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
            NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
            &NSString::from_str(reason),
        );
        Self { activity }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn hold(_reason: &str) -> Self {
        Self {}
    }
}

#[cfg(target_os = "macos")]
impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: `activity` is what `beginActivityWithOptions:reason:` returned, ended once.
        unsafe { objc2_foundation::NSProcessInfo::processInfo().endActivity(&self.activity) };
    }
}

#[cfg(test)]
mod tests {
    /// The token crosses threads, as a socket's does between the runtime's workers.
    #[test]
    fn held_twice_and_dropped_on_another_thread() {
        let first = super::Awake::hold("test");
        let second = super::Awake::hold("test");
        std::thread::spawn(move || drop(first)).join().unwrap();
        drop(second);
    }
}
