use std::sync::Arc;
use tauri::{AppHandle, State};

use crate::pty;
use crate::state::AppState;
use crate::terminal::render::FrameMeta;
use crate::terminal::search;
use crate::terminal::serialize;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::Handler;

#[derive(Debug, Clone, serde::Serialize)]
pub struct ShellInfo {
    pub id: String,
    pub name: String,
    pub path: String,
}

/// Read file paths from the system clipboard (macOS NSPasteboard).
/// Returns an empty vec if the clipboard doesn't contain file URLs.
#[tauri::command]
pub fn read_clipboard_file_paths() -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        read_file_paths_macos()
    }
    #[cfg(not(target_os = "macos"))]
    {
        vec![]
    }
}

#[cfg(target_os = "macos")]
fn read_file_paths_macos() -> Vec<String> {
    use std::process::Command;

    // Use JXA (JavaScript for Automation) to read file URLs from NSPasteboard.
    // Iterates pasteboardItems and reads the public.file-url type from each.
    let script = concat!(
        "ObjC.import('AppKit');",
        "var pb=$.NSPasteboard.generalPasteboard;",
        "var items=pb.pasteboardItems;",
        "var p=[];",
        "for(var i=0;i<items.count;i++){",
        "var u=items.objectAtIndex(i).stringForType('public.file-url');",
        "if(u){p.push($.NSURL.URLWithString(u).path.js)}}",
        "p.join('\\n')"
    );

    let Ok(output) = Command::new("osascript")
        .args(["-l", "JavaScript", "-e", script])
        .output()
    else {
        return vec![];
    };

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if stdout.is_empty() {
        vec![]
    } else {
        stdout.lines().map(String::from).collect()
    }
}

#[tauri::command]
pub async fn spawn_terminal(
    app_handle: AppHandle,
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    tab_id: String,
    cols: u16,
    rows: u16,
    cwd: Option<String>,
) -> Result<(), String> {
    // Run off the main thread: spawning a PTY and (when opted in) reading the OS keychain for
    // an account's 1-year token must never block the UI event loop.
    let app_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        pty::spawn_pty(&app_handle, &app_state, &pty_id, &tab_id, cols, rows, cwd)
    })
    .await
    .map_err(|e| format!("spawn terminal task failed: {e}"))?
}

#[tauri::command]
pub async fn get_pty_info(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
) -> Result<pty::PtyInfo, String> {
    // Off the event loop for the same reason as `get_pty_foreground` below: on a cache miss
    // this waits for a full `ps`, and the snapshot lock is held across that spawn. Every
    // restored ssh tab polls this twice a second until its ssh is up, so as a sync command
    // a window of ssh tabs parked the main thread behind one sweep after another at launch.
    let app_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || pty::get_pty_info(&app_state, &pty_id))
        .await
        .map_err(|e| format!("pty info probe failed to run: {}", e))?
}

#[tauri::command]
pub async fn get_pty_foreground(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    fresh: Option<bool>,
) -> Result<Option<String>, String> {
    // Spawns `ps` (a full process list) on a cache miss, and `fresh` deliberately
    // forces those misses. A sync command runs on Tauri's main event-loop thread, and
    // this one is called from the terminal-title handler — potentially on every prompt
    // redraw in every tab — so the sweep must stay off the event loop. Same rule (and
    // same pinwheel lesson) as get_agent_liveness below.
    let app_state = state.inner().clone();
    let fresh = fresh.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || pty::get_pty_foreground(&app_state, &pty_id, fresh))
        .await
        .map_err(|e| format!("foreground probe failed to run: {}", e))?
}

/// Terminals whose ssh died and that still sit at the local prompt it left them at
/// (`pty::ssh_watch`). All windows' terminals: each webview keeps its own tabs' rows.
#[tauri::command]
pub fn list_dropped_ssh(state: State<'_, Arc<AppState>>) -> Vec<pty::ssh_watch::DroppedSsh> {
    pty::ssh_watch::list_dropped(&state)
}

/// Live OSC 7501 program statuses across active PTYs for `tab_ids` (reload / window-move backfill).
#[tauri::command]
pub fn get_live_program_statuses(
    state: State<'_, Arc<AppState>>,
    tab_ids: Vec<String>,
) -> Vec<crate::terminal::program_status::TabProgramStatus> {
    pty::live_program_statuses(&state, &tab_ids)
}

/// Dismiss / clear any active OSC 7501 program status for `tab_id`.
#[tauri::command]
pub fn clear_program_status(
    app_handle: AppHandle,
    state: State<'_, Arc<AppState>>,
    tab_id: String,
) -> bool {
    pty::clear_program_status(&app_handle, &state, &tab_id)
}

/// maiTerm is about to type this interactive ssh into the terminal (a reconnect). Recorded now
/// because Rust's own probe looks 1.2s after the command starts, and an ssh refused sooner than
/// that would exit 255 with nothing to credit it to.
#[tauri::command]
pub fn note_typed_ssh(state: State<'_, Arc<AppState>>, pty_id: String, ssh: String) -> Result<(), String> {
    let mut registry = state.terminal_registry.write();
    let handle = registry.get_mut(&pty_id).ok_or("Terminal not found")?;
    handle.ssh.set_live(&ssh);
    Ok(())
}

/// The stack store's pre-write guard (docs/stack.md §4): is the shell at its prompt, and
/// if not, which job holds the terminal. Same sweep, same off-the-event-loop rule as
/// `get_pty_foreground`.
#[tauri::command]
pub async fn get_pty_foreground_job(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    fresh: Option<bool>,
) -> Result<pty::PtyForeground, String> {
    let app_state = state.inner().clone();
    let fresh = fresh.unwrap_or(true);
    tauri::async_runtime::spawn_blocking(move || pty::get_pty_foreground_job(&app_state, &pty_id, fresh))
        .await
        .map_err(|e| format!("foreground probe failed to run: {}", e))?
}

/// Stop a stack service the polite way having failed (docs/stack.md §4): signal the
/// foreground job, but only if `pid` is still that job. Same sweep, same thread rule.
#[tauri::command]
pub async fn kill_pty_foreground_job(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    pid: u32,
    force: Option<bool>,
) -> Result<bool, String> {
    let app_state = state.inner().clone();
    let force = force.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || pty::kill_pty_foreground_job(&app_state, &pty_id, pid, force))
        .await
        .map_err(|e| format!("kill failed to run: {}", e))?
}

#[tauri::command]
pub fn list_live_ptys(state: State<'_, Arc<AppState>>) -> Vec<String> {
    pty::list_live_ptys(&*state)
}

#[tauri::command]
pub fn write_terminal(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    data: Vec<u8>,
    human: Option<bool>,
) -> Result<(), String> {
    // `human`: the human typed this into the terminal and it is not an answer to a permission
    // prompt. Messages maiTerm types for others hold behind it (mailink::draft_hold).
    if human == Some(true) {
        if let Some(s) = state.pty_stats.read().get(&pty_id) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            s.last_human_key_ms.store(now, std::sync::atomic::Ordering::Relaxed);
        }
    }
    pty::write_pty(&*state, &pty_id, &data)
}

/// A shell's answer to the command-line probe: which process answered, and how many characters
/// were on its command line.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ShellLine {
    pub pid: u32,
    pub len: u32,
    /// Which answered: "zsh" (asked) or "bash" (read off the grid). The caller types bash's
    /// resume behind a Ctrl-G, which cancels a typed-ahead prefix key (terminal/prompt_line.rs);
    /// in zsh Ctrl-G is send-break, which would abort the line instead.
    pub shell: &'static str,
}

/// Ask the shell in this terminal how much is on its command line (docs/follow-ups.md §6.2).
/// `None`: no shell here announced the probe (no integration, another shell, an older shell
/// spawned before it existed), the terminal's own shell isn't at its prompt, or it didn't answer
/// in time — the caller must treat that as "can't tell", never as empty.
///
/// Probes only the PTY's OWN shell (its child process), only when that shell is the one that
/// announced the probe, and only when it holds the terminal right now (a fresh foreground read):
/// any other process — a nested shell, a program it started — would take the probe's bytes as
/// input. (At a prompt the foreground read names no pid, so the caller can't supply one.)
#[tauri::command]
pub async fn probe_shell_line(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
) -> Result<Option<ShellLine>, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let shell_pid = {
            let registry = state.pty_registry.read();
            let Some(pid) = registry.get(&pty_id).and_then(|h| h.child_pid) else { return Ok(None) };
            pid
        };
        if pty::get_pty_foreground_job(&state, &pty_id, true)?.shell_at_prompt != Some(true) {
            return Ok(None);
        }
        let expect_pid = shell_pid;
        {
            let mut registry = state.terminal_registry.write();
            let Some(handle) = registry.get_mut(&pty_id) else { return Ok(None) };
            if handle.line_probe_pid != Some(expect_pid) {
                // bash: nothing to ask, so read the line off the grid against the prompt-end
                // mark (terminal/prompt_line.rs). Not empty reads as 1 — the length is unknown.
                if handle.prompt_marks_pid != Some(expect_pid) {
                    return Ok(None);
                }
                let written = state
                    .pty_stats
                    .read()
                    .get(&pty_id)
                    .map(|s| s.bytes_written.load(std::sync::atomic::Ordering::Relaxed));
                let Some(written) = written else { return Ok(None) };
                let empty = crate::terminal::prompt_line::line_is_empty(&handle.term, handle.prompt_end, written, handle.prompt_leftover);
                return Ok(empty.map(|e| ShellLine { pid: expect_pid, len: if e { 0 } else { 1 }, shell: "bash" }));
            }
            handle.line_report = None;
        }
        // Twice if need be: a slow shell. (oh-my-zsh's `bracketed-paste-magic` used to hold the
        // answer until the next byte; the zsh wrapper now stops it doing that, because a human's
        // paste arriving first released a "0" that no longer described the line.)
        for _ in 0..2 {
            pty::write_pty(&state, &pty_id, b"\x1b[200~\x1b[201~")?;
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(700);
            while std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(25));
                let registry = state.terminal_registry.read();
                if let Some((pid, len)) = registry.get(&pty_id).and_then(|h| h.line_report) {
                    return Ok((pid == expect_pid).then_some(ShellLine { pid, len, shell: "zsh" }));
                }
            }
        }
        Ok(None)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn resize_terminal(
    app_handle: AppHandle,
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    pty::resize_pty(&app_handle, &*state, &pty_id, cols, rows)
}

#[tauri::command]
pub fn kill_terminal(state: State<'_, Arc<AppState>>, pty_id: String) -> Result<(), String> {
    pty::kill_pty(&*state, &pty_id)
}

/// Both where.exe and Git Bash discovery can hit offline network folders on PATH.
/// Keep the WebView2 message loop free even if Preferences opens directly on Terminal.
#[tauri::command]
pub async fn detect_windows_shells() -> Result<Vec<ShellInfo>, String> {
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(detect_windows_shells_impl)
            .await
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        Ok(vec![])
    }
}

#[cfg(windows)]
fn detect_windows_shells_impl() -> Vec<ShellInfo> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let locate = |name: &str| Command::new("where").creation_flags(CREATE_NO_WINDOW).arg(name).output();
    let mut shells = Vec::new();

    // cmd.exe — always available
    let cmd_path = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string());
    shells.push(ShellInfo {
        id: "cmd".to_string(),
        name: "Command Prompt".to_string(),
        path: cmd_path,
    });

    // powershell.exe — always available on modern Windows
    shells.push(ShellInfo {
        id: "powershell".to_string(),
        name: "Windows PowerShell".to_string(),
        path: "powershell.exe".to_string(),
    });

    // pwsh.exe — PowerShell 7+ (optional install)
    if let Ok(output) = locate("pwsh") {
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout)
                .lines()
                .next()
                .unwrap_or("pwsh.exe")
                .trim()
                .to_string();
            shells.push(ShellInfo {
                id: "pwsh".to_string(),
                name: "PowerShell 7".to_string(),
                path,
            });
        }
    }

    // Git Bash — wherever Git for Windows is installed (windows_setup.rs)
    if let Some(path) = crate::windows_setup::git_bash() {
        shells.push(ShellInfo {
            id: "gitbash".to_string(),
            name: "Git Bash".to_string(),
            path,
        });
    }

    // WSL
    if let Ok(output) = locate("wsl") {
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout)
                .lines()
                .next()
                .unwrap_or("wsl.exe")
                .trim()
                .to_string();
            shells.push(ShellInfo {
                id: "wsl".to_string(),
                name: "WSL".to_string(),
                path,
            });
        }
    }

    shells
}

// --- alacritty_terminal commands ---

/// Scroll terminal display by delta lines (positive = up, negative = down).
#[tauri::command]
pub fn scroll_terminal(
    app_handle: AppHandle,
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    delta: i32,
) -> Result<FrameMeta, String> {
    let mut registry = state.terminal_registry.write();
    let handle = registry.get_mut(&pty_id).ok_or("Terminal not found")?;
    handle.term.scroll_display(Scroll::Delta(delta));
    Ok(handle.emit_frame(&app_handle, &pty_id, false))
}

/// Scroll terminal to an absolute position (0 = bottom/live).
#[tauri::command]
pub fn scroll_terminal_to(
    app_handle: AppHandle,
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    offset: usize,
) -> Result<FrameMeta, String> {
    let mut registry = state.terminal_registry.write();
    let handle = registry.get_mut(&pty_id).ok_or("Terminal not found")?;
    // First scroll to bottom, then scroll up by the desired offset
    handle.term.scroll_display(Scroll::Bottom);
    if offset > 0 {
        handle.term.scroll_display(Scroll::Delta(offset as i32));
    }
    Ok(handle.emit_frame(&app_handle, &pty_id, false))
}

/// Tell Rust whether this terminal's tab is on screen. Hidden tabs get no
/// frames (their xterm has nothing to show them to); showing one again emits a
/// full repaint so xterm catches up in a single write.
#[tauri::command]
pub fn set_terminal_visible(
    app_handle: AppHandle,
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    visible: bool,
) -> Result<(), String> {
    let mut registry = state.terminal_registry.write();
    let handle = registry.get_mut(&pty_id).ok_or("Terminal not found")?;
    // Every `visible: true` repaints in full, not just the hidden→visible edge:
    // a pane that reattaches to a live PTY (window reload, tab moved between
    // panes) mounts an EMPTY xterm while the handle still says visible from the
    // pane it left.
    handle.visible = visible;
    if visible {
        handle.emit_frame(&app_handle, &pty_id, true);
    }
    Ok(())
}

/// The frontend's xterm just reflowed on `terminal.resize(cols, rows)`, which
/// happens the instant a pane changes size while the PTY resize is debounced
/// for up to 400ms behind it. Record xterm's geometry and repaint in full;
/// `emit_frame` keeps repainting in full until the grid catches up, since a
/// delta addressed at the old row count would land on the wrong rows.
#[tauri::command]
pub fn refresh_terminal_frame(
    app_handle: AppHandle,
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    cols: usize,
    rows: usize,
) -> Result<(), String> {
    let mut registry = state.terminal_registry.write();
    let handle = registry.get_mut(&pty_id).ok_or("Terminal not found")?;
    handle.xterm_dims = Some((cols, rows));
    handle.emit_frame(&app_handle, &pty_id, true);
    Ok(())
}

/// Scrollback metadata.
#[derive(serde::Serialize)]
pub struct ScrollInfo {
    pub display_offset: usize,
    pub total_lines: usize,
    pub viewport_rows: usize,
    pub viewport_cols: usize,
}

/// Get scrollback metadata.
#[tauri::command]
pub fn get_terminal_scrollback_info(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
) -> Result<ScrollInfo, String> {
    let registry = state.terminal_registry.read();
    let handle = registry.get(&pty_id).ok_or("Terminal not found")?;
    Ok(ScrollInfo {
        display_offset: handle.term.grid().display_offset(),
        total_lines: handle.term.grid().total_lines(),
        viewport_rows: handle.term.screen_lines(),
        viewport_cols: handle.term.columns(),
    })
}

/// Whether the foreground app has enabled bracketed paste mode (DECSET 2004).
/// Used by the composer dock to decide between paste-wrapping multi-line text
/// (Claude Code, modern readline) and sending raw lines (e.g. macOS bash 3.2).
#[tauri::command]
pub fn terminal_bracketed_paste(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
) -> Result<bool, String> {
    let registry = state.terminal_registry.read();
    let handle = registry.get(&pty_id).ok_or("Terminal not found")?;
    Ok(handle
        .term
        .mode()
        .contains(alacritty_terminal::term::TermMode::BRACKETED_PASTE))
}


/// Whether an agent CLI is still running in a tab (for the mesh readiness check).
/// `agent_running` walks the PTY's local process tree for a claude/codex/gemini
/// process — ground truth for LOCAL agents (no reliance on screen mode / hooks).
/// It's always false for a REMOTE agent (its process lives past the ssh hop), so
/// `ssh_foreground` reports whether the tty's foreground job is an ssh session — a
/// live remote session where the agent is almost certainly still up. Either being
/// true means the tab needs only re-registration (`/maiterm init`), NOT a full
/// ssh+resume replay (which would inject junk into the running agent / nest ssh).
#[tauri::command]
pub async fn get_agent_liveness(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
) -> Result<pty::AgentLiveness, String> {
    // The probe runs `ps -x` (Unix) or sysinfo scans — all blocking.
    // A synchronous command runs on Tauri's main event-loop thread, so the mesh readiness
    // modal's 1s poll loop over every tab would peg the main thread and freeze the whole UI
    // (pinwheel). Offload the blocking work to the blocking pool so the event loop stays free.
    let app_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || pty::get_agent_liveness(&app_state, &pty_id))
        .await
        .map_err(|e| format!("liveness probe failed to run: {}", e))?
}

/// Batched liveness for many tabs at once (Overlord's dormancy triage).
///
/// One call per tab would rebuild the parent→child map and re-run the BFS per tab; the
/// underlying process sweep is TTL-cached but that per-call work is not. Batching keeps a
/// window with dozens of dormant tabs to a single pass. PTYs that no longer exist are
/// simply absent from the result, the same contract as `get_overlord_tab_facts`.
#[tauri::command]
pub async fn get_agent_liveness_batch(
    state: State<'_, Arc<AppState>>,
    pty_ids: Vec<String>,
) -> Result<std::collections::HashMap<String, pty::AgentLiveness>, String> {
    let app_state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut out = std::collections::HashMap::new();
        for pty_id in pty_ids {
            if let Ok(l) = pty::get_agent_liveness(&app_state, &pty_id) {
                out.insert(pty_id, l);
            }
        }
        out
    })
    .await
    .map_err(|e| format!("liveness probe failed to run: {}", e))
}

/// Search the terminal buffer.
#[tauri::command]
pub fn search_terminal(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    query: String,
    case_sensitive: bool,
) -> Result<search::SearchResult, String> {
    let mut registry = state.terminal_registry.write();
    let handle = registry.get_mut(&pty_id).ok_or("Terminal not found")?;
    search::search_buffer(&mut handle.term, &query, case_sensitive)
}

/// Serialize the terminal buffer for persistence.
/// NOTE: Returns Vec<u8> to avoid WebView bridge double-encoding non-ASCII.
/// Prefer `save_terminal_scrollback` which keeps data entirely in Rust.
#[tauri::command]
pub fn serialize_terminal(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
) -> Result<Vec<u8>, String> {
    let registry = state.terminal_registry.read();
    let handle = registry.get(&pty_id).ok_or("Terminal not found")?;
    // Skip serialization when alternate screen is active
    if handle.term.mode().contains(alacritty_terminal::term::TermMode::ALT_SCREEN) {
        return Err("Alternate screen active".to_string());
    }
    Ok(serialize::serialize_buffer(&handle.term).into_bytes())
}

/// Restore scrollback into the terminal buffer.
#[tauri::command]
pub fn restore_terminal_scrollback(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    scrollback: Vec<u8>,
) -> Result<(), String> {
    let mut registry = state.terminal_registry.write();
    let handle = registry.get_mut(&pty_id).ok_or("Terminal not found")?;
    let scrollback_str = String::from_utf8_lossy(&scrollback);
    serialize::restore_scrollback(&mut handle.term, &scrollback_str);
    Ok(())
}

/// Serialize + save scrollback to SQLite in one shot.
/// This is the preferred path for auto-save and shutdown saves.
#[tauri::command]
pub async fn save_terminal_scrollback(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    tab_id: String,
) -> Result<(), String> {
    // Serializing up to 10k lines and writing ~1MB to SQLite is milliseconds of
    // work per tab, every 30s, for every tab with new output. A sync command
    // would do that on the main thread, where every keystroke's write_terminal
    // is queued behind it — the periodic hitch that made typing feel clunky.
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || save_scrollback_blocking(&state, &pty_id, &tab_id))
        .await
        .map_err(|e| e.to_string())?
}

fn save_scrollback_blocking(state: &Arc<AppState>, pty_id: &str, tab_id: &str) -> Result<(), String> {
    let (scrollback, size) = {
        let registry = state.terminal_registry.read();
        let handle = registry.get(pty_id).ok_or("Terminal not found")?;
        if handle.term.mode().contains(alacritty_terminal::term::TermMode::ALT_SCREEN) {
            return Err("Alternate screen active".to_string());
        }
        let size = (handle.term.columns() as u16, handle.term.screen_lines() as u16);
        (serialize::serialize_buffer(&handle.term), size)
    };

    state.scrollback_db.save(tab_id, &scrollback, Some(size))
}

/// Serialize and persist the scrollback of EVERY live terminal across ALL
/// windows, returning how many were saved. The per-window frontend
/// `saveAllScrollback` only sees its own webview's terminals, so an update
/// relaunch triggered from one window would otherwise lose the other windows'
/// buffers (a secondary window comes back with blank terminals). Rust owns every
/// alacritty buffer, so it can flush them all in one pass. Alt-screen terminals
/// (TUI content) are skipped, matching `save_terminal_scrollback`; best-effort
/// per tab, so one failure never blocks the rest.
#[tauri::command]
pub async fn save_all_scrollback(state: State<'_, Arc<AppState>>) -> Result<usize, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        // Snapshot tab→pty pairs up front so the map lock isn't held across serialize.
        let pairs: Vec<(String, String)> = {
            let tab_map = state.tab_pty_map.read();
            tab_map.iter().map(|(t, p)| (t.clone(), p.clone())).collect()
        };

        let mut saved = 0;
        for (tab_id, pty_id) in pairs {
            if save_scrollback_blocking(&state, &pty_id, &tab_id).is_ok() {
                saved += 1;
            }
        }
        if saved > 0 {
            log::info!("save_all_scrollback: flushed {} terminal(s) across all windows", saved);
        }
        saved
    })
    .await
    .map_err(|e| e.to_string())
}

/// Terminal size (cols, rows) recorded with the tab's last scrollback save.
/// Lets background tabs spawn at their real dimensions instead of 80×24 —
/// the later 80×24→fitted width jump makes a running TUI (Claude Code)
/// re-render its transcript into scrollback, leaving permanent duplicates.
#[tauri::command]
pub fn get_saved_terminal_size(
    state: State<'_, Arc<AppState>>,
    tab_id: String,
) -> Result<Option<(u16, u16)>, String> {
    state.scrollback_db.saved_size(&tab_id)
}

/// Restore scrollback from SQLite into the terminal buffer.
#[tauri::command]
pub fn restore_terminal_from_saved(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    tab_id: String,
) -> Result<(), String> {
    let scrollback = state.scrollback_db.load(&tab_id)?;

    if let Some(scrollback) = scrollback {
        let mut registry = state.terminal_registry.write();
        let handle = registry.get_mut(&pty_id).ok_or("Terminal not found")?;
        serialize::restore_scrollback(&mut handle.term, &scrollback);
    }
    Ok(())
}

/// Check if a tab has saved scrollback in SQLite.
#[tauri::command]
pub fn has_saved_scrollback(
    state: State<'_, Arc<AppState>>,
    tab_id: String,
) -> Result<bool, String> {
    state.scrollback_db.has(&tab_id)
}

/// Get plain text from saved scrollback (SQLite) for unmounted terminals.
/// Strips ANSI sequences and returns the last N lines.
#[tauri::command]
pub fn get_saved_scrollback_text(
    state: State<'_, Arc<AppState>>,
    tab_id: String,
    line_count: usize,
) -> Result<Option<String>, String> {
    let scrollback = state.scrollback_db.load(&tab_id)?;
    match scrollback {
        Some(data) => {
            // Strip ANSI escape sequences
            let mut plain = String::with_capacity(data.len());
            let mut chars = data.chars().peekable();
            while let Some(c) = chars.next() {
                if c == '\x1b' {
                    // Skip ESC sequences
                    if let Some(&next) = chars.peek() {
                        if next == '[' {
                            // CSI sequence — skip until letter
                            chars.next();
                            while let Some(&ch) = chars.peek() {
                                chars.next();
                                if ch.is_ascii_alphabetic() || ch == '@' || ch == '`' {
                                    break;
                                }
                            }
                        } else if next == ']' {
                            // OSC sequence — skip until BEL or ST
                            chars.next();
                            while let Some(ch) = chars.next() {
                                if ch == '\x07' {
                                    break;
                                }
                                if ch == '\x1b' {
                                    if chars.peek() == Some(&'\\') {
                                        chars.next();
                                        break;
                                    }
                                }
                            }
                        } else {
                            chars.next(); // Skip single char after ESC
                        }
                    }
                } else {
                    plain.push(c);
                }
            }
            let lines: Vec<&str> = plain.lines().collect();
            let start = lines.len().saturating_sub(line_count);
            let result = lines[start..].join("\n");
            let trimmed = result.trim_end();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
        None => Ok(None),
    }
}

/// Clear the terminal's scrollback history and visible screen.
/// Mimics iTerm2/Terminal.app Cmd+K: clears everything, shell redraws prompt.
#[tauri::command]
pub fn clear_terminal_scrollback(
    app_handle: AppHandle,
    state: State<'_, Arc<AppState>>,
    pty_id: String,
) -> Result<(), String> {
    let mut registry = state.terminal_registry.write();
    let handle = registry.get_mut(&pty_id).ok_or("Terminal not found")?;
    handle.term.scroll_display(Scroll::Bottom);
    // Clear visible screen first (this pushes content into scrollback),
    // then clear scrollback history (removes everything including what was just pushed).
    handle.term.clear_screen(alacritty_terminal::vte::ansi::ClearMode::All);
    handle.term.clear_screen(alacritty_terminal::vte::ansi::ClearMode::Saved);
    // Move cursor to home so shell prompt redraws at top
    handle.term.goto(0, 0);
    // Emit a frame immediately so the frontend sees the cleared state
    handle.emit_frame(&app_handle, &pty_id, false);
    Ok(())
}

/// Get text from the terminal grid at the given coordinates.
/// Used to read text from scrollback when the user selects while scrolled up.
#[tauri::command]
pub fn get_terminal_selection_text(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    start_x: usize,
    start_y: i32,
    end_x: usize,
    end_y: i32,
) -> Result<String, String> {
    let registry = state.terminal_registry.read();
    let handle = registry.get(&pty_id).ok_or("Terminal not found")?;
    let grid = handle.term.grid();
    let num_cols = handle.term.columns();

    let mut text = String::new();
    let mut line = alacritty_terminal::index::Line(start_y);
    let end_line = alacritty_terminal::index::Line(end_y);

    while line <= end_line {
        let start_col = if line.0 == start_y { start_x } else { 0 };
        let end_col = if line.0 == end_y { end_x } else { num_cols.saturating_sub(1) };

        // Bounds check
        if line < grid.topmost_line() || line > grid.bottommost_line() {
            line += 1;
            continue;
        }

        let row = &grid[line];
        for col in start_col..=end_col {
            if col >= num_cols {
                break;
            }
            let cell = &row[alacritty_terminal::index::Column(col)];
            if cell.c != '\0' && !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                text.push(cell.c);
            }
        }

        if line < end_line {
            // Trim trailing spaces on this line, then add newline
            let trimmed = text.trim_end_matches(' ');
            text = trimmed.to_string();
            text.push('\n');
        }

        line += 1;
    }

    Ok(text)
}

/// Get recent plain text from the terminal buffer (last N lines).
/// Used by MCP getTabContext to read terminal output without going through the WebView.
#[tauri::command]
pub fn get_terminal_recent_text(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    line_count: usize,
) -> Result<String, String> {
    recent_text(&state, &pty_id, line_count)
}

/// Plain-API core for `get_terminal_recent_text` so backend-internal callers (e.g. the
/// maiLink bridge) can read recent terminal text without a Tauri `State` handle.
pub fn recent_text(
    state: &AppState,
    pty_id: &str,
    line_count: usize,
) -> Result<String, String> {
    let registry = state.terminal_registry.read();
    let handle = registry.get(pty_id).ok_or("Terminal not found")?;
    let grid = handle.term.grid();
    let num_cols = handle.term.columns();

    // bottommost_line is the last line in the grid (viewport bottom)
    let bottom = grid.bottommost_line();
    let top = grid.topmost_line();

    // Walk backwards from bottom to find the last non-empty line
    let mut last_used = bottom;
    while last_used > top {
        let row = &grid[last_used];
        let mut empty = true;
        for col in 0..num_cols {
            let cell = &row[alacritty_terminal::index::Column(col)];
            if cell.c != ' ' && cell.c != '\0' {
                empty = false;
                break;
            }
        }
        if !empty {
            break;
        }
        last_used -= 1;
    }

    // Calculate start line
    let start_line = std::cmp::max(top, last_used - (line_count as i32 - 1));

    let mut lines = Vec::new();
    let mut line = start_line;
    while line <= last_used {
        let mut row_text = String::new();
        if line >= top && line <= bottom {
            let row = &grid[line];
            for col in 0..num_cols {
                let cell = &row[alacritty_terminal::index::Column(col)];
                if cell.c != '\0' && !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    row_text.push(cell.c);
                }
            }
        }
        lines.push(row_text.trim_end().to_string());
        line += 1;
    }

    Ok(lines.join("\n"))
}

// --- Selection commands ---

/// Convert viewport-relative (col, row) to absolute grid Point.
/// viewport_row 0 = top of visible area.
fn viewport_to_point(col: usize, viewport_row: usize, display_offset: usize) -> Point {
    Point::new(Line(viewport_row as i32 - display_offset as i32), Column(col))
}

fn parse_side(side: &str) -> Side {
    if side == "right" { Side::Right } else { Side::Left }
}

fn parse_selection_type(ty: &str) -> SelectionType {
    match ty {
        "block" => SelectionType::Block,
        "semantic" => SelectionType::Semantic,
        "lines" => SelectionType::Lines,
        _ => SelectionType::Simple,
    }
}

/// Start a new selection at the given viewport position.
#[tauri::command]
pub fn start_selection(
    app_handle: AppHandle,
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    col: usize,
    row: usize,
    side: String,
    selection_type: String,
) -> Result<FrameMeta, String> {
    let mut registry = state.terminal_registry.write();
    let handle = registry.get_mut(&pty_id).ok_or("Terminal not found")?;
    let display_offset = handle.term.grid().display_offset();
    let point = viewport_to_point(col, row, display_offset);
    handle.selection = Some(Selection::new(
        parse_selection_type(&selection_type),
        point,
        parse_side(&side),
    ));
    Ok(handle.emit_frame(&app_handle, &pty_id, false))
}

/// Update the end of the current selection.
#[tauri::command]
pub fn update_selection(
    app_handle: AppHandle,
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    col: usize,
    row: usize,
    side: String,
) -> Result<FrameMeta, String> {
    let mut registry = state.terminal_registry.write();
    let handle = registry.get_mut(&pty_id).ok_or("Terminal not found")?;
    let display_offset = handle.term.grid().display_offset();
    let point = viewport_to_point(col, row, display_offset);
    if let Some(ref mut sel) = handle.selection {
        sel.update(point, parse_side(&side));
    }
    Ok(handle.emit_frame(&app_handle, &pty_id, false))
}

/// Clear the current selection.
#[tauri::command]
pub fn clear_selection(
    app_handle: AppHandle,
    state: State<'_, Arc<AppState>>,
    pty_id: String,
) -> Result<FrameMeta, String> {
    let mut registry = state.terminal_registry.write();
    let handle = registry.get_mut(&pty_id).ok_or("Terminal not found")?;
    handle.selection = None;
    Ok(handle.emit_frame(&app_handle, &pty_id, false))
}

/// Copy the current selection text.
#[tauri::command]
pub fn copy_selection(
    state: State<'_, Arc<AppState>>,
    pty_id: String,
) -> Result<Option<String>, String> {
    let mut registry = state.terminal_registry.write();
    let handle = registry.get_mut(&pty_id).ok_or("Terminal not found")?;
    // Temporarily set term.selection so selection_to_string() can extract text
    handle.term.selection = handle.selection.clone();
    let text = handle.term.selection_to_string();
    handle.term.selection = None;
    Ok(text)
}

/// Select all content in the terminal buffer.
#[tauri::command]
pub fn select_all(
    app_handle: AppHandle,
    state: State<'_, Arc<AppState>>,
    pty_id: String,
) -> Result<FrameMeta, String> {
    let mut registry = state.terminal_registry.write();
    let handle = registry.get_mut(&pty_id).ok_or("Terminal not found")?;
    let top = handle.term.topmost_line();
    let bottom = handle.term.bottommost_line();
    let last_col = handle.term.last_column();
    let mut sel = Selection::new(
        SelectionType::Simple,
        Point::new(top, Column(0)),
        Side::Left,
    );
    sel.update(Point::new(bottom, last_col), Side::Right);
    handle.selection = Some(sel);
    Ok(handle.emit_frame(&app_handle, &pty_id, false))
}

/// Scroll the viewport while maintaining an active selection, updating the
/// selection endpoint to the edge of the viewport in the scroll direction.
#[tauri::command]
pub fn scroll_selection(
    app_handle: AppHandle,
    state: State<'_, Arc<AppState>>,
    pty_id: String,
    delta: i32,
    col: usize,
) -> Result<FrameMeta, String> {
    let mut registry = state.terminal_registry.write();
    let handle = registry.get_mut(&pty_id).ok_or("Terminal not found")?;
    handle.term.scroll_display(Scroll::Delta(delta));
    // Update selection endpoint to the edge row in the scroll direction
    let display_offset = handle.term.grid().display_offset();
    let edge_row = if delta > 0 { 0 } else { handle.term.screen_lines() - 1 };
    let point = viewport_to_point(col, edge_row, display_offset);
    if let Some(ref mut sel) = handle.selection {
        sel.update(point, if delta > 0 { Side::Left } else { Side::Right });
    }
    Ok(handle.emit_frame(&app_handle, &pty_id, false))
}
