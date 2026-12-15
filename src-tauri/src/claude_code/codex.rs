//! Codex on-disk registration. Mirrors the Claude `lockfile.rs` machinery but for
//! Codex's own config layout under `CODEX_HOME` (default `~/.codex`):
//!   - `config.toml` — `[mcp_servers.<name>]` with `url` + `http_headers`
//!     (format-preserving via toml_edit so the user's other keys/comments survive).
//!   - `hooks/agent-hook.sh` — the bundled hook shim (executable).
//!   - `hooks.json` — command hooks for every event in `CODEX_HOOK_EVENTS`, merged
//!     with valid existing JSON. Malformed files are left untouched.
//!   - `skills/maiterm-statusline/` — opt-in native footer settings.
//!   - `prompts/maiterm.md` — a tiny prompt reinforcing the initSession call.
//!
//! The hook COMMAND carries no token and no port, so every instance and every launch
//! writes the identical definition — which is what lets Codex's hook trust survive a restart,
//! and lets dev and prod share one entry. `reassert_if_drifted` repairs that definition every
//! 30s; unregister leaves it alone while a sibling instance is still live.
//!
//! Wired into all_registrars(); enabled by prefs.codex_ide (default true).

use std::fs;
use std::path::{Path, PathBuf};
use toml_edit::DocumentMut;

use crate::state::{AgentRuntime, Preferences};
use super::lockfile::AGENT_HOOK_SHIM;
use super::registrar::Registrar;

/// All local consumers use the same root as the CLI. Resolve a relative
/// override before a terminal changes to the workspace directory.
pub(crate) fn local_home() -> Option<PathBuf> {
    match std::env::var_os("CODEX_HOME").filter(|value| !value.is_empty()) {
        Some(root) => std::path::absolute(root).ok(),
        None => dirs::home_dir().map(|home| home.join(".codex")),
    }
}

pub(crate) const CODEX_LAUNCH_SH: &str = include_str!("../../resources/codex/launch.sh");
pub(crate) const CODEX_LOGIN_SH: &str = include_str!("../../resources/codex/login.sh");

/// A shared skill, independent of hooks. Install the preset instructions only.
/// The helper changes tui.status_line exclusively on explicit --apply.
pub(crate) fn statusline_files() -> [(&'static str, String); 3] {
    use sha2::{Digest, Sha256};
    let skill = include_str!("../../resources/codex/maiterm-statusline/SKILL.md");
    let setup = include_str!("../../resources/codex/maiterm-statusline/setup.py");
    let digest = Sha256::new().chain_update(skill).chain_update(setup).finalize();
    [("SKILL.md", skill.into()), ("setup.py", setup.into()), (".maiterm.sha256", format!("{digest:x}"))]
}

/// Only the last Codex registration sharing this skills folder cleans up the shared files.
/// Claude's IDE lockfiles are absent when users enable only Codex. Keep this
/// empty lock file across launches so everyone locks the same inode.
fn statusline_skill(home: &Path, unregister: Option<u16>) -> Result<(), String> {
    type Leases = std::collections::HashMap<PathBuf, (PathBuf, fs::File)>;
    static LEASES: std::sync::LazyLock<parking_lot::Mutex<Leases>> =
        std::sync::LazyLock::new(Default::default);
    let mut leases = LEASES.lock();
    let skills = home.join("skills");
    let lock = ".maiterm-statusline.lock";
    if let Some(port) = unregister {
        // Release the lease, then open the cleanup target's actual lock.
        // A renamed directory can carry the original lock away with it.
        // A Claude-only instance can also be the last one out.
        let parent = match leases.remove(home) {
            Some((parent, _)) => parent,
            None if skills.is_dir() => skills.canonicalize().map_err(|e| e.to_string())?,
            None => return Ok(()),
        };
        if super::lockfile::another_maiterm_is_live(port) {
            return Ok(());
        }
        let file = match fs::OpenOptions::new().read(true).write(true).open(parent.join(lock)) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };
        if file.try_lock().is_ok() {
            publish_statusline(&parent, true).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    fs::create_dir_all(&skills).map_err(|e| e.to_string())?;
    // Use the same resolved directory for the lease, install and cleanup,
    // even if the skills symlink is later pointed at another home.
    let parent = skills.canonicalize().map_err(|e| e.to_string())?;
    let file = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(parent.join(lock)).map_err(|e| e.to_string())?;
    file.lock_shared().map_err(|e| e.to_string())?;
    leases.insert(home.to_owned(), (parent.clone(), file));
    publish_statusline(&parent, false).map_err(|e| e.to_string())
}

// Only complete, unmodified bundles can be replaced or removed.
fn managed_digest(dir: &Path) -> std::io::Result<Option<String>> {
    use sha2::{Digest, Sha256};
    if dir.is_symlink() || !dir.is_dir() || fs::read_dir(dir)?.count() != 3 {
        return Ok(None);
    }
    let mut digest = Sha256::new();
    for name in ["SKILL.md", "setup.py"] {
        let path = dir.join(name);
        if path.is_symlink() || !path.is_file() {
            return Ok(None);
        }
        digest.update(fs::read(path)?);
    }
    let marker = dir.join(".maiterm.sha256");
    let current = format!("{:x}", digest.finalize());
    if marker.is_symlink() || !marker.is_file() || fs::read(marker)? != current.as_bytes() {
        return Ok(None);
    }
    Ok(Some(current))
}

fn publish_statusline(parent: &Path, remove: bool) -> std::io::Result<()> {
    let dir = parent.join("maiterm-statusline");
    let files = statusline_files();
    let expected = if dir.try_exists()? {
        let Some(current) = managed_digest(&dir)? else { return Ok(()) };
        if !remove && current == files[2].1 {
            return Ok(());
        }
        Some(current)
    } else if remove || dir.is_symlink() {
        return Ok(());
    } else {
        None
    };

    // Codex skips hidden folders. Stage on the skills filesystem even when
    // the user has mounted or symlinked skills separately from CODEX_HOME.
    fs::create_dir_all(&parent)?;
    let stage = parent.join(format!(".maiterm-footer-{}", uuid::Uuid::new_v4()));
    let slot = stage.join("bundle");
    fs::create_dir(&stage)?;
    let result = (|| {
        if !remove {
            fs::create_dir(&slot)?;
            for (name, contents) in &files {
                fs::write(slot.join(name), contents)?;
            }
        }
        let Some(expected) = expected else {
            if let Err(e) = fs::rename(&slot, &dir) {
                discard_bundle(&slot, &files[2].1)?;
                return Err(e);
            }
            return Ok(());
        };
        replace_statusline(&dir, &slot, &expected, remove)
    })();
    // A failed rollback may leave user files here. Never sweep the stage.
    if fs::remove_dir(&stage).is_err() && stage.exists() {
        log::warn!("Codex skill staging files retained at {}", stage.display());
    }
    result
}

// A two-rename upgrade leaves a gap where a crash hides the only installed
// skill. Keep the working version if the volume cannot exchange directories.
fn exchange_skills(a: &Path, b: &Path) -> std::io::Result<()> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::ffi::OsStrExt;
        let a = std::ffi::CString::new(a.as_os_str().as_bytes())?;
        let b = std::ffi::CString::new(b.as_os_str().as_bytes())?;
        // SAFETY: both NUL-terminated paths live across the synchronous call.
        #[cfg(target_os = "macos")]
        let rc = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) };
        #[cfg(target_os = "linux")]
        let rc = unsafe {
            libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, a.as_ptr(),
                libc::AT_FDCWD, b.as_ptr(), libc::RENAME_EXCHANGE)
        };
        if rc == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (a, b);
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

fn replace_statusline(dir: &Path, slot: &Path, expected: &str, remove: bool) -> std::io::Result<()> {
    use std::io::Error;
    let change = || if remove { fs::rename(dir, slot) } else { exchange_skills(dir, slot) };
    if let Err(err) = change() {
        if !remove {
            discard_bundle(slot, &statusline_files()[2].1)?;
        }
        return Err(err);
    }
    // Revalidate what was actually displaced, including any concurrent edits.
    if !matches!(managed_digest(slot), Ok(Some(found)) if found == expected) {
        if remove {
            if !dir.is_symlink() && !dir.try_exists()? {
                fs::rename(slot, dir)?;
            }
        } else if managed_digest(dir)?.as_deref() == Some(statusline_files()[2].1.as_str()) {
            exchange_skills(dir, slot)?;
            discard_bundle(slot, &statusline_files()[2].1)?;
        }
        return Err(Error::other("Codex skill changed during installation"));
    }
    discard_bundle(slot, expected)
}

fn discard_bundle(slot: &Path, expected: &str) -> std::io::Result<()> {
    if managed_digest(slot)?.as_deref() != Some(expected) {
        return Err(std::io::Error::other("Codex skill changed during cleanup"));
    }
    for name in ["SKILL.md", "setup.py", ".maiterm.sha256"] {
        fs::remove_file(slot.join(name))?;
    }
    fs::remove_dir(slot)
}

/// Ensure `<app_data_dir>/codex-launch.sh` exists and matches the bundled launcher script.
/// Written lazily on PTY spawn as well as during `CodexRegistrar::install` so the first tabs
/// spawned on startup never race the registrar.
#[cfg(unix)]
pub(crate) fn ensure_launch_helper() -> Result<std::path::PathBuf, String> {
    let dir = crate::state::persistence::app_data_dir().ok_or("No data directory")?;
    let path = dir.join("codex-launch.sh");
    if fs::read_to_string(&path).is_ok_and(|cur| cur == CODEX_LAUNCH_SH) {
        return Ok(path);
    }
    fs::create_dir_all(&dir).map_err(|e| format!("create {:?}: {}", dir, e))?;
    atomic_write(&path, CODEX_LAUNCH_SH)?;
    Ok(path)
}

/// The Codex lifecycle events we register a forwarding command hook for.
const CODEX_HOOK_EVENTS: &[&str] = &[
    "SessionStart",
    "SessionEnd",
    "Stop",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "UserPromptSubmit",
    "PreCompact",
    "Interrupt",
];

/// Codex caps `SessionEnd` and `Interrupt` at 3 seconds and defaults them to 1 (the general
/// default is 600). Registering them with the 5s we use elsewhere would be rejected, so the
/// timeout is per-event rather than one constant.
fn hook_timeout_secs(event: &str) -> u64 {
    match event {
        "SessionEnd" | "Interrupt" => 3,
        _ => 5,
    }
}

/// Keep the recovery hook's network deadline tied to the registered timeout.
/// Leave one second for starting the interpreter and returning the decision.
pub(crate) fn recovery_hook_budgets() -> serde_json::Value {
    let mut budgets = serde_json::json!({});
    for &event in CODEX_HOOK_EVENTS {
        budgets[event] = (hook_timeout_secs(event) - 1).into();
    }
    budgets
}

/// Marker that identifies *our* hook entry inside a (possibly user-populated) event
/// array. Any command-hook whose command contains this substring is maiTerm's.
const SHIM_MARKER: &str = "agent-hook.sh";

#[allow(dead_code)]
pub struct CodexRegistrar;

#[allow(dead_code)]
impl Registrar for CodexRegistrar {
    fn runtime(&self) -> AgentRuntime {
        AgentRuntime::Codex
    }

    fn enabled(&self, prefs: &Preferences) -> bool {
        prefs.codex_ide
    }

    fn install(&self, port: u16, auth: &str, _workspace_folders: &[String], prefs: &Preferences) {
        let Some(codex_dir) = local_home() else {
            log::warn!("Codex install: could not determine home directory");
            return;
        };
        if let Err(e) = fs::create_dir_all(&codex_dir) {
            log::warn!("Codex install: failed to create {:?}: {}", codex_dir, e);
            return;
        }

        #[cfg(unix)]
        if let Err(e) = ensure_launch_helper() {
            log::warn!("Codex launch helper: {e}");
        }

        let name = mcp_name();
        let mut wrote_mcp = false;
        let mut wrote_shim = false;
        let mut wrote_hooks = false;
        let mut wrote_prompt = false;

        // 1. MCP server entry in the local config.toml (format-preserving).
        let config_path = codex_dir.join("config.toml");
        // A refusal (a non-table `mcp_servers`) must not be followed by a write: the point of
        // refusing is to leave the user's file exactly as it was.
        match edit_document(&config_path, true, |doc| put_codex_mcp_entry(doc, name, port, auth)) {
            Ok(wrote) => wrote_mcp = wrote,
            Err(e) => log::warn!("Codex install: failed to update {:?}: {}", config_path, e),
        }

        // 2 + 3. Hooks: the shim and the hooks.json entries, gated on the preference. The OFF
        // branch actively removes ours rather than skipping the write — a toggle the user turns
        // off has to stop Codex reporting, not merely stop being refreshed.
        let shim_path = codex_dir.join("hooks").join("agent-hook.sh");
        let hooks_path = codex_dir.join("hooks.json");
        if prefs.codex_hooks {
            if let Some(parent) = shim_path.parent() {
                if let Err(e) = fs::create_dir_all(parent) {
                    log::warn!("Codex install: failed to create {:?}: {}", parent, e);
                }
            }
            if let Err(e) = write_executable(&shim_path, AGENT_HOOK_SHIM) {
                log::warn!("Codex install: failed to write shim {:?}: {}", shim_path, e);
            } else {
                wrote_shim = true;
            }

            let shim_str = shim_path.to_string_lossy().to_string();
            // Local install: no baked port — the shim uses the per-process $MAITERM_PORT (each
            // tab spawned by the owning maiTerm instance).
            match edit_hooks_json(&hooks_path, true, |existing| Some(build_hooks_json(existing, &shim_str))) {
                Ok(wrote) => wrote_hooks = wrote,
                // Loud: an unparseable hooks.json means Codex reports nothing to maiTerm for
                // the rest of the session, and we deliberately will not repair it by clobbering.
                Err(e) => log::error!("Codex install: not writing hooks — {}", e),
            }
        } else if super::lockfile::another_maiterm_is_live(port) {
            // The hook definition is SHARED — deliberately identical across instances so dev
            // and prod hold one trusted entry. Stripping it here because THIS instance's
            // preference is off would blind the sibling's live Codex sessions, and its 30s
            // reassert would put the hooks straight back anyway, silently reverting the
            // preference on disk. Same guard `unregister` uses, for the same reason.
            log::info!("Codex install: codex_hooks is off, but another maiTerm is live — leaving the shared hooks alone");
        } else {
            remove_our_hooks(&hooks_path, &shim_path);
        }

        if let Err(e) = statusline_skill(&codex_dir, None) {
            log::warn!("Codex status line skill install failed: {e}");
        }

        // 4. Minimal prompt reinforcing the MCP initSession instruction. Non-critical.
        let prompts_dir = codex_dir.join("prompts");
        if let Err(e) = fs::create_dir_all(&prompts_dir) {
            log::warn!("Codex install: failed to create {:?}: {}", prompts_dir, e);
        } else {
            let prompt_path = prompts_dir.join("maiterm.md");
            if let Err(e) = atomic_write(&prompt_path, &codex_prompt_body(name)) {
                log::warn!("Codex install: failed to write {:?}: {}", prompt_path, e);
            } else {
                wrote_prompt = true;
            }
        }

        log::info!(
            "Codex install (port {}): mcp_servers.{} in config.toml={}, shim={}, hooks.json={}, prompt={}",
            port, name, wrote_mcp, wrote_shim, wrote_hooks, wrote_prompt
        );
    }

    /// Put the shared hooks back if anything moved them.
    ///
    /// Safe to run forever now that the definition carries no token: the merge is idempotent,
    /// so an unchanged file compares equal and nothing is written, and a rewrite produces the
    /// exact bytes Codex already trusts. It was a no-op while the command embedded a per-launch
    /// token, because re-asserting would have invalidated trust on every pass (review C1).
    ///
    /// This is also what makes shared cleanup safe: an instance that quits and strips the
    /// hooks is repaired here within one sweep.
    fn reassert_if_drifted(&self, _port: u16, _auth: &str, prefs: &Preferences) {
        if !prefs.codex_hooks {
            return;
        }
        let Some(codex_dir) = local_home() else { return };
        let shim_path = codex_dir.join("hooks").join("agent-hook.sh");
        let hooks_path = codex_dir.join("hooks.json");

        // The shim itself can go missing (a user cleaning ~/.codex, an unregister from a
        // sibling), and hooks pointing at an absent file fail on every event.
        let shim_current = fs::read_to_string(&shim_path).is_ok_and(|s| s == AGENT_HOOK_SHIM);
        if !shim_current {
            if let Some(parent) = shim_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Err(e) = write_executable(&shim_path, AGENT_HOOK_SHIM) {
                log::warn!("Codex reassert: failed to restore shim {:?}: {}", shim_path, e);
                return;
            }
            log::info!("Codex reassert: restored {:?}", shim_path);
        }

        let shim_str = shim_path.to_string_lossy().to_string();
        // Idempotent merge ⇒ equal means nothing drifted: no write, no trust churn
        // (`edit_hooks_json` writes only a changed value). Unparseable: the same rule as
        // install — never repair by clobbering.
        match edit_hooks_json(&hooks_path, true, |existing| Some(build_hooks_json(existing, &shim_str))) {
            Ok(true) => log::info!("Codex reassert: repaired maiTerm hooks in {:?}", hooks_path),
            Ok(false) => {}
            Err(e) => log::error!("Codex reassert: not touching hooks — {}", e),
        }
    }

    fn unregister(&self, port: u16, _auth: &str) {
        let Some(codex_dir) = local_home() else {
            log::warn!("Codex unregister: could not determine home directory");
            return;
        };
        let name = mcp_name();

        // 1. Remove the [mcp_servers.<name>] table from config.toml (preserve the rest).
        let config_path = codex_dir.join("config.toml");
        if let Err(e) = edit_document(&config_path, false, |doc| remove_codex_mcp_entry(doc, name)) {
            log::warn!("Codex unregister: failed to update {:?}: {}", config_path, e);
        }

        if let Err(e) = statusline_skill(&codex_dir, Some(port)) {
            log::warn!("Codex status line skill cleanup failed: {e}");
        }

        // 2 + 3. Our hooks and the shim they point at — but ONLY if no sibling maiTerm is
        // still running. The hook definition is deliberately identical for every instance, so
        // dev and prod share one trusted entry; tearing it out on quit would leave the survivor
        // with hooks that point at a deleted shim and fail on every event (review C1). This is
        // the `port` argument unregister used to ignore.
        if super::lockfile::another_maiterm_is_live(port) {
            log::info!("Codex unregister: another maiTerm is live — leaving the shared hooks and shim in place");
        } else {
            remove_our_hooks(
                &codex_dir.join("hooks.json"),
                &codex_dir.join("hooks").join("agent-hook.sh"),
            );
        }

        let prompt_path = codex_dir.join("prompts").join("maiterm.md");
        if prompt_path.exists() {
            if let Err(e) = fs::remove_file(&prompt_path) {
                log::warn!("Codex unregister: failed to remove {:?}: {}", prompt_path, e);
            }
        }

        log::info!("Codex unregister: removed mcp_servers.{} + maiTerm hooks/shim/prompt", name);
    }
}

// ---------------------------------------------------------------------------
// Pure, testable generation helpers (the real logic install()/unregister() call)
// ---------------------------------------------------------------------------

/// Take maiTerm's hook entries out of `hooks.json` and delete the shim they point at, leaving
/// everything else in the file alone.
///
/// Shared by `unregister` and by an install that finds `codex_hooks` turned off: switching the
/// preference off has to stop Codex reporting, not just stop refreshing the entries.
#[allow(dead_code)]
fn remove_our_hooks(hooks_path: &Path, shim_path: &Path) {
    // Rewritten only if we actually removed something of ours — never reformat a user's
    // hooks.json that maiTerm never wrote to (`edit_hooks_json` writes only a changed value).
    if let Err(e) = edit_hooks_json(hooks_path, false, |existing| existing.map(strip_maiterm_hooks)) {
        log::warn!("Codex: failed to update {:?}: {}", hooks_path, e);
    }
    if shim_path.exists() {
        if let Err(e) = fs::remove_file(shim_path) {
            log::warn!("Codex: failed to remove {:?}: {}", shim_path, e);
        }
    }
}

/// The MCP server name for this build flavor (`maiterm` / `maiterm-dev`).
#[allow(dead_code)]
fn mcp_name() -> &'static str {
    crate::state::agent_runtime::mcp_server_name(AgentRuntime::Codex)
}

/// Set `[mcp_servers.<name>]` with `url`, auth headers, and the tab env header, preserving everything
/// else in the document (format, comments, unrelated tables). Format-preserving via
/// toml_edit: we mutate the existing `DocumentMut` in place.
///
/// toml_edit auto-vivifies missing intermediate tables as INLINE tables
/// (`mcp_servers = { ... }`) when you index-assign through them. We want real
/// `[mcp_servers.<name>]` headers, so we explicitly ensure `mcp_servers` and the
/// per-name child are standard (non-inline) tables before writing the leaf values.
#[allow(dead_code)]
fn put_codex_mcp_entry(doc: &mut DocumentMut, name: &str, port: u16, auth: &str) -> bool {
    // `as_table_like_mut` accepts BOTH representations. `mcp_servers = { … }` and
    // `[mcp_servers.x] … ` are both valid TOML for the same thing, and the previous
    // `as_table_mut().expect(…)` panicked on the inline one — a user who wrote their config
    // that way crashed the install (review C4). An existing inline table keeps its
    // representation; only a table we create ourselves is made a standard one, so the entry
    // still renders as `[mcp_servers.<name>]` in the common case.
    let servers = match doc
        .entry("mcp_servers")
        .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()))
        .as_table_like_mut()
    {
        Some(t) => t,
        None => {
            // `mcp_servers` exists and is not a table at all. Overwriting would destroy
            // whatever the user meant by it, so refuse and leave the file alone.
            log::error!("Codex: config.toml has a non-table `mcp_servers`; refusing to overwrite it");
            return false;
        }
    };
    let entry = match servers
        .entry(name)
        .or_insert(toml_edit::Item::Table(toml_edit::Table::new()))
        .as_table_like_mut()
    {
        Some(t) => t,
        None => {
            log::error!("Codex: config.toml has a non-table `mcp_servers.{name}`; refusing to overwrite it");
            return false;
        }
    };
    entry.insert("url", toml_edit::value(format!("http://127.0.0.1:{}/mcp", port)));
    // Codex rejects `bearer_token` for streamable_http servers ("bearer_token is not
    // supported for streamable_http"), so pass the auth via http_headers instead — our
    // server's extract_auth accepts the x-maiterm-authorization header (raw token).
    let mut headers = toml_edit::InlineTable::new();
    headers.insert("x-maiterm-authorization", toml_edit::Value::from(auth));
    entry.insert("http_headers", toml_edit::value(headers));
    // Codex's equivalent of Claude's `${VAR}` header expansion: `env_http_headers` maps a
    // header name to an ENV VAR NAME that Codex resolves from the agent's environment. It
    // gives the server the caller's tab on every request, so tool calls target the right
    // tab without waiting for the agent to call initSession (see `server::TAB_ID_HEADER`).
    // Verified against codex-cli 0.149.0: the header is sent on initialize,
    // notifications/initialized and tools/list, carrying the env var's value. Verified safe
    // when the var is unset too — the server stays enabled, it just sends nothing for us to
    // read, which is the pre-header behavior.
    let mut env_headers = toml_edit::InlineTable::new();
    env_headers.insert("x-maiterm-tab", toml_edit::Value::from("MAITERM_TAB_ID"));
    entry.insert("env_http_headers", toml_edit::value(env_headers));
    // Drop any stale bearer_token from a previous (rejected) format.
    entry.remove("bearer_token");
    true
}

/// Remove `[mcp_servers.<name>]` from the document. Returns true if anything changed.
/// Leaves an empty `[mcp_servers]` table behind if that was the last entry — harmless.
/// Handles both standard and inline `mcp_servers` table representations.
#[allow(dead_code)]
fn remove_codex_mcp_entry(doc: &mut DocumentMut, name: &str) -> bool {
    let Some(servers) = doc.get_mut("mcp_servers") else {
        return false;
    };
    if let Some(table) = servers.as_table_mut() {
        return table.remove(name).is_some();
    }
    if let Some(inline) = servers.as_inline_table_mut() {
        return inline.remove(name).is_some();
    }
    false
}

/// Build one command-hook entry for a single event. Optionally tagged with a matcher
/// group (SessionStart needs `"matcher": "startup|resume"`).
#[allow(dead_code)]
fn maiterm_hook_entry(command: &str, matcher: Option<&str>, timeout_secs: u64) -> serde_json::Value {
    let mut group = serde_json::json!({
        "hooks": [{
            "type": "command",
            "command": command,
            "timeout": timeout_secs
        }]
    });
    if let Some(m) = matcher {
        group["matcher"] = serde_json::Value::String(m.to_string());
    }
    group
}

/// Codex trusts the exact command. SSH can renegotiate its port on every reload,
/// so both local and remote shims read connection details from the tab environment.
fn hook_command(shim_path: &str) -> String {
    // Preserve existing hook bytes for ordinary paths while keeping literal
    // shell characters in custom directory names inside the double quotes.
    let shim_path = shim_path.replace('\\', "\\\\").replace('"', "\\\"").replace('$', "\\$").replace('`', "\\`");
    format!("bash \"{}\"", shim_path)
}

/// Merge maiTerm's command hooks into an existing (or absent) hooks.json value.
///
/// Shape produced:
/// ```json
/// { "hooks": { "<Event>": [ { "hooks": [ { "type": "command", "command": "...", "timeout": 5 } ] } ] } }
/// ```
/// MERGE rule, per event:
///   - identify maiTerm's entry by its command containing `agent-hook.sh`;
///   - if one already exists, REPLACE it — exactly one survives;
///   - otherwise APPEND ours;
///   - leave any NON-maiTerm entries in that event's array untouched.
/// Other top-level keys in hooks.json are preserved.
#[allow(dead_code)]
fn build_hooks_json(
    existing: Option<serde_json::Value>,
    shim_path: &str,
) -> serde_json::Value {
    // Start from the existing doc (preserve other top-level keys) or a fresh object.
    let mut root = match existing {
        Some(v @ serde_json::Value::Object(_)) => v,
        _ => serde_json::json!({}),
    };

    let command = hook_command(shim_path);

    // Ensure root.hooks is an object.
    let root_obj = root.as_object_mut().expect("root is an object");
    let hooks = root_obj
        .entry("hooks")
        .or_insert_with(|| serde_json::json!({}));
    if !hooks.is_object() {
        *hooks = serde_json::json!({});
    }
    let hooks_obj = hooks.as_object_mut().expect("hooks is an object");

    for &event in CODEX_HOOK_EVENTS {
        let matcher = if event == "SessionStart" {
            Some("startup|resume")
        } else {
            None
        };
        let our_entry = maiterm_hook_entry(&command, matcher, hook_timeout_secs(event));

        let arr = hooks_obj
            .entry(event)
            .or_insert_with(|| serde_json::json!([]));
        if !arr.is_array() {
            *arr = serde_json::json!([]);
        }
        let arr = arr.as_array_mut().expect("event value is an array");

        // Replace an existing maiTerm entry in place; else append. Exactly one ours.
        match arr.iter().position(is_maiterm_entry) {
            Some(idx) => arr[idx] = our_entry,
            None => arr.push(our_entry),
        }
    }

    root
}

/// Remove ONLY maiTerm's entries (command contains `agent-hook.sh`) from every event
/// array; drop now-empty event arrays. If no events remain, leaves `{"hooks":{}}`.
/// Preserves other top-level keys.
#[allow(dead_code)]
fn strip_maiterm_hooks(mut root: serde_json::Value) -> serde_json::Value {
    if let Some(hooks) = root.get_mut("hooks").and_then(|h| h.as_object_mut()) {
        // Strip our entries from each event array.
        for (_event, entries) in hooks.iter_mut() {
            if let Some(arr) = entries.as_array_mut() {
                arr.retain(|e| !is_maiterm_entry(e));
            }
        }
        // Drop now-empty event arrays.
        hooks.retain(|_event, entries| {
            entries.as_array().map(|a| !a.is_empty()).unwrap_or(true)
        });
    }
    root
}

/// Is this hook group one of maiTerm's? True if any of its command hooks references
/// the shim (`agent-hook.sh`).
#[allow(dead_code)]
fn is_maiterm_entry(entry: &serde_json::Value) -> bool {
    entry
        .get("hooks")
        .and_then(|h| h.as_array())
        .map(|hooks| {
            hooks.iter().any(|h| {
                h.get("command")
                    .and_then(|c| c.as_str())
                    .map(|c| c.contains(SHIM_MARKER))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

/// Legacy startup prompt. Still requires initSession despite transport identity;
/// replace alongside missing SessionStart priming (docs/codex-integration-review.md C2).
#[allow(dead_code)]
fn codex_prompt_body(mcp_name: &str) -> String {
    format!(
        "# maiTerm\n\n\
You are running inside a maiTerm terminal tab. Your tab is identified automatically: the \
`x-maiterm-tab` header rides every MCP request you make, and the SessionStart hook registers \
your session. You do NOT need to call `initSession`, and should not spend an opening turn on \
it.\n\n\
`initSession` is a REPAIR tool. Call it only when a `{name}` tool answers that it does not \
know your tab, that your tab was inferred rather than stated, or when the human asks \
(`/maiterm init`). Pass the tabId from `$MAITERM_TAB_ID`, and do not batch that call with \
other `{name}` calls — it would race the registration and can target the wrong tab.\n",
        name = mcp_name,
    )
}

/// Placeholder the remote-Codex hooks.json carries for the shim path; the SSH setup
/// script substitutes it with the remote's absolute `$HOME/.codex/hooks/agent-hook.sh`
/// (resolved on the remote, so the literal path is robust regardless of how Codex
/// invokes the hook command).
pub const REMOTE_SHIM_PLACEHOLDER: &str = "__MAITERM_SHIM__";

/// Render the remote-Codex artifacts as strings — NO filesystem writes. Reuses the
/// SAME pure builders as the local `install()` so remote and local artifacts can't
/// drift; only the port (the SSH reverse-tunnel port) and the shim path (a placeholder
/// the remote setup script expands) differ. Returns
/// `(config_toml_block, hooks_json_subtree, prompt_body)`:
///   - `config_toml_block` is just our `[mcp_servers.<name>]` table (the remote setup
///     script merges it into the host's existing `~/.codex/config.toml`);
///   - `hooks_json_subtree` is our `{ "hooks": { … } }` (merged into `~/.codex/hooks.json`);
///   - `prompt_body` is the `~/.codex/prompts/maiterm.md` reinforcement.
pub fn render_codex_remote_artifacts(remote_port: u16, auth: &str) -> (String, String, String) {
    let name = mcp_name();

    let mut doc = DocumentMut::new();
    // Always applies: the document is freshly created here, so there is no user content to
    // refuse over. The bool matters only for the local install's read-modify-write.
    let _ = put_codex_mcp_entry(&mut doc, name, remote_port, auth);
    // Suppress the redundant bare `[mcp_servers]` parent header. The remote merge does a
    // textual block-replace keyed on `[mcp_servers.<name>]`; if the rendered block also
    // carried a lone `[mcp_servers]` header, every reconnect re-run would append another
    // one (the replace doesn't match it) → duplicate `[mcp_servers]` tables, which is a
    // TOML parse error. `[mcp_servers.<name>]` alone implicitly creates the parent.
    if let Some(t) = doc.get_mut("mcp_servers").and_then(|i| i.as_table_mut()) {
        t.set_implicit(true);
    }
    let config_block = doc.to_string();

    let hooks = build_hooks_json(None, REMOTE_SHIM_PLACEHOLDER);
    let hooks_json = serde_json::to_string(&hooks).unwrap_or_else(|_| "{}".to_string());

    let prompt = codex_prompt_body(name);
    (config_block, hooks_json, prompt)
}

// ---------------------------------------------------------------------------
// Small self-contained file helpers (home dir / atomic write / executable bit)
// ---------------------------------------------------------------------------

/// Read a TOML file into a `DocumentMut`, or return a fresh empty doc if absent.
#[allow(dead_code)]
pub(crate) fn read_document(path: &Path) -> Result<DocumentMut, String> {
    if !path.exists() {
        return Ok(DocumentMut::new());
    }
    let raw = fs::read_to_string(path).map_err(|e| format!("read {:?}: {}", path, e))?;
    raw.parse::<DocumentMut>()
        .map_err(|e| format!("parse {:?}: {}", path, e))
}

/// Read a JSON file into a `Value`, or `None` if absent.
///
/// Malformed JSON is an ERROR, not `None`. It used to be swallowed, which made an unparseable
/// `~/.codex/hooks.json` look like an empty one — so the merge started from scratch and the
/// install wrote maiTerm's hooks over every hook the user had (review C4). Every caller treats
/// `Err` as "log it and write nothing", which is the only safe reading of a file we cannot parse.
#[allow(dead_code)]
fn read_json(path: &Path) -> Result<Option<serde_json::Value>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(path).map_err(|e| format!("read {:?}: {}", path, e))?;
    serde_json::from_str(&raw)
        .map(Some)
        .map_err(|e| format!("parse {:?}: {} (leaving the file untouched)", path, e))
}

/// Edit `config.toml` inside maiTerm's shared write lock (`util::json_file::edit_text`): Agent
/// Defaults, the MCP proxy's entries and Codex itself write the same file, and a rename from a
/// copy read before another's write drops it. `f` returns false to write nothing (a refusal, or
/// nothing to do); an unchanged document isn't written either. A file that doesn't parse is
/// refused. Through a symlink to its target.
pub(crate) fn edit_document(path: &Path, create_if_absent: bool, mut f: impl FnMut(&mut DocumentMut) -> bool) -> Result<bool, String> {
    crate::util::json_file::edit_text(path, create_if_absent, |raw| {
        let raw = raw.unwrap_or("");
        let mut doc = raw.parse::<DocumentMut>().map_err(|e| format!("parse {:?}: {}", path, e))?;
        if !f(&mut doc) {
            return Ok(None);
        }
        let out = doc.to_string();
        Ok((out != raw).then_some(out))
    })
}

/// Edit `hooks.json` the same way. `f` gets the parsed file (None: absent) and returns the new
/// value, or None to write nothing; a value equal to the file's is not written. Malformed JSON
/// is an error and the file is left untouched (`read_json`).
fn edit_hooks_json(
    path: &Path,
    create_if_absent: bool,
    mut f: impl FnMut(Option<serde_json::Value>) -> Option<serde_json::Value>,
) -> Result<bool, String> {
    crate::util::json_file::edit_text(path, create_if_absent, |raw| {
        let existing = match raw {
            None => None,
            Some(r) => Some(
                serde_json::from_str::<serde_json::Value>(r)
                    .map_err(|e| format!("parse {:?}: {} (leaving the file untouched)", path, e))?,
            ),
        };
        let Some(new) = f(existing.clone()) else { return Ok(None) };
        if existing.as_ref() == Some(&new) {
            return Ok(None);
        }
        serde_json::to_string_pretty(&new).map(Some).map_err(|e| e.to_string())
    })
}

/// Atomic write of a file only maiTerm writes (its prompt): a unique temp file renamed over the target
/// so concurrent startup spawns calling `ensure_launch_helper` never collide on the same temp path.
#[allow(dead_code)]
fn atomic_write(path: &Path, contents: &str) -> Result<(), String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("maiterm");
    let tmp = path.with_file_name(format!("{file_name}.maiterm-tmp-{}-{seq}", std::process::id()));
    fs::write(&tmp, contents).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("write tmp {:?}: {}", tmp, e)
    })?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename {:?} -> {:?}: {}", tmp, path, e)
    })
}

/// Write a file and mark it executable (no-op chmod on non-unix).
#[allow(dead_code)]
fn write_executable(path: &Path, contents: &str) -> Result<(), String> {
    fs::write(path, contents).map_err(|e| format!("write {:?}: {}", path, e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("chmod {:?}: {}", path, e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn check_statusline_cleanup() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let home = root.join("home");
        let first = root.join("first");
        let second = root.join("second");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir(&first).unwrap();
        std::os::unix::fs::symlink(&first, home.join("skills")).unwrap();
        statusline_skill(&home, None).unwrap();
        publish_statusline(&second, false).unwrap();
        fs::remove_file(home.join("skills")).unwrap();
        std::os::unix::fs::symlink(&second, home.join("skills")).unwrap();
        statusline_skill(&home, Some(51234)).unwrap();
        assert!(!first.join("maiterm-statusline").exists());
        assert!(second.join("maiterm-statusline").is_dir());
        fs::File::create(second.join(".maiterm-statusline.lock")).unwrap();
        statusline_skill(&home, Some(51235)).unwrap();
        assert!(!second.join("maiterm-statusline").exists());
        statusline_skill(&home, None).unwrap();
        fs::rename(&second, root.join("moved")).unwrap();
        let peer = root.join("peer");
        fs::create_dir_all(&second).unwrap();
        fs::create_dir(&peer).unwrap();
        std::os::unix::fs::symlink(&second, peer.join("skills")).unwrap();
        statusline_skill(&peer, None).unwrap();
        statusline_skill(&home, Some(51234)).unwrap();
        assert!(second.join("maiterm-statusline").is_dir());
        statusline_skill(&peer, Some(51235)).unwrap();
        assert!(!second.join("maiterm-statusline").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn statusline_swap_preserves_changes_during_staging() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let dir = root.join("skills/maiterm-statusline");
        let stage = root.join("skills/.stage");
        publish_statusline(&root.join("skills"), false).unwrap();
        fs::create_dir(&stage).unwrap();
        let digest = managed_digest(&dir).unwrap().unwrap();
        fs::write(dir.join("setup.py"), "edited").unwrap();
        for remove in [false, true] {
            let slot = stage.join("bundle");
            if !remove {
                fs::create_dir(&slot).unwrap();
                for (name, text) in statusline_files() {
                    fs::write(slot.join(name), text).unwrap();
                }
            }
            assert!(replace_statusline(&dir, &slot, &digest, remove).is_err());
            assert_eq!(fs::read(dir.join("setup.py")).unwrap(), b"edited");
        }
        fs::remove_dir_all(root).unwrap();
    }

    // The test process shares its environment with parallel tests. Give each
    // root its own subprocess, including a private HOME for the fallback.
    #[cfg(unix)]
    #[test]
    fn codex_home_round_trip() {
        use crate::{agent_defaults, mailink::transcript};
        const RUN: &str = "MAITERM_TEST_CODEX_ROOT";
        let Some(sandbox) = std::env::var_os(RUN).map(PathBuf::from) else {
            for custom in [false, true] {
                let dir = std::env::temp_dir().join(format!("maiterm-codex-{}", uuid::Uuid::new_v4()));
                fs::create_dir_all(&dir).unwrap();
                let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
                cmd.args(["--exact", "claude_code::codex::tests::codex_home_round_trip", "--nocapture"])
                    .env(RUN, &dir).env("HOME", &dir).env("XDG_DATA_HOME", dir.join("data"))
                    .env_remove("CLAUDE_CONFIG_DIR").env_remove("CODEX_HOME");
                if custom {
                    cmd.env("CODEX_HOME", dir.join("custom $root"));
                }
                let out = cmd.output().unwrap();
                fs::remove_dir_all(&dir).unwrap();
                assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
                    "custom={custom}: {}", String::from_utf8_lossy(&out.stderr));
            }
            return;
        };
        assert_eq!(dirs::home_dir().unwrap(), sandbox);
        check_statusline_cleanup();
        assert!(crate::state::persistence::app_data_dir().unwrap().starts_with(&sandbox));
        let custom = std::env::var_os("CODEX_HOME").is_some();
        let root = sandbox.join(if custom { "custom $root" } else { ".codex" });
        let other = sandbox.join(if custom { ".codex" } else { "custom $root" });
        assert_eq!(local_home().unwrap(), root);
        assert_eq!(crate::relocate::agents::Homes::real().unwrap().codex, root);
        let prefs = Preferences { codex_hooks: true, ..Preferences::default() };
        let paths = agent_defaults::Paths::real(&prefs).unwrap();
        assert_eq!(paths.codex, root.join("config.toml"));
        fs::create_dir_all(&root).unwrap();
        fs::write(&paths.codex, "[mcp_servers.personal]\nurl = \"https://example.invalid/mcp\"\n").unwrap();
        CodexRegistrar.install(51234, "test", &[], &prefs);
        agent_defaults::set(&paths, agent_defaults::Runtime::Codex, "effort", Some("high")).unwrap();
        assert_eq!(agent_defaults::status(&paths).codex.effort.as_deref(), Some("high"));
        assert!(crate::mcp_proxy::entries::native_names().iter().any(|n| n == "personal"));
        let config = read_document(&paths.codex).unwrap();
        let server = &config["mcp_servers"][mcp_name()];
        assert_eq!(server["url"].as_str(), Some("http://127.0.0.1:51234/mcp"));
        assert_eq!(server["env_http_headers"]["x-maiterm-tab"].as_str(), Some("MAITERM_TAB_ID"));
        assert_eq!(server["http_headers"]["x-maiterm-authorization"].as_str(), Some("test"));
        let shim = root.join("hooks/agent-hook.sh");
        let hooks = root.join("hooks.json");
        let prompt = root.join("prompts/maiterm.md");
        let skill = root.join("skills/maiterm-statusline");
        assert!(skill.join("SKILL.md").is_file() && skill.join("setup.py").is_file());
        assert!(config.get("tui").is_none());
        assert!(shim.is_file() && prompt.is_file());
        let command = hook_command(&shim.to_string_lossy());
        let json = read_json(&hooks).unwrap().unwrap();
        assert_eq!(json["hooks"]["SessionStart"][0]["hooks"][0]["command"], command);
        let probe = std::process::Command::new("sh")
            .args(["-c", &format!("set -- {command}; printf '%s' \"$2\"")]).output().unwrap();
        assert_eq!(String::from_utf8(probe.stdout).unwrap(), shim.to_string_lossy());
        fs::remove_file(&shim).unwrap();
        fs::remove_file(&hooks).unwrap();
        CodexRegistrar.reassert_if_drifted(51234, "test", &prefs);
        assert!(shim.is_file() && hooks.is_file());

        let day = root.join("sessions/2026/12/12");
        fs::create_dir_all(&day).unwrap();
        let rollout = day.join("rollout-2026-12-12T12-00-00-resumed.jsonl");
        let usage = |n| serde_json::json!({"type":"event_msg","payload":{"type":"token_count",
            "info":{"last_token_usage":{"total_tokens":n},"model_context_window":100000}}});
        fs::write(&rollout, usage(1000).to_string()).unwrap();
        let read = || transcript::meta_for(AgentRuntime::Codex, "resumed").unwrap().context_tokens;
        assert_eq!(read(), 1000);
        fs::write(&rollout, format!("{}\n{}", usage(1000), usage(2500))).unwrap();
        assert_eq!(read(), 2500);

        // Another Codex-only instance owns a shared lease with no Claude lockfile.
        let peer = sandbox.join("peer");
        fs::create_dir(&peer).unwrap();
        std::os::unix::fs::symlink(root.join("skills"), peer.join("skills")).unwrap();
        statusline_skill(&peer, None).unwrap();
        statusline_skill(&root, Some(51234)).unwrap();
        assert!(skill.join("setup.py").is_file());
        statusline_skill(&root, None).unwrap();
        statusline_skill(&peer, Some(51235)).unwrap();
        CodexRegistrar.unregister(51234, "test");
        assert!(!skill.exists());
        assert!(!shim.exists() && !prompt.exists());
        assert!(!fs::read_to_string(&hooks).unwrap_or_default().contains("agent-hook.sh"));
        let config = read_document(&paths.codex).unwrap();
        assert!(config["mcp_servers"].get(mcp_name()).is_none());
        assert!(config["mcp_servers"].get("personal").is_some());
        assert_eq!(config["model_reasoning_effort"].as_str(), Some("high"));
        assert!(!other.exists());
    }

    fn count_maiterm_entries(event_arr: &serde_json::Value) -> usize {
        event_arr
            .as_array()
            .map(|a| a.iter().filter(|e| is_maiterm_entry(e)).count())
            .unwrap_or(0)
    }

    #[test]
    fn build_hooks_json_from_empty_produces_every_registered_event() {
        let shim = "/home/u/.codex/hooks/agent-hook.sh";
        let auth = "TOKEN_ABC";
        let v = build_hooks_json(None, shim);

        let hooks = v.get("hooks").and_then(|h| h.as_object()).unwrap();
        assert_eq!(hooks.len(), CODEX_HOOK_EVENTS.len(), "every registered event present");
        // Interrupt and SessionEnd were missing until review C5; both fire for real (the C7
        // trace observed SessionEnd), and C7's approval clearing hangs off Interrupt.
        assert!(hooks.contains_key("Interrupt") && hooks.contains_key("SessionEnd"));

        for &event in CODEX_HOOK_EVENTS {
            let arr = hooks.get(event).and_then(|e| e.as_array()).unwrap();
            assert_eq!(arr.len(), 1, "event {} has exactly one entry", event);
            let group = &arr[0];
            let cmd = group["hooks"][0]["command"].as_str().unwrap();
            assert!(cmd.contains("agent-hook.sh"), "{} command has shim", event);
            // The token is deliberately NOT here: it is read from $MAITERM_AUTH at run time
            // so the definition stays byte-identical across launches and stays trusted.
            assert!(!cmd.contains(auth), "{} command must not carry the auth token", event);
            assert_eq!(group["hooks"][0]["type"].as_str(), Some("command"));
            // Codex caps SessionEnd and Interrupt at 3s (default 1); everything else takes
            // our general 5s. Registering those two at 5 would be rejected.
            let want = if matches!(event, "SessionEnd" | "Interrupt") { 3 } else { 5 };
            assert_eq!(group["hooks"][0]["timeout"].as_i64(), Some(want), "{} timeout", event);

            // SessionStart carries the startup|resume matcher; others have none.
            if event == "SessionStart" {
                assert_eq!(group.get("matcher").and_then(|m| m.as_str()), Some("startup|resume"));
            } else {
                assert!(group.get("matcher").is_none(), "{} has no matcher", event);
            }
        }
    }

    #[test]
    fn build_hooks_json_is_idempotent() {
        let shim = "/home/u/.codex/hooks/agent-hook.sh";
        let first = build_hooks_json(None, shim);

        // Re-run feeding its own output back in: the result must be unchanged, which is what
        // lets the 30s reassert run forever without ever invalidating hook trust.
        let second = build_hooks_json(Some(first.clone()), shim);
        assert_eq!(first, second, "re-running changes nothing");

        let hooks = second.get("hooks").and_then(|h| h.as_object()).unwrap();
        assert_eq!(hooks.len(), CODEX_HOOK_EVENTS.len());
        for &event in CODEX_HOOK_EVENTS {
            let arr = hooks.get(event).unwrap();
            assert_eq!(count_maiterm_entries(arr), 1, "{}: still exactly one maiTerm entry", event);
            let cmd = arr.as_array().unwrap()[0]["hooks"][0]["command"].as_str().unwrap();
            assert_eq!(cmd, format!("bash \"{}\"", shim), "{}: stable definition", event);
        }
    }

    #[test]
    fn build_hooks_json_preserves_non_maiterm_entries() {
        let shim = "/home/u/.codex/hooks/agent-hook.sh";

        // Pre-existing user hook on Stop that is NOT maiTerm's.
        let existing = serde_json::json!({
            "hooks": {
                "Stop": [
                    { "hooks": [ { "type": "command", "command": "echo user-stop", "timeout": 10 } ] }
                ]
            },
            "someOtherTopLevel": { "keep": true }
        });

        let v = build_hooks_json(Some(existing), shim);

        // Top-level non-hooks key preserved.
        assert_eq!(v["someOtherTopLevel"]["keep"].as_bool(), Some(true));

        let stop = v["hooks"]["Stop"].as_array().unwrap();
        // The user's entry + our one maiTerm entry.
        assert_eq!(stop.len(), 2, "user entry preserved alongside ours");
        assert_eq!(count_maiterm_entries(&v["hooks"]["Stop"]), 1);

        // The non-maiTerm entry is untouched (still references echo user-stop).
        let has_user = stop.iter().any(|e| {
            e["hooks"][0]["command"].as_str() == Some("echo user-stop")
        });
        assert!(has_user, "user's Stop hook survived");
    }

    #[test]
    fn strip_maiterm_hooks_removes_only_ours_and_drops_empty_events() {
        let shim = "/home/u/.codex/hooks/agent-hook.sh";
        // Build with ours, plus inject a user Stop hook.
        let mut v = build_hooks_json(None, shim);
        v["hooks"]["Stop"].as_array_mut().unwrap().push(serde_json::json!({
            "hooks": [{ "type": "command", "command": "echo user-stop", "timeout": 10 }]
        }));

        let cleaned = strip_maiterm_hooks(v);
        let hooks = cleaned["hooks"].as_object().unwrap();

        // Only Stop survives (it had a non-maiTerm entry); all our-only events dropped.
        assert_eq!(hooks.len(), 1, "only Stop remains");
        let stop = hooks.get("Stop").and_then(|e| e.as_array()).unwrap();
        assert_eq!(stop.len(), 1);
        assert_eq!(count_maiterm_entries(&cleaned["hooks"]["Stop"]), 0, "no maiTerm entries left");
        assert_eq!(stop[0]["hooks"][0]["command"].as_str(), Some("echo user-stop"));
    }

    #[test]
    fn hook_command_is_stable_and_carries_no_secret() {
        let shim = "/h/.codex/hooks/agent-hook.sh";
        // Local form: the shim path and nothing else. Codex records hook trust against the
        // exact command string, so anything per-launch here (the auth token, formerly $1)
        // produced a new untrusted definition every restart and the hooks silently stopped
        // running (review C1). This also lets dev and prod share one trusted definition.
        assert_eq!(hook_command(shim), format!("bash \"{}\"", shim));
    }

    #[test]
    fn hook_definitions_are_identical_across_launches_with_different_tokens() {
        // The property that makes hook trust survive a restart, stated directly.
        let shim = "/h/.codex/hooks/agent-hook.sh";
        let a = build_hooks_json(None, shim);
        let b = build_hooks_json(None, shim);
        assert_eq!(a, b);
        let cmd = a["hooks"]["Stop"][0]["hooks"][0]["command"].as_str().unwrap();
        assert_eq!(cmd, format!("bash \"{}\"", shim));
    }

    #[test]
    fn remote_hook_definitions_survive_tunnel_and_token_changes() {
        let (config_block, hooks_json, prompt) = render_codex_remote_artifacts(40123, "REMOTE_TOK");

        // config.toml block: streamable-HTTP /mcp url + http_headers (NOT bearer_token).
        assert!(config_block.contains("[mcp_servers."), "has table header:\n{}", config_block);
        // No bare `[mcp_servers]` parent header — it would accumulate on reconnect
        // re-runs of the textual block-merge and break TOML parsing.
        assert!(
            config_block.trim_start().starts_with("[mcp_servers.maiterm-dev]"),
            "block starts with the dotted sub-table, no bare parent header:\n{}",
            config_block
        );
        assert!(config_block.contains("http://127.0.0.1:40123/mcp"), "tunnel port in url");
        assert!(config_block.contains("x-maiterm-authorization"), "auth via http_headers");
        assert!(!config_block.contains("bearer_token"), "no bearer_token for streamable_http");

        let (next_config, next_hooks, _) = render_codex_remote_artifacts(40124, "NEXT_TOK");
        assert!(next_config.contains("http://127.0.0.1:40124/mcp"));
        assert_eq!(hooks_json, next_hooks);
        assert!(hooks_json.contains(REMOTE_SHIM_PLACEHOLDER));
        assert!(!hooks_json.contains("40123"));
        assert!(!hooks_json.contains("REMOTE_TOK"), "no auth token in the hook definition");

        assert!(prompt.contains("initSession"), "prompt reinforces initSession");
    }

    #[test]
    fn put_codex_mcp_entry_sets_url_and_token() {
        let name = "maiterm-dev";
        let mut doc = DocumentMut::new();
        put_codex_mcp_entry(&mut doc, name, 51234, "AUTHXYZ");

        let rendered = doc.to_string();
        assert!(rendered.contains("[mcp_servers.maiterm-dev]"), "table header present:\n{}", rendered);
        assert_eq!(
            doc["mcp_servers"][name]["url"].as_str(),
            Some("http://127.0.0.1:51234/mcp")
        );
        // Auth goes via http_headers (Codex rejects bearer_token for streamable_http).
        assert!(rendered.contains("http_headers"), "http_headers present:\n{}", rendered);
        assert!(rendered.contains("x-maiterm-authorization"), "auth header present:\n{}", rendered);
        assert!(rendered.contains("AUTHXYZ"), "token present:\n{}", rendered);
        // Tab identity rides the transport: env_http_headers maps the header to an env var
        // NAME (not a value), so each agent resolves its own tab and one shared config entry
        // stays correct for every tab on the host.
        assert_eq!(
            doc["mcp_servers"][name]["env_http_headers"]["x-maiterm-tab"].as_str(),
            Some("MAITERM_TAB_ID"),
            "tab header maps to the env var name:\n{}",
            rendered
        );
        assert!(!rendered.contains("bearer_token"), "no bearer_token in our entry:\n{}", rendered);
    }

    /// Run the shipped shim with a payload and return its stdout.
    /// Gated with its only caller — otherwise this is dead code on Windows.
    #[cfg(unix)]
    fn run_shim(payload: &str, env: &[(&str, &str)]) -> Option<String> {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let dir = std::env::temp_dir().join(format!(
            "maiterm-shim-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join("agent-hook.sh");
        std::fs::write(&path, AGENT_HOOK_SHIM).ok()?;
        let mut cmd = Command::new("bash");
        // HOME points at an empty dir so the ~/.aiterm fallback finds nothing.
        cmd.arg(&path).env("HOME", &dir)
            .env_remove("MAITERM_PORT").env_remove("MAITERM_AUTH").env_remove("MAITERM_TAB_ID");
        for (k, v) in env {
            cmd.env(k, v);
        }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        child.stdin.take().unwrap().write_all(payload.as_bytes()).ok()?;
        let out = child.wait_with_output().ok()?;
        let _ = std::fs::remove_dir_all(&dir);
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    // Actually EXECUTES the shipped bash shim (which then shells out to `curl`), so it needs a
    // POSIX environment, not just a compiler. Gated for the same reason as the `sh -n` tests in
    // lockfile.rs: the Windows CI job is only useful if a red run means a real defect.
    #[cfg(unix)]
    #[test]
    fn shim_always_emits_valid_json_even_with_nothing_to_talk_to() {
        // The fail-safe that matters: a hook printing anything but JSON is a hook error in the
        // agent's face on every event. No port, and an unreachable port, must both answer {}.
        let start = "{\"hook_event_name\":\"SessionStart\",\"session_id\":\"s\"}";
        let stop = "{\"hook_event_name\":\"Stop\",\"session_id\":\"s\"}";
        for payload in [start, stop] {
            assert_eq!(run_shim(payload, &[]).as_deref(), Some("{}"), "no port configured");
            // 9 is reserved/discard — nothing is listening, so curl fails fast.
            assert_eq!(
                run_shim(payload, &[("MAITERM_PORT", "9"), ("MAITERM_TAB_ID", "tab-1"), ("MAITERM_AUTH", "test")]).as_deref(),
                Some("{}"),
                "unreachable server"
            );
        }
    }

    #[test]
    fn shim_asks_for_priming_on_session_start_only() {
        // Both query params are load-bearing and were absent entirely until review C2:
        // `prime=1` is what makes the server answer with a body at all, and `format=codex` is
        // what makes that body Codex's SessionStart output shape instead of bare text — which
        // Codex would fail to parse as JSON.
        assert!(AGENT_HOOK_SHIM.contains("prime=1&format=codex"), "SessionStart asks for both");
        assert!(AGENT_HOOK_SHIM.contains("hook_event_name\\\":\\\"SessionStart")
            || AGENT_HOOK_SHIM.contains("\"hook_event_name\":\"SessionStart\""),
            "gated on the event name");
        // Every other event stays observational: its curl still discards the response.
        assert!(AGENT_HOOK_SHIM.contains(">/dev/null 2>&1 || true"), "non-priming branch intact");
    }

    #[test]
    fn put_codex_mcp_entry_accepts_an_inline_parent_table() {
        // `mcp_servers = { … }` is valid TOML for the same thing as `[mcp_servers.x]`. The old
        // `as_table_mut().expect(…)` panicked on it, so a user who wrote their config this way
        // crashed the install (review C4).
        let name = "maiterm-dev";
        let user_toml = "model = \"o3\"\nmcp_servers = { other = { url = \"http://localhost:9999/mcp\" } }\n";
        let mut doc = user_toml.parse::<DocumentMut>().unwrap();
        assert!(put_codex_mcp_entry(&mut doc, name, 7000, "NEWTOK"));

        let out = doc.to_string();
        assert_eq!(doc["mcp_servers"]["other"]["url"].as_str(), Some("http://localhost:9999/mcp"));
        assert_eq!(doc["mcp_servers"][name]["url"].as_str(), Some("http://127.0.0.1:7000/mcp"));
        assert!(out.contains("model = \"o3\""), "user key preserved:\n{}", out);
        // Still valid TOML after the edit.
        assert!(out.parse::<DocumentMut>().is_ok(), "round-trips:\n{}", out);
    }

    #[test]
    fn put_codex_mcp_entry_accepts_an_inline_child_table() {
        let name = "maiterm-dev";
        let user_toml = format!(
            "[mcp_servers]\nother = {{ url = \"http://localhost:9999/mcp\" }}\n{name} = {{ url = \"http://127.0.0.1:1/mcp\" }}\n"
        );
        let mut doc = user_toml.parse::<DocumentMut>().unwrap();
        assert!(put_codex_mcp_entry(&mut doc, name, 7000, "NEWTOK"));

        let out = doc.to_string();
        assert_eq!(doc["mcp_servers"][name]["url"].as_str(), Some("http://127.0.0.1:7000/mcp"));
        assert_eq!(doc["mcp_servers"]["other"]["url"].as_str(), Some("http://localhost:9999/mcp"));
        assert!(out.contains("NEWTOK"), "token written into the inline table:\n{}", out);
        assert!(out.parse::<DocumentMut>().is_ok(), "round-trips:\n{}", out);
    }

    #[test]
    fn put_codex_mcp_entry_refuses_a_non_table_and_changes_nothing() {
        // Overwriting would destroy whatever the user meant by it. Refusing returns false, and
        // the install skips the write on false.
        let name = "maiterm-dev";
        let user_toml = "mcp_servers = \"not a table\"\n";
        let mut doc = user_toml.parse::<DocumentMut>().unwrap();
        assert!(!put_codex_mcp_entry(&mut doc, name, 7000, "TOK"));
        assert_eq!(doc.to_string(), user_toml, "document untouched");
    }

    #[test]
    fn read_json_reports_a_malformed_file_rather_than_calling_it_absent() {
        // `None` meant "no file", so the merge started from scratch and the install wrote over
        // every hook the user had (review C4).
        let dir = std::env::temp_dir().join(format!("maiterm-c4-json-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("hooks.json");

        std::fs::write(&p, "{ not json").unwrap();
        assert!(read_json(&p).is_err(), "malformed is an error, not None");

        std::fs::write(&p, "{\"hooks\":{}}").unwrap();
        assert!(read_json(&p).unwrap().is_some(), "valid parses");

        std::fs::remove_file(&p).unwrap();
        assert!(read_json(&p).unwrap().is_none(), "absent is None");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn put_codex_mcp_entry_preserves_user_content() {
        let name = "maiterm-dev";
        let user_toml = "\
# my codex config
model = \"o3\"

[mcp_servers.other]
url = \"http://localhost:9999/mcp\"
bearer_token = \"keepme\"
";
        let mut doc = user_toml.parse::<DocumentMut>().unwrap();
        put_codex_mcp_entry(&mut doc, name, 7000, "NEWTOK");

        let out = doc.to_string();
        // User's top-level key + comment survive (format-preserving).
        assert!(out.contains("# my codex config"), "comment preserved:\n{}", out);
        assert!(out.contains("model = \"o3\""), "user key preserved:\n{}", out);
        // User's unrelated mcp server survives.
        assert_eq!(doc["mcp_servers"]["other"]["bearer_token"].as_str(), Some("keepme"));
        assert_eq!(doc["mcp_servers"]["other"]["url"].as_str(), Some("http://localhost:9999/mcp"));
        // Ours added alongside it, auth via http_headers (no bearer_token of our own).
        assert_eq!(doc["mcp_servers"][name]["url"].as_str(), Some("http://127.0.0.1:7000/mcp"));
        assert!(out.contains("x-maiterm-authorization"), "our auth header present:\n{}", out);
        assert!(out.contains("NEWTOK"), "our token present:\n{}", out);
    }

    #[test]
    fn remove_codex_mcp_entry_drops_only_our_table() {
        let name = "maiterm-dev";
        let mut doc = DocumentMut::new();
        put_codex_mcp_entry(&mut doc, name, 7000, "TOK");
        put_codex_mcp_entry(&mut doc, "other", 8000, "OTHERTOK");

        let changed = remove_codex_mcp_entry(&mut doc, name);
        assert!(changed);
        assert!(doc["mcp_servers"].get(name).is_none(), "our table removed");
        assert_eq!(doc["mcp_servers"]["other"]["url"].as_str(), Some("http://127.0.0.1:8000/mcp"), "other survives");
        assert!(doc.to_string().contains("OTHERTOK"), "other's token survives");

        // Removing again is a no-op (returns false).
        assert!(!remove_codex_mcp_entry(&mut doc, name));
    }
}
