//! maiTerm task commands (docs/tasks.md).
//!
//! Tasks live on the workspace, not the window — a workspace is a project. The frontend
//! `tasks` store owns its copy and persists whole lists per workspace, the same shape as
//! `set_workspace_mesh_topics`; Rust's job is integrity (canonical dedup keys, stamped
//! `updated_at`) and durability.

use crate::state::persistence::save_state;
use crate::state::workspace::TASK_NOTE_CAP;
use crate::state::{AppState, Task, Workstream};
use serde::Serialize;
use std::sync::Arc;
use tauri::State;

/// Authoritative snapshot of one workspace's task state + in-memory revision.
#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceTasksSync {
    pub workspace_id: String,
    pub tasks: Vec<Task>,
    pub workstreams: Vec<Workstream>,
    pub rev: u64,
}

/// Returned by `move_tab_to_workspace` / `move_tab_to_window` whenever tasks moved with the tab.
#[derive(Debug, Clone, Serialize)]
pub struct TabMoveTaskSync {
    pub moved_ids: Vec<String>,
    pub updated: Vec<WorkspaceTasksSync>,
}

/// Returned by `set_workspace_tasks`. When `accepted` is `false`, a Rust-side writer (tab move,
/// phone edit, Hive) bumped `task_rev` ahead of the caller's `expected_rev`; Rust did NOT
/// overwrite disk, and returns its authoritative copy so the frontend can resync.
#[derive(Debug, Clone, Serialize)]
pub struct SetWorkspaceTasksResult {
    pub accepted: bool,
    pub rev: u64,
    pub tasks: Vec<Task>,
    pub workstreams: Vec<Workstream>,
}

/// Replace one workspace's task list. Whole-list persistence: the frontend store is the
/// editing surface and sends the full vector, so ordering is simply the Vec order.
///
/// `expected_rev` guards against a stale whole-list write (from the same webview, another
/// window, or a delayed persist) clobbering a newer Rust-side mutation.
///
/// `normalized_title` is recomputed here rather than trusted from the caller, so the dedup
/// key can never drift from the title no matter which writer produced the row (human
/// panel, MCP `createTasks`, importer). Same defense-in-depth contract as
/// `MeshTopic::normalized_label`.
#[tauri::command]
pub fn set_workspace_tasks(
    window: tauri::Window,
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
    mut tasks: Vec<Task>,
    mut workstreams: Vec<Workstream>,
    expected_rev: Option<u64>,
) -> Result<SetWorkspaceTasksResult, String> {
    let label = window.label().to_string();
    for t in tasks.iter_mut() {
        t.normalized_title = Task::normalize_title(&t.title);
        // Last gate before disk. A status outside the lanes is invisible on the board
        // (lanes match by equality) and permanently unfinished to the dependency check, so
        // one bad write wedges every task blocked on it — persisted. The frontend coerces
        // too; this is the same defense-in-depth as recomputing normalized_title.
        if !matches!(
            t.status.as_str(),
            "backlog" | "todo" | "active" | "blocked" | "review" | "done" | "dropped"
        ) {
            // Unknown lands in `todo`, not `backlog`: backlog is the deliberate parking
            // lot, and silently filing live work there would hide it (docs/tasks.md §3).
            log::warn!("task {}: unknown status {:?} coerced to todo", t.id, t.status);
            t.status = "todo".to_string();
        }
        // Same last-gate-before-disk contract. The frontend trims on append, but the whole
        // list is rewritten by several writers (panel, MCP, importer, the phone), and one
        // that carries a stale over-long vector would persist it — after which every future
        // write pays for it, since the store persists whole workspace lists.
        if t.notes.len() > TASK_NOTE_CAP {
            let drop = t.notes.len() - TASK_NOTE_CAP;
            t.notes.drain(..drop);
        }
        t.settle_blocker();
        // An unknown reviewer is cleared, never an agent pass nobody asked for
        // (docs/tasks-run-order.md §6.1).
        if !matches!(t.reviewer.as_str(), "" | "human" | "agent") {
            t.reviewer.clear();
        }
        // The check flag only on a Done row (§6.5). No lane changes here: the frontend's copy
        // would never hear of them.
        t.settle_check();
    }
    for w in workstreams.iter_mut() {
        w.normalized_name = Workstream::normalize_name(&w.name);
    }
    // Drop workstreams nothing points at any more. They exist only to group tasks, so an
    // empty one is a label with no referent — and leaving them would let an agent's
    // throwaway names accumulate on the board forever.
    let (data_clone, blockers, rev) = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        let workspace = win
            .workspaces
            .iter_mut()
            .find(|w| w.id == workspace_id)
            .ok_or("Workspace not found")?;
        if expected_rev.is_some_and(|exp| exp != workspace.task_rev) {
            return Ok(SetWorkspaceTasksResult {
                accepted: false,
                rev: workspace.task_rev,
                tasks: workspace.tasks.clone(),
                workstreams: workspace.workstreams.clone(),
            });
        }
        // A Hive worker's question blocker goes to one asker (docs/hive.md §7.4): what this
        // write added or removed, diffed while the old list is still here.
        let blockers = workspace.hive.is_some().then(|| crate::hive::prompts::blocker_diff(&workspace.tasks, &tasks));
        // A workstream is kept while ANY task still points at it — including the rows parked
        // on archived tabs, which are out of `tasks` but not gone. Without that, archiving
        // the tab that owned a workstream's only rows left the label with no referent, and
        // the very next task write in that workspace deleted it for good; restoring the tab
        // then brought its rows back into "Ungrouped", with the board's rename silently
        // refusing to fix it because the workstream id no longer existed.
        workstreams.retain(|w| {
            let id = w.id.as_str();
            tasks.iter().any(|t| t.workstream_id.as_deref() == Some(id))
                || workspace.archived_tabs.iter().any(|tab| {
                    tab.archived_tasks
                        .iter()
                        .any(|t| t.workstream_id.as_deref() == Some(id))
                })
        });
        workspace.tasks = tasks;
        workspace.workstreams = workstreams;
        let rev = workspace.task_rev;
        (app_data.clone(), blockers, rev)
    };
    save_state(&data_clone)?;
    // A Hive's waiting workers launch once their dependencies' tasks are done (docs/hive.md §3.1).
    if let Some((added, removed)) = blockers {
        crate::hive::prompts::blockers_changed(state.inner().clone(), app.clone(), workspace_id.clone(), added, removed);
        crate::hive::waiters::poll_soon(state.inner().clone(), app, workspace_id);
    }
    Ok(SetWorkspaceTasksResult {
        accepted: true,
        rev,
        tasks: Vec::new(),
        workstreams: Vec::new(),
    })
}

/// Every task in this window, as `(workspace_id, tasks, workstreams, rev)` tuples in workspace
/// order. The store hydrates from this on mount; it is also what the Overlord board groups by.
#[tauri::command]
pub fn get_window_tasks(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<(String, Vec<Task>, Vec<Workstream>, u64)>, String> {
    let label = window.label().to_string();
    let app_data = state.app_data.read();
    let win = app_data.window(&label).ok_or("Window not found")?;
    Ok(win
        .workspaces
        .iter()
        .map(|w| (w.id.clone(), w.tasks.clone(), w.workstreams.clone(), w.task_rev))
        .collect())
}

/// One workspace's tasks, workstreams, and current `task_rev` — used when a whole workspace
/// arrives in a window (`move_workspace_to_window`) so the receiving window seeds only that
/// workspace without touching any other workspace's mirror or losing its `task_rev`.
#[tauri::command]
pub fn get_workspace_tasks(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
    workspace_id: String,
) -> Result<WorkspaceTasksSync, String> {
    let label = window.label().to_string();
    let app_data = state.app_data.read();
    let win = app_data.window(&label).ok_or("Window not found")?;
    let ws = win
        .workspaces
        .iter()
        .find(|w| w.id == workspace_id)
        .ok_or("Workspace not found")?;
    Ok(WorkspaceTasksSync {
        workspace_id: ws.id.clone(),
        tasks: ws.tasks.clone(),
        workstreams: ws.workstreams.clone(),
        rev: ws.task_rev,
    })
}

/// Extract every task owned by `tab_id` from `source_ws`, along with the workstreams they
/// reference. Drops source workstreams no longer referenced by any remaining or archived task
/// in `source_ws` and bumps `source_ws.task_rev` when tasks moved.
///
/// When `prune_cross_workspace_deps` is `false` (same-window move), `blocked_by` edges are
/// preserved intact because prerequisites resolve across workspaces in the same window.
/// When `true` (cross-window move, where the two windows cannot observe each other's tasks),
/// cross-boundary `blocked_by` edges are pruned on moved, remaining, and archived source tasks.
pub(crate) fn extract_tab_tasks(
    source_ws: &mut crate::state::Workspace,
    tab_id: &str,
    prune_cross_workspace_deps: bool,
) -> (Vec<Task>, Vec<Workstream>) {
    let (mut moved, mut kept): (Vec<Task>, Vec<Task>) = std::mem::take(&mut source_ws.tasks)
        .into_iter()
        .partition(|t| t.tab_id.as_deref() == Some(tab_id));
    if moved.is_empty() {
        source_ws.tasks = kept;
        return (Vec::new(), Vec::new());
    }
    if prune_cross_workspace_deps {
        let moved_ids: std::collections::HashSet<String> =
            moved.iter().map(|t| t.id.clone()).collect();
        for t in moved.iter_mut() {
            t.blocked_by.retain(|dep| moved_ids.contains(dep));
        }
        for t in kept.iter_mut() {
            t.blocked_by.retain(|dep| !moved_ids.contains(dep));
        }
        for tab in source_ws.archived_tabs.iter_mut() {
            for t in tab.archived_tasks.iter_mut() {
                t.blocked_by.retain(|dep| !moved_ids.contains(dep));
            }
        }
    }
    let used_streams: std::collections::HashSet<String> = moved
        .iter()
        .filter_map(|t| t.workstream_id.clone())
        .collect();
    let carried_streams: Vec<Workstream> = source_ws
        .workstreams
        .iter()
        .filter(|w| used_streams.contains(&w.id))
        .cloned()
        .collect();
    source_ws.tasks = kept;
    source_ws.workstreams.retain(|w| {
        let id = w.id.as_str();
        source_ws
            .tasks
            .iter()
            .any(|t| t.workstream_id.as_deref() == Some(id))
            || source_ws.archived_tabs.iter().any(|tab| {
                tab.archived_tasks
                    .iter()
                    .any(|t| t.workstream_id.as_deref() == Some(id))
            })
    });
    source_ws.task_rev = source_ws.task_rev.wrapping_add(1);
    (moved, carried_streams)
}

/// All task IDs belonging to a workspace (live + parked on its archived tabs).
pub(crate) fn workspace_task_ids(ws: &crate::state::Workspace) -> std::collections::HashSet<String> {
    ws.tasks
        .iter()
        .map(|t| t.id.clone())
        .chain(
            ws.archived_tabs
                .iter()
                .flat_map(|tab| tab.archived_tasks.iter().map(|t| t.id.clone())),
        )
        .collect()
}

/// For a workspace leaving its window (`move_workspace_to_window`), drop any `blocked_by` edges
/// pointing outside `internal_ids` (tasks staying in the old window that this workspace can no
/// longer observe), on both live and archived tasks. Bumps `ws.task_rev` if live tasks changed.
pub(crate) fn prune_workspace_external_blocked_by(
    ws: &mut crate::state::Workspace,
    internal_ids: &std::collections::HashSet<String>,
) {
    let mut live_changed = false;
    for t in ws.tasks.iter_mut() {
        let before = t.blocked_by.len();
        t.blocked_by.retain(|dep| internal_ids.contains(dep));
        if t.blocked_by.len() != before {
            live_changed = true;
        }
    }
    for tab in ws.archived_tabs.iter_mut() {
        for t in tab.archived_tasks.iter_mut() {
            t.blocked_by.retain(|dep| internal_ids.contains(dep));
        }
    }
    if live_changed {
        ws.task_rev = ws.task_rev.wrapping_add(1);
    }
}

/// For a cross-window move or workspace deletion, prune `moved_ids` from `blocked_by` across any
/// OTHER workspace in the source window (live and archived tasks) that held a cross-workspace
/// link to a task that just left the window or was deleted. Returns sync snapshots for every
/// workspace whose live tasks changed.
pub(crate) fn prune_window_blocked_by(
    win: &mut crate::state::WindowData,
    moved_ids: &std::collections::HashSet<String>,
    skip_workspace_id: &str,
) -> Vec<WorkspaceTasksSync> {
    if moved_ids.is_empty() {
        return Vec::new();
    }
    let mut updated = Vec::new();
    for ws in win.workspaces.iter_mut() {
        if ws.id == skip_workspace_id {
            continue;
        }
        let mut live_changed = false;
        for t in ws.tasks.iter_mut() {
            let before = t.blocked_by.len();
            t.blocked_by.retain(|dep| !moved_ids.contains(dep));
            if t.blocked_by.len() != before {
                live_changed = true;
            }
        }
        for tab in ws.archived_tabs.iter_mut() {
            for t in tab.archived_tasks.iter_mut() {
                t.blocked_by.retain(|dep| !moved_ids.contains(dep));
            }
        }
        if live_changed {
            ws.task_rev = ws.task_rev.wrapping_add(1);
            updated.push(WorkspaceTasksSync {
                workspace_id: ws.id.clone(),
                tasks: ws.tasks.clone(),
                workstreams: ws.workstreams.clone(),
                rev: ws.task_rev,
            });
        }
    }
    updated
}

/// Merge `moved` tasks and their `carried_streams` into `target_ws`, reusing existing
/// workstreams in `target_ws` with the same normalized name (or inserting a copy, with a
/// deterministic suffix if an unrelated workstream already holds that ID). Bumps
/// `target_ws.task_rev` when tasks were ingested.
pub(crate) fn ingest_tab_tasks(
    target_ws: &mut crate::state::Workspace,
    mut moved: Vec<Task>,
    carried_streams: Vec<Workstream>,
) {
    if moved.is_empty() {
        return;
    }
    let mut id_remap: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for mut stream in carried_streams {
        let old_id = stream.id.clone();
        let norm = Workstream::normalize_name(&stream.name);
        if let Some(existing) = target_ws
            .workstreams
            .iter()
            .find(|w| Workstream::normalize_name(&w.name) == norm)
        {
            id_remap.insert(old_id, existing.id.clone());
        } else {
            let mut next_id = old_id.clone();
            while target_ws.workstreams.iter().any(|w| w.id == next_id) {
                next_id.push_str("-moved");
            }
            stream.id = next_id.clone();
            stream.normalized_name = norm;
            target_ws.workstreams.push(stream);
            id_remap.insert(old_id, next_id);
        }
    }
    let existing_task_ids: std::collections::HashSet<String> =
        target_ws.tasks.iter().map(|t| t.id.clone()).collect();
    for t in moved.iter_mut() {
        if let Some(ws_id) = t.workstream_id.as_ref() {
            t.workstream_id = id_remap.get(ws_id).cloned();
        }
    }
    target_ws
        .tasks
        .extend(moved.into_iter().filter(|t| !existing_task_ids.contains(&t.id)));
    target_ws.task_rev = target_ws.task_rev.wrapping_add(1);
}

/// Retarget unmet `when_task_done` follow-ups that pointed at `moved_task_ids` in
/// `source_workspace_id` so their `due.workspace_id` follows the tasks to `target_workspace_id`.
/// Scans live and archived tabs across every window:
/// - same-window watchers (including the moved tab) keep tracking the moved tasks;
/// - a tab moved to another window keeps tracking its own moved tasks in the target window;
/// - watchers left behind in the source window after a cross-window move see `target_workspace_id`
///   absent from their window and truthfully fire "the workspace it was in was closed, or moved
///   to another window" instead of falsely reporting "the task was deleted".
pub(crate) fn retarget_task_follow_ups(
    app_data: &mut crate::state::AppData,
    moved_task_ids: &std::collections::HashSet<String>,
    source_workspace_id: &str,
    target_workspace_id: &str,
) {
    if moved_task_ids.is_empty() || source_workspace_id == target_workspace_id {
        return;
    }
    for win in app_data.windows.iter_mut() {
        for ws in win.workspaces.iter_mut() {
            let retarget_tab = |tab: &mut crate::state::Tab| {
                for f in tab.follow_ups.iter_mut() {
                    if f.due.kind == "task_done"
                        && f.due.met_at.is_none()
                        && f.due.workspace_id.as_deref() == Some(source_workspace_id)
                        && f.due
                            .task_id
                            .as_deref()
                            .is_some_and(|id| moved_task_ids.contains(id))
                    {
                        f.due.workspace_id = Some(target_workspace_id.to_string());
                    }
                }
            };
            for pane in ws.panes.iter_mut() {
                for tab in pane.tabs.iter_mut() {
                    retarget_tab(tab);
                }
            }
            for tab in ws.archived_tabs.iter_mut() {
                retarget_tab(tab);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::workspace::{FollowUp, FollowUpDue};
    use crate::state::{AppData, Tab, WindowData, Workspace};

    fn mk_task(id: &str, tab_id: Option<&str>, workstream_id: Option<&str>, blocked_by: &[&str]) -> Task {
        Task {
            id: id.to_string(),
            title: id.to_string(),
            normalized_title: Task::normalize_title(id),
            detail: None,
            status: "active".to_string(),
            origin: "agent".to_string(),
            tab_id: tab_id.map(str::to_string),
            workstream_id: workstream_id.map(str::to_string),
            blocker: None,
            blocked_by: blocked_by.iter().map(|s| s.to_string()).collect(),
            notes: Vec::new(),
            reviewer: String::new(),
            awaiting_check: false,
            review_rounds: 0,
            created_at: "2026-12-08T00:00:00Z".to_string(),
            updated_at: "2026-12-08T00:00:00Z".to_string(),
        }
    }

    fn mk_stream(id: &str, name: &str) -> Workstream {
        Workstream {
            id: id.to_string(),
            name: name.to_string(),
            normalized_name: Workstream::normalize_name(name),
            created_at: "2026-12-08T00:00:00Z".to_string(),
            updated_at: "2026-12-08T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn extract_and_ingest_carries_tasks_remaps_workstreams_and_prunes_deps() {
        let mut src = Workspace::new("Source".to_string());
        let mut dst = Workspace::new("Target".to_string());

        // Source has 3 workstreams:
        // - s-only: only used by moved tab -> dropped from src, copied to dst
        // - s-shared: used by moved tab + another tab -> kept in src, merged into dst's matching stream
        // - s-archived: only used by moved tab + an archived tab -> kept in src, copied to dst
        src.workstreams = vec![
            mk_stream("s-only", "Auth flow"),
            mk_stream("s-shared", "Bug Fixes"),
            mk_stream("s-archived", "Legacy"),
        ];
        let mut archived = Tab::new("Old".to_string());
        archived.archived_tasks = vec![mk_task("arch1", Some("old-tab"), Some("s-archived"), &["t1", "t-stay"])];
        src.archived_tabs.push(archived);

        // Target already has a "bug fixes" workstream under a different ID, plus a colliding ID
        // with a different name to exercise the deterministic suffix path.
        dst.workstreams = vec![
            mk_stream("dst-bugs", "bug fixes"),
            mk_stream("s-only", "Unrelated stream"),
        ];

        src.tasks = vec![
            mk_task("t1", Some("tab-move"), Some("s-only"), &[]),
            mk_task("t2", Some("tab-move"), Some("s-shared"), &["t1", "t-stay"]),
            mk_task("t3", Some("tab-move"), Some("s-archived"), &[]),
            mk_task("t-stay", Some("tab-stay"), Some("s-shared"), &["t1"]),
        ];

        let (moved, streams) = extract_tab_tasks(&mut src, "tab-move", true);
        ingest_tab_tasks(&mut dst, moved, streams);

        assert_eq!(src.task_rev, 1);
        assert_eq!(dst.task_rev, 1);

        // Source keeps only t-stay, with cross-window dep on t1 pruned.
        assert_eq!(src.tasks.len(), 1);
        assert_eq!(src.tasks[0].id, "t-stay");
        assert!(src.tasks[0].blocked_by.is_empty());
        // Source drops s-only, keeps s-shared (still used by t-stay) and s-archived (used by archived tab).
        let src_stream_ids: Vec<&str> = src.workstreams.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(src_stream_ids, vec!["s-shared", "s-archived"]);
        // Archived task drops moved dep t1 but preserves dep on t-stay in source.
        assert_eq!(src.archived_tabs[0].archived_tasks[0].blocked_by, vec!["t-stay".to_string()]);

        // Target receives t1, t2, t3; internal dep t2 -> t1 survives, cross-window dep t2 -> t-stay dropped.
        let dst_ids: Vec<&str> = dst.tasks.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(dst_ids, vec!["t1", "t2", "t3"]);
        assert_eq!(dst.tasks[1].blocked_by, vec!["t1".to_string()]);

        // Workstream remapping:
        // - s-only collided with dst's unrelated "s-only" -> got deterministic "s-only-moved"
        // - s-shared matched dst's "bug fixes" by normalized name -> remapped to "dst-bugs"
        // - s-archived had no collision -> kept "s-archived"
        assert_eq!(dst.tasks[0].workstream_id.as_deref(), Some("s-only-moved"));
        assert_eq!(dst.tasks[1].workstream_id.as_deref(), Some("dst-bugs"));
        assert_eq!(dst.tasks[2].workstream_id.as_deref(), Some("s-archived"));
        assert!(dst.workstreams.iter().any(|w| w.id == "s-only-moved" && w.name == "Auth flow"));
        assert!(dst.workstreams.iter().any(|w| w.id == "s-archived" && w.name == "Legacy"));
        assert_eq!(dst.workstreams.iter().filter(|w| w.normalized_name == "bug fixes").count(), 1);
    }

    #[test]
    fn same_window_extract_preserves_cross_workspace_blocked_by_edges() {
        let mut src = Workspace::new("Source".to_string());
        let mut dst = Workspace::new("Target".to_string());
        let mut archived = Tab::new("Old".to_string());
        archived.archived_tasks = vec![mk_task("arch1", Some("old-tab"), None, &["t1"])];
        src.archived_tabs.push(archived);
        src.tasks = vec![
            mk_task("t1", Some("tab-move"), None, &["t-stay"]),
            mk_task("t-stay", Some("tab-stay"), None, &["t1"]),
        ];

        let (moved, streams) = extract_tab_tasks(&mut src, "tab-move", false);
        ingest_tab_tasks(&mut dst, moved, streams);

        assert_eq!(src.tasks[0].blocked_by, vec!["t1".to_string()]);
        assert_eq!(src.archived_tabs[0].archived_tasks[0].blocked_by, vec!["t1".to_string()]);
        assert_eq!(dst.tasks[0].blocked_by, vec!["t-stay".to_string()]);
        assert_eq!(src.task_rev, 1);
        assert_eq!(dst.task_rev, 1);
    }

    #[test]
    fn cross_window_prune_window_blocked_by_cleans_other_workspaces_in_source_window() {
        let src = Workspace::new("Source".to_string());
        let src_id = src.id.clone();
        let mut other = Workspace::new("Other".to_string());
        other.tasks = vec![mk_task("o1", Some("other-tab"), None, &["t1", "o-stay"])];
        let mut win = WindowData::new("main".to_string());
        win.workspaces = vec![src, other];

        let moved_ids: std::collections::HashSet<String> = ["t1".to_string()].into_iter().collect();
        let updated = prune_window_blocked_by(&mut win, &moved_ids, &src_id);

        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].rev, 1);
        assert_eq!(updated[0].tasks[0].blocked_by, vec!["o-stay".to_string()]);
        assert_eq!(win.workspaces[1].task_rev, 1);
    }

    #[test]
    fn workspace_move_prunes_external_and_source_window_blocked_by_edges() {
        let mut departing = Workspace::new("Departing".to_string());
        departing.tasks = vec![
            mk_task("d-live", Some("tab-d"), None, &["s-live", "d-arch"]),
        ];
        let mut d_arch = Tab::new("ArchD".to_string());
        d_arch.archived_tasks = vec![mk_task("d-arch", Some("arch-d"), None, &["s-live", "d-live"])];
        departing.archived_tabs = vec![d_arch];

        let mut staying = Workspace::new("Staying".to_string());
        staying.tasks = vec![mk_task("s-live", Some("tab-s"), None, &["d-live", "d-arch", "s-keep"])];
        let mut s_arch = Tab::new("ArchS".to_string());
        s_arch.archived_tasks = vec![mk_task("s-arch", Some("arch-s"), None, &["d-live", "s-keep"])];
        staying.archived_tabs = vec![s_arch];

        let mut win = WindowData::new("main".to_string());
        win.workspaces = vec![staying];

        let ws_ids = workspace_task_ids(&departing);
        prune_workspace_external_blocked_by(&mut departing, &ws_ids);
        let updated = prune_window_blocked_by(&mut win, &ws_ids, "");

        // Departing workspace keeps internal live+archived links, drops links to staying window.
        assert_eq!(departing.tasks[0].blocked_by, vec!["d-arch".to_string()]);
        assert_eq!(departing.archived_tabs[0].archived_tasks[0].blocked_by, vec!["d-live".to_string()]);
        assert_eq!(departing.task_rev, 1);

        // Staying workspace drops links to departing live+archived tasks, keeps internal links.
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].rev, 1);
        assert_eq!(updated[0].tasks[0].blocked_by, vec!["s-keep".to_string()]);
        assert_eq!(win.workspaces[0].archived_tabs[0].archived_tasks[0].blocked_by, vec!["s-keep".to_string()]);
    }

    #[test]
    fn retarget_task_follow_ups_updates_unmet_watchers_across_windows() {
        let mk_follow_up = |id: &str, ws_id: &str, task_id: &str, met: bool| FollowUp {
            id: id.to_string(),
            text: "check".to_string(),
            due: FollowUpDue {
                kind: "task_done".to_string(),
                workspace_id: Some(ws_id.to_string()),
                task_id: Some(task_id.to_string()),
                met_at: met.then(|| "2026-12-08T00:00:00Z".to_string()),
                ..Default::default()
            },
            author: "agent".to_string(),
            created_at: "2026-12-08T00:00:00Z".to_string(),
            expires_at: None,
        };

        let mut src_ws = Workspace::new("Source".to_string());
        let src_id = src_ws.id.clone();
        let mut watcher_live = Tab::new("Watcher".to_string());
        watcher_live.follow_ups = vec![
            mk_follow_up("f-unmet-moved", &src_id, "t1", false),
            mk_follow_up("f-met-moved", &src_id, "t1", true),
            mk_follow_up("f-unmet-stay", &src_id, "t-stay", false),
        ];
        src_ws.panes[0].tabs.push(watcher_live);
        let mut watcher_arch = Tab::new("Archived".to_string());
        watcher_arch.follow_ups = vec![mk_follow_up("f-arch", &src_id, "t1", false)];
        src_ws.archived_tabs.push(watcher_arch);

        let mut dst_ws = Workspace::new("Target".to_string());
        let dst_id = dst_ws.id.clone();
        let mut moved_tab = Tab::new("Moved".to_string());
        moved_tab.follow_ups = vec![mk_follow_up("f-self", &src_id, "t1", false)];
        dst_ws.panes[0].tabs.push(moved_tab);

        let mut win1 = WindowData::new("main".to_string());
        win1.workspaces = vec![src_ws];
        let mut win2 = WindowData::new("win-2".to_string());
        win2.workspaces = vec![dst_ws];
        let mut app_data = AppData {
            windows: vec![win1, win2],
            ..Default::default()
        };

        let moved_ids: std::collections::HashSet<String> = ["t1".to_string()].into_iter().collect();
        retarget_task_follow_ups(&mut app_data, &moved_ids, &src_id, &dst_id);

        let live_f = &app_data.windows[0].workspaces[0].panes[0].tabs.last().unwrap().follow_ups;
        assert_eq!(live_f[0].due.workspace_id.as_deref(), Some(dst_id.as_str()));
        assert_eq!(live_f[1].due.workspace_id.as_deref(), Some(src_id.as_str()));
        assert_eq!(live_f[2].due.workspace_id.as_deref(), Some(src_id.as_str()));
        let arch_f = &app_data.windows[0].workspaces[0].archived_tabs[0].follow_ups;
        assert_eq!(arch_f[0].due.workspace_id.as_deref(), Some(dst_id.as_str()));
        let moved_f = &app_data.windows[1].workspaces[0].panes[0].tabs.last().unwrap().follow_ups;
        assert_eq!(moved_f[0].due.workspace_id.as_deref(), Some(dst_id.as_str()));
    }
}
