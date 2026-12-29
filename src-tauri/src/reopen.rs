//! Restarting maiTerm (an installed update, an approved `restartMaiterm`).
//!
//! On macOS an app is restarted by having macOS OPEN it once the old process is gone, never by
//! spawning the new binary from the old process, which is what tauri's `process::restart` does. A
//! spawned copy stays charged to the process that spawned it: macOS keeps asking the OLD build
//! for permissions such as Local Network, and after an update that build no longer exists, so
//! every tab got "No route to host" for devices on the LAN until maiTerm was quit and reopened
//! (2026-12-21). An app started through LaunchServices answers for itself.
//!
//! The waiting is done by a small shell in a session of its own, because `open` on an app that is
//! still running only brings it forward.

use std::sync::Arc;

use tauri::State;

use crate::state::AppState;

/// `$1` the pid to wait for, `$2` the bundle. LaunchServices can lag the process table, and an
/// `open` in that gap fails with -600, hence the retries (scripts/deploy-local-build.sh meets the
/// same). A process that never exits is given up on after two minutes: opening it would do nothing,
/// and reopening maiTerm long after a human force-quit it would be a surprise.
#[cfg(target_os = "macos")]
const WAIT_THEN_OPEN: &str = r#"
n=0
while /bin/kill -0 "$1" 2>/dev/null; do
  n=$((n+1))
  if [ "$n" -ge 1200 ]; then echo "pid $1 is still running, not reopening"; exit 1; fi
  /bin/sleep 0.1
done
echo "pid $1 exited, opening $2"
reg=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
[ -x "$reg" ] && "$reg" -f "$2"
for try in 1 2 3 4 5 6 7 8 9 10; do
  if /usr/bin/open "$2"; then echo "opened on try $try"; exit 0; fi
  /bin/sleep 1
done
echo "open kept failing, asking for a new instance"
exec /usr/bin/open -n "$2"
"#;

/// The `.app` a binary sits in (`X.app/Contents/MacOS/bin`), or None for a bare one (tauri:dev).
#[cfg(any(target_os = "macos", test))]
fn bundle_of(binary: &std::path::Path) -> Option<&std::path::Path> {
    let macos = binary.parent().filter(|d| d.ends_with("Contents/MacOS"))?;
    macos.parent()?.parent().filter(|b| b.extension().is_some_and(|e| e == "app"))
}

/// Start the shell that opens `bundle` when `pid` is gone. Its output goes to `log`.
#[cfg(target_os = "macos")]
fn open_after_exit(pid: u32, bundle: &std::path::Path, log: Option<std::fs::File>) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    let mut cmd = crate::util::proc::command("/bin/sh");
    cmd.args(["-c", WAIT_THEN_OPEN, "maiterm-reopen"]).arg(pid.to_string()).arg(bundle).current_dir("/");
    let (out, err) = match log.and_then(|f| Some((f.try_clone().ok()?, f))) {
        Some((a, b)) => (Stdio::from(a), Stdio::from(b)),
        None => (Stdio::null(), Stdio::null()),
    };
    cmd.stdout(out).stderr(err);
    // SAFETY: setsid is async-signal-safe. Out of maiTerm's session, nothing that ends maiTerm or
    // its process group ends this too.
    unsafe {
        cmd.pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
    }
    cmd.spawn().map(|_| ())
}

/// End this process and start maiTerm again. The caller has flushed its state.
#[tauri::command]
pub fn restart_app(app: tauri::AppHandle, state: State<'_, Arc<AppState>>) {
    #[cfg(target_os = "macos")]
    {
        use tauri::Manager;
        let binary = tauri::process::current_binary(&app.env());
        if let Some(bundle) = binary.as_deref().ok().and_then(bundle_of) {
            let log = app.path().app_log_dir().ok().and_then(|d| std::fs::File::create(d.join("reopen.log")).ok());
            match open_after_exit(std::process::id(), bundle, log) {
                Ok(()) => {
                    log::info!("restart: macOS opens {} once this process has exited", bundle.display());
                    return crate::commands::workspace::exit_app(app, state);
                }
                // A restart that may lose Local Network beats a maiTerm that never comes back.
                Err(e) => log::error!("restart: couldn't start the reopen helper ({e}), restarting directly"),
            }
        }
    }
    let _ = state;
    app.request_restart();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn only_a_binary_inside_an_app_bundle_has_one() {
        let of = |p: &'static str| bundle_of(Path::new(p));
        assert_eq!(of("/Applications/maiTerm.app/Contents/MacOS/aiterm"), Some(Path::new("/Applications/maiTerm.app")));
        assert_eq!(of("/repo/target/debug/aiterm"), None);
        assert_eq!(of("/x/Contents/MacOS/aiterm"), None);
        assert_eq!(of("aiterm"), None);
    }
}
