//! maiTerm task commands (docs/tasks.md).
//!
//! Tasks live on the workspace, not the window — a workspace is a project. The frontend
//! `tasks` store owns its copy and persists whole lists per workspace, the same shape as
//! `set_workspace_mesh_topics`; Rust's job is integrity (canonical dedup keys, stamped
//! `updated_at`) and durability.

use crate::state::persistence::save_state;
use crate::state::workspace::TASK_NOTE_CAP;
use crate::state::{AppState, Task, Workstream};
use std::sync::Arc;
use tauri::State;

/// Replace one workspace's task list. Whole-list persistence: the frontend store is the
/// editing surface and sends the full vector, so ordering is simply the Vec order.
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
) -> Result<(), String> {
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
    let (data_clone, blockers) = {
        let mut app_data = state.app_data.write();
        let win = app_data.window_mut(&label).ok_or("Window not found")?;
        let workspace = win
            .workspaces
            .iter_mut()
            .find(|w| w.id == workspace_id)
            .ok_or("Workspace not found")?;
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
        (app_data.clone(), blockers)
    };
    save_state(&data_clone)?;
    // A Hive's waiting workers launch once their dependencies' tasks are done (docs/hive.md §3.1).
    if let Some((added, removed)) = blockers {
        crate::hive::prompts::blockers_changed(state.inner().clone(), app.clone(), workspace_id.clone(), added, removed);
        crate::hive::waiters::poll_soon(state.inner().clone(), app, workspace_id);
    }
    Ok(())
}

/// Every task in this window, as `(workspace_id, tasks)` pairs in workspace order. The
/// store hydrates from this on mount; it is also what the Overlord board groups by.
#[tauri::command]
pub fn get_window_tasks(
    window: tauri::Window,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<(String, Vec<Task>, Vec<Workstream>)>, String> {
    let label = window.label().to_string();
    let app_data = state.app_data.read();
    let win = app_data.window(&label).ok_or("Window not found")?;
    Ok(win
        .workspaces
        .iter()
        .map(|w| (w.id.clone(), w.tasks.clone(), w.workstreams.clone()))
        .collect())
}

/// Extract every task owned by `tab_id` from `source_ws`, along with the workstreams they
/// reference. Strips moved task IDs from remaining tasks' `blocked_by`, strips non-moved IDs
/// from moved tasks' `blocked_by`, and drops source workstreams no longer referenced by any
/// remaining or archived task in `source_ws`.
pub(crate) fn extract_tab_tasks(
    source_ws: &mut crate::state::Workspace,
    tab_id: &str,
) -> (Vec<Task>, Vec<Workstream>) {
    let (mut moved, mut kept): (Vec<Task>, Vec<Task>) = std::mem::take(&mut source_ws.tasks)
        .into_iter()
        .partition(|t| t.tab_id.as_deref() == Some(tab_id));
    if moved.is_empty() {
        source_ws.tasks = kept;
        return (Vec::new(), Vec::new());
    }
    let moved_ids: std::collections::HashSet<String> =
        moved.iter().map(|t| t.id.clone()).collect();
    for t in moved.iter_mut() {
        t.blocked_by.retain(|dep| moved_ids.contains(dep));
    }
    for t in kept.iter_mut() {
        t.blocked_by.retain(|dep| !moved_ids.contains(dep));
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
    (moved, carried_streams)
}

/// Merge `moved` tasks and their `carried_streams` into `target_ws`, reusing existing
/// workstreams in `target_ws` with the same normalized name (or inserting a copy, with a
/// deterministic suffix if an unrelated workstream already holds that ID).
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Tab, Workspace};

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
        archived.archived_tasks = vec![mk_task("arch1", Some("old-tab"), Some("s-archived"), &[])];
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

        let (moved, streams) = extract_tab_tasks(&mut src, "tab-move");
        ingest_tab_tasks(&mut dst, moved, streams);

        // Source keeps only t-stay, with cross-workspace dep on t1 pruned.
        assert_eq!(src.tasks.len(), 1);
        assert_eq!(src.tasks[0].id, "t-stay");
        assert!(src.tasks[0].blocked_by.is_empty());
        // Source drops s-only, keeps s-shared (still used by t-stay) and s-archived (used by archived tab).
        let src_stream_ids: Vec<&str> = src.workstreams.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(src_stream_ids, vec!["s-shared", "s-archived"]);

        // Target receives t1, t2, t3; internal dep t2 -> t1 survives, cross-ws dep t2 -> t-stay dropped.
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
}
