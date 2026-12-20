use std::fs;
use std::path::PathBuf;

/// The `/maiterm-statusline` skill: its SKILL.md and helper scripts, bundled into the
/// binary at build time from the canonical sources in `src-tauri/resources/`.
/// Shared with the remote (SSH) install path via `get_maiterm_skill_scripts`.
///
/// It is its own skill, not only a `/maiterm statusline` subcommand, so that typing
/// "statusline" suggests it: people typed `/statusline` and got Claude Code's built-in,
/// which copies the shell prompt and leaves out branch, model, effort and context.
pub const STATUSLINE_SKILL_MD: &str =
    include_str!("../../resources/maiterm-statusline-skill/SKILL.md");
pub const STATUSLINE_SETUP_SCRIPT: &str =
    include_str!("../../resources/maiterm-statusline-skill/bin/setup-statusline.sh");
pub const STATUSLINE_PAYLOAD_SCRIPT: &str =
    include_str!("../../resources/maiterm-statusline-skill/bin/statusline-command.sh");

/// The `/maiterm` skill body (SKILL.md). Single canonical source bundled at build
/// time and shared with the remote (SSH) install via `get_maiterm_skill_scripts`,
/// so the local and remote skill never drift. Trailing `$ARGUMENTS` is the slash-
/// command argument placeholder Claude substitutes.
pub const MAITERM_SKILL_MD: &str =
    include_str!("../../resources/maiterm-skill/SKILL.md");

/// The Codex hook shim. Codex command-hooks run this script, which forwards the hook
/// event (JSON on stdin) to the local MCP server's /hooks?runtime=codex endpoint.
/// Bundled here and installed by CodexRegistrar; shipped to the remote install too.
#[allow(dead_code)]
pub const AGENT_HOOK_SHIM: &str =
    include_str!("../../resources/maiterm-skill/bin/agent-hook.sh");

fn mcp_server_key() -> &'static str {
    crate::state::agent_runtime::mcp_server_name(crate::state::AgentRuntime::Claude)
}

/// The pre-rebrand server key for THIS build flavor. We strip it from
/// `~/.claude.json` whenever we (re)write our own entry, so updating across the
/// aiterm→maiterm rename leaves no dead duplicate server dialing a stale port.
/// Flavor-specific on purpose: prod removes only `aiterm`, dev only `aiterm-dev`,
/// so the two never clobber each other's registration.
fn legacy_mcp_server_key() -> &'static str {
    if cfg!(debug_assertions) { "aiterm-dev" } else { "aiterm" }
}

/// Check if a process is alive by PID.
#[cfg(unix)]
fn is_process_alive(pid: u32) -> bool {
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

#[cfg(windows)]
fn is_process_alive(pid: u32) -> bool {
    use std::process::Command;
    Command::new("tasklist")
        .args(["/FI", &format!("PID eq {}", pid), "/NH"])
        .output()
        .map(|o| {
            let out = String::from_utf8_lossy(&o.stdout);
            !out.contains("No tasks") && out.contains(&pid.to_string())
        })
        .unwrap_or(false)
}

/// A lockfile is live when its owning process is running — or, for tunnel
/// lockfiles written into ~/.claude/ide by a *peer* maiTerm's SSH-bridge
/// remote setup (this machine was the ssh target; the lockfile has `pid: 0`
/// because the listener is sshd's reverse-tunnel port, not a local process),
/// when the port still accepts connections. pid 0 must never take the pid
/// path: kill(0, 0) signals our own process group and always succeeds, which
/// made tunnel lockfiles — and their hook entries — immortal after the
/// tunnel died (the 61720 ECONNREFUSED incident).
fn lockfile_is_live(pid: u64, port: u16) -> bool {
    if pid > 0 {
        return is_process_alive(pid as u32);
    }
    port_is_listening(port)
}

fn port_is_listening(port: u16) -> bool {
    use std::net::{SocketAddr, TcpStream};
    if port == 0 {
        return false;
    }
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(250)).is_ok()
}

fn ide_lock_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".claude").join("ide"))
}

pub(crate) fn claude_settings_path() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".claude.json"))
}

/// Path to Claude Code user settings: ~/.claude/settings.json
fn claude_user_settings_path() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".claude").join("settings.json"))
}

pub fn write_lockfile(port: u16, auth: &str, workspace_folders: Vec<String>, hooks_enabled: bool) -> Result<(), String> {
    let dir = ide_lock_dir().ok_or("Could not determine home directory")?;
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create lock dir: {}", e))?;

    let lock_path = dir.join(format!("{}.lock", port));
    let content = serde_json::json!({
        "pid": std::process::id(),
        "workspaceFolders": workspace_folders,
        "ideName": crate::APP_DISPLAY_NAME,
        "ideVersion": crate::APP_VERSION,
        "transport": "ws",
        "authToken": auth,
        "serverPort": port,
    });

    let json = serde_json::to_string_pretty(&content).map_err(|e| e.to_string())?;
    fs::write(&lock_path, json).map_err(|e| format!("Failed to write lock file: {}", e))?;
    log::info!("Wrote Claude Code lock file at {:?}", lock_path);

    // Also register as a named MCP server so Claude exposes our full tool list
    if let Err(e) = write_mcp_settings(port, auth) {
        log::warn!("Failed to write MCP settings: {}", e);
    }

    // Register hooks in ~/.claude/settings.json (gated on preference)
    if hooks_enabled {
        if let Err(e) = write_hook_settings(port, auth) {
            log::warn!("Failed to write hook settings: {}", e);
        }
    }

    // Install /maiterm skill for fast slash-command access
    if let Err(e) = write_aiterm_skill() {
        log::warn!("Failed to write aiterm skill: {}", e);
    }

    Ok(())
}

pub fn delete_lockfile(port: u16, auth: &str) {
    // Clean up hooks first (needs both port and auth)
    if let Err(e) = remove_hook_settings(port, auth) {
        log::warn!("Failed to remove hook settings: {}", e);
    }
    if let Some(dir) = ide_lock_dir() {
        let lock_path = dir.join(format!("{}.lock", port));
        if let Err(e) = fs::remove_file(&lock_path) {
            log::warn!("Failed to delete lock file {:?}: {}", lock_path, e);
        } else {
            log::info!("Deleted Claude Code lock file {:?}", lock_path);
        }
    }

    if let Err(e) = remove_mcp_settings() {
        log::warn!("Failed to remove MCP settings: {}", e);
    }

    remove_aiterm_skill();
}

/// The expected `mcpServers.<key>` value pointing at our live server.
///
/// `x-maiterm-tab` is expanded by the agent runtime from the tab's own PTY environment,
/// so every MCP request arrives already naming its tab and the server can bind affinity
/// without waiting for the agent to call `initSession` (see `server::TAB_ID_HEADER`). A
/// runtime that doesn't expand `${...}`, or a shell with the var unset, sends the literal
/// placeholder — verified NOT to drop the server — which the reader rejects, leaving the
/// pre-header behavior intact.
fn expected_mcp_entry(port: u16, auth: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "http",
        "url": format!("http://127.0.0.1:{}/mcp", port),
        "headers": {
            "x-claude-code-ide-authorization": auth,
            "x-maiterm-tab": "${MAITERM_TAB_ID}",
            // Which maiTerm runs the tab. Both flavors' entries sit side by side in this file,
            // so every agent connects to the other one too; that one offers it no tools
            // (`server::from_other_instance`). Same gate the hooks use (`$MAITERM_PORT`).
            "x-maiterm-port": "${MAITERM_PORT}"
        }
    })
}

/// Atomically set `mcpServers.<key>` to `entry`, preserving the rest of the file. Through
/// `json_file`, like every maiTerm edit of `.claude.json`: the Hive's trust writes edit the same
/// file, and a rename from a copy read before one of them would drop it.
fn put_mcp_entry(path: &PathBuf, entry: serde_json::Value) -> Result<(), String> {
    let apply = |settings: &mut serde_json::Value| -> Result<(), String> {
        let mcp_servers = settings
            .as_object_mut()
            .ok_or("settings.json is not an object")?
            .entry("mcpServers")
            .or_insert(serde_json::json!({}));
        mcp_servers[mcp_server_key()] = entry.clone();
        // Rebrand migration: drop the legacy aiterm/aiterm-dev key for this flavor so
        // the rename doesn't leave a stale duplicate server behind in ~/.claude.json.
        if let Some(obj) = mcp_servers.as_object_mut() {
            obj.remove(legacy_mcp_server_key());
        }
        Ok(())
    };
    if !path.exists() {
        let mut settings = serde_json::json!({});
        apply(&mut settings)?;
        let json = serde_json::to_vec_pretty(&settings).map_err(|e| e.to_string())?;
        let _serial = crate::util::json_file::write_lock();
        crate::util::json_file::replace_if_unchanged(path, None, &json).map_err(|e| format!("Cannot update settings.json: {}", e))?;
        return Ok(());
    }
    let mut failed = None;
    crate::util::json_file::update_file(path, |raw| {
        // A file that doesn't parse may be the `claude` CLI's half-written save: never written
        // over (it would keep only `mcpServers`); the 30 s re-assert tries again.
        let Ok(mut settings) = serde_json::from_slice::<serde_json::Value>(raw) else {
            failed = Some("~/.claude.json isn't valid JSON right now, so it was left alone".to_string());
            return None;
        };
        if let Err(e) = apply(&mut settings) {
            failed = Some(e);
            return None;
        }
        serde_json::to_vec_pretty(&settings).ok()
    })
    .map_err(|e| format!("Cannot update settings.json: {}", e))?;
    failed.map_or(Ok(()), Err)
}

/// Write an `mcpServers.aiterm` entry into ~/.claude.json so Claude
/// Code CLI exposes our full tool list (not filtered by IDE name).
fn write_mcp_settings(port: u16, auth: &str) -> Result<(), String> {
    let path = claude_settings_path().ok_or("Could not determine home directory")?;
    put_mcp_entry(&path, expected_mcp_entry(port, auth))?;
    log::info!("Registered {} MCP server in ~/.claude.json (port {})", mcp_server_key(), port);
    propagate_to_account_roots();
    Ok(())
}

/// Push a fresh `~/.claude.json` into every managed account root (docs/login.md §5.4).
///
/// **Our MCP entry is an ephemeral port and a per-launch token**, so a root seeded when the
/// account was created dials a dead port from the next launch onward — every managed tab then
/// reports the maiTerm MCP server as failed while an unmanaged tab works. The roots keep their
/// own copy of that file rather than a symlink (it also carries their identity), so they only
/// track it when something pushes. This is that push, and it belongs next to every write of the
/// entry rather than on the tab-spawn path: the trigger is "the config changed", not "a tab
/// started", and tabs already open pick it up on their next session.
///
/// Cheap when nothing moved: `merge_json` compares the rendered result and skips the write.
pub(crate) fn propagate_to_account_roots() {
    let Some(home) = dirs::home_dir() else { return };
    // Off the async executor. One caller is the 30s re-assert, which runs on a tokio task, and
    // this is N × (200KB read + parse + render + write) of blocking I/O — the repo's rule since
    // the mesh pinwheel. `spawn` rather than `block_on` so the timer is never held up by it.
    tauri::async_runtime::spawn(async move {
        let result = tauri::async_runtime::spawn_blocking(move || {
            crate::accounts::resync_roots(crate::accounts::Runtime::Claude, &home)
        })
        .await;
        match result {
            Ok(Ok(0)) => {}
            Ok(Ok(n)) => {
                log::debug!("Resynced {n} managed account root(s) after an MCP settings write")
            }
            Ok(Err(e)) => log::warn!("Resyncing managed account roots failed: {e}"),
            Err(e) => log::warn!("Managed account resync task failed: {e}"),
        }
    });
}

/// `~/.claude.json`'s mtime at the last check, so an unchanged file costs one `stat` per tick.
static LAST_HOME_MTIME: parking_lot::Mutex<Option<std::time::SystemTime>> = parking_lot::Mutex::new(None);

/// Resync the account roots when `~/.claude.json` changed since the previous call. The first
/// call only records the mtime: startup already pushed through `write_mcp_settings`.
fn propagate_if_home_changed(path: &PathBuf) {
    let Ok(mtime) = fs::metadata(path).and_then(|m| m.modified()) else { return };
    let previous = LAST_HOME_MTIME.lock().replace(mtime);
    if previous.is_some_and(|p| p != mtime) {
        propagate_to_account_roots();
    }
}

/// Re-assert `mcpServers.<key>` in ~/.claude.json *only if it has drifted* from
/// the live port/transport/token. `~/.claude.json` is co-owned by the `claude`
/// CLI, which rewrites the whole file on its own events — a long-lived session
/// holding a stale in-memory copy can clobber our startup registration, leaving
/// Claude Code dialing a dead port forever (we otherwise only write at startup).
/// Called on a timer so a clobber self-heals within one tick. Returns `Ok(true)`
/// when a repair was written, `Ok(false)` when the entry was already correct.
pub fn ensure_mcp_settings(port: u16, auth: &str) -> Result<bool, String> {
    let path = claude_settings_path().ok_or("Could not determine home directory")?;
    let expected = expected_mcp_entry(port, auth);

    // Cheap read-only check: skip the write (and its disk churn / file-watcher
    // wakeups) when our entry already matches. Object equality is key-order
    // independent, so transport/url/header reordering won't trigger a rewrite.
    if path.exists() {
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(settings) = serde_json::from_str::<serde_json::Value>(&raw) {
                if settings.get("mcpServers").and_then(|m| m.get(mcp_server_key())) == Some(&expected) {
                    // Our entry is fine, but the file is not only ours: the OTHER build flavor
                    // rewrites its own entry (`maiterm` vs `maiterm-dev`, a new port and token
                    // every launch) and never resyncs OUR account roots — only its own. Without
                    // this, a prod-managed tab dials the dev server's previous port until prod
                    // itself next writes. Push whenever the file moved since we last looked.
                    propagate_if_home_changed(&path);
                    return Ok(false);
                }
            }
        }
    }

    put_mcp_entry(&path, expected)?;
    log::info!(
        "Re-asserted {} MCP server in ~/.claude.json (port {}) — entry was missing or had drifted",
        mcp_server_key(),
        port
    );
    // Managed account roots hold their own copy of this file, so a drift repair has to reach
    // them too — otherwise they keep the port the `claude` CLI just clobbered.
    propagate_to_account_roots();
    Ok(true)
}

/// Remove the MCP server entry from ~/.claude.json on shutdown.
fn remove_mcp_settings() -> Result<(), String> {
    let path = claude_settings_path().ok_or("Could not determine home directory")?;
    if !path.exists() {
        return Ok(());
    }

    // Through `json_file` (see `put_mcp_entry`).
    let changed = crate::util::json_file::update_file(&path, |raw| {
        // Unparseable: left alone (see `put_mcp_entry`). Nothing to remove: no write.
        let mut settings: serde_json::Value = serde_json::from_slice(raw).ok()?;
        let mcp_servers = settings.get_mut("mcpServers").and_then(|v| v.as_object_mut())?;
        mcp_servers.remove(mcp_server_key());
        // Also strip the legacy aiterm/aiterm-dev key (rebrand migration).
        mcp_servers.remove(legacy_mcp_server_key());
        // Remove the mcpServers key entirely if now empty
        if mcp_servers.is_empty() {
            settings.as_object_mut()?.remove("mcpServers");
        }
        serde_json::to_vec_pretty(&settings).ok()
    })
    .map_err(|e| format!("Cannot update settings.json: {}", e))?;

    if changed {
        log::info!("Removed {} MCP server from ~/.claude.json", mcp_server_key());
    }
    Ok(())
}

/// Build the hook URL marker used to identify our hook entries.
fn hook_url_marker(port: u16) -> String {
    format!("http://127.0.0.1:{}/hooks", port)
}

/// Hook events we register only when this machine's Claude knows them.
///
/// Claude Code ignores a hook event it doesn't know, but it says so in a "Settings Warning"
/// dialog at startup (verified on 2.1.283: `Unknown hook event "…" was ignored`), and that dialog
/// holds every launch before any session exists: the SessionStart hook never ran behind it. So
/// one event too new for the installed Claude turns every session start into a dialog.
///
/// Only events recent enough for that to be a real risk belong here. PermissionRequest,
/// PostToolUseFailure and SubagentStop are about a year old, and gating them on a probe that
/// can fail (maiTerm can't find an nvm-only Claude from a Finder launch) cost the
/// permission-prompt ledger while protecting nobody.
const NEWER_HOOK_EVENTS: &[&str] = &["PreModelSwitch", "StopFailure"];

/// Which of `NEWER_HOOK_EVENTS` EVERY Claude maiTerm can find knows.
///
/// The evidence is the event's name in the Claude executable itself: the native build embeds its
/// JS, and an npm install's `claude` resolves to `cli.js`. EVERY, because a tab runs whichever
/// `claude` its login shell finds, and maiTerm, perhaps launched from Finder with launchd's PATH,
/// can't see which. An older npm install beside a newer native one must turn the event off, not
/// on. None found means none: a missing event costs the model-switch skip, an unknown one a
/// dialog on every launch. Known gap: a Claude maiTerm can't find at all (an nvm-only install)
/// isn't counted.
///
/// Cached against every copy's path, size and mtime, because the drift check calls this every
/// 30s and a binary is ~220 MB. A release-build scan stops at the first sighting, about 20 ms.
fn events_installed_claude_knows() -> Vec<&'static str> {
    events_every_claude_knows(NEWER_HOOK_EVENTS)
}

/// `events_installed_claude_knows` for any list of event names: the Hive's command hooks gate
/// their own recent events (hive/settings.rs) by the same rule. Cached per list.
pub(crate) fn events_every_claude_knows(names: &'static [&'static str]) -> Vec<&'static str> {
    use std::sync::Mutex;
    type Key = Vec<(PathBuf, u64, Option<std::time::SystemTime>)>;
    type Cache = Vec<(&'static [&'static str], Key, Vec<&'static str>)>;
    static CACHE: Mutex<Cache> = Mutex::new(Vec::new());

    let mut key: Key = Vec::new();
    for p in crate::accounts::cli_candidates(crate::accounts::Runtime::Claude.profile()) {
        let Ok(real) = fs::canonicalize(&p) else { continue };
        let Ok(meta) = fs::metadata(&real) else { continue };
        let entry = (real, meta.len(), meta.modified().ok());
        if !key.contains(&entry) {
            key.push(entry);
        }
    }
    if key.is_empty() {
        return Vec::new();
    }
    if let Some((_, _, known)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(n, k, _)| *n == names && *k == key) {
        return known.clone();
    }

    let mut known: Vec<&'static str> = names.to_vec();
    for (path, _, _) in &key {
        let here = fs::File::open(path)
            .map(|f| names_found_in(f, names, 8 << 20))
            .unwrap_or_default();
        log::info!("Claude at {} knows hook events {:?}", path.display(), here);
        known.retain(|e| here.contains(e));
    }
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|(n, _, _)| *n != names);
    cache.push((names, key, known.clone()));
    known
}

/// Whether `hooks` holds an entry of ours for a newer event that `expected` leaves out.
fn stale_newer_event_entry(
    hooks: &serde_json::Map<String, serde_json::Value>,
    expected: &serde_json::Value,
    hooks_url: &str,
) -> bool {
    NEWER_HOOK_EVENTS.iter().any(|event| {
        expected.get(*event).is_none()
            && hooks
                .get(*event)
                .and_then(|v| v.as_array())
                .is_some_and(|arr| arr.iter().any(|e| entry_matches_url(e, hooks_url)))
    })
}

/// Which of `names` occur in the stream, reading `chunk` bytes at a time. Each chunk carries the
/// previous one's tail, so a name split across a boundary is still found; stops early once every
/// name has been seen.
fn names_found_in(mut r: impl std::io::Read, names: &[&'static str], chunk: usize) -> Vec<&'static str> {
    let finders: Vec<_> = names.iter().map(|e| memchr::memmem::Finder::new(e.as_bytes())).collect();
    let overlap = names.iter().map(|e| e.len()).max().unwrap_or(0);
    let mut found = vec![false; names.len()];
    let mut buf: Vec<u8> = Vec::new();
    let mut block = vec![0u8; chunk.max(1)];
    loop {
        let n = match r.read(&mut block) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        buf.extend_from_slice(&block[..n]);
        for (i, finder) in finders.iter().enumerate() {
            if !found[i] && finder.find(&buf).is_some() {
                found[i] = true;
            }
        }
        if found.iter().all(|&x| x) {
            break;
        }
        let keep = buf.len().saturating_sub(overlap);
        buf.drain(..keep);
    }
    names.iter().zip(&found).filter(|(_, &f)| f).map(|(e, _)| *e).collect()
}

/// Build the hook entries we register, keyed by event name. Shared by
/// `write_hook_settings` (install) and `hooks_are_current` (reassert drift
/// check) so the two can never disagree about what "our hooks" look like.
fn build_our_hooks(port: u16, auth: &str) -> serde_json::Value {
    let hooks_url = hook_url_marker(port);

    // SessionStart command hook. It is the only hook that runs INSIDE the tab's shell, so it
    // is the only one that can see `$MAITERM_TAB_ID` — which is why it, not the http hook,
    // forwards the event to us with the tab attached (`?tab_id=`). That POST is what links
    // session → tab without the agent calling initSession: a resumed agent takes no turn
    // until its human types, so anything that waits on a tool call waits forever.
    //
    // It captures stdin ONCE (`cat` is not re-readable), re-uses it for both the session-id
    // extraction and the POST body, and echoes only on stdout — stdout becomes the agent's
    // SessionStart context, so curl is silenced and its reply (the standing instructions the
    // server tailors to this tab) is captured instead.
    //
    // `--max-time` is not optional: on a bridged host this URL is a reverse tunnel, and a
    // zombie tunnel port accepts the connect and then never answers, which would hang the
    // hook until its 5s timeout on every single session start.
    //
    // Gate on $MAITERM_PORT matching our port to prevent dev/prod cross-talk. When
    // $MAITERM_TAB_ID is absent (tmux/su shells) the whole block is skipped and the http
    // hook's pending-pool path still runs, exactly as before.
    //
    // Both command hooks stand down under `$MAITERM_VIA_MOD`, which the maiterm-tab mod sets
    // in the Claude process once it has taken the tab's events over (claude_code/claude_mod.rs):
    // the mod then sends this event itself and adds the priming as SessionStart context, and a
    // second copy here would prime the agent twice.
    let mcp_key = mcp_server_key();
    let session_start_cmd = format!(
        "[ -z \"$MAITERM_VIA_MOD\" ] && \
         {{ [ \"$MAITERM_PORT\" = \"{port}\" ] || [ -z \"$MAITERM_PORT\" ]; }} && \
         [ -n \"$MAITERM_TAB_ID\" ] && {{ \
         MAITERM_IN=$(cat); \
         MAITERM_SID=$(printf '%s' \"$MAITERM_IN\" | sed -n 's/.*\"session_id\" *: *\"\\([^\"]*\\)\".*/\\1/p' | head -1); \
         MAITERM_PRIME=$(curl -s --connect-timeout 2 --max-time 4 \
         -H \"x-claude-code-ide-authorization: {auth}\" -H 'content-type: application/json' \
         --data-binary \"$MAITERM_IN\" \
         \"http://127.0.0.1:{port}/hooks?tab_id=$MAITERM_TAB_ID&prime=1\" 2>/dev/null); \
         printf '%s%s\\n' 'Your maiTerm tab ID is '\"$MAITERM_TAB_ID\"'. Your session ID is '\"$MAITERM_SID\"'. \
maiTerm already knows this tab and session; you do NOT need to initialize. Only if a maiTerm tool answers that it does not know your tab, call the {mcp_key} initSession tool with this tabId and sessionId to re-bind.' \"$MAITERM_PRIME\"; \
         }} || true",
        port = port,
        auth = auth,
        mcp_key = mcp_key,
    );

    // SessionEnd command hook: the mirror of the SessionStart one, and for the same reason —
    // only a hook running in the tab's own shell can say WHICH tab ended. Without it a
    // SessionEnd is anonymous, and for a session claimed by two tabs (a reload clone
    // plain-resuming the original's session id) an anonymous end cannot be told from the live
    // one, so the server has to leave the mapping alone. This makes the common case decidable.
    // No echo: stdout at session end is not injected anywhere.
    let session_end_cmd = format!(
        "[ -z \"$MAITERM_VIA_MOD\" ] && \
         {{ [ \"$MAITERM_PORT\" = \"{port}\" ] || [ -z \"$MAITERM_PORT\" ]; }} && \
         [ -n \"$MAITERM_TAB_ID\" ] && {{ \
         MAITERM_IN=$(cat); \
         curl -s -o /dev/null --connect-timeout 2 --max-time 4 \
         -H \"x-claude-code-ide-authorization: {auth}\" -H 'content-type: application/json' \
         --data-binary \"$MAITERM_IN\" \
         \"http://127.0.0.1:{port}/hooks?tab_id=$MAITERM_TAB_ID\" 2>/dev/null; \
         }} || true",
        port = port,
        auth = auth,
    );

    let http_hook = |url: &str| -> serde_json::Value {
        serde_json::json!([{
            "matcher": "",
            "hooks": [{
                "type": "http",
                "url": url,
                "headers": {
                    "x-claude-code-ide-authorization": auth
                }
            }]
        }])
    };

    let mut hooks = serde_json::json!({
        "SessionStart": [
            // Command hook: echo tab ID into Claude's context + background curl for tab mapping
            {
                "matcher": "",
                "hooks": [{
                    "type": "command",
                    "command": session_start_cmd,
                    "timeout": 5
                }]
            },
            // HTTP hook: sends full event JSON (session_id, cwd) for session tracking
            {
                "matcher": "",
                "hooks": [{
                    "type": "http",
                    "url": &hooks_url,
                    "headers": {
                        "x-claude-code-ide-authorization": auth
                    }
                }]
            }
        ],
        "SessionEnd": serde_json::json!([
            { "matcher": "", "hooks": [{ "type": "command", "command": session_end_cmd, "timeout": 5 }] },
            { "matcher": "", "hooks": [{ "type": "http", "url": &hooks_url, "headers": { "x-claude-code-ide-authorization": auth } }] }
        ]),
        "Notification": http_hook(&hooks_url),
        "Stop": http_hook(&hooks_url),
        "UserPromptSubmit": http_hook(&hooks_url),
        "PreToolUse": http_hook(&hooks_url),
        "PostToolUse": http_hook(&hooks_url),
        // These three only feed the permission-prompt ledger (claude_code/gate.rs).
        // PermissionRequest says WHICH call is asking — the Notification never does. A failed
        // call and a finished subagent are the ends that would otherwise leave a call "in
        // flight" forever. The server answers PermissionRequest with the same empty 200 that
        // PreToolUse — equally able to allow or deny — has always had, and PreToolUse has never
        // decided anything that way, so the human is still the one asked.
        "PermissionRequest": http_hook(&hooks_url),
        "PostToolUseFailure": http_hook(&hooks_url),
        // The one hook whose REPLY matters: `allow` skips Claude's "Switch model?" confirm in a
        // maiTerm tab. See the PreModelSwitch branch at the top of `hooks_handler`.
        "PreModelSwitch": http_hook(&hooks_url),
        "SubagentStop": http_hook(&hooks_url),
        "PreCompact": http_hook(&hooks_url),
        // Sent instead of Stop when an API error ends the turn (an expired login): without it the
        // tab stayed Active after the turn was over.
        "StopFailure": http_hook(&hooks_url)
    });
    // Only events the installed Claude knows — see NEWER_HOOK_EVENTS for why one it doesn't
    // costs a dialog on every launch.
    let known = events_installed_claude_knows();
    if let Some(map) = hooks.as_object_mut() {
        map.retain(|event, _| !NEWER_HOOK_EVENTS.contains(&event.as_str()) || known.contains(&event.as_str()));
    }
    hooks
}

/// Stable signature of maiTerm's SessionStart *command* hook — the entry that echoes
/// the tab id and tells the agent to call initSession. This exact phrase appears in
/// BOTH the current (`MAITERM_`) command and the legacy (`AITERM_`) one, and is far
/// too specific to collide with a user hook. Matching on content (not the tunnel port
/// it gates on, nor a URL it doesn't have) is what lets re-install both DEDUP our own
/// command hook and SWEEP a stale pre-rename hook. The pre-rename hook matters: once a
/// new-build shell stops exporting `$AITERM_TAB_ID`, that hook's `[ -z "$AITERM_TAB_ID" ]`
/// fallback fires, sources `~/.aiterm`, and emits a phantom tab id into the agent's
/// SessionStart context — a failed initSession followed by a recovery dance.
const MAITERM_CMD_HOOK_MARKER: &str = "initSession tool with this tabId";

/// Second signature for our command hooks. The SessionEnd one echoes nothing — nothing
/// consumes stdout at session end — so it carries no phrase to match on, and it has no `url`
/// field either (it is a command hook). Without a signature the merge could not recognise it
/// as ours, and every 30s re-assert would append another copy: the duplicate-hook failure that
/// produced phantom tab ids before. Both of our command hooks POST exactly this query, and
/// nothing else in a settings.json does.
const MAITERM_CMD_HOOK_POST_MARKER: &str = "/hooks?tab_id=$MAITERM_TAB_ID";

/// True when `entry` is a maiTerm SessionStart command hook — from ANY instance
/// or vintage (ours, a dev/prod sibling's, a peer tunnel's, pre-rename AITERM_).
fn is_maiterm_command_hook(entry: &serde_json::Value) -> bool {
    if let Some(hooks) = entry.get("hooks").and_then(|v| v.as_array()) {
        for hook in hooks {
            if let Some(cmd) = hook.get("command").and_then(|v| v.as_str()) {
                if cmd.contains(MAITERM_CMD_HOOK_MARKER)
                    || cmd.contains(MAITERM_CMD_HOOK_POST_MARKER)
                {
                    return true;
                }
            }
        }
    }
    false
}

/// True when a SessionStart command hook is OURS to manage — swept before
/// re-adding our single copy on install, and counted by the drift check.
/// Every marker-matching hook qualifies EXCEPT a sibling local instance's:
/// one whose gate port is owned by a live pid > 0 lockfile (dev and prod run
/// simultaneously and share ~/.claude/settings.json — if each swept the
/// other's hook, their 30s self-heals would fight forever, and the loser's
/// sessions would boot with no tab id). Port-scoping alone can't replace this
/// check: a tunnel-gated hook (pid-0 lockfile, or no lockfile) must always be
/// ours to sweep, because a TCP probe can't tell an active peer tunnel from a
/// zombie listener whose tunnel died — exactly how the stale pre-rename hook
/// survived every liveness sweep. A swept ACTIVE peer hook is the accepted
/// trade-off; the peer rewrites it on its next bridge connect.
fn command_hook_is_ours_to_sweep(
    entry: &serde_json::Value,
    our_port: u16,
    local_instance_ports: &[u16],
) -> bool {
    if !is_maiterm_command_hook(entry) {
        return false;
    }
    match extract_hook_port(entry) {
        Some(p) => p == our_port || !local_instance_ports.contains(&p),
        None => true,
    }
}

/// Write Claude Code hooks into ~/.claude/settings.json.
///
/// Registers:
/// - SessionStart (command) — reads $MAITERM_TAB_ID, POSTs to our server, injects tab ID context
/// - SessionEnd, Notification, Stop, UserPromptSubmit, PreToolUse, PostToolUse,
///   PermissionRequest, PostToolUseFailure, PreModelSwitch, SubagentStop, PreCompact, StopFailure (http)
///
/// We identify our entries by matching the hook URL, so we don't clobber user hooks.
fn write_hook_settings(port: u16, auth: &str) -> Result<bool, String> {
    let path = claude_user_settings_path().ok_or("Could not determine home directory")?;
    let hooks_url = hook_url_marker(port);
    let our_hooks = build_our_hooks(port, auth);
    // Read before the write lock is taken: liveness probes a tunnel port over TCP, and nothing
    // else should wait on that.
    let live_ports = collect_live_lockfile_ports();
    let local_instance_ports = collect_local_instance_ports();

    // Inside the shared write lock, redone if the file changes meanwhile (Agent Defaults,
    // Deshittify and the `claude` CLI write it too). A file that doesn't parse is refused, never
    // read as `{}`: one trailing comma would otherwise replace every setting the user has with
    // our hooks.
    let wrote = crate::util::json_file::edit_json_object(&path, true, |settings| {
        let before = settings.clone();

        // Sweep: remove any maiTerm hook entries whose port has no live lockfile.
        // This catches orphans from crashes where cleanup never ran.
        if let Some(hooks_map) = settings.get_mut("hooks").and_then(|v| v.as_object_mut()) {
            for (_event, entries) in hooks_map.iter_mut() {
                if let Some(arr) = entries.as_array_mut() {
                    let before = arr.len();
                    arr.retain(|entry| {
                        // Only filter maiTerm hook entries (contain 127.0.0.1:{port}/hooks)
                        match extract_hook_port(entry) {
                            Some(p) => live_ports.contains(&p) || p == port,
                            None => true, // Not an maiTerm hook — keep it
                        }
                    });
                    if arr.len() != before {
                        log::info!("Swept {} orphaned hook entries from event '{}'", before - arr.len(), _event);
                    }
                }
            }
            hooks_map.retain(|_, v| v.as_array().map(|a| !a.is_empty()).unwrap_or(true));
        }

        // Also sweep stale allowedHttpHookUrls
        if let Some(arr) = settings.get_mut("allowedHttpHookUrls").and_then(|v| v.as_array_mut()) {
            arr.retain(|v| {
                let url = v.as_str().unwrap_or("");
                match extract_port_from_url(url) {
                    Some(p) => live_ports.contains(&p) || p == port,
                    None => true,
                }
            });
            if arr.is_empty() {
                settings.as_object_mut().unwrap().remove("allowedHttpHookUrls");
            }
        }

        // Merge our hooks with existing user hooks (don't clobber)
        let hooks_obj = settings
            .as_object_mut()
            .ok_or("settings.json is not an object")?
            .entry("hooks")
            .or_insert(serde_json::json!({}));

        if let Some(hooks_map) = hooks_obj.as_object_mut() {
            if let Some(our_map) = our_hooks.as_object() {
                for (event_name, our_entries) in our_map {
                    let event_array = hooks_map
                        .entry(event_name)
                        .or_insert(serde_json::json!([]));

                    if let Some(arr) = event_array.as_array_mut() {
                        // Remove existing maiTerm hook entries before re-adding ours: HTTP
                        // hooks matching our URL, PLUS every maiTerm SessionStart *command*
                        // hook that is ours to manage (see command_hook_is_ours_to_sweep —
                        // a live dev/prod sibling's hook is left alone). The command hook
                        // carries no URL, so URL-matching alone let a fresh copy pile up on
                        // every re-assert; matching it by signature also sweeps stale
                        // pre-rename AITERM_ command hooks that gate on a zombie tunnel
                        // port the liveness sweep can't catch (and that source ~/.aiterm to
                        // emit a phantom tab id into the agent's context).
                        arr.retain(|entry| {
                            !entry_matches_url(entry, &hooks_url)
                                && !command_hook_is_ours_to_sweep(entry, port, &local_instance_ports)
                        });
                        // Add our entries
                        if let Some(our_arr) = our_entries.as_array() {
                            arr.extend(our_arr.iter().cloned());
                        }
                    }
                }
            }
            // A newer event we no longer register (the installed Claude doesn't know it): take our
            // entry out, or the dialog it causes outlives the decision to leave it out.
            for event in NEWER_HOOK_EVENTS {
                if our_hooks.get(*event).is_some() {
                    continue;
                }
                if let Some(arr) = hooks_map.get_mut(*event).and_then(|v| v.as_array_mut()) {
                    arr.retain(|entry| !entry_matches_url(entry, &hooks_url));
                    if arr.is_empty() {
                        hooks_map.remove(*event);
                    }
                }
            }
        }

        // Also register our hooks URL in allowedHttpHookUrls
        let allowed = settings
            .as_object_mut()
            .unwrap()
            .entry("allowedHttpHookUrls")
            .or_insert(serde_json::json!([]));
        if let Some(arr) = allowed.as_array_mut() {
            let pattern = format!("http://127.0.0.1:{}/*", port);
            if !arr.iter().any(|v| v.as_str() == Some(&pattern)) {
                arr.push(serde_json::Value::String(pattern));
            }
        }

        Ok(*settings != before)
    })?;

    if wrote {
        log::info!("Registered Claude Code hooks in ~/.claude/settings.json (port {})", port);
    }
    Ok(wrote)
}

/// True when every hook entry we'd write for (port, auth) is already present
/// in ~/.claude/settings.json and our URL pattern is in allowedHttpHookUrls.
/// serde_json object equality is key-order independent, so a CLI rewrite that
/// only reorders keys won't read as drift.
fn hooks_are_current(path: &std::path::Path, port: u16, auth: &str) -> bool {
    let Ok(raw) = fs::read_to_string(path) else { return false };
    let Ok(settings) = serde_json::from_str::<serde_json::Value>(&raw) else { return false };

    let expected = build_our_hooks(port, auth);
    let Some(hooks) = settings.get("hooks").and_then(|v| v.as_object()) else { return false };
    let all_present = expected.as_object().unwrap().iter().all(|(event, ours)| {
        let Some(arr) = hooks.get(event).and_then(|v| v.as_array()) else { return false };
        ours.as_array().unwrap().iter().all(|entry| arr.contains(entry))
    });
    if !all_present {
        return false;
    }
    // An entry of ours for a newer event the installed Claude doesn't know is drift: it opens a
    // "Settings Warning" dialog on every launch. The write path takes it out.
    if stale_newer_event_entry(hooks, &expected, &hook_url_marker(port)) {
        return false;
    }

    // Exactly one SessionStart command hook that we manage may exist. Two or more
    // means duplicates piled up (the merge historically deduped only URL-bearing HTTP
    // hooks, never the command hook) or a stale pre-rename AITERM_ command hook still
    // lingers. Both are drift the write path must sweep — left in place, the stale hook
    // sources ~/.aiterm and feeds a phantom tab id into the agent's SessionStart
    // context. A live dev/prod sibling's hook is neither counted nor swept — see
    // command_hook_is_ours_to_sweep. Mirror the write path's rule exactly, or the
    // self-heal loops forever on a state the write can't change.
    let session_start_cmd_hooks: Vec<&serde_json::Value> = hooks
        .get("SessionStart")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter(|e| is_maiterm_command_hook(e)).collect())
        .unwrap_or_default();
    // Reading the lockfile dir every 30s is avoidable in the common steady state:
    // only foreign-gated command hooks need the sibling-instance lookup.
    let local_instance_ports = if session_start_cmd_hooks
        .iter()
        .any(|e| extract_hook_port(e) != Some(port))
    {
        collect_local_instance_ports()
    } else {
        Vec::new()
    };
    let cmd_hook_count = session_start_cmd_hooks
        .iter()
        .filter(|e| command_hook_is_ours_to_sweep(e, port, &local_instance_ports))
        .count();
    if cmd_hook_count != 1 {
        return false;
    }

    // Claude refuses HTTP hooks whose URL isn't allowlisted, so a missing
    // pattern is drift even when the hook entries themselves survived.
    let pattern = format!("http://127.0.0.1:{}/*", port);
    let allowed = settings
        .get("allowedHttpHookUrls")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().any(|v| v.as_str() == Some(&pattern)))
        .unwrap_or(false);
    if !allowed {
        return false;
    }

    // Stale foreign maiTerm entries are drift too. A deploy overlap leaves the
    // old instance's hooks behind (its lockfile was still live when we swept at
    // startup, then it died without clean exit) — every hook then also dials
    // the dead port, and every session shows ECONNREFUSED noise. The sweep that
    // removes them lives in write_hook_settings, which only runs on drift, so
    // stale ports must *count* as drift.
    let mut foreign_ports: Vec<u16> = Vec::new();
    for entries in hooks.values() {
        if let Some(arr) = entries.as_array() {
            for entry in arr {
                if let Some(p) = extract_hook_port(entry) {
                    if p != port && !foreign_ports.contains(&p) {
                        foreign_ports.push(p);
                    }
                }
            }
        }
    }
    if let Some(arr) = settings.get("allowedHttpHookUrls").and_then(|v| v.as_array()) {
        for v in arr {
            if let Some(p) = v.as_str().and_then(extract_port_from_url) {
                if p != port && !foreign_ports.contains(&p) {
                    foreign_ports.push(p);
                }
            }
        }
    }
    if !foreign_ports.is_empty() {
        let live = collect_live_lockfile_ports();
        if foreign_ports.iter().any(|p| !live.contains(p)) {
            return false;
        }
    }

    true
}

/// Re-assert our hooks in ~/.claude/settings.json *only if they have drifted*.
/// Same rationale as `ensure_mcp_settings`: settings.json is co-owned (the
/// `claude` CLI rewrites it, and an SSH-bridge setup script that lands in a
/// local shell clobbers it with remote-tunnel ports) — without this, every
/// hook dials a dead port until the next app restart, killing session
/// tracking, Claude state indicators, and notifications. Called on the same
/// timer as the MCP re-assert. Returns `Ok(true)` when a repair was written.
pub fn ensure_hook_settings(port: u16, auth: &str) -> Result<bool, String> {
    let path = claude_user_settings_path().ok_or("Could not determine home directory")?;

    // Cheap read-only check: skip the write (and its disk churn) when our
    // entries are already present and correct.
    if hooks_are_current(&path, port, auth) {
        return Ok(false);
    }

    // A drift the write can't change (a non-array `hooks.<event>`, say) writes nothing: say
    // nothing then, rather than claim a repair every 30 s.
    let wrote = write_hook_settings(port, auth)?;
    if wrote {
        log::info!(
            "Re-asserted Claude Code hooks in ~/.claude/settings.json (port {}) — entries were missing or had drifted",
            port
        );
    }
    Ok(wrote)
}

/// Collect ports from all live lockfiles (PIDs that are still running).
fn collect_live_lockfile_ports() -> Vec<u16> {
    let Some(dir) = ide_lock_dir() else { return vec![] };
    let Ok(entries) = fs::read_dir(&dir) else { return vec![] };
    let mut ports = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("lock") {
            continue;
        }
        let Ok(contents) = fs::read_to_string(&path) else { continue };
        let Ok(data) = serde_json::from_str::<serde_json::Value>(&contents) else { continue };

        let pid = data.get("pid").and_then(|v| v.as_u64()).unwrap_or(0);
        if let Some(port) = data.get("serverPort").and_then(|v| v.as_u64()) {
            if lockfile_is_live(pid, port as u16) {
                ports.push(port as u16);
            }
        }
    }
    ports
}

/// Collect ports of live *local maiTerm instances*: lockfiles with pid > 0 whose
/// process is running. Unlike `collect_live_lockfile_ports`, this deliberately
/// excludes pid-0 tunnel lockfiles — their port-probe liveness can't tell an
/// active peer tunnel from a zombie listener, which is exactly how a stale
/// tunnel-gated command hook once survived every sweep. Used only to recognize
/// a concurrently-running dev/prod sibling's SessionStart command hook, where
/// the process check is reliable.
fn collect_local_instance_ports() -> Vec<u16> {
    let Some(dir) = ide_lock_dir() else { return vec![] };
    let Ok(entries) = fs::read_dir(&dir) else { return vec![] };
    let mut ports = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("lock") {
            continue;
        }
        let Ok(contents) = fs::read_to_string(&path) else { continue };
        let Ok(data) = serde_json::from_str::<serde_json::Value>(&contents) else { continue };

        let pid = data.get("pid").and_then(|v| v.as_u64()).unwrap_or(0);
        if pid == 0 {
            continue;
        }
        if let Some(port) = data.get("serverPort").and_then(|v| v.as_u64()) {
            if is_process_alive(pid as u32) {
                ports.push(port as u16);
            }
        }
    }
    ports
}

/// Extract the port number from an maiTerm hook entry's URL/command.
fn extract_hook_port(entry: &serde_json::Value) -> Option<u16> {
    if let Some(hooks) = entry.get("hooks").and_then(|v| v.as_array()) {
        for hook in hooks {
            // HTTP hooks
            if let Some(url) = hook.get("url").and_then(|v| v.as_str()) {
                if let Some(port) = extract_port_from_url(url) {
                    return Some(port);
                }
            }
            // Command hooks — look for our URL or the MAITERM_PORT/legacy AITERM_PORT pattern
            if let Some(cmd) = hook.get("command").and_then(|v| v.as_str()) {
                if let Some(port) = extract_port_from_url(cmd) {
                    return Some(port);
                }
                // Also match the MAITERM_PORT = "NNNNN" pattern in command hooks
                // (and legacy AITERM_PORT — see extract_port_from_aiterm_var).
                if let Some(port) = extract_port_from_aiterm_var(cmd) {
                    return Some(port);
                }
            }
        }
    }
    None
}

/// Extract port from a `MAITERM_PORT = "12345"` (or `MAITERM_PORT" = "12345"`) pattern in a
/// command hook. The marker is the legacy `"AITERM_PORT"` substring, which also appears inside
/// `"MAITERM_PORT"` — so a single match recognizes BOTH our current hooks and any old ones left
/// on already-provisioned remotes, which is what lets hook re-install replace them.
fn extract_port_from_aiterm_var(s: &str) -> Option<u16> {
    // "AITERM_PORT" is a substring of "MAITERM_PORT", so this matches new and legacy alike.
    let marker = "AITERM_PORT";
    let idx = s.find(marker)? + marker.len();
    let rest = &s[idx..];
    // Skip past quotes, spaces, equals, backslashes
    let digits_start = rest.find(|c: char| c.is_ascii_digit())?;
    let rest = &rest[digits_start..];
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    if end == 0 { return None; }
    rest[..end].parse::<u16>().ok()
}

/// Extract port from a string like "http://127.0.0.1:12345/hooks" or "...127.0.0.1:12345/*"
fn extract_port_from_url(s: &str) -> Option<u16> {
    let marker = "127.0.0.1:";
    let idx = s.find(marker)? + marker.len();
    let rest = &s[idx..];
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    rest[..end].parse::<u16>().ok()
}

/// Check if a hook entry contains a URL matching our server.
fn entry_matches_url(entry: &serde_json::Value, url_pattern: &str) -> bool {
    if let Some(hooks) = entry.get("hooks").and_then(|v| v.as_array()) {
        for hook in hooks {
            // HTTP hooks: check url field
            if let Some(url) = hook.get("url").and_then(|v| v.as_str()) {
                if url.starts_with(url_pattern) {
                    return true;
                }
            }
            // Command hooks: check command field for our URL
            if let Some(cmd) = hook.get("command").and_then(|v| v.as_str()) {
                if cmd.contains(url_pattern) {
                    return true;
                }
            }
        }
    }
    false
}

/// Remove our hook entries from ~/.claude/settings.json on shutdown.
fn remove_hook_settings(port: u16, auth: &str) -> Result<(), String> {
    let path = claude_user_settings_path().ok_or("Could not determine home directory")?;
    // In the shared write lock; an unparseable file is left alone (see `write_hook_settings`).
    let wrote = crate::util::json_file::edit_json_object(&path, false, |settings| {
        let mut changed = false;

        // Remove hook entries that contain our auth token (identifies our server instance)
        if let Some(hooks_map) = settings.get_mut("hooks").and_then(|v| v.as_object_mut()) {
            for (_event, entries) in hooks_map.iter_mut() {
                if let Some(arr) = entries.as_array_mut() {
                    let before = arr.len();
                    arr.retain(|entry| !entry_contains_auth(entry, auth));
                    if arr.len() != before {
                        changed = true;
                    }
                }
            }
            // Clean up empty event arrays
            hooks_map.retain(|_, v| {
                v.as_array().map(|a| !a.is_empty()).unwrap_or(true)
            });
        }

        // Clean up empty hooks object
        if let Some(hooks) = settings.get("hooks").and_then(|v| v.as_object()) {
            if hooks.is_empty() {
                settings.as_object_mut().unwrap().remove("hooks");
                changed = true;
            }
        }

        // Clean up our port-specific allowedHttpHookUrls entry
        let our_url_pattern = format!("http://127.0.0.1:{}/*", port);
        if let Some(arr) = settings.get_mut("allowedHttpHookUrls").and_then(|v| v.as_array_mut()) {
            let before = arr.len();
            arr.retain(|v| v.as_str() != Some(&our_url_pattern));
            if arr.len() != before {
                changed = true;
            }
            if arr.is_empty() {
                settings.as_object_mut().unwrap().remove("allowedHttpHookUrls");
            }
        }

        Ok(changed)
    })?;

    if wrote {
        log::info!("Removed Claude Code hooks from ~/.claude/settings.json");
    }
    Ok(())
}

/// Check if a hook entry contains a specific auth token (used for cleanup).
fn entry_contains_auth(entry: &serde_json::Value, auth: &str) -> bool {
    if let Some(hooks) = entry.get("hooks").and_then(|v| v.as_array()) {
        for hook in hooks {
            if let Some(headers) = hook.get("headers").and_then(|v| v.as_object()) {
                if let Some(h) = headers.get("x-claude-code-ide-authorization").and_then(|v| v.as_str()) {
                    if h == auth {
                        return true;
                    }
                }
            }
            if let Some(cmd) = hook.get("command").and_then(|v| v.as_str()) {
                if cmd.contains(auth) {
                    return true;
                }
            }
        }
    }
    false
}

/// Directory for the /maiterm skill: ~/.claude/skills/maiterm/
fn maiterm_skill_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".claude").join("skills").join("maiterm"))
}

/// Directory for the /maiterm-statusline skill: ~/.claude/skills/maiterm-statusline/
fn statusline_skill_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".claude").join("skills").join("maiterm-statusline"))
}

/// Legacy pre-rebrand skill dir (~/.claude/skills/aiterm/). Removed on
/// startup and exit so users don't keep a stale duplicate /aiterm command.
fn legacy_aiterm_skill_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".claude").join("skills").join("aiterm"))
}

/// Remove the legacy /aiterm skill dir if present (rebrand migration).
fn remove_legacy_aiterm_skill() {
    if let Some(dir) = legacy_aiterm_skill_dir() {
        if dir.exists() {
            if let Err(e) = fs::remove_dir_all(&dir) {
                log::warn!("Failed to remove legacy aiterm skill dir: {}", e);
            } else {
                log::info!("Removed legacy /aiterm skill");
            }
        }
    }
}

/// Install the /maiterm slash command skill globally.
/// This gives all Claude Code sessions fast access to maiTerm operations
/// without LLM reasoning about which tool to use.
fn write_aiterm_skill() -> Result<(), String> {
    // Rebrand migration: drop the old /aiterm skill so it doesn't shadow /maiterm.
    remove_legacy_aiterm_skill();
    let dir = maiterm_skill_dir().ok_or("Could not determine home directory")?;
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create skill dir: {}", e))?;

    let skill = MAITERM_SKILL_MD;

    let path = dir.join("SKILL.md");
    fs::write(&path, skill).map_err(|e| format!("Failed to write skill: {}", e))?;
    log::info!("Wrote /maiterm skill at {:?}", path);

    // The statusline scripts used to live in maiterm/bin/; they moved to their own skill.
    let old_bin = dir.join("bin");
    if old_bin.exists() {
        let _ = fs::remove_dir_all(&old_bin);
    }

    let sl_dir = statusline_skill_dir().ok_or("Could not determine home directory")?;
    fs::create_dir_all(&sl_dir).map_err(|e| format!("Failed to create skill dir: {}", e))?;
    fs::write(sl_dir.join("SKILL.md"), STATUSLINE_SKILL_MD)
        .map_err(|e| format!("Failed to write statusline skill: {}", e))?;
    let bin_dir = sl_dir.join("bin");
    fs::create_dir_all(&bin_dir).map_err(|e| format!("Failed to create skill bin dir: {}", e))?;
    write_executable(
        &bin_dir.join("setup-statusline.sh"),
        STATUSLINE_SETUP_SCRIPT,
    )?;
    write_executable(
        &bin_dir.join("statusline-command.sh"),
        STATUSLINE_PAYLOAD_SCRIPT,
    )?;

    Ok(())
}

/// Write a file and mark it executable (no-op chmod on non-unix).
fn write_executable(path: &std::path::Path, contents: &str) -> Result<(), String> {
    fs::write(path, contents).map_err(|e| format!("Failed to write {:?}: {}", path, e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("Failed to chmod {:?}: {}", path, e))?;
    }
    Ok(())
}

/// Remove the /maiterm and /maiterm-statusline skill directories (and any legacy /aiterm one).
fn remove_aiterm_skill() {
    remove_legacy_aiterm_skill();
    for dir in [maiterm_skill_dir(), statusline_skill_dir()].into_iter().flatten() {
        if dir.exists() {
            if let Err(e) = fs::remove_dir_all(&dir) {
                log::warn!("Failed to remove skill dir {:?}: {}", dir, e);
            } else {
                log::info!("Removed skill {:?}", dir);
            }
        }
    }
}

/// Is another maiTerm instance running right now?
///
/// Reads the same `~/.claude/ide/*.lock` registry as the Claude path, skipping our own port
/// and anything not live. Codex's on-disk artifacts (the shim, the hooks.json entries) are
/// SHARED — dev and prod deliberately write one identical definition — so quitting one instance
/// must not strip the hooks out from under the other (review C1).
///
/// A `pid: 0` lockfile is a peer's reverse tunnel, not a local instance, and is excluded: the
/// hooks it cares about are on ITS machine, not this one.
///
/// Reports false when no lockfile exists at all, which is also what a user with
/// `claude_code_ide` off sees. That errs toward cleaning up, and the sibling's 30s
/// `reassert_if_drifted` puts the shared hooks back.
pub fn another_maiterm_is_live(own_port: u16) -> bool {
    let Some(dir) = ide_lock_dir() else { return false };
    let Ok(entries) = fs::read_dir(&dir) else { return false };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("lock") {
            continue;
        }
        let Ok(contents) = fs::read_to_string(&path) else { continue };
        let Ok(data) = serde_json::from_str::<serde_json::Value>(&contents) else { continue };
        let pid = data.get("pid").and_then(|v| v.as_u64()).unwrap_or(0);
        let port = data.get("serverPort").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
        if pid == 0 || port == 0 || port == own_port {
            continue;
        }
        if lockfile_is_live(pid, port) {
            return true;
        }
    }
    false
}

pub fn cleanup_stale_lockfiles() {
    let Some(dir) = ide_lock_dir() else { return };
    let Ok(entries) = fs::read_dir(&dir) else { return };

    let mut stale_ports: Vec<(u16, String)> = Vec::new(); // (port, auth) for dead servers

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("lock") {
            continue;
        }

        let Ok(contents) = fs::read_to_string(&path) else { continue };
        let Ok(data) = serde_json::from_str::<serde_json::Value>(&contents) else {
            // Invalid JSON — remove it
            let _ = fs::remove_file(&path);
            continue;
        };

        let pid = data.get("pid").and_then(|v| v.as_u64()).unwrap_or(0);
        let port = data.get("serverPort").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
        if !lockfile_is_live(pid, port) {
            // Collect port/auth before deleting so we can clean their hooks
            let auth = data.get("authToken").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if port > 0 && !auth.is_empty() {
                stale_ports.push((port, auth));
            }
            log::info!(
                "Removing stale lock file {:?} ({})",
                path,
                if pid > 0 { format!("pid {} dead", pid) } else { format!("tunnel port {} not listening", port) }
            );
            let _ = fs::remove_file(&path);
        }
    }

    // Clean up hooks and allowedHttpHookUrls for all dead servers
    if !stale_ports.is_empty() {
        if let Err(e) = cleanup_stale_hooks(&stale_ports) {
            log::warn!("Failed to clean stale hooks: {}", e);
        }
    }
}

/// Remove hook entries and allowedHttpHookUrls for a list of dead (port, auth) pairs.
fn cleanup_stale_hooks(stale_ports: &[(u16, String)]) -> Result<(), String> {
    let path = claude_user_settings_path().ok_or("Could not determine home directory")?;
    // In the shared write lock; an unparseable file is left alone (see `write_hook_settings`).
    let wrote = crate::util::json_file::edit_json_object(&path, false, |settings| {
    let mut changed = false;

    // Remove hook entries by auth token
        if let Some(hooks_map) = settings.get_mut("hooks").and_then(|v| v.as_object_mut()) {
            for (_event, entries) in hooks_map.iter_mut() {
                if let Some(arr) = entries.as_array_mut() {
                    let before = arr.len();
                    arr.retain(|entry| {
                        !stale_ports.iter().any(|(_, auth)| entry_contains_auth(entry, auth))
                    });
                    if arr.len() != before {
                        changed = true;
                    }
                }
            }
            hooks_map.retain(|_, v| v.as_array().map(|a| !a.is_empty()).unwrap_or(true));
        }

        // Clean up empty hooks object
        if settings.get("hooks").and_then(|v| v.as_object()).map(|h| h.is_empty()).unwrap_or(false) {
            settings.as_object_mut().unwrap().remove("hooks");
            changed = true;
        }

        // Remove allowedHttpHookUrls entries for dead ports
        if let Some(arr) = settings.get_mut("allowedHttpHookUrls").and_then(|v| v.as_array_mut()) {
            let before = arr.len();
            arr.retain(|v| {
                let url = v.as_str().unwrap_or("");
                !stale_ports.iter().any(|(port, _)| url == format!("http://127.0.0.1:{}/*", port))
            });
            if arr.len() != before {
                changed = true;
            }
            if arr.is_empty() {
                settings.as_object_mut().unwrap().remove("allowedHttpHookUrls");
            }
        }

        Ok(changed)
    })?;

    if wrote {
        log::info!("Cleaned {} stale hook entries from ~/.claude/settings.json", stale_ports.len());
    }
    Ok(())
}

#[cfg(test)]
mod session_start_hook_tests {
    use super::*;

    fn session_start_command(port: u16, auth: &str) -> String {
        build_our_hooks(port, auth)["SessionStart"][0]["hooks"][0]["command"]
            .as_str()
            .expect("SessionStart command hook is a string")
            .to_string()
    }

    /// The command is a dense one-liner mixing single quotes, double quotes, `$(...)`,
    /// a `{ ...; }` group and a `&&`/`||` chain — every past break here has been a quoting
    /// slip, and a broken hook fails silently at session start (the agent just never gets
    /// its context). Parse it with the real shell rather than trusting the format string.
    // POSIX-shell only: this parses the hook one-liner with `sh -n`, and `.expect()` PANICS
    // rather than skipping when there is no `sh`. Gated so the Windows CI job stays red only
    // for real defects — a job that is red by default is one nobody reads.
    #[cfg(unix)]
    #[test]
    fn session_start_command_is_valid_shell() {
        let cmd = session_start_command(51234, "AUTHTOK");
        let out = std::process::Command::new("sh")
            .arg("-n")
            .arg("-c")
            .arg(&cmd)
            .output()
            .expect("sh is available");
        assert!(
            out.status.success(),
            "hook command is not valid shell:\n{}\n--- stderr ---\n{}",
            cmd,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn session_end_command(port: u16, auth: &str) -> String {
        build_our_hooks(port, auth)["SessionEnd"][0]["hooks"][0]["command"]
            .as_str()
            .expect("SessionEnd command hook is a string")
            .to_string()
    }

    // POSIX-shell only: this parses the hook one-liner with `sh -n`, and `.expect()` PANICS
    // rather than skipping when there is no `sh`. Gated so the Windows CI job stays red only
    // for real defects — a job that is red by default is one nobody reads.
    #[cfg(unix)]
    #[test]
    fn session_end_command_is_valid_shell_and_names_its_tab() {
        let cmd = session_end_command(51234, "AUTHTOK");
        let out = std::process::Command::new("sh")
            .arg("-n")
            .arg("-c")
            .arg(&cmd)
            .output()
            .expect("sh is available");
        assert!(
            out.status.success(),
            "hook command is not valid shell:\n{}\n--- stderr ---\n{}",
            cmd,
            String::from_utf8_lossy(&out.stderr)
        );
        // Naming the ending tab is the whole point: without it a SessionEnd for a session two
        // tabs claim cannot be told from the live one's.
        assert!(cmd.contains("tab_id=$MAITERM_TAB_ID"), "posts the tab id:\n{}", cmd);
        assert!(!cmd.contains("prime=1"), "no priming at session end:\n{}", cmd);
        assert!(cmd.contains("--max-time"), "bounds the request:\n{}", cmd);
        // The http twin must still be registered — it is the only SessionEnd on hosts where
        // the command hook cannot run.
        let http = &build_our_hooks(51234, "AUTHTOK")["SessionEnd"][1]["hooks"][0];
        assert_eq!(http["type"].as_str(), Some("http"), "http SessionEnd hook is still registered");
        // It must be recognisable as OURS, or the merge cannot remove the previous copy and
        // every 30s re-assert appends another one.
        let entry = &build_our_hooks(51234, "AUTHTOK")["SessionEnd"][0];
        assert!(is_maiterm_command_hook(entry), "SessionEnd command hook is matched by the sweep:\n{}", cmd);
        assert_eq!(extract_hook_port(entry), Some(51234), "and is port-scoped to this instance");
    }

    // Every byte of both hook commands crosses an ssh boundary and is decoded by the remote's
    // python3 under whatever locale ssh gives it. Python only coerces C/POSIX to UTF-8 from
    // 3.7 (PEP 538/540), so one non-ASCII character silently kills the hooks merge on an
    // older remote — the setup script still exits 0, and the bridge reports success with no
    // hooks installed at all.
    #[test]
    fn hook_commands_are_pure_ascii() {
        for (name, cmd) in [
            ("SessionStart", session_start_command(51234, "AUTHTOK")),
            ("SessionEnd", session_end_command(51234, "AUTHTOK")),
        ] {
            assert!(
                cmd.is_ascii(),
                "{name} hook command has non-ASCII bytes: {:?}",
                cmd.chars().filter(|c| !c.is_ascii()).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn session_start_command_forwards_the_event_with_its_tab() {
        let cmd = session_start_command(51234, "AUTHTOK");
        // The POST is what links session → tab without waiting on an initSession call.
        assert!(cmd.contains("tab_id=$MAITERM_TAB_ID"), "posts the tab id:\n{}", cmd);
        assert!(cmd.contains("prime=1"), "asks for the standing instructions:\n{}", cmd);
        assert!(cmd.contains("/hooks?"), "posts to the hooks endpoint:\n{}", cmd);
        assert!(cmd.contains("AUTHTOK"), "authenticates:\n{}", cmd);
        // A bridged host's hooks URL is a reverse tunnel; a zombie port accepts the connect
        // and never answers, so an unbounded curl would hang every session start.
        assert!(cmd.contains("--max-time"), "bounds the request:\n{}", cmd);
        // stdin can only be read once — it feeds both the session-id parse and the body.
        assert!(cmd.contains("MAITERM_IN=$(cat)"), "captures stdin once:\n{}", cmd);
        // Sweep/dedup matches our own hook on this exact phrase; losing it means every
        // re-install appends another copy instead of replacing ours.
        assert!(
            cmd.contains(MAITERM_CMD_HOOK_MARKER),
            "keeps the sweep marker '{}':\n{}",
            MAITERM_CMD_HOOK_MARKER,
            cmd
        );
        assert!(is_maiterm_command_hook(&build_our_hooks(51234, "AUTHTOK")["SessionStart"][0]));
    }
}

#[cfg(test)]
mod command_hook_sweep_tests {
    use super::*;

    fn cmd_hook(gate: &str) -> serde_json::Value {
        serde_json::json!({
            "matcher": "",
            "hooks": [{
                "type": "command",
                "command": format!(
                    "{{ [ \"$MAITERM_PORT\" = \"{gate}\" ] || [ -z \"$MAITERM_PORT\" ]; }} && \
                     echo 'call the maiterm initSession tool with this tabId and sessionId'"
                ),
                "timeout": 5
            }]
        })
    }

    fn http_hook(port: u16) -> serde_json::Value {
        serde_json::json!({
            "matcher": "",
            "hooks": [{ "type": "http", "url": format!("http://127.0.0.1:{port}/hooks") }]
        })
    }

    #[test]
    fn our_own_hook_is_swept_even_when_our_lockfile_is_live() {
        // Dedup depends on this: our port may be in local_instance_ports.
        assert!(command_hook_is_ours_to_sweep(&cmd_hook("56819"), 56819, &[56819]));
    }

    #[test]
    fn live_sibling_instance_hook_is_kept() {
        // Dev + prod share ~/.claude/settings.json — never sweep the other's hook.
        assert!(!command_hook_is_ours_to_sweep(&cmd_hook("40001"), 56819, &[40001]));
    }

    #[test]
    fn tunnel_or_dead_gated_hook_is_swept() {
        // Foreign port with no pid>0 lockfile: zombie tunnel or dead instance.
        assert!(command_hook_is_ours_to_sweep(&cmd_hook("59184"), 56819, &[]));
        assert!(command_hook_is_ours_to_sweep(&cmd_hook("59184"), 56819, &[40001]));
    }

    #[test]
    fn legacy_aiterm_hook_is_swept() {
        // Pre-rename hooks gate on AITERM_PORT; extract_hook_port still finds it.
        let legacy = serde_json::json!({
            "matcher": "",
            "hooks": [{
                "type": "command",
                "command": "{ [ -z \"$AITERM_TAB_ID\" ] && [ -f ~/.aiterm ] && . ~/.aiterm; } 2>/dev/null; \
                            { [ \"$AITERM_PORT\" = \"59184\" ] || [ -z \"$AITERM_PORT\" ]; } && \
                            echo 'call the aiterm initSession tool with this tabId and sessionId'"
            }]
        });
        // Assert the extraction itself: with an empty instance list every
        // marker hook is sweepable, so the sweep verdict alone would still
        // pass if extract_port_from_aiterm_var regressed to None.
        assert_eq!(extract_hook_port(&legacy), Some(59184));
        assert!(command_hook_is_ours_to_sweep(&legacy, 56819, &[]));
        // And the extracted port really does drive the scoping.
        assert!(!command_hook_is_ours_to_sweep(&legacy, 56819, &[59184]));
    }

    #[test]
    fn marker_hook_without_extractable_port_is_swept() {
        let portless = serde_json::json!({
            "matcher": "",
            "hooks": [{ "type": "command", "command": "echo 'initSession tool with this tabId'" }]
        });
        assert!(command_hook_is_ours_to_sweep(&portless, 56819, &[40001]));
    }

    #[test]
    fn non_maiterm_entries_are_never_swept() {
        // User command hooks and our own HTTP hooks don't match the signature.
        let user_hook = serde_json::json!({
            "matcher": "",
            "hooks": [{ "type": "command", "command": "echo hello" }]
        });
        assert!(!command_hook_is_ours_to_sweep(&user_hook, 56819, &[]));
        assert!(!command_hook_is_ours_to_sweep(&http_hook(56819), 56819, &[]));
    }
}

#[cfg(test)]
mod newer_hook_event_tests {
    use super::*;

    /// A name split across a read boundary is still found. Chunks of 3 bytes cut every name.
    #[test]
    fn names_are_found_across_chunk_boundaries() {
        let hay = b"xxPermissionRequest..PreModelSwitch....".to_vec();
        let names: &[&'static str] = &["PermissionRequest", "PostToolUseFailure", "PreModelSwitch"];
        let got = names_found_in(&hay[..], names, 3);
        assert_eq!(got, vec!["PermissionRequest", "PreModelSwitch"]);
        assert!(names_found_in(&b"nothing here"[..], names, 4).is_empty());
    }

    /// The year-old permission-ledger events are registered whether or not a Claude can be found:
    /// gating them cost the ledger wherever the probe failed, and protected nobody.
    #[test]
    fn only_the_new_events_are_gated() {
        assert_eq!(NEWER_HOOK_EVENTS, &["PreModelSwitch", "StopFailure"]);
        let hooks = build_our_hooks(51234, "AUTH");
        for e in ["PermissionRequest", "PostToolUseFailure", "SubagentStop"] {
            assert!(hooks.get(e).is_some(), "{e} is registered unconditionally");
        }
    }

    /// The installed Claude on this machine, when there is one. Diagnostic rather than an
    /// assertion about CI: prints what the probe sees and how long a cold scan takes.
    #[test]
    #[ignore]
    fn probe_the_installed_claude() {
        let t = std::time::Instant::now();
        let known = events_installed_claude_knows();
        println!("known={known:?} cold={:?}", t.elapsed());
        let t = std::time::Instant::now();
        assert_eq!(events_installed_claude_knows(), known);
        println!("cached={:?}", t.elapsed());
    }
}
