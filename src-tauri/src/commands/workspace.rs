use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{Emitter, State};

use crate::state::{save_state, AppState, Pane, Preferences, Tab, Workspace};
use crate::state::workspace::WorkspaceNote;
use crate::state::persistence::{app_data_dir, app_data_slug, parse_state};
use crate::state::workspace::{EditorFileInfo, SplitDirection, TabType};
use crate::state::ScrollbackDb;
use crate::commands::window::{TabContext, clone_workspace_with_id_mapping};

/// Extract any scrollback from imported AppData tabs into SQLite and clear from structs.
fn migrate_imported_scrollback(data: &mut crate::state::AppData, db: &ScrollbackDb) {
    for win in &mut data.windows {
        for ws in &mut win.workspaces {
            for pane in &mut ws.panes {
                for tab in &mut pane.tabs {
                    if let Some(ref sb) = tab.scrollback {
                        let _ = db.save(&tab.id, sb, None);
                        tab.scrollback = None;
                    }
                }
            }
            for tab in &mut ws.archived_tabs {
                if let Some(ref sb) = tab.scrollback {
                    let _ = db.save(&tab.id, sb, None);
                    tab.scrollback = None;
                }
            }
        }
    }
}

/// Set once the process is on its way out (a restart's pre-relaunch flush, or any quit), and
/// never cleared. From then on `delete_tab` / `delete_pane` refuse: every shell is about to
/// die, and each dying shell's `pty-close` asks its window to close the tab. The frontend's
/// guard against that (`terminalsStore.shuttingDown`) is per-WEBVIEW, so a restart carried out
/// by one window left every other window deleting tabs in the seconds before exit — and those
/// deletes were saved, so the tabs were simply gone after the relaunch (2026-10-14 and -15, one
/// ENAGIC tab each time, both restarts filed from the second window). Refusing here covers every
/// window and every exit path at once, whatever order their events arrive in.
static SHUTTING_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn is_shutting_down() -> bool {
    SHUTTING_DOWN.load(std::sync::atomic::Ordering::SeqCst)
}

/// A restart is about to end the process: refuse tab/pane deletes from here on, and tell every
/// window to stand down its own pty-close handling too. If the relaunch then fails, the refusal
/// stays for the rest of the session — the updater already tells the human to quit and reopen,
/// and a tab that closes without being deleted just comes back on that next launch.
#[tauri::command]
pub fn begin_shutdown(app: tauri::AppHandle, state: State<'_, Arc<AppState>>) {
    // Here too, not only in `run_shutdown_cleanup`: an update's relaunch can end the process
    // without it, and a last window closing stops its shells before `exit_app`.
    crate::restart_resume::mark_working_agents(&state);
    SHUTTING_DOWN.store(true, std::sync::atomic::Ordering::SeqCst);
    log::info!("begin_shutdown: tab and pane deletes are refused until exit");
    let _ = app.emit("app-shutting-down", ());
}

/// The human answered the "Ask to resume agents on quit" question: quit, or not at all if they
/// never answer.
#[tauri::command]
pub fn quit_app(app: tauri::AppHandle, resume_agents: bool) {
    crate::restart_resume::set_skip(!resume_agents);
    let _ = app.emit("quit-requested", ());
}

#[tauri::command]
pub fn exit_app(app: tauri::AppHandle, state: State<'_, Arc<AppState>>) {
    log::info!("exit_app called — cleaning up and terminating process");
    run_shutdown_cleanup(&state);

    // Spawn a watchdog: if the main exit doesn't complete within 2s
    // (e.g. PTY threads stuck on Windows), force-terminate the process.
    let app_clone = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(2));
        log::warn!("Force-exiting after 2s timeout");
        app_clone.exit(0);
    });

    app.exit(0);
}

/// Shutdown cleanup shared by every exit path: the frontend-invoked `exit_app`
/// (menu "Quit" → `quit-requested` → frontend save → this command) AND the
/// native-quit `RunEvent::ExitRequested` handler in `lib.rs` (Dock → Quit,
/// `osascript … to quit`, logout/restart — none of which reach `on_menu_event`).
///
/// Idempotent: a one-shot guard runs the body at most once, so the menu path
/// (whose `app.exit` also produces a RunEvent) never double-cleans.
///
/// Clearing the running marker here is what stops a *clean* native quit from
/// being reported as `previous_run.crashed` on the next launch — the previous
/// code only cleared it from `exit_app`, which native quits bypass entirely.
pub fn run_shutdown_cleanup(state: &Arc<AppState>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static DONE: AtomicBool = AtomicBool::new(false);
    // Before anything below kills a PTY: each kill is a pty-close some window would act on.
    SHUTTING_DOWN.store(true, Ordering::SeqCst);
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }

    // Clear the crash marker FIRST: even if a later step stalls, a graceful
    // quit must never look like a crash.
    crate::state::persistence::clear_running_marker();

    // While every agent is still running, and before the flush that saves it.
    crate::restart_resume::mark_working_agents(state);

    // Final state flush. Periodic autosave covers most of it, but a native
    // quit skips the frontend's on-quit save, so persist current app_data now.
    // `flush_state`, not `save_state`: a save can sit in the coalescing window, and nothing
    // runs after this to write it.
    let data_clone = state.app_data.read().clone();
    if let Err(e) = crate::state::persistence::flush_state(&data_clone) {
        log::warn!("Final state save on shutdown failed: {}", e);
    }

    // Shut down the Claude Code MCP server gracefully (releases the port)
    if let Some(tx) = state.mcp_shutdown.lock().take() {
        let _ = tx.send(true);
    }
    let port = *state.mcp_port.read();
    let auth = state.mcp_auth.read().clone().unwrap_or_default();
    // An isolated instance registered nothing; unregistering would remove dev's own entries.
    if let Some(port) = port.filter(|_| crate::instance::global_write_refusal().is_none()) {
        for r in crate::claude_code::registrar::all_registrars() {
            r.unregister(port, &auth);
        }
        crate::mcp_proxy::entries::remove_all();
    }

    // Kill all SSH MCP tunnels
    crate::commands::ssh_tunnel::kill_all_tunnels(state);

    // Stdio MCP servers run in process groups of their own, outside maiTerm's, each with its key
    // in its environment: nothing else ends them (docs/mcp-proxy.md §2.1).
    crate::mcp_proxy::stdio::stop_all();

    // Stop running stack services cleanly (Ctrl-C -> SIGTERM -> SIGKILL, capped total wait)
    // BEFORE killing PTYs so SIGHUP-ignoring daemons (mysqld, postgres, nginx, php-fpm)
    // flush and exit instead of surviving orphaned to launchd.
    crate::pty::stop_services_for_shutdown(state);

    // Kill all remaining PTYs and terminate their foreground process groups before exit.
    crate::pty::kill_all_ptys_for_shutdown(state);
}

#[tauri::command]
pub fn sync_state(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    log::info!("Forcing state sync to disk");
    let data_clone = state.app_data.read().clone();
    // Synchronous: the update relaunch/install and quit paths call this right before the
    // process ends, so it must not leave the write in save_state's coalescing window. (A
    // non-last window closing also calls it; that one write per close is fine.)
    crate::state::persistence::flush_state(&data_clone)?;
    log::info!("State saved successfully");
    Ok(())
}

#[tauri::command]
pub fn get_app_data(state: State<'_, Arc<AppState>>) -> crate::state::AppData {
    state.app_data.read().clone()
}

/// How many live tabs (any window) claim `session_id` via their runtime's session-id trigger
/// var. The frontend's contested-resume probe: auto-resume replays fork (`--fork-session`)
/// instead of plain-resuming a sid another tab still claims — two tabs running one session is
/// never intended, even though duplication copying the sid is (reload / fork workflows).
#[tauri::command]
pub fn count_session_id_claimants(state: State<'_, Arc<AppState>>, session_id: String) -> usize {
    state.app_data.read().session_id_claimants(&session_id)
}

#[tauri::command]
pub fn create_workspace(window: tauri::Window, state: State<'_, Arc<AppState>>, name: String) -> Result<Workspace, String> {
    let label = window.label().to_string();
    let workspace = Workspace::new(name);
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        win.workspaces.push(workspace.clone());
        win.active_workspace_id = Some(workspace.id.clone());
        app_data.clone()
    };
    save_state(&data_clone)?;
    Ok(workspace)
}

#[tauri::command]
pub fn delete_workspace(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
) -> Result<Vec<super::tasks::WorkspaceTasksSync>, String> {
    let label = window.label().to_string();
    let (data_clone, tab_ids, updated_tasks) = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        // Collect all tab IDs (active + archived) and task IDs (live + archived) before removal.
        let tab_ids: Vec<String> = win.workspaces.iter()
            .filter(|w| w.id == workspace_id)
            .flat_map(|w| {
                w.panes.iter().flat_map(|p| p.tabs.iter().map(|t| t.id.clone()))
                    .chain(w.archived_tabs.iter().map(|t| t.id.clone()))
            })
            .collect();
        let removed_task_ids: std::collections::HashSet<String> = win.workspaces.iter()
            .filter(|w| w.id == workspace_id)
            .flat_map(super::tasks::workspace_task_ids)
            .collect();
        let old_index = win.workspaces.iter().position(|w| w.id == workspace_id).unwrap_or(0);
        win.workspaces.retain(|w| w.id != workspace_id);
        let updated_tasks = super::tasks::prune_window_blocked_by(win, &removed_task_ids, "");
        for w in &mut app_data.windows {
            for ws in &mut w.workspaces {
                ws.mesh_links.retain(|id| id != &workspace_id);
            }
        }
        let unbridged = crate::agent_bridge::release(&mut app_data, &tab_ids);
        crate::agent_bridge::publish_all(tauri::Manager::app_handle(&window), unbridged);
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        if win.active_workspace_id.as_ref() == Some(&workspace_id) {
            // Activate adjacent: prefer previous, fall back to next
            let adjacent = old_index.min(win.workspaces.len().saturating_sub(1));
            win.active_workspace_id = win.workspaces.get(adjacent).map(|w| w.id.clone());
        }
        (app_data.clone(), tab_ids, updated_tasks)
    };
    // Clean up scrollback from SQLite
    for id in &tab_ids {
        let _ = state.scrollback_db.delete(id);
    }
    save_state(&data_clone)?;
    Ok(updated_tasks)
}

#[tauri::command]
pub fn rename_workspace(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    name: String,
) -> Result<(), String> {
    let label = window.label().to_string();
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
            workspace.name = name;
        }
        app_data.clone()
    };
    save_state(&data_clone)
}

#[tauri::command]
pub fn split_pane(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    target_pane_id: String,
    direction: SplitDirection,
    scrollback: Option<String>,
    editor_file: Option<EditorFileInfo>,
) -> Result<Pane, String> {
    let label = window.label().to_string();
    let new_pane = if let Some(file_info) = editor_file {
        let name = file_info
            .file_path
            .rsplit('/')
            .next()
            .unwrap_or(&file_info.file_path)
            .to_string();
        let tab = Tab::new_editor(name.clone(), file_info);
        let tab_id = tab.id.clone();
        Pane {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            tabs: vec![tab],
            active_tab_id: Some(tab_id),
        }
    } else {
        Pane::new("Terminal".to_string())
    };
    if let Some(ref sb) = scrollback {
        if let Some(tab) = new_pane.tabs.first() {
            let _ = state.scrollback_db.save(&tab.id, sb, None);
        }
    }
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
            if let Some(ref root) = workspace.split_root {
                workspace.split_root =
                    Some(root.split_pane(&target_pane_id, &new_pane.id, direction, false));
            }
            workspace.panes.push(new_pane.clone());
            workspace.active_pane_id = Some(new_pane.id.clone());
            app_data.clone()
        } else {
            return Err("Workspace not found".to_string());
        }
    };
    save_state(&data_clone)?;
    Ok(new_pane)
}

#[tauri::command]
pub fn delete_pane(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
) -> Result<(), String> {
    if is_shutting_down() {
        log::info!("delete_pane: refused pane {pane_id} — the app is shutting down");
        return Ok(());
    }
    let label = window.label().to_string();
    let (data_clone, tab_ids) = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        if let Some(workspace) = win.workspaces.iter().find(|w| w.id == workspace_id) {
            crate::hive::refuse_pane_close(workspace, &pane_id)?;
        }
        // Collect tab IDs before removal for SQLite cleanup
        let tab_ids: Vec<String> = win.workspaces.iter()
            .filter(|w| w.id == workspace_id)
            .flat_map(|w| w.panes.iter())
            .filter(|p| p.id == pane_id)
            .flat_map(|p| p.tabs.iter().map(|t| t.id.clone()))
            .collect();
        if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
            if let Some(ref root) = workspace.split_root {
                workspace.split_root = root.remove_pane(&pane_id);
            }
            workspace.panes.retain(|p| p.id != pane_id);
            if workspace.active_pane_id.as_ref() == Some(&pane_id) {
                workspace.active_pane_id = workspace.panes.first().map(|p| p.id.clone());
            }
        }
        let unbridged = crate::agent_bridge::release(&mut app_data, &tab_ids);
        crate::agent_bridge::publish_all(tauri::Manager::app_handle(&window), unbridged);
        (app_data.clone(), tab_ids)
    };
    // Clean up scrollback from SQLite
    for id in &tab_ids {
        let _ = state.scrollback_db.delete(id);
    }
    save_state(&data_clone)
}

#[tauri::command]
pub fn rename_pane(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    name: String,
) -> Result<(), String> {
    let label = window.label().to_string();
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
            if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
                pane.name = name;
            }
        }
        app_data.clone()
    };
    save_state(&data_clone)
}

/// Compute the storage insertion index for a new (unpinned) tab opened from `after_tab_id`.
///
/// Normally inserts immediately after the anchor (`idx + 1`). When the anchor is pinned,
/// pinned tabs are always displayed clustered at the front of the tab strip regardless of
/// their storage index (pinning sets `tab.pinned` without moving the tab in `pane.tabs`).
/// Inserting before the first unpinned tab places the new tab directly after the pinned
/// cluster in display order instead of dropping it at the end of the strip.
pub(crate) fn tab_insert_index(tabs: &[Tab], after_tab_id: Option<&str>) -> usize {
    let Some(id) = after_tab_id else {
        return tabs.len();
    };
    let Some(idx) = tabs.iter().position(|t| t.id == id) else {
        return tabs.len();
    };
    if tabs[idx].pinned {
        tabs.iter().position(|t| !t.pinned).unwrap_or(tabs.len())
    } else {
        idx + 1
    }
}

#[tauri::command]
pub fn create_tab(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    name: String,
    after_tab_id: Option<String>,
    hive_copy_of: Option<String>,
    service_id: Option<String>,
    service_target: Option<String>,
    activate: Option<bool>,
) -> Result<Tab, String> {
    let label = window.label().to_string();
    let mut tab = Tab::new(name);
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
            crate::hive::refuse_tab_create(workspace, hive_copy_of.as_deref(), service_id.as_deref())?;
            // A Hive's pane has no active tab (§5); the only tabs made there are a reload's copy
            // and service tabs, which are never active either (docs/stack.md §7). Callers can
            // also pass `activate: Some(false)` (e.g. tab reload) so creating the replacement
            // never disturbs `pane.active_tab_id` while state is still being carried over.
            let activate = activate.unwrap_or(true) && workspace.hive.is_none() && service_id.is_none();
            let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) else {
                return Err("Pane not found".to_string());
            };
            let insert_idx = tab_insert_index(&pane.tabs, after_tab_id.as_deref());
            pane.tabs.insert(insert_idx, tab.clone());
            if activate {
                pane.active_tab_id = Some(tab.id.clone());
            }
            // Born bound: a service tab is never an ordinary tab, not even between two calls.
            if service_id.is_some() {
                if let Err(e) = bind_service_copy(workspace, &pane_id, &tab.id, service_id, service_target) {
                    for p in workspace.panes.iter_mut() {
                        p.tabs.retain(|t| t.id != tab.id);
                    }
                    return Err(e);
                }
                if let Some(t) = workspace.panes.iter().flat_map(|p| p.tabs.iter()).find(|t| t.id == tab.id) {
                    tab = t.clone();
                }
            }
            app_data.clone()
        } else {
            return Err("Pane not found".to_string());
        }
    };
    save_state(&data_clone)?;
    Ok(tab)
}

/// Which tab a pane shows after the active one is closed, archived, or moved out: the nearest
/// non-suspended visible tab to its left (then right), skipping strip-hidden tabs (stack
/// services and Hive tabs). Falls back to the nearest suspended visible tab only when no
/// non-suspended visible tabs remain.
///
/// A strip-hidden tab is never a pane's active tab (docs/stack.md §7, docs/hive.md §5) — it
/// is not in the strip, so selecting one leaves the strip with nothing selected and the pane
/// blank. Preferring non-suspended tabs keeps closing a tab from jumping onto a tab the human
/// parked. The frontend enforces the same rule in `pickNextActiveTab`; this is the copy that
/// survives a restart, because `active_tab_id` is persisted from here.
pub(crate) fn pick_active_after_close(tabs: &[crate::state::Tab], closed_index: usize) -> Option<String> {
    if tabs.is_empty() {
        return None;
    }
    // `tabs` is the list AFTER the removal, so the closed tab's left neighbour now sits at
    // `closed_index - 1`. Walk left from `start`, then right from `start + 1`: first for a
    // non-suspended visible tab, then any visible tab if all remaining tabs are suspended.
    let start = closed_index.saturating_sub(1).min(tabs.len() - 1);
    let find = |pred: fn(&crate::state::Tab) -> bool| -> Option<String> {
        for tab in tabs[..=start].iter().rev() {
            if pred(tab) {
                return Some(tab.id.clone());
            }
        }
        for tab in &tabs[start + 1..] {
            if pred(tab) {
                return Some(tab.id.clone());
            }
        }
        None
    };
    find(|t| !t.is_strip_hidden() && !t.is_suspended())
        .or_else(|| find(|t| !t.is_strip_hidden()))
}

/// Which tab a pane shows after deleting the active tab: if this delete is the tail of a tab
/// reload (`replaced_by`), hand focus atomically to the non-hidden replacement tab; otherwise
/// fall back to `pick_active_after_close`.
pub(crate) fn pick_active_after_delete(
    tabs: &[crate::state::Tab],
    closed_index: usize,
    replaced_by: Option<&str>,
) -> Option<String> {
    if let Some(new_id) = replaced_by {
        if tabs.iter().any(|t| t.id == new_id && !t.is_strip_hidden()) {
            return Some(new_id.to_string());
        }
    }
    pick_active_after_close(tabs, closed_index)
}

/// Apply the invariant to one pane: if its active tab is strip-hidden (a stack service or a
/// Hive tab) or it has none, select the first tab that IS in the strip, or nothing when
/// there is none.
///
/// `set_active_tab` can only name a tab, and the frontend needs "none" as an answer: a pane
/// whose only remaining tabs are hidden is a legal state (docs/stack.md §7, docs/hive.md §5), and
/// `create_tab` makes every new tab active — including a service tab minted into such a
/// pane, which would otherwise persist as its active tab with nothing to put back.
#[tauri::command]
pub fn heal_pane_active_tab(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
) -> Result<Option<String>, String> {
    let label = window.label().to_string();
    let (data_clone, active) = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        let workspace = win
            .workspaces
            .iter_mut()
            .find(|w| w.id == workspace_id)
            .ok_or("Workspace not found")?;
        let pane = workspace
            .panes
            .iter_mut()
            .find(|p| p.id == pane_id)
            .ok_or("Pane not found")?;
        let healthy = pane
            .active_tab_id
            .as_ref()
            .and_then(|id| pane.tabs.iter().find(|t| &t.id == id))
            .is_some_and(|t| !t.is_strip_hidden());
        if healthy {
            return Ok(pane.active_tab_id.clone());
        }
        pane.active_tab_id = pane
            .tabs
            .iter()
            .find(|t| !t.is_strip_hidden() && !t.is_suspended())
            .or_else(|| pane.tabs.iter().find(|t| !t.is_strip_hidden()))
            .map(|t| t.id.clone());
        let active = pane.active_tab_id.clone();
        (app_data.clone(), active)
    };
    save_state(&data_clone)?;
    Ok(active)
}

#[tauri::command]
pub fn delete_tab(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    replaced_by: Option<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    if is_shutting_down() {
        // A reload's original goes even now: its replacement is already saved, so refusing
        // would bring back BOTH (two tabs resuming one session).
        let replacement_saved = replaced_by.as_deref().is_some_and(|new_id| {
            state.app_data.read().window(&label).is_some_and(|win| {
                win.workspaces.iter().flat_map(|w| w.panes.iter()).flat_map(|p| p.tabs.iter()).any(|t| t.id == new_id)
            })
        });
        if !replacement_saved {
            log::info!("delete_tab: refused tab {tab_id} — the app is shutting down");
            return Ok(());
        }
    }
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
            crate::hive::refuse_tab_close(workspace, &tab_id, replaced_by.as_deref())?;
            if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
                if pane.active_tab_id.as_ref() == Some(&tab_id) {
                    let old_index = pane.tabs.iter().position(|t| t.id == tab_id).unwrap_or(0);
                    pane.tabs.retain(|t| t.id != tab_id);
                    pane.active_tab_id = pick_active_after_delete(&pane.tabs, old_index, replaced_by.as_deref());
                } else {
                    pane.tabs.retain(|t| t.id != tab_id);
                }
            }
        }
        // A reload's original has handed its bridge over by now (carry_tab_state_on_reload).
        let unbridged = crate::agent_bridge::release(&mut app_data, std::slice::from_ref(&tab_id));
        crate::agent_bridge::publish_all(tauri::Manager::app_handle(&window), unbridged);
        app_data.clone()
    };
    // Clean up scrollback from SQLite
    let _ = state.scrollback_db.delete(&tab_id);
    save_state(&data_clone)
}

#[tauri::command]
pub fn move_tab_to_workspace(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    source_workspace_id: String,
    source_pane_id: String,
    tab_id: String,
    target_workspace_id: String,
) -> Result<Option<super::tasks::TabMoveTaskSync>, String> {
    let label = window.label().to_string();
    let (data_clone, task_sync) = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        {
            let find = |id: &str| win.workspaces.iter().find(|w| w.id == id);
            let source_ws = find(&source_workspace_id).ok_or("Source workspace not found")?;
            let target_ws = find(&target_workspace_id).ok_or("Target workspace not found")?;
            if target_ws.panes.is_empty() {
                return Err("Target workspace has no panes".to_string());
            }
            crate::hive::refuse_tab_move(source_ws, &tab_id, Some(target_ws))?;
        }

        // Extract the tab (and its tasks, when crossing workspaces) from source workspace
        let source_ws = win.workspaces.iter_mut().find(|w| w.id == source_workspace_id)
            .ok_or("Source workspace not found")?;
        let source_pane = source_ws.panes.iter_mut().find(|p| p.id == source_pane_id)
            .ok_or("Source pane not found")?;
        let tab_pos = source_pane.tabs.iter().position(|t| t.id == tab_id)
            .ok_or("Tab not found")?;
        let mut tab = source_pane.tabs.remove(tab_pos);
        // The stack is per-workspace (docs/stack.md §5): a service tab that leaves takes
        // the process with it but not the binding, or the source workspace would show a
        // running service with no tab and mint a second process on the next start.
        tab.unbind_service();

        // Fix source pane's active tab if we removed the active one
        if source_pane.active_tab_id.as_ref() == Some(&tab_id) {
            source_pane.active_tab_id = pick_active_after_close(&source_pane.tabs, tab_pos);
        }

        // Same-window move: preserve cross-workspace `blocked_by` edges so moving a tab never
        // prematurely unblocks downstream tasks in the window.
        let (moved_tasks, carried_streams) = if source_workspace_id != target_workspace_id {
            super::tasks::extract_tab_tasks(source_ws, &tab_id, false)
        } else {
            (Vec::new(), Vec::new())
        };
        let moved_id_list: Vec<String> = moved_tasks.iter().map(|t| t.id.clone()).collect();
        let moved_ids: std::collections::HashSet<String> = moved_id_list.iter().cloned().collect();
        let source_sync = (!moved_ids.is_empty()).then(|| super::tasks::WorkspaceTasksSync {
            workspace_id: source_ws.id.clone(),
            tasks: source_ws.tasks.clone(),
            workstreams: source_ws.workstreams.clone(),
            rev: source_ws.task_rev,
        });

        // Insert into target workspace's first pane and make it the active tab
        let target_ws = win.workspaces.iter_mut().find(|w| w.id == target_workspace_id)
            .ok_or("Target workspace not found")?;
        let target_pane = target_ws.panes.first_mut()
            .ok_or("Target workspace has no panes")?;
        target_pane.active_tab_id = Some(tab.id.clone());
        target_pane.tabs.push(tab);
        super::tasks::ingest_tab_tasks(target_ws, moved_tasks, carried_streams);
        let target_sync = (!moved_ids.is_empty()).then(|| super::tasks::WorkspaceTasksSync {
            workspace_id: target_ws.id.clone(),
            tasks: target_ws.tasks.clone(),
            workstreams: target_ws.workstreams.clone(),
            rev: target_ws.task_rev,
        });
        if !moved_ids.is_empty() {
            super::tasks::retarget_task_follow_ups(
                &mut app_data,
                &moved_ids,
                &source_workspace_id,
                &target_workspace_id,
            );
        }
        let task_sync = match (source_sync, target_sync) {
            (Some(s), Some(t)) => Some(super::tasks::TabMoveTaskSync {
                moved_ids: moved_id_list,
                updated: vec![s, t],
            }),
            _ => None,
        };

        (app_data.clone(), task_sync)
    };
    save_state(&data_clone)?;
    Ok(task_sync)
}

/// Move a tab between panes within the same workspace. The tab (and its PTY)
/// moves as-is — nothing is cloned or respawned. If the source pane is left
/// empty it is removed and the split tree collapses around it.
#[tauri::command]
pub fn move_tab_to_pane(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    source_pane_id: String,
    tab_id: String,
    target_pane_id: String,
    insert_before_tab_id: Option<String>,
) -> Result<(), String> {
    if source_pane_id == target_pane_id {
        return Err("Source and target pane are the same".to_string());
    }
    let label = window.label().to_string();
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        let workspace = win.workspaces.iter_mut().find(|w| w.id == workspace_id)
            .ok_or("Workspace not found")?;
        // Validate the target before mutating — extracting the tab first
        // would lose it if the target lookup failed.
        if !workspace.panes.iter().any(|p| p.id == target_pane_id) {
            return Err("Target pane not found".to_string());
        }
        crate::hive::refuse_tab_move(workspace, &tab_id, None)?;

        // Extract the tab from the source pane
        let source_pane = workspace.panes.iter_mut().find(|p| p.id == source_pane_id)
            .ok_or("Source pane not found")?;
        let tab_pos = source_pane.tabs.iter().position(|t| t.id == tab_id)
            .ok_or("Tab not found")?;
        let tab = source_pane.tabs.remove(tab_pos);
        if source_pane.active_tab_id.as_ref() == Some(&tab_id) {
            source_pane.active_tab_id = pick_active_after_close(&source_pane.tabs, tab_pos);
        }
        let source_now_empty = source_pane.tabs.is_empty();

        // Insert into the target pane and focus it
        let target_pane = workspace.panes.iter_mut().find(|p| p.id == target_pane_id)
            .ok_or("Target pane not found")?;
        let insert_pos = insert_before_tab_id
            .as_ref()
            .and_then(|id| target_pane.tabs.iter().position(|t| &t.id == id))
            .unwrap_or(target_pane.tabs.len());
        target_pane.tabs.insert(insert_pos, tab);
        target_pane.active_tab_id = Some(tab_id.clone());

        if source_now_empty {
            if let Some(ref root) = workspace.split_root {
                workspace.split_root = root.remove_pane(&source_pane_id);
            }
            workspace.panes.retain(|p| p.id != source_pane_id);
        }
        workspace.active_pane_id = Some(target_pane_id.clone());

        app_data.clone()
    };
    save_state(&data_clone)
}

/// Move a tab into a brand-new split pane (no clone — the tab itself moves,
/// PTY intact). The new pane is created by splitting `target_pane_id` in
/// `direction`; `before` places it on the left/top side. An emptied source
/// pane is removed and the split tree collapses around it.
#[tauri::command]
pub fn move_tab_to_split(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    source_pane_id: String,
    tab_id: String,
    target_pane_id: String,
    direction: SplitDirection,
    before: Option<bool>,
) -> Result<Pane, String> {
    let label = window.label().to_string();
    let (data_clone, new_pane) = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        let workspace = win.workspaces.iter_mut().find(|w| w.id == workspace_id)
            .ok_or("Workspace not found")?;
        if !workspace.panes.iter().any(|p| p.id == target_pane_id) {
            return Err("Target pane not found".to_string());
        }
        crate::hive::refuse_tab_move(workspace, &tab_id, None)?;

        let source_pane = workspace.panes.iter_mut().find(|p| p.id == source_pane_id)
            .ok_or("Source pane not found")?;
        // Splitting a pane off with its only tab would just churn pane IDs —
        // the layout ends up identical.
        if source_pane_id == target_pane_id && source_pane.tabs.len() == 1 {
            return Err("Cannot split a pane using its only tab".to_string());
        }
        let tab_pos = source_pane.tabs.iter().position(|t| t.id == tab_id)
            .ok_or("Tab not found")?;
        let tab = source_pane.tabs.remove(tab_pos);
        if source_pane.active_tab_id.as_ref() == Some(&tab_id) {
            source_pane.active_tab_id = pick_active_after_close(&source_pane.tabs, tab_pos);
        }
        let source_now_empty = source_pane.tabs.is_empty();

        let pane_name = match tab.tab_type {
            TabType::Terminal => "Terminal".to_string(),
            _ => tab.name.clone(),
        };
        let new_pane = Pane {
            id: uuid::Uuid::new_v4().to_string(),
            name: pane_name,
            tabs: vec![tab],
            active_tab_id: Some(tab_id.clone()),
        };
        if let Some(ref root) = workspace.split_root {
            workspace.split_root = Some(root.split_pane(
                &target_pane_id,
                &new_pane.id,
                direction,
                before.unwrap_or(false),
            ));
        }
        workspace.panes.push(new_pane.clone());

        if source_now_empty {
            if let Some(ref root) = workspace.split_root {
                workspace.split_root = root.remove_pane(&source_pane_id);
            }
            workspace.panes.retain(|p| p.id != source_pane_id);
        }
        workspace.active_pane_id = Some(new_pane.id.clone());

        (app_data.clone(), new_pane)
    };
    save_state(&data_clone)?;
    Ok(new_pane)
}

#[tauri::command]
pub fn rename_tab(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    name: String,
    custom_name: Option<bool>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.name = name;
                if let Some(cn) = custom_name {
                    tab.custom_name = cn;
                }
            }
        }
    }
    // Persist eagerly: renames otherwise live only in memory until some other
    // command triggers save_state() or a clean shutdown runs sync_state. An
    // updater relaunch (or any uncatchable exit) would lose the rename.
    let data_clone = app_data.clone();
    drop(app_data);
    let _ = save_state(&data_clone);
    Ok(())
}

/// Update an editor tab's file info and name (for replacing the displayed file in-place).
/// Searches all workspaces/panes in the current window to find the tab by ID.
#[tauri::command]
pub fn update_editor_tab_file(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    tab_id: String,
    name: String,
    file_info: EditorFileInfo,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    for workspace in &mut win.workspaces {
        for pane in &mut workspace.panes {
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.editor_file = Some(file_info);
                tab.name = name;
                let data_clone = app_data.clone();
                drop(app_data);
                let _ = save_state(&data_clone);
                return Ok(());
            }
        }
    }
    Err("Tab not found".to_string())
}

#[tauri::command]
pub fn set_active_workspace(window: tauri::Window, state: State<'_, Arc<AppState>>, workspace_id: String) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    win.active_workspace_id = Some(workspace_id.clone());
    // Clear import highlight on activation
    if let Some(ws) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        ws.import_highlight = false;
    }
    // Persist eagerly, like rename_tab: the active workspace otherwise lives only
    // in memory until some unrelated command saves. Suspending the workspace you're
    // looking at moves the pointer *after* the suspend has already been written, so
    // an exit without a final flush would leave a suspended workspace recorded as
    // the active one — and the next launch has to repair that.
    let data_clone = app_data.clone();
    drop(app_data);
    let _ = save_state(&data_clone);
    crate::browser_link::touch_window(&state, &label);
    Ok(())
}

/// `owed_tab_ids`: tabs still waiting their turn in the window's restore queue. One that was being
/// woken already lost its pty_id at the last suspend, so only the window knows it is owed back.
#[tauri::command]
pub fn suspend_workspace(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    owed_tab_ids: Option<Vec<String>>,
) -> Result<(), String> {
    let owed = owed_tab_ids.unwrap_or_default();
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    let ws = win.workspaces.iter_mut().find(|w| w.id == workspace_id).ok_or("Workspace not found")?;
    ws.suspended = true;
    let hive = ws.hive.is_some();
    // Give the workspace's live terminal tabs their proper suspended status — the
    // frontend already killed the PTYs, so leaving pty_id set would relapse the
    // high-watermark and make these tabs read as "live" on the next restart.
    // Remember which tabs were live (wake_on_resume) so resuming the workspace
    // brings back exactly that set, like app-restart session restore.
    for pane in ws.panes.iter_mut() {
        for tab in pane.tabs.iter_mut() {
            if matches!(tab.tab_type, TabType::Terminal) && tab.pty_id.is_some() {
                tab.pty_id = None;
                tab.suspended_at = Some(iso_now());
                tab.wake_on_resume = true;
            } else if matches!(tab.tab_type, TabType::Terminal) && owed.contains(&tab.id) {
                tab.wake_on_resume = true;
            }
        }
    }
    save_state(&app_data)?;
    drop(app_data);
    // A suspended Hive's workers hold no queued run or resource (docs/hive.md §6.8): told on resume.
    // The window released them before killing the PTYs (`hive_suspend_runs`); this is the backstop.
    if hive {
        crate::hive::queue::park_workspace(&workspace_id, "your Hive was suspended");
    }
    Ok(())
}

#[tauri::command]
pub fn resume_workspace(
    window: tauri::Window,
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
) -> Result<Vec<String>, String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    let ws = win.workspaces.iter_mut().find(|w| w.id == workspace_id).ok_or("Workspace not found")?;
    // A resumed Hive's coordinator is owed a status digest (docs/hive.md §11.2); a Done one is
    // woken by a message instead.
    let digest_for = ws.hive.as_ref().filter(|h| ws.suspended && h.status != "done").map(|h| h.id.clone());
    let hive = ws.hive.is_some();
    ws.suspended = false;
    crate::hive::queue::unpark_workspace(&workspace_id);
    // Hand back the tabs that were live when this workspace was suspended so the
    // frontend can respawn them. The flag stays until the tab has a PTY (`set_tab_pty_id`): they
    // come back one at a time, and quitting before a tab's turn must not lose it.
    let mut wake_tab_ids = Vec::new();
    for pane in ws.panes.iter_mut() {
        for tab in pane.tabs.iter_mut() {
            if tab.wake_on_resume {
                wake_tab_ids.push(tab.id.clone());
            }
        }
    }
    save_state(&app_data)?;
    drop(app_data);
    // Before the window respawns the tabs, so the coordinator's session start finds it owed.
    if let Some(root) = digest_for.as_deref().and_then(crate::hive::paths::hive_root) {
        if let Err(e) = crate::hive::owed::owe_digest(&crate::hive::paths::HivePaths::new(root), crate::hive::owed::WHY_RESUME) {
            log::warn!("hive in workspace {workspace_id}: resume digest not owed: {e}");
        }
    }
    // Waiters held while it was suspended launch now (docs/hive.md §6.8).
    if hive {
        crate::hive::waiters::poll_soon(state.inner().clone(), app, workspace_id);
    }
    Ok(wake_tab_ids)
}

#[tauri::command]
pub fn set_active_pane(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        workspace.active_pane_id = Some(pane_id);
    }
    drop(app_data);
    crate::browser_link::touch_window(&state, &label);
    Ok(())
}

#[tauri::command]
pub fn set_active_tab(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
            pane.active_tab_id = Some(tab_id.clone());
            // Clear import highlight on activation
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.import_highlight = false;
            }
        }
    }
    crate::browser_link::touch_tab(&tab_id);
    Ok(())
}

#[tauri::command]
pub fn set_tab_pty_id(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    pty_id: String,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.pty_id = Some(pty_id);
                // Tab is live again — drop its suspended-age timestamp and any
                // pending wake-on-resume marker.
                tab.suspended_at = None;
                tab.wake_on_resume = false;
            }
        }
    }
    Ok(())
}

#[tauri::command]
pub fn suspend_tab(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    cwd: Option<String>,
    ssh_command: Option<String>,
    remote_cwd: Option<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    let workspace = win.workspaces.iter_mut()
        .find(|w| w.id == workspace_id)
        .ok_or("Workspace not found")?;
    let pane = workspace.panes.iter_mut()
        .find(|p| p.id == pane_id)
        .ok_or("Pane not found")?;
    let tab = pane.tabs.iter_mut()
        .find(|t| t.id == tab_id)
        .ok_or("Tab not found")?;

    tab.pty_id = None;
    tab.restore_cwd = cwd;
    tab.restore_ssh_command = ssh_command;
    tab.restore_remote_cwd = remote_cwd;
    tab.suspended_at = Some(iso_now());
    // Explicitly suspended — don't auto-wake it on workspace resume.
    tab.wake_on_resume = false;
    let worker = tab.hive_role.as_deref() == Some(crate::hive::ROLE_WORKER);
    let coordinator = tab.hive_role.as_deref() == Some(crate::hive::ROLE_COORDINATOR);
    // Its next mount tells it where the Hive stands (docs/hive.md §11.2): notices sent meanwhile
    // reach no agent.
    let digest_for = workspace.hive.as_ref().filter(|h| coordinator && h.status != "done").map(|h| h.id.clone());

    let data_clone = app_data.clone();
    drop(app_data);
    if worker {
        crate::hive::run::release_for_tab(state.inner().clone(), tab_id.clone(), "your tab was suspended");
    }
    if let Some(root) = digest_for.as_deref().and_then(crate::hive::paths::hive_root) {
        if let Err(e) = crate::hive::owed::owe_digest(&crate::hive::paths::HivePaths::new(root), crate::hive::owed::WHY_TAB_RESUME) {
            log::warn!("hive: coordinator tab {tab_id}'s resume digest not owed: {e}");
        }
    }
    save_state(&data_clone)
}

/// One tab's new suspended state for `mark_tabs_suspended`.
#[derive(serde::Deserialize)]
pub struct TabSuspendMark {
    pub tab_id: String,
    /// Last-active time (ISO 8601) to record as the suspend age; None → now.
    pub suspended_at: Option<String>,
}

/// Bulk-mark terminal tabs as properly suspended: clear the stale `pty_id` and
/// stamp `suspended_at`. Session restore calls this for tabs that weren't
/// genuinely live at the last shutdown, so the on-disk active-vs-suspended state
/// stops lying (a tab keeps its `pty_id` forever unless explicitly suspended).
/// Window-scoped and idempotent; only the listed terminal tabs are touched.
#[tauri::command]
pub fn mark_tabs_suspended(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    updates: Vec<TabSuspendMark>,
) -> Result<(), String> {
    if updates.is_empty() {
        return Ok(());
    }
    let marks: HashMap<String, Option<String>> =
        updates.into_iter().map(|u| (u.tab_id, u.suspended_at)).collect();

    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;

    let mut changed = false;
    for ws in win.workspaces.iter_mut() {
        for pane in ws.panes.iter_mut() {
            for tab in pane.tabs.iter_mut() {
                if !matches!(tab.tab_type, TabType::Terminal) {
                    continue;
                }
                if let Some(ts) = marks.get(&tab.id) {
                    tab.pty_id = None;
                    tab.suspended_at = Some(ts.clone().unwrap_or_else(iso_now));
                    tab.wake_on_resume = false;
                    changed = true;
                }
            }
        }
    }

    if changed {
        let data_clone = app_data.clone();
        drop(app_data);
        save_state(&data_clone)?;
    }
    Ok(())
}

#[tauri::command]
pub fn set_tab_pinned(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    pinned: bool,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    let workspace = win.workspaces.iter_mut()
        .find(|w| w.id == workspace_id)
        .ok_or("Workspace not found")?;
    let pane = workspace.panes.iter_mut()
        .find(|p| p.id == pane_id)
        .ok_or("Pane not found")?;
    let tab = pane.tabs.iter_mut()
        .find(|t| t.id == tab_id)
        .ok_or("Tab not found")?;

    tab.pinned = pinned;

    let data_clone = app_data.clone();
    drop(app_data);
    save_state(&data_clone)
}

#[tauri::command]
pub fn set_sidebar_width(window: tauri::Window, state: State<'_, Arc<AppState>>, width: u32) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    win.sidebar_width = width;
    Ok(())
}

/// Save `data` off the command thread: these setters are async so a slow disk never stalls the
/// window, and the write itself is the only blocking part.
async fn save_detached(data: crate::state::AppData) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || save_state(&data))
        .await
        .map_err(|e| e.to_string())?
}

/// Open or close this window's Files column (docs/file-tree.md §3.1). Called only from the
/// human's toggle: nothing else may change the column, because a width change at a streaming
/// agent makes it duplicate its scrollback.
#[tauri::command]
pub async fn set_file_tree_open(window: tauri::Window, state: State<'_, Arc<AppState>>, open: bool) -> Result<(), String> {
    let data = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(window.label()).ok_or("Window not found")?;
        win.file_tree_open = open;
        app_data.clone()
    };
    save_detached(data).await
}

/// The Files column's width, committed once when a resize gesture ends. Clamped here too, so a
/// bad value from anywhere can't make the column unusable on the next launch.
#[tauri::command]
pub async fn set_file_tree_width(window: tauri::Window, state: State<'_, Arc<AppState>>, width: u32) -> Result<(), String> {
    use crate::state::workspace::{FILE_TREE_MAX_WIDTH, FILE_TREE_MIN_WIDTH};
    let data = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(window.label()).ok_or("Window not found")?;
        win.file_tree_width = width.clamp(FILE_TREE_MIN_WIDTH, FILE_TREE_MAX_WIDTH);
        app_data.clone()
    };
    save_detached(data).await
}

/// Pin (or, with None, unpin) the Files root for one workspace (docs/file-tree.md §4.2). The
/// value is a `watch::place` string — "/abs" or "user@host:/abs" — and is stored as given: the
/// frontend got it from `ft_resolve_place` or the folder picker, which already canonicalized it.
#[tauri::command]
pub async fn set_workspace_file_tree_pin(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    place: Option<String>,
) -> Result<(), String> {
    let place = place.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
    let data = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(window.label()).ok_or("Window not found")?;
        let ws = win.workspaces.iter_mut().find(|w| w.id == workspace_id).ok_or("Workspace not found")?;
        ws.file_tree_pin = place;
        app_data.clone()
    };
    save_detached(data).await
}

#[tauri::command]
pub fn set_sidebar_collapsed(window: tauri::Window, state: State<'_, Arc<AppState>>, collapsed: bool) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    win.sidebar_collapsed = collapsed;
    Ok(())
}

#[tauri::command]
pub fn set_split_ratio(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    split_id: String,
    ratio: f64,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(ref root) = workspace.split_root {
            workspace.split_root = Some(root.set_ratio(&split_id, ratio.clamp(0.1, 0.9)));
        }
    }
    Ok(())
}

#[tauri::command]
pub fn set_tab_scrollback(
    state: State<'_, Arc<AppState>>,
    tab_id: String,
    scrollback: Option<String>,
) -> Result<(), String> {
    match scrollback {
        Some(ref data) => {
            // Record the live grid size when this tab has a running terminal,
            // so background spawns after restart use real dimensions.
            let size = state
                .tab_pty_map
                .read()
                .get(&tab_id)
                .cloned()
                .and_then(|pty_id| state.live_grid_size(&pty_id));
            state.scrollback_db.save(&tab_id, data, size)
        }
        None => state.scrollback_db.delete(&tab_id),
    }
}

#[tauri::command]
pub fn set_tab_notes(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    notes: Option<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.notes = notes;
            }
        }
    }
    save_state(&app_data)?;
    Ok(())
}

#[tauri::command]
pub fn set_tab_notes_open(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    open: bool,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.notes_open = open;
            }
        }
    }
    Ok(())
}

#[tauri::command]
pub fn set_tab_tasks_open(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    open: bool,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.tasks_open = open;
            }
        }
    }
    Ok(())
}

/// Exempt one tab from (or return it to) Overlord supervision (docs/overlord.md §11).
#[tauri::command]
pub fn set_tab_overlord_exempt(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    exempt: bool,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    let workspace = win.workspaces.iter_mut()
        .find(|w| w.id == workspace_id)
        .ok_or("Workspace not found")?;
    let pane = workspace.panes.iter_mut()
        .find(|p| p.id == pane_id)
        .ok_or("Pane not found")?;
    let tab = pane.tabs.iter_mut()
        .find(|t| t.id == tab_id)
        .ok_or("Tab not found")?;

    tab.overlord_exempt = exempt;

    let data_clone = app_data.clone();
    drop(app_data);
    save_state(&data_clone)
}

/// Whether a tab in ANY window is muted, itself or by its workspace (docs/mute.md). For a window
/// announcing something on behalf of a tab it doesn't hold: its own store sees only its own tabs.
#[tauri::command]
pub fn is_tab_muted(state: State<'_, Arc<AppState>>, tab_id: String) -> bool {
    state.app_data.read().tab_muted(&tab_id)
}

/// Mute one tab, or unmute it (docs/mute.md): nothing from it notifies the human, the phone's
/// push included (`AppData::tab_muted`).
#[tauri::command]
pub fn set_tab_muted(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    muted: bool,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let tab = app_data
        .window_mut(&label)
        .ok_or("Window not found")?
        .workspaces
        .iter_mut()
        .find(|w| w.id == workspace_id)
        .ok_or("Workspace not found")?
        .panes
        .iter_mut()
        .find(|p| p.id == pane_id)
        .ok_or("Pane not found")?
        .tabs
        .iter_mut()
        .find(|t| t.id == tab_id)
        .ok_or("Tab not found")?;
    tab.muted = muted;
    let data_clone = app_data.clone();
    drop(app_data);
    save_state(&data_clone)
}

/// Turn a tab's auto-continue on or off and place its stop line (docs/tasks-run-order.md §6.3).
/// Both written together: the stop line means nothing without the switch, and the engine reads
/// them as one setting. Found by tab id across this window, since the engine knows only the tab.
#[tauri::command]
pub fn set_tab_auto_continue(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    tab_id: String,
    auto_continue: bool,
    stop_after: Option<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let tab = app_data
        .window_mut(&label)
        .ok_or("Window not found")?
        .workspaces
        .iter_mut()
        .flat_map(|w| w.panes.iter_mut())
        .flat_map(|p| p.tabs.iter_mut())
        .find(|t| t.id == tab_id)
        .ok_or("Tab not found")?;
    tab.auto_continue = auto_continue;
    tab.stop_after = stop_after.filter(|s| !s.is_empty());
    let data_clone = app_data.clone();
    drop(app_data);
    save_state(&data_clone)
}

/// Mute every tab in a workspace, or unmute it (docs/mute.md). See `set_tab_muted`.
#[tauri::command]
pub fn set_workspace_muted(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    muted: bool,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let workspace = app_data
        .window_mut(&label)
        .ok_or("Window not found")?
        .workspaces
        .iter_mut()
        .find(|w| w.id == workspace_id)
        .ok_or("Workspace not found")?;
    workspace.muted = muted;
    let data_clone = app_data.clone();
    drop(app_data);
    save_state(&data_clone)
}

/// Show a workspace under another in the sidebar, or back at the top level (`parent_id`
/// None). One level deep, in one window: the parent may not itself sit under something, and a
/// workspace that has workspaces under it can't move under another.
#[tauri::command]
pub fn set_workspace_parent(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    parent_id: Option<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    check_parent(&win.workspaces, &workspace_id, parent_id.as_deref())?;
    let workspace = win
        .workspaces
        .iter_mut()
        .find(|w| w.id == workspace_id)
        .ok_or("Workspace not found")?;
    workspace.parent_id = parent_id;
    let data_clone = app_data.clone();
    drop(app_data);
    save_state(&data_clone)
}

/// Why `workspace_id` can't go under `parent_id` in these workspaces, if it can't.
pub(crate) fn check_parent(workspaces: &[Workspace], workspace_id: &str, parent_id: Option<&str>) -> Result<(), String> {
    let Some(parent_id) = parent_id else { return Ok(()) };
    if parent_id == workspace_id {
        return Err("A workspace can't be shown under itself".into());
    }
    let parent = workspaces.iter().find(|w| w.id == parent_id).ok_or("That workspace isn't in this window")?;
    if parent.overlord {
        return Err("Nothing can be shown under the Overlord".into());
    }
    if parent.parent_id.as_deref().is_some_and(|p| workspaces.iter().any(|w| w.id == p)) {
        return Err(format!("{} is already shown under another workspace; nesting is one level deep", parent.name));
    }
    if workspaces.iter().any(|w| w.parent_id.as_deref() == Some(workspace_id)) {
        return Err("Other workspaces are shown under this one; move them out first".into());
    }
    Ok(())
}

/// The frontend stack store publishes its runtime snapshot here on every change, so the
/// SessionStart priming can name what is up without asking the webview. Whole-map replace
/// per window's worth of rows is overkill; rows are keyed by copy key (`stack::copy_key`: the
/// service id for its own folder), so a publish just upserts the ones it carries and drops the
/// keys it names as gone.
#[tauri::command]
pub fn publish_stack_runtime(
    state: State<'_, Arc<AppState>>,
    rows: Vec<crate::state::app_state::StackRuntimeRow>,
    removed: Option<Vec<String>>,
) -> Result<(), String> {
    let mut map = state.stack_runtime.write();
    for key in removed.unwrap_or_default() {
        map.remove(&key);
    }
    for row in rows {
        map.insert(crate::stack::copy_key(&row.service_id, &row.target), row);
    }
    Ok(())
}

/// Run `f` on one tab's follow-ups under the write lock and persist (docs/follow-ups.md).
/// Looks in the archive too: an archived tab keeps its follow-ups, and cancelling one there
/// must still persist.
///
/// Rust is the authority for the list, and every change is ONE atomic operation on it — never a
/// whole list written back from the frontend mirror. That shape lost updates: two operations in
/// flight both read the same mirror, and the second write undid the first (a cancelled follow-up
/// came back). It also let a delivery on a reloaded tab's ORIGINAL id land after the reload had
/// moved the follow-up to the replacement, so both delivered it.
fn with_tab_follow_ups<R>(
    window: &tauri::Window,
    state: &State<'_, Arc<AppState>>,
    workspace_id: &str,
    tab_id: &str,
    f: impl FnOnce(&mut Vec<crate::state::workspace::FollowUp>) -> R,
) -> Result<(R, Vec<crate::state::workspace::FollowUp>), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    let workspace = win.workspaces.iter_mut()
        .find(|w| w.id == workspace_id)
        .ok_or("Workspace not found")?;
    let tab = workspace.panes.iter_mut()
        .flat_map(|p| p.tabs.iter_mut())
        .chain(workspace.archived_tabs.iter_mut())
        .find(|t| t.id == tab_id)
        .ok_or("Tab not found")?;
    let out = f(&mut tab.follow_ups);
    let now = tab.follow_ups.clone();

    let data_clone = app_data.clone();
    drop(app_data);
    save_state(&data_clone)?;
    Ok((out, now))
}

/// Add one follow-up to a tab. Returns the tab's list as it now stands, for the mirror.
#[tauri::command]
pub fn add_tab_follow_up(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    tab_id: String,
    mut follow_up: crate::state::workspace::FollowUp,
) -> Result<Vec<crate::state::workspace::FollowUp>, String> {
    // A watch script's approval is decided HERE, from the scripts a human approved — never taken
    // from what the frontend sent (§5.1), and never from the waiver preference, which the runner
    // reads live. The same answer for a follow-up put back after a delivery that didn't happen:
    // if a human approved it, its digest is in the set.
    if crate::watch::is_script_kind(&follow_up.due.kind) {
        // A host only on the remote kind, and the remote kind only with one: either half alone
        // would run it on the wrong machine, or on none.
        if (follow_up.due.kind == crate::watch::REMOTE_KIND) != follow_up.due.host.is_some() {
            return Err("A watch script's kind and host disagree.".into());
        }
        if follow_up.due.script.as_ref().is_some_and(|s| s.len() > crate::watch::MAX_SCRIPT_BYTES) {
            return Err(format!("A watch script can be at most {} KB.", crate::watch::MAX_SCRIPT_BYTES / 1024));
        }
        let app_data = state.app_data.read();
        follow_up.due.approved = crate::watch::follow_up_approved(&app_data, &follow_up);
    }
    // A Hive's queen mid New goal (docs/hive.md §11.5): her follow-ups are about to be cleared with
    // the old goal, and one made now would reach the fresh session as the old goal's.
    if crate::hive::new_goal::queen_follow_up_refusal(&state.app_data.read(), &tab_id, &follow_up.id) {
        return Err(crate::hive::new_goal::IN_PROGRESS_REFUSAL.to_string());
    }
    let ((), list) = with_tab_follow_ups(&window, &state, &workspace_id, &tab_id, |list| {
        if !list.iter().any(|f| f.id == follow_up.id) {
            list.push(follow_up);
        }
    })?;
    Ok(list)
}

/// TAKE one follow-up off a tab: remove it if, and only if, the tab still holds it. `None` means
/// it wasn't there — cancelled, or MOVED by a reload — and the caller must not act on it. This
/// is what delivery claims with before it types anything: the claim and the removal are one
/// step, so a follow-up is delivered from exactly one tab.
#[tauri::command]
pub fn take_tab_follow_up(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    tab_id: String,
    follow_up_id: String,
) -> Result<Option<Vec<crate::state::workspace::FollowUp>>, String> {
    let (taken, list) = with_tab_follow_ups(&window, &state, &workspace_id, &tab_id, |list| {
        let before = list.len();
        list.retain(|f| f.id != follow_up_id);
        list.len() < before
    })?;
    if taken {
        // A delivery that fails puts it back; a New goal lets that put-back through (§11.5).
        crate::hive::new_goal::note_taken(&tab_id, &follow_up_id);
    }
    Ok(taken.then_some(list))
}

/// Mark an event follow-up's condition as MET (docs/follow-ups.md §5): the service came up or
/// stopped, the task ended, or what it waited on is gone. From then on it is due. Only once —
/// the first observation stands, so two windows or two ticks racing can't rewrite when it
/// happened — and never for a time follow-up, whose due time is its own. `None` when nothing
/// changed: not there (cancelled, delivered, moved by a reload), already met, or a time one.
#[tauri::command]
pub fn meet_tab_follow_up(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    tab_id: String,
    follow_up_id: String,
    met_at: String,
    outcome: String,
) -> Result<Option<Vec<crate::state::workspace::FollowUp>>, String> {
    let (met, list) = with_tab_follow_ups(&window, &state, &workspace_id, &tab_id, |list| {
        meet_follow_up(list, &follow_up_id, met_at, outcome, None)
    })?;
    Ok(met.then_some(list))
}

/// Also how the watch-script runner meets one (`watch.rs`), with what the script printed as
/// `report`.
pub(crate) fn meet_follow_up(
    list: &mut [crate::state::workspace::FollowUp],
    id: &str,
    met_at: String,
    outcome: String,
    report: Option<String>,
) -> bool {
    match list.iter_mut().find(|f| f.id == id) {
        Some(f) if f.due.kind != "at" && f.due.met_at.is_none() => {
            f.due.met_at = Some(met_at);
            f.due.outcome = Some(outcome);
            f.due.report = report;
            true
        }
        _ => false,
    }
}

/// What the agent is told when its human declines a watch script: the outcome of a script that
/// was met by being refused. Reads after "when your watch script … passes —", like "it BROKE
/// instead", and steers the agent away from re-arming the same script in a loop. Says "will not
/// run", never "never ran": a script that ran under the unattended waiver asks again once the
/// waiver is turned off, and can be declined then.
pub(crate) const DECLINED_OUTCOME: &str =
    "your human DECLINED it instead — it will not run, so nothing is checking the condition. Don't schedule the same script again; ask your human if you still need to wait on this";

/// Decline a watch script (docs/follow-ups.md §5.1): the human read it and said no. It is MET
/// with `DECLINED_OUTCOME` rather than removed, so ordinary delivery tells the agent — through
/// the same draft guard and take-before-type as any other — instead of leaving it believing it
/// is still watching. A met script never runs (`watch.rs` collects only unmet ones). Desktop
/// and phone both decline through this. False: not there, not a script, already met, or
/// already APPROVED — answered elsewhere (the phone) first, and maybe already run, so "it never
/// ran" could be false. The frontend's `whenText` matches this text's start (`DECLINED_PREFIX`).
pub(crate) fn decline_follow_up_script(list: &mut [crate::state::workspace::FollowUp], id: &str) -> bool {
    if !list.iter().any(|f| f.id == id && crate::watch::is_script_kind(&f.due.kind) && !f.due.approved) {
        return false;
    }
    meet_follow_up(list, id, iso_now(), DECLINED_OUTCOME.to_string(), None)
}

#[tauri::command]
pub fn decline_tab_follow_up_script(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    tab_id: String,
    follow_up_id: String,
) -> Result<Option<Vec<crate::state::workspace::FollowUp>>, String> {
    // With the waiver on nothing waits for approval and it may already have run, as the phone's
    // `awaits_approval` also says.
    if state.app_data.read().preferences.follow_ups_scripts_unattended {
        return Ok(None);
    }
    let (declined, list) = with_tab_follow_ups(&window, &state, &workspace_id, &tab_id, |list| {
        decline_follow_up_script(list, &follow_up_id)
    })?;
    Ok(declined.then_some(list))
}

/// Approve a watch script (docs/follow-ups.md §5.1): the human read it on the card and said yes.
/// Marks this follow-up approved, and records the script's digest so an agent re-arming the SAME
/// script, in the same folder, isn't asked about again. Returns the tab's list as it now stands;
/// `None` when the follow-up isn't there, or isn't a script.
#[tauri::command]
pub fn approve_tab_follow_up_script(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    tab_id: String,
    follow_up_id: String,
) -> Result<Option<Vec<crate::state::workspace::FollowUp>>, String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    let workspace = win.workspaces.iter_mut()
        .find(|w| w.id == workspace_id)
        .ok_or("Workspace not found")?;
    let tab = workspace.panes.iter_mut()
        .flat_map(|p| p.tabs.iter_mut())
        .chain(workspace.archived_tabs.iter_mut())
        .find(|t| t.id == tab_id)
        .ok_or("Tab not found")?;
    // Unmet only: one the phone just DECLINED is met, and is on its way to the agent as declined —
    // approving it would remember an approval for a script the human also refused.
    let Some(f) = tab.follow_ups.iter_mut().find(|f| f.id == follow_up_id && crate::watch::is_script_kind(&f.due.kind) && crate::watch::kind_host_agree(f) && f.due.met_at.is_none()) else {
        return Ok(None);
    };
    let (Some(script), Some(place)) = (f.due.script.clone(), crate::watch::place_of(f)) else {
        return Ok(None);
    };
    f.due.approved = true;
    let list = tab.follow_ups.clone();
    crate::watch::remember_approval(&mut app_data, &place, &script);
    log::info!("follow-ups: watch script {} on tab {} approved", &follow_up_id[..8.min(follow_up_id.len())], &tab_id[..8.min(tab_id.len())]);

    let data_clone = app_data.clone();
    drop(app_data);
    save_state(&data_clone)?;
    Ok(Some(list))
}

/// Where a watch script from an ssh tab would run (docs/follow-ups.md §5.1): the host of the
/// bridge tunnel the tab rides, and the folder its agent registered from (the remote session's
/// own `cwd`, from its SessionStart hook). `host` None: the tab rides no tunnel, so it is local —
/// or ssh'd somewhere maiTerm has no connection of its own to, which the frontend tells apart.
/// `cwd` None with a host: no agent session in the tab says where it is, or two say different
/// places.
#[derive(serde::Serialize)]
pub struct RemoteScriptHome {
    pub host: Option<String>,
    pub cwd: Option<String>,
}

#[tauri::command]
pub fn follow_up_remote_home(state: State<'_, Arc<AppState>>, tab_id: String) -> RemoteScriptHome {
    // Where to connect, never the tunnel's whole key: read back from the process table it can end
    // in maiTerm's remote command, MAITERM_AUTH and all (`watch::connect_args`).
    let host = state
        .ssh_tunnels
        .read()
        .values()
        .find(|t| t.tab_ids.contains(&tab_id))
        .map(|t| crate::watch::connect_args(&t.host_key))
        .filter(|h| !h.is_empty());
    let cwd = host.as_ref().and_then(|_| {
        let sessions = state.agent_sessions.read();
        let cwds: std::collections::HashSet<String> = sessions
            .values()
            .filter(|s| s.tab_id == tab_id)
            .filter_map(|s| s.cwd.clone())
            .filter(|c| c.starts_with('/') || c == "~" || c.starts_with("~/"))
            .collect();
        (cwds.len() == 1).then(|| cwds.into_iter().next().unwrap())
    });
    RemoteScriptHome { host, cwd }
}

/// What the watch-script runner knows about each script's runs (in memory, since this launch),
/// for the human's list.
#[tauri::command]
pub fn follow_up_watch_status() -> std::collections::HashMap<String, crate::watch::WatchStatus> {
    crate::watch::status()
}

/// Bind a tab to a copy of a stack service, or clear the binding (docs/stack.md §3–§5,
/// docs/hive.md §6.9). At most one tab in a workspace may run a given copy, `(service_id,
/// service_target)`: binding one clears the same copy from any other tab in the workspace
/// inside the same write, so no reader ever sees two tabs claiming it — the same shape as the
/// comms-binding hand-over in `carry_tab_state_on_reload`. No target is the service's own
/// folder, as before copies existed.
#[tauri::command]
pub fn set_tab_service_id(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    service_id: Option<String>,
    service_target: Option<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    let workspace = win.workspaces.iter_mut()
        .find(|w| w.id == workspace_id)
        .ok_or("Workspace not found")?;
    bind_service_copy(workspace, &pane_id, &tab_id, service_id, service_target)?;

    let data_clone = app_data.clone();
    drop(app_data);
    save_state(&data_clone)
}

/// `set_tab_service_id`'s write, on one workspace. Unbinding drops the target with the id.
fn bind_service_copy(
    workspace: &mut crate::state::Workspace,
    pane_id: &str,
    tab_id: &str,
    service_id: Option<String>,
    service_target: Option<String>,
) -> Result<(), String> {
    // "" and None are both the own folder; only None is stored, so old state compares equal.
    let target = service_target.filter(|t| !t.is_empty() && service_id.is_some());
    if let Some(t) = &target {
        crate::stack::target::parse(t)?;
    }
    if let Some(sid) = &service_id {
        if !workspace.stack.iter().any(|s| &s.id == sid) {
            return Err("Service not found in this workspace".to_string());
        }
        if !workspace.panes.iter().any(|p| p.id == pane_id && p.tabs.iter().any(|t| t.id == tab_id)) {
            return Err("Tab not found".to_string());
        }
        for pane in workspace.panes.iter_mut() {
            for t in pane.tabs.iter_mut() {
                if t.id != tab_id && t.service_id.as_deref() == Some(sid.as_str()) && t.service_target == target {
                    t.unbind_service();
                }
            }
        }
    }

    let pane = workspace.panes.iter_mut()
        .find(|p| p.id == pane_id)
        .ok_or("Pane not found")?;
    let tab = pane.tabs.iter_mut()
        .find(|t| t.id == tab_id)
        .ok_or("Tab not found")?;
    tab.service_id = service_id;
    tab.service_target = target;
    Ok(())
}

#[tauri::command]
pub fn set_tab_notes_mode(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    notes_mode: Option<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.notes_mode = notes_mode;
            }
        }
    }
    Ok(())
}

#[tauri::command]
pub fn set_tab_composer_open(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    open: Option<bool>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.composer_open = open;
            }
        }
    }
    Ok(())
}

#[tauri::command]
pub fn set_tab_composer_draft(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    draft: Option<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.composer_draft = draft;
            }
        }
    }
    save_state(&app_data)?;
    Ok(())
}

/// Set a tab's Mesh Workspace purpose (persisted, survives restart).
#[tauri::command]
pub fn set_tab_mesh_purpose(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    purpose: Option<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.mesh_purpose = purpose;
            }
        }
    }
    save_state(&app_data)?;
    Ok(())
}

/// Declare a tab's agent runtime up front, before any agent has registered.
///
/// Normally `runtime` is written by `initSession` once the agent is up. That's too late for a tab
/// we are DELIBERATELY launching an agent into (maiLink's "new conversation"): until it's set the
/// tab isn't maiLink-designated, so the id the phone was just handed 404s — and if the launch
/// never lands, it 404s forever and the thread is permanently unreadable. Claiming the runtime we
/// are about to start makes the tab visible immediately, and visibly dormant if the launch fails
/// rather than invisible.
#[tauri::command]
pub fn set_tab_runtime(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    runtime: crate::state::AgentRuntime,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.runtime = Some(runtime);
            }
        }
    }
    save_state(&app_data)?;
    Ok(())
}

/// `tabs` in the order `ids` names them, then any tab `ids` leaves out, in their current order.
/// A caller's list is its own READ of the pane, which can predate a tab another path added
/// meanwhile: dropping the unlisted deleted that tab outright (a tab reload racing an agent's
/// approved createTab, 2026-10-16). Unknown ids are ignored.
fn reorder_keeping_unlisted(tabs: &[crate::state::Tab], ids: &[String]) -> Vec<crate::state::Tab> {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<crate::state::Tab> = ids
        .iter()
        .filter(|id| seen.insert(id.as_str()))
        .filter_map(|id| tabs.iter().find(|t| &t.id == id).cloned())
        .collect();
    out.extend(tabs.iter().filter(|t| !ids.contains(&t.id)).cloned());
    out
}

#[tauri::command]
pub fn reorder_tabs(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_ids: Vec<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
            if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
                pane.tabs = reorder_keeping_unlisted(&pane.tabs, &tab_ids);
            }
        }
        app_data.clone()
    };
    save_state(&data_clone)
}

#[tauri::command]
pub fn get_preferences(state: State<'_, Arc<AppState>>) -> Preferences {
    state.app_data.read().preferences.clone()
}

#[tauri::command]
pub fn set_preferences(app: tauri::AppHandle, state: State<'_, Arc<AppState>>, mut preferences: Preferences) -> Result<(), String> {
    let data_clone = {
        let mut app_data = state.app_data.write();
        // The marker is backend-owned — the client payload omits it, which would
        // reset it to false (serde default) and re-fire the one-time migration on
        // next launch, undoing a deliberate opt-out. Preserve the stored value.
        preferences.shell_integration_default_migrated =
            app_data.preferences.shell_integration_default_migrated;
        preferences.restore_session_default_migrated =
            app_data.preferences.restore_session_default_migrated;
        preferences.scrollback_limit_default_migrated =
            app_data.preferences.scrollback_limit_default_migrated;
        preferences.review_for_human_migrated = app_data.preferences.review_for_human_migrated;
        // maiLink paired devices are backend-owned: the listener's /pair and
        // /push-register handlers mutate them at runtime. The client payload omits the
        // list, so a wholesale replace here would wipe every paired phone on any
        // unrelated preference change. Preserve the stored value.
        preferences.mailink_devices = app_data.preferences.mailink_devices.clone();
        // `remote_seen_hosts` is backend-owned (recorded when `prepare_remote_account_token`
        // actually stages a token onto a host). Preserve it while the account keeps the same
        // token (`token_minted_at`) so concurrent preference writes can't drop seen hosts.
        crate::accounts::preserve_remote_seen_hosts(&mut preferences, &app_data.preferences);
        let excludes_changed = app_data.preferences.file_tree_exclude != preferences.file_tree_exclude;
        let git_changed = app_data.preferences.file_tree_git != preferences.file_tree_git;
        let accounts_changed = app_data.preferences.accounts_enabled != preferences.accounts_enabled
            || app_data.preferences.active_account_ids != preferences.active_account_ids;
        // Agent marks start or stop reaching the open trees at once.
        if let Some(ft) = tauri::Manager::try_state::<Arc<crate::filetree::FileTreeState>>(&app) {
            ft.agents.set_routing(preferences.file_tree_agent_activity);
            // Turned off: what files held at their turn's start is not kept either.
            if !preferences.file_tree_turn_baselines {
                ft.agents.baselines.clear();
            }
        }
        app_data.preferences = preferences.clone();
        if excludes_changed {
            // Every open tree re-lists under the new excludes, off this (main) thread.
            if let Some(ft) = tauri::Manager::try_state::<Arc<crate::filetree::FileTreeState>>(&app) {
                let ft = ft.inner().clone();
                let excludes = preferences.file_tree_exclude.clone();
                tauri::async_runtime::spawn_blocking(move || ft.set_excludes(&excludes));
            }
        }
        if git_changed {
            // Every open tree starts or stops its git decorations.
            if let Some(ft) = tauri::Manager::try_state::<Arc<crate::filetree::FileTreeState>>(&app) {
                let ft = ft.inner().clone();
                let on = preferences.file_tree_git;
                tauri::async_runtime::spawn_blocking(move || ft.set_git_enabled(on));
            }
        }
        (app_data.clone(), accounts_changed)
    };
    let (data_clone, accounts_changed) = data_clone;
    save_state(&data_clone)?;
    if accounts_changed {
        crate::accounts::sync_claude_project_trust_for_home();
    }
    // Broadcast to all windows so other windows pick up the change
    let _ = app.emit("preferences-changed", &preferences);
    Ok(())
}

#[tauri::command]
pub fn set_tab_restore_context(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    cwd: Option<String>,
    ssh_command: Option<String>,
    remote_cwd: Option<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.restore_cwd = cwd;
                tab.restore_ssh_command = ssh_command;
                tab.restore_remote_cwd = remote_cwd;
            }
        }
    }
    Ok(())
}

#[tauri::command]
pub fn set_tab_last_cwd(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    cwd: Option<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.last_cwd = cwd;
            }
        }
    }
    Ok(())
}

fn apply_tab_auto_resume_context(
    tab: &mut Tab,
    cwd: Option<String>,
    ssh_command: Option<String>,
    remote_cwd: Option<String>,
    command: Option<String>,
    pinned: Option<bool>,
    preserve_enabled: bool,
) {
    tab.auto_resume_cwd = cwd;
    tab.auto_resume_ssh_command = ssh_command;
    tab.auto_resume_remote_cwd = remote_cwd;
    if command.is_some() {
        tab.auto_resume_remembered_command = command.clone();
    }
    tab.auto_resume_command = command;
    if !preserve_enabled {
        tab.auto_resume_enabled = true;
    }
    if let Some(p) = pinned {
        tab.auto_resume_pinned = p;
    }
}

#[tauri::command]
pub fn set_tab_auto_resume_context(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    cwd: Option<String>,
    ssh_command: Option<String>,
    remote_cwd: Option<String>,
    command: Option<String>,
    pinned: Option<bool>,
    preserve_enabled: Option<bool>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                apply_tab_auto_resume_context(
                    tab,
                    cwd,
                    ssh_command,
                    remote_cwd,
                    command,
                    pinned,
                    preserve_enabled.unwrap_or(false),
                );
            }
        }
    }
    save_state(&app_data)?;
    Ok(())
}

#[tauri::command]
pub fn set_tab_auto_resume_enabled(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    enabled: bool,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.auto_resume_enabled = enabled;
            }
        }
    }
    save_state(&app_data)?;
    Ok(())
}

#[tauri::command]
pub fn reorder_workspaces(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_ids: Vec<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        let mut reordered = Vec::with_capacity(workspace_ids.len());
        for id in &workspace_ids {
            if let Some(ws) = win.workspaces.iter().find(|w| &w.id == id) {
                reordered.push(ws.clone());
            }
        }
        win.workspaces = reordered;
        app_data.clone()
    };
    save_state(&data_clone)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DuplicateWorkspaceResult {
    pub workspace: Workspace,
    pub tab_id_map: HashMap<String, String>,
}

#[tauri::command]
pub fn duplicate_workspace(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    position: usize,
    tab_contexts: Vec<TabContext>,
) -> Result<DuplicateWorkspaceResult, String> {
    let label = window.label().to_string();
    let (data_clone, result) = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        let source = win.workspaces.iter()
            .find(|w| w.id == workspace_id)
            .ok_or("Workspace not found")?
            .clone();
        crate::hive::refuse_workspace_duplicate(&source)?;

        let (mut cloned, tab_id_map) = clone_workspace_with_id_mapping(&source, &tab_contexts);
        // Same window as its source: staying linked would put every role on the mesh twice.
        cloned.mesh_group = None;
        cloned.mesh_links.clear();

        // Move scrollback from cloned tabs into SQLite
        for pane in &mut cloned.panes {
            for tab in &mut pane.tabs {
                if let Some(ref sb) = tab.scrollback {
                    let _ = state.scrollback_db.save(&tab.id, sb, None);
                    tab.scrollback = None;
                }
            }
        }

        let result = DuplicateWorkspaceResult {
            workspace: cloned.clone(),
            tab_id_map,
        };

        let insert_pos = position.min(win.workspaces.len());
        win.workspaces.insert(insert_pos, cloned);

        (app_data.clone(), result)
    };
    save_state(&data_clone)?;
    Ok(result)
}

#[tauri::command]
pub fn set_tab_trigger_variables(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    vars: HashMap<String, String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
        if let Some(pane) = workspace.panes.iter_mut().find(|p| p.id == pane_id) {
            if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.trigger_variables = vars;
            }
        }
    }
    Ok(())
}

#[tauri::command]
pub fn copy_tab_history(source_tab_id: String, dest_tab_id: String) -> Result<(), String> {
    let history_dir = app_data_dir().ok_or("No data directory")?.join("history");

    let safe_source = source_tab_id.replace(['/', '\\', '.'], "");
    let safe_dest = dest_tab_id.replace(['/', '\\', '.'], "");

    let source_path = history_dir.join(format!("{}.history", safe_source));
    let dest_path = history_dir.join(format!("{}.history", safe_dest));

    if source_path.exists() {
        std::fs::copy(&source_path, &dest_path).map_err(|e| e.to_string())?;
    }

    Ok(())
}

/// Return all tab info across all windows (for preferences UI trigger scoping).
#[tauri::command]
pub fn get_all_tabs(state: State<'_, Arc<AppState>>) -> Vec<(String, String, String, String, bool)> {
    let app_data = state.app_data.read();
    let mut result = Vec::new();
    for win in &app_data.windows {
        // Determine active tab across all workspaces in this window
        let active_ws = win.active_workspace_id.as_deref()
            .and_then(|id| win.workspaces.iter().find(|w| w.id == id));
        let active_tab_id = active_ws.and_then(|ws| {
            let pane = ws.active_pane_id.as_deref()
                .and_then(|pid| ws.panes.iter().find(|p| p.id == pid));
            pane.and_then(|p| p.active_tab_id.clone())
        });

        for ws in &win.workspaces {
            for pane in &ws.panes {
                for tab in &pane.tabs {
                    let is_active = active_tab_id.as_deref() == Some(&tab.id);
                    result.push((tab.id.clone(), tab.name.clone(), ws.id.clone(), ws.name.clone(), is_active));
                }
            }
        }
    }
    result
}

/// Return all workspace id/name pairs across all windows (for preferences UI).
#[tauri::command]
pub fn get_all_workspaces(state: State<'_, Arc<AppState>>) -> Vec<(String, String)> {
    let app_data = state.app_data.read();
    let mut result = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for win in &app_data.windows {
        for ws in &win.workspaces {
            if seen.insert(ws.id.clone()) {
                result.push((ws.id.clone(), ws.name.clone()));
            }
        }
    }
    result
}

/// Return the list of directories where system sounds live on this platform.
fn system_sound_dirs() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        vec![
            PathBuf::from("/System/Library/Sounds"),
            PathBuf::from("/Library/Sounds"),
        ]
    }
    #[cfg(target_os = "linux")]
    {
        vec![
            PathBuf::from("/usr/share/sounds/freedesktop/stereo"),
            PathBuf::from("/usr/share/sounds"),
        ]
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(windir) = std::env::var_os("SystemRoot") {
            vec![PathBuf::from(windir).join("Media")]
        } else {
            vec![PathBuf::from("C:\\Windows\\Media")]
        }
    }
}

#[tauri::command]
pub async fn list_system_sounds() -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(system_sound_names)
        .await
        .map_err(|e| e.to_string())
}

fn system_sound_names() -> Vec<String> {
    let mut names = Vec::new();
    for dir in system_sound_dirs() {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Some(ext) = path.extension() {
                    let ext_lower = ext.to_string_lossy().to_lowercase();
                    if matches!(ext_lower.as_str(), "aiff" | "aif" | "wav" | "ogg" | "mp3") {
                        if let Some(stem) = path.file_stem() {
                            names.push(stem.to_string_lossy().to_string());
                        }
                    }
                }
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

#[tauri::command]
pub fn play_system_sound(name: String, volume: u32) -> Result<(), String> {
    // Find the sound file
    for dir in system_sound_dirs() {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Some(stem) = path.file_stem() {
                    if stem.to_string_lossy() == name {
                        // Spawn playback in background (non-blocking)
                        let vol = (volume as f64 / 100.0).min(1.0);
                        #[cfg(target_os = "macos")]
                        {
                            let vol_str = format!("{:.2}", vol);
                            std::thread::spawn(move || {
                                let _ = std::process::Command::new("afplay")
                                    .arg("-v")
                                    .arg(&vol_str)
                                    .arg(&path)
                                    .output();
                            });
                            return Ok(());
                        }
                        #[cfg(target_os = "linux")]
                        {
                            std::thread::spawn(move || {
                                // Try paplay first (PulseAudio), fall back to aplay
                                let vol_pa = format!("{}", (vol * 65536.0) as u32);
                                let result = std::process::Command::new("paplay")
                                    .arg("--volume")
                                    .arg(&vol_pa)
                                    .arg(&path)
                                    .output();
                                if result.is_err() {
                                    let _ = std::process::Command::new("aplay")
                                        .arg(&path)
                                        .output();
                                }
                            });
                            return Ok(());
                        }
                        #[cfg(target_os = "windows")]
                        {
                            std::thread::spawn(move || {
                                let _ = std::process::Command::new("powershell")
                                    .arg("-c")
                                    .arg(format!(
                                        "(New-Object Media.SoundPlayer '{}').PlaySync()",
                                        path.display()
                                    ))
                                    .output();
                            });
                            return Ok(());
                        }
                        #[allow(unreachable_code)]
                        {
                            return Err("Unsupported platform".to_string());
                        }
                    }
                }
            }
        }
    }
    Err(format!("Sound '{}' not found", name))
}

#[tauri::command]
pub fn play_bell_sound() {
    std::thread::spawn(|| {
        #[cfg(target_os = "macos")]
        {
            // Read the user's configured alert sound from system preferences,
            // then play it with afplay (blocks until complete — no cutoff).
            let sound_path = std::process::Command::new("defaults")
                .arg("read")
                .arg(".GlobalPreferences")
                .arg("com.apple.sound.beep.sound")
                .output()
                .ok()
                .and_then(|o| if o.status.success() {
                    Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
                } else {
                    None
                })
                .unwrap_or_else(|| "/System/Library/Sounds/Tink.aiff".to_string());
            let _ = std::process::Command::new("afplay")
                .arg(&sound_path)
                .output();
        }
        #[cfg(target_os = "linux")]
        {
            // XDG sound theme bell, fall back to freedesktop bell sound
            let result = std::process::Command::new("canberra-gtk-play")
                .arg("--id=bell")
                .output();
            if result.is_err() {
                let _ = std::process::Command::new("paplay")
                    .arg("/usr/share/sounds/freedesktop/stereo/bell.oga")
                    .output();
            }
        }
        #[cfg(target_os = "windows")]
        {
            let _ = std::process::Command::new("powershell")
                .arg("-c")
                .arg("[System.Media.SystemSounds]::Beep.Play()")
                .output();
        }
    });
}

/// Returns (year, month, day, hour, minute, second) in UTC from the current system time.
fn now_utc_parts() -> (i64, u32, u32, u64, u64, u64) {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let s = secs % 60;
    let m = (secs / 60) % 60;
    let h = (secs / 3600) % 24;
    let (y, mo, da) = civil_from_days((secs / 86400) as i64);
    (y, mo, da, h, m, s)
}

pub fn iso_now() -> String {
    let (y, mo, da, h, m, s) = now_utc_parts();
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", y, mo, da, h, m, s)
}

/// Convert days since Unix epoch to (year, month, day). Civil algorithm from Howard Hinnant.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

#[tauri::command]
pub fn add_workspace_note(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    content: String,
    mode: Option<String>,
) -> Result<WorkspaceNote, String> {
    let label = window.label().to_string();
    let now = iso_now();
    let note = WorkspaceNote {
        id: uuid::Uuid::new_v4().to_string(),
        content,
        mode,
        created_at: now.clone(),
        updated_at: now,
    };
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
            workspace.workspace_notes.push(note.clone());
            app_data.clone()
        } else {
            return Err("Workspace not found".to_string());
        }
    };
    save_state(&data_clone)?;
    Ok(note)
}

#[tauri::command]
pub fn update_workspace_note(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    note_id: String,
    content: String,
    mode: Option<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let now = iso_now();
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
            if let Some(note) = workspace.workspace_notes.iter_mut().find(|n| n.id == note_id) {
                note.content = content;
                note.mode = mode;
                note.updated_at = now;
            }
            app_data.clone()
        } else {
            return Err("Workspace not found".to_string());
        }
    };
    save_state(&data_clone)
}

#[tauri::command]
pub fn delete_workspace_note(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    note_id: String,
) -> Result<(), String> {
    let label = window.label().to_string();
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        if let Some(workspace) = win.workspaces.iter_mut().find(|w| w.id == workspace_id) {
            workspace.workspace_notes.retain(|n| n.id != note_id);
            app_data.clone()
        } else {
            return Err("Workspace not found".to_string());
        }
    };
    save_state(&data_clone)
}

/// Toggle a workspace into (or out of) Mesh mode. A mesh workspace bridges every agent
/// tab in it N:M (see docs/mesh-workspace.md). Turning mesh OFF leaves any topic registry
/// in place (harmless for a normal workspace; restored if mesh is re-enabled).
#[tauri::command]
pub fn set_workspace_bridge_all(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    enabled: bool,
) -> Result<(), String> {
    let label = window.label().to_string();
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        let workspace = win
            .workspaces
            .iter_mut()
            .find(|w| w.id == workspace_id)
            .ok_or("Workspace not found")?;
        if enabled {
            if workspace.overlord {
                return Err("The Overlord workspace cannot be a mesh.".to_string());
            }
            if workspace.hive.is_some() {
                return Err("A Hive is never a mesh: its agents talk to their coordinator.".to_string());
            }
        }
        workspace.bridge_all = enabled;
        if !enabled {
            workspace.mesh_links.clear();
            for w in &mut app_data.windows {
                for other in &mut w.workspaces {
                    if other.id != workspace_id {
                        other.mesh_links.retain(|id| id != &workspace_id);
                    }
                }
            }
        }
        app_data.clone()
    };
    save_state(&data_clone)?;
    Ok(())
}

#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct WorkspaceMeshLinkState {
    pub workspace_id: String,
    pub bridge_all: bool,
    pub mesh_links: Vec<String>,
}

/// Atomically set `workspace_id`'s explicit pairwise mesh links within `workspaces` (one window).
/// Links are symmetric and non-transitive (docs/mesh-workspace.md §17):
/// - Every workspace in `linked_ids` gets paired symmetrically with `workspace_id` and enabled as a
///   mesh (`bridge_all = true`), along with `workspace_id` itself when `linked_ids` is non-empty.
/// - Any workspace in this window omitted from `linked_ids` has its link with `workspace_id`
///   removed from both sides; its links to OTHER workspaces are untouched.
/// - Existing `mesh_links` entries pointing to workspaces outside this window are preserved so a
///   workspace temporarily moved to another window still rejoins if moved back.
pub(crate) fn apply_window_mesh_links(
    workspaces: &mut [Workspace],
    workspace_id: &str,
    linked_ids: &[String],
) -> Result<Vec<WorkspaceMeshLinkState>, String> {
    let Some(ws) = workspaces.iter().find(|w| w.id == workspace_id) else {
        return Err("Workspace not found".to_string());
    };
    if ws.overlord {
        return Err("The Overlord workspace cannot join a mesh.".to_string());
    }
    if ws.hive.is_some() {
        return Err("A Hive is never a mesh: its agents talk to their coordinator.".to_string());
    }

    let mut target_list: Vec<String> = Vec::new();
    let mut target_set: std::collections::HashSet<String> = std::collections::HashSet::new();
    for raw in linked_ids {
        let id = raw.trim();
        if id.is_empty() {
            continue;
        }
        if id == workspace_id {
            return Err("A workspace cannot link with itself.".to_string());
        }
        if target_set.insert(id.to_string()) {
            target_list.push(id.to_string());
        }
    }

    for tid in &target_list {
        let Some(target) = workspaces.iter().find(|w| &w.id == tid) else {
            return Err("Both workspaces must be in the same window.".to_string());
        };
        if target.overlord {
            return Err("The Overlord workspace cannot join a mesh.".to_string());
        }
        if target.hive.is_some() {
            return Err("A Hive is never a mesh: its agents talk to their coordinator.".to_string());
        }
    }

    let in_window: std::collections::HashSet<String> =
        workspaces.iter().map(|w| w.id.clone()).collect();

    for w in workspaces.iter_mut() {
        if w.id == workspace_id {
            if !target_list.is_empty() {
                w.bridge_all = true;
            }
            let mut next: Vec<String> = w
                .mesh_links
                .iter()
                .filter(|id| !in_window.contains(id.as_str()))
                .cloned()
                .collect();
            for tid in &target_list {
                if !next.iter().any(|x| x == tid) {
                    next.push(tid.clone());
                }
            }
            w.mesh_links = next;
        } else if target_set.contains(&w.id) {
            w.bridge_all = true;
            if !w.mesh_links.iter().any(|x| x == workspace_id) {
                w.mesh_links.push(workspace_id.to_string());
            }
        } else {
            w.mesh_links.retain(|id| id != workspace_id);
        }
    }

    Ok(workspaces
        .iter()
        .map(|w| WorkspaceMeshLinkState {
            workspace_id: w.id.clone(),
            bridge_all: w.bridge_all,
            mesh_links: w.mesh_links.clone(),
        })
        .collect())
}

/// Atomically set a workspace's explicit pairwise mesh links in this window (docs/mesh-workspace.md §17).
#[tauri::command]
pub fn set_workspace_mesh_links(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    linked_ids: Vec<String>,
) -> Result<Vec<WorkspaceMeshLinkState>, String> {
    let label = window.label().to_string();
    let (data_clone, updated) = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        let updated = apply_window_mesh_links(&mut win.workspaces, &workspace_id, &linked_ids)?;
        (app_data.clone(), updated)
    };
    save_state(&data_clone)?;
    Ok(updated)
}

/// Toggle a single tab's maiLink-native designation (whether it appears as a chat in the
/// maiLink mobile companion). Per-tab opt-in; orthogonal to the workspace-wide flag. See
/// docs/mailink-protocol.md.
#[tauri::command]
pub fn set_tab_mailink_native(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    mailink_native: bool,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    let workspace = win.workspaces.iter_mut()
        .find(|w| w.id == workspace_id)
        .ok_or("Workspace not found")?;
    let pane = workspace.panes.iter_mut()
        .find(|p| p.id == pane_id)
        .ok_or("Pane not found")?;
    let tab = pane.tabs.iter_mut()
        .find(|t| t.id == tab_id)
        .ok_or("Tab not found")?;

    tab.mailink_native = mailink_native;

    let data_clone = app_data.clone();
    drop(app_data);
    save_state(&data_clone)
}

/// Toggle a workspace-wide maiLink-native designation: every agent tab in the workspace is
/// exposed to maiLink as a chat. See docs/mailink-protocol.md.
#[tauri::command]
pub fn set_workspace_mailink_native(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    enabled: bool,
) -> Result<(), String> {
    let label = window.label().to_string();
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        let workspace = win
            .workspaces
            .iter_mut()
            .find(|w| w.id == workspace_id)
            .ok_or("Workspace not found")?;
        workspace.mailink_native = enabled;
        app_data.clone()
    };
    save_state(&data_clone)?;
    Ok(())
}

/// Toggle a per-tab maiLink exception: when true, hold this tab back from maiLink even while
/// the "make all tabs available in maiLink" preference is on. Ignored in designate-only mode
/// (which uses `mailink_native`). See docs/mailink-protocol.md.
#[tauri::command]
pub fn set_tab_mailink_excluded(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    excluded: bool,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    let workspace = win.workspaces.iter_mut()
        .find(|w| w.id == workspace_id)
        .ok_or("Workspace not found")?;
    let pane = workspace.panes.iter_mut()
        .find(|p| p.id == pane_id)
        .ok_or("Pane not found")?;
    let tab = pane.tabs.iter_mut()
        .find(|t| t.id == tab_id)
        .ok_or("Tab not found")?;

    tab.mailink_excluded = excluded;

    let data_clone = app_data.clone();
    drop(app_data);
    save_state(&data_clone)
}

/// Operator kill switch for the comms integration: clear a tab's thread binding(s)
/// without going through the agent. `root_id: None` clears them all. The comms
/// watcher re-reads bindings each tick, so injection stops within one interval.
/// Silent — posts nothing to the thread.
#[tauri::command]
pub fn clear_tab_comms_binding(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    root_id: Option<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    let workspace = win.workspaces.iter_mut()
        .find(|w| w.id == workspace_id)
        .ok_or("Workspace not found")?;
    let pane = workspace.panes.iter_mut()
        .find(|p| p.id == pane_id)
        .ok_or("Pane not found")?;
    let tab = pane.tabs.iter_mut()
        .find(|t| t.id == tab_id)
        .ok_or("Tab not found")?;

    match root_id {
        Some(root) => tab.comms_bindings.retain(|b| b.root_id != root),
        None => tab.comms_bindings.clear(),
    }

    let data_clone = app_data.clone();
    drop(app_data);
    save_state(&data_clone)
}

/// Enable/update (Some) or disable (None) chat monitoring on a tab. New channels
/// start their scan cursor at "now" (no history replay); channels kept from the
/// previous config preserve their cursor.
#[tauri::command]
pub fn set_tab_comms_monitor(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    channels: Option<Vec<crate::state::CommsMonitorChannel>>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    let workspace = win.workspaces.iter_mut()
        .find(|w| w.id == workspace_id)
        .ok_or("Workspace not found")?;
    let pane = workspace.panes.iter_mut()
        .find(|p| p.id == pane_id)
        .ok_or("Pane not found")?;
    let tab = pane.tabs.iter_mut()
        .find(|t| t.id == tab_id)
        .ok_or("Tab not found")?;

    match channels {
        None => tab.comms_monitor = None,
        Some(mut chans) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            let prev = tab.comms_monitor.take();
            for ch in chans.iter_mut() {
                let kept = prev
                    .as_ref()
                    .and_then(|m| m.channels.iter().find(|c| c.id == ch.id))
                    .map(|c| c.last_seen_create_at);
                // A caller that supplies a cursor MEANS it. The picker always sends 0 (start
                // watching from now), so a non-zero value can only come from code carrying a
                // monitor across — reloadTab handing a replacement tab what the original was
                // responsible for. Resolving that to `now` because the NEW tab id has no
                // `prev` would discard exactly what the reload was meant to collect: the
                // monitor deliberately holds its cursor at any summon it could not take, so
                // the messages waiting for a revived handler are the ones at risk.
                ch.last_seen_create_at = if ch.last_seen_create_at > 0 {
                    ch.last_seen_create_at
                } else {
                    kept.unwrap_or(now)
                };
            }
            tab.comms_monitor = Some(crate::state::CommsMonitor { channels: chans });
        }
    }

    let data_clone = app_data.clone();
    drop(app_data);
    save_state(&data_clone)
}

/// The hand-over itself, kept pure so the inversion can be tested.
///
/// `..src` carries the WHOLE persisted record; the fields named here are the entire
/// exception list, and each is named because the REPLACEMENT's own value is the correct
/// one — never because nobody thought of the field.
/// What a reload MOVES rather than copies: cleared on the original, which lives on until the
/// caller deletes it, while `carry_tab_record` hands the snapshot taken before this to the
/// replacement. Everything here is something two tabs must never hold at once.
fn release_moved_claims(orig: &mut crate::state::Tab) {
    // The comms watcher would pick the same summon up twice, or inject one thread reply into
    // two sessions.
    orig.comms_bindings.clear();
    orig.comms_binding = None;
    orig.comms_monitor = None;
    // Every follow-up would be delivered twice (docs/follow-ups.md §3).
    orig.follow_ups.clear();
    // Two tabs auto-continuing one queue would each be handed the next task.
    orig.auto_continue = false;
    orig.stop_after = None;
    // Its partner is pointed at the replacement in the same write (agent_bridge::remap).
    orig.agent_bridge = None;
}

fn carry_tab_record(src: crate::state::Tab, replacement: &crate::state::Tab) -> crate::state::Tab {
    crate::state::Tab {
        // Identity: the replacement IS a different tab, that is the whole premise of reload.
        id: replacement.id.clone(),
        // Its own freshly spawned PTY — the original's is being killed.
        pty_id: replacement.pty_id.clone(),
        // duplicateTab already wrote the LIVE buffer captured off the terminal; `src`'s copy
        // is whatever was persisted at the last save, i.e. staler.
        scrollback: replacement.scrollback.clone(),
        // Lifecycle marks that describe a tab which is NOT live. The replacement is live by
        // construction, so inheriting these would make it read as archived or suspended.
        archived_name: None,
        archived_at: None,
        suspended_at: None,
        wake_on_resume: false,
        // Transient UI flag, cleared on activation — not state a tab is responsible for.
        import_highlight: false,
        ..src
    }
}

/// Hand a reload's replacement tab everything the original was responsible for.
///
/// Reload is `duplicateTab` + `deleteTab(original)`, so the replacement gets a NEW tab id
/// and starts life as a blank tab that merely looks like the old one. What survived used
/// to be a hand-maintained ALLOWLIST in `reloadTab` — extended once per production
/// incident (`pinned` b452a22, `comms_monitor` 060cb38) while `Tab` grew to ~35 persisted
/// fields. Every field added to `Tab` was a silent regression by default: `runtime`,
/// `mailink_native`/`mailink_excluded`, `mesh_purpose` and `comms_bindings` were all
/// dropped by a reload, each failing in its own quiet way.
///
/// So the list is INVERTED here. `..src` carries the whole persisted record, and the only
/// fields that do NOT survive are the handful named explicitly below — each because the
/// REPLACEMENT's own value is the correct one, never because nobody thought of it. A new
/// field on `Tab` is carried automatically, which is the property that matters.
///
/// This is deliberately NOT `duplicateTab`'s behaviour. A duplicate and a reload need
/// OPPOSITE handling for anything that represents a claim on the outside world: a genuine
/// duplicate must not also inherit the channel's summons or a bound thread (two agents
/// would answer every message), while a reload MUST inherit them or the tab silently
/// stops being what it was. Those claims are MOVED — cleared on the original inside this
/// same write lock — so the comms watcher, which rescans tabs every 5s, can never observe
/// both tabs holding the same thread or channel.
#[tauri::command]
pub fn carry_tab_state_on_reload(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    from_tab_id: String,
    to_tab_id: String,
) -> Result<(), String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    let workspace = win
        .workspaces
        .iter_mut()
        .find(|w| w.id == workspace_id)
        .ok_or("Workspace not found")?;
    let hive = workspace.hive.clone();
    let pane = workspace
        .panes
        .iter_mut()
        .find(|p| p.id == pane_id)
        .ok_or("Pane not found")?;

    // Snapshot the original, and refuse before mutating anything if either side is missing.
    let src = pane
        .tabs
        .iter()
        .find(|t| t.id == from_tab_id)
        .cloned()
        .ok_or("Source tab not found")?;
    if !pane.tabs.iter().any(|t| t.id == to_tab_id) {
        return Err("Replacement tab not found".to_string());
    }

    // Release the original's outward-facing claims first. Both tabs exist until the caller
    // deletes the original, and a claim held twice is worse than a claim held nowhere: the
    // comms watcher would pick the same summon up twice or inject a thread reply into two
    // sessions. One write lock covers the release and the hand-over, so no reader sees the
    // overlap.
    if let Some(orig) = pane.tabs.iter_mut().find(|t| t.id == from_tab_id) {
        release_moved_claims(orig);
    }

    let tab = pane
        .tabs
        .iter_mut()
        .find(|t| t.id == to_tab_id)
        .ok_or("Replacement tab not found")?;
    let hive_tab = hive.clone().filter(|_| src.hive_role.is_some());
    let worker_hive = hive.filter(|_| src.hive_role.as_deref() == Some(crate::hive::ROLE_WORKER));
    *tab = carry_tab_record(src, tab);

    // The Overlord ledger records what was typed into the tab by its id. The replacement resumes
    // the same session, so its transcript holds those turns: without this, maiLink's `typedBy`
    // finds no entry for them and draws the Overlord's directives as the human's own words.
    if let Some(win) = app_data.window_mut(&label) {
        remap_ledger_tab(&mut win.overlord_ledger, &from_tab_id, &to_tab_id);
    }

    // Its bridge partner, in whatever window, names the new id from this write on.
    let bridge_moved = crate::agent_bridge::remap(&mut app_data, &from_tab_id, &to_tab_id);

    let data_clone = app_data.clone();
    drop(app_data);
    // A Hive worker's record names its tab, and its launch is found by it (docs/hive.md §11.2):
    // moved before the new tab mounts, which the frontend does only after this returns.
    if let Some(h) = &worker_hive {
        // Its card names the old tab, and a reload changes neither the task's lane nor the Hive.
        if crate::hive::tools::remap_worker_tab(h, &from_tab_id, &to_tab_id) {
            crate::hive::rpc::emit_workers_changed(tauri::Manager::app_handle(&window), &label, &workspace_id);
        }
    }
    // Any Hive agent's failed-turn notice (the coordinator's too) is keyed by its tab.
    if let Some(h) = &hive_tab {
        if crate::hive::turn_failure::remap_tab(&h.id, &from_tab_id, &to_tab_id) {
            crate::hive::rpc::emit_workers_changed(tauri::Manager::app_handle(&window), &label, &workspace_id);
        }
    }
    // A partner in this window is repointed by the store's `remapTab`, once the new tab is in it.
    crate::agent_bridge::publish_all(tauri::Manager::app_handle(&window), bridge_moved.filter(|m| m.window != label));
    // The Chrome tab linked to it goes with it (docs/browser-link.md §1.5).
    crate::browser_link::remap_tab(tauri::Manager::app_handle(&window), &from_tab_id, &to_tab_id);
    // So do its requests still waiting for the human (docs/agent-requests.md §2), before the
    // original is deleted: a request whose asker is gone ends.
    crate::agent_requests::remap_id(tauri::Manager::app_handle(&window), &from_tab_id, &to_tab_id);
    save_state(&data_clone)
}

/// Point a window's Overlord ledger entries for `from` at `to` (a reload's new id).
pub(crate) fn remap_ledger_tab(ledger: &mut [serde_json::Value], from: &str, to: &str) {
    for e in ledger.iter_mut() {
        if e.get("tab_id").and_then(|v| v.as_str()) == Some(from) {
            e["tab_id"] = serde_json::Value::String(to.to_string());
        }
    }
}

/// Replace a mesh workspace's topic registry wholesale. The frontend `agentMesh` store is
/// authoritative for topics (it mints ids + timestamps in JS and dedups by normalized
/// label), so persistence is a coarse replace rather than granular CRUD — right-sized for
/// the handful of topics a mesh carries, and it captures the current turn counters at flush
/// time. Called on structural changes (create / complete / participant join).
#[tauri::command]
pub fn set_workspace_mesh_topics(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    mut topics: Vec<crate::state::MeshTopic>,
) -> Result<(), String> {
    let label = window.label().to_string();
    // Integrity guard: canonicalize the dedup key server-side so it can never drift from
    // the label, regardless of what the caller sent (defense-in-depth — the TS and Rust
    // normalizers must agree, and this makes Rust the source of truth on persist).
    for t in topics.iter_mut() {
        t.normalized_label = crate::state::MeshTopic::normalize_label(&t.label);
    }
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        let workspace = win
            .workspaces
            .iter_mut()
            .find(|w| w.id == workspace_id)
            .ok_or("Workspace not found")?;
        workspace.mesh_topics = topics;
        app_data.clone()
    };
    save_state(&data_clone)?;
    Ok(())
}

/// Replace a workspace's stack definitions wholesale (docs/stack.md §3). The frontend
/// `stack` store is authoritative for the definitions (it mints ids + timestamps and
/// dedups by normalized name), so persistence is a coarse replace, same as mesh topics.
/// Rust re-canonicalizes `normalized_name` on the way in as an integrity guard.
///
/// Bindings are NOT touched here — they live on `Tab::service_id`. A definition removed
/// from the list leaves a dangling binding on its tab, which readers treat as unbound;
/// `set_tab_service_id(None)` is the caller's job when it removes a running service.
#[tauri::command]
pub fn set_workspace_stack(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    mut stack: Vec<crate::state::Service>,
) -> Result<Vec<crate::state::Service>, String> {
    let label = window.label().to_string();
    // Job rows are the run queue's (docs/hive.md §6.8): never written by the store's whole-list
    // replace, and never lost to one.
    stack.retain(|s| !s.is_job());
    for s in stack.iter_mut() {
        s.normalized_name = crate::state::Service::normalize_name(&s.name);
        s.cwd = crate::state::Service::expand_cwd(&s.cwd);
    }
    // Returned so the frontend mirror carries the normalized rows: the store types
    // `cd '<cwd>'` from ITS copy, and an unexpanded `~` there is a literal to the shell.
    let normalized = stack.clone();
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        let workspace = win
            .workspaces
            .iter_mut()
            .find(|w| w.id == workspace_id)
            .ok_or("Workspace not found")?;
        let jobs = workspace.stack.iter().filter(|s| s.is_job()).cloned();
        workspace.stack = stack.into_iter().chain(jobs).collect();
        app_data.clone()
    };
    save_state(&data_clone)?;
    Ok(normalized)
}

#[tauri::command]
pub fn create_diff_tab(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    name: String,
    diff_context: crate::state::DiffContext,
    after_tab_id: Option<String>,
) -> Result<Tab, String> {
    let label = window.label().to_string();
    let mut app_data = state.app_data.write();
    let win = app_data.window_mut(&label).ok_or("Window not found")?;
    let ws = win
        .workspaces
        .iter_mut()
        .find(|w| w.id == workspace_id)
        .ok_or("Workspace not found")?;
    let pane = ws
        .panes
        .iter_mut()
        .find(|p| p.id == pane_id)
        .ok_or("Pane not found")?;

    let tab = Tab::new_diff(name, diff_context);
    let tab_id = tab.id.clone();

    let insert_idx = tab_insert_index(&pane.tabs, after_tab_id.as_deref());
    pane.tabs.insert(insert_idx, tab.clone());
    pane.active_tab_id = Some(tab_id);

    Ok(tab)
}

#[tauri::command]
pub fn archive_tab(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
    display_name: String,
    scrollback: Option<String>,
    cwd: Option<String>,
    ssh_command: Option<String>,
    remote_cwd: Option<String>,
) -> Result<(), String> {
    let label = window.label().to_string();
    let data_clone = {
        let mut app_data = state.app_data.write();
        let partner_elsewhere = crate::agent_bridge::stale_partner(&app_data, &tab_id, &label);
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        let workspace = win.workspaces.iter_mut()
            .find(|w| w.id == workspace_id)
            .ok_or("Workspace not found")?;
        crate::hive::refuse_tab_archive(workspace, &tab_id)?;
        let pane = workspace.panes.iter_mut()
            .find(|p| p.id == pane_id)
            .ok_or("Pane not found")?;

        let tab_index = pane.tabs.iter().position(|t| t.id == tab_id)
            .ok_or("Tab not found")?;
        let mut tab = pane.tabs.remove(tab_index);

        // Store resolved display name for the archive list; preserve original name/custom_name
        tab.archived_name = Some(display_name);
        tab.pty_id = None;
        // Write scrollback to SQLite, not the JSON state
        if let Some(ref sb) = scrollback {
            let _ = state.scrollback_db.save(&tab.id, sb, None);
        }
        tab.scrollback = None;
        tab.restore_cwd = cwd;
        tab.restore_ssh_command = ssh_command;
        tab.restore_remote_cwd = remote_cwd;
        tab.archived_at = Some(iso_now());

        // Adjust active_tab_id (same logic as delete_tab)
        if pane.active_tab_id.as_ref() == Some(&tab_id) {
            pane.active_tab_id = pick_active_after_close(&pane.tabs, tab_index);
        }

        // The tab's task rows go WITH it. Leaving them on the board meant work attributed to
        // a tab nobody can see — and releasing them (clearing tab_id) lost the attribution
        // permanently, so restoring the tab brought back a session whose work had been
        // scattered into the workspace's unclaimed pile. Moving them is reversible, which is
        // the whole difference between archiving and closing.
        let (mine, rest): (Vec<crate::state::Task>, Vec<crate::state::Task>) = std::mem::take(&mut workspace.tasks)
            .into_iter()
            .partition(|t| t.tab_id.as_deref() == Some(tab_id.as_str()));
        workspace.tasks = rest;
        tab.archived_tasks = mine;

        workspace.archived_tabs.push(tab);

        // Legacy persisted state (from before tab moves carried their tasks) can still have
        // rows attributed to this tab in another workspace — and only the archiving workspace's
        // are moved above. The rest are RELEASED (tab_id cleared), which is what the old archive
        // path did for all of them: leaving them attributed to a tab that is no longer in that
        // workspace makes them neither `mine` nor `unclaimed` in its panel, so nothing can ever
        // reach them again.
        for ws in win.workspaces.iter_mut() {
            if ws.id == workspace_id {
                continue;
            }
            for t in ws.tasks.iter_mut() {
                if t.tab_id.as_deref() == Some(tab_id.as_str()) && !t.is_retired() {
                    t.tab_id = None;
                }
            }
        }

        crate::agent_bridge::publish_all(tauri::Manager::app_handle(&window), partner_elsewhere);
        app_data.clone()
    };
    save_state(&data_clone)
}

#[tauri::command]
pub fn restore_archived_tab(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    pane_id: String,
    tab_id: String,
) -> Result<Tab, String> {
    let label = window.label().to_string();
    let (data_clone, tab) = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        let workspace = win.workspaces.iter_mut()
            .find(|w| w.id == workspace_id)
            .ok_or("Workspace not found")?;
        crate::hive::refuse_tab_restore(workspace)?;

        let arch_index = workspace.archived_tabs.iter().position(|t| t.id == tab_id)
            .ok_or("Archived tab not found")?;
        let mut tab = workspace.archived_tabs.remove(arch_index);
        tab.archived_name = None;
        tab.archived_at = None;
        // Taken BEFORE the clone below, so neither the stored tab nor the returned one keeps
        // a copy — the rows exist in exactly one place at every moment.
        let returning_tasks = std::mem::take(&mut tab.archived_tasks);

        let pane = workspace.panes.iter_mut()
            .find(|p| p.id == pane_id)
            .ok_or("Pane not found")?;
        let insert_index = pane.active_tab_id.as_ref()
            .and_then(|active_id| pane.tabs.iter().position(|t| t.id == *active_id))
            .map(|i| i + 1)
            .unwrap_or(0);
        pane.tabs.insert(insert_index, tab.clone());
        pane.active_tab_id = Some(tab.id.clone());

        // The tab is back, so its work is back, still attributed to it.
        workspace.tasks.extend(returning_tasks.clone());
        // Handed to the frontend on the RETURNED tab only — the one stored in the pane was
        // cloned above with this field already empty. The caller needs the rows to update its
        // task mirror in the same synchronous step, without an IPC round trip it could lose a
        // concurrent write into.
        tab.archived_tasks = returning_tasks;

        crate::agent_bridge::publish_all(tauri::Manager::app_handle(&window), crate::agent_bridge::stale_partner(&app_data, &tab_id, &label));
        (app_data.clone(), tab)
    };
    save_state(&data_clone)?;
    Ok(tab)
}

#[tauri::command]
pub fn delete_archived_tab(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    tab_id: String,
) -> Result<(), String> {
    let label = window.label().to_string();
    let data_clone = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        let workspace = win.workspaces.iter_mut()
            .find(|w| w.id == workspace_id)
            .ok_or("Workspace not found")?;
        workspace.archived_tabs.retain(|t| t.id != tab_id);
        let unbridged = crate::agent_bridge::release(&mut app_data, std::slice::from_ref(&tab_id));
        crate::agent_bridge::publish_all(tauri::Manager::app_handle(&window), unbridged);
        app_data.clone()
    };
    // Clean up scrollback from SQLite
    let _ = state.scrollback_db.delete(&tab_id);
    save_state(&data_clone)
}

/// Clone app_data and filter out ephemeral diff tabs + optionally strip scrollback.
/// When `!exclude_scrollback`, populates `tab.scrollback` from SQLite so exports include it.
pub fn prepare_export(data: &crate::state::AppData, exclude_scrollback: bool, db: &crate::state::ScrollbackDb) -> crate::state::AppData {
    let mut filtered = data.clone();
    for win in &mut filtered.windows {
        for ws in &mut win.workspaces {
            for pane in &mut ws.panes {
                pane.tabs.retain(|t| t.tab_type != crate::state::workspace::TabType::Diff);
                if let Some(ref active_id) = pane.active_tab_id {
                    if !pane.tabs.iter().any(|t| t.id == *active_id) {
                        pane.active_tab_id = pane.tabs.last().map(|t| t.id.clone());
                    }
                }
                for tab in &mut pane.tabs {
                    if exclude_scrollback {
                        tab.scrollback = None;
                    } else {
                        // Populate from SQLite for export
                        tab.scrollback = db.load(&tab.id).unwrap_or(None);
                    }
                }
            }
            for tab in &mut ws.archived_tabs {
                if exclude_scrollback {
                    tab.scrollback = None;
                } else {
                    tab.scrollback = db.load(&tab.id).unwrap_or(None);
                }
            }
        }
    }
    filtered
}

#[tauri::command]
pub fn export_state(state: State<'_, Arc<AppState>>, path: String, exclude_scrollback: bool) -> Result<(), String> {
    let app_data = state.app_data.read();
    let filtered = prepare_export(&app_data, exclude_scrollback, &state.scrollback_db);

    let json = serde_json::to_string_pretty(&filtered).map_err(|e| e.to_string())?;

    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;
    let file = std::fs::File::create(&path)
        .map_err(|e| format!("Failed to create export file: {}", e))?;
    let mut encoder = GzEncoder::new(file, Compression::default());
    encoder.write_all(json.as_bytes())
        .map_err(|e| format!("Failed to write compressed export: {}", e))?;
    encoder.finish()
        .map_err(|e| format!("Failed to finish compression: {}", e))?;

    log::info!("State exported to {}", path);
    Ok(())
}

/// Body of `run_scheduled_backup`, callable directly from background tasks.
/// Logs and returns the written backup path.
pub(crate) fn do_scheduled_backup(state: &AppState) -> Result<String, String> {
    let app_data = state.app_data.read();
    let prefs = &app_data.preferences;

    let dir = prefs.backup_directory.as_deref()
        .ok_or("No backup directory configured")?;

    let dir_path = PathBuf::from(dir);
    if !dir_path.exists() {
        std::fs::create_dir_all(&dir_path)
            .map_err(|e| format!("Failed to create backup directory: {}", e))?;
    }

    let filtered = prepare_export(&app_data, prefs.backup_exclude_scrollback, &state.scrollback_db);
    let json = serde_json::to_string_pretty(&filtered).map_err(|e| e.to_string())?;

    let (y, mo, da, h, m, _) = now_utc_parts();
    let timestamp = format!("{:04}{:02}{:02}_{:02}{:02}", y, mo, da, h, m);

    let filename = format!("aiterm_backup_{}.json.gz", timestamp);
    let file_path = dir_path.join(&filename);

    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;
    let file = std::fs::File::create(&file_path)
        .map_err(|e| format!("Failed to create backup file: {}", e))?;
    let mut encoder = GzEncoder::new(file, Compression::default());
    encoder.write_all(json.as_bytes())
        .map_err(|e| format!("Failed to write compressed backup: {}", e))?;
    encoder.finish()
        .map_err(|e| format!("Failed to finish compression: {}", e))?;

    let path_str = file_path.to_string_lossy().to_string();
    log::info!("Scheduled backup written to {}", path_str);
    Ok(path_str)
}

#[tauri::command]
pub fn run_scheduled_backup(state: State<'_, Arc<AppState>>) -> Result<String, String> {
    do_scheduled_backup(state.inner().as_ref())
}

/// Body of `trim_old_backups`, callable directly from background tasks.
pub(crate) fn do_trim_old_backups(state: &AppState) -> Result<u32, String> {
    let app_data = state.app_data.read();
    let prefs = &app_data.preferences;

    let dir = prefs.backup_directory.as_deref()
        .ok_or("No backup directory configured")?;

    if !prefs.backup_trim_enabled {
        return Ok(0);
    }

    let max_age_secs: u64 = match prefs.backup_trim_age.as_str() {
        "1h" => 3600,
        "1d" => 86400,
        "1w" => 7 * 86400,
        "1m" => 30 * 86400,
        "1y" => 365 * 86400,
        _ => 30 * 86400, // default to 1 month
    };

    let now = SystemTime::now();
    let dir_path = PathBuf::from(dir);
    let mut deleted = 0u32;

    if let Ok(entries) = std::fs::read_dir(&dir_path) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("aiterm_backup_") {
                continue;
            }
            if !name.ends_with(".json") && !name.ends_with(".json.gz") {
                continue;
            }
            // Check file age via filesystem metadata
            if let Ok(meta) = entry.metadata() {
                if let Ok(modified) = meta.modified() {
                    if let Ok(age) = now.duration_since(modified) {
                        if age.as_secs() > max_age_secs {
                            if std::fs::remove_file(entry.path()).is_ok() {
                                deleted += 1;
                                log::info!("Trimmed old backup: {}", name);
                            }
                        }
                    }
                }
            }
        }
    }

    if deleted > 0 {
        log::info!("Trimmed {} old backup(s)", deleted);
    }
    Ok(deleted)
}

#[tauri::command]
pub fn trim_old_backups(state: State<'_, Arc<AppState>>) -> Result<u32, String> {
    do_trim_old_backups(state.inner().as_ref())
}

#[tauri::command]
pub async fn pick_backup_directory(app: tauri::AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;

    let dir = app.dialog().file()
        .blocking_pick_folder();

    Ok(dir.map(|p| p.to_string()))
}

/// Read and parse a backup file (supports .gz).
fn read_backup_file(path: &str) -> Result<crate::state::AppData, String> {
    let contents = if path.ends_with(".gz") {
        use std::io::Read;
        let file = std::fs::File::open(path)
            .map_err(|e| format!("Failed to open import file: {}", e))?;
        let mut decoder = flate2::read::GzDecoder::new(file);
        let mut s = String::new();
        decoder.read_to_string(&mut s)
            .map_err(|e| format!("Failed to decompress import file: {}", e))?;
        s
    } else {
        std::fs::read_to_string(path)
            .map_err(|e| format!("Failed to read import file: {}", e))?
    };

    let mut imported = parse_state(&contents)
        .map_err(|e| format!("Invalid state file: {}", e))?;
    crate::state::persistence::migrate_app_data(&mut imported);
    Ok(imported)
}

#[tauri::command]
pub fn preview_import(path: String) -> Result<serde_json::Value, String> {
    let data = read_backup_file(&path)?;

    let file_meta = std::fs::metadata(&path).ok();
    let file_size = file_meta.map(|m| m.len()).unwrap_or(0);

    let windows: Vec<serde_json::Value> = data.windows.iter().map(|win| {
        let workspaces: Vec<serde_json::Value> = win.workspaces.iter().map(|ws| {
            let tabs: Vec<serde_json::Value> = ws.panes.iter()
                .flat_map(|p| p.tabs.iter())
                .filter(|t| t.tab_type != crate::state::workspace::TabType::Diff)
                .map(|t| {
                    serde_json::json!({
                        "id": t.id,
                        "name": t.name,
                        "tab_type": t.tab_type,
                        "has_scrollback": t.scrollback.is_some(),
                        "has_notes": t.notes.is_some(),
                        "has_auto_resume": t.auto_resume_command.is_some(),
                        "editor_file_path": t.editor_file.as_ref().map(|f| f.file_path.clone()),
                    })
                })
                .collect();
            serde_json::json!({
                "id": ws.id,
                "name": ws.name,
                "tab_count": tabs.len(),
                "tabs": tabs,
                "note_count": ws.workspace_notes.len(),
                "archived_count": ws.archived_tabs.len(),
            })
        }).collect();
        serde_json::json!({
            "label": win.label,
            "workspaces": workspaces,
        })
    }).collect();

    Ok(serde_json::json!({
        "windows": windows,
        "file_size": file_size,
        "has_preferences": true,
    }))
}

/// Reorder workspaces to match a reference order. IDs not in the reference are appended at the end.
fn reorder_workspaces_by(workspaces: &mut Vec<Workspace>, order: &[String]) {
    workspaces.sort_by(|a, b| {
        let pos_a = order.iter().position(|id| id == &a.id).unwrap_or(usize::MAX);
        let pos_b = order.iter().position(|id| id == &b.id).unwrap_or(usize::MAX);
        pos_a.cmp(&pos_b)
    });
}

/// Reorder tabs to match a reference order. IDs not in the reference are appended at the end.
fn reorder_tabs_by(tabs: &mut Vec<Tab>, order: &[String]) {
    tabs.sort_by(|a, b| {
        let pos_a = order.iter().position(|id| id == &a.id).unwrap_or(usize::MAX);
        let pos_b = order.iter().position(|id| id == &b.id).unwrap_or(usize::MAX);
        pos_a.cmp(&pos_b)
    });
}

#[derive(serde::Deserialize)]
pub struct ImportConfig {
    pub mode: String,                       // "overwrite" or "merge"
    pub selected_workspace_ids: Vec<String>, // workspace IDs to import
    pub import_preferences: bool,
}

#[tauri::command]
pub fn import_state_selective(
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
    path: String,
    config: ImportConfig,
) -> Result<(), String> {
    let mut imported = read_backup_file(&path)?;

    // Extract any scrollback from imported JSON into SQLite
    migrate_imported_scrollback(&mut imported, &state.scrollback_db);

    // Filter to selected workspaces only
    for win in &mut imported.windows {
        win.workspaces.retain(|ws| config.selected_workspace_ids.contains(&ws.id));
        // Also filter diff tabs
        for ws in &mut win.workspaces {
            for pane in &mut ws.panes {
                pane.tabs.retain(|t| t.tab_type != crate::state::workspace::TabType::Diff);
                if let Some(ref active_id) = pane.active_tab_id {
                    if !pane.tabs.iter().any(|t| t.id == *active_id) {
                        pane.active_tab_id = pane.tabs.last().map(|t| t.id.clone());
                    }
                }
            }
        }
    }

    // Collect the backup's workspace ID order for reordering after import
    let backup_order: Vec<String> = imported.windows.iter()
        .flat_map(|w| w.workspaces.iter().map(|ws| ws.id.clone()))
        .collect();

    let is_merge = config.mode == "merge";

    match config.mode.as_str() {
        "merge" => {
            let mut app_data = state.app_data.write();
            let follow_ups_before = app_data.follow_up_snapshot();
            if let Some(target_win) = app_data.windows.first_mut() {
                for src_win in &imported.windows {
                    for src_ws in &src_win.workspaces {
                        if let Some(existing_ws) = target_win.workspaces.iter_mut().find(|w| w.id == src_ws.id) {
                            // Deep merge: merge tabs and notes into existing workspace
                            existing_ws.import_highlight = true;
                            for src_pane in &src_ws.panes {
                                if let Some(existing_pane) = existing_ws.panes.iter_mut().find(|p| p.id == src_pane.id) {
                                    // Merge tabs within matching pane
                                    let tab_order: Vec<String> = src_pane.tabs.iter().map(|t| t.id.clone()).collect();
                                    for src_tab in &src_pane.tabs {
                                        if let Some(existing_tab) = existing_pane.tabs.iter_mut().find(|t| t.id == src_tab.id) {
                                            // Existing tab: only restore notes if currently empty
                                            if existing_tab.notes.as_ref().map_or(true, |n| n.is_empty()) {
                                                if src_tab.notes.as_ref().map_or(false, |n| !n.is_empty()) {
                                                    existing_tab.notes = src_tab.notes.clone();
                                                    existing_tab.notes_mode = src_tab.notes_mode.clone();
                                                    existing_tab.import_highlight = true;
                                                }
                                            }
                                        } else {
                                            // Missing tab: add it
                                            let mut new_tab = src_tab.clone();
                                            new_tab.import_highlight = true;
                                            existing_pane.tabs.push(new_tab);
                                        }
                                    }
                                    reorder_tabs_by(&mut existing_pane.tabs, &tab_order);
                                } else {
                                    // Missing pane: add it entirely — mark all its tabs
                                    let mut new_pane = src_pane.clone();
                                    for t in &mut new_pane.tabs {
                                        t.import_highlight = true;
                                    }
                                    existing_ws.panes.push(new_pane);
                                }
                            }
                            // Merge workspace notes: add missing ones by ID
                            for src_note in &src_ws.workspace_notes {
                                if !existing_ws.workspace_notes.iter().any(|n| n.id == src_note.id) {
                                    existing_ws.workspace_notes.push(src_note.clone());
                                }
                            }
                            // Merge archived tabs: add missing ones by ID
                            for src_tab in &src_ws.archived_tabs {
                                if !existing_ws.archived_tabs.iter().any(|t| t.id == src_tab.id) {
                                    existing_ws.archived_tabs.push(src_tab.clone());
                                }
                            }
                        } else {
                            // Workspace doesn't exist locally — add it with highlight
                            let mut new_ws = src_ws.clone();
                            new_ws.import_highlight = true;
                            for pane in &mut new_ws.panes {
                                for t in &mut pane.tabs {
                                    t.import_highlight = true;
                                }
                            }
                            target_win.workspaces.push(new_ws);
                        }
                    }
                }
                // Restore backup's workspace order, local-only workspaces appended at end
                reorder_workspaces_by(&mut target_win.workspaces, &backup_order);
            }
            // A missing tab or pane above is pushed back as a straight clone, follow-ups and all.
            app_data.settle_follow_ups_after_import(&follow_ups_before);
            crate::agent_bridge::sanitize(&mut app_data);
            if config.import_preferences {
                app_data.preferences = imported.preferences;
            }
            let data_clone = app_data.clone();
            drop(app_data);
            save_state(&data_clone)?;
        }
        _ => {
            // "overwrite" — replace matching workspaces, keep unselected existing ones
            let mut app_data = state.app_data.write();
            let follow_ups_before = app_data.follow_up_snapshot();
            if let Some(target_win) = app_data.windows.first_mut() {
                for src_win in &imported.windows {
                    for ws in &src_win.workspaces {
                        // Remove existing workspace with same ID if present
                        target_win.workspaces.retain(|w| w.id != ws.id);
                        target_win.workspaces.push(ws.clone());
                    }
                }
                // Restore backup's workspace order, local-only workspaces appended at end
                reorder_workspaces_by(&mut target_win.workspaces, &backup_order);
            }
            // The replaced workspace's tabs are gone — logged as dropped — but a tab moved to
            // another workspace since the backup survives next to its restored copy.
            app_data.settle_follow_ups_after_import(&follow_ups_before);
            crate::agent_bridge::sanitize(&mut app_data);
            if config.import_preferences {
                app_data.preferences = imported.preferences;
            }
            let data_clone = app_data.clone();
            drop(app_data);
            save_state(&data_clone)?;
        }
    }

    log::info!("State imported from {} (mode: {}, merge: {})", path, config.mode, is_merge);
    let _ = app.emit("state-imported", ());
    Ok(())
}

/// Legacy full-replace import (kept for File menu backward compat)
#[tauri::command]
pub fn import_state(app: tauri::AppHandle, state: State<'_, Arc<AppState>>, path: String) -> Result<(), String> {
    let mut imported = read_backup_file(&path)?;

    // Extract any scrollback from imported JSON into SQLite
    migrate_imported_scrollback(&mut imported, &state.scrollback_db);

    let live_ids = imported.all_tab_ids();

    {
        let mut app_data = state.app_data.write();
        let follow_ups_before = app_data.follow_up_snapshot();
        *app_data = imported;
        // Nothing survives a full replace to be duplicated, but what it drops is still logged.
        app_data.settle_follow_ups_after_import(&follow_ups_before);
        crate::agent_bridge::sanitize(&mut app_data);
    }
    let data_clone = state.app_data.read().clone();
    save_state(&data_clone)?;

    // Drop any scrollback row that the import didn't claim.
    match state.scrollback_db.prune_orphans(&live_ids) {
        Ok(n) if n > 0 => log::info!("Pruned {} orphan scrollback rows after import", n),
        Ok(_) => {}
        Err(e) => log::warn!("Failed to prune scrollback after import: {}", e),
    }

    log::info!("State imported from {}", path);
    let _ = app.emit("state-imported", ());
    Ok(())
}

#[tauri::command]
pub fn get_app_diagnostics(state: State<'_, Arc<AppState>>) -> serde_json::Value {
    let app_data = state.app_data.read();

    let mut total_tabs = 0usize;
    let mut terminal_tabs = 0usize;
    let mut editor_tabs = 0usize;
    let mut diff_tabs = 0usize;
    let mut total_panes = 0usize;
    let mut total_workspaces = 0usize;
    // All terminal tab PTY IDs (for orphaned PTY detection)
    let mut all_tab_pty_ids: Vec<Option<String>> = Vec::new();

    for window in &app_data.windows {
        for ws in &window.workspaces {
            total_workspaces += 1;
            for pane in &ws.panes {
                total_panes += 1;
                for tab in &pane.tabs {
                    total_tabs += 1;
                    match tab.tab_type {
                        crate::state::workspace::TabType::Editor => editor_tabs += 1,
                        crate::state::workspace::TabType::Diff => diff_tabs += 1,
                        crate::state::workspace::TabType::Terminal => {
                            terminal_tabs += 1;
                            all_tab_pty_ids.push(tab.pty_id.clone());
                        }
                        crate::state::workspace::TabType::Board => {}
                    }
                }
            }
        }
    }

    let pty_count = state.pty_registry.read().len();
    let file_watcher_count = state.file_watchers.read().len();

    // Classify terminal tabs by checking pty_id against the live PTY registry.
    // - active: pty_id exists in registry (live PTY running)
    // - suspended: pty_id set but not in registry (stale from previous session, awaiting re-init)
    // - uninitialized: no pty_id at all (never had a PTY spawned)
    let (mut active_terminal_tabs, mut suspended_tabs, mut uninitialized_tabs) = (0usize, 0usize, 0usize);
    // Orphaned refs: tabs that are the active tab in their pane of the active workspace,
    // have a pty_id, but no matching PTY — these should definitely be running.
    let mut orphaned_pty_refs: Vec<String> = Vec::new();
    {
        let registry = state.pty_registry.read();
        for window in &app_data.windows {
            let active_ws_id = window.active_workspace_id.as_deref();
            for ws in &window.workspaces {
                let is_active_ws = active_ws_id == Some(ws.id.as_str());
                for pane in &ws.panes {
                    for tab in &pane.tabs {
                        if tab.tab_type != crate::state::workspace::TabType::Terminal {
                            continue;
                        }
                        match &tab.pty_id {
                            Some(pty_id) if registry.contains_key(pty_id.as_str()) => {
                                active_terminal_tabs += 1;
                            }
                            Some(pty_id) => {
                                // Stale pty_id — but if this is the visible tab, it's an orphan
                                let is_visible = is_active_ws
                                    && pane.active_tab_id.as_deref() == Some(tab.id.as_str());
                                if is_visible {
                                    orphaned_pty_refs.push(pty_id.clone());
                                } else {
                                    suspended_tabs += 1;
                                }
                            }
                            None => {
                                uninitialized_tabs += 1;
                            }
                        }
                    }
                }
            }
        }
    }

    // PTYs in registry with no matching tab in any workspace (leaked processes)
    let orphaned_ptys: Vec<String> = {
        let registry = state.pty_registry.read();
        let all_ids: std::collections::HashSet<&str> = all_tab_pty_ids.iter()
            .filter_map(|id| id.as_deref())
            .collect();
        registry.keys()
            .filter(|k| !all_ids.contains(k.as_str()))
            .cloned()
            .collect()
    };

    // State file info
    let state_path = crate::state::persistence::get_state_path();
    let state_file_size = state_path.as_ref()
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| m.len());

    // Process-level resource stats via sysinfo
    use sysinfo::{System, Pid, ProcessesToUpdate, ProcessRefreshKind, UpdateKind};
    let pid = Pid::from_u32(std::process::id());
    let mut sys = System::new();
    let refresh = ProcessRefreshKind::nothing()
        .with_memory()
        .with_cpu()
        .with_disk_usage();
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, refresh);

    let process_info = sys.process(pid).map(|p| {
        serde_json::json!({
            "pid": std::process::id(),
            "memory_bytes": p.memory(),
            "virtual_memory_bytes": p.virtual_memory(),
            "cpu_usage_percent": p.cpu_usage(),
            "disk_read_bytes": p.disk_usage().read_bytes,
            "disk_written_bytes": p.disk_usage().written_bytes,
            "run_time_secs": p.run_time(),
        })
    });

    // Child PTY process stats
    let child_pids: Vec<u32> = {
        let registry = state.pty_registry.read();
        registry.values().filter_map(|h| h.child_pid).collect()
    };
    let mut child_info: Vec<serde_json::Value> = Vec::new();
    if !child_pids.is_empty() {
        let child_sysinfo_pids: Vec<Pid> = child_pids.iter().map(|&p| Pid::from_u32(p)).collect();
        let mut child_sys = System::new();
        let child_refresh = ProcessRefreshKind::nothing()
            .with_memory()
            .with_cpu()
            .with_cmd(UpdateKind::Always);
        child_sys.refresh_processes_specifics(ProcessesToUpdate::Some(&child_sysinfo_pids), true, child_refresh);
        for &cpid in &child_pids {
            if let Some(p) = child_sys.process(Pid::from_u32(cpid)) {
                let cmd_str: Vec<String> = p.cmd().iter().map(|s| s.to_string_lossy().into_owned()).collect();
                child_info.push(serde_json::json!({
                    "pid": cpid,
                    "name": p.name().to_string_lossy(),
                    "cmd": cmd_str.join(" "),
                    "memory_bytes": p.memory(),
                    "cpu_usage_percent": p.cpu_usage(),
                }));
            }
        }
    }

    // PTY throughput stats
    let pty_throughput: Vec<serde_json::Value> = {
        use std::sync::atomic::Ordering;
        let stats = state.pty_stats.read();
        stats.iter().map(|(pty_id, s)| {
            serde_json::json!({
                "pty_id": pty_id,
                "bytes_read": s.bytes_read.load(Ordering::Relaxed),
                "bytes_written": s.bytes_written.load(Ordering::Relaxed),
            })
        }).collect()
    };

    // State save timing
    let (save_count, save_last_us, save_total_us, save_last_bytes) =
        crate::state::persistence::get_save_stats();

    // System-level stats
    let mut total_sys = System::new();
    total_sys.refresh_memory();
    total_sys.refresh_cpu_all();

    // memory_trend is populated by the periodic memory_sampler task — read only here.
    let memory_trend: Vec<crate::state::app_state::MemorySample> =
        state.memory_samples.read().clone();

    // Crash forensics: did we exit cleanly last time? And what does macOS's
    // DiagnosticReports directory have on us?
    let prev_run = crate::state::persistence::previous_run_info();
    let crash_reports = crate::commands::system::scan_crash_reports(20, 30);

    let ssh_mcp_tunnel_info: Vec<serde_json::Value> = {
        let tunnels = state.ssh_tunnels.read();
        tunnels.values().map(|t| {
            let tab_ids: Vec<&str> = t.tab_ids.iter().map(|s| s.as_str()).collect();
            serde_json::json!({
                "host_key": t.host_key,
                "remote_port": t.remote_port,
                "pid": t.pid,
                "alive": crate::commands::ssh_tunnel::is_tunnel_alive(t.pid),
                "tab_ids": tab_ids,
            })
        }).collect()
    };

    serde_json::json!({
        "version": crate::APP_VERSION,
        "mode": if cfg!(debug_assertions) { "dev" } else { "production" },
        "windows": app_data.windows.len(),
        "workspaces": total_workspaces,
        "panes": total_panes,
        "tabs": {
            "total": total_tabs,
            "terminal": terminal_tabs,
            "editor": editor_tabs,
            "diff": diff_tabs,
        },
        "pty_registry_count": pty_count,
        "active_terminal_tabs": active_terminal_tabs,
        "suspended_terminal_tabs": suspended_tabs,
        "uninitialized_terminal_tabs": uninitialized_tabs,
        "file_watcher_count": file_watcher_count,
        "orphaned_pty_refs": orphaned_pty_refs,
        "orphaned_ptys": orphaned_ptys,
        "pty_throughput": pty_throughput,
        "state_save": {
            "count": save_count,
            "last_duration_us": save_last_us,
            "avg_duration_us": if save_count > 0 { save_total_us / save_count } else { 0 },
            "total_duration_us": save_total_us,
            "last_bytes": save_last_bytes,
        },
        "state_file_bytes": state_file_size,
        "process": process_info,
        "pty_processes": child_info,
        "ssh_mcp_tunnels": ssh_mcp_tunnel_info,
        "system": {
            "total_memory_bytes": total_sys.total_memory(),
            "used_memory_bytes": total_sys.used_memory(),
            "cpu_count": total_sys.cpus().len(),
        },
        "memory_trend": memory_trend,
        "previous_run": {
            "crashed": prev_run.crashed,
            "marker_mtime_secs": prev_run.marker_mtime_secs,
        },
        "crash_reports": crash_reports,
    })
}

#[tauri::command]
pub fn read_app_logs(lines: Option<usize>, level: Option<String>, search: Option<String>) -> Result<serde_json::Value, String> {
    let max_lines = lines.unwrap_or(100).min(1000);
    let is_dev = cfg!(debug_assertions);
    let file_name = if is_dev { "aiterm-dev" } else { "aiterm" };

    // Resolve log directory (matches tauri-plugin-log default)
    // An isolated instance's bundle identifier is its data folder's name (scripts/dev-isolated.mjs).
    let bundle = if crate::instance::is_isolated() { app_data_slug() } else { "com.aiterm.app" };
    let log_dir = crate::state::persistence::os_data_dir()
        .or_else(dirs::config_dir)
        .map(|d| {
            if cfg!(target_os = "macos") {
                // macOS: ~/Library/Logs/com.aiterm.app/
                dirs::home_dir().unwrap_or(d.clone())
                    .join("Library/Logs")
                    .join(bundle)
            } else {
                // Linux/Windows: config_dir/aiterm/logs/
                d.join("aiterm/logs")
            }
        })
        .ok_or("Could not determine log directory")?;

    let log_path = log_dir.join(format!("{}.log", file_name));

    if !log_path.exists() {
        return Ok(serde_json::json!({
            "path": log_path.to_string_lossy(),
            "lines": [],
            "truncated": false,
        }));
    }

    let content = std::fs::read_to_string(&log_path)
        .map_err(|e| format!("Failed to read log file: {}", e))?;

    let all_lines: Vec<&str> = content.lines().collect();

    // Filter by level if specified
    let level_upper = level.map(|l| l.to_uppercase());
    let filtered: Vec<&str> = all_lines.into_iter()
        .filter(|line| {
            if let Some(ref lvl) = level_upper {
                // Log lines look like: [2024-01-01][INFO][aiterm] message
                line.contains(&format!("[{}]", lvl))
            } else {
                true
            }
        })
        .filter(|line| {
            if let Some(ref q) = search {
                line.contains(q.as_str())
            } else {
                true
            }
        })
        .collect();

    let total = filtered.len();
    let truncated = total > max_lines;
    let result: Vec<&str> = filtered.into_iter().rev().take(max_lines).collect::<Vec<_>>().into_iter().rev().collect();

    Ok(serde_json::json!({
        "path": log_path.to_string_lossy(),
        "total_matching": total,
        "lines": result,
        "truncated": truncated,
    }))
}

#[cfg(test)]
mod reorder_tests {
    use super::reorder_keeping_unlisted;
    use crate::state::Tab;

    fn tabs(ids: &[&str]) -> Vec<Tab> {
        ids.iter().map(|id| { let mut t = Tab::new(id.to_string()); t.id = id.to_string(); t }).collect()
    }
    fn ids(t: &[Tab]) -> Vec<&str> { t.iter().map(|t| t.id.as_str()).collect() }
    fn s(v: &[&str]) -> Vec<String> { v.iter().map(|x| x.to_string()).collect() }

    #[test]
    fn a_tab_the_caller_did_not_list_is_kept_at_the_end() {
        let t = tabs(&["a", "b", "new"]);
        assert_eq!(ids(&reorder_keeping_unlisted(&t, &s(&["b", "a"]))), ["b", "a", "new"]);
    }

    #[test]
    fn unknown_and_repeated_ids_are_ignored() {
        let t = tabs(&["a", "b"]);
        assert_eq!(ids(&reorder_keeping_unlisted(&t, &s(&["gone", "b", "a", "b"]))), ["b", "a"]);
    }
}

#[cfg(test)]
mod active_tab_pick_tests {
    use super::pick_active_after_close;
    use crate::state::Tab;

    fn tabs(spec: &[(&str, bool)]) -> Vec<Tab> {
        spec.iter()
            .map(|(id, is_service)| {
                let mut t = Tab::new(id.to_string());
                t.id = id.to_string();
                t.service_id = is_service.then(|| format!("svc-{id}"));
                t
            })
            .collect()
    }

    // The list passed in is the one left AFTER the removal, as the callers have it.

    #[test]
    fn prefers_the_left_neighbour() {
        let t = tabs(&[("a", false), ("c", false)]);
        // "b" was closed at index 1; its left neighbour "a" takes over.
        assert_eq!(pick_active_after_close(&t, 1).as_deref(), Some("a"));
        // Closing the first tab falls to what is now first.
        assert_eq!(pick_active_after_close(&t, 0).as_deref(), Some("a"));
    }

    #[test]
    fn never_lands_on_a_service_tab() {
        // The shape that bit: the human's tabs go, the services remain around them.
        let t = tabs(&[("dev", true), ("shell", false), ("api", true)]);
        assert_eq!(pick_active_after_close(&t, 0).as_deref(), Some("shell"));
        assert_eq!(pick_active_after_close(&t, 3).as_deref(), Some("shell"));
    }

    #[test]
    fn a_pane_of_only_services_selects_nothing() {
        // Legal state: the pane survives with its services running and shows its empty
        // state rather than handing their PTYs to delete_pane.
        let t = tabs(&[("dev", true), ("api", true)]);
        assert_eq!(pick_active_after_close(&t, 0), None);
        assert_eq!(pick_active_after_close(&[], 0), None);
    }

    #[test]
    fn never_lands_on_a_hive_tab() {
        // A Hive tab is out of the strip like a service (docs/hive.md §5).
        let mut t = tabs(&[("coord", false), ("shell", false), ("worker", false)]);
        t[0].hive_role = Some("coordinator".to_string());
        t[2].hive_role = Some("worker".to_string());
        assert_eq!(pick_active_after_close(&t, 0).as_deref(), Some("shell"));
        assert_eq!(pick_active_after_close(&t, 3).as_deref(), Some("shell"));
        t.remove(1);
        assert_eq!(pick_active_after_close(&t, 1), None);
    }
}

#[cfg(test)]
mod reload_carry_tests {
    use super::{carry_tab_record, decline_follow_up_script, meet_follow_up, release_moved_claims, DECLINED_OUTCOME};
    use crate::state::workspace::{FollowUp, FollowUpDue, TabType};
    use crate::state::{CommsBinding, CommsMonitor, CommsMonitorChannel, Tab};
    use std::collections::HashMap;

    /// Every field of `Tab` given a value distinguishable from a fresh tab's.
    ///
    /// Written as a FULL struct literal on purpose: adding a field to `Tab` breaks this
    /// test's compile, which is the moment to decide whether a reload should carry it.
    /// That decision used to be made by silence — the field simply did not appear in
    /// reloadTab's allowlist and was dropped, once per production incident.
    fn fully_populated(id: &str) -> Tab {
        let mut vars = HashMap::new();
        vars.insert("sessionId".to_string(), "sess-1".to_string());
        Tab {
            id: id.to_string(),
            name: "Chat Handler".to_string(),
            pty_id: Some("pty-old".to_string()),
            scrollback: Some("stale buffer".to_string()),
            custom_name: true,
            pinned: true,
            import_highlight: true,
            restore_cwd: Some("/src".to_string()),
            restore_ssh_command: Some("ews@nova".to_string()),
            restore_remote_cwd: Some("/home/ews".to_string()),
            auto_resume_cwd: Some("/src".to_string()),
            auto_resume_ssh_command: Some("ews@nova".to_string()),
            auto_resume_remote_cwd: Some("/home/ews/app".to_string()),
            auto_resume_command: Some("claude".to_string()),
            auto_resume_remembered_command: Some("claude --resume".to_string()),
            auto_resume_pinned: true,
            // The one a reload used to re-arm behind the user's back: duplicateTab's
            // setTabAutoResumeContext force-enables, and nothing put the `false` back.
            auto_resume_enabled: false,
            notes: Some("notes".to_string()),
            notes_mode: Some("render".to_string()),
            notes_open: true,
            tasks_open: true,
            overlord_exempt: false,
            // Set, so the whole-record comparison proves a reload keeps a mute.
            muted: true,
            composer_open: Some(true),
            composer_draft: Some("half-typed".to_string()),
            mesh_purpose: Some("owns the chat channel".to_string()),
            trigger_variables: vars,
            comms_binding: None, // legacy, deserialize-only — drained into comms_bindings
            comms_bindings: vec![CommsBinding {
                provider: "mattermost".to_string(),
                server_url: "https://mm.example.com".to_string(),
                channel_id: "chan".to_string(),
                root_id: "root".to_string(),
                permalink: "https://mm.example.com/t/pl/root".to_string(),
                last_seen_create_at: 1700,
                last_delivered_create_at: 1650,
                bound_at: 1600,
                deliver_all_replies: true,
                outbound_needs_approval: true,
            }],
            // A reload MUST carry these: the replacement runs the same agent session, so
            // what that session has already been shown is still true of it.
            comms_thread_receipts: vec![crate::state::CommsThreadReceipt {
                root_id: "root".to_string(),
                channel_id: "chan".to_string(),
                delivered_through: 1650,
                session_id: Some("sess-1".to_string()),
                released_at: 1690,
            }],
            comms_monitor: Some(CommsMonitor {
                channels: vec![CommsMonitorChannel {
                    id: "chan".to_string(),
                    name: "EWS Support DEV".to_string(),
                    team_name: "fmp".to_string(),
                    last_seen_create_at: 1650,
                }],
            }),
            last_cwd: Some("/home/ews/app".to_string()),
            archived_name: Some("archived".to_string()),
            archived_at: Some("2026-08-01T00:00:00Z".to_string()),
            suspended_at: Some("2026-08-02T00:00:00Z".to_string()),
            // The tripwire above did its job: a reload DOES carry these. A reload is
            // duplicate-then-close, so the surviving tab is the same tab to everyone who
            // works in it, and dropping its archived work would delete task history that
            // `restore_archived_tab` is the only way back to.
            archived_tasks: vec![crate::state::workspace::Task {
                id: "task-archived".to_string(),
                title: "archived work".to_string(),
                normalized_title: "archived work".to_string(),
                detail: None,
                status: "done".to_string(),
                tab_id: Some(id.to_string()),
                blocked_by: Vec::new(),
                origin: "agent".to_string(),
                created_at: "2026-08-01T00:00:00Z".to_string(),
                updated_at: "2026-08-01T00:00:00Z".to_string(),
                workstream_id: None,
                notes: Vec::new(),
                blocker: None,
                reviewer: String::new(),
                review_rounds: 0,
                awaiting_check: false,
            }],
            wake_on_resume: true,
            // A reload carries the service binding: the replacement is the same tab to the
            // stack store, and the original is deleted in the same operation, so the
            // one-tab-per-service rule holds (docs/stack.md §5).
            service_id: Some("svc-web".to_string()),
            // And the copy it runs (docs/hive.md §6.9): the replacement runs the same one.
            service_target: Some("branch:session-store".to_string()),
            // A reload carries the Hive role: the replacement is the same Hive agent, and
            // dropping it would put a Hive tab back in the strip (docs/hive.md §5).
            hive_role: Some("worker".to_string()),
            // Carried to the replacement AND cleared off the original — a move, not a copy
            // (`release_moved_claims`; docs/follow-ups.md §3).
            follow_ups: vec![FollowUp {
                id: "fu-1".to_string(),
                text: "check the deploy".to_string(),
                due: FollowUpDue {
                    kind: "at".to_string(),
                    at: Some("2026-10-01T09:00:00Z".to_string()),
                    ..Default::default()
                },
                author: "agent".to_string(),
                created_at: "2026-09-30T09:00:00Z".to_string(),
                expires_at: None,
            }],
            // Moved like follow-ups: the replacement keeps working the queue, the original
            // stops (docs/tasks-run-order.md §6.1).
            auto_continue: true,
            stop_after: Some("task-archived".to_string()),
            // The replacement resumes the same session, so its next review starts where
            // this one's last ended.
            last_review: Some(crate::state::workspace::ReviewMark {
                repo: "/src".to_string(),
                head: "abc1234".to_string(),
                at: 1_760_000_000,
            }),
            tab_type: TabType::Terminal,
            editor_file: None,
            diff_context: None,
            agent_bridge: None,
            runtime: Some(crate::state::AgentRuntime::Claude),
            mailink_native: true,
            mailink_excluded: true,
        }
    }

    fn replacement() -> Tab {
        let mut t = Tab::new("Terminal 2".to_string());
        t.id = "new-tab".to_string();
        t.pty_id = Some("pty-new".to_string());
        t.scrollback = Some("live buffer".to_string());
        t
    }

    #[test]
    fn reload_keeps_only_the_replacement_own_identity_pty_and_buffer() {
        let new_tab = replacement();
        let out = carry_tab_record(fully_populated("old-tab"), &new_tab);

        assert_eq!(out.id, "new-tab", "the replacement keeps its own id");
        assert_eq!(out.pty_id.as_deref(), Some("pty-new"), "and its own live PTY");
        assert_eq!(
            out.scrollback.as_deref(),
            Some("live buffer"),
            "and the buffer duplicateTab just captured, not the stale persisted one"
        );
    }

    #[test]
    fn reload_carries_the_whole_rest_of_the_record() {
        let src = fully_populated("old-tab");
        let new_tab = replacement();
        let out = carry_tab_record(src.clone(), &new_tab);

        // Compare as serialized values so EVERY carried field is checked, including any
        // added later — no field-by-field list to forget to extend.
        let mut expected = src.clone();
        expected.id = new_tab.id.clone();
        expected.pty_id = new_tab.pty_id.clone();
        expected.scrollback = new_tab.scrollback.clone();
        expected.archived_name = None;
        expected.archived_at = None;
        expected.suspended_at = None;
        expected.wake_on_resume = false;
        expected.import_highlight = false;

        assert_eq!(
            serde_json::to_value(&out).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );
    }

    #[test]
    fn an_event_follow_up_is_met_once_and_a_time_one_never() {
        let event = |id: &str| FollowUp {
            id: id.to_string(),
            text: "look at the logs".to_string(),
            due: FollowUpDue { kind: "service_ready".to_string(), service_id: Some("svc".to_string()), ..Default::default() },
            author: "agent".to_string(),
            created_at: "2026-09-30T09:00:00Z".to_string(),
            expires_at: None,
        };
        let mut timed = event("t");
        timed.due = FollowUpDue { kind: "at".to_string(), at: Some("2026-10-01T09:00:00Z".to_string()), ..Default::default() };
        let mut list = vec![event("e"), timed];

        assert!(meet_follow_up(&mut list, "e", "2026-09-30T10:00:00Z".into(), "it came up".into(), None));
        assert!(
            !meet_follow_up(&mut list, "e", "2026-09-30T11:00:00Z".into(), "it came up again".into(), Some("x".into())),
            "the first observation stands"
        );
        assert_eq!(list[0].due.met_at.as_deref(), Some("2026-09-30T10:00:00Z"));
        assert_eq!(list[0].due.outcome.as_deref(), Some("it came up"));
        assert!(list[0].due.report.is_none(), "nor does a second report land");
        assert!(!meet_follow_up(&mut list, "t", "2026-09-30T10:00:00Z".into(), "x".into(), None), "a time follow-up has its own due");
        assert!(list[1].due.met_at.is_none());
        assert!(!meet_follow_up(&mut list, "gone", "2026-09-30T10:00:00Z".into(), "x".into(), None));
    }

    #[test]
    fn a_declined_script_is_met_as_declined_so_the_agent_is_told() {
        let mut script = FollowUp {
            id: "s".to_string(),
            text: "check CI".to_string(),
            due: FollowUpDue { kind: "script".to_string(), script: Some("true".to_string()), cwd: Some("/r".to_string()), ..Default::default() },
            author: "agent".to_string(),
            created_at: "2026-09-30T09:00:00Z".to_string(),
            expires_at: None,
        };
        let mut event = script.clone();
        event.id = "e".to_string();
        event.due = FollowUpDue { kind: "service_ready".to_string(), ..Default::default() };
        script.due.approved = false;
        let mut list = vec![script, event];

        assert!(decline_follow_up_script(&mut list, "s"));
        assert_eq!(list.len(), 2, "kept, so it is delivered, not removed");
        assert!(list[0].due.met_at.is_some());
        assert_eq!(list[0].due.outcome.as_deref(), Some(DECLINED_OUTCOME));
        assert!(!decline_follow_up_script(&mut list, "s"), "once");
        assert!(!decline_follow_up_script(&mut list, "e"), "only a script is declined");
        assert!(list[1].due.met_at.is_none());
        assert!(!decline_follow_up_script(&mut list, "gone"));

        let mut approved = list[0].clone();
        approved.id = "a".to_string();
        approved.due = FollowUpDue { kind: "script".to_string(), approved: true, ..Default::default() };
        let mut list = vec![approved];
        assert!(!decline_follow_up_script(&mut list, "a"), "allowed elsewhere first: it may have run");
        assert!(list[0].due.met_at.is_none());
    }

    #[test]
    fn the_fields_a_reload_used_to_drop_now_survive() {
        // Each of these was its own silent production failure: a reloaded tab that was no
        // longer a chat handler, no longer visible to Overlord/mesh/maiLink, no longer
        // holding the thread it was working, or quietly re-armed for auto-resume.
        let out = carry_tab_record(fully_populated("old-tab"), &replacement());
        assert_eq!(out.comms_monitor.unwrap().channels.len(), 1);
        assert_eq!(out.comms_bindings.len(), 1);
        assert_eq!(
            out.comms_thread_receipts.len(),
            1,
            "a reload keeps the same agent session, so what it has been shown still holds"
        );
        assert!(out.runtime.is_some());
        assert!(out.mailink_native && out.mailink_excluded);
        assert_eq!(out.mesh_purpose.as_deref(), Some("owns the chat channel"));
        assert_eq!(out.trigger_variables.get("sessionId").map(|s| s.as_str()), Some("sess-1"));
        assert!(out.pinned && out.custom_name);
        assert_eq!(out.name, "Chat Handler");
        assert!(!out.auto_resume_enabled, "a deliberate disable must not be re-armed");
    }

    #[test]
    fn a_reload_moves_follow_ups_so_only_one_tab_ever_holds_them() {
        // The order carry_tab_state_on_reload uses: snapshot, release the original, carry the
        // snapshot. Between this and the caller's deleteTab both tabs exist; only one may hold
        // the follow-ups, or every one is delivered to two agents.
        let mut orig = fully_populated("old-tab");
        let snapshot = orig.clone();
        release_moved_claims(&mut orig);
        let out = carry_tab_record(snapshot, &replacement());

        assert_eq!(out.follow_ups.len(), 1, "the replacement is the same session and keeps them");
        assert_eq!(out.follow_ups[0].text, "check the deploy");
        assert!(orig.follow_ups.is_empty(), "the original, still alive until deleted, holds none");
        assert!(orig.comms_bindings.is_empty() && orig.comms_monitor.is_none());
        assert!(out.auto_continue && out.stop_after.as_deref() == Some("task-archived"));
        assert!(!orig.auto_continue && orig.stop_after.is_none(), "one tab works the queue");
    }

    #[test]
    fn a_live_replacement_never_inherits_archived_or_suspended_marks() {
        let out = carry_tab_record(fully_populated("old-tab"), &replacement());
        assert!(out.archived_name.is_none() && out.archived_at.is_none());
        assert!(out.suspended_at.is_none());
        assert!(!out.wake_on_resume);
        assert!(!out.import_highlight);
    }
}

#[cfg(test)]
mod service_copy_binding_tests {
    use super::bind_service_copy;
    use crate::state::{Service, Tab, Workspace};

    fn ws() -> (Workspace, String, Vec<String>) {
        let mut ws = Workspace::new("proj".to_string());
        ws.stack.push(serde_json::from_str::<Service>(r#"{"id":"svc","name":"web","command":"x","cwd":"/a","origin":"human","created_at":"","updated_at":""}"#).unwrap());
        for i in 0..2 {
            ws.panes[0].tabs.push(Tab::new(format!("t{i}")));
        }
        let pane = ws.panes[0].id.clone();
        let tabs = ws.panes[0].tabs.iter().map(|t| t.id.clone()).collect();
        (ws, pane, tabs)
    }

    fn bound(ws: &Workspace) -> Vec<(Option<String>, Option<String>)> {
        ws.panes[0].tabs.iter().map(|t| (t.service_id.clone(), t.service_target.clone())).collect()
    }

    #[test]
    fn one_tab_per_copy_not_per_service() {
        let (mut ws, pane, tabs) = ws();
        let svc = || Some("svc".to_string());
        bind_service_copy(&mut ws, &pane, &tabs[0], svc(), None).unwrap();
        bind_service_copy(&mut ws, &pane, &tabs[1], svc(), Some("branch:session-store".into())).unwrap();
        assert_eq!(bound(&ws)[0], (svc(), None), "a copy on a branch leaves the own-folder copy alone");
        assert_eq!(bound(&ws)[1], (svc(), Some("branch:session-store".into())));

        // The same copy again moves it, as one service did before copies existed.
        bind_service_copy(&mut ws, &pane, &tabs[2], svc(), Some(String::new())).unwrap();
        assert_eq!(bound(&ws)[0], (None, None));
        assert_eq!(bound(&ws)[2], (svc(), None), "\"\" is stored as no target");

        bind_service_copy(&mut ws, &pane, &tabs[1], None, Some("branch:x".into())).unwrap();
        assert_eq!(bound(&ws)[1], (None, None), "unbinding drops the target too");
    }

    #[test]
    fn an_unknown_target_kind_or_a_missing_tab_changes_nothing() {
        let (mut ws, pane, tabs) = ws();
        bind_service_copy(&mut ws, &pane, &tabs[0], Some("svc".into()), None).unwrap();
        let before = bound(&ws);
        assert!(bind_service_copy(&mut ws, &pane, &tabs[1], Some("svc".into()), Some("vm:alpine".into())).is_err());
        assert!(bind_service_copy(&mut ws, &pane, "nope", Some("svc".into()), None).is_err());
        assert_eq!(bound(&ws), before);
    }

    #[test]
    fn apply_tab_auto_resume_context_respects_preserve_enabled() {
        let mut tab = Tab::new("t".to_string());
        tab.auto_resume_enabled = false;

        // Legacy migration / backfill path: preserves auto_resume_enabled == false.
        super::apply_tab_auto_resume_context(
            &mut tab,
            Some("/proj".into()),
            Some("-x -C ews@nova".into()),
            Some("/srv/app".into()),
            Some("claude --continue".into()),
            None,
            true,
        );
        assert!(!tab.auto_resume_enabled, "preserve_enabled must not re-arm a disabled tab");
        assert_eq!(tab.auto_resume_ssh_command.as_deref(), Some("-x -C ews@nova"));
        assert_eq!(tab.auto_resume_command.as_deref(), Some("claude --continue"));
        assert_eq!(tab.auto_resume_remembered_command.as_deref(), Some("claude --continue"));

        // Explicit enable path (default preserve_enabled = false) still turns auto-resume on.
        super::apply_tab_auto_resume_context(
            &mut tab,
            Some("/proj".into()),
            Some("-x -C ews@nova".into()),
            Some("/srv/app".into()),
            Some("claude --continue".into()),
            Some(true),
            false,
        );
        assert!(tab.auto_resume_enabled);
        assert!(tab.auto_resume_pinned);
    }

    #[test]
    fn apply_window_mesh_links_is_pairwise_symmetric_and_non_transitive() {
        let mut ws: Vec<Workspace> = ["maiSoft", "maiTerm", "maiLink", "plain"]
            .iter()
            .map(|n| Workspace::new((*n).to_string()))
            .collect();
        let (soft, term, link, plain) = (
            ws[0].id.clone(),
            ws[1].id.clone(),
            ws[2].id.clone(),
            ws[3].id.clone(),
        );
        // Simulate a dormant cross-window peer on maiSoft.
        ws[0].mesh_links.push("other-win-ws".to_string());

        // Link maiSoft with maiTerm and maiLink; plain workspaces auto-enable bridge_all.
        super::apply_window_mesh_links(&mut ws, &soft, &[term.clone(), link.clone()]).unwrap();
        assert!(ws[0].bridge_all && ws[1].bridge_all && ws[2].bridge_all);
        assert!(!ws[3].bridge_all, "unselected plain workspace stays plain");
        assert!(ws[0].is_mesh_linked_with(&ws[1]));
        assert!(ws[1].is_mesh_linked_with(&ws[0]));
        assert!(ws[0].is_mesh_linked_with(&ws[2]));
        assert!(ws[2].is_mesh_linked_with(&ws[0]));
        assert!(!ws[1].is_mesh_linked_with(&ws[2]), "links must NOT be transitive");
        assert!(ws[0].mesh_links.contains(&"other-win-ws".to_string()), "cross-window link preserved");

        // Now link maiTerm with plain while keeping maiSoft: maiSoft <-> maiLink untouched.
        super::apply_window_mesh_links(&mut ws, &term, &[soft.clone(), plain.clone()]).unwrap();
        assert!(ws[1].is_mesh_linked_with(&ws[3]));
        assert!(ws[3].bridge_all);
        assert!(ws[0].is_mesh_linked_with(&ws[2]), "unrelated link stays intact");
        assert!(!ws[0].is_mesh_linked_with(&ws[3]), "maiSoft does not inherit maiTerm's new link");

        // Unlink maiSoft from maiTerm only: maiSoft <-> maiLink and maiTerm <-> plain stay.
        super::apply_window_mesh_links(&mut ws, &soft, &[link.clone()]).unwrap();
        assert!(!ws[0].is_mesh_linked_with(&ws[1]));
        assert!(!ws[1].is_mesh_linked_with(&ws[0]));
        assert!(ws[0].is_mesh_linked_with(&ws[2]));
        assert!(ws[1].is_mesh_linked_with(&ws[3]));

        // Validation guards.
        assert!(super::apply_window_mesh_links(&mut ws, &soft, &[soft.clone()]).is_err());
        assert!(super::apply_window_mesh_links(&mut ws, &soft, &["missing".to_string()]).is_err());
        ws[3].overlord = true;
        assert!(super::apply_window_mesh_links(&mut ws, &soft, &[plain.clone()]).is_err());
    }

    #[test]
    fn tab_insert_index_places_after_anchor_and_next_to_pinned_cluster() {
        let mk = |name: &str, pinned: bool| {
            let mut t = Tab::new(name.to_string());
            t.pinned = pinned;
            t
        };

        // Unpinned anchor inserts immediately after itself; None or missing appends.
        let tabs = vec![mk("a", false), mk("b", false), mk("c", false)];
        assert_eq!(super::tab_insert_index(&tabs, Some(&tabs[0].id)), 1);
        assert_eq!(super::tab_insert_index(&tabs, Some(&tabs[2].id)), 3);
        assert_eq!(super::tab_insert_index(&tabs, None), 3);
        assert_eq!(super::tab_insert_index(&tabs, Some("missing")), 3);

        // Pinned tab sitting at the end of storage still inserts before the first unpinned tab
        // (index 0), which renders directly after the pinned cluster in TerminalTabs.
        let late_pinned = vec![mk("a", false), mk("b", false), mk("p", true)];
        assert_eq!(super::tab_insert_index(&late_pinned, Some(&late_pinned[2].id)), 0);

        // Pinned tab in the middle of storage also inserts before the first unpinned tab.
        let mid_pinned = vec![mk("a", false), mk("p", true), mk("b", false)];
        assert_eq!(super::tab_insert_index(&mid_pinned, Some(&mid_pinned[1].id)), 0);

        // Pinned tabs already clustered at the front insert at the pin boundary.
        let front_pinned = vec![mk("p1", true), mk("p2", true), mk("a", false), mk("b", false)];
        assert_eq!(super::tab_insert_index(&front_pinned, Some(&front_pinned[0].id)), 2);
        assert_eq!(super::tab_insert_index(&front_pinned, Some(&front_pinned[1].id)), 2);

        // When every tab is pinned, appends at the end (right after the pinned cluster).
        let all_pinned = vec![mk("p1", true), mk("p2", true)];
        assert_eq!(super::tab_insert_index(&all_pinned, Some(&all_pinned[0].id)), 2);
    }

    #[test]
    fn pick_active_after_delete_hands_focus_to_non_hidden_replacement() {
        let a = Tab::new("a".into());
        let rep = Tab::new("rep".into());
        let mut hidden_rep = Tab::new("svc".into());
        hidden_rep.service_id = Some("svc-1".into());
        let b = Tab::new("b".into());

        let tabs = vec![a.clone(), rep.clone(), b.clone()];
        assert_eq!(
            super::pick_active_after_delete(&tabs, 1, Some(&rep.id)),
            Some(rep.id.clone()),
            "reload hands active focus directly to its non-hidden replacement"
        );
        assert_eq!(
            super::pick_active_after_delete(&tabs, 1, None),
            Some(a.id.clone()),
            "normal close still falls back to left neighbour"
        );

        let hidden_tabs = vec![a.clone(), hidden_rep.clone(), b.clone()];
        assert_eq!(
            super::pick_active_after_delete(&hidden_tabs, 1, Some(&hidden_rep.id)),
            Some(a.id.clone()),
            "strip-hidden replacement never becomes active"
        );
    }

    #[test]
    fn pick_active_after_close_prefers_non_suspended_tabs() {
        let live_left = Tab::new("live-left".into());
        let mut susp_mid = Tab::new("susp-mid".into());
        susp_mid.suspended_at = Some("2026-12-26T16:40:00Z".into());
        let live_right = Tab::new("live-right".into());
        let mut susp_only_a = Tab::new("susp-a".into());
        susp_only_a.suspended_at = Some("2026-12-26T16:40:00Z".into());
        let mut susp_only_b = Tab::new("susp-b".into());
        susp_only_b.suspended_at = Some("2026-12-26T16:41:00Z".into());

        // Closing index 2 leaves [live_left, susp_mid, live_right]: skips susp_mid -> live_left.
        assert_eq!(
            super::pick_active_after_close(&[live_left.clone(), susp_mid.clone(), live_right.clone()], 2),
            Some(live_left.id.clone()),
        );
        // Closing index 1 leaves [susp_mid, live_right]: skips susp_mid -> live_right.
        assert_eq!(
            super::pick_active_after_close(&[susp_mid.clone(), live_right.clone()], 1),
            Some(live_right.id.clone()),
        );
        // Only suspended tabs remain: falls back to adjacent suspended tab.
        assert_eq!(
            super::pick_active_after_close(&[susp_only_a.clone(), susp_only_b.clone()], 2),
            Some(susp_only_b.id.clone()),
        );
    }
}
