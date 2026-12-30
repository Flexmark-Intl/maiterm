//! Never a second agent for a tab on its ssh host.
//!
//! When the network path between the two machines dies, the ssh here ends but the remote sshd may
//! hear nothing for minutes, and the tab's agent runs on behind it. Resuming the conversation then
//! starts a second one beside it. On 2026-12-30 that left all 61 agents of one account running two
//! or three times over: each copy wrote the same transcript and held its own connections through
//! the one tunnel. So before maiTerm types a resume into an ssh tab, it ends what is left there.
//!
//! "Left there" is an agent process whose environment carries THIS tab's id, on a terminal of its
//! own. One in tmux, screen or zellij is meant to outlive its connection and is never touched. One
//! without a terminal is a job some agent started, not the tab's agent.
//!
//! And never the one in the tab's CURRENT login, which the human may have started themselves while
//! the host was being asked: every ssh maiTerm types exports a `MAITERM_LOGIN` of its own, and an
//! agent carrying the current one is left alone.
//!
//! Only a host with `/proc` can be asked (Linux). A tab reloaded after the drop has a new id, so
//! its old agent isn't recognised: it goes when the host notices the dead connection.

use std::sync::Arc;

use super::ssh_tunnel::{host_permit, mux_client_args, ssh_script};
use crate::state::AppState;
use crate::util::ssh_words::bridge_key;

/// The script's own waits (10 s) and a slow login.
const BUDGET_SECS: u64 = 25;

/// Ends them politely (Claude saves its session on TERM), then not, and says only what it has seen
/// to be true: `none`, `ended`, `kept` (one in tmux is running), `stuck` or `unsupported`; `late`
/// is a host so slow that what it found may no longer be what is there. The answer is marked, as a
/// login may print a greeting. Sent to `sh -s`, so a csh or fish login shell never reads it.
const SCRIPT: &str = r#"say() { echo "maiterm-leftover:$1"; }
[ -r "$P/self/environ" ] || { say unsupported; exit 0; }
scan() {
  old=; kept=
  for d in "$P"/[0-9]*; do
    [ -O "$d" ] || continue
    read -r c 2>/dev/null < "$d/comm" || continue
    case "$c" in claude|codex|agy|gemini) ;; *) continue ;; esac
    e=$(tr "\000" "\n" 2>/dev/null < "$d/environ")
    printf "%s\n" "$e" | grep -qxF "MAITERM_TAB_ID=$T" || continue
    case "$(readlink "$d/fd/0")" in /dev/pts/*) ;; *) continue ;; esac
    if [ -n "$L" ] && printf "%s\n" "$e" | grep -qxF "MAITERM_LOGIN=$L"; then continue; fi
    if printf "%s\n" "$e" | grep -qE "^(TMUX|STY|ZELLIJ)="; then kept=1; else old="$old ${d##*/}"; fi
  done
}
t0=$(date +%s)
scan
found=$old
if [ -n "$old" ]; then
  [ $(($(date +%s) - t0)) -lt 30 ] || { say late; exit 0; }
  kill -TERM $old 2>/dev/null
fi
n=0
while [ -n "$old" ] && [ $n -lt 10 ]; do
  sleep 1
  n=$((n+1))
  scan
  [ $n -eq 7 ] && [ -n "$old" ] && kill -KILL $old 2>/dev/null
done
if [ -n "$old" ]; then say stuck; elif [ -n "$kept" ]; then say kept; elif [ -n "$found" ]; then say ended; else say none; fi
"#;

fn script(tab_id: &str, login: &str, proc_dir: &str) -> String {
    format!("P={proc_dir}\nT={tab_id}\nL={login}\n{SCRIPT}")
}

/// What a tab's resume is to do.
#[derive(Debug, PartialEq, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Leftover {
    /// None is left: resume.
    Clear,
    /// One runs in tmux, screen or zellij, where the human put it to stay.
    Kept,
    /// The host didn't answer, or one wouldn't end. Not a yes: ask again.
    Unsure,
    /// maiTerm has no connection of its own to this host (a password login), so it can't ask.
    Unreachable,
}

fn said(output: &str) -> Option<&str> {
    output.lines().rev().find_map(|l| l.trim().strip_prefix("maiterm-leftover:"))
}

fn verdict(answer: Option<&str>, bridged_before: bool) -> Leftover {
    match answer {
        Some("none" | "ended" | "unsupported") => Leftover::Clear,
        Some("kept") => Leftover::Kept,
        // Silence from a host that has answered before is trouble, not a host without a login.
        _ if bridged_before => Leftover::Unsure,
        Some("stuck" | "late") => Leftover::Unsure,
        _ => Leftover::Unreachable,
    }
}

/// End what is left of this tab's agent on the host `ssh_args` reaches. `login`: the tab's current
/// `MAITERM_LOGIN` there, whose agent stays; None when the tab isn't on the host.
#[tauri::command]
pub async fn end_leftover_agent(
    state: tauri::State<'_, Arc<AppState>>,
    ssh_args: String,
    tab_id: String,
    login: Option<String>,
) -> Result<Leftover, String> {
    let login = login.unwrap_or_default();
    let plain = |s: &str| s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if tab_id.is_empty() || !plain(&tab_id) || !plain(&login) {
        return Err("not a tab id".into());
    }
    let key = bridge_key(&ssh_args);
    let bridged_before = state.ssh_bridged_hosts.read().contains(&key);
    let _permit = host_permit(&ssh_args).await;
    let answer = ssh_script(mux_client_args(&key), &ssh_args, script(&tab_id, &login, "/proc"), BUDGET_SECS).await;
    let answer = answer.as_deref().and_then(said);
    let found = verdict(answer, bridged_before);
    log::info!("SSH resume: tab {tab_id} on {}: earlier agent {} → {found:?}", crate::watch::host_label(&key), answer.unwrap_or("no answer"));
    Ok(found)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};

    /// A process as `/proc` shows it, really running so the script's kill has something to end.
    /// Its folder goes when it does.
    fn fake(proc_dir: &Path, comm: &str, env: &[&str], stdin: &str, ignore_term: bool) -> u32 {
        let body = if ignore_term { "trap '' TERM; echo ready; while :; do sleep 0.1; done" } else { "echo ready; exec sleep 60" };
        let mut child: Child = Command::new("/bin/sh").args(["-c", body]).stdout(Stdio::piped()).spawn().unwrap();
        // Until it has set its trap.
        std::io::Read::read_exact(child.stdout.as_mut().unwrap(), &mut [0u8; 6]).unwrap();
        let pid = child.id();
        let dir = proc_dir.join(pid.to_string());
        std::fs::create_dir_all(dir.join("fd")).unwrap();
        std::fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
        std::fs::write(dir.join("environ"), env.iter().map(|e| format!("{e}\0")).collect::<String>()).unwrap();
        symlink(stdin, dir.join("fd/0")).unwrap();
        std::thread::spawn(move || {
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(dir);
        });
        pid
    }

    fn alive(pid: u32) -> bool {
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }

    fn end(pid: u32) {
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    }

    struct ProcDir(std::path::PathBuf);

    impl ProcDir {
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for ProcDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn proc_dir() -> ProcDir {
        let dir = std::env::temp_dir().join(format!("maiterm-proc-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("self")).unwrap();
        std::fs::write(dir.join("self/environ"), "").unwrap();
        ProcDir(dir)
    }

    fn run(dir: &Path) -> String {
        run_from(dir, "")
    }

    fn run_from(dir: &Path, login: &str) -> String {
        use std::io::Write;
        let mut sh = Command::new("/bin/sh").arg("-s").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        sh.stdin.take().unwrap().write_all(script("tab-1", login, dir.to_str().unwrap()).as_bytes()).unwrap();
        let out = sh.wait_with_output().unwrap();
        assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
        said(&String::from_utf8(out.stdout).unwrap()).unwrap().to_string()
    }

    const MINE: &str = "MAITERM_TAB_ID=tab-1";
    const TTY: &str = "/dev/pts/7 (deleted)";

    #[test]
    fn ends_this_tabs_agent_and_nothing_else() {
        let dir = proc_dir();
        let p = dir.path();
        let old = fake(p, "claude", &["A=1", MINE, "B=2"], TTY, false);
        let others = [
            fake(p, "claude", &["MAITERM_TAB_ID=tab-10"], TTY, false),
            fake(p, "claude", &["X=MAITERM_TAB_ID=tab-1"], TTY, false),
            fake(p, "claude", &[MINE, "TMUX=/tmp/x,1,0"], TTY, false),
            fake(p, "claude", &[MINE], "/dev/null", false),
            fake(p, "bash", &[MINE], TTY, false),
        ];
        // The one in tmux decides what a plain resume may do.
        assert_eq!(run(p), "kept");
        assert!(!alive(old));
        for pid in others {
            assert!(alive(pid));
            end(pid);
        }
    }

    #[test]
    fn says_what_it_found() {
        let dir = proc_dir();
        assert_eq!(run(dir.path()), "none");
        fake(dir.path(), "codex", &[MINE], TTY, false);
        fake(dir.path(), "claude", &[MINE], TTY, false);
        assert_eq!(run(dir.path()), "ended");
        assert_eq!(run(&dir.path().join("nowhere")), "unsupported");
    }

    #[test]
    fn one_that_ignores_term_is_killed() {
        let dir = proc_dir();
        let pid = fake(dir.path(), "claude", &[MINE], TTY, true);
        assert_eq!(run(dir.path()), "ended");
        assert!(!alive(pid));
    }

    #[test]
    fn only_a_plain_answer_clears_a_resume() {
        assert_eq!(said("Welcome!\n\nmaiterm-leftover:none\r\nbye\n"), Some("none"));
        assert_eq!(said("Welcome! none\n"), None);
        for clear in ["none", "ended", "unsupported"] {
            assert_eq!(verdict(Some(clear), true), Leftover::Clear);
        }
        assert_eq!(verdict(Some("kept"), true), Leftover::Kept);
        for unsure in [None, Some("stuck"), Some("?")] {
            assert_eq!(verdict(unsure, true), Leftover::Unsure);
        }
        assert_eq!(verdict(Some("stuck"), false), Leftover::Unsure);
        assert_eq!(verdict(None, false), Leftover::Unreachable);
    }

    #[test]
    fn the_current_logins_agent_stays() {
        let dir = proc_dir();
        let mine = fake(dir.path(), "claude", &[MINE, "MAITERM_LOGIN=new"], TTY, false);
        let older = fake(dir.path(), "claude", &[MINE, "MAITERM_LOGIN=old"], TTY, false);
        let unmarked = fake(dir.path(), "claude", &[MINE], TTY, false);
        assert_eq!(run_from(dir.path(), "new"), "ended");
        assert!(alive(mine) && !alive(older) && !alive(unmarked));
        assert_eq!(run_from(dir.path(), "new"), "none");
        end(mine);
    }
}
