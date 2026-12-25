use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use std::io::{Read, Write};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

use crate::state::{AppState, PtyCommand, PtyHandle, PtyStats};
use crate::state::persistence::app_data_dir;
use crate::terminal::event_proxy::AitermEventProxy;
use crate::terminal::handle::{create_terminal, TerminalHandle};
use crate::terminal::osc::OscEvent;
use crate::terminal::program_status::{ProgramStatusSnapshot, TabProgramStatus, OSC_7501_PROBE_REPLY};

/// Frame interval for coalesced emission (~60fps). During a burst of PTY output
/// the emitter thread renders at most one frame per interval; a trailing frame is
/// always emitted within one interval of the last read once output settles.
const FRAME_INTERVAL: Duration = Duration::from_millis(16);

/// Byte budget for the resume-menu scan. Claude Code's blocking "Resume from summary?" startup
/// selector renders in the first few KB of a resumed session (it's asked BEFORE the transcript is
/// drawn), so we only scan the start of a PTY's life — bounding the per-read cost for every terminal
/// and never touching steady-state streaming.
const RESUME_SCAN_MAX_BYTES: u64 = 256 * 1024;
/// Trailing output retained between reads so the multi-line menu signature is still matched when it
/// straddles two PTY reads.
const RESUME_SCAN_TAIL_KEEP: usize = 1024;

/// Detect Claude Code's blocking "Resume from summary?" startup menu and, on the first sighting,
/// tell the caller to auto-select "Resume full session as-is" (option 2) — the operator's choice is
/// a FULL resume (no summary/compaction). This unblocks an auto-resumed agent with no human in the
/// loop: it then runs its own `/aiterm init` and re-registers. Without it, the menu deadlocks the
/// agent AND is invisible to maiLink (it appears before the session/hooks exist).
///
/// Returns true exactly once per PTY. Scanning is latched off after the first hit and bounded to
/// RESUME_SCAN_MAX_BYTES, so it's ~free for the overwhelming majority of terminals that never show
/// the menu. Requiring BOTH option labels (summary AND full) makes an agent merely printing the word
/// "Resume" unable to trigger a spurious keystroke.
fn detect_resume_menu(handle: &mut TerminalHandle, data: &[u8], total_read: u64) -> bool {
    resume_menu_scan(
        &mut handle.resume_menu_handled,
        &mut handle.resume_scan_tail,
        data,
        total_read,
    )
}

/// Pure core of `detect_resume_menu` (unit-tested). `handled` latches after the first hit; `tail`
/// carries a small window across reads to catch a menu split between chunks.
fn resume_menu_scan(handled: &mut bool, tail: &mut Vec<u8>, data: &[u8], total_read: u64) -> bool {
    if *handled || total_read > RESUME_SCAN_MAX_BYTES {
        if !tail.is_empty() {
            *tail = Vec::new(); // past budget / handled — release the tail
        }
        return false;
    }
    let mut hay = std::mem::take(tail);
    hay.extend_from_slice(data);
    let text = String::from_utf8_lossy(&hay);
    if text.contains("Resume from summary") && text.contains("Resume full session") {
        *handled = true;
        return true;
    }
    let start = hay.len().saturating_sub(RESUME_SCAN_TAIL_KEEP);
    *tail = hay[start..].to_vec();
    false
}

#[cfg(test)]
mod resume_menu_tests {
    use super::*;

    const MENU: &[u8] = b"\x1b[1mThis session is 4h 39m old and 200.5k tokens.\x1b[0m\r\n\r\n\
Resuming the full session will consume a substantial portion of your usage limits.\r\n\
\x1b[36m\xe2\x9d\xaf 1. Resume from summary (recommended)\x1b[0m\r\n  2. Resume full session as-is\r\n  3. Don't ask me again\r\n";

    #[test]
    fn fires_once_on_the_menu() {
        let (mut handled, mut tail) = (false, Vec::new());
        assert!(resume_menu_scan(&mut handled, &mut tail, MENU, MENU.len() as u64));
        assert!(handled);
        // Latched: a redraw (cursor blink, selection move) must not re-inject.
        assert!(!resume_menu_scan(&mut handled, &mut tail, MENU, MENU.len() as u64 * 2));
    }

    #[test]
    fn catches_a_menu_split_across_two_reads() {
        let mid = MENU.len() / 2;
        let (mut handled, mut tail) = (false, Vec::new());
        assert!(!resume_menu_scan(&mut handled, &mut tail, &MENU[..mid], mid as u64));
        assert!(resume_menu_scan(&mut handled, &mut tail, &MENU[mid..], MENU.len() as u64));
    }

    #[test]
    fn ignores_ordinary_output_mentioning_resume() {
        let (mut handled, mut tail) = (false, Vec::new());
        let chatter = b"Let me resume the deploy. I'll resume from where we left off.\r\n";
        assert!(!resume_menu_scan(&mut handled, &mut tail, chatter, chatter.len() as u64));
        assert!(!handled);
    }

    #[test]
    fn stops_scanning_past_the_byte_budget() {
        let (mut handled, mut tail) = (false, Vec::new());
        // Menu shows only after a lot of unrelated output — past the budget, don't act.
        assert!(!resume_menu_scan(&mut handled, &mut tail, MENU, RESUME_SCAN_MAX_BYTES + 1));
        assert!(!handled);
        assert!(tail.is_empty());
    }
}

/// Shared signal between a PTY's reader thread and its frame-emitter thread.
/// The reader sets `dirty` after advancing the VTE parser; the emitter coalesces
/// dirty notifications to one render per `FRAME_INTERVAL`. `closed` tells the
/// emitter to exit once the reader has emitted the final settled frame.
struct FrameSignal {
    dirty: bool,
    closed: bool,
}

/// Per-tab serialization locks for `spawn_pty`.
///
/// `spawn_terminal` runs off the main thread in `spawn_blocking` so PTY creation and OS keychain
/// reads never block the UI event loop. Two DIFFERENT tabs spawn in parallel; two overlapping
/// spawns for the SAME `tab_id` (e.g. HMR remount or rapid respawn while the first is reading the
/// keychain) serialize here so the second sees the first's `pty_registry` entry and cleanly kills
/// it instead of leaking an orphaned shell or letting an older spawn overwrite `tab_accounts`.
static TAB_SPAWN_LOCKS: std::sync::LazyLock<
    parking_lot::Mutex<std::collections::HashMap<String, Arc<parking_lot::Mutex<()>>>>,
> = std::sync::LazyLock::new(|| parking_lot::Mutex::new(std::collections::HashMap::new()));

struct TabSpawnCleanup {
    tab_id: String,
    lock: Arc<parking_lot::Mutex<()>>,
}

impl Drop for TabSpawnCleanup {
    fn drop(&mut self) {
        let mut map = TAB_SPAWN_LOCKS.lock();
        if let Some(entry) = map.get(&self.tab_id) {
            if Arc::ptr_eq(entry, &self.lock) && Arc::strong_count(entry) == 2 {
                map.remove(&self.tab_id);
            }
        }
    }
}

fn tab_spawn_lock(tab_id: &str) -> TabSpawnCleanup {
    let lock = {
        let mut map = TAB_SPAWN_LOCKS.lock();
        map.entry(tab_id.to_string())
            .or_insert_with(|| Arc::new(parking_lot::Mutex::new(())))
            .clone()
    };
    TabSpawnCleanup { tab_id: tab_id.to_string(), lock }
}

pub fn spawn_pty(
    app_handle: &AppHandle,
    state: &Arc<AppState>,
    pty_id: &str,
    tab_id: &str,
    cols: u16,
    rows: u16,
    cwd: Option<String>,
) -> Result<(), String> {
    // Declared before `_tab_spawn_guard` so Rust drops the mutex guard first (LIFO), then
    // `TabSpawnCleanup::drop` prunes the map entry once no other caller holds a clone.
    let tab_spawn = tab_spawn_lock(tab_id);
    let _tab_spawn_guard = tab_spawn.lock.lock();
    log::info!("spawn_pty: pty_id={}, tab_id={}, cols={}, rows={}", pty_id, tab_id, cols, rows);

    // Auto-kill any previous PTY for this tab (handles HMR remount, frontend crash, etc.)
    {
        let mut tab_map = state.tab_pty_map.write();
        if let Some(old_pty_id) = tab_map.remove(tab_id) {
            if old_pty_id != pty_id {
                log::info!("spawn_pty: replacing PTY old={}, new={}, tab_id={}", old_pty_id, pty_id, tab_id);
                if let Some(old_handle) = state.pty_registry.write().remove(&old_pty_id) {
                    let _ = old_handle.sender.send(PtyCommand::Kill);
                }
                state.pty_stats.write().remove(&old_pty_id);
                state.fixed_size_ptys.write().remove(&old_pty_id);
            }
        }
        tab_map.insert(tab_id.to_string(), pty_id.to_string());
    }
    let (cols, rows) = spawn_size(state, pty_id, tab_id, cols, rows);

    let pty_system = native_pty_system();

    let pair = pty_system
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| e.to_string())?;

    // --- Platform-specific shell detection and setup ---
    #[cfg(unix)]
    let mut cmd = {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());
        let shell_name = std::path::Path::new(&shell)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("zsh");

        let mut cmd = CommandBuilder::new(&shell);

        // The maiterm-tab mod, for any `claude` started in this shell: it sends the tab's hook
        // events itself (claude_code/claude_mod.rs). Only alongside the settings hooks it
        // replaces — the same preference, and a running server to send to. Set either way, so
        // a copy inherited from another maiTerm is stripped even when this tab gets none.
        // Unix-only for now: `plugin_dirs_env` joins with ':', which splits a `C:\` path, and the
        // mod has never run on Windows — there the settings hooks do the whole job.
        {
            let wanted = state.mcp_port.read().is_some() && state.app_data.read().preferences.claude_hooks;
            let ours = crate::claude_code::claude_mod::installed().filter(|_| wanted);
            let inherited = std::env::var("CLAUDE_CODE_PLUGIN_DIRS").ok();
            match crate::claude_code::claude_mod::plugin_dirs_env(ours, inherited.as_deref()) {
                Some(dirs) => { cmd.env("CLAUDE_CODE_PLUGIN_DIRS", dirs); }
                None => { cmd.env_remove("CLAUDE_CODE_PLUGIN_DIRS"); }
            }
        }

        // Most shells use -l for login, fish uses --login
        match shell_name {
            "fish" => { cmd.arg("--login"); }
            "bash" | "zsh" | "sh" | "ksh" | "tcsh" | "csh" => { cmd.arg("-l"); }
            _ => { cmd.arg("-l"); }
        }

        // macOS-specific: disable bash session save/restore and deprecation warning
        #[cfg(target_os = "macos")]
        if shell_name == "bash" {
            cmd.env("SHELL_SESSION_HISTORY", "0");
            cmd.env("SHELL_SESSION_DID_INIT", "1");
            cmd.env("BASH_SILENCE_DEPRECATION_WARNING", "1");
        }

        // Clear internal zsh shim vars so non-zsh or nested shells never inherit stale values.
        for v in [
            "MAITERM_TAB_HISTFILE",
            "MAITERM_ZSH_HAD_ZDOTDIR",
            "MAITERM_REAL_ZDOTDIR",
            "MAITERM_ZSH_CODEX_ONLY",
            "MAITERM_ZSH_TITLE",
            "MAITERM_ZSH_INTEGRATION",
            "MAITERM_ZSH_L_FN",
        ] {
            cmd.env_remove(v);
        }

        // Set up per-tab history file
        let safe_tab_id = tab_id.replace(['/', '\\', '.'], "");
        if let Some(app_dir) = app_data_dir() {
            let history_dir = app_dir.join("history");
            let _ = std::fs::create_dir_all(&history_dir);
            let history_file = history_dir.join(format!("{}.history", safe_tab_id));
            let history_path = history_file.to_string_lossy().to_string();

            match shell_name {
                "bash" | "sh" | "ksh" => {
                    cmd.env("HISTFILE", &history_path);
                }
                "zsh" => {
                    cmd.env("HISTFILE", &history_path);
                    // macOS /etc/zshrc unconditionally resets HISTFILE to
                    // ${ZDOTDIR:-$HOME}/.zsh_history before our .zshrc shim runs; keep a copy so
                    // .zshrc restores the per-tab path before sourcing the user's .zshrc.
                    cmd.env("MAITERM_TAB_HISTFILE", &history_path);
                }
                "fish" => {
                    cmd.env("fish_history", &safe_tab_id);
                }
                _ => {
                    cmd.env("HISTFILE", &history_path);
                }
            }
        }

        // Shell integration: configure shell hooks for title, command completion, and l() function
        let prefs = state.app_data.read().preferences.clone();
        let shell_title_integration = prefs.shell_title_integration;
        let shell_integration = prefs.shell_integration;

        // Local Codex TUIs must inherit THIS tab's hook and MCP environment.
        // Keep the helper out of PATH and leave the user's login files alone.
        // Write lazily if absent/drifted so tabs spawned during app startup never race
        // CodexRegistrar::install().
        let codex_launcher = if prefs.codex_ide && state.mcp_port.read().is_some() {
            match crate::claude_code::codex::ensure_launch_helper() {
                Ok(path) => Some(path),
                Err(e) => {
                    log::warn!("Codex launch helper: {e}");
                    None
                }
            }
        } else {
            None
        };
        cmd.env_remove("MAITERM_CODEX_LAUNCHER");
        cmd.env_remove("BASH_FUNC_codex%%");
        if let Some(path) = &codex_launcher {
            cmd.env("MAITERM_CODEX_LAUNCHER", path);
        }

        // Guarded one-time source of l() function (ls with OSC 8 file links)
        let l_fn_path = write_ls_function().ok();
        let l_fn_prefix = match &l_fn_path {
            Some(path) => format!(
                r#"[[ -z "$__aiterm_l" ]] && __aiterm_l=1 && source "{}"; "#,
                path.display()
            ),
            None => String::new(),
        };

        match shell_name {
            "bash" => {
                // Import before login initialization so a user's own function can override it.
                if codex_launcher.is_some() {
                    cmd.env(
                        "BASH_FUNC_codex%%",
                        r#"() { if [ -r "${MAITERM_CODEX_LAUNCHER:-}" ]; then /bin/sh "$MAITERM_CODEX_LAUNCHER" "$@"; else command codex "$@"; fi; }"#,
                    );
                }
                if shell_integration {
                    let title_part = if shell_title_integration {
                        r#" printf "\033]0;%s@%s:%s\007" "${USER}" "${HOSTNAME%%.*}" "${PWD/#$HOME/~}";"#
                    } else { "" };
                    let prompt_cmd = format!(
                        concat!(
                            // Capture the just-finished command's exit code FIRST.
                            // l_fn_prefix's `[[ -z "$__aiterm_l" ]] && …` guard runs
                            // every prompt and, once seeded, fails the test (exit 1),
                            // which would clobber $? before we read it.
                            r#"__aiterm_ec=$?; "#,
                            "{}",
                            r#"[[ -z "$__aiterm_trap" ]] && __aiterm_trap=1 &&"#,
                            r#" trap '[[ "$__aiterm_at_prompt" == 1 ]] && __aiterm_at_prompt= && printf "\033]133;B\007"' DEBUG;"#,
                            r#" printf '\033]133;D;%d\007' "$__aiterm_ec"; printf '\033]133;A\007';"#,
                            // The prompt-end mark (terminal/prompt_line.rs): bash 3.2 can't
                            // report its command line, so the reader notes where the cursor is
                            // when PS1 finishes drawing. Re-added if something rewrites PS1.
                            r#" [[ $PS1 == *MaitermPromptEnd* ]] || PS1="$PS1"'\[\e]1337;MaitermPromptEnd\a\]';"#,
                            // A prompt that can't be judged: echo off (a killed password prompt
                            // or TUI — keys typed ahead would sit on the line unseen) or vi
                            // editing mode (keys at an empty prompt are commands).
                            r#" {{ [[ $(stty -a 2>/dev/null) =~ (^|[[:space:]])-echo([[:space:]]|$) ]] || [[ $(bind -v 2>/dev/null) == *"editing-mode vi"* ]]; }} && printf '\033]1337;MaitermPromptUnsafe\007';"#,
                            r#" [[ -n "$__aiterm_pm" ]] || {{ __aiterm_pm=1; printf '\033]1337;MaitermPromptMarks=%s\007' "$$"; }};"#,
                            r#"{}"#,
                            r#" __aiterm_at_prompt=1"#,
                        ),
                        l_fn_prefix,
                        title_part,
                    );
                    cmd.env("PROMPT_COMMAND", prompt_cmd);
                } else if shell_title_integration {
                    cmd.env(
                        "PROMPT_COMMAND",
                        format!(
                            r#"{}printf "\033]0;%s@%s:%s\007" "${{USER}}" "${{HOSTNAME%%.*}}" "${{PWD/#$HOME/~}}""#,
                            l_fn_prefix
                        ),
                    );
                } else if !l_fn_prefix.is_empty() {
                    cmd.env("PROMPT_COMMAND", l_fn_prefix.trim_end_matches("; "));
                }
            }
            "zsh" => {
                if let Ok(integration_dir) = setup_zsh_integration() {
                    let integration_str = integration_dir.to_string_lossy().to_string();
                    // Preserve whether ZDOTDIR was originally set, and never treat our own shim
                    // dir as the user's real ZDOTDIR (guards against nested-shell recursion).
                    let real_zdotdir = std::env::var("ZDOTDIR")
                        .ok()
                        .filter(|z| z != &integration_str);
                    if let Some(real) = real_zdotdir {
                        cmd.env("MAITERM_ZSH_HAD_ZDOTDIR", "1");
                        cmd.env("MAITERM_REAL_ZDOTDIR", real);
                    } else {
                        cmd.env("MAITERM_ZSH_HAD_ZDOTDIR", "0");
                    }
                    cmd.env("MAITERM_ZSH_TITLE", if shell_title_integration { "1" } else { "0" });
                    cmd.env("MAITERM_ZSH_INTEGRATION", if shell_integration { "1" } else { "0" });
                    if let Some(path) = &l_fn_path {
                        cmd.env("MAITERM_ZSH_L_FN", path.to_string_lossy().to_string());
                    }
                    cmd.env("ZDOTDIR", integration_str);
                }
            }
            "fish" => {
                if shell_title_integration || shell_integration || codex_launcher.is_some() {
                    let mut parts: Vec<String> = Vec::new();
                    if codex_launcher.is_some() {
                        parts.push(r#"function codex; if test -n "$MAITERM_CODEX_LAUNCHER" -a -r "$MAITERM_CODEX_LAUNCHER"; /bin/sh "$MAITERM_CODEX_LAUNCHER" $argv; else; command codex $argv; end; end"#.into());
                    }
                    if shell_integration {
                        parts.push(
                            r#"function __aiterm_osc133 --on-event fish_prompt; printf '\e]133;D;%d\a\e]133;A\a' $status; end"#.to_string()
                        );
                        parts.push(
                            r#"function __aiterm_osc133_preexec --on-event fish_preexec; printf '\e]133;B\a'; end"#.to_string()
                        );
                    }
                    if shell_title_integration {
                        parts.push(
                            r#"function fish_title; printf '%s@%s:%s' $USER (prompt_hostname) (prompt_pwd); end"#.to_string()
                        );
                    }
                    cmd.arg("-C");
                    cmd.arg(parts.join("; "));
                }
            }
            _ => {}
        }

        cmd
    };

    #[cfg(windows)]
    let mut cmd = {
        let prefs = state.app_data.read().preferences.clone();
        let (shell_path, args) = resolve_windows_shell(&prefs.windows_shell);
        let mut cmd = CommandBuilder::new(&shell_path);
        cmd.args(args);
        // claude's folder when its installer left it off PATH, and where Git Bash is for Claude
        // (windows_setup.rs). Read from the builder's own environment, which portable-pty fills
        // from the stored PATH and user variables on every spawn.
        let path_now = cmd.get_env("PATH").map(|v| v.to_string_lossy().into_owned());
        let has_bash_var = cmd.get_env("CLAUDE_CODE_GIT_BASH_PATH").is_some();
        for (k, v) in crate::windows_setup::tab_env(path_now.as_deref(), has_bash_var) {
            cmd.env(k, v);
        }
        cmd
    };

    // --- Cross-platform environment setup ---

    // Who this tab is, for the hooks of any agent started in it. **These lived inside the
    // `#[cfg(unix)]` builder above until 2026-10-17**, so on Windows every Claude session's
    // identity hook ran with no tab id and maiTerm never knew which tab a session was in — the
    // same trap as the accounts block below.
    cmd.env("MAITERM_TAB_ID", tab_id);
    // A relative CODEX_HOME must resolve identically in every workspace.
    if std::env::var_os("CODEX_HOME").is_some() {
        if let Some(root) = crate::claude_code::codex::local_home() {
            cmd.env("CODEX_HOME", root);
        }
    }
    // The MCP server port, so hooks scope to this maiTerm instance (prevents dev/prod
    // cross-talk when both are running).
    if let Some(port) = state.mcp_port.read().as_ref() {
        cmd.env("MAITERM_PORT", port.to_string());
    } else if crate::instance::is_isolated() {
        // An isolated instance with no server: never the parent tab's inherited port, whose
        // maiTerm's hooks would then report this tab to it (crate::instance).
        cmd.env("MAITERM_PORT", crate::instance::NO_SERVER_PORT);
    }
    // And the auth token, so a hook COMMAND can authenticate without the token being
    // written into its definition. Codex records trust against the exact hook command, so
    // a token baked there meant a new definition on every launch and a fresh trust prompt
    // the user never saw — hooks silently stopped running (review C1). SSH tabs already
    // export all three via buildSshCommand / ~/.aiterm; this is the local equivalent.
    if let Some(auth) = state.mcp_auth.read().as_ref() {
        cmd.env("MAITERM_AUTH", auth);
    } else if crate::instance::is_isolated() {
        cmd.env_remove("MAITERM_AUTH");
    }
    // Path to THIS maiTerm binary so the shared Antigravity (`agy`) stdio MCP wrapper
    // (`mcp-stdio.sh`) execs the owning build flavor (dev vs prod) without baking a path
    // per launch (docs/agy-integration-review.md).
    if crate::instance::is_isolated() {
        cmd.env_remove("MAITERM_BIN");
    } else if let Ok(exe) = std::env::current_exe() {
        cmd.env("MAITERM_BIN", exe);
    }

    // Managed accounts (docs/login.md §5). This is what makes "launch under the active
    // account" true: the runtime's config-dir variable points at that account's root, and
    // every variable that could answer INSTEAD of its login is removed — otherwise a tab
    // silently runs as whoever a leftover ANTHROPIC_API_KEY or CLAUDE_CODE_OAUTH_TOKEN
    // resolves to, while the UI claims the selected account (§6.1).
    //
    // **This block lived inside the `#[cfg(unix)]` builder above until 2026-09-20, which made
    // the whole feature inert on Windows** — setup completed, the row showed Active with a green
    // dot, and every tab still launched under the normal login, silently. It belongs here: there
    // is nothing platform-specific in it, `CommandBuilder::env`/`env_remove` are portable-pty's
    // own API, and `spawn_env_for` already returns nothing at all unless the feature is set up
    // and enabled with a known active account. Anything that reads "what account is this tab" is
    // a cross-platform question and must be answered in this section, not in one of the two
    // shell-detection arms.
    {
        // Clone preferences and drop the `app_data` read lock BEFORE `spawn_env_for_pty` touches
        // the OS keychain (when the active account opts in to using its 1-year token locally).
        let (prefs_snapshot, mut record) = {
            let data = state.app_data.read();
            (data.preferences.clone(), crate::accounts::tab_record::for_spawn(&data.preferences))
        };
        let env = crate::accounts::spawn_env_for_pty(&prefs_snapshot);
        record.local_token = env.used_local_token;
        if let Some(warn) = env.local_token_warning {
            log::warn!("accounts: tab {tab_id}: {warn}");
        }
        // Recorded HERE, from the same resolution, because this is the only place that knows
        // what the shell was actually handed — maiLink §14 serves it rather than guessing from
        // the active account, which a tab stops following the moment someone switches.
        let prev_remote_err = state
            .tab_accounts
            .write()
            .insert(tab_id.to_string(), record)
            .and_then(|old| old.remote)
            .is_some_and(|r| r.state == crate::accounts::tab_record::RemoteState::NotApplied);
        if prev_remote_err {
            crate::mailink::accounts::emit_remote_account_status(
                app_handle,
                &crate::mailink::accounts::RemoteAccountStatusEvent {
                    tab_id: tab_id.to_string(),
                    status: "ok",
                    account_label: None,
                    reason: None,
                    source: "clear",
                },
            );
        }
        for (k, v) in env.set {
            cmd.env(k, v);
        }
        for k in env.unset {
            cmd.env_remove(k);
        }
    }

    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "aiterm");
    for m in crate::state::agent_runtime::AGENT_ENV_MARKERS {
        cmd.env_remove(m);
    }

    // Set working directory — use provided cwd (from split) or fall back to home
    if let Some(ref dir) = cwd {
        // Expand ~ to home directory (shells do this, but std::path doesn't)
        let expanded = if dir.starts_with("~/") || dir == "~" {
            dirs::home_dir().map(|h| h.join(&dir[if dir.len() > 1 { 2 } else { 1 }..]).to_string_lossy().to_string())
                .unwrap_or_else(|| dir.clone())
        } else {
            dir.clone()
        };
        let path = std::path::Path::new(&expanded);
        if path.is_dir() {
            cmd.cwd(path);
        } else if let Some(home) = dirs::home_dir() {
            cmd.cwd(home);
        }
    } else if let Some(home) = dirs::home_dir() {
        cmd.cwd(home);
    }

    #[cfg(unix)]
    if let Some(home) = dirs::home_dir() {
        cmd.env("HOME", home.to_string_lossy().to_string());
    }

    let mut child = pair.slave.spawn_command(cmd).map_err(|e| {
        log::error!("Failed to spawn command: {}", e);
        e.to_string()
    })?;

    let child_pid = child.process_id();

    // Drop the slave - this is important! The shell won't start properly if we keep it open
    drop(pair.slave);

    // Get reader and writer from master
    let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let mut writer = pair.master.take_writer().map_err(|e| e.to_string())?;

    // Create channel for commands
    let (tx, rx) = mpsc::channel::<PtyCommand>();
    let tx_for_proxy = tx.clone();

    // Store PTY handle with child PID
    {
        let mut registry = state.pty_registry.write();
        registry.insert(pty_id.to_string(), PtyHandle { sender: tx, child_pid });
    }

    // Initialize per-PTY stats
    {
        use std::sync::atomic::AtomicU64;
        let mut stats = state.pty_stats.write();
        stats.insert(pty_id.to_string(), PtyStats {
            bytes_written: AtomicU64::new(0),
            bytes_read: AtomicU64::new(0),
            last_read_ms: AtomicU64::new(0),
            last_human_key_ms: AtomicU64::new(0),
        });
    }

    // Create alacritty_terminal instance
    {
        let scrollback_limit = {
            let app_data = state.app_data.read();
            let limit = app_data.preferences.scrollback_limit;
            if limit == 0 { 100_000 } else { limit as usize }
        };

        let event_proxy = AitermEventProxy {
            pty_id: pty_id.to_string(),
            app_handle: app_handle.clone(),
            pty_sender: tx_for_proxy,
        };

        let terminal_handle = create_terminal(tab_id.to_string(), cols, rows, scrollback_limit, event_proxy);
        state.terminal_registry.write().insert(pty_id.to_string(), terminal_handle);
    }

    // A fresh PTY starts with no OSC 7501 status; notify windows to drop any status left
    // behind by a replaced or recently-killed PTY on the same tab.
    let _ = app_handle.emit(
        "program-status-changed",
        serde_json::json!({
            "tab_id": tab_id,
            "pty_id": pty_id,
            "status": serde_json::Value::Null,
            "reset": true,
        }),
    );

    // Spawn writer thread (with PTY registry cleanup on exit)
    let master = pair.master;
    let state_clone = Arc::clone(state);
    let pty_id_owned = pty_id.to_string();
    let tab_id_owned = tab_id.to_string();
    let exit_app = app_handle.clone();
    thread::spawn(move || {
        // The shell exited on its own, as opposed to a kill maiTerm sent (close, suspend, reload).
        let mut exited = false;
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(PtyCommand::Write(data)) => {
                    if writer.write_all(&data).is_err() {
                        break;
                    }
                    let _ = writer.flush();
                }
                Ok(PtyCommand::Resize { cols, rows }) => {
                    let _ = master.resize(PtySize {
                        rows,
                        cols,
                        pixel_width: 0,
                        pixel_height: 0,
                    });
                }
                Ok(PtyCommand::Kill) => {
                    // The window closes a tab whose shell exited, and that kill can beat the
                    // poll below: a shell already gone died on its own all the same.
                    exited = matches!(child.try_wait(), Ok(Some(_)));
                    terminate_pty_on_kill(master.as_ref(), &mut child, Duration::from_millis(500));
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // Check if child is still alive
                    if let Ok(Some(_)) = child.try_wait() {
                        exited = true;
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    terminate_pty_on_kill(master.as_ref(), &mut child, Duration::from_millis(500));
                    break;
                }
            }
        }
        // Drop writer and master to unblock the reader thread.
        // On Windows, the reader can block on read() indefinitely if the
        // master handle isn't closed after the child exits.
        drop(writer);
        drop(master);
        // Cleanup: remove PTY handle, terminal handle, and tab mapping on exit
        state_clone.pty_registry.write().remove(&pty_id_owned);
        state_clone.terminal_registry.write().remove(&pty_id_owned);
        state_clone.fixed_size_ptys.write().remove(&pty_id_owned);
        // Only remove tab mapping if it still points to this PTY (a new spawn may have already replaced it)
        {
            let mut tab_map = state_clone.tab_pty_map.write();
            if tab_map.get(&tab_id_owned).map(|id| id == &pty_id_owned).unwrap_or(false) {
                tab_map.remove(&tab_id_owned);
            }
        }
        // A Hive job whose shell is gone will never send its D: it ends now, whatever closed it
        // (docs/hive.md §6.8). One map lookup for a PTY that runs no job.
        crate::hive::queue::on_pty_closed(&pty_id_owned);
        // A media install typed into this tab ends with it (docs/hive-media.md §6).
        crate::hive::media::install::on_pty_closed(&pty_id_owned);
        // A Hive worker whose terminal died mid-task has crashed (docs/hive.md §11.3).
        if exited {
            crate::hive::events::pty_exited(&state_clone, &exit_app, &tab_id_owned);
        }
    });

    // Coalesced frame emission. A busy TUI (Claude Code, vim, …) repaints its
    // whole viewport on every PTY read; rendering + emitting each one inline
    // saturated the renderer when several agents streamed at once (e.g. a split
    // showing two live agents, plus hidden agent tabs that still consume frames).
    // The reader now only flags the grid dirty; this dedicated emitter thread
    // renders + emits at most once per FRAME_INTERVAL and always emits a trailing
    // frame after the burst ends, then parks on the condvar with zero CPU.
    let frame_signal = Arc::new((Mutex::new(FrameSignal { dirty: false, closed: false }), Condvar::new()));
    {
        let emitter_signal = Arc::clone(&frame_signal);
        let emitter_state = Arc::clone(state);
        let emitter_app = app_handle.clone();
        let emitter_pty_id = pty_id.to_string();
        thread::spawn(move || {
            let (lock, cvar) = &*emitter_signal;
            loop {
                // Park until the grid changed (or the PTY closed) — no polling.
                {
                    let mut st = lock.lock().unwrap();
                    while !st.dirty && !st.closed {
                        st = cvar.wait(st).unwrap();
                    }
                    // The reader emits the final settled frame directly before it
                    // sets `closed`, so on close we just exit without re-rendering
                    // (the registry entry may already be gone anyway).
                    if st.closed {
                        break;
                    }
                    st.dirty = false;
                }

                {
                    // Write lock: the frame is a delta against the rows xterm
                    // already has, and that cache lives on the handle. A hidden
                    // tab renders nothing at all (see TerminalHandle::emit_frame).
                    let mut registry = emitter_state.terminal_registry.write();
                    if let Some(handle) = registry.get_mut(&emitter_pty_id) {
                        handle.emit_frame(&emitter_app, &emitter_pty_id, false);
                    }
                }

                // Rate-limit: reads during this window re-flag `dirty`, so the next
                // iteration emits the coalesced result. The wake after the final
                // read of a burst is the trailing frame.
                thread::sleep(FRAME_INTERVAL);
            }
        });
    }

    // Spawn reader thread — feeds PTY output through OSC interceptor + alacritty_terminal,
    // then flags the emitter thread to render a frame
    let pty_id_clone = pty_id.to_string();
    let tab_id_reader = tab_id.to_string();
    let app_handle_clone = app_handle.clone();
    let state_reader = Arc::clone(state);
    let reader_signal = Arc::clone(&frame_signal);

    thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut had_program_status = false;

        loop {
            match reader.read(&mut buf) {
                Ok(0) => {
                    break;
                }
                Ok(n) => {
                    // Track bytes read for diagnostics + resize coalescing
                    let mut total_read: u64 = n as u64;
                    // Input bytes so far — the prompt-end mark records it (terminal/prompt_line.rs), and
                    // a key WRITTEN after the mark then shows as a changed count. Keys written before
                    // it but read by the shell after (type-ahead) are not caught here: printing ones
                    // are drawn after the mark, and a non-printing prefix is neutralised by the
                    // resume's leading Ctrl-G Ctrl-U instead.
                    let mut written: u64 = 0;
                    {
                        use std::sync::atomic::Ordering;
                        let stats = state_reader.pty_stats.read();
                        if let Some(s) = stats.get(&pty_id_clone) {
                            s.bytes_read.fetch_add(n as u64, Ordering::Relaxed);
                            s.last_read_ms.store(epoch_millis(), Ordering::Relaxed);
                            total_read = s.bytes_read.load(Ordering::Relaxed);
                            written = s.bytes_written.load(Ordering::Relaxed);
                        }
                    }
                    let data = &buf[..n];

                    // Process through OscInterceptor → emit OSC events
                    let mut ssh_actions: Vec<super::ssh_watch::Action> = Vec::new();
                    let mut status_probe_count: usize = 0;
                    let mut program_status_update: Option<Option<ProgramStatusSnapshot>> = None;
                    let osc_events = {
                        let mut registry = state_reader.terminal_registry.write();
                        if let Some(handle) = registry.get_mut(&pty_id_clone) {
                            let events = handle.osc_interceptor.process(data);
                            for event in &events {
                                match event {
                                    OscEvent::LineProbe { pid } => handle.line_probe_pid = Some(*pid),
                                    OscEvent::LineReport { pid, len } => handle.line_report = Some((*pid, *len)),
                                    OscEvent::PromptMarks { pid } => handle.prompt_marks_pid = Some(*pid),
                                    OscEvent::PromptUnsafe => handle.prompt_unsafe = true,
                                    OscEvent::ProgramStatusProbe => status_probe_count += 1,
                                    OscEvent::ProgramStatus(report) => {
                                        if handle.program_status.apply(report.clone(), epoch_millis(), written) {
                                            program_status_update = Some(handle.program_status.snapshot());
                                        }
                                    }
                                    _ => {}
                                }
                                if let OscEvent::ShellIntegration { cmd, exit_code } = event {
                                    if let Some(action) = super::ssh_watch::on_shell_event(&mut handle.ssh, *cmd, *exit_code) {
                                        ssh_actions.push(action);
                                    }
                                    if (*cmd == 'B' || *cmd == 'C') && handle.program_status.on_command_begin(written) {
                                        program_status_update = Some(handle.program_status.snapshot());
                                    } else if *cmd == 'D' {
                                        if let Some(code) = exit_code {
                                            if handle.program_status.on_command_exit(*code) {
                                                program_status_update = Some(handle.program_status.snapshot());
                                            }
                                        }
                                    }
                                }
                            }
                            events
                        } else {
                            vec![]
                        }
                    };
                    // Reply to OSC 7501 `?` probes off the terminal_registry lock and BEFORE
                    // alacritty_terminal processes `data`: clients send `OSC 7501;? ST` + `CSI c`
                    // (DA1) together and expect the 7501 reply strictly before the DA1 response.
                    for _ in 0..status_probe_count {
                        let _ = write_pty_response(&state_reader, &pty_id_clone, OSC_7501_PROBE_REPLY);
                    }
                    if let Some(snap) = program_status_update {
                        // Single-lock discipline: only broadcast while this PTY is still the
                        // tab's active PTY, so a dying superseded PTY's trap output can never
                        // stick on a replacement PTY after `spawn_pty` emitted `reset: true`.
                        let still_active = state_reader
                            .tab_pty_map
                            .read()
                            .get(&tab_id_reader)
                            .map(|id| id == &pty_id_clone)
                            .unwrap_or(false);
                        if still_active {
                            had_program_status = snap.is_some();
                            let _ = app_handle_clone.emit(
                                "program-status-changed",
                                serde_json::json!({
                                    "tab_id": tab_id_reader,
                                    "pty_id": pty_id_clone,
                                    "status": snap,
                                }),
                            );
                        }
                    }
                    // Off the registry lock: each one runs a process sweep on its own thread.
                    for action in ssh_actions {
                        super::ssh_watch::run(action, &state_reader, &app_handle_clone, &pty_id_clone, &tab_id_reader);
                    }
                    for osc_event in osc_events {
                        match osc_event {
                            OscEvent::Cwd { cwd, host } => {
                                let _ = app_handle_clone.emit(
                                    &format!("term-osc7-{}", pty_id_clone),
                                    serde_json::json!({ "cwd": cwd, "host": host }),
                                );
                            }
                            OscEvent::ShellIntegration { cmd, exit_code } => {
                                let _ = app_handle_clone.emit(
                                    &format!("term-osc133-{}", pty_id_clone),
                                    serde_json::json!({ "cmd": cmd.to_string(), "exit_code": exit_code }),
                                );
                                // A Hive job's begin and exit are read here, in Rust (docs/hive.md
                                // §6.8): one map lookup for a PTY that runs no job.
                                crate::hive::queue::on_osc133(&pty_id_clone, cmd, exit_code);
                                // A media install's exit is read the same way (docs/hive-media.md §6).
                                crate::hive::media::install::on_osc133(&pty_id_clone, cmd, exit_code);
                                // A command finished: the Files tree's git decorations for the
                                // shell's folder are due (docs/file-tree.md §7.2). Raised here,
                                // where the frontend's own 133 D comes from, so it costs no IPC
                                // round trip; the tree's state only queues the pid.
                                if cmd == 'D' {
                                    if let Some(ft) = tauri::Manager::try_state::<Arc<crate::filetree::FileTreeState>>(&app_handle_clone) {
                                        if let Some(pid) = pty_child_pid_of(&state_reader, &pty_id_clone) {
                                            ft.command_done(pid);
                                        }
                                    }
                                }
                            }
                            OscEvent::Notification { message } => {
                                let _ = app_handle_clone.emit(
                                    &format!("term-notification-{}", pty_id_clone),
                                    message,
                                );
                            }
                            OscEvent::CurrentDir { cwd } => {
                                let _ = app_handle_clone.emit(
                                    &format!("term-osc7-{}", pty_id_clone),
                                    serde_json::json!({ "cwd": cwd, "host": null }),
                                );
                            }
                            // Recorded on the handle above; `probe_shell_line` / `program_status` handle them.
                            OscEvent::LineProbe { .. }
                            | OscEvent::LineReport { .. }
                            | OscEvent::PromptMarks { .. }
                            | OscEvent::PromptUnsafe
                            | OscEvent::ProgramStatusProbe
                            | OscEvent::ProgramStatus(_) => {}
                        }
                    }

                    // Feed bytes to alacritty_terminal VTE parser.
                    // Temporarily move our external selection onto term.selection so
                    // alacritty's scroll handlers rotate it correctly when new output
                    // pushes content up. Read it back after processing.
                    let inject_resume_full = {
                        let mut registry = state_reader.terminal_registry.write();
                        if let Some(handle) = registry.get_mut(&pty_id_clone) {
                            handle.term.selection = handle.selection.take();
                            crate::terminal::prompt_line::advance(
                                &mut handle.processor,
                                &mut handle.term,
                                &mut handle.prompt_end,
                                &mut handle.prompt_unsafe,
                                &mut handle.prompt_leftover,
                                written,
                                data,
                            );
                            handle.selection = handle.term.selection.take();
                            // The screen changed: wake anyone waiting to read it.
                            handle.screen_seq.send_modify(|n| *n = n.wrapping_add(1));
                            detect_resume_menu(handle, data, total_read)
                        } else {
                            false
                        }
                    };

                    // Auto-answer Claude Code's blocking resume startup menu (full resume, option 2)
                    // outside the terminal_registry lock — write_pty takes the pty_registry lock.
                    if inject_resume_full {
                        log::info!(
                            "[resume-menu] auto-selecting 'Resume full session as-is' for pty {}",
                            pty_id_clone
                        );
                        if let Err(e) = write_pty(&state_reader, &pty_id_clone, b"2") {
                            log::warn!("[resume-menu] inject failed for pty {}: {}", pty_id_clone, e);
                        }
                    }

                    // Flag the grid dirty; the emitter thread coalesces to ~60fps
                    // and guarantees a trailing frame once output settles. Rendering
                    // inline on every read saturated the renderer under multi-agent
                    // streaming (the sluggishness this replaces).
                    {
                        let (lock, cvar) = &*reader_signal;
                        let mut st = lock.lock().unwrap();
                        st.dirty = true;
                        cvar.notify_one();
                    }

                    // Emit raw bytes for trigger engine (frontend, temporary bridge)
                    let _ = app_handle_clone.emit(
                        &format!("pty-raw-{}", pty_id_clone),
                        data.to_vec(),
                    );
                }
                Err(_) => {
                    break;
                }
            }
        }

        // Emit final frame before closing. Even a hidden tab gets this one: the
        // handle is about to be removed, so a later reveal can't ask for a
        // catch-up frame — this is the last content the tab will ever show.
        let still_has_program_status = {
            let mut registry = state_reader.terminal_registry.write();
            if let Some(handle) = registry.get_mut(&pty_id_clone) {
                let was_hidden = !handle.visible;
                handle.visible = true;
                handle.emit_frame(&app_handle_clone, &pty_id_clone, was_hidden);
                handle.program_status.snapshot().is_some()
            } else {
                // Handle was already removed by kill_pty before reader exited; fall back to
                // whether this reader had an active status so suspend/kill clears the UI.
                had_program_status
            }
        };

        // Stop the emitter thread. The final frame above went through emit_frame
        // ourselves rather than via the dirty flag, so it can't be lost to the
        // coalescing window.
        {
            let (lock, cvar) = &*reader_signal;
            let mut st = lock.lock().unwrap();
            st.closed = true;
            cvar.notify_one();
        }

        // Only emit close event if this PTY wasn't replaced by a new spawn for the same tab.
        let was_replaced = {
            let tab_map = state_reader.tab_pty_map.read();
            tab_map.get(&tab_id_reader).map(|id| id != &pty_id_clone).unwrap_or(false)
        };
        if !was_replaced {
            if still_has_program_status {
                let _ = app_handle_clone.emit(
                    "program-status-changed",
                    serde_json::json!({
                        "tab_id": tab_id_reader,
                        "pty_id": pty_id_clone,
                        "status": serde_json::Value::Null,
                    }),
                );
            }
            let event_name = format!("pty-close-{}", pty_id_clone);
            let _ = app_handle_clone.emit(&event_name, ());
        } else {
            log::info!("spawn_pty: suppressing pty-close for replaced PTY {}, tab_id={}", pty_id_clone, tab_id_reader);
        }
    });

    Ok(())
}

pub fn write_pty(state: &Arc<AppState>, pty_id: &str, data: &[u8]) -> Result<(), String> {
    // Track bytes written for diagnostics
    {
        use std::sync::atomic::Ordering;
        let stats = state.pty_stats.read();
        if let Some(s) = stats.get(pty_id) {
            s.bytes_written.fetch_add(data.len() as u64, Ordering::Relaxed);
        }
    }
    write_pty_response(state, pty_id, data)
}

/// Write a terminal escape-sequence reply (e.g. OSC 7501 `?` capability answer) to the PTY
/// WITHOUT bumping `pty_stats.bytes_written`, mirroring `AitermEventProxy`'s `Event::PtyWrite`
/// so prompt-empty / phantom-`133;B` checks never mistake terminal replies for human typing.
fn write_pty_response(state: &Arc<AppState>, pty_id: &str, data: &[u8]) -> Result<(), String> {
    let registry = state.pty_registry.read();
    let handle = registry.get(pty_id).ok_or("PTY not found")?;
    handle
        .sender
        .send(PtyCommand::Write(data.to_vec()))
        .map_err(|e| e.to_string())
}

/// Snapshot of active OSC 7501 program statuses across live PTYs matching `tab_ids`.
pub fn live_program_statuses(state: &Arc<AppState>, tab_ids: &[String]) -> Vec<TabProgramStatus> {
    if tab_ids.is_empty() {
        return Vec::new();
    }
    // Single-lock discipline: read current tab→pty pairs first, release `tab_pty_map`,
    // then look up only those active PTYs in `terminal_registry`.
    let active_pairs: Vec<(String, String)> = {
        let tab_map = state.tab_pty_map.read();
        tab_ids
            .iter()
            .filter_map(|tab_id| tab_map.get(tab_id).map(|pty_id| (tab_id.clone(), pty_id.clone())))
            .collect()
    };
    if active_pairs.is_empty() {
        return Vec::new();
    }
    let registry = state.terminal_registry.read();
    let mut out = Vec::new();
    for (tab_id, pty_id) in active_pairs {
        if let Some(handle) = registry.get(&pty_id) {
            if let Some(status) = handle.program_status.snapshot() {
                out.push(TabProgramStatus {
                    tab_id,
                    pty_id,
                    status,
                });
            }
        }
    }
    out
}

/// Clear any active OSC 7501 program status for `tab_id` and notify all windows.
pub fn clear_program_status(app_handle: &AppHandle, state: &Arc<AppState>, tab_id: &str) -> bool {
    let pty_id = state.tab_pty_map.read().get(tab_id).cloned();
    let mut cleared_pty: Option<String> = None;
    {
        let mut registry = state.terminal_registry.write();
        if let Some(ref pid) = pty_id {
            if let Some(handle) = registry.get_mut(pid) {
                if handle.program_status.clear_all() {
                    cleared_pty = Some(pid.clone());
                }
            }
        } else {
            for (pid, handle) in registry.iter_mut() {
                if handle.tab_id == tab_id && handle.program_status.clear_all() {
                    cleared_pty = Some(pid.clone());
                }
            }
        }
    }
    if let Some(pid) = cleared_pty {
        let _ = app_handle.emit(
            "program-status-changed",
            serde_json::json!({
                "tab_id": tab_id,
                "pty_id": pid,
                "status": serde_json::Value::Null,
            }),
        );
        true
    } else {
        false
    }
}

/// Output within this window means a TUI is actively drawing — resizes are
/// then coalesced instead of applied per-event. Streaming output arrives in
/// bursts with gaps of several hundred ms, so this must comfortably exceed a
/// burst gap; an active TUI's spinner keeps output well inside one second.
const RESIZE_OUTPUT_HOT_MS: u64 = 1000;
/// Trailing debounce for deferred resizes: apply once requests stop arriving
/// for this long. One gesture (window drag, panel toggle storm) = one SIGWINCH.
const RESIZE_DEBOUNCE_MS: u64 = 250;

pub fn epoch_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Resize the PTY + alacritty grid together.
///
/// TUIs (Claude Code/Ink) re-render their retained transcript on every width
/// change; mid-stream, the previous rendering has already scrolled into
/// history where it can't be erased, so each SIGWINCH leaves a permanent
/// duplicate block in scrollback. To minimize that, resize requests that
/// arrive while the PTY is actively streaming are coalesced with a trailing
/// debounce and only the final size is applied — and not at all if it matches
/// the current grid (e.g. an 80×24→fitted flap during tab reattach).
pub fn resize_pty(
    app_handle: &AppHandle,
    state: &Arc<AppState>,
    pty_id: &str,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    if !state.pty_registry.read().contains_key(pty_id) {
        return Err("PTY not found".to_string());
    }

    let fixed = is_fixed_size(state, pty_id);
    let pending_exists = !fixed && {
        let mut pending = state.pending_resizes.write();
        match pending.get_mut(pty_id) {
            Some(entry) => {
                // An applier is already waiting — just update the target size.
                entry.cols = cols;
                entry.rows = rows;
                entry.last_request = std::time::Instant::now();
                true
            }
            None => false,
        }
    };
    if pending_exists {
        return Ok(());
    }

    let output_hot = {
        use std::sync::atomic::Ordering;
        let stats = state.pty_stats.read();
        stats
            .get(pty_id)
            .map(|s| epoch_millis().saturating_sub(s.last_read_ms.load(Ordering::Relaxed)) < RESIZE_OUTPUT_HOT_MS)
            .unwrap_or(false)
    };

    match resize_plan(fixed, state.live_grid_size(pty_id), (cols, rows), output_hot) {
        ResizePlan::Refuse => {
            // The frontend should never ask (`fixedSize` mode): one that did may be holding a
            // re-fitted viewport, so it gets the grid back at the grid's size.
            state.pending_resizes.write().remove(pty_id);
            log::warn!("resize_pty refused: fixed-size Hive pty {} {}x{}", pty_id, cols, rows);
            emit_frame(app_handle, state, pty_id);
            Ok(())
        }
        // No-op resizes never reach the PTY — but still repaint, since the caller is a
        // frontend that just re-fitted its xterm (tab shown, font change, window moved
        // back to where it was) and may be holding a viewport the fit blanked.
        ResizePlan::Repaint => {
            emit_frame(app_handle, state, pty_id);
            Ok(())
        }
        ResizePlan::Apply => apply_resize(app_handle, state, pty_id, cols, rows),
        ResizePlan::Defer => {
            state.pending_resizes.write().insert(
                pty_id.to_string(),
                crate::state::PendingResize { cols, rows, last_request: std::time::Instant::now() },
            );
            spawn_resize_applier(app_handle.clone(), Arc::clone(state), pty_id.to_string());
            Ok(())
        }
    }
}

/// Every Hive agent's PTY lives at this size, whatever the frontend asked at spawn: its columns
/// render the transcript, so no layout ever needs another, and a width change at a streaming
/// Claude duplicates its scrollback (docs/hive.md §4.5, spike 3). Mirrored in `hive/fixedSize.ts`.
pub const HIVE_PTY_SIZE: (u16, u16) = (120, 40);

#[derive(Debug, PartialEq, Eq)]
enum ResizePlan {
    /// A fixed-size PTY: nothing changes, the frontend gets a repaint.
    Refuse,
    /// Already that size.
    Repaint,
    /// Output is hot: coalesce behind the trailing debounce.
    Defer,
    Apply,
}

fn resize_plan(fixed: bool, current: Option<(u16, u16)>, req: (u16, u16), hot: bool) -> ResizePlan {
    if fixed {
        ResizePlan::Refuse
    } else if current == Some(req) {
        ResizePlan::Repaint
    } else if hot {
        ResizePlan::Defer
    } else {
        ResizePlan::Apply
    }
}

/// Whether `pty_id` is size-locked. Spawn locks every Hive tab's PTY; a Hive tab's PTY that
/// somehow got past it (a spawn racing the tab's record) locks here, at whatever size it has.
fn is_fixed_size(state: &AppState, pty_id: &str) -> bool {
    if state.fixed_size_ptys.read().contains(pty_id) {
        return true;
    }
    let tab_id = state.tab_pty_map.read().iter().find(|(_, p)| p.as_str() == pty_id).map(|(t, _)| t.clone());
    let Some(tab_id) = tab_id else { return false };
    if !crate::hive::is_hive_role_tab(&state.app_data.read(), &tab_id) {
        return false;
    }
    log::warn!("resize_pty: Hive tab {} pty {} was not size-locked; locking it now", tab_id, pty_id);
    state.fixed_size_ptys.write().insert(pty_id.to_string());
    true
}

/// The size a PTY spawns at: a Hive tab's is `HIVE_PTY_SIZE`, and its PTY is locked there.
fn spawn_size(state: &AppState, pty_id: &str, tab_id: &str, cols: u16, rows: u16) -> (u16, u16) {
    if !crate::hive::is_hive_role_tab(&state.app_data.read(), tab_id) {
        return (cols, rows);
    }
    if (cols, rows) != HIVE_PTY_SIZE {
        log::warn!("spawn_pty: Hive tab {} asked for {}x{}; spawning at {}x{}", tab_id, cols, rows, HIVE_PTY_SIZE.0, HIVE_PTY_SIZE.1);
    }
    state.fixed_size_ptys.write().insert(pty_id.to_string());
    HIVE_PTY_SIZE
}

/// Waits out the trailing debounce, then applies the latest pending size.
fn spawn_resize_applier(app_handle: AppHandle, state: Arc<AppState>, pty_id: String) {
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_millis(50));

            if !state.pty_registry.read().contains_key(&pty_id) {
                state.pending_resizes.write().remove(&pty_id);
                return;
            }

            let ready = {
                let pending = state.pending_resizes.read();
                match pending.get(&pty_id) {
                    None => return, // already applied/cleared
                    Some(e) => e.last_request.elapsed() >= Duration::from_millis(RESIZE_DEBOUNCE_MS),
                }
            };
            if !ready {
                continue;
            }

            let (cols, rows, snapshot) = {
                let pending = state.pending_resizes.read();
                match pending.get(&pty_id) {
                    None => return,
                    Some(e) => (e.cols, e.rows, e.last_request),
                }
            };

            if state.live_grid_size(&pty_id) != Some((cols, rows)) {
                let _ = apply_resize(&app_handle, &state, &pty_id, cols, rows);
            } else {
                // The coalesced requests cancelled out (dragged an edge away and back
                // while output was hot), so the PTY needs nothing — but the frontend
                // re-fitted its xterm at every step of that drag and, with no
                // scrollback of its own, threw away whatever the narrower fits pushed
                // off. Repaint it. Every request that returned early on `pending_exists`
                // is waiting on this thread for its frame.
                emit_frame(&app_handle, &state, &pty_id);
            }

            // Remove the entry only if no newer request landed while applying;
            // otherwise loop and debounce the newer one too.
            let mut pending = state.pending_resizes.write();
            if pending.get(&pty_id).map(|e| e.last_request == snapshot).unwrap_or(false) {
                pending.remove(&pty_id);
                return;
            }
        }
    });
}

/// Render the current grid and push it to the frontend.
///
/// Frames are otherwise emitted only as the PTY writes, and the frontend's xterm
/// carries no scrollback of its own (`scrollback: 0`) — so anything that disturbs
/// its buffer without producing output, a resize above all, leaves the viewport
/// blank or half-painted until the next byte arrives. On a tab holding an idle
/// agent that can be hours. One frame from the grid, which is authoritative, puts
/// the viewport back.
///
/// Always a full repaint: every caller here has just resized or re-fitted, which
/// reflows xterm's buffer behind the row cache's back.
fn emit_frame(app_handle: &AppHandle, state: &Arc<AppState>, pty_id: &str) {
    let mut registry = state.terminal_registry.write();
    if let Some(handle) = registry.get_mut(pty_id) {
        handle.emit_frame(app_handle, pty_id, true);
    }
}

/// Immediately resize the kernel PTY and the alacritty grid.
fn apply_resize(
    app_handle: &AppHandle,
    state: &Arc<AppState>,
    pty_id: &str,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    {
        let registry = state.pty_registry.read();
        let handle = registry.get(pty_id).ok_or("PTY not found")?;
        handle
            .sender
            .send(PtyCommand::Resize { cols, rows })
            .map_err(|e| e.to_string())?;
    }
    // Every SIGWINCH a TUI sees, by PTY: what the Hive's fixed-size acceptance test counts.
    log::info!("pty resize applied pty={} {}x{}", pty_id, cols, rows);

    // Also resize the alacritty_terminal instance
    {
        use crate::terminal::handle::TermDimensions;
        let mut term_registry = state.terminal_registry.write();
        if let Some(term_handle) = term_registry.get_mut(pty_id) {
            term_handle.term.resize(TermDimensions {
                cols: cols as usize,
                rows: rows as usize,
            });
        }
    }

    emit_frame(app_handle, state, pty_id);

    Ok(())
}

#[cfg(unix)]
fn is_safe_signal_target(id: i32) -> bool {
    if id <= 1 {
        return false;
    }
    let self_pid = std::process::id() as i32;
    let self_pgid = unsafe { libc::getpgrp() };
    id != self_pid && id != self_pgid
}

/// `pid`'s `proc_bsdinfo`, or None when it is gone or not ours to read.
#[cfg(target_os = "macos")]
fn bsd_info(pid: u32) -> Option<libc::proc_bsdinfo> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is a zeroed `proc_bsdinfo` of `size` bytes; `PROC_PIDTBSDINFO` writes at
    // most `size` bytes into it.
    let written = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    // SAFETY: the kernel filled the full struct.
    (written == size).then(|| unsafe { info.assume_init() })
}

/// Read `(ppid, pgid)` for `pid` directly from the kernel (no `ps` spawn, no snapshot lag).
#[cfg(target_os = "macos")]
fn pid_ppid_and_pgid(pid: u32) -> Option<(u32, u32)> {
    bsd_info(pid).map(|info| (info.pbi_ppid, info.pbi_pgid))
}

#[cfg(target_os = "linux")]
fn pid_ppid_and_pgid(pid: u32) -> Option<(u32, u32)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.rsplit_once(')')?.1.trim_start();
    let mut it = rest.split_whitespace();
    let _state = it.next()?;
    let ppid = it.next()?.parse::<u32>().ok()?;
    let pgid = it.next()?.parse::<u32>().ok()?;
    Some((ppid, pgid))
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn pid_ppid_and_pgid(_pid: u32) -> Option<(u32, u32)> {
    None
}

#[cfg(unix)]
fn process_group_alive(pgid: i32) -> bool {
    if !is_safe_signal_target(pgid) {
        return false;
    }
    let rc = unsafe { libc::kill(-pgid, 0) };
    if rc != 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EPERM) {
        return false;
    }
    // Fast path: if the process-group leader itself is alive (non-zombie), the group is alive.
    if let Ok(leader_pid) = u32::try_from(pgid) {
        if shell_pid_alive(leader_pid) {
            return true;
        }
    }
    // Leader exited (or is an unreaped zombie): verify whether any non-zombie member remains in
    // this process group so zombie-only groups do not stall shutdown waits or trigger false SIGKILL.
    #[cfg(target_os = "macos")]
    {
        // XNU `<sys/proc_info.h>`: `PROC_PGRP_ONLY = 2`.
        const PROC_PGRP_ONLY: u32 = 2;
        let needed = unsafe {
            libc::proc_listpids(PROC_PGRP_ONLY, pgid as u32, std::ptr::null_mut(), 0)
        };
        if needed == 0 {
            return false;
        }
        if needed > 0 {
            let cap = (needed as usize / std::mem::size_of::<i32>()) + 16;
            let mut pids = vec![0i32; cap];
            let bytes = unsafe {
                libc::proc_listpids(
                    PROC_PGRP_ONLY,
                    pgid as u32,
                    pids.as_mut_ptr().cast(),
                    (pids.len() * std::mem::size_of::<i32>()) as libc::c_int,
                )
            };
            if bytes >= 0 {
                let count = (bytes as usize) / std::mem::size_of::<i32>();
                return pids[..count]
                    .iter()
                    .filter_map(|&p| u32::try_from(p).ok().filter(|&p| p > 0))
                    .any(shell_pid_alive);
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(entries) = std::fs::read_dir("/proc") {
            for entry in entries.flatten() {
                let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
                    continue;
                };
                if pid_ppid_and_pgid(pid).is_some_and(|(_, g)| g == pgid as u32) && shell_pid_alive(pid) {
                    return true;
                }
            }
            return false;
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        if let Ok(out) = std::process::Command::new("ps").args(["-e", "-o", "pid=,pgid="]).output() {
            if out.status.success() {
                let stdout = String::from_utf8_lossy(&out.stdout);
                for line in stdout.lines() {
                    let mut it = line.split_whitespace();
                    let (Some(pid_s), Some(pg_s)) = (it.next(), it.next()) else {
                        continue;
                    };
                    if let (Ok(pid), Ok(pg)) = (pid_s.parse::<u32>(), pg_s.parse::<i32>()) {
                        if pg == pgid && shell_pid_alive(pid) {
                            return true;
                        }
                    }
                }
                return false;
            }
        }
    }
    true
}

#[cfg(unix)]
fn signal_pgid(pgid: i32, sig: i32) -> bool {
    if !is_safe_signal_target(pgid) {
        return false;
    }
    unsafe { libc::kill(-pgid, sig) == 0 }
}

#[cfg(unix)]
fn signal_pid(pid: u32, sig: i32) -> bool {
    let Ok(pid_i) = i32::try_from(pid) else { return false };
    if !is_safe_signal_target(pid_i) {
        return false;
    }
    unsafe { libc::kill(pid_i, sig) == 0 }
}

#[cfg(unix)]
fn is_maiterm_command(cmd: &str) -> bool {
    exe_basename(cmd)
        .map(|b| matches!(b.to_ascii_lowercase().as_str(), "aiterm" | "maiterm"))
        .unwrap_or(false)
}

/// Terminate a PTY's foreground process group and shell cleanly on tab close / shutdown.
///
/// portable-pty's `Child::kill()` sends only SIGHUP to the shell, which daemons like `mysqld`,
/// `postgres`, `nginx`, and `php-fpm` interpret as reload and survive orphaned to launchd.
/// Reading `master.process_group_leader()` (`tcgetpgrp`) BEFORE killing the shell lets us
/// SIGTERM the foreground job's process group (and the shell's group), wait briefly for graceful
/// exit, and escalate to SIGKILL if anything refuses to exit.
fn terminate_pty_on_kill(
    master: &dyn portable_pty::MasterPty,
    child: &mut Box<dyn portable_pty::Child + Send + Sync>,
    grace: Duration,
) {
    #[cfg(unix)]
    {
        let shell_pid = child.process_id();
        let shell_pgid = shell_pid.and_then(|p| i32::try_from(p).ok()).filter(|&p| is_safe_signal_target(p));
        let fg_pgid = master
            .process_group_leader()
            .filter(|&pg| is_safe_signal_target(pg) && Some(pg) != shell_pgid);

        if let Some(pg) = fg_pgid {
            signal_pgid(pg, libc::SIGTERM);
        }
        if let Some(spg) = shell_pgid {
            // Non-interactive children still in the shell's group receive SIGTERM; interactive
            // zsh/bash ignore SIGTERM per POSIX and exit cleanly (flushing history / EXIT traps)
            // on SIGHUP without stalling the grace window or requiring SIGKILL.
            signal_pgid(spg, libc::SIGTERM);
            signal_pgid(spg, libc::SIGHUP);
        }

        let deadline = std::time::Instant::now() + grace;
        let mut child_reaped = matches!(child.try_wait(), Ok(Some(_)));
        while std::time::Instant::now() < deadline {
            if !child_reaped && matches!(child.try_wait(), Ok(Some(_))) {
                child_reaped = true;
            }
            let fg_gone = fg_pgid.map_or(true, |pg| !process_group_alive(pg));
            if child_reaped && fg_gone {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        if let Some(pg) = fg_pgid {
            if process_group_alive(pg) {
                signal_pgid(pg, libc::SIGKILL);
            }
        }
        if !child_reaped {
            if let Some(spg) = shell_pgid {
                signal_pgid(spg, libc::SIGKILL);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (master, grace);
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Gracefully stop every running stack service BEFORE tearing down PTYs on app quit.
///
/// Mirrors the Stop button (Ctrl-C → SIGTERM to foreground process group / recorded pid →
/// SIGKILL) across all running services in parallel, bounded by a capped total wait (~3.5 s)
/// so shutdown never hangs while still giving `mysqld`/`postgres`/`nginx`/`php-fpm` time to
/// flush and release their ports cleanly. Returns immediately (0 ms) when no services are up.
pub fn stop_services_for_shutdown(state: &Arc<AppState>) {
    let mut targets: Vec<(Option<String>, Option<u32>)> = Vec::new();
    let mut seen_ptys: std::collections::HashSet<String> = std::collections::HashSet::new();

    {
        let runtime = state.stack_runtime.read();
        for row in runtime.values() {
            if !matches!(row.status.as_str(), "starting" | "running" | "ready") {
                continue;
            }
            if let Some(pty_id) = &row.pty_id {
                seen_ptys.insert(pty_id.clone());
            }
            if row.pty_id.is_some() || row.pid.is_some() {
                targets.push((row.pty_id.clone(), row.pid));
            }
        }
    }
    // Acquire and drop each lock independently so shutdown can never invert lock order with
    // `spawn_pty` (`tab_pty_map` → `pty_registry`) or any other reader/writer.
    let service_tab_ids: Vec<String> = {
        let app_data = state.app_data.read();
        app_data
            .windows
            .iter()
            .flat_map(|w| &w.workspaces)
            .flat_map(|ws| &ws.panes)
            .flat_map(|p| &p.tabs)
            .filter(|tab| tab.service_id.is_some())
            .map(|tab| tab.id.clone())
            .collect()
    };
    let candidate_ptys: Vec<String> = {
        let tab_map = state.tab_pty_map.read();
        service_tab_ids
            .iter()
            .filter_map(|tab_id| tab_map.get(tab_id).cloned())
            .collect()
    };
    {
        let pty_reg = state.pty_registry.read();
        for pty_id in candidate_ptys {
            if pty_reg.contains_key(&pty_id) && seen_ptys.insert(pty_id.clone()) {
                targets.push((Some(pty_id), None));
            }
        }
    }

    if targets.is_empty() {
        return;
    }

    #[cfg(unix)]
    {
        force_invalidate_ps_snapshot();
        let rows = ps_rows_snapshot();
        struct ShutdownTarget {
            pty_id: Option<String>,
            fg_pgid: Option<i32>,
            rec_pid: Option<u32>,
            rec_pgid: Option<i32>,
            rec_in_fg_pgid: bool,
        }
        let mut live: Vec<ShutdownTarget> = Vec::new();
        for (pty_id, recorded_pid) in targets {
            let shell_pid = pty_id.as_deref().and_then(|id| pty_child_pid_of(state, id));
            let fg_pgid = shell_pid.and_then(|sp| {
                rows.as_ref()?.iter().find(|r| r.pid == sp).and_then(|r| {
                    (r.tpgid > 1 && (r.tpgid as u32) != r.pgid && is_safe_signal_target(r.tpgid))
                        .then_some(r.tpgid)
                })
            });
            let rec_pid = recorded_pid.filter(|&p| {
                let ok_id = i32::try_from(p).ok().is_some_and(is_safe_signal_target);
                let not_shell = Some(p) != shell_pid;
                let not_maiterm = rows
                    .as_ref()
                    .and_then(|rs| rs.iter().find(|r| r.pid == p))
                    .map_or(true, |r| !is_maiterm_command(&r.cmd));
                ok_id && not_shell && not_maiterm && shell_pid_alive(p)
            });
            let rec_row_pgid = rec_pid.and_then(|p| {
                rows.as_ref()?
                    .iter()
                    .find(|r| r.pid == p)
                    .and_then(|r| i32::try_from(r.pgid).ok())
            });
            let rec_in_fg_pgid = fg_pgid.is_some() && rec_row_pgid == fg_pgid;
            let rec_pgid = rec_pid.and_then(|p| {
                rows.as_ref()?.iter().find(|r| r.pid == p).and_then(|r| {
                    (r.pgid == p && Some(r.pgid) != shell_pid)
                        .then(|| i32::try_from(r.pgid).ok())
                        .flatten()
                        .filter(|&pg| is_safe_signal_target(pg))
                })
            });
            if fg_pgid.is_some() || rec_pid.is_some() {
                live.push(ShutdownTarget {
                    pty_id,
                    fg_pgid,
                    rec_pid,
                    rec_pgid,
                    rec_in_fg_pgid,
                });
            }
        }
        if live.is_empty() {
            return;
        }

        let target_alive = |t: &ShutdownTarget| -> bool {
            t.fg_pgid.is_some_and(process_group_alive)
                || t.rec_pid.is_some_and(shell_pid_alive)
                || t.rec_pgid.is_some_and(process_group_alive)
        };
        let signal_target = |t: &ShutdownTarget, sig: i32| -> bool {
            let mut sent = false;
            if let Some(pg) = t.fg_pgid {
                sent |= signal_pgid(pg, sig);
            }
            match t.rec_pgid {
                Some(pg) if Some(pg) != t.fg_pgid => {
                    sent |= signal_pgid(pg, sig);
                }
                Some(_) => {
                    // Same process group as fg_pgid — already signalled above.
                }
                None => {
                    if let Some(pid) = t.rec_pid {
                        if !t.rec_in_fg_pgid {
                            sent |= signal_pid(pid, sig);
                        }
                    }
                }
            }
            sent
        };
        let wait_indices_gone = |indices: &[usize], budget: Duration| {
            let deadline = std::time::Instant::now() + budget;
            while std::time::Instant::now() < deadline {
                if !indices.iter().any(|&i| target_alive(&live[i])) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        };

        log::info!("shutdown: stopping {} running stack service(s)", live.len());

        // Phase 1: Ctrl-C to every service PTY with a live foreground job. Only wait on those
        // targets so adopted (non-PTY) services don't stall Phase 1 before Phase 2 signals them.
        let mut ctrl_c_targets: Vec<usize> = Vec::new();
        for (i, t) in live.iter().enumerate() {
            if let (Some(pty_id), Some(_)) = (&t.pty_id, t.fg_pgid) {
                if write_pty(state, pty_id, b"\x03").is_ok() {
                    ctrl_c_targets.push(i);
                }
            }
        }
        if !ctrl_c_targets.is_empty() {
            wait_indices_gone(&ctrl_c_targets, Duration::from_millis(1500));
        }

        // Phase 2: SIGTERM to any service foreground group / recorded pid still running.
        let mut term_targets: Vec<usize> = Vec::new();
        for (i, t) in live.iter().enumerate() {
            if !target_alive(t) {
                continue;
            }
            if signal_target(t, libc::SIGTERM) {
                term_targets.push(i);
            }
        }
        if !term_targets.is_empty() {
            wait_indices_gone(&term_targets, Duration::from_millis(2000));
        }

        // Phase 3: SIGKILL anything still holding on past the capped shutdown budget.
        for t in &live {
            if !target_alive(t) {
                continue;
            }
            log::warn!(
                "shutdown: service still alive after grace window (fg_pgid={:?}, pid={:?}) — sending SIGKILL",
                t.fg_pgid,
                t.rec_pid
            );
            signal_target(t, libc::SIGKILL);
        }
    }

    #[cfg(not(unix))]
    {
        let mut adopted_pids: Vec<u32> = Vec::new();
        for (pty_id, pid) in &targets {
            if let Some(id) = pty_id {
                let _ = write_pty(state, id, b"\x03");
                if let Some(p) = pid {
                    let _ = kill_pty_foreground_job(state, id, *p, false);
                }
            } else if let Some(p) = pid {
                if *p > 1 && *p != std::process::id() {
                    adopted_pids.push(*p);
                }
            }
        }
        if !adopted_pids.is_empty() {
            use sysinfo::{Pid, ProcessesToUpdate, System};
            let mut sys = System::new();
            let pids: Vec<Pid> = adopted_pids.iter().map(|&p| Pid::from_u32(p)).collect();
            sys.refresh_processes(ProcessesToUpdate::Some(&pids), true);
            for pid in &pids {
                if let Some(proc) = sys.process(*pid) {
                    let _ = proc.kill_with(sysinfo::Signal::Term).unwrap_or_else(|| proc.kill());
                }
            }
        }
    }
}

/// Kill every remaining PTY on shutdown and wait briefly for foreground process groups to exit
/// before `app.exit(0)` terminates maiTerm (otherwise async `PtyCommand::Kill` threads can be
/// cut short mid-grace-window, leaving SIGHUP-ignoring children orphaned).
pub fn kill_all_ptys_for_shutdown(state: &Arc<AppState>) {
    let entries: Vec<(String, Option<u32>)> = state
        .pty_registry
        .read()
        .iter()
        .map(|(id, h)| (id.clone(), h.child_pid))
        .collect();
    if entries.is_empty() {
        return;
    }

    #[cfg(unix)]
    let (fg_pgids, shell_pids): (Vec<i32>, Vec<u32>) = {
        force_invalidate_ps_snapshot();
        let rows = ps_rows_snapshot();
        let mut fg = Vec::new();
        let mut shells = Vec::new();
        for (_, child_pid) in &entries {
            let Some(sp) = *child_pid else { continue };
            if i32::try_from(sp).ok().is_some_and(is_safe_signal_target) {
                shells.push(sp);
            }
            if let Some(rs) = &rows {
                if let Some(r) = rs.iter().find(|r| r.pid == sp) {
                    if r.tpgid > 1
                        && (r.tpgid as u32) != r.pgid
                        && is_safe_signal_target(r.tpgid)
                        && !fg.contains(&r.tpgid)
                    {
                        fg.push(r.tpgid);
                    }
                }
            }
        }
        (fg, shells)
    };

    #[cfg(unix)]
    for &pg in &fg_pgids {
        signal_pgid(pg, libc::SIGTERM);
    }

    for (id, _) in &entries {
        let _ = kill_pty(state, id);
    }

    #[cfg(unix)]
    {
        if fg_pgids.is_empty() && shell_pids.is_empty() {
            return;
        }
        let deadline = std::time::Instant::now() + Duration::from_millis(600);
        while std::time::Instant::now() < deadline {
            let any_fg = fg_pgids.iter().any(|&pg| process_group_alive(pg));
            let any_shell = shell_pids.iter().any(|&sp| shell_pid_alive(sp));
            if !any_fg && !any_shell {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        for &pg in &fg_pgids {
            if process_group_alive(pg) {
                signal_pgid(pg, libc::SIGKILL);
            }
        }
        for &sp in &shell_pids {
            if shell_pid_alive(sp) {
                if let Ok(spg) = i32::try_from(sp) {
                    signal_pgid(spg, libc::SIGKILL);
                }
            }
        }
    }
}

/// Determine whether a port listener `listener_pid` belongs to a live maiTerm process across ALL
/// windows — either a live Stack service copy (returning `(true, Some(copy_key))`) or another live
/// maiTerm terminal tab (returning `(true, None)`). Walks the full ancestor chain so wrapped
/// services (`npm run dev` → `sh` → `node`, `mysqld_safe` → `mysqld`, etc.) are attributed to
/// their owning copy instead of being misclassified as an orphaned leftover.
pub fn listener_maiterm_owner(state: &AppState, listener_pid: u32) -> (bool, Option<String>) {
    if listener_pid <= 1 {
        return (false, None);
    }

    let mut service_roots: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
    let mut service_shells: std::collections::HashMap<u32, String> = std::collections::HashMap::new();

    // Acquire and drop each lock independently so we never nest `pty_registry` with `tab_pty_map`
    // (which would invert lock order against `spawn_pty`'s `tab_pty_map` → `pty_registry`).
    let (pty_shells, all_pty_shells): (
        std::collections::HashMap<String, u32>,
        std::collections::HashSet<u32>,
    ) = {
        let pty_reg = state.pty_registry.read();
        let map: std::collections::HashMap<String, u32> = pty_reg
            .iter()
            .filter_map(|(id, h)| h.child_pid.map(|pid| (id.clone(), pid)))
            .collect();
        let set: std::collections::HashSet<u32> = map.values().copied().collect();
        (map, set)
    };
    {
        let runtime = state.stack_runtime.read();
        for (copy_key, row) in runtime.iter() {
            if !matches!(row.status.as_str(), "starting" | "running" | "ready") {
                continue;
            }
            if let Some(pid) = row.pid {
                if pid > 1 {
                    service_roots.insert(pid, copy_key.clone());
                }
            }
            if let Some(pty_id) = &row.pty_id {
                if let Some(&sp) = pty_shells.get(pty_id) {
                    service_roots.entry(sp).or_insert_with(|| copy_key.clone());
                    service_shells.entry(sp).or_insert_with(|| copy_key.clone());
                }
            }
        }
    }
    let service_tabs: Vec<(String, String)> = {
        let app_data = state.app_data.read();
        app_data
            .windows
            .iter()
            .flat_map(|w| &w.workspaces)
            .flat_map(|ws| &ws.panes)
            .flat_map(|p| &p.tabs)
            .filter_map(|tab| {
                let service_id = tab.service_id.as_deref()?;
                let ck = crate::stack::copy_key(service_id, tab.service_target.as_deref().unwrap_or(""));
                Some((tab.id.clone(), ck))
            })
            .collect()
    };
    {
        let tab_map = state.tab_pty_map.read();
        for (tab_id, ck) in service_tabs {
            let Some(pty_id) = tab_map.get(&tab_id) else {
                continue;
            };
            if let Some(&sp) = pty_shells.get(pty_id) {
                service_roots.entry(sp).or_insert_with(|| ck.clone());
                service_shells.entry(sp).or_insert(ck);
            }
        }
    }

    if let Some(ck) = service_roots.get(&listener_pid) {
        return (true, Some(ck.clone()));
    }
    if all_pty_shells.contains(&listener_pid) {
        return (true, None);
    }

    #[cfg(unix)]
    {
        // Fast kernel ancestor/pgid lookup (works with zero `ps` spawns on macOS/Linux).
        let mut by_pid: std::collections::HashMap<u32, (u32, u32)> = std::collections::HashMap::new();
        let mut service_tpgids: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
        let mut all_live_tpgids: std::collections::HashSet<u32> = std::collections::HashSet::new();
        if let Some(rows) = ps_rows_snapshot() {
            for r in rows.iter() {
                by_pid.insert(r.pid, (r.ppid, r.pgid));
                if r.tpgid > 1 && (r.tpgid as u32) != r.pgid {
                    if let Some(ck) = service_shells.get(&r.pid) {
                        service_tpgids.entry(r.tpgid as u32).or_insert_with(|| ck.clone());
                    }
                    if all_pty_shells.contains(&r.pid) {
                        all_live_tpgids.insert(r.tpgid as u32);
                    }
                }
            }
        }
        let info_of = |p: u32| -> Option<(u32, u32)> {
            pid_ppid_and_pgid(p).or_else(|| by_pid.get(&p).copied())
        };
        // Check process-group match first (handles daemons in a live service's or ordinary tab's
        // foreground pgid whose direct parent already exited / reparented to init).
        if let Some((_, pgid)) = info_of(listener_pid) {
            if let Some(ck) = service_roots.get(&pgid).or_else(|| service_tpgids.get(&pgid)) {
                return (true, Some(ck.clone()));
            }
            if all_live_tpgids.contains(&pgid) {
                return (true, None);
            }
        }
        let mut cur = listener_pid;
        let mut visited = std::collections::HashSet::new();
        for _ in 0..64 {
            if !visited.insert(cur) {
                break;
            }
            let Some((ppid, _)) = info_of(cur) else {
                break;
            };
            if ppid <= 1 {
                break;
            }
            if let Some(ck) = service_roots.get(&ppid) {
                return (true, Some(ck.clone()));
            }
            if all_pty_shells.contains(&ppid) {
                return (true, None);
            }
            cur = ppid;
        }
        (false, None)
    }

    #[cfg(not(unix))]
    {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        let mut sys = System::new();
        sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
        let mut cur = Pid::from_u32(listener_pid);
        let mut visited = std::collections::HashSet::new();
        for _ in 0..64 {
            if !visited.insert(cur.as_u32()) {
                break;
            }
            let Some(proc) = sys.process(cur) else {
                break;
            };
            let Some(parent) = proc.parent() else {
                break;
            };
            let ppid = parent.as_u32();
            if ppid <= 1 {
                break;
            }
            if let Some(ck) = service_roots.get(&ppid) {
                return (true, Some(ck.clone()));
            }
            if all_pty_shells.contains(&ppid) {
                return (true, None);
            }
            cur = parent;
        }
        (false, None)
    }
}

/// True when `pid` is a live maiTerm PTY shell or any descendant running inside a live maiTerm
/// PTY tab. Used as a safety guard in `stack_stop_leftover` so stopping a "leftover" can never
/// kill a process actively managed by a live terminal tab (adopted leftovers have no PTY and
/// therefore return `false`).
pub fn is_descendant_of_live_pty(state: &AppState, pid: u32) -> bool {
    if pid <= 1 {
        return false;
    }
    let all_pty_shells: std::collections::HashSet<u32> = state
        .pty_registry
        .read()
        .values()
        .filter_map(|h| h.child_pid)
        .collect();
    if all_pty_shells.is_empty() {
        return false;
    }
    if all_pty_shells.contains(&pid) {
        return true;
    }

    #[cfg(unix)]
    {
        let mut by_pid: std::collections::HashMap<u32, (u32, u32)> = std::collections::HashMap::new();
        let mut live_tpgids: std::collections::HashSet<u32> = std::collections::HashSet::new();
        if let Some(rows) = ps_rows_snapshot() {
            for r in rows.iter() {
                by_pid.insert(r.pid, (r.ppid, r.pgid));
                if all_pty_shells.contains(&r.pid) && r.tpgid > 1 && (r.tpgid as u32) != r.pgid {
                    live_tpgids.insert(r.tpgid as u32);
                }
            }
        }
        let info_of = |p: u32| -> Option<(u32, u32)> {
            pid_ppid_and_pgid(p).or_else(|| by_pid.get(&p).copied())
        };
        if let Some((_, pgid)) = info_of(pid) {
            if live_tpgids.contains(&pgid) {
                return true;
            }
        }
        let mut cur = pid;
        let mut visited = std::collections::HashSet::new();
        for _ in 0..64 {
            if !visited.insert(cur) {
                break;
            }
            let Some((ppid, _)) = info_of(cur) else {
                break;
            };
            if ppid <= 1 {
                break;
            }
            if all_pty_shells.contains(&ppid) {
                return true;
            }
            cur = ppid;
        }
        false
    }

    #[cfg(not(unix))]
    {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        let mut sys = System::new();
        sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
        let mut cur = Pid::from_u32(pid);
        let mut visited = std::collections::HashSet::new();
        for _ in 0..64 {
            if !visited.insert(cur.as_u32()) {
                break;
            }
            let Some(proc) = sys.process(cur) else {
                break;
            };
            let Some(parent) = proc.parent() else {
                break;
            };
            let ppid = parent.as_u32();
            if ppid <= 1 {
                break;
            }
            if all_pty_shells.contains(&ppid) {
                return true;
            }
            cur = parent;
        }
        false
    }
}

/// Passive non-connecting liveness check for an adopted process PID (no TCP connect, so it never
/// triggers MySQL `max_connect_errors` or Postgres `incomplete startup packet` warnings).
pub fn is_pid_alive(pid: u32) -> bool {
    pid > 1 && shell_pid_alive(pid)
}

pub fn kill_pty(state: &Arc<AppState>, pty_id: &str) -> Result<(), String> {
    let mut registry = state.pty_registry.write();

    if let Some(handle) = registry.remove(pty_id) {
        let _ = handle.sender.send(PtyCommand::Kill);
    }

    // Clean up terminal registry
    state.terminal_registry.write().remove(pty_id);

    // Drop any resize still waiting on the debounce
    state.pending_resizes.write().remove(pty_id);
    state.fixed_size_ptys.write().remove(pty_id);

    // Clean up tab → pty mapping (reverse lookup)
    {
        let mut tab_map = state.tab_pty_map.write();
        tab_map.retain(|_, v| v != pty_id);
    }

    Ok(())
}

/// Info returned when querying a PTY for split cloning
#[derive(serde::Serialize, Clone)]
pub struct PtyInfo {
    pub cwd: Option<String>,
    /// The foreground ssh's command line as shell words (`util::ssh_words`).
    pub foreground_command: Option<String>,
    /// `foreground_command` came from `ps`, not argv: a word with a space in it may be split.
    pub foreground_lossy: bool,
}

/// IDs of all PTYs currently alive in the registry. Used on startup to tell a
/// window reload (backend process still running, PTYs alive → reattach) apart
/// from a full app restart (fresh process, registry empty → respawn).
pub fn list_live_ptys(state: &Arc<AppState>) -> Vec<String> {
    state.pty_registry.read().keys().cloned().collect()
}

/// True while `pid` is still a live (non-zombie) process. Closes the up-to-100 ms window
/// between a shell exiting on its own and the writer thread polling `child.try_wait()` and
/// removing the PTY from `pty_registry`: a zombie shell still sits in the registry, so without
/// checking process state, an off-thread probe in that window would see no foreground ssh and
/// answer "local shell, no ssh", letting the autosave tick overwrite the tab's saved ssh command.
#[cfg(target_os = "macos")]
fn shell_pid_alive(pid: u32) -> bool {
    // XNU `<sys/proc.h>`: `SZOMB = 5` (exited, awaiting `waitpid`).
    const SZOMB: u32 = 5;
    bsd_info(pid).is_some_and(|info| info.pbi_status != SZOMB)
}

#[cfg(target_os = "linux")]
fn shell_pid_alive(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    // Process state is the first token after the last ')' (comm can contain spaces/parens).
    let Some(rest) = stat.rsplit_once(')').map(|(_, r)| r.trim_start()) else {
        return false;
    };
    !matches!(rest.as_bytes().first(), None | Some(b'Z') | Some(b'X') | Some(b'x'))
}

#[cfg(windows)]
fn shell_pid_alive(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
        true,
        ProcessRefreshKind::nothing(),
    );
    sys.process(Pid::from_u32(pid)).is_some()
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn shell_pid_alive(pid: u32) -> bool {
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// True when `pty_id` is still registered with `pid` AND that shell process has not exited.
/// Checked AFTER off-thread process scans (`get_pty_info`, `get_pty_foreground`,
/// `get_pty_foreground_job`, `get_pty_foreground_ssh`, `get_agent_liveness`) so a lookup that
/// straddles `kill_pty`, a PTY replacement, or a self-exited shell fails cleanly instead of
/// reporting "at a local prompt, no ssh".
fn pty_still_alive(state: &AppState, pty_id: &str, pid: u32) -> bool {
    let registered = state
        .pty_registry
        .read()
        .get(pty_id)
        .is_some_and(|h| h.child_pid == Some(pid));
    registered && shell_pid_alive(pid)
}

pub fn get_pty_info(state: &Arc<AppState>, pty_id: &str) -> Result<PtyInfo, String> {
    let registry = state.pty_registry.read();
    let handle = registry.get(pty_id).ok_or("PTY not found")?;
    let pid = handle.child_pid.ok_or("No child PID")?;

    drop(registry);

    let cwd = get_cwd_for_pid(pid);
    let (foreground_command, foreground_lossy) = match foreground_ssh_command(pid) {
        Some((cmd, lossy)) => (Some(cmd), lossy),
        None => (None, false),
    };

    // The probes above ran without the registry lock, and this runs off the main thread, so a
    // `kill_pty`, a `spawn_pty` replace, or a self-exited shell (still registered for up to
    // 100 ms until the writer thread's `try_wait` poll) can land before/during the sweep. The
    // sweep then finds no ssh and would answer "at a local prompt, no ssh" for a terminal that
    // was an ssh session a moment ago; the autosave tick writes that over the tab's saved ssh
    // command. Verify both registry ownership and live (non-zombie) shell state before returning.
    if !pty_still_alive(state, pty_id, pid) {
        return Err("PTY not found".to_string());
    }
    note_live_ssh(state, pty_id, &foreground_command);

    Ok(PtyInfo { cwd, foreground_command, foreground_lossy })
}

/// Record an ssh a foreground probe saw holding this terminal (see `ssh_watch`). A probe
/// that sees none changes nothing: "at the prompt" is what a drop looks like.
///
/// Deliberately does NOT clear a recorded drop: probes can be served from a ps snapshot up to
/// 800ms old, which still shows the ssh that just died and would erase the drop recorded
/// after it. Nothing needs this path to clear it — a reconnect is a new command, and its B
/// does.
fn note_live_ssh(state: &AppState, pty_id: &str, foreground: &Option<String>) {
    let Some(cmd) = foreground else { return };
    let mut registry = state.terminal_registry.write();
    if let Some(handle) = registry.get_mut(pty_id) {
        handle.ssh.note(cmd);
    }
}

/// Foreground command only — skips the cwd lookup that `get_pty_info` also does.
/// Used on the SSH-bridge env-injection hot path, where the export races the
/// user's first keystrokes: the cwd is irrelevant there, so any extra work would
/// only widen that race.
///
/// `fresh` bypasses the `PROC_SNAPSHOT_TTL` cache. Pass it for any EDGE-triggered
/// ssh transition ("did an interactive ssh just come up / just exit in this tab?").
/// The cache exists for high-frequency POLLING (mesh liveness), where sub-second
/// staleness is invisible; on an edge it is actively wrong, and wrong in a way that
/// doesn't recover: a title event is the only detection opportunity, so answering it
/// from a snapshot taken up to 800ms ago — before the ssh existed — loses the bridge
/// for the whole session, until the user happens to redraw the prompt by typing.
pub fn get_pty_foreground(
    state: &AppState,
    pty_id: &str,
    fresh: bool,
) -> Result<Option<String>, String> {
    // Resolve the pid and DROP the registry lock before the (heavier) process sweep.
    let pid = {
        let registry = state.pty_registry.read();
        let handle = registry.get(pty_id).ok_or("PTY not found")?;
        handle.child_pid.ok_or("No child PID")?
    };
    #[cfg(unix)]
    {
        if fresh {
            invalidate_stale_ps_snapshot();
        }
    }
    #[cfg(not(unix))]
    {
        // No-op on Windows: that path reads the separate sysinfo `proc_tree_snapshot`
        // cache, which has no invalidation hook — so the stale-edge bug this flag
        // exists to fix is still possible there. Unix is the only platform where the
        // SSH bridge runs, so this is knowingly left alone rather than half-fixed.
        let _ = fresh;
    }
    let foreground = get_foreground_command(pid);
    if !pty_still_alive(state, pty_id, pid) {
        return Err("PTY not found".to_string());
    }
    note_live_ssh(state, pty_id, &foreground);
    Ok(foreground)
}

/// The ssh/mosh process holding this PTY's terminal — its pid and full command line — if one
/// does. maiLink §14 binds a remote-account record to exactly one such process: the command line
/// is how it recognises the ssh maiTerm typed (it names the tab's handoff file), and the pid is
/// how a LATER ssh in the same shell is told apart. `fresh` bypasses the snapshot cache, for the
/// one edge that binds. Unix only; elsewhere `None`, which leaves every remote record unbound —
/// read as unknown, never guessed.
pub fn get_pty_foreground_ssh(state: &AppState, pty_id: &str, fresh: bool) -> Option<(u32, String)> {
    let pid = {
        let registry = state.pty_registry.read();
        registry.get(pty_id)?.child_pid?
    };
    let ssh = foreground_ssh(pid, fresh);
    if !pty_still_alive(state, pty_id, pid) {
        return None;
    }
    ssh
}

#[cfg(unix)]
fn foreground_ssh(shell_pid: u32, fresh: bool) -> Option<(u32, String)> {
    if fresh {
        invalidate_stale_ps_snapshot();
    }
    foreground_ssh_in(&ps_rows_snapshot()?, shell_pid)
}

#[cfg(unix)]
fn foreground_ssh_in(rows: &[PsRow], shell_pid: u32) -> Option<(u32, String)> {
    let shell_row = rows.iter().find(|r| r.pid == shell_pid)?;
    if shell_row.tpgid <= 0 || (shell_row.tpgid as u32) == shell_row.pgid {
        return None;
    }
    let leader = rows.iter().find(|r| r.pid == shell_row.tpgid as u32)?;
    is_ssh_command(&leader.cmd).then(|| (leader.pid, ssh_command_line(leader).0))
}

/// `foreground_ssh_in`, asked of the kernel about this one shell instead of read out of a full
/// `ps` sweep (140 ms for 2500 processes on an idle Mac, against microseconds). `Err` when the
/// foreground job's argv can't be read, where only the sweep's line can answer.
#[cfg(target_os = "macos")]
fn foreground_ssh_direct(shell_pid: u32) -> Result<Option<(u32, String)>, ()> {
    let Some(shell) = bsd_info(shell_pid) else { return Ok(None) };
    if (shell.e_tpgid as i32) <= 0 || shell.e_tpgid == shell.pbi_pgid {
        return Ok(None);
    }
    let argv = crate::util::proc_argv::argv(shell.e_tpgid).ok_or(())?;
    Ok(is_ssh_command(&argv.join(" ")).then(|| (shell.e_tpgid, crate::util::ssh_words::join(&argv))))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn foreground_ssh_direct(_shell_pid: u32) -> Result<Option<(u32, String)>, ()> {
    Err(())
}

/// The foreground-ssh question asked of MANY tabs at once, for a poll over the whole roster.
///
/// Asks the kernel per tab where it can (`foreground_ssh_direct`); what that can't answer comes
/// from one `ps` sweep held for the pass, so a pass outlasting `PROC_SNAPSHOT_TTL` on a busy
/// machine never runs a second. Make one per pass and drop it: the sweep never refreshes.
#[derive(Default)]
pub struct ForegroundPass {
    #[cfg(unix)]
    sweep: std::cell::OnceCell<Option<PsSweep>>,
}

impl ForegroundPass {
    /// `(foreground is ssh, its pid and command line when readable)`: what `get_pty_foreground`
    /// and `get_pty_foreground_ssh` say for this PTY. Notes a live ssh as they do, except from a
    /// held sweep that has grown too old (`swept`).
    #[cfg(unix)]
    pub fn ssh(&self, state: &AppState, pty_id: &str) -> (bool, Option<(u32, String)>) {
        let Some(pid) = state.pty_registry.read().get(pty_id).and_then(|h| h.child_pid) else {
            return (false, None);
        };
        let (ssh, seen_now) = match foreground_ssh_direct(pid) {
            Ok(ssh) => (ssh, true),
            Err(()) => self.swept(pid),
        };
        if ssh.is_none() || !pty_still_alive(state, pty_id, pid) {
            return (false, None);
        }
        if seen_now {
            note_live_ssh(state, pty_id, &ssh.as_ref().map(|(_, cmd)| cmd.clone()));
        }
        (true, ssh)
    }

    /// The held sweep's answer, and whether the sweep is still young enough to be noted as a
    /// live ssh. `ssh_watch::STALE_SIGHTING` outlasts a probe up to `PROC_SNAPSHOT_TTL` old and
    /// no older: an ssh logged out of during a long pass, noted from this sweep afterwards,
    /// would be on record as live and could be reconnected to unattended.
    #[cfg(unix)]
    fn swept(&self, shell_pid: u32) -> (Option<(u32, String)>, bool) {
        let Some((taken, rows)) = self.sweep.get_or_init(ps_snapshot).as_ref() else {
            return (None, false);
        };
        (foreground_ssh_in(rows, shell_pid), taken.elapsed() < PROC_SNAPSHOT_TTL)
    }

    /// No pid to give (`foreground_ssh`), and the sysinfo tree walk keeps its own cache.
    #[cfg(not(unix))]
    pub fn ssh(&self, state: &AppState, pty_id: &str) -> (bool, Option<(u32, String)>) {
        (get_pty_foreground(state, pty_id, false).ok().flatten().is_some(), None)
    }
}

#[cfg(not(unix))]
fn foreground_ssh(_shell_pid: u32, _fresh: bool) -> Option<(u32, String)> {
    None
}

/// What holds a PTY's terminal right now — the pre-write guard for the stack store
/// (docs/stack.md §4). `get_foreground_command` answers only "is it ssh?"; a service
/// tab needs "is the shell at its prompt?" (safe to type a start) and "is the job I
/// started still the one in front?" (safe to send it ^C), and neither can be read off
/// `Some`/`None` there.
#[derive(serde::Serialize, Clone, Debug)]
pub struct PtyForeground {
    /// `Some(true)`: the shell is the tty's foreground process group — anything typed is
    /// a command. `Some(false)`: another job owns the terminal. `None`: cannot tell (no
    /// controlling tty, no snapshot row, or a platform without the signal) — callers must
    /// not read that as either answer.
    pub shell_at_prompt: Option<bool>,
    /// Basename of the foreground job leader's executable ("node", "npm", "ssh"). `None`
    /// at the prompt or when unknown.
    pub executable: Option<String>,
    /// That leader's full command line.
    pub command: Option<String>,
    /// That leader's pid. The stack store records it right after a start and compares
    /// before a stop — pid equality is the guard, not the executable name, since `npm
    /// run dev` may front as `npm`, `node`, or `sh` depending on the script.
    pub pid: Option<u32>,
}

impl PtyForeground {
    fn unknown() -> Self {
        Self { shell_at_prompt: None, executable: None, command: None, pid: None }
    }
    fn at_prompt() -> Self {
        Self { shell_at_prompt: Some(true), executable: None, command: None, pid: None }
    }
}

/// First token of a `ps` command line reduced to its basename, with the login-shell
/// dash stripped ("-zsh" → "zsh").
fn exe_basename(cmd: &str) -> Option<String> {
    let first = cmd.split_whitespace().next()?;
    let base = std::path::Path::new(first)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(first);
    Some(base.trim_start_matches('-').to_string())
}

/// Same tty-foreground-pgid rule as `get_foreground_command`, minus the ssh filter.
#[cfg(unix)]
fn foreground_job(shell_pid: u32) -> PtyForeground {
    let Some(rows) = ps_rows_snapshot() else { return PtyForeground::unknown() };
    let Some(shell_row) = rows.iter().find(|r| r.pid == shell_pid) else {
        return PtyForeground::unknown();
    };
    if shell_row.tpgid <= 0 {
        return PtyForeground::unknown();
    }
    let tpgid = shell_row.tpgid as u32;
    if tpgid == shell_row.pgid {
        return PtyForeground::at_prompt();
    }
    match rows.iter().find(|r| r.pid == tpgid) {
        Some(leader) => PtyForeground {
            shell_at_prompt: Some(false),
            executable: exe_basename(&leader.cmd),
            command: Some(leader.cmd.clone()),
            pid: Some(leader.pid),
        },
        // The pgid leader already exited but the group still holds the tty (a pipeline
        // whose first stage finished). Not at the prompt; nothing to name.
        None => PtyForeground { shell_at_prompt: Some(false), executable: None, command: None, pid: Some(tpgid) },
    }
}

/// No tty process groups to read on Windows: approximate with the deepest first-child
/// chain under the shell, the same walk `get_foreground_command` uses there. "No
/// children" is the best available reading of "at the prompt".
#[cfg(not(unix))]
fn foreground_job(shell_pid: u32) -> PtyForeground {
    let rows = proc_tree_snapshot();
    let mut children: std::collections::HashMap<u32, Vec<&ProcTreeRow>> = std::collections::HashMap::new();
    for row in rows.iter() {
        if let Some(ppid) = row.ppid {
            children.entry(ppid).or_default().push(row);
        }
    }
    if !rows.iter().any(|r| r.pid == shell_pid) {
        return PtyForeground::unknown();
    }
    let mut current = shell_pid;
    let mut deepest: Option<&ProcTreeRow> = None;
    while let Some(kid) = children.get(&current).and_then(|k| k.first()) {
        deepest = Some(kid);
        current = kid.pid;
    }
    match deepest {
        None => PtyForeground::at_prompt(),
        Some(p) => PtyForeground {
            shell_at_prompt: Some(false),
            executable: Some(if p.argv0.is_empty() { p.name.clone() } else { p.argv0.clone() }),
            command: None,
            pid: Some(p.pid),
        },
    }
}

/// The foreground job of a PTY's shell. `fresh` has the same meaning as on
/// `get_pty_foreground`: every stack write is an EDGE (the store is about to type into
/// the terminal because of something that just happened), so callers pass `true` and
/// the 50ms `FRESH_SNAPSHOT_MAX_AGE` floor keeps a burst of checks to one sweep.
pub fn get_pty_foreground_job(
    state: &Arc<AppState>,
    pty_id: &str,
    fresh: bool,
) -> Result<PtyForeground, String> {
    let pid = {
        let registry = state.pty_registry.read();
        let handle = registry.get(pty_id).ok_or("PTY not found")?;
        handle.child_pid.ok_or("No child PID")?
    };
    #[cfg(unix)]
    {
        if fresh {
            invalidate_stale_ps_snapshot();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = fresh;
    }
    let fg = foreground_job(pid);
    if !pty_still_alive(state, pty_id, pid) {
        return Err("PTY not found".to_string());
    }
    Ok(fg)
}

/// Kill a PTY's foreground job — but only if it is still the job the caller thinks it is.
/// `pid` is what `get_pty_foreground_job` reported when the stack store started the
/// service; a fresh sweep must still name it as the tty's foreground leader, or the
/// process the user replaced it with would be the one to die. `force` escalates from
/// TERM to KILL. Returns whether a signal was sent.
pub fn kill_pty_foreground_job(
    state: &Arc<AppState>,
    pty_id: &str,
    pid: u32,
    force: bool,
) -> Result<bool, String> {
    let current = get_pty_foreground_job(state, pty_id, true)?;
    if current.pid != Some(pid) {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        let shell_pid = pty_child_pid_of(state, pty_id);
        let Ok(pid_i) = i32::try_from(pid) else { return Ok(false) };
        if !is_safe_signal_target(pid_i) || Some(pid) == shell_pid {
            return Ok(false);
        }
        let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
        // `current.pid` is `tpgid` (the foreground job's process group), so signalling `-pid`
        // delivers SIGTERM/SIGKILL to both wrapper shells and child daemons (`mysqld`, `node`, …).
        if signal_pgid(pid_i, sig) {
            return Ok(true);
        }
        Ok(signal_pid(pid, sig))
    }
    #[cfg(not(unix))]
    {
        use sysinfo::{Pid, ProcessesToUpdate, System};
        let mut sys = System::new();
        let target = Pid::from_u32(pid);
        sys.refresh_processes(ProcessesToUpdate::Some(&[target]), true);
        let Some(process) = sys.process(target) else { return Ok(false) };
        let sent = if force {
            process.kill()
        } else {
            process.kill_with(sysinfo::Signal::Term).unwrap_or_else(|| process.kill())
        };
        Ok(sent)
    }
}

/// Which agent CLIs to look for in a tab's process tree. Union of every runtime's
/// `agent_process_names` (see `state/agent_runtime.rs`) — kept as a small literal so
/// the readiness probe needn't know a tab's runtime up front.
const AGENT_PROCESS_NAMES: &[&str] = &["claude", "codex", "agy", "gemini"];

/// The shell pid backing a PTY, if it's still registered. The root for descendant walks
/// (agent liveness, background-shell discovery). Takes `&AppState` so callers holding a plain
/// reference (the maiLink handlers) don't need the `Arc`.
pub fn pty_child_pid_of(state: &AppState, pty_id: &str) -> Option<u32> {
    state.pty_registry.read().get(pty_id).and_then(|h| h.child_pid)
}

/// The background shells of every `claude` process under `shell_pid`, as `(pid, shell id)`: Claude
/// Code spawns each `run_in_background` Bash as its own direct child, with its output going to
/// `…/tasks/<shell id>.output`. Empty when no agent is running.
///
/// Asks the kernel about this tab's own processes where it can, and reads the cached `ps` sweep
/// only when it can't.
pub fn agent_background_shells(shell_pid: u32) -> Vec<(u32, String)> {
    background_children_by(shell_pid, direct_children)
        .or_else(|()| background_children_by(shell_pid, |pid| Ok(child_processes(pid))))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(pid, _)| Some((pid, background_shell_id(pid)?)))
        .collect()
}

/// Which background shell `pid` is, from the output file it holds open: its stdout, or for a
/// command that redirects itself (`{ …; } > log 2>&1`, a loop) the copy the shell keeps on a higher
/// descriptor to restore afterwards. Only one open for WRITING: a shell may be reading another's
/// output, and taking it for that one would have Stop kill it. A command that gives the file up
/// for good (`exec > log 2>&1`) can't be told and shows as ended; none of 1,136 background commands
/// did that (2026-12-24).
fn background_shell_id(pid: u32) -> Option<String> {
    crate::util::proc_fd::written(pid).into_iter().find_map(|path| {
        let in_tasks = path.parent()?.file_name()? == "tasks";
        let id = path.file_name()?.to_str()?.strip_suffix(".output")?;
        in_tasks.then(|| id.to_string())
    })
}

/// `(pid, command line)` for the wrapped children of every agent under `shell_pid`.
fn background_children_by(
    shell_pid: u32,
    children: impl Fn(u32) -> Result<Vec<(u32, String)>, ()>,
) -> Result<Vec<(u32, String)>, ()> {
    // Depth-limited walk: shell → (wrapper) → claude. Small and bounded.
    let mut frontier = vec![shell_pid];
    let mut agents: Vec<u32> = Vec::new();
    for _ in 0..4 {
        let mut next = Vec::new();
        for pid in frontier.drain(..) {
            for (child, cmd) in children(pid)? {
                if is_agent_command(&cmd) {
                    agents.push(child);
                } else {
                    next.push(child);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    let mut found = Vec::new();
    for agent in agents {
        found.extend(children(agent)?.into_iter().filter(|(_, cmd)| is_background_shell_command(cmd)));
    }
    Ok(found)
}

/// `child_processes`, asked of the kernel about this one parent instead of read out of a full
/// `ps` sweep. `Err` when a live child's argv can't be read: leaving it out would report a
/// running shell as ended.
#[cfg(target_os = "macos")]
fn direct_children(parent_pid: u32) -> Result<Vec<(u32, String)>, ()> {
    let mut children = Vec::new();
    for pid in child_pids(parent_pid)? {
        match crate::util::proc_argv::argv(pid) {
            Some(argv) => children.push((pid, argv.join(" "))),
            None if process_gone(pid) => {}
            None => return Err(()),
        }
    }
    Ok(children)
}

#[cfg(not(target_os = "macos"))]
fn direct_children(_parent_pid: u32) -> Result<Vec<(u32, String)>, ()> {
    Err(())
}

/// The pids whose parent is `parent_pid`, zombies included.
#[cfg(target_os = "macos")]
fn child_pids(parent_pid: u32) -> Result<Vec<u32>, ()> {
    // `<sys/proc_info.h>`; not in the libc crate.
    const PROC_PPID_ONLY: u32 = 6;
    let mut pids = vec![0 as libc::pid_t; 256];
    loop {
        let size = std::mem::size_of_val(pids.as_slice());
        // SAFETY: `pids` is `size` bytes long and the kernel writes at most `size` into it.
        let written = unsafe {
            libc::proc_listpids(PROC_PPID_ONLY, parent_pid, pids.as_mut_ptr().cast(), size as libc::c_int)
        };
        // Bytes, and 0 for an error too: a parent with no children and one that is gone both
        // have nothing running under them.
        let written = usize::try_from(written).map_err(|_| ())?;
        if written < size {
            pids.truncate(written / std::mem::size_of::<libc::pid_t>());
            return Ok(pids.into_iter().filter(|p| *p > 0).map(|p| p as u32).collect());
        }
        // Full, so there may be more.
        pids.resize(pids.len() * 2, 0);
    }
}

/// Exited, whether or not its parent has collected it yet. A process that is only unreadable
/// (one running as root, as `ps` and `sudo` do) is not gone.
#[cfg(target_os = "macos")]
fn process_gone(pid: u32) -> bool {
    if bsd_info(pid).is_some() {
        return !shell_pid_alive(pid);
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// Whether a child of `claude` is one of its BACKGROUND SHELLS rather than something else it
/// spawns, chiefly the stdio MCP servers it launched (`npm exec …-mcp`, `railway mcp`). Claude Code
/// wraps every Bash the same way, sourcing a shell snapshot, so that wrapper is the signature. The
/// agent's foreground commands pass too; `background_shell_id` says which shell each one is.
fn is_background_shell_command(cmd: &str) -> bool {
    cmd.contains("shell-snapshots/snapshot-")
}

/// Whether a lowercased process basename `actual` matches an expected agent CLI binary name
/// `expected`. Handles exact matches (`"agy"`) and in-place self-update renames (`"agy.<digits>.old"`)
/// so an auto-updated running `agy` binary is not falsely reaped as dormant.
fn proc_name_matches(actual: &str, expected: &str) -> bool {
    if actual == expected {
        return true;
    }
    if let Some(rest) = actual.strip_prefix(expected).and_then(|s| s.strip_prefix('.')) {
        if let Some(digits) = rest.strip_suffix(".old") {
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

/// Whether a command line is an agent CLI invocation (`claude`, `claude --resume …`). Matches on
/// the argv0 basename so a path-qualified launch counts, while a mention of "claude" inside some
/// other command's arguments does not.
fn is_agent_command(cmd: &str) -> bool {
    cmd.split_whitespace()
        .next()
        .map(|argv0| {
            let base = std::path::Path::new(argv0)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(argv0)
                .to_ascii_lowercase();
            AGENT_PROCESS_NAMES
                .iter()
                .any(|&expected| proc_name_matches(&base, expected))
        })
        .unwrap_or(false)
}

/// Millis-since-epoch of the last byte read from this PTY, or None if it has never produced
/// output (or isn't tracked). Lets a caller wait for a TUI repaint to finish instead of guessing
/// a delay — the reader thread stamps this on every chunk, ahead of any frame coalescing.
pub fn last_output_ms(state: &AppState, pty_id: &str) -> Option<u64> {
    use std::sync::atomic::Ordering;
    let stats = state.pty_stats.read();
    let ms = stats.get(pty_id)?.last_read_ms.load(Ordering::Relaxed);
    (ms > 0).then_some(ms)
}

/// Liveness signals for the mesh readiness check — see the `get_agent_liveness` command.
#[derive(serde::Serialize, Clone)]
pub struct AgentLiveness {
    pub agent_running: bool,
    pub ssh_foreground: bool,
}

pub fn get_agent_liveness(state: &Arc<AppState>, pty_id: &str) -> Result<AgentLiveness, String> {
    // Grab the child pid and drop the registry lock before the (heavier) process scan.
    let pid = {
        let registry = state.pty_registry.read();
        let handle = registry.get(pty_id).ok_or("PTY not found")?;
        handle.child_pid.ok_or("No child PID")?
    };
    // get_foreground_command only ever reports ssh/mosh/autossh, so Some(_) == a live
    // remote session (the remote agent isn't in the local tree — this stands in for it).
    let ssh_foreground = get_foreground_command(pid).is_some();
    let agent_running = agent_process_alive(pid, AGENT_PROCESS_NAMES);
    if !pty_still_alive(state, pty_id, pid) {
        return Err("PTY not found".to_string());
    }
    Ok(AgentLiveness { agent_running, ssh_foreground })
}

/// A process's working directory, for callers outside this module (the Files tree's
/// "a command finished here" git signal).
pub fn cwd_of_pid(pid: u32) -> Option<String> {
    get_cwd_for_pid(pid)
}

/// Get the current working directory of a process via /proc (Linux)
#[cfg(target_os = "linux")]
fn get_cwd_for_pid(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{}/cwd", pid))
        .ok()
        .and_then(|p| p.into_os_string().into_string().ok())
}

/// Get the current working directory of a process via `proc_pidinfo` (macOS).
///
/// This used to spawn `lsof` per call, which costs tens of milliseconds and a process.
/// The Files tree re-resolves a tab's folder on every prompt across every tab in a
/// window (docs/file-tree.md §4.3), so the lookup has to be a syscall: microseconds,
/// nothing spawned.
#[cfg(target_os = "macos")]
fn get_cwd_for_pid(pid: u32) -> Option<String> {
    use std::os::unix::ffi::OsStrExt;

    let mut info = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: the buffer is a zeroed proc_vnodepathinfo of exactly `size` bytes, which is
    // what PROC_PIDVNODEPATHINFO writes into; the kernel never writes past `size`.
    let written = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    // A short write means the call failed (no such pid, or not ours to inspect).
    if written != size {
        return None;
    }
    // SAFETY: the kernel filled the whole struct, and it was zeroed before that anyway.
    let info = unsafe { info.assume_init() };
    // libc spells `vip_path` as [[c_char; 32]; 32] for old-rustc reasons; it is one
    // contiguous MAXPATHLEN buffer holding a NUL-terminated path.
    let raw = &info.pvi_cdir.vip_path;
    // SAFETY: a [[c_char; 32]; 32] is 1024 contiguous bytes, valid for the borrow.
    let bytes: &[u8] = unsafe {
        std::slice::from_raw_parts(raw.as_ptr().cast::<u8>(), std::mem::size_of_val(raw))
    };
    let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    if len == 0 {
        return None;
    }
    std::ffi::OsStr::from_bytes(&bytes[..len])
        .to_os_string()
        .into_string()
        .ok()
        .filter(|p| p.starts_with('/'))
}

#[cfg(windows)]
fn get_cwd_for_pid(pid: u32) -> Option<String> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut sys = System::new();
    let refresh = ProcessRefreshKind::nothing().with_cwd(UpdateKind::Always);
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
        true,
        refresh,
    );
    sys.process(Pid::from_u32(pid))
        .and_then(|p| {
            let cwd = p.cwd()?;
            Some(cwd.to_string_lossy().into_owned())
        })
        .filter(|s| !s.is_empty())
}

/// Check if a command string looks like an SSH/remote connection command
#[cfg(unix)]
fn is_ssh_command(cmd: &str) -> bool {
    let base = cmd.split_whitespace().next().unwrap_or("");
    let basename = std::path::Path::new(base)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(base);
    matches!(basename, "ssh" | "mosh" | "autossh")
}

/// TTL for the shared process-snapshot caches below. The mesh readiness modal polls
/// `get_agent_liveness` for EVERY ambiguous tab once per second; without a cache each
/// call runs its own full `ps -x` / sysinfo sweep, and with dozens of tabs that's
/// dozens of full process enumerations per second (~1.5 cores burned even off the
/// main thread). One sweep per TTL answers the whole tick; staleness under a second
/// is invisible to a 1s poll UI.
const PROC_SNAPSHOT_TTL: Duration = Duration::from_millis(800);

/// One process row from a single `ps` sweep (unix foreground-job probe).
#[cfg(unix)]
struct PsRow {
    pid: u32,
    ppid: u32,
    pgid: u32,
    tpgid: i32,
    cmd: String,
}

#[cfg(unix)]
static PS_SNAPSHOT: Mutex<Option<PsSweep>> = Mutex::new(None);

/// One sweep, and when it was taken.
#[cfg(unix)]
type PsSweep = (std::time::Instant, Arc<Vec<PsRow>>);

/// How recent a snapshot has to be to still answer a `fresh` probe. A single ssh
/// transition fans out into several probes back-to-back (the title handler, the
/// pre-write foreground guard, the OSC 133 handler); without a floor each would force
/// its own full sweep. Anything this young necessarily postdates the transition we're
/// reacting to — the stale-read bug needed a snapshot from before the ssh process
/// existed, which is the whole connect duration (hundreds of ms at least) before the
/// title event that triggers us — so honouring it costs no correctness.
#[cfg(unix)]
const FRESH_SNAPSHOT_MAX_AGE: Duration = Duration::from_millis(50);

/// Drop the cached `ps` snapshot unless it is younger than `FRESH_SNAPSHOT_MAX_AGE`,
/// so the next probe runs a real sweep. Used by edge-triggered ssh detection — see
/// `get_pty_foreground`'s `fresh` flag for why a stale answer there is unrecoverable
/// rather than merely late.
#[cfg(unix)]
fn force_invalidate_ps_snapshot() {
    let mut guard = PS_SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
}

#[cfg(unix)]
fn invalidate_stale_ps_snapshot() {
    let mut guard = PS_SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
    let too_old = guard
        .as_ref()
        .map(|(taken, _)| taken.elapsed() > FRESH_SNAPSHOT_MAX_AGE)
        .unwrap_or(false);
    if too_old {
        *guard = None;
    }
}

/// Full `ps` sweep, cached for PROC_SNAPSHOT_TTL. Holding the lock across the spawn
/// intentionally serializes concurrent refreshers — the second caller blocks briefly
/// and then reads the fresh snapshot instead of spawning its own `ps`.
#[cfg(unix)]
fn ps_rows_snapshot() -> Option<Arc<Vec<PsRow>>> {
    ps_snapshot().map(|(_, rows)| rows)
}

/// `ps_rows_snapshot`, with when the sweep was taken: for a caller that holds on to it.
#[cfg(unix)]
fn ps_snapshot() -> Option<PsSweep> {
    let mut guard = PS_SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((taken, rows)) = guard.as_ref() {
        if taken.elapsed() < PROC_SNAPSHOT_TTL {
            return Some((*taken, rows.clone()));
        }
    }

    // macOS BSD ps uses -x (show processes without controlling terminal)
    // Linux procps uses -e (select all processes) for equivalent behavior
    #[cfg(target_os = "macos")]
    let args: &[&str] = &["-o", "pid=,ppid=,pgid=,tpgid=,command=", "-x"];
    #[cfg(target_os = "linux")]
    let args: &[&str] = &["-e", "-o", "pid=,ppid=,pgid=,tpgid=,command="];

    let output = std::process::Command::new(crate::util::proc::program("ps"))
        .args(args)
        .output()
        .ok()?;

    let stdout = String::from_utf8_lossy(&output.stdout);

    let mut rows: Vec<PsRow> = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        // split_whitespace collapses multiple spaces — critical because ps
        // right-justifies the numeric columns with variable-width padding.
        let mut iter = trimmed.split_whitespace();
        let pid: u32 = match iter.next().and_then(|s| s.parse().ok()) {
            Some(p) => p,
            None => continue,
        };
        let ppid: u32 = match iter.next().and_then(|s| s.parse().ok()) {
            Some(p) => p,
            None => continue,
        };
        let pgid: u32 = match iter.next().and_then(|s| s.parse().ok()) {
            Some(p) => p,
            None => continue,
        };
        let tpgid: i32 = match iter.next().and_then(|s| s.parse().ok()) {
            Some(p) => p,
            None => continue,
        };
        let cmd: String = iter.collect::<Vec<&str>>().join(" ");
        if cmd.is_empty() {
            continue;
        }
        rows.push(PsRow { pid, ppid, pgid, tpgid, cmd });
    }

    let rows = Arc::new(rows);
    let sweep = (std::time::Instant::now(), rows);
    *guard = Some(sweep.clone());
    Some(sweep)
}

/// `(pid, command)` for every direct child of `parent_pid`, from the shared `ps` snapshot.
///
/// Claude Code runs a background shell (`Bash` with `run_in_background`) as a direct child
/// `/bin/bash -c source …/shell-snapshots/… && eval '<command>' …`, so this is how maiLink
/// answers "is that shell still alive?" and finds the pid to kill. Rides the SAME cached sweep
/// as the liveness probes — never its own `ps` — because this is called per tab on a poll path,
/// which is exactly the pattern that froze the UI before (see the mesh-liveness pinwheel).
/// Empty on non-unix or if the sweep fails.
#[cfg(unix)]
pub fn child_processes(parent_pid: u32) -> Vec<(u32, String)> {
    ps_rows_snapshot()
        .map(|rows| {
            rows.iter()
                .filter(|r| r.ppid == parent_pid)
                .map(|r| (r.pid, r.cmd.clone()))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(not(unix))]
pub fn child_processes(_parent_pid: u32) -> Vec<(u32, String)> {
    Vec::new()
}

/// An ssh process's command line as shell words (`util::ssh_words`), and whether it is LOSSY.
///
/// Read from the process's argv, so `-i "/Users/me/My Keys/id"` stays two words: the `ps` line
/// joins argv with spaces, and every ssh maiTerm built from it connected to the host `Keys/id`.
/// The `ps` line is only the fallback for an argv that can't be read, and is marked lossy:
/// it is right only while no word holds whitespace.
#[cfg(unix)]
fn ssh_command_line(row: &PsRow) -> (String, bool) {
    match crate::util::proc_argv::argv(row.pid) {
        Some(argv) => (crate::util::ssh_words::join(&argv), false),
        None => {
            log::debug!("pty: argv of ssh pid {} unreadable; using its lossy ps line", row.pid);
            (row.cmd.clone(), true)
        }
    }
}

/// `foreground_ssh_command`'s line alone.
fn get_foreground_command(shell_pid: u32) -> Option<String> {
    foreground_ssh_command(shell_pid).map(|(cmd, _)| cmd)
}

/// Get the foreground ssh command (Unix), and whether it is lossy (`ssh_command_line`).
///
/// We rely on the tty's foreground process group (tpgid) instead of "any ssh
/// descendant of the shell": a subprocess that the foreground app happens to
/// spawn (e.g. Claude running ssh as a worker for one of its Bash tool calls)
/// must NOT make the shell look remote. Only the actual foreground job counts.
#[cfg(unix)]
fn foreground_ssh_command(shell_pid: u32) -> Option<(String, bool)> {
    let rows = ps_rows_snapshot()?;

    let shell_row = rows.iter().find(|r| r.pid == shell_pid)?;

    // tpgid <= 0 → no controlling-tty foreground pgid (rare for an interactive
    // shell, but treat as "no foreground command").
    // tpgid == shell pgid → the shell itself is the foreground job (sitting at
    // its prompt), so any ssh elsewhere in the tree is a background/worker job.
    if shell_row.tpgid <= 0 || (shell_row.tpgid as u32) == shell_row.pgid {
        return None;
    }

    let tpgid = shell_row.tpgid as u32;
    let leader = rows.iter().find(|r| r.pid == tpgid)?;

    // Only report ssh when the foreground job leader itself is ssh. Subprocesses
    // an app spawns under the hood share its pgid but aren't what the user is
    // interacting with.
    if is_ssh_command(&leader.cmd) {
        Some(ssh_command_line(leader))
    } else {
        None
    }
}

/// Whether an agent CLI (one of `proc_names`, matched by argv0/comm basename) is
/// alive anywhere in the descendant process tree rooted at `shell_pid`.
///
/// The dormancy reaper uses this to distinguish "the agent CLI is still running in
/// this tab's shell" from "the agent exited and the dot should clear". Walking the
/// whole descendant tree (not just the tty foreground leader) keeps a backgrounded
/// (Ctrl-Z) or tool-spawning agent from being mistaken for gone. Cross-platform —
/// reuses the same `sysinfo` parent→children idiom as `get_foreground_command`.
/// Does the tab's own SHELL hold the terminal — i.e. would an injected paste land on a
/// shell prompt?
///
/// `Some(true)` = the shell is the tty's foreground process group, so it is sitting at its
/// prompt and anything typed is a command. `Some(false)` = some other job owns the
/// terminal. `None` = unknown (no snapshot row, no controlling tty, or a platform where we
/// don't have this signal) — callers must not read that as either answer.
///
/// This is the complement of `agent_process_alive`, which walks the whole DESCENDANT tree
/// and deliberately still says "alive" for a backgrounded or Ctrl+Z-suspended agent. That
/// is the right answer to "is the CLI still running?" and the wrong one to "is an agent
/// reading this terminal?" — a suspended agent leaves the shell in front, and an automatic
/// injector that trusts the tree alone pastes into it.
#[cfg(unix)]
pub fn shell_holds_tty(shell_pid: u32) -> Option<bool> {
    let rows = ps_rows_snapshot()?;
    let shell_row = rows.iter().find(|r| r.pid == shell_pid)?;
    // tpgid <= 0 → no controlling-tty foreground pgid; we cannot tell.
    if shell_row.tpgid <= 0 {
        return None;
    }
    Some((shell_row.tpgid as u32) == shell_row.pgid)
}

#[cfg(not(unix))]
pub fn shell_holds_tty(_shell_pid: u32) -> Option<bool> {
    None
}

pub fn agent_process_alive(shell_pid: u32, proc_names: &[&str]) -> bool {
    if proc_names.is_empty() {
        return false;
    }

    let rows = proc_tree_snapshot();

    // Build parent → children adjacency from the (cached) snapshot; matching against
    // proc_names is cheap and done per call so different callers (mesh readiness vs.
    // the dormancy reaper's runtime-specific names) can share the same snapshot.
    let mut children: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    let mut is_agent: std::collections::HashMap<u32, bool> = std::collections::HashMap::new();
    for row in rows.iter() {
        if let Some(ppid) = row.ppid {
            children.entry(ppid).or_default().push(row.pid);
        }
        let matched = proc_names.iter().any(|c| {
            let c = c.to_ascii_lowercase();
            proc_name_matches(&row.name, &c) || proc_name_matches(&row.argv0, &c)
        });
        is_agent.insert(row.pid, matched);
    }

    // BFS descendants of the shell (the shell row itself is not treated as a match).
    let mut stack = vec![shell_pid];
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    while let Some(pid) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        if let Some(kids) = children.get(&pid) {
            for &kid in kids {
                if is_agent.get(&kid).copied().unwrap_or(false) {
                    return true;
                }
                stack.push(kid);
            }
        }
    }
    false
}

/// One process row from a single sysinfo sweep: pid, parent, and the pre-lowercased
/// comm/argv0 basenames `agent_process_alive` matches against.
struct ProcTreeRow {
    pid: u32,
    ppid: Option<u32>,
    name: String,
    argv0: String,
}

static PROC_TREE_SNAPSHOT: Mutex<Option<(std::time::Instant, Arc<Vec<ProcTreeRow>>)>> =
    Mutex::new(None);

/// Full sysinfo process sweep, cached for PROC_SNAPSHOT_TTL (same rationale and
/// lock-across-refresh idiom as `ps_rows_snapshot`).
fn proc_tree_snapshot() -> Arc<Vec<ProcTreeRow>> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    let mut guard = PROC_TREE_SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((taken, rows)) = guard.as_ref() {
        if taken.elapsed() < PROC_SNAPSHOT_TTL {
            return rows.clone();
        }
    }

    let mut sys = System::new();
    let refresh = ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always);
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);

    let basename_lower = |s: &str| -> String {
        std::path::Path::new(s)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(s)
            .to_ascii_lowercase()
    };

    let mut rows: Vec<ProcTreeRow> = Vec::with_capacity(sys.processes().len());
    for (pid, process) in sys.processes() {
        rows.push(ProcTreeRow {
            pid: pid.as_u32(),
            ppid: process.parent().map(|p| p.as_u32()),
            name: basename_lower(&process.name().to_string_lossy()),
            argv0: process
                .cmd()
                .first()
                .map(|s| basename_lower(&s.to_string_lossy()))
                .unwrap_or_default(),
        });
    }

    let rows = Arc::new(rows);
    *guard = Some((std::time::Instant::now(), rows.clone()));
    rows
}

#[cfg(windows)]
fn is_ssh_command_win(cmd: &[std::ffi::OsString]) -> bool {
    let exe = cmd.first().map(|s| s.to_string_lossy()).unwrap_or_default();
    let basename = std::path::Path::new(exe.as_ref())
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_lowercase();
    matches!(basename.as_str(), "ssh" | "mosh" | "autossh")
}

#[cfg(windows)]
fn is_ssh_wrapper_win(cmd: &[std::ffi::OsString]) -> bool {
    let exe = cmd.first().map(|s| s.to_string_lossy()).unwrap_or_default();
    let basename = std::path::Path::new(exe.as_ref())
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_lowercase();
    matches!(basename.as_str(), "scp" | "rsync" | "git" | "sftp" | "git-remote-ssh")
}

/// Windows: sysinfo's argv is the command line split as the program itself saw it, so the
/// words are exact and never lossy.
#[cfg(windows)]
fn foreground_ssh_command(shell_pid: u32) -> Option<(String, bool)> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    let mut sys = System::new();
    let refresh = ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always);
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);

    // Build parent → children map
    let mut children: std::collections::HashMap<u32, Vec<(u32, Vec<std::ffi::OsString>)>> =
        std::collections::HashMap::new();
    for (pid, process) in sys.processes() {
        if let Some(ppid) = process.parent() {
            children
                .entry(ppid.as_u32())
                .or_default()
                .push((pid.as_u32(), process.cmd().to_vec()));
        }
    }

    // Walk tree from shell_pid, preferring SSH children
    let mut current_pid = shell_pid;
    let mut ssh_cmd: Option<(String, bool)> = None;
    let mut parent_cmd: Option<Vec<std::ffi::OsString>> = None;

    loop {
        if let Some(kids) = children.get(&current_pid) {
            if kids.is_empty() {
                break;
            }
            let chosen = kids
                .iter()
                .find(|(_, cmd)| is_ssh_command_win(cmd))
                .or_else(|| kids.first());
            if let Some((kid_pid, kid_cmd)) = chosen {
                if is_ssh_command_win(kid_cmd) {
                    // Don't count ssh children of non-interactive wrappers (scp, rsync, git, sftp)
                    let is_wrapper_child = parent_cmd.as_ref().map_or(false, |p| is_ssh_wrapper_win(p));
                    if !is_wrapper_child {
                        let cmd_str: Vec<String> = kid_cmd
                            .iter()
                            .map(|s| s.to_string_lossy().into_owned())
                            .collect();
                        ssh_cmd = Some((crate::util::ssh_words::join(&cmd_str), false));
                    }
                }
                parent_cmd = Some(kid_cmd.clone());
                current_pid = *kid_pid;
            } else {
                break;
            }
        } else {
            break;
        }
    }

    ssh_cmd
}

/// Resolve a Windows shell preference ID to an executable path and its arguments.
/// Falls back to powershell.exe if the configured shell can't be found.
#[cfg(windows)]
fn resolve_windows_shell(id: &str) -> (String, Vec<&'static str>) {
    // Every new tab runs this on a PTY worker. Keep PATH walks on discovery workers,
    // and skip even the known-folder checks for an explicit PowerShell or cmd.
    let git_bash = matches!(id, "auto" | "gitbash")
        .then(crate::windows_setup::git_bash_for_spawn)
        .flatten();
    match crate::windows_setup::resolve_shell(id, git_bash.is_some()) {
        // A login, interactive shell, as Git's own Start-menu entry runs it: without --login
        // the profile isn't read and Git's own folders aren't put on PATH.
        "gitbash" => (git_bash.unwrap_or_default(), vec!["--login", "-i"]),
        other => (resolve_windows_shell_path(other), vec![]),
    }
}

#[cfg(windows)]
fn resolve_windows_shell_path(id: &str) -> String {
    match id {
        "cmd" => {
            std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string())
        }
        "pwsh" => {
            // Check if pwsh is available, fall back to powershell
            if let Ok(output) = std::process::Command::new("where").arg("pwsh").output() {
                if output.status.success() {
                    return String::from_utf8_lossy(&output.stdout)
                        .lines()
                        .next()
                        .unwrap_or("pwsh.exe")
                        .trim()
                        .to_string();
                }
            }
            "powershell.exe".to_string()
        }
        "wsl" => {
            if let Ok(output) = std::process::Command::new("where").arg("wsl").output() {
                if output.status.success() {
                    return String::from_utf8_lossy(&output.stdout)
                        .lines()
                        .next()
                        .unwrap_or("wsl.exe")
                        .trim()
                        .to_string();
                }
            }
            "powershell.exe".to_string()
        }
        // "powershell" or any unknown value
        _ => "powershell.exe".to_string(),
    }
}

/// The command-line probe (docs/follow-ups.md §6.2). maiTerm may type an agent's resume command
/// into a shell only if the shell's command line is EMPTY, and nothing outside the shell knows
/// that: keystroke timestamps miss pastes and drops, and type-ahead entered while a command ran
/// lands on the next prompt before that prompt's own mark. So ask the line editor itself.
///
/// The probe is an EMPTY bracketed paste (`ESC[200~ESC[201~`), chosen because it is harmless
/// wherever it isn't answered: zsh inserts nothing for an empty paste. The wrapper below calls
/// whatever `bracketed-paste` was (a plugin's included), and when that changed nothing, reports
/// the line's length with this shell's pid. The length counts `$PREBUFFER` too: at a continuation
/// prompt (`> `, `for>`, `dquote>`) `$BUFFER` is empty while the lines already entered wait
/// there, and a resume typed then would become part of that command (review of eb17567). The shell announces itself once at startup, and only
/// that pid is ever probed — a nested shell without this would take the bytes as input.
#[cfg(unix)]
const ZSH_LINE_PROBE: &str = r#"zmodload -i zsh/zleparameter 2>/dev/null
if (( ${+widgets[bracketed-paste]} )) && [[ ${widgets[bracketed-paste]} != user:_aiterm_bracketed_paste ]]; then
  zle -A bracketed-paste _aiterm_orig_bracketed_paste
  _aiterm_bracketed_paste() {
    local b=$BUFFER c=$CURSOR
    # bracketed-paste-magic (oh-my-zsh) highlights a paste by blocking for the NEXT key before
    # it returns, so the answer came out only when another byte arrived — and a Cmd+V landing in
    # that wait released a "0" that no longer described the line (review of 197ebbf). Without a
    # paste: highlight it doesn't wait. Cost: pasted text isn't highlighted.
    local -a zle_highlight=(${zle_highlight:#paste:*}); (( $#zle_highlight )) || zle_highlight=(region:standout)
    zle _aiterm_orig_bracketed_paste -- "$@"
    # vi command mode counts as not empty: typed keys there are commands, not text.
    local n=$(( ${#PREBUFFER} + ${#BUFFER} )); [[ $KEYMAP == vicmd ]] && (( n += 1 ))
    [[ $BUFFER == "$b" && $CURSOR == "$c" ]] && print -n "\e]1337;MaitermLine=$$;$n\a"
  }
  zle -N bracketed-paste _aiterm_bracketed_paste
  print -n "\e]1337;MaitermLineProbe=$$\a"
fi
"#;

#[cfg(unix)]
fn write_file_atomic_if_changed(path: &std::path::Path, content: &str) -> Result<(), String> {
    if let Ok(existing) = std::fs::read_to_string(path) {
        if existing == content {
            return Ok(());
        }
    }
    let parent = path.parent().ok_or("No parent directory")?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    let tmp = parent.join(format!(".{name}.{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, content).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

/// Write static, env-var-driven zsh shim files (`.zshenv`, `.zprofile`, `.zshrc`) into `zsh_dir`.
///
/// Using static files gated on per-tab env vars (`MAITERM_ZSH_TITLE`, `MAITERM_ZSH_INTEGRATION`,
/// `MAITERM_ZSH_L_FN`, `MAITERM_TAB_HISTFILE`, `MAITERM_ZSH_HAD_ZDOTDIR`, `MAITERM_REAL_ZDOTDIR`)
/// avoids concurrent-spawn races across tabs, preserves `~/.zprofile` (Homebrew/pyenv/PATH on
/// macOS), honors a custom `ZDOTDIR` set in the environment or in `~/.zshenv`, restores per-tab
/// `HISTFILE` after macOS `/etc/zshrc` clobbers it, and leaves `ZDOTDIR` + internal vars clean.
#[cfg(unix)]
fn setup_zsh_integration_in(zsh_dir: &std::path::Path) -> Result<std::path::PathBuf, String> {
    std::fs::create_dir_all(zsh_dir).map_err(|e| e.to_string())?;

    let zshenv_content = r#"# maiTerm shell integration - do not edit
if [[ -n "${MAITERM_CODEX_LAUNCHER:-}" ]]; then
  function codex {
    if [[ -r "${MAITERM_CODEX_LAUNCHER:-}" ]]; then
      /bin/sh "$MAITERM_CODEX_LAUNCHER" "$@"
    else
      command codex "$@"
    fi
  }
fi
__maiterm_shim_dir="${ZDOTDIR:-}"
if [[ "${MAITERM_ZSH_HAD_ZDOTDIR:-0}" == 1 ]]; then
  export ZDOTDIR="${MAITERM_REAL_ZDOTDIR:-}"
else
  unset ZDOTDIR
fi
__maiterm_orig_zdotdir="${ZDOTDIR:-$HOME}"
if [[ "$__maiterm_orig_zdotdir" != "$__maiterm_shim_dir" && -r "${__maiterm_orig_zdotdir}/.zshenv" ]]; then
  builtin source "${__maiterm_orig_zdotdir}/.zshenv"
fi
if [[ -n "${ZDOTDIR+x}" ]]; then
  if [[ "$ZDOTDIR" != "$__maiterm_shim_dir" ]]; then
    export MAITERM_ZSH_HAD_ZDOTDIR=1 MAITERM_REAL_ZDOTDIR="$ZDOTDIR"
  fi
else
  export MAITERM_ZSH_HAD_ZDOTDIR=0 MAITERM_REAL_ZDOTDIR=""
fi
if [[ -o interactive || -o login ]]; then
  ZDOTDIR="$__maiterm_shim_dir"
else
  unset __maiterm_shim_dir __maiterm_orig_zdotdir MAITERM_ZSH_HAD_ZDOTDIR MAITERM_REAL_ZDOTDIR MAITERM_ZSH_TITLE MAITERM_ZSH_INTEGRATION MAITERM_ZSH_L_FN MAITERM_TAB_HISTFILE
fi
"#;

    let zprofile_content = r#"# maiTerm shell integration - do not edit
if [[ "${MAITERM_ZSH_HAD_ZDOTDIR:-0}" == 1 ]]; then
  export ZDOTDIR="${MAITERM_REAL_ZDOTDIR:-}"
else
  unset ZDOTDIR
fi
__maiterm_orig_zdotdir="${ZDOTDIR:-$HOME}"
if [[ "$__maiterm_orig_zdotdir" != "${__maiterm_shim_dir:-}" && -r "${__maiterm_orig_zdotdir}/.zprofile" ]]; then
  builtin source "${__maiterm_orig_zdotdir}/.zprofile"
fi
if [[ -n "${ZDOTDIR+x}" ]]; then
  if [[ "$ZDOTDIR" != "${__maiterm_shim_dir:-}" ]]; then
    export MAITERM_ZSH_HAD_ZDOTDIR=1 MAITERM_REAL_ZDOTDIR="$ZDOTDIR"
  fi
else
  export MAITERM_ZSH_HAD_ZDOTDIR=0 MAITERM_REAL_ZDOTDIR=""
fi
if [[ -o interactive ]]; then
  ZDOTDIR="${__maiterm_shim_dir:-}"
else
  unset __maiterm_shim_dir __maiterm_orig_zdotdir MAITERM_ZSH_HAD_ZDOTDIR MAITERM_REAL_ZDOTDIR MAITERM_ZSH_TITLE MAITERM_ZSH_INTEGRATION MAITERM_ZSH_L_FN MAITERM_TAB_HISTFILE
fi
"#;

    let zshrc_content = format!(
        concat!(
            "# maiTerm shell integration - do not edit\n",
            "__maiterm_rc_shim_dir=\"${{__maiterm_shim_dir:-${{ZDOTDIR:-}}}}\"\n",
            "if [[ \"${{MAITERM_ZSH_HAD_ZDOTDIR:-0}}\" == 1 ]]; then\n",
            "  export ZDOTDIR=\"${{MAITERM_REAL_ZDOTDIR:-}}\"\n",
            "else\n",
            "  unset ZDOTDIR\n",
            "fi\n",
            "# macOS /etc/zshrc overwrites HISTFILE to ${{ZDOTDIR:-$HOME}}/.zsh_history between\n",
            "# .zprofile and .zshrc. Restore maiTerm's per-tab HISTFILE before sourcing the user's\n",
            "# .zshrc so per-tab history & cloning work while explicit user overrides still win.\n",
            "if [[ -n \"${{MAITERM_TAB_HISTFILE:-}}\" ]]; then\n",
            "  HISTFILE=\"$MAITERM_TAB_HISTFILE\"\n",
            "fi\n",
            "__maiterm_title=\"${{MAITERM_ZSH_TITLE:-0}}\"\n",
            "__maiterm_integration=\"${{MAITERM_ZSH_INTEGRATION:-0}}\"\n",
            "__maiterm_l_fn=\"${{MAITERM_ZSH_L_FN:-}}\"\n",
            "unset __maiterm_shim_dir __maiterm_orig_zdotdir MAITERM_ZSH_HAD_ZDOTDIR MAITERM_REAL_ZDOTDIR MAITERM_ZSH_TITLE MAITERM_ZSH_INTEGRATION MAITERM_ZSH_L_FN MAITERM_TAB_HISTFILE\n\n",
            "__maiterm_user_zdotdir=\"${{ZDOTDIR:-$HOME}}\"\n",
            "if [[ \"$__maiterm_user_zdotdir\" != \"$__maiterm_rc_shim_dir\" && -r \"${{__maiterm_user_zdotdir}}/.zshrc\" ]]; then\n",
            "  builtin source \"${{__maiterm_user_zdotdir}}/.zshrc\"\n",
            "fi\n",
            "unset __maiterm_user_zdotdir __maiterm_rc_shim_dir\n\n",
            "if [[ \"$__maiterm_integration\" == 1 || \"$__maiterm_title\" == 1 ]]; then\n",
            "  autoload -Uz add-zsh-hook\n",
            "fi\n\n",
            "if [[ \"$__maiterm_integration\" == 1 ]]; then\n",
            "  _aiterm_osc133_precmd() {{\n",
            "    print -Pn '\\e]133;D;%?\\a\\e]133;A\\a'\n",
            "  }}\n",
            "  add-zsh-hook precmd _aiterm_osc133_precmd\n",
            "  _aiterm_osc133_preexec() {{\n",
            "    print -Pn '\\e]133;B\\a'\n",
            "  }}\n",
            "  add-zsh-hook preexec _aiterm_osc133_preexec\n",
            "{probe}",
            "fi\n\n",
            "if [[ \"$__maiterm_title\" == 1 ]]; then\n",
            "  _aiterm_title_precmd() {{\n",
            "    printf '\\033]0;%s@%s:%s\\007' \"${{USER}}\" \"${{HOST%%.*}}\" \"${{PWD/#$HOME/~}}\"\n",
            "  }}\n",
            "  add-zsh-hook precmd _aiterm_title_precmd\n",
            "fi\n\n",
            "if [[ -n \"$__maiterm_l_fn\" && -r \"$__maiterm_l_fn\" ]]; then\n",
            "  builtin source \"$__maiterm_l_fn\"\n",
            "fi\n",
            "unset __maiterm_title __maiterm_integration __maiterm_l_fn\n",
        ),
        probe = ZSH_LINE_PROBE,
    );

    write_file_atomic_if_changed(&zsh_dir.join(".zshenv"), zshenv_content)?;
    write_file_atomic_if_changed(&zsh_dir.join(".zprofile"), zprofile_content)?;
    write_file_atomic_if_changed(&zsh_dir.join(".zshrc"), &zshrc_content)?;

    Ok(zsh_dir.to_path_buf())
}

/// Create zsh integration directory with shim files that source the user's
/// real config and add precmd hooks for title and/or command completion.
#[cfg(unix)]
fn setup_zsh_integration() -> Result<std::path::PathBuf, String> {
    let zsh_dir = app_data_dir().ok_or("No data directory")?.join("shell-integration").join("zsh");
    setup_zsh_integration_in(&zsh_dir)
}

/// Write the `l()` shell function (ls with OSC 8 hyperlinks) to a file.
/// When sourced, defines `l` as an ls wrapper that emits clickable file:// links.
/// Returns the path to the written file.
#[cfg(unix)]
fn write_ls_function() -> Result<std::path::PathBuf, String> {
    let integration_dir = app_data_dir().ok_or("No data directory")?.join("shell-integration");
    write_ls_function_in(&integration_dir)
}

#[cfg(unix)]
fn write_ls_function_in(integration_dir: &std::path::Path) -> Result<std::path::PathBuf, String> {
    std::fs::create_dir_all(integration_dir).map_err(|e| e.to_string())?;

    let path = integration_dir.join("l_function.sh");
    let content = r#"# maiTerm: ls with clickable file links (OSC 8 hyperlinks)
unalias l 2>/dev/null
if ls --hyperlink=auto / >/dev/null 2>&1; then
  # GNU ls supports hyperlinks natively
  alias l='ls --hyperlink=auto -la'
else
  # macOS/BSD fallback: post-process ls output with awk to inject OSC 8 links
  l() {
    local _nondash=0 _d="" _after_dd=0 _ls_color=0 _a
    if [ -t 1 ]; then
      if [ -n "${CLICOLOR+x}" ]; then
        _ls_color=1
      else
        case "$(alias ls 2>/dev/null)" in
          *" -G"*|*" --color=auto"*|*" --color=tty"*|*" --color=if-tty"*) _ls_color=1 ;;
        esac
      fi
    fi
    for _a in "$@"; do
      if [ "$_after_dd" -eq 0 ] && [ "$_a" = "--" ]; then
        _after_dd=1
        continue
      fi
      if [ "$_after_dd" -eq 0 ]; then
        case "$_a" in
          --color=never|--color=no|--color=none) _ls_color=0; continue ;;
          --color=auto|--color=tty|--color=if-tty) [ -t 1 ] && _ls_color=1; continue ;;
          --?*) continue ;;
          -*G*) [ -t 1 ] && _ls_color=1; continue ;;
          -?*) continue ;;
        esac
      fi
      _nondash=$((_nondash+1))
      _d="$_a"
    done
    # For zero or one directory arg, use it as the base dir for absolute paths
    # For multiple args or files, use per-file resolution
    if [ "$_nondash" -le 1 ]; then
      local _abs
      if [ "$_nondash" -eq 0 ]; then
        _abs=$(pwd -P)
        set -- "$@" .
      else
        case "$_d" in ""|/*) ;; *) _d="./$_d";; esac
        _abs=$(cd -- "$_d" 2>/dev/null && pwd -P) || { ls -la "$@"; return; }
      fi
      { if [ "$_ls_color" -eq 1 ]; then export CLICOLOR=1 CLICOLOR_FORCE=1; fi; ls -la "$@"; } | awk -v dir="$_abs" '
        /^$/ { print; next }
        /^total / { print; next }
        /^d/ { print; next }
        /^[lcbps-]/ {
          if (match($0, /^[^ ]+ +[0-9]+ +[^ ]+ +[^ ]+ +[0-9,]+ +[A-Za-z]+ +[0-9]+ +[0-9:]+/)) {
            pre = substr($0, 1, RLENGTH)
            rest = substr($0, RLENGTH + 1)
            sub(/^ +/, " ", rest)
            fname = substr(rest, 2)
            link_target = ""
            if (index(fname, " -> ") > 0) {
              idx = index(fname, " -> ")
              link_target = substr(fname, idx)
              fname = substr(fname, 1, idx - 1)
            }
            plain = fname
            gsub(/\033\[[0-9;]*m/, "", plain)
            if (plain == "." || plain == "..") { print; next }
            if (substr(plain, 1, 1) == "/") {
              fpath = plain
            } else {
              fpath = dir "/" plain
            }
            gsub(/ /, "%20", fpath)
            gsub(/\(/, "%28", fpath)
            gsub(/\)/, "%29", fpath)
            printf "%s \033]8;;file://%s\033\\%s\033]8;;\033\\%s\n", pre, fpath, fname, link_target
            next
          }
          print; next
        }
        { print }
      '
    else
      # Multiple file/dir args (e.g. globs): resolve each file individually
      local _pwd
      _pwd=$(pwd -P)
      { if [ "$_ls_color" -eq 1 ]; then export CLICOLOR=1 CLICOLOR_FORCE=1; fi; ls -la "$@"; } | awk -v base="$_pwd" '
        /^$/ { print; next }
        /^total / { print; next }
        /^d/ { print; next }
        /^[lcbps-]/ {
          if (match($0, /^[^ ]+ +[0-9]+ +[^ ]+ +[^ ]+ +[0-9,]+ +[A-Za-z]+ +[0-9]+ +[0-9:]+/)) {
            pre = substr($0, 1, RLENGTH)
            rest = substr($0, RLENGTH + 1)
            sub(/^ +/, " ", rest)
            fname = substr(rest, 2)
            link_target = ""
            if (index(fname, " -> ") > 0) {
              idx = index(fname, " -> ")
              link_target = substr(fname, idx)
              fname = substr(fname, 1, idx - 1)
            }
            plain = fname
            gsub(/\033\[[0-9;]*m/, "", plain)
            if (plain == "." || plain == "..") { print; next }
            # plain may include dir prefix from ls (e.g. "Downloads/foo.jpg")
            if (substr(plain, 1, 1) == "/") {
              fpath = plain
            } else {
              fpath = base "/" plain
            }
            gsub(/ /, "%20", fpath)
            gsub(/\(/, "%28", fpath)
            gsub(/\)/, "%29", fpath)
            printf "%s \033]8;;file://%s\033\\%s\033]8;;\033\\%s\n", pre, fpath, fname, link_target
            next
          }
          print; next
        }
        { print }
      '
    fi
  }
fi
"#;
    write_file_atomic_if_changed(&path, content)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_basename_reduces_a_ps_command_line_to_its_program() {
        assert_eq!(exe_basename("/usr/local/bin/node /x/npm run dev").as_deref(), Some("node"));
        assert_eq!(exe_basename("npm run dev").as_deref(), Some("npm"));
        // Login shells show a leading dash in ps.
        assert_eq!(exe_basename("-zsh").as_deref(), Some("zsh"));
        assert_eq!(exe_basename("   "), None);
    }

    #[cfg(unix)]
    #[test]
    fn cwd_for_pid_reads_this_process() {
        let got = get_cwd_for_pid(std::process::id()).expect("own cwd");
        // The kernel reports the resolved path; compare against the resolved current dir so
        // a symlinked checkout (or /tmp → /private/tmp) doesn't fail the test.
        let want = std::env::current_dir().unwrap().canonicalize().unwrap();
        assert_eq!(std::path::PathBuf::from(got), want);
    }

    #[cfg(unix)]
    #[test]
    fn cwd_for_pid_of_no_process_is_none() {
        assert_eq!(get_cwd_for_pid(u32::MAX >> 1), None);
    }

    #[test]
    fn agent_process_alive_empty_names_is_false() {
        // No candidate names → nothing can match, even for a live pid.
        assert!(!agent_process_alive(std::process::id(), &[]));
    }

    #[test]
    fn agent_process_alive_dead_shell_is_false() {
        // PID 1 (init/launchd) is not the parent of any `codex`/`claude`, and a
        // wildly out-of-range pid has no descendants — both must read as gone.
        assert!(!agent_process_alive(u32::MAX, &["codex"]));
        assert!(!agent_process_alive(1, &["definitely-not-a-real-binary-xyz"]));
    }

    #[test]
    fn proc_name_matches_handles_exact_and_self_updated_agy_binary() {
        assert!(proc_name_matches("agy", "agy"));
        assert!(proc_name_matches("agy.1795971629710575000.old", "agy"));
        assert!(is_agent_command("/Users/me/.local/bin/agy.1795971629710575000.old --conversation abc"));
        assert!(!proc_name_matches("agy-hook.sh", "agy"));
        assert!(!proc_name_matches("agy.old", "agy"));
        assert!(!proc_name_matches("agy.sh", "agy"));
        assert!(!proc_name_matches("myagy", "agy"));
        assert!(!is_agent_command("/Users/me/.gemini/config/plugins/maiterm/agy-hook.sh"));
    }
}

#[cfg(test)]
mod fixed_size_tests {
    use super::*;
    use crate::state::{WindowData, Workspace};

    #[test]
    fn a_fixed_pty_is_refused_whatever_it_asks() {
        for current in [None, Some((120, 40)), Some((80, 24))] {
            for req in [(120, 40), (80, 24), (200, 60)] {
                for hot in [false, true] {
                    assert_eq!(resize_plan(true, current, req, hot), ResizePlan::Refuse, "{current:?} {req:?} {hot}");
                }
            }
        }
    }

    #[test]
    fn an_ordinary_pty_keeps_todays_plan() {
        assert_eq!(resize_plan(false, Some((80, 24)), (80, 24), false), ResizePlan::Repaint);
        assert_eq!(resize_plan(false, Some((80, 24)), (80, 24), true), ResizePlan::Repaint);
        assert_eq!(resize_plan(false, Some((80, 24)), (100, 30), true), ResizePlan::Defer);
        assert_eq!(resize_plan(false, Some((80, 24)), (100, 30), false), ResizePlan::Apply);
        // No grid yet: nothing to match, so it's a real resize.
        assert_eq!(resize_plan(false, None, (80, 24), false), ResizePlan::Apply);
        assert_eq!(resize_plan(false, None, (80, 24), true), ResizePlan::Defer);
    }

    /// One workspace: a Hive worker tab and a plain tab.
    fn state() -> AppState {
        let app = AppState::new();
        {
            let mut data = app.app_data.write();
            let mut win = WindowData::new("main".into());
            let mut ws = Workspace::new("Hive".into());
            ws.panes[0].tabs[0].id = "plain".into();
            let mut worker = crate::state::Tab::new("worker".into());
            worker.id = "worker".into();
            worker.hive_role = Some(crate::hive::ROLE_WORKER.into());
            ws.panes[0].tabs.push(worker);
            win.workspaces.push(ws);
            data.windows.push(win);
        }
        app
    }

    #[test]
    fn a_hive_tab_spawns_at_the_fixed_size_and_is_locked() {
        let app = state();
        assert_eq!(spawn_size(&app, "p-worker", "worker", 80, 24), HIVE_PTY_SIZE);
        assert!(app.fixed_size_ptys.read().contains("p-worker"));
        assert!(is_fixed_size(&app, "p-worker"));
    }

    #[test]
    fn an_ordinary_tab_spawns_at_what_it_asked_and_stays_resizable() {
        let app = state();
        assert_eq!(spawn_size(&app, "p-plain", "plain", 97, 31), (97, 31));
        assert!(app.fixed_size_ptys.read().is_empty());
        app.tab_pty_map.write().insert("plain".into(), "p-plain".into());
        assert!(!is_fixed_size(&app, "p-plain"));
        assert!(!is_fixed_size(&app, "unknown"));
    }

    #[test]
    fn a_hive_pty_that_missed_the_spawn_lock_locks_on_its_first_resize() {
        let app = state();
        app.tab_pty_map.write().insert("worker".into(), "p-late".into());
        assert!(is_fixed_size(&app, "p-late"));
        assert!(app.fixed_size_ptys.read().contains("p-late"));
    }

    #[test]
    fn a_killed_pty_is_unlocked() {
        let app = Arc::new(state());
        spawn_size(&app, "p-worker", "worker", 120, 40);
        kill_pty(&app, "p-worker").unwrap();
        assert!(!app.fixed_size_ptys.read().contains("p-worker"));
    }

    #[cfg(unix)]
    #[test]
    fn only_a_foreground_ssh_makes_a_shell_remote() {
        let gone = 4_000_000; // past any real pid: its argv is unreadable, so the ps line answers
        let row = |pid, pgid, tpgid, cmd: &str| PsRow { pid, ppid: 1, pgid, tpgid, cmd: cmd.into() };
        let held = |rows: Vec<PsRow>, age| {
            let taken = std::time::Instant::now().checked_sub(age).expect("up longer than this");
            ForegroundPass { sweep: std::cell::OnceCell::from(Some((taken, Arc::new(rows)))) }.swept(7)
        };
        let ask = |rows| held(rows, Duration::ZERO).0;
        let ssh = gone as i32;
        assert_eq!(ask(vec![row(7, 7, ssh, "-zsh"), row(gone, gone, ssh, "ssh box")]), Some((gone, "ssh box".into())));
        assert_eq!(ask(vec![row(7, 7, 7, "-zsh"), row(gone, gone, 7, "ssh box")]), None, "a background ssh");
        assert_eq!(ask(vec![row(7, 7, ssh, "-zsh"), row(gone, gone, ssh, "claude")]), None);
        assert_eq!(ask(vec![]), None, "its shell has exited");
        // A sweep the pass outlived still answers, but is no sighting of a live ssh.
        let on_ssh = || vec![row(7, 7, ssh, "-zsh"), row(gone, gone, ssh, "ssh box")];
        assert!(held(on_ssh(), Duration::ZERO).1);
        assert_eq!(held(on_ssh(), PROC_SNAPSHOT_TTL), (Some((gone, "ssh box".into())), false));
    }

    /// A real terminal: at its prompt, then with a foreground job whose argv says ssh.
    #[cfg(unix)]
    #[test]
    fn a_foreground_pass_agrees_with_the_ps_probes_on_a_real_terminal() {
        let app = state();
        let pair = native_pty_system()
            .openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 })
            .expect("openpty");
        let mut cmd = CommandBuilder::new("/bin/bash");
        cmd.args(["--norc", "--noprofile", "-i"]);
        let mut child = pair.slave.spawn_command(cmd).expect("spawn bash in pty");
        drop(pair.slave);
        let shell = child.process_id().expect("pid");
        let mut writer = pair.master.take_writer().expect("take writer");
        let mut reader = pair.master.try_clone_reader().expect("clone reader");
        std::thread::spawn(move || {
            let mut buf = [0u8; 1024];
            while reader.read(&mut buf).is_ok_and(|n| n > 0) {}
        });
        app.pty_registry.write().insert(
            "p".into(),
            PtyHandle { sender: std::sync::mpsc::channel().0, child_pid: Some(shell) },
        );
        let ask = || ForegroundPass::default().ssh(&app, "p");
        let at_prompt = ask();

        // `sleep` under the name ssh: nothing connects anywhere.
        writer.write_all(b"(exec -a ssh sleep 30)\n").unwrap();
        writer.flush().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut on_ssh = ask();
        while !on_ssh.0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
            on_ssh = ask();
        }
        let by_ps = get_pty_foreground_ssh(&app, "p", true);
        let unknown = ForegroundPass::default().ssh(&app, "never");

        terminate_pty_on_kill(pair.master.as_ref(), &mut child, Duration::from_millis(500));
        let after_exit = ask();
        assert_eq!(at_prompt, (false, None));
        assert!(on_ssh.0, "the foreground ssh was never seen");
        assert_eq!(on_ssh.1.as_ref().map(|(_, c)| c.as_str()), Some("ssh 30"));
        assert_eq!(on_ssh.1, by_ps, "the same process and command line `ps` gives");
        assert_eq!(unknown, (false, None));
        assert_eq!(after_exit, (false, None));
    }

    #[cfg(unix)]
    #[test]
    fn pty_still_alive_rejects_removed_replaced_and_zombie_shells() {
        use std::process::Command;
        use std::sync::mpsc;

        let app = state();
        let live_pid = std::process::id();
        assert!(shell_pid_alive(live_pid));

        let (tx, _rx) = mpsc::channel();
        app.pty_registry.write().insert(
            "p-live".into(),
            PtyHandle { sender: tx, child_pid: Some(live_pid) },
        );
        assert!(pty_still_alive(&app, "p-live", live_pid));
        assert!(!pty_still_alive(&app, "p-live", live_pid + 1), "replaced PID must fail");

        // Removing from registry (kill_pty) immediately invalidates the probe.
        app.pty_registry.write().remove("p-live");
        assert!(!pty_still_alive(&app, "p-live", live_pid));

        // Self-exited child that has not been reaped yet (zombie) must report dead even while
        // still sitting in pty_registry (the up-to-100 ms window before try_wait()).
        let mut child = Command::new("/usr/bin/true").spawn().expect("spawn /usr/bin/true");
        let zpid = child.id();
        let (tx2, _rx2) = mpsc::channel();
        app.pty_registry.write().insert(
            "p-zombie".into(),
            PtyHandle { sender: tx2, child_pid: Some(zpid) },
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while shell_pid_alive(zpid) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!shell_pid_alive(zpid), "exited zombie child must report not alive before wait()");
        assert!(!pty_still_alive(&app, "p-zombie", zpid));

        let _ = child.wait();
        assert!(!shell_pid_alive(zpid), "reaped child must stay not alive");
    }

    #[cfg(unix)]
    #[test]
    fn zsh_integration_preserves_zprofile_histfile_zdotdir_and_hooks() {
        if !std::path::Path::new("/bin/zsh").exists() {
            return;
        }
        let base = std::env::temp_dir().join(format!("maiterm-zsh-test-{}", uuid::Uuid::new_v4()));
        let home = base.join("home");
        let shim = base.join("shim");
        let l_dir = base.join("lfn");
        let work = base.join("work");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("alpha.txt"), "a").unwrap();
        std::fs::write(work.join("beta.txt"), "b").unwrap();

        setup_zsh_integration_in(&shim).unwrap();
        let l_fn = write_ls_function_in(&l_dir).unwrap();
        let tab_hist = base.join("tab.history");

        std::fs::write(home.join(".zshenv"), "STARTS+=(env)\n").unwrap();
        std::fs::write(home.join(".zprofile"), "STARTS+=(profile)\n").unwrap();
        std::fs::write(home.join(".zshrc"), "STARTS+=(rc)\n").unwrap();
        std::fs::write(home.join(".zlogin"), "STARTS+=(login)\n").unwrap();

        let probe = r#"printf 'STARTS=%s\nHISTFILE=%s\nZDOTDIR_SET=%s\nLEAK=%s\nPRECMD=%s\n' "${(j:,:)STARTS}" "$HISTFILE" "${ZDOTDIR+yes}" "${MAITERM_ZSH_HAD_ZDOTDIR:-}${MAITERM_REAL_ZDOTDIR:-}${MAITERM_ZSH_TITLE:-}${MAITERM_ZSH_INTEGRATION:-}${MAITERM_ZSH_L_FN:-}${MAITERM_TAB_HISTFILE:-}" "${(j:,:)precmd_functions}""#;
        let out = std::process::Command::new("/bin/zsh")
            .args(["-l", "-i", "-c", probe])
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("TERM", "xterm-256color")
            .env("HISTFILE", &tab_hist)
            .env("MAITERM_TAB_HISTFILE", &tab_hist)
            .env("MAITERM_ZSH_HAD_ZDOTDIR", "0")
            .env("MAITERM_ZSH_TITLE", "1")
            .env("MAITERM_ZSH_INTEGRATION", "1")
            .env("MAITERM_ZSH_L_FN", &l_fn)
            .env("ZDOTDIR", &shim)
            .output()
            .expect("run /bin/zsh");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "zsh failed: stdout={stdout}\nstderr={stderr}");
        assert!(stdout.contains("STARTS=env,profile,rc,login\n"), "missing startup files: {stdout}");
        assert!(
            stdout.contains(&format!("HISTFILE={}\n", tab_hist.display())),
            "HISTFILE was clobbered: {stdout}"
        );
        assert!(stdout.contains("ZDOTDIR_SET=\n"), "ZDOTDIR leaked into shell: {stdout}");
        assert!(stdout.contains("LEAK=\n"), "internal MAITERM_ZSH vars leaked: {stdout}");
        assert!(stdout.contains("_aiterm_osc133_precmd"), "missing osc133 precmd: {stdout}");
        assert!(stdout.contains("_aiterm_title_precmd"), "missing title precmd: {stdout}");

        // XDG layout: user's ~/.zshenv sets ZDOTDIR=~/.config/zsh — maiTerm must still run
        // ~/.config/zsh/.zprofile & .zshrc, preserve ZDOTDIR, AND install its own hooks.
        let xdg = home.join(".config").join("zsh");
        std::fs::create_dir_all(&xdg).unwrap();
        std::fs::write(home.join(".zshenv"), format!("export ZDOTDIR=\"{}\"\nXDG_STARTS+=(env)\n", xdg.display())).unwrap();
        std::fs::write(xdg.join(".zprofile"), "XDG_STARTS+=(profile)\n").unwrap();
        std::fs::write(xdg.join(".zshrc"), "XDG_STARTS+=(rc)\n").unwrap();
        let xdg_probe = r#"printf 'XDG=%s\nZDOTDIR=%s\nPRECMD=%s\n' "${(j:,:)XDG_STARTS}" "${ZDOTDIR:-}" "${(j:,:)precmd_functions}""#;
        let out2 = std::process::Command::new("/bin/zsh")
            .args(["-l", "-i", "-c", xdg_probe])
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("TERM", "xterm-256color")
            .env("MAITERM_ZSH_HAD_ZDOTDIR", "0")
            .env("MAITERM_ZSH_TITLE", "0")
            .env("MAITERM_ZSH_INTEGRATION", "1")
            .env("MAITERM_ZSH_L_FN", &l_fn)
            .env("ZDOTDIR", &shim)
            .output()
            .expect("run /bin/zsh xdg");
        let stdout2 = String::from_utf8_lossy(&out2.stdout);
        let stderr2 = String::from_utf8_lossy(&out2.stderr);
        assert!(out2.status.success(), "xdg zsh failed: stdout={stdout2}\nstderr={stderr2}");
        assert!(stdout2.contains("XDG=env,profile,rc\n"), "xdg startup skipped: {stdout2}");
        assert!(stdout2.contains(&format!("ZDOTDIR={}\n", xdg.display())), "xdg ZDOTDIR lost: {stdout2}");
        assert!(stdout2.contains("_aiterm_osc133_precmd"), "osc133 lost under xdg ZDOTDIR: {stdout2}");

        // `l` BSD/awk fallback: with flags and dash-prefixed directory names after `--` must work
        // under both zsh (NO_SH_WORD_SPLIT) and bash without `cd` mistaking `-P`, `-`, or relative
        // paths for flags/$OLDPWD/CDPATH. On GNU coreutils (Linux), `l_function.sh` defines an
        // alias instead of the BSD fallback function, so run the fallback execution check only
        // when `ls --hyperlink=auto` is absent (macOS/BSD).
        let gnu_ls = std::process::Command::new("ls")
            .args(["--hyperlink=auto", "/"])
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !gnu_ls {
            let dash_p = work.join("-P");
            let dash_only = work.join("-");
            std::fs::create_dir_all(&dash_p).unwrap();
            std::fs::create_dir_all(&dash_only).unwrap();
            std::fs::write(dash_p.join("inside-p.txt"), "p").unwrap();
            std::fs::write(dash_only.join("inside-dash.txt"), "d").unwrap();
            for shell in ["/bin/zsh", "/bin/bash"] {
                if !std::path::Path::new(shell).exists() {
                    continue;
                }
                let script = format!(
                    "source \"{}\" && cd \"{}\" && l -t && l -t \"{}\" && l -t alpha.txt beta.txt && l -- -P && l -- - && l -",
                    l_fn.display(),
                    work.display(),
                    work.display()
                );
                let mut args = vec!["-c", script.as_str()];
                if shell == "/bin/zsh" {
                    args.insert(0, "-f");
                }
                let res = std::process::Command::new(shell)
                    .args(&args)
                    .env("HOME", &home)
                    .env("CDPATH", "/usr")
                    .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
                    .output()
                    .expect("run shell for l()");
                let so = String::from_utf8_lossy(&res.stdout);
                let se = String::from_utf8_lossy(&res.stderr);
                assert!(res.status.success(), "{shell} l failed: stdout={so}\nstderr={se}");
                assert!(so.contains("alpha.txt") && so.contains("beta.txt"), "{shell} missing files: {so}");
                assert!(so.contains("/-P/inside-p.txt"), "{shell} -P hyperlink pointed elsewhere: {so}");
                assert!(so.contains("/-/inside-dash.txt"), "{shell} - hyperlink pointed elsewhere: {so}");
                assert!(!se.contains("No such file"), "{shell} passed unsplit flags to ls: {se}");
            }
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    /// On macOS/BSD (`ls` without `--hyperlink`), `l()` must preserve `CLICOLOR=1` colors when
    /// stdout is a tty (via `CLICOLOR_FORCE=1`), strip ANSI SGR codes from OSC 8 `file://` URIs
    /// while keeping colors in the displayed link text (single-dir and multi-arg modes, including
    /// executables, symlinks, and filenames with spaces/parens), respect `--color=never`, and stay
    /// free of color codes when stdout is piped.
    #[cfg(unix)]
    #[test]
    fn l_function_preserves_bsd_colors_on_tty_and_strips_sgr_from_osc8_uris() {
        use std::os::unix::fs::PermissionsExt;

        let gnu_ls = std::process::Command::new("ls")
            .args(["--hyperlink=auto", "/"])
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if gnu_ls {
            return;
        }

        let base = std::env::temp_dir().join(format!("maiterm-l-color-{}", uuid::Uuid::new_v4()));
        let l_dir = base.join("lfn");
        let work = base.join("work");
        std::fs::create_dir_all(work.join("sub dir")).unwrap();
        std::fs::write(work.join("plain.txt"), "hi").unwrap();
        let exe = work.join("run (me).sh");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("plain.txt", work.join("sym (1)")).unwrap();

        let l_fn = write_ls_function_in(&l_dir).unwrap();
        let real_work = std::fs::canonicalize(&work).unwrap();
        let real_work_str = real_work.to_string_lossy().to_string();

        // Helper: run a shell command attached to a real PTY (`[ -t 1 ]` is true) and capture output.
        let run_in_pty = |shell: &str, script: &str, extra_env: &[(&str, &str)]| -> String {
            let pty_system = native_pty_system();
            let pair = pty_system
                .openpty(PtySize { rows: 40, cols: 240, pixel_width: 0, pixel_height: 0 })
                .expect("openpty");
            let mut cmd = CommandBuilder::new(shell);
            if shell.ends_with("zsh") {
                cmd.args(["-f", "-c", script]);
            } else {
                cmd.args(["-c", script]);
            }
            cmd.env_clear();
            cmd.env("HOME", &base);
            cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
            cmd.env("TERM", "xterm-256color");
            for (k, v) in extra_env {
                cmd.env(k, v);
            }
            let mut child = pair.slave.spawn_command(cmd).expect("spawn shell in pty");
            drop(pair.slave);
            let mut reader = pair.master.try_clone_reader().expect("clone reader");
            let handle = std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while let Ok(n) = reader.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                String::from_utf8_lossy(&buf).into_owned()
            });
            let status = child.wait().expect("wait shell");
            drop(pair.master);
            let out = handle.join().unwrap();
            assert!(status.success(), "{shell} PTY failed: {out:?}");
            out
        };

        let assert_clean_osc8 = |output: &str, expected_uri_suffix: &str, label: &str| {
            let marker = format!("\x1b]8;;file://{real_work_str}/{expected_uri_suffix}\x1b\\");
            assert!(
                output.contains(&marker),
                "{label}: missing clean OSC 8 URI {marker:?} in output:\n{output:?}"
            );
            // Verify no OSC 8 URI in the output ever contains an ANSI SGR sequence.
            for part in output.split("\x1b]8;;file://").skip(1) {
                let uri = part.split("\x1b\\").next().unwrap_or("");
                assert!(
                    !uri.contains('\x1b'),
                    "{label}: OSC 8 URI leaked escape sequence: {uri:?}"
                );
            }
        };

        for shell in ["/bin/zsh", "/bin/bash"] {
            if !std::path::Path::new(shell).exists() {
                continue;
            }
            // 1. Real TTY + CLICOLOR=1: single-dir and multi-arg (absolute + relative) preserve colors
            //    and never leak CLICOLOR_FORCE into the parent shell.
            let tty_script = format!(
                "source \"{}\" && cd \"{}\" && l && printf '\\n---MULTI---\\n' && l \"{}/run (me).sh\" \"sym (1)\" plain.txt && printf '\\nLEAK=%s\\n' \"${{CLICOLOR_FORCE:-}}\"",
                l_fn.display(),
                real_work_str,
                real_work_str,
            );
            let tty_out = run_in_pty(shell, &tty_script, &[("CLICOLOR", "1")]);
            let mut parts = tty_out.split("---MULTI---");
            let single_out = parts.next().unwrap_or("");
            let multi_out = parts.next().unwrap_or("");

            assert!(single_out.contains("\x1b["), "{shell} single-dir TTY missing ANSI colors: {single_out:?}");
            assert!(multi_out.contains("\x1b["), "{shell} multi-arg TTY missing ANSI colors: {multi_out:?}");
            assert!(
                multi_out.contains("LEAK=\r\n") || multi_out.contains("LEAK=\n"),
                "{shell} leaked CLICOLOR_FORCE into parent shell: {multi_out:?}"
            );
            assert_clean_osc8(single_out, "run%20%28me%29.sh", &format!("{shell} single exe"));
            assert_clean_osc8(single_out, "sym%20%281%29", &format!("{shell} single symlink"));
            assert_clean_osc8(single_out, "plain.txt", &format!("{shell} single plain"));
            assert!(
                single_out.contains("\x1b]8;;\x1b\\ -> plain.txt"),
                "{shell} single symlink target should stay outside OSC 8 close: {single_out:?}"
            );
            assert_clean_osc8(multi_out, "run%20%28me%29.sh", &format!("{shell} multi abs exe"));
            assert_clean_osc8(multi_out, "sym%20%281%29", &format!("{shell} multi rel symlink"));
            assert_clean_osc8(multi_out, "plain.txt", &format!("{shell} multi plain"));
            // Colored display text must still appear inside the OSC 8 link for the executable.
            let exe_link_prefix = format!("\x1b]8;;file://{real_work_str}/run%20%28me%29.sh\x1b\\");
            let exe_after = single_out.split(&exe_link_prefix).nth(1).unwrap_or("");
            let exe_display = exe_after.split("\x1b]8;;\x1b\\").next().unwrap_or("");
            assert!(
                exe_display.contains("\x1b[") && exe_display.contains("run (me).sh"),
                "{shell} executable display text lost color: {exe_display:?}"
            );

            // 2. Real TTY + alias ls='ls -G' (before OR after sourcing l(), CLICOLOR unset) preserves colors
            //    and never leaks CLICOLOR or CLICOLOR_FORCE into the parent shell.
            let alias_prefix = if shell.ends_with("bash") { "shopt -s expand_aliases\n" } else { "" };
            let alias_script = format!(
                "{alias_prefix}alias ls='ls -G'\nsource \"{}\"\ncd \"{}\"\nl\nprintf '\\nLEAK=%s:%s\\n' \"${{CLICOLOR:-}}\" \"${{CLICOLOR_FORCE:-}}\"",
                l_fn.display(),
                real_work_str
            );
            let alias_out = run_in_pty(shell, &alias_script, &[]);
            assert!(
                alias_out.contains("\x1b["),
                "{shell} alias ls='ls -G' on TTY lost colors: {alias_out:?}"
            );
            assert!(
                alias_out.contains("LEAK=:\r\n") || alias_out.contains("LEAK=:\n"),
                "{shell} leaked CLICOLOR/CLICOLOR_FORCE into parent shell: {alias_out:?}"
            );
            assert_clean_osc8(&alias_out, "run%20%28me%29.sh", &format!("{shell} alias ls -G"));

            let post_alias_script = format!(
                "{alias_prefix}source \"{}\"\nalias ls='ls -G'\ncd \"{}\"\nl",
                l_fn.display(),
                real_work_str
            );
            let post_alias_out = run_in_pty(shell, &post_alias_script, &[]);
            assert!(
                post_alias_out.contains("\x1b["),
                "{shell} post-definition alias ls='ls -G' on TTY lost colors: {post_alias_out:?}"
            );
            assert_clean_osc8(&post_alias_out, "run%20%28me%29.sh", &format!("{shell} post alias ls -G"));

            // 3. Real TTY + explicit `l -G`, `l --color=auto` (without CLICOLOR/COLORTERM), and
            //    empty `CLICOLOR=""` preserve colors.
            let flag_script = format!("source \"{}\" && cd \"{}\" && l -G", l_fn.display(), real_work_str);
            let flag_out = run_in_pty(shell, &flag_script, &[]);
            assert!(flag_out.contains("\x1b["), "{shell} l -G on TTY lost colors: {flag_out:?}");
            assert_clean_osc8(&flag_out, "run%20%28me%29.sh", &format!("{shell} l -G"));

            let auto_script = format!("source \"{}\" && cd \"{}\" && l --color=auto", l_fn.display(), real_work_str);
            let auto_out = run_in_pty(shell, &auto_script, &[]);
            assert!(auto_out.contains("\x1b["), "{shell} l --color=auto on TTY lost colors: {auto_out:?}");
            assert_clean_osc8(&auto_out, "run%20%28me%29.sh", &format!("{shell} l --color=auto"));

            let empty_clicolor_script = format!("source \"{}\" && cd \"{}\" && l", l_fn.display(), real_work_str);
            let empty_clicolor_out = run_in_pty(shell, &empty_clicolor_script, &[("CLICOLOR", "")]);
            assert!(
                empty_clicolor_out.contains("\x1b["),
                "{shell} CLICOLOR='' on TTY lost colors: {empty_clicolor_out:?}"
            );

            // 4. Real TTY + CLICOLOR=1 + --color=never: no SGR codes, OSC 8 links still intact.
            let never_script = format!("source \"{}\" && cd \"{}\" && l --color=never", l_fn.display(), real_work_str);
            let never_out = run_in_pty(shell, &never_script, &[("CLICOLOR", "1")]);
            assert!(
                !never_out.contains("\x1b["),
                "{shell} --color=never should emit no SGR codes: {never_out:?}"
            );
            assert_clean_osc8(&never_out, "run%20%28me%29.sh", &format!("{shell} --color=never"));

            // 5. Piped (non-TTY) + CLICOLOR=1: no SGR codes, OSC 8 links still intact.
            let pipe_script = format!("source \"{}\" && cd \"{}\" && l", l_fn.display(), real_work_str);
            let mut pipe_args = vec!["-c", pipe_script.as_str()];
            if shell.ends_with("zsh") {
                pipe_args.insert(0, "-f");
            }
            let pipe_res = std::process::Command::new(shell)
                .args(&pipe_args)
                .env_clear()
                .env("HOME", &base)
                .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
                .env("TERM", "xterm-256color")
                .env("CLICOLOR", "1")
                .output()
                .expect("run piped l");
            let pipe_out = String::from_utf8_lossy(&pipe_res.stdout);
            assert!(pipe_res.status.success(), "{shell} piped l failed: {pipe_out:?}");
            assert!(
                !pipe_out.contains("\x1b["),
                "{shell} piped l must not emit ANSI color codes: {pipe_out:?}"
            );
            assert_clean_osc8(&pipe_out, "run%20%28me%29.sh", &format!("{shell} piped exe"));
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    /// Simulates mysqld / postgres / nginx / php-fpm (which treat SIGHUP as reload and survive
    /// portable-pty's `Child::kill()`): `terminate_pty_on_kill` must SIGTERM (and escalate to
    /// SIGKILL if needed) the PTY's foreground process group so nothing survives orphaned.
    #[cfg(unix)]
    #[test]
    fn terminate_pty_on_kill_stops_sighup_ignoring_foreground_job() {
        let base = std::env::temp_dir().join(format!("maiterm-pty-kill-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let pid_file = base.join("daemon.pid");

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 })
            .expect("openpty");

        // Interactive bash with job control so the foreground command runs in its own pgid
        // (`tpgid != shell_pgid`), matching a real maiTerm tab.
        let mut cmd = CommandBuilder::new("/bin/bash");
        cmd.args(["--norc", "--noprofile", "-i"]);
        cmd.env("TERM", "xterm-256color");
        let mut child = pair.slave.spawn_command(cmd).expect("spawn bash in pty");
        drop(pair.slave);

        let mut writer = pair.master.take_writer().expect("take writer");
        let mut reader = pair.master.try_clone_reader().expect("clone reader");
        // Drain PTY output on a background thread so the child never blocks on a full PTY buffer.
        std::thread::spawn(move || {
            let mut buf = [0u8; 1024];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
            }
        });

        // Start a foreground process that ignores SIGHUP (like mysqld/postgres/nginx/php-fpm)
        // and records its PID once running.
        let launch = format!(
            "sh -c 'trap \"\" HUP; echo $$ > \"{}\"; exec sleep 30'\n",
            pid_file.display()
        );
        writer.write_all(launch.as_bytes()).unwrap();
        writer.flush().unwrap();

        let daemon_pid: u32 = {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Ok(text) = std::fs::read_to_string(&pid_file) {
                    if let Ok(p) = text.trim().parse::<u32>() {
                        break p;
                    }
                }
                assert!(std::time::Instant::now() < deadline, "timed out waiting for SIGHUP-ignoring child");
                std::thread::sleep(Duration::from_millis(25));
            }
        };
        assert!(shell_pid_alive(daemon_pid), "daemon must be alive before kill");

        // Wait briefly for tcgetpgrp to reflect the foreground job before killing.
        let fg_deadline = std::time::Instant::now() + Duration::from_secs(2);
        while pair.master.process_group_leader() == child.process_id().map(|p| p as i32)
            && std::time::Instant::now() < fg_deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }

        terminate_pty_on_kill(pair.master.as_ref(), &mut child, Duration::from_millis(500));
        drop(writer);
        drop(pair.master);

        let dead_deadline = std::time::Instant::now() + Duration::from_secs(2);
        while shell_pid_alive(daemon_pid) && std::time::Instant::now() < dead_deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            !shell_pid_alive(daemon_pid),
            "SIGHUP-ignoring foreground daemon (pid {daemon_pid}) survived terminate_pty_on_kill"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// `stop_services_for_shutdown` must stop a SIGHUP-ignoring process recorded on
    /// `AppState.stack_runtime` via SIGTERM (and never touch self).
    #[cfg(unix)]
    #[test]
    fn stop_services_for_shutdown_stops_recorded_sighup_ignoring_service() {
        use std::os::unix::process::CommandExt;
        use std::process::Command;

        let mut proc_cmd = Command::new("/bin/sh");
        proc_cmd.args(["-c", "trap '' HUP; exec sleep 30"]);
        // Put the fake daemon in its own process group so signalling it never hits the test runner.
        unsafe {
            proc_cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let mut child = proc_cmd.spawn().expect("spawn fake daemon");
        let pid = child.id();
        assert!(shell_pid_alive(pid));

        let app = Arc::new(state());
        let row: crate::state::app_state::StackRuntimeRow = serde_json::from_value(serde_json::json!({
            "service_id": "svc-mysql",
            "status": "ready",
            "pid": pid
        }))
        .unwrap();
        app.stack_runtime.write().insert("svc-mysql".into(), row);

        let start = std::time::Instant::now();
        stop_services_for_shutdown(&app);
        let elapsed = start.elapsed();
        let _ = child.wait();
        assert!(!shell_pid_alive(pid), "service pid {pid} survived shutdown stop");
        assert!(
            elapsed < Duration::from_millis(1200),
            "shutdown stop should exit promptly once the service dies (without stalling on zombie pgid), took {:?}",
            elapsed
        );
    }

    /// Interactive shells (`zsh`/`bash`) ignore `SIGTERM` per POSIX and exit cleanly on `SIGHUP`.
    /// `terminate_pty_on_kill` must send `SIGHUP` alongside `SIGTERM` to the shell's group so
    /// closing an idle shell tab exits promptly without stalling the grace window or `SIGKILL`ing.
    #[cfg(unix)]
    #[test]
    fn terminate_pty_on_kill_exits_interactive_shell_promptly() {
        use std::io::Read;

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 })
            .expect("openpty");

        let shell = if std::path::Path::new("/bin/zsh").exists() { "/bin/zsh" } else { "/bin/bash" };
        let mut cmd = CommandBuilder::new(shell);
        if shell.ends_with("zsh") {
            cmd.args(["-f", "-i"]);
        } else {
            cmd.args(["--norc", "--noprofile", "-i"]);
        }
        cmd.env("TERM", "xterm-256color");
        let mut child = pair.slave.spawn_command(cmd).expect("spawn interactive shell");
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().expect("clone reader");
        std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
            }
        });
        // Give the interactive shell a moment to install its SIGTERM ignore handler.
        std::thread::sleep(Duration::from_millis(150));

        let start = std::time::Instant::now();
        terminate_pty_on_kill(pair.master.as_ref(), &mut child, Duration::from_millis(1000));
        let elapsed = start.elapsed();
        drop(pair.master);

        assert!(
            elapsed < Duration::from_millis(600),
            "interactive {shell} stalled terminate_pty_on_kill for {:?} instead of exiting promptly on SIGHUP",
            elapsed
        );
    }

    /// `listener_maiterm_owner` must walk the ancestor chain so a child process spawned by a
    /// wrapper (`sh -c 'sleep 30'`) is attributed to the live service copy that owns its parent.
    #[cfg(unix)]
    #[test]
    fn listener_maiterm_owner_attributes_wrapped_descendant_to_service_copy() {
        use std::process::Command;

        let base = std::env::temp_dir().join(format!(
            "maiterm-owner-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let pid_file = base.join("grandchild.pid");

        let mut parent = Command::new("/bin/sh")
            .args([
                "-c",
                &format!("sleep 30 & echo $! > \"{}\"; wait", pid_file.display()),
            ])
            .spawn()
            .expect("spawn wrapper");
        let parent_pid = parent.id();

        let grandchild_pid: u32 = {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            loop {
                if let Ok(text) = std::fs::read_to_string(&pid_file) {
                    if let Ok(p) = text.trim().parse::<u32>() {
                        break p;
                    }
                }
                assert!(std::time::Instant::now() < deadline, "timed out waiting for grandchild pid");
                std::thread::sleep(Duration::from_millis(20));
            }
        };

        let app = state();
        let row: crate::state::app_state::StackRuntimeRow = serde_json::from_value(serde_json::json!({
            "service_id": "svc-web",
            "status": "ready",
            "pid": parent_pid
        }))
        .unwrap();
        app.stack_runtime.write().insert("svc-web".into(), row);

        let (owned, owner_key) = listener_maiterm_owner(&app, grandchild_pid);
        assert!(owned, "descendant of live service wrapper must be owned by maiTerm");
        assert_eq!(owner_key.as_deref(), Some("svc-web"));

        let _ = signal_pid(grandchild_pid, libc::SIGKILL);
        let _ = parent.kill();
        let _ = parent.wait();
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A stand-in tab: a shell running a process whose argv0 is `claude`, with children wrapped as
    /// Claude Code wraps them: two background shells running the same command, one that redirects
    /// itself while reading the other two's output (one on a numbered descriptor, one as the stdin
    /// it has to restore), a foreground one that writes elsewhere, and a child that isn't wrapped.
    #[cfg(unix)]
    #[test]
    fn background_shells_are_told_apart_by_their_output_files() {
        use std::os::unix::process::CommandExt;
        let dir = std::env::temp_dir().join(format!("maiterm-shells-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("tasks")).unwrap();
        let agent = r#"
            w=': shell-snapshots/snapshot-bash-1.sh; eval sleep\ 30; true'
            /bin/bash -c "$w" > tasks/bone11.output 2>&1 & echo $! > one
            /bin/bash -c "$w" > tasks/btwo22.output 2>&1 & echo $! > two
            r=': shell-snapshots/snapshot-bash-1.sh; { { sleep 30; } < /dev/null > log 2>&1; } < tasks/bone11.output 3< tasks/btwo22.output; true'
            /bin/bash -c "$r" > tasks/bthree33.output 2>&1 & echo $! > three
            /bin/bash -c "$w" > foreground 2>&1 &
            /bin/sleep 30 > tasks/bother.output &
            wait"#;
        let mut tab = std::process::Command::new("/bin/bash")
            .args(["-c", "(exec -a claude /bin/bash -c \"$1\"); true", "tab", agent])
            .current_dir(&dir)
            .process_group(0)
            .spawn()
            .unwrap();
        let (mut found, mut want): (Vec<(u32, String)>, Vec<(u32, String)>) = Default::default();
        for _ in 0..250 {
            found = agent_background_shells(tab.id());
            want = [("one", "bone11"), ("two", "btwo22"), ("three", "bthree33")]
                .into_iter()
                .filter_map(|(file, id)| {
                    let pid = std::fs::read_to_string(dir.join(file)).ok()?.trim().parse::<u32>().ok()?;
                    Some((pid, id.to_string()))
                })
                .collect();
            // The third only opens its log once it is under way.
            if found.len() == 3 && want.len() == 3 && dir.join("log").exists() {
                found = agent_background_shells(tab.id());
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // Its own process group, so this reaches everything above and nothing else.
        unsafe { libc::killpg(tab.id() as libc::pid_t, libc::SIGKILL) };
        let _ = tab.wait();
        let after = agent_background_shells(tab.id());
        let _ = std::fs::remove_dir_all(&dir);
        found.sort();
        want.sort();
        assert_eq!(found, want);
        assert_eq!(after, Vec::new());
    }

    /// Unreadable is not gone: the first falls back to the sweep, the second is left out.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_exited_child_is_gone_and_another_users_process_is_not() {
        let mut child = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let running = process_gone(child.id());
        child.kill().unwrap();
        let mut zombie = false;
        for _ in 0..250 {
            zombie = process_gone(child.id());
            if zombie {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = child.wait();
        assert!(!running && zombie);
        assert!(process_gone(child.id()), "collected");
        assert!(crate::util::proc_argv::argv(1).is_none() && !process_gone(1), "launchd runs as root");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn child_pids_lists_exactly_the_children() {
        let mut kids: Vec<_> =
            (0..3).map(|_| std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap()).collect();
        let listed = child_pids(std::process::id()).unwrap();
        let mut only = kids.iter().filter(|k| listed.contains(&k.id())).count();
        // A child of a child is not listed, nor is a pid with no children anything but empty.
        only += child_pids(kids[0].id()).unwrap().len();
        for k in &mut kids {
            let _ = k.kill();
            let _ = k.wait();
        }
        assert_eq!(only, 3);
        assert!(!listed.contains(&std::process::id()));
    }
}
