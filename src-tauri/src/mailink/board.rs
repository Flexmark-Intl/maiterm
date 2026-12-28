//! maiTerm tasks (docs/tasks.md) as the phone sees them.
//!
//! This REPLACED the Claude session task board on the wire (mailink-protocol v0.5). That board
//! (`~/.claude/tasks/<sid>/`) is demoted to an importer input in docs/tasks.md — maiTerm's own
//! `Workspace.tasks` is the source of truth, and for a Claude tab with the importer running the
//! two carried the same work through two pipes, so serving both would have shown it twice and
//! left the phone to guess which to trust.
//!
//! Read straight from Rust state: the frontend `tasks` store owns the editing surface and
//! persists whole lists per workspace (`set_workspace_tasks`), so what is here is at most one
//! persist behind the board. Phone WRITES land in Rust too, but must emit to that store or its
//! next whole-list persist clobbers them (see the task write handlers in mod.rs).
//!
//! Every field is always present and absence is a stated `null` — the contract rule from
//! mailink-protocol v0.4 (a consumer that never receives a field concludes something).
//!
//! **Designation is a gate here too.** "Make unavailable in maiLink" is documented as a real
//! gate, not a visibility toggle (protocol §7), and a task title or detail is exactly the kind
//! of content it exists to keep off the phone. So `board()` shows a workspace only if it has a
//! designated tab, omits rows assigned to a non-designated tab, and resolves tab names only for
//! designated tabs. `tasks_for_tab` does not re-check — its callers already do (chat_detail
//! after `is_designated`, the streamer over `designated_tabs`).

use crate::state::persistence::save_state;
use crate::state::workspace::{AppData, Task, WindowData, Workspace, Workstream};
use crate::state::AppState;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

/// The lanes a task may be in. `dropped` is retracted work — filed by mistake, superseded,
/// or decided against (docs/tasks.md §3). It is a lane and not a delete so the row stays
/// reachable and a human can drag it back out; it does NOT satisfy a dependent, so nothing
/// unblocks by being dropped.
const LANES: [&str; 7] = [
    "backlog", "todo", "active", "blocked", "review", "done", "dropped",
];

/// `YYYY-MM-DDTHH:MM:SS.mmmZ` from the wall clock — the same shape `new Date().toISOString()`
/// stamps on rows the frontend writes, so `createdAt`/`updatedAt` sort together whoever wrote
/// them. Hand-rolled (civil-from-days) rather than pulling in chrono for one format.
pub(crate) fn iso_now() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let (days, rem) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    let (h, m, s, milli) = (rem / 3_600_000, rem / 60_000 % 60, rem / 1000 % 60, rem % 1000);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}.{milli:03}Z")
}

/// Task ids parked on this WINDOW's archived tabs. Window-wide, not per workspace, because that
/// is the desktop's set (`workspacesStore.parkedTaskIds` unions `archived_tasks` across every
/// workspace in the window) and `effective_status` must agree with it — a cross-workspace
/// `blocked_by` id is not something any UI writes, but `updateTasks` accepts one unvalidated.
fn parked_ids(win: &WindowData) -> HashSet<&str> {
    win.workspaces
        .iter()
        .flat_map(|ws| ws.archived_tabs.iter())
        .flat_map(|tab| tab.archived_tasks.iter().map(|t| t.id.as_str()))
        .collect()
}

/// The status the desktop DISPLAYS, which is not always the one it stores. Mirror of
/// `effectiveStatus` in src/lib/tasks/model.ts — change the two together:
///
/// An unfinished task with an unmet dependency renders as `blocked` whatever its stored lane
/// says, so a dependency chain is visible without anyone restating it. A `blocked_by` id that
/// resolves to nothing is treated as MET (a deleted prerequisite must not wedge its dependents
/// forever) — unless it is parked on an archived tab, which is not deleted, only off the list,
/// and treating that as met silently unblocked every dependent the moment a tab was archived.
/// `all` is every live task in the WINDOW (across workspaces), matching desktop
/// `tasksStore.allInWindow`, so moving a tab to another workspace in the same window keeps its
/// cross-workspace `blocked_by` edges live rather than prematurely unblocking downstream work.
///
/// This crosses the wire as its own field because the phone cannot derive it: it would need
/// the window's whole list AND the parked set, and it receives neither with a tab's rows.
/// Serving only the stored status made a task the desktop shows as blocked arrive as `todo`.
fn window_tasks<'a>(win: &'a WindowData) -> HashMap<&'a str, &'a Task> {
    win.workspaces
        .iter()
        .flat_map(|ws| ws.tasks.iter())
        .map(|t| (t.id.as_str(), t))
        .collect()
}

fn effective_status<'a>(t: &'a Task, all: &HashMap<&str, &Task>, parked: &HashSet<&str>) -> &'a str {
    // Retired rows short-circuit, `dropped` as well as `done`: a lane is derived for work
    // that is still going to happen. Without this, a retracted task holding an unfinished
    // prerequisite rendered as BLOCKED — the one lane meaning the opposite of retired.
    if t.status == "done" || t.status == "dropped" {
        return &t.status;
    }
    let unmet = t.blocked_by.iter().any(|id| match all.get(id.as_str()) {
        Some(dep) => dep.status != "done",
        None => parked.contains(id.as_str()),
    });
    if unmet {
        "blocked"
    } else {
        &t.status
    }
}

/// One task row for the phone. `tab_title`/`workstream` are the display names the ids resolve
/// to on THIS desktop right now — a tab id is not durable across a reload
/// (docs/tasks.md), so the phone must never key anything on `tabId` alone. `status` is the
/// STORED lane (what a phone edit writes back); `effectiveStatus` is what to RENDER.
///
/// Agent-written text (notes, the blocker) goes out through `name_task_ids`, so a task the agent
/// named by its id reaches the phone by its title.
fn task_view(
    t: &Task,
    ws: &Workspace,
    data: &AppData,
    titles: &HashMap<&str, &str>,
    effective: &str,
    tab_title: Option<&str>,
    workstream: Option<&str>,
) -> Value {
    let named = |s: &str| name_task_ids(s, &ws.tasks);
    // Where Run runs: the tab the command is FOR (docs/tasks.md §3.1.3), else the carrier. Its
    // name only when that tab is designated, like every tab name the phone sees.
    let run_in = t.blocker.as_ref().and_then(|b| b.run_in.as_deref());
    let run_tab = run_in.or(t.tab_id.as_deref());
    let claude = run_tab.is_some_and(|id| tab_is_claude(data, id));
    let run_in_title = run_in.and_then(|id| titles.get(id).copied());
    json!({
        "id": t.id,
        "title": t.title,
        "detail": t.detail,
        "status": t.status,
        "effectiveStatus": effective,
        "tabId": t.tab_id,
        "tabTitle": tab_title,
        "blockedBy": t.blocked_by,
        "origin": t.origin,
        "createdAt": t.created_at,
        "updatedAt": t.updated_at,
        "workstreamId": t.workstream_id,
        "workstream": workstream,
        // Progress log, oldest first. `detail` is the spec; this is what happened. Always
        // an array — `[]` rather than absent — per the v0.4 stated-absence rule.
        "notes": t.notes.iter().map(|n| json!({ "at": n.at, "text": named(&n.text), "by": n.by })).collect::<Vec<_>>(),
        // v0.13: what a Blocked task is waiting for (docs/tasks.md §3.1). Explicit `null` when
        // there is none, per the stated-absence rule. Only ever present while `status` is
        // "blocked" (`Task::settle_blocker`). `decision` and `action` are the human's to
        // answer, through `POST /tasks/{id}/answer` with `askedAt` as the stale guard.
        "blocker": t.blocker.as_ref().map(|b| blocker_view(b, &named, claude, run_in_title)),
        // v0.32: who reviews it once it is in review. Since v0.35 a row in review is always
        // the agent's ("agent"); "" or "human" may still appear on rows in other lanes.
        "reviewer": t.reviewer,
        // v0.35: Done, and the agent asked the human to look at it ("Check it",
        // docs/tasks-run-order.md §6.5). Answered with `POST /tasks/{id}/check`. Always stated.
        "awaitingCheck": t.awaiting_check,
    })
}

/// The tab (in any window: a `run_in` peer may sit on a linked mesh or a bridge elsewhere) runs
/// Claude: where a blocker's `! …` command would run (`run_place`).
fn tab_is_claude(data: &AppData, tab_id: &str) -> bool {
    data.windows
        .iter()
        .flat_map(|w| &w.workspaces)
        .flat_map(|ws| &ws.panes)
        .flat_map(|p| &p.tabs)
        .any(|tab| tab.id == tab_id && tab.runtime == Some(crate::state::AgentRuntime::Claude))
}

/// Where an action blocker's Run button runs its command (docs/tasks.md §3.1.2). Mirror of
/// `runPlace` in src/lib/tasks/model.ts — change the two together.
///
/// `! …` is the agent asking for a line in ITS session: typed into a Claude tab, Claude runs it in
/// shell mode where the agent runs (its ssh host too) and sees the output (tested on Claude Code
/// 2.1.319: a pasted `! …` enters shell mode). Anything else, or a `!` line for another runtime or
/// over several lines, gets a new terminal tab beside the agent, where it can prompt for a
/// password. Agents often leave the `!` off a command that needs no terminal; a tab runs that
/// too. `None`: nothing to run.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RunPlace {
    Agent,
    Tab,
}

pub(crate) fn run_place(command: &str, carrier_is_claude: bool) -> Option<(RunPlace, String)> {
    let c = command.trim();
    let (bang, line) = match c.strip_prefix('!') {
        Some(rest) => (true, rest.trim()),
        None => (false, c),
    };
    if line.is_empty() {
        return None;
    }
    let place = if bang && carrier_is_claude && !line.contains('\n') { RunPlace::Agent } else { RunPlace::Tab };
    Some((place, line.to_string()))
}

/// v0.26: a pick-several decision goes out with `pick: "many"` and its choices in `picks`, and
/// `options` EMPTY. An older phone doesn't know `pick`, and would offer the options as single
/// taps: one tap would answer "do only this one" to a question that asked which of several to do.
/// With `options` empty it offers a free-text answer instead, and `context` carries the choices
/// as a list so it can still be answered in words. A 0.26 phone renders `pickContext` (the
/// agent's own context) and `picks` as checkboxes, and answers with `options: [i, …]`.
fn blocker_view(b: &crate::state::workspace::TaskBlocker, named: &dyn Fn(&str) -> String, claude: bool, run_in_title: Option<&str>) -> Value {
    // v0.37: an option's file, as the `FileAsset` it was copied into (decision_files.rs), and
    // where its shared moment starts. One manifest read per question that has files; none
    // for the rest (`by_ids` returns at once on an empty set).
    let files = super::assets::by_ids(&b.asset_ids().collect());
    let options: Vec<Value> = b
        .options
        .iter()
        .map(|o| {
            let mut v = json!({
                "label": named(&o.label),
                "detail": o.detail.as_deref().map(named),
                "recommended": o.recommended,
            });
            if let Some(f) = &o.file {
                if let Some(asset) = f.asset_id.as_ref().and_then(|id| files.get(id)) {
                    v["asset"] = json!(asset);
                    if let Some(s) = f.start_at {
                        v["startAt"] = json!(s);
                    }
                }
            }
            v
        })
        .collect();
    let context = b.context.as_deref().map(named);
    let many = b.picks_many();
    json!({
        "kind": b.kind,
        "question": named(&b.question),
        "context": if many { Some(pick_many_fallback(context.as_deref(), b, named)) } else { context.clone() },
        "options": if many { Vec::new() } else { options.clone() },
        "pick": if many { "many" } else { "one" },
        "picks": if many { options } else { Vec::new() },
        "pickContext": if many { context } else { None },
        "command": b.command,
        // v0.27: where `POST /tasks/{id}/run` runs `command` — "agent" (typed into the agent's
        // tab as a shell-mode line; the question closes) or "tab" (a new terminal tab beside the
        // agent on the desktop; the question stays open for "I've done it"). null: no Run.
        "run": if b.kind == "action" { b.command.as_deref().and_then(|c| run_place(c, claude)).map(|(p, _)| if p == RunPlace::Agent { "agent" } else { "tab" }) } else { None },
        // v0.28: the command is FOR another agent's tab (docs/tasks.md §3.1.3): `run` above is
        // about that tab, and "agent" means typed into THAT agent, whose output closes the
        // question. `tabTitle` is null when that tab isn't one the phone may see. null: the
        // command is for the asking agent's own tab, as before.
        "runIn": b.run_in.as_deref().map(|id| json!({ "tabId": id, "tabTitle": run_in_title })),
        "askedAt": b.asked_at,
        "askedBy": b.asked_by,
    })
}

/// What an older phone shows for a pick-several question: the agent's context, then the choices
/// as a list it can answer in words.
fn pick_many_fallback(context: Option<&str>, b: &crate::state::workspace::TaskBlocker, named: &dyn Fn(&str) -> String) -> String {
    let mut s = context.map(|c| format!("{c}\n\n")).unwrap_or_default();
    s.push_str("Choose any of these, and answer with which to do:\n");
    for o in &b.options {
        s.push_str(&format!("\n- **{}**", named(&o.label)));
        if let Some(d) = &o.detail {
            s.push_str(&format!(" — {}", named(d)));
        }
        if o.recommended {
            s.push_str(" (recommended)");
        }
    }
    s
}

/// `text` with every task of `tasks` it names by id (or a 6+ character prefix of one) replaced
/// by the task's title in quotes. The human never sees task ids, yet agents write them
/// ("actions wait on board c8197575"). Mirrors `taskTextParts` in tasks/model.ts, which does
/// the same on the desktop.
fn name_task_ids(text: &str, tasks: &[Task]) -> String {
    let is_token = |c: char| c.is_ascii_hexdigit() || c == '-';
    // ASCII only, as the desktop's `\w` is: "éc8197575" must read the same on both.
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(|c: char| c.is_ascii_hexdigit()) {
        let (before, from) = rest.split_at(start);
        out.push_str(before);
        // A token stands alone: not the tail of a longer word, nor followed by more of one.
        let len = from.find(|c: char| !is_token(c)).unwrap_or(from.len());
        let (token, after) = from.split_at(len);
        let bounded = !out.chars().next_back().is_some_and(is_word) && !after.chars().next().is_some_and(is_word);
        // Compared in place: this runs over every note of every task each 400 ms WS tick, and a
        // lowercased copy of each id per token was most of what the tick's key pass cost.
        let names = |t: &&Task| t.id.get(..token.len()).is_some_and(|p| p.eq_ignore_ascii_case(token));
        let task = (bounded && (6..=36).contains(&token.len()))
            .then(|| tasks.iter().find(names))
            .flatten();
        match task {
            Some(t) => {
                out.push('“');
                out.push_str(&t.title);
                out.push('”');
            }
            None => out.push_str(token),
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Whether a task is waiting on the human: a `decision` or `action` blocker. `external` waits
/// on something outside maiTerm and is not the human's to answer.
fn asks_human(t: &Task) -> bool {
    t.status == "blocked" && t.blocker.as_ref().is_some_and(|b| b.kind == "decision" || b.kind == "action")
}

/// Per designated tab, how many of its tasks are waiting on the human (v0.13 `asks` on a chat
/// row). A tab can be busy with other work while a question on one of its tasks waits, so this
/// is a separate fact from the tab's prompt, and the phone pins a chat with `asks > 0` in
/// "Needs you" the way it pins an open prompt.
pub(crate) fn asks_by_tab(app: &AppState) -> HashMap<String, usize> {
    ask_keys_by_tab(app).into_iter().map(|(tab, keys)| (tab, keys.len())).collect()
}

/// The same questions, each as `task id @ asked_at`: the doorbell rings for a key it hasn't seen,
/// so a question answered and a new one asked inside one tick still rings, and a question asked
/// AGAIN on the same task (a new `asked_at`) is new.
pub(crate) fn ask_keys_by_tab(app: &AppState) -> HashMap<String, HashSet<String>> {
    let designated = designated_set(app);
    let data = app.app_data.read();
    let mut out: HashMap<String, HashSet<String>> = HashMap::new();
    for win in &data.windows {
        for ws in &win.workspaces {
            for t in &ws.tasks {
                let Some(tab) = t.tab_id.as_deref() else { continue };
                if designated.contains(tab) && asks_human(t) {
                    let asked = t.blocker.as_ref().map(|b| b.asked_at.as_str()).unwrap_or_default();
                    out.entry(tab.to_string()).or_default().insert(format!("{}@{asked}", t.id));
                }
            }
        }
    }
    out
}

/// The set of tab ids the phone may see at all. Computed BEFORE taking the state lock — it
/// takes its own read, and parking_lot reads are not reentrant when a writer is queued.
fn designated_set(app: &AppState) -> HashSet<String> {
    super::designated_tabs(app).into_iter().map(|m| m.tab_id).collect()
}

/// tab id → tab name, for DESIGNATED tabs only — an excluded tab's name is content the gate
/// keeps off the phone. Live tabs only: an ARCHIVED tab's rows are parked on the tab
/// (`archived_tasks`), out of `Workspace.tasks` by design, so they never reach this module.
fn tab_titles<'a>(data: &'a AppData, designated: &HashSet<String>) -> HashMap<&'a str, &'a str> {
    let mut out = HashMap::new();
    for win in &data.windows {
        for ws in &win.workspaces {
            for pane in &ws.panes {
                for tab in &pane.tabs {
                    if designated.contains(&tab.id) {
                        out.insert(tab.id.as_str(), tab.name.as_str());
                    }
                }
            }
        }
    }
    out
}

fn workstream_name<'a>(ws: &'a Workspace, id: Option<&str>) -> Option<&'a str> {
    id.and_then(|id| ws.workstreams.iter().find(|w| w.id == id))
        .map(|w| w.name.as_str())
}

/// A workspace's rows in RUN ORDER — the order an agent works its list in and auto-continue walks
/// it (docs/tasks-run-order.md; twin of `runOrder` in src/lib/tasks/runOrder.ts, change the two
/// together): workstreams in their stored order, loose rows last, list order inside each. A row
/// naming a workstream that no longer exists runs with the loose ones. Filtered to one tab, it is
/// that tab's run order.
fn run_order(ws: &Workspace) -> Vec<&Task> {
    let mut order: HashMap<&str, usize> = HashMap::new();
    for (i, w) in ws.workstreams.iter().enumerate() {
        order.entry(w.id.as_str()).or_insert(i);
    }
    let rank = |t: &Task| {
        t.workstream_id
            .as_deref()
            .and_then(|id| order.get(id).copied())
            .unwrap_or(ws.workstreams.len())
    };
    let mut rows: Vec<&Task> = ws.tasks.iter().collect();
    rows.sort_by_key(|t| rank(t)); // stable: list order inside a group
    rows
}

/// Tab id → the id of the workspace it sits in, which is where its run order lives.
fn home_workspaces(data: &AppData) -> HashMap<&str, &str> {
    let mut home = HashMap::new();
    for ws in data.windows.iter().flat_map(|w| &w.workspaces) {
        for tab in ws.panes.iter().flat_map(|p| &p.tabs) {
            home.insert(tab.id.as_str(), ws.id.as_str());
        }
    }
    home
}

/// The tasks assigned to one tab, in run order (v0.32; list order before): its own workspace's
/// rows, then any it left in another one. A tab moved before 2026-12-08 did not take its tasks
/// along, and workspace order put those old rows above its current work (Darryl, 2026-12-27). They
/// are kept, last, because one may hold a question the phone counts in `asks`. Empty when the tab
/// owns none — the caller serializes that as `[]`, never omits it. Callers gate on designation
/// first (see module doc).
pub(crate) fn tasks_for_tab(app: &AppState, tab_id: &str) -> Vec<Value> {
    let designated = designated_set(app);
    let data = app.app_data.read();
    let titles = tab_titles(&data, &designated);
    let home = home_workspaces(&data).get(tab_id).copied();
    let (mut out, mut left_behind) = (Vec::new(), Vec::new());
    for win in &data.windows {
        let parked = parked_ids(win);
        let all_tasks = window_tasks(win);
        for ws in &win.workspaces {
            let rows = if home == Some(ws.id.as_str()) { &mut out } else { &mut left_behind };
            for t in run_order(ws).into_iter().filter(|t| t.tab_id.as_deref() == Some(tab_id)) {
                rows.push(task_view(
                    t,
                    ws,
                    &data,
                    &titles,
                    effective_status(t, &all_tasks, &parked),
                    titles.get(tab_id).copied(),
                    workstream_name(ws, t.workstream_id.as_deref()),
                ));
            }
        }
    }
    out.append(&mut left_behind);
    out
}

/// Change keys for EVERY tab that owns rows, in one pass under one read lock — the WS ticker
/// calls this once per tick for the whole roster, not once per tab (per-tab it was
/// O(tabs × tasks) with a `parked_ids` rebuild per pair; at 500 tabs / 300 tasks that was ~6 ms
/// of every 400 ms tick per connected phone). A tab absent from the map owns no rows, which
/// the streamer reads as "emit `[]` once if it used to, nothing if it never did".
///
/// Hashes exactly what `task_view` EMITS, including the resolved `workstream` name, `tabTitle`
/// and `effectiveStatus` — none of which live on the row. A workstream rename touches only the
/// `Workstream` record, a tab rename only the tab, a blocker finishing only ITS row; a key over
/// the row's own fields missed all three, and the phone kept the old name forever, not late.
pub(crate) fn tab_change_keys(app: &AppState) -> HashMap<String, u64> {
    let designated = designated_set(app);
    let data = app.app_data.read();
    let titles = tab_titles(&data, &designated);
    let home = home_workspaces(&data);
    let mut hashers: HashMap<&str, std::collections::hash_map::DefaultHasher> = HashMap::new();
    for win in &data.windows {
        let parked = parked_ids(win);
        let all_tasks = window_tasks(win);
        for ws in &win.workspaces {
            // In run order, so the key moves when the order does — a workstream moved up the
            // list reorders every tab's rows without touching one of them.
            for t in run_order(ws) {
                let Some(tab) = t.tab_id.as_deref() else { continue };
                let h = hashers.entry(tab).or_default();
                // Moving the tab to another workspace changes which rows `tasks_for_tab` puts first.
                (home.get(tab) == Some(&ws.id.as_str())).hash(h);
                t.id.hash(h);
                t.title.hash(h);
                t.detail.hash(h);
                t.status.hash(h);
                effective_status(t, &all_tasks, &parked).hash(h);
                t.blocked_by.hash(h);
                t.updated_at.hash(h);
                t.workstream_id.hash(h);
                t.reviewer.hash(h);
                t.awaiting_check.hash(h);
                workstream_name(ws, t.workstream_id.as_deref()).hash(h);
                titles.get(tab).copied().hash(h);
                // A re-ask stamps a new asked_at; that is what the phone has to hear about. It
                // also covers the options' `asset`/`startAt` (0.37): they change only with a
                // re-ask, and an open question's files are pinned, so `available` holds.
                t.blocker.as_ref().map(|b| (&b.kind, &b.asked_at)).hash(h);
                // `runIn`'s tab name, which a rename of THAT tab changes.
                t.blocker.as_ref().and_then(|b| b.run_in.as_deref()).map(|id| (id, titles.get(id).copied())).hash(h);
                // The text as sent: it names OTHER tasks by their titles (`name_task_ids`), so
                // renaming or deleting one changes this row on the phone with nothing of the
                // row's own touched.
                let named = |s: &str| name_task_ids(s, &ws.tasks);
                for n in &t.notes {
                    named(&n.text).hash(h);
                }
                if let Some(b) = &t.blocker {
                    named(&b.question).hash(h);
                    b.context.as_deref().map(named).hash(h);
                    for o in &b.options {
                        named(&o.label).hash(h);
                        o.detail.as_deref().map(named).hash(h);
                    }
                }
            }
        }
    }
    hashers.into_iter().map(|(k, h)| (k.to_string(), h.finish())).collect()
}

/// One tab's change key. Convenience over `tab_change_keys` for tests and one-off callers; the
/// ticker must use the batch form.
#[cfg(test)]
pub(crate) fn tab_change_key(app: &AppState, tab_id: &str) -> Option<u64> {
    tab_change_keys(app).remove(tab_id)
}

/// The board the phone may see: every workspace, in every window, that has at least one
/// designated tab — with its workstreams and the rows the gate allows (unassigned backlog rows
/// belong to the workspace, so they show; rows on a NON-designated tab do not, nor does that
/// tab's name). The Overlord board's workstream index (docs/overlord.md §11) as data.
/// Task-less workspaces are included so the phone can offer "add a task here"; the Overlord
/// workspace itself is flagged rather than filtered, since the phone decides what to show.
pub(crate) fn board(app: &AppState) -> Value {
    let designated = designated_set(app);
    let data = app.app_data.read();
    let titles = tab_titles(&data, &designated);
    let mut workspaces = Vec::new();
    for win in &data.windows {
        let parked = parked_ids(win);
        let all_tasks = window_tasks(win);
        for ws in &win.workspaces {
            let exposed = ws
                .panes
                .iter()
                .flat_map(|p| p.tabs.iter())
                .any(|t| designated.contains(&t.id));
            if !exposed {
                continue;
            }
            let visible = |t: &&Task| match t.tab_id.as_deref() {
                None => true,
                Some(id) => designated.contains(id),
            };
            workspaces.push(json!({
                "workspaceId": ws.id,
                "workspace": ws.name,
                "windowLabel": win.label,
                // The window's human-given name, `null` when it has none — the phone has only
                // the label ("main", "window-<uuid>") to show otherwise.
                "windowName": win.name,
                "overlord": ws.overlord,
                "suspended": ws.suspended,
                "workstreams": ws.workstreams.iter().map(|w| json!({ "id": w.id, "name": w.name })).collect::<Vec<_>>(),
                "tasks": ws.tasks.iter().filter(visible).map(|t| task_view(
                    t,
                    ws,
                    &data,
                    &titles,
                    effective_status(t, &all_tasks, &parked),
                    t.tab_id.as_deref().and_then(|id| titles.get(id).copied()),
                    workstream_name(ws, t.workstream_id.as_deref()),
                )).collect::<Vec<_>>(),
            }));
            // v0.33: the workspace this one is shown under, as on Chat.
            if let Some(row) = workspaces.last_mut() {
                super::put_parent(row, &super::shown_under(win, ws).map(|p| (p.id.clone(), p.name.clone())));
            }
        }
    }
    json!({ "workspaces": workspaces })
}

// ─── Writes ─────────────────────────────────────────────────────────────────────────────
//
// The phone writes here, into Rust state, and the handler EMITS `mailink-tasks-changed` so the
// frontend store replaces its copy — because that store persists whole lists and would clobber
// a row it never saw on its next edit. Synchronous and confirmable, and it works while the
// desktop's screen is asleep, which is the phone's whole use case; routing the write through
// the webview would have failed exactly then. The Overlord actions are different: they mutate
// engine state that exists only in the webview, so those DO cross (mailink/rpc.rs).
//
// Dedup mirrors `findDuplicate` in src/lib/tasks/model.ts and must stay in lockstep with it:
// same normalized title, on the same tab or sitting unclaimed in the backlog. The normalizer is
// `Task::normalize_title`, the one Rust already owns — this is a second dedup SITE, not a
// second normalizer.

/// One row the phone wants created. `assign: false` leaves it in the workspace backlog.
pub(crate) struct CreateSpec {
    pub title: String,
    pub detail: Option<String>,
    pub status: Option<String>,
    pub assign: bool,
}

/// Fields `POST /tasks/{id}` may change. Outer `None` = leave alone; inner `None` = clear.
#[derive(Default)]
pub(crate) struct UpdatePatch {
    pub status: Option<String>,
    pub title: Option<String>,
    pub detail: Option<Option<String>>,
    pub tab_id: Option<Option<String>>,
    pub workstream_id: Option<Option<String>>,
}

/// What a write produced: the rows to answer with (phone view) and the workspace's whole list
/// (what the frontend store is told to replace its copy with).
pub(crate) struct Written {
    pub workspace_id: String,
    pub rows: Vec<Value>,
    pub tasks: Vec<Task>,
    pub workstreams: Vec<Workstream>,
    pub rev: u64,
}

#[derive(Debug, PartialEq)]
pub(crate) enum WriteError {
    /// No such row visible to the phone — unknown id, OR a row on a tab the gate hides, OR a
    /// backlog row in a workspace with nothing designated. One answer for all three, on purpose.
    NotFound,
    BadStatus,
    /// The assignee/workstream named by a patch is not in this workspace, or not designated.
    BadTarget,
    Empty,
    Persist(String),
}

/// Mirror of `findDuplicate` in src/lib/tasks/model.ts, tier for tier — change the two together.
/// A one-pass "same tab OR unassigned" got this wrong twice in review: it resurrected a DONE
/// backlog row onto a new tab, and with two tabs legitimately owning "write the tests" it
/// matched the released one first and re-owned it, so the real row's tab showed it twice.
fn find_duplicate<'a>(
    list: &'a [Task],
    normalized: &str,
    tab_id: Option<&str>,
    stream: Option<&str>,
) -> Option<&'a Task> {
    let same_title = |t: &Task| t.normalized_title == normalized;
    let mine = |t: &Task| t.tab_id.as_deref() == tab_id && same_title(t);
    let in_stream = |t: &Task| t.workstream_id.as_deref() == stream;
    // 1. Exact: same tab, same job. Two jobs may each own a task by this title.
    if let Some(t) = list.iter().find(|t| mine(t) && in_stream(t)) {
        return Some(t);
    }
    // 2. Grouping drift: the same tab's row recorded loose then restated under a job (or the
    //    reverse — only when exactly one candidate, so an ambiguous title isn't merged).
    let drifted = match stream {
        Some(_) => list.iter().find(|t| mine(t) && t.workstream_id.is_none()),
        None => {
            let c: Vec<&Task> = list.iter().filter(|t| mine(t)).collect();
            (c.len() == 1).then(|| c[0])
        }
    };
    if drifted.is_some() {
        return drifted;
    }
    // 3. Reclaim work released to the backlog when its tab closed — LIVE rows only: a
    //    closed-out task, finished or retracted, is not resurrected because a new tab
    //    restated it.
    tab_id?;
    list.iter()
        .find(|t| t.tab_id.is_none() && !t.is_retired() && in_stream(t) && same_title(t))
}

/// Build the phone views for a workspace's rows after a write. Titles/parked recomputed from
/// the post-write state so `effectiveStatus` reflects what was just done.
fn views_for(data: &AppData, win: &WindowData, ws: &Workspace, ids: &[String], designated: &HashSet<String>) -> Vec<Value> {
    let titles = tab_titles(data, designated);
    let parked = parked_ids(win);
    let all_tasks = window_tasks(win);
    ids.iter()
        .filter_map(|id| ws.tasks.iter().find(|t| &t.id == id))
        .map(|t| {
            task_view(
                t,
                ws,
                data,
                &titles,
                effective_status(t, &all_tasks, &parked),
                t.tab_id.as_deref().and_then(|id| titles.get(id).copied()),
                workstream_name(ws, t.workstream_id.as_deref()),
            )
        })
        .collect()
}

/// `POST /tasks`: create rows in the workspace that owns `tab_id` (which the handler has
/// already checked is designated). Idempotent by normalized title within the tab: a repeat
/// returns the existing row, adopting it if it sat unassigned and filing it under `workstream`
/// if it was loose — the same two refinements the frontend's `addMany` applies. `origin` is
/// "human": the phone is the human. Workstream by NAME, reused via `normalized_name` or created.
pub(crate) fn create_tasks(
    app: &AppState,
    tab_id: &str,
    workstream: Option<&str>,
    specs: Vec<CreateSpec>,
) -> Result<Written, WriteError> {
    let designated = designated_set(app);
    let now = iso_now();
    let (written, snapshot) = {
        let mut data = app.app_data.write();
        let written = create_in(&mut data, &designated, &now, tab_id, workstream, specs)?;
        (written, data.clone())
    };
    save_state(&snapshot).map_err(WriteError::Persist)?;
    Ok(written)
}

/// The pure half of `create_tasks`, on already-locked state. Tests drive THIS: `save_state`
/// writes the real state file, and a test that reached it would overwrite the dev install.
fn create_in(
    data: &mut AppData,
    designated: &HashSet<String>,
    now: &str,
    tab_id: &str,
    workstream: Option<&str>,
    specs: Vec<CreateSpec>,
) -> Result<Written, WriteError> {
    let specs: Vec<CreateSpec> = specs.into_iter().filter(|s| !s.title.trim().is_empty()).collect();
    if specs.is_empty() {
        return Err(WriteError::Empty);
    }
    if let Some(bad) = specs.iter().filter_map(|s| s.status.as_deref()).find(|s| !LANES.contains(s)) {
        log::warn!("[maiLink] create_tasks: unknown status {bad:?}");
        return Err(WriteError::BadStatus);
    }
    // Locate the owning workspace by tab; borrow the window immutably afterwards for views.
    let mut found: Option<(usize, usize)> = None;
    for (wi, win) in data.windows.iter().enumerate() {
        for (si, ws) in win.workspaces.iter().enumerate() {
            if ws.panes.iter().flat_map(|p| p.tabs.iter()).any(|t| t.id == tab_id) {
                found = Some((wi, si));
            }
        }
    }
    let Some((wi, si)) = found else { return Err(WriteError::NotFound) };
    let ws = &mut data.windows[wi].workspaces[si];

    let stream_id = workstream.map(str::trim).filter(|n| !n.is_empty()).map(|name| {
        let norm = Workstream::normalize_name(name);
        match ws.workstreams.iter().find(|w| w.normalized_name == norm) {
            Some(w) => w.id.clone(),
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                ws.workstreams.push(Workstream {
                    id: id.clone(),
                    name: name.to_string(),
                    normalized_name: norm,
                    created_at: now.to_string(),
                    updated_at: now.to_string(),
                });
                id
            }
        }
    });

    let mut ids = Vec::new();
    for spec in specs {
        let title = spec.title.trim().to_string();
        let normalized = Task::normalize_title(&title);
        let want_tab = spec.assign.then_some(tab_id);
        let dup_pos = find_duplicate(&ws.tasks, &normalized, want_tab, stream_id.as_deref())
            .map(|d| d.id.clone())
            .and_then(|id| ws.tasks.iter().position(|t| t.id == id));
        if let Some(pos) = dup_pos {
            let dup = &mut ws.tasks[pos];
            let mut touched = false;
            if dup.tab_id.is_none() && want_tab.is_some() {
                dup.tab_id = want_tab.map(str::to_string);
                if let Some(s) = &spec.status {
                    dup.set_status_by_human(s.clone());
                }
                touched = true;
            }
            if stream_id.is_some() && dup.workstream_id.is_none() {
                dup.workstream_id = stream_id.clone();
                touched = true;
            }
            if touched {
                dup.updated_at = now.to_string();
            }
            if !ids.contains(&dup.id) {
                ids.push(dup.id.clone());
            }
            continue;
        }
        let id = uuid::Uuid::new_v4().to_string();
        ws.tasks.push(Task {
            id: id.clone(),
            title,
            normalized_title: normalized,
            detail: spec.detail.filter(|d| !d.trim().is_empty()),
            status: spec.status.clone().unwrap_or_else(|| "todo".to_string()),
            tab_id: want_tab.map(str::to_string),
            blocked_by: Vec::new(),
            origin: "human".to_string(),
            created_at: now.to_string(),
            updated_at: now.to_string(),
            workstream_id: stream_id.clone(),
            notes: Vec::new(),
            blocker: None,
            // Review is only ever the agent's (docs/tasks-run-order.md §6.5).
            reviewer: if spec.status.as_deref() == Some("review") { "agent".to_string() } else { String::new() },
            review_rounds: 0,
            awaiting_check: false,
        });
        ids.push(id);
    }
    let ws_mut = &mut data.windows[wi].workspaces[si];
    ws_mut.task_rev = ws_mut.task_rev.wrapping_add(1);
    let win = &data.windows[wi];
    let ws = &win.workspaces[si];
    Ok(Written {
        workspace_id: ws.id.clone(),
        rows: views_for(data, win, ws, &ids, designated),
        tasks: ws.tasks.clone(),
        workstreams: ws.workstreams.clone(),
        rev: ws.task_rev,
    })
}

/// `POST /tasks/{id}`: patch one row the phone can see. `updated_at` is stamped here so every
/// writer gets it for free (same contract as the frontend's `update`); `normalized_title` is
/// recomputed when the title changes so the dedup key can never drift from it.
pub(crate) fn update_task(app: &AppState, id: &str, patch: UpdatePatch) -> Result<Written, WriteError> {
    let designated = designated_set(app);
    let now = iso_now();
    let (written, snapshot) = {
        let mut data = app.app_data.write();
        let written = update_in(&mut data, &designated, &now, id, patch)?;
        (written, data.clone())
    };
    save_state(&snapshot).map_err(WriteError::Persist)?;
    Ok(written)
}

/// One task's row, by id, gated like everything else. For answering a write with the row the
/// client should patch its model with — the WS `tasks` event cannot carry an UNASSIGNED row
/// (it is keyed by tab), so without this a phone starting a backlog task would have no signal
/// at all and would render it in its old lane until a manual full `GET /tasks`.
pub(crate) fn task_row(app: &AppState, task_id: &str) -> Option<Value> {
    let designated = designated_set(app);
    let data = app.app_data.read();
    let titles = tab_titles(&data, &designated);
    for win in &data.windows {
        let parked = parked_ids(win);
        let all_tasks = window_tasks(win);
        for ws in &win.workspaces {
            let Some(t) = ws.tasks.iter().find(|t| t.id == task_id) else { continue };
            let exposed = ws.panes.iter().flat_map(|p| p.tabs.iter()).any(|t| designated.contains(&t.id));
            let visible = match t.tab_id.as_deref() {
                None => exposed,
                Some(tab) => designated.contains(tab),
            };
            return visible.then(|| {
                task_view(
                    t,
                    ws,
                    &data,
                    &titles,
                    effective_status(t, &all_tasks, &parked),
                    t.tab_id.as_deref().and_then(|id| titles.get(id).copied()),
                    workstream_name(ws, t.workstream_id.as_deref()),
                )
            });
        }
    }
    None
}

/// Which window's webview owns this task — the address `POST /tasks/{id}/start` needs, since
/// starting a task is done by the frontend store (it types a notice at the tab, and only that
/// window's engine can). `None` when the task does not exist OR the phone may not see it, which
/// are one answer on purpose (same rule as `update_in`: an excluded tab's row is not found).
pub(crate) fn window_for_task(app: &AppState, task_id: &str) -> Option<String> {
    let designated = designated_set(app);
    let data = app.app_data.read();
    for win in &data.windows {
        for ws in &win.workspaces {
            let Some(t) = ws.tasks.iter().find(|t| t.id == task_id) else { continue };
            let exposed = ws.panes.iter().flat_map(|p| p.tabs.iter()).any(|t| designated.contains(&t.id));
            let visible = match t.tab_id.as_deref() {
                None => exposed,
                Some(tab) => designated.contains(tab),
            };
            return visible.then(|| win.label.clone());
        }
    }
    None
}

/// The pure half of `update_task` (see `create_in` for why it is split).
fn update_in(
    data: &mut AppData,
    designated: &HashSet<String>,
    now: &str,
    id: &str,
    patch: UpdatePatch,
) -> Result<Written, WriteError> {
    if let Some(s) = &patch.status {
        if !LANES.contains(&s.as_str()) {
            return Err(WriteError::BadStatus);
        }
    }
    if patch.title.as_deref().is_some_and(|t| t.trim().is_empty()) {
        return Err(WriteError::BadTarget);
    }
    let mut found: Option<(usize, usize, usize)> = None;
    for (wi, win) in data.windows.iter().enumerate() {
        for (si, ws) in win.workspaces.iter().enumerate() {
            if let Some(ti) = ws.tasks.iter().position(|t| t.id == id) {
                found = Some((wi, si, ti));
            }
        }
    }
    let Some((wi, si, ti)) = found else { return Err(WriteError::NotFound) };
    {
        let ws = &data.windows[wi].workspaces[si];
        // Visibility, exactly as `board()` decides it — the gate is a gate for writes too.
        let exposed = ws.panes.iter().flat_map(|p| p.tabs.iter()).any(|t| designated.contains(&t.id));
        let visible = match ws.tasks[ti].tab_id.as_deref() {
            None => exposed,
            Some(t) => designated.contains(t),
        };
        if !visible {
            return Err(WriteError::NotFound);
        }
        if let Some(Some(t)) = &patch.tab_id {
            let in_ws = ws.panes.iter().flat_map(|p| p.tabs.iter()).any(|tab| &tab.id == t);
            if !in_ws || !designated.contains(t) {
                return Err(WriteError::BadTarget);
            }
        }
        if let Some(Some(w)) = &patch.workstream_id {
            if !ws.workstreams.iter().any(|x| &x.id == w) {
                return Err(WriteError::BadTarget);
            }
        }
    }
    let ws = &mut data.windows[wi].workspaces[si];
    let t = &mut ws.tasks[ti];
    if let Some(s) = patch.status {
        t.set_status_by_human(s);
    }
    if let Some(title) = patch.title {
        t.title = title.trim().to_string();
        t.normalized_title = Task::normalize_title(&t.title);
    }
    if let Some(d) = patch.detail {
        t.detail = d.filter(|d| !d.trim().is_empty());
    }
    if let Some(tab) = patch.tab_id {
        t.tab_id = tab;
    }
    if let Some(w) = patch.workstream_id {
        t.workstream_id = w;
    }
    t.updated_at = now.to_string();
    ws.task_rev = ws.task_rev.wrapping_add(1);
    let win = &data.windows[wi];
    let ws = &win.workspaces[si];
    Ok(Written {
        workspace_id: ws.id.clone(),
        rows: views_for(data, win, ws, &[id.to_string()], designated),
        tasks: ws.tasks.clone(),
        workstreams: ws.workstreams.clone(),
        rev: ws.task_rev,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::workspace::Tab;
    use crate::state::AgentRuntime;

    /// v0.26: an older phone must never be handed a pick-several question's options as taps.
    #[test]
    fn a_pick_several_question_reaches_an_older_phone_as_words() {
        use crate::state::workspace::{BlockerOption, TaskBlocker};
        let opt = |l: &str, r: bool| BlockerOption { label: l.into(), detail: Some(format!("{l} costs")), recommended: r, file: None };
        let mut b = TaskBlocker {
            kind: "decision".into(),
            question: "Which changes should I make?".into(),
            context: Some("Found two problems.".into()),
            options: vec![opt("Reword", true), opt("Lazy-load", false)],
            command: None,
            pick: Some("many".into()),
            run_in: None,
            asked_at: "t".into(),
            asked_by: "agent".into(),
        };
        let same = |s: &str| s.to_string();
        let v = blocker_view(&b, &same, true, None);
        assert_eq!(v["options"], json!([]), "no taps for a phone that can't tick");
        assert_eq!(v["pick"], "many");
        assert_eq!(v["picks"][1]["label"], "Lazy-load");
        assert_eq!(v["pickContext"], "Found two problems.");
        let ctx = v["context"].as_str().unwrap();
        assert!(ctx.starts_with("Found two problems.\n\n"), "{ctx}");
        assert!(ctx.contains("- **Reword** — Reword costs (recommended)"), "{ctx}");
        assert!(ctx.contains("- **Lazy-load** — Lazy-load costs"), "{ctx}");

        b.pick = None;
        let v = blocker_view(&b, &same, true, None);
        assert_eq!(v["pick"], "one");
        assert_eq!(v["options"].as_array().unwrap().len(), 2);
        assert_eq!(v["picks"], json!([]));
        assert_eq!(v["context"], "Found two problems.");
        assert_eq!(v["run"], Value::Null, "a decision has nothing to run");
    }

    /// v0.37: an option's file reaches the phone as the FileAsset it was copied into, with its
    /// startAt; an option whose copy is unknown carries neither, rather than a dangling id.
    #[test]
    fn an_options_file_is_served_as_its_asset() {
        use crate::state::workspace::{BlockerOption, OptionFile, TaskBlocker};
        use super::super::assets;
        let _serial = assets::tests::MANIFEST_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let (id, blob) = assets::new_blob().unwrap();
        std::fs::write(&blob, b"take").unwrap();
        assets::record_decisions(&[assets::decision_record(id.clone(), "tab-board-test", "take1.wav", 4, None)], &[], &[]).unwrap();
        let opt = |l: &str, f: Option<OptionFile>| BlockerOption { label: l.into(), detail: None, recommended: false, file: f };
        let mut b = TaskBlocker {
            kind: "decision".into(),
            question: "Which take?".into(),
            context: None,
            options: vec![
                opt("Take 1", Some(OptionFile { path: "/m/take1.wav".into(), asset_id: Some(id.clone()), start_at: Some(42.0) })),
                opt("Take 2", Some(OptionFile { path: "/m/take2.wav".into(), asset_id: Some("no-such-asset".into()), start_at: Some(38.0) })),
                opt("Neither", None),
            ],
            command: None,
            pick: None,
            run_in: None,
            asked_at: "t".into(),
            asked_by: "agent".into(),
        };
        let same = |s: &str| s.to_string();
        let v = blocker_view(&b, &same, true, None);
        assert_eq!(v["options"][0]["asset"]["asset_id"], id.as_str());
        assert_eq!(v["options"][0]["asset"]["mime"], "audio/wav");
        assert_eq!(v["options"][0]["asset"]["decision"], true);
        assert_eq!(v["options"][0]["startAt"], 42.0);
        assert!(v["options"][1].get("asset").is_none() && v["options"][1].get("startAt").is_none());
        assert!(v["options"][2].get("asset").is_none());
        b.pick = Some("many".into());
        assert_eq!(blocker_view(&b, &same, true, None)["picks"][0]["startAt"], 42.0, "picks carry them too");
        assets::discard_blobs([id.as_str()]);
    }

    /// v0.27: where Run sends an action blocker's command (docs/tasks.md §3.1.2).
    #[test]
    fn run_place_sends_only_a_one_line_bang_command_to_a_claude_agent() {
        let p = |c: &str, claude: bool| run_place(c, claude);
        assert_eq!(p("! bash /tmp/r2-setup.sh", true), Some((RunPlace::Agent, "bash /tmp/r2-setup.sh".into())));
        assert_eq!(p("  !npm test ", true), Some((RunPlace::Agent, "npm test".into())));
        // No `!`: agents leave it off even for commands that need no terminal. A tab runs either.
        assert_eq!(p("sudo apt install jq", true), Some((RunPlace::Tab, "sudo apt install jq".into())));
        // Shell mode is tested on Claude only; another runtime's `!` line runs in a tab, unprefixed.
        assert_eq!(p("! make", false), Some((RunPlace::Tab, "make".into())));
        assert_eq!(p("! cd x\nmake", true), Some((RunPlace::Tab, "cd x\nmake".into())));
        assert_eq!(p(" ! ", true), None);
        assert_eq!(p("", true), None);

        use crate::state::workspace::TaskBlocker;
        let b = TaskBlocker {
            kind: "action".into(),
            question: "Run the setup?".into(),
            context: None,
            options: vec![],
            command: Some("! bash setup.sh".into()),
            pick: None,
            run_in: None,
            asked_at: "t".into(),
            asked_by: "agent".into(),
        };
        let same = |s: &str| s.to_string();
        assert_eq!(blocker_view(&b, &same, true, None)["run"], "agent");
        assert_eq!(blocker_view(&b, &same, false, None)["run"], "tab");
        assert_eq!(blocker_view(&b, &same, true, None)["runIn"], Value::Null, "for the asking agent's own tab");
        let b = TaskBlocker { run_in: Some("peer".into()), ..b };
        assert_eq!(blocker_view(&b, &same, true, Some("Live OPS"))["runIn"], json!({ "tabId": "peer", "tabTitle": "Live OPS" }));
        assert_eq!(blocker_view(&b, &same, true, None)["runIn"]["tabTitle"], Value::Null, "a tab the phone may not see stays unnamed");
    }

    fn task(id: &str, title: &str, tab: Option<&str>, stream: Option<&str>) -> Task {
        Task {
            id: id.into(),
            title: title.into(),
            normalized_title: Task::normalize_title(title),
            detail: None,
            status: "todo".into(),
            tab_id: tab.map(Into::into),
            blocked_by: Vec::new(),
            origin: "human".into(),
            created_at: "2026-09-06T00:00:00Z".into(),
            updated_at: "2026-09-06T00:00:00Z".into(),
            workstream_id: stream.map(Into::into),
            notes: Vec::new(),
            blocker: None,
            reviewer: String::new(),
            review_rounds: 0,
            awaiting_check: false,
        }
    }

    fn blocker(kind: &str, asked_at: &str) -> crate::state::workspace::TaskBlocker {
        crate::state::workspace::TaskBlocker {
            kind: kind.into(),
            question: "Deploy now?".into(),
            context: None,
            options: vec![crate::state::workspace::BlockerOption { label: "Yes".into(), detail: None, recommended: true, file: None }],
            command: None,
            pick: None,
            run_in: None,
            asked_at: asked_at.into(),
            asked_by: "agent".into(),
        }
    }

    #[test]
    fn a_task_named_by_its_id_reaches_the_phone_by_its_title() {
        let tasks = [task("c8197575-b4c8-471a-a79d-b49ca89d6d48", "Retire action 9", None, None)];
        let named = |s: &str| name_task_ids(s, &tasks);
        assert_eq!(named("Board c8197575: retire?"), "Board “Retire action 9”: retire?");
        assert_eq!(named("wait on C8197575-B4C8."), "wait on “Retire action 9”.");
        // Not a task, too short, or part of a longer word: left alone.
        assert_eq!(named("revert c88d0e3cf, c81975, xc8197575"), "revert c88d0e3cf, “Retire action 9”, xc8197575");
        assert_eq!(named("c8197"), "c8197");
        assert_eq!(named("nothing here — ü"), "nothing here — ü");
        assert_eq!(named("éc8197575"), "é“Retire action 9”");
    }

    #[test]
    fn renaming_a_task_another_row_names_by_id_reaches_the_phone() {
        let (app, tab) = fixture();
        {
            let mut data = app.app_data.write();
            let ws = &mut data.windows[0].workspaces[0];
            let mut other = task("c8197575-b4c8-471a-a79d-b49ca89d6d48", "Retire action 9", None, None);
            other.tab_id = None;
            ws.tasks.push(other);
            let t1 = ws.tasks.iter_mut().find(|t| t.id == "t1").unwrap();
            t1.notes.push(crate::state::workspace::TaskNote { at: "2026-10-14T00:00:00Z".into(), text: "waits on c8197575".into(), by: "agent".into() });
        }
        let before = tab_change_key(&app, &tab);
        app.app_data.write().windows[0].workspaces[0].tasks.last_mut().unwrap().title = "Retire actions 9 and 10".into();
        assert_ne!(before, tab_change_key(&app, &tab));
    }

    #[test]
    fn a_question_on_a_task_reaches_the_phone_and_counts_as_asking() {
        let (app, tab) = fixture();
        {
            let mut data = app.app_data.write();
            let ws = &mut data.windows[0].workspaces[0];
            let t1 = ws.tasks.iter_mut().find(|t| t.id == "t1").unwrap();
            t1.status = "blocked".into();
            t1.blocker = Some(blocker("decision", "2026-09-27T10:00:00Z"));
            let t2 = ws.tasks.iter_mut().find(|t| t.id == "t2").unwrap();
            t2.status = "blocked".into();
            t2.blocker = Some(blocker("external", "2026-09-27T10:00:00Z"));
        }
        // External waits are not the human's to answer.
        assert_eq!(asks_by_tab(&app).get(&tab), Some(&1));
        let row = task_row(&app, "t1").unwrap();
        assert_eq!(row["blocker"]["kind"], "decision");
        assert_eq!(row["blocker"]["askedAt"], "2026-09-27T10:00:00Z");
        assert_eq!(row["blocker"]["options"][0]["recommended"], true);
        // Stated absence: explicit null, not a missing field.
        assert!(task_row(&app, "t3").unwrap().get("blocker").is_some_and(Value::is_null));

        // A re-ask must re-send the tab's tasks.
        let before = tab_change_key(&app, &tab);
        app.app_data.write().windows[0].workspaces[0].tasks[0].blocker = Some(blocker("decision", "2026-09-27T11:00:00Z"));
        assert_ne!(before, tab_change_key(&app, &tab));
    }

    /// A tab the gate lets through in expose-all mode: a detected runtime, not excluded.
    fn agent_tab(name: &str) -> Tab {
        let mut t = Tab::new(name.into());
        t.runtime = Some(AgentRuntime::Claude);
        t
    }

    /// One window, one workspace whose auto-created tab is the assignee of two rows, plus one
    /// unassigned backlog row and one row on a tab that doesn't exist any more.
    fn fixture() -> (AppState, String) {
        let app = AppState::new();
        let tab_id = {
            let mut data = app.app_data.write();
            data.preferences.mailink_expose_all = true;
            let mut win = WindowData::new("main".into());
            let mut ws = Workspace::new("Proj".into());
            let tab_id = ws.panes[0].tabs[0].id.clone();
            ws.panes[0].tabs[0].name = "worker".into();
            ws.panes[0].tabs[0].runtime = Some(AgentRuntime::Claude);
            ws.workstreams.push(Workstream {
                id: "ws-1".into(),
                name: "Auth refactor".into(),
                normalized_name: "auth refactor".into(),
                created_at: String::new(),
                updated_at: String::new(),
            });
            ws.tasks.push(task("t1", "Add the guard", Some(&tab_id), Some("ws-1")));
            ws.tasks.push(task("t2", "Write the test", Some(&tab_id), None));
            ws.tasks.push(task("t3", "Someday", None, None));
            ws.tasks.push(task("t4", "Orphan", Some("gone-tab"), None));
            win.workspaces.push(ws);
            data.windows.push(win);
            tab_id
        };
        (app, tab_id)
    }

    #[test]
    fn a_tabs_rows_come_back_with_every_field_stated() {
        let (app, tab) = fixture();
        let rows = tasks_for_tab(&app, &tab);
        assert_eq!(rows.len(), 2, "only this tab's rows, not the backlog or another tab's");
        let t1 = rows.iter().find(|r| r["id"] == "t1").unwrap();
        assert_eq!(t1["tabTitle"], "worker");
        assert_eq!(t1["workstream"], "Auth refactor");
        // Absence is a stated null, never a missing key — the phone must not infer.
        let t2 = rows.iter().find(|r| r["id"] == "t2").unwrap();
        assert!(t2["workstream"].is_null() && t2.get("workstream").is_some());
        assert!(t2["detail"].is_null() && t2.get("detail").is_some());
        // An empty log is `[]`, stated, for the same reason.
        assert_eq!(t2["notes"], serde_json::json!([]));
        assert!(tasks_for_tab(&app, "nobody").is_empty());
    }

    #[test]
    fn a_tabs_rows_come_in_run_order_with_their_reviewer_and_a_reorder_moves_the_key() {
        let (app, tab) = fixture();
        let stream = |id: &str| Workstream {
            id: id.into(),
            name: id.into(),
            normalized_name: id.into(),
            created_at: String::new(),
            updated_at: String::new(),
        };
        {
            let mut data = app.app_data.write();
            let ws = &mut data.windows[0].workspaces[0];
            ws.workstreams.push(stream("ws-2"));
            // List order: loose t2 sits between them; t5 names a workstream that is gone.
            ws.tasks.push(task("t5", "Stray", Some(&tab), Some("deleted-ws")));
            ws.tasks.push(task("t6", "Second stream", Some(&tab), Some("ws-2")));
            ws.tasks.push(task("t7", "First stream, later", Some(&tab), Some("ws-1")));
            ws.tasks.iter_mut().find(|t| t.id == "t7").unwrap().reviewer = "agent".into();
        }
        let ids = |app: &AppState| -> Vec<String> {
            tasks_for_tab(app, &tab).iter().map(|r| r["id"].as_str().unwrap().to_string()).collect()
        };
        // Workstreams in stored order, list order inside each, loose (and orphaned) last.
        assert_eq!(ids(&app), vec!["t1", "t7", "t6", "t2", "t5"]);
        let rows = tasks_for_tab(&app, &tab);
        assert_eq!(rows[1]["reviewer"], "agent");
        assert_eq!(rows[0]["reviewer"], "", "unset is stated as an empty string");

        let k0 = tab_change_key(&app, &tab);
        app.app_data.write().windows[0].workspaces[0].workstreams.reverse();
        assert_eq!(ids(&app), vec!["t6", "t1", "t7", "t2", "t5"]);
        assert_ne!(tab_change_key(&app, &tab), k0, "a workstream move reorders the phone's list");
        let k1 = tab_change_key(&app, &tab);
        app.app_data.write().windows[0].workspaces[0].tasks.iter_mut().find(|t| t.id == "t2").unwrap().reviewer = "human".into();
        assert_ne!(tab_change_key(&app, &tab), k1, "a reviewer change reaches the phone");
    }

    #[test]
    fn rows_left_in_a_workspace_the_tab_moved_out_of_come_after_its_own() {
        let (app, tab) = fixture();
        let ids = |app: &AppState| -> Vec<String> {
            tasks_for_tab(app, &tab).iter().map(|r| r["id"].as_str().unwrap().to_string()).collect()
        };
        let own = ids(&app);
        {
            // An earlier workspace still holds a row of this tab's, as a move before 2026-12-08 left it.
            let mut data = app.app_data.write();
            let mut old = Workspace::new("Old home".into());
            old.tasks.push(task("old", "Left behind", Some(&tab), None));
            data.windows[0].workspaces.insert(0, old);
        }
        let mut expected = own.clone();
        expected.push("old".into());
        assert_eq!(ids(&app), expected);

        // The tab goes back there without its rows: the order turns round, so the key must move.
        let k0 = tab_change_key(&app, &tab);
        {
            let mut data = app.app_data.write();
            let panes = std::mem::take(&mut data.windows[0].workspaces[1].panes);
            data.windows[0].workspaces[0].panes = panes;
        }
        assert_eq!(ids(&app).first().map(String::as_str), Some("old"));
        assert_ne!(tab_change_key(&app, &tab), k0);
    }

    #[test]
    fn the_change_key_moves_for_this_tab_only_and_says_none_when_emptied() {
        let (app, tab) = fixture();
        let k0 = tab_change_key(&app, &tab).expect("tab owns rows");
        assert_eq!(tab_change_key(&app, "nobody"), None);
        // A status change on a row of another tab must not wake this tab's socket.
        {
            let mut data = app.app_data.write();
            let ws = &mut data.windows[0].workspaces[0];
            ws.tasks.iter_mut().find(|t| t.id == "t4").unwrap().status = "done".into();
        }
        assert_eq!(tab_change_key(&app, &tab), Some(k0));
        {
            let mut data = app.app_data.write();
            let ws = &mut data.windows[0].workspaces[0];
            ws.tasks.iter_mut().find(|t| t.id == "t1").unwrap().status = "done".into();
        }
        assert_ne!(tab_change_key(&app, &tab), Some(k0));
        {
            let mut data = app.app_data.write();
            data.windows[0].workspaces[0].tasks.retain(|t| t.tab_id.as_deref() != Some(tab.as_str()));
        }
        assert_eq!(tab_change_key(&app, &tab), None, "emptied reads as None so the streamer emits [] once");
    }

    #[test]
    fn a_rename_of_what_the_row_only_references_still_moves_the_key() {
        // The review's case: `task_view` emits the workstream NAME and the tab TITLE, neither of
        // which lives on the row. A rename of either changed nothing the old key hashed, so the
        // phone kept the old name until an unrelated edit — not late, never.
        let (app, tab) = fixture();
        let k0 = tab_change_key(&app, &tab).unwrap();
        {
            let mut data = app.app_data.write();
            data.windows[0].workspaces[0].workstreams[0].name = "Auth v2".into();
        }
        let k1 = tab_change_key(&app, &tab).unwrap();
        assert_ne!(k1, k0, "a workstream rename must reach the phone");
        assert_eq!(tasks_for_tab(&app, &tab)[0]["workstream"], "Auth v2");
        {
            let mut data = app.app_data.write();
            data.windows[0].workspaces[0].panes[0].tabs[0].name = "renamed".into();
        }
        assert_ne!(tab_change_key(&app, &tab), Some(k1), "a tab rename must reach the phone");
        assert_eq!(tasks_for_tab(&app, &tab)[0]["tabTitle"], "renamed");
    }

    #[test]
    fn the_rendered_status_is_derived_like_the_desktop_does_and_moves_the_key() {
        let app = AppState::new();
        let tab_a = {
            let mut data = app.app_data.write();
            data.preferences.mailink_expose_all = true;
            let mut win = WindowData::new("main".into());
            let mut ws = Workspace::new("Proj".into());
            let tab_a = ws.panes[0].tabs[0].id.clone();
            ws.panes[0].tabs[0].runtime = Some(AgentRuntime::Claude);
            let b = agent_tab("b");
            let tab_b = b.id.clone();
            ws.panes[0].tabs.push(b);
            // A prerequisite parked on an archived tab in ANOTHER workspace of the same window:
            // off the list, not gone — and the desktop's parked set is window-wide.
            let mut other = Workspace::new("Other".into());
            let mut archived = Tab::new("old".into());
            archived.archived_tasks.push(task("parked", "Migrate schema", None, None));
            other.archived_tabs.push(archived);

            ws.tasks.push(task("blocker", "Land the API", Some(&tab_b), None)); // todo, on B
            let mut done_dep = task("finished", "Old dep", Some(&tab_b), None);
            done_dep.status = "done".into();
            ws.tasks.push(done_dep);
            let mut waits = task("waits", "Wire the UI", Some(&tab_a), None);
            waits.blocked_by = vec!["blocker".into()];
            ws.tasks.push(waits);
            let mut freed = task("freed", "Ship it", Some(&tab_a), None);
            freed.blocked_by = vec!["finished".into()];
            ws.tasks.push(freed);
            let mut orphaned = task("orphaned", "Depends on nothing now", Some(&tab_a), None);
            orphaned.blocked_by = vec!["deleted-long-ago".into()];
            ws.tasks.push(orphaned);
            let mut parked_dep = task("parked-dep", "Needs the migration", Some(&tab_a), None);
            parked_dep.blocked_by = vec!["parked".into()];
            ws.tasks.push(parked_dep);
            let mut done_anyway = task("done-anyway", "Already shipped", Some(&tab_a), None);
            done_anyway.status = "done".into();
            done_anyway.blocked_by = vec!["blocker".into()];
            ws.tasks.push(done_anyway);
            let mut parked_row = task("parked-row", "Someday, after the API", Some(&tab_a), None);
            parked_row.status = "backlog".into();
            parked_row.blocked_by = vec!["blocker".into()];
            ws.tasks.push(parked_row);
            other.tasks.push(task("other-ws-dep", "Moved schema migration", None, None));
            let mut cross_ws = task("cross-ws", "Deploy after moved migration", Some(&tab_a), None);
            cross_ws.blocked_by = vec!["other-ws-dep".into()];
            ws.tasks.push(cross_ws);
            win.workspaces.push(ws);
            win.workspaces.push(other);
            data.windows.push(win);
            tab_a
        };
        let rows = tasks_for_tab(&app, &tab_a);
        let eff = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap()["effectiveStatus"].clone();
        // Stored `todo`, shown `blocked` — the desktop's dependency override, cross-tab.
        assert_eq!(eff("waits"), "blocked");
        assert_eq!(rows.iter().find(|r| r["id"] == "waits").unwrap()["status"], "todo", "the stored lane is untouched");
        assert_eq!(eff("freed"), "todo", "a finished prerequisite gates nothing");
        assert_eq!(eff("orphaned"), "todo", "an id that resolves to nothing is MET, not a permanent wedge");
        assert_eq!(eff("parked-dep"), "blocked", "an id parked on an archived tab — in any workspace of the window — is WAITING, not gone");
        assert_eq!(eff("done-anyway"), "done", "done is done whatever it was blocked by");
        assert_eq!(eff("parked-row"), "blocked", "no parked special-case, exactly like the desktop: a backlog row with an open dep shows blocked (and is still COUNTED parked, off its stored status)");
        assert_eq!(eff("cross-ws"), "blocked", "a live prerequisite in another workspace of the same window still blocks");

        // The peer's scenario: the blocker finishes on ITS tab, nothing on tab A's own rows
        // changes, and tab A's lock must still lift — so tab A's change key must move.
        let k0 = tab_change_key(&app, &tab_a).unwrap();
        {
            let mut data = app.app_data.write();
            let ws = &mut data.windows[0].workspaces[0];
            ws.tasks.iter_mut().find(|t| t.id == "blocker").unwrap().status = "done".into();
        }
        assert_ne!(tab_change_key(&app, &tab_a), Some(k0), "a lock lifting on tab A must wake tab A's socket");
        assert_eq!(
            tasks_for_tab(&app, &tab_a).iter().find(|r| r["id"] == "waits").unwrap()["effectiveStatus"],
            "todo"
        );
    }

    fn spec(title: &str, assign: bool) -> CreateSpec {
        CreateSpec { title: title.into(), detail: None, status: None, assign }
    }

    #[test]
    fn creating_from_the_phone_is_idempotent_by_title_and_files_and_adopts_like_the_desktop() {
        let (app, tab) = fixture();
        let designated = designated_set(&app);
        let mut data = app.app_data.write();
        let now = "2026-09-06T10:00:00.000Z";
        // New row, assigned, filed under an EXISTING workstream matched by normalized name.
        let w = create_in(&mut data, &designated, now, &tab, Some("auth  refactor"), vec![spec("Rotate keys", true)]).unwrap();
        assert_eq!(w.rows.len(), 1);
        let row = &w.rows[0];
        assert_eq!(row["origin"], "human", "the phone is the human");
        assert_eq!(row["tabId"], tab);
        assert_eq!(row["workstreamId"], "ws-1", "reused by normalized name, not created twice");
        assert_eq!(row["status"], "todo");
        assert_eq!(row["createdAt"], now);
        assert_eq!(w.tasks.len(), 5);
        assert_eq!(w.workstreams.len(), 1);
        let id = row["id"].as_str().unwrap().to_string();
        // Repeat → the same row, nothing added.
        let again = create_in(&mut data, &designated, now, &tab, None, vec![spec("rotate keys.", true)]).unwrap();
        assert_eq!(again.rows[0]["id"], id);
        assert_eq!(again.tasks.len(), 5, "idempotent by normalized title within the tab");
        // An unassigned, UNFINISHED duplicate ("Someday" is t3, loose in the backlog) is
        // ADOPTED by the tab when the incoming item is loose too (tier 3 of findDuplicate).
        let adopt = create_in(&mut data, &designated, now, &tab, None, vec![spec("Someday", true)]).unwrap();
        assert_eq!(adopt.rows[0]["id"], "t3");
        assert_eq!(adopt.rows[0]["tabId"], tab, "reclaimed from the backlog");
        assert_eq!(adopt.tasks.len(), 5);
        // The same tab restating its now-owned loose row UNDER a job files it (tier 2) and
        // creates the workstream on demand.
        let filed = create_in(&mut data, &designated, now, &tab, Some("Later"), vec![spec("Someday", true)]).unwrap();
        assert_eq!(filed.rows[0]["id"], "t3");
        assert_eq!(filed.rows[0]["workstream"], "Later", "the tab's loose row is filed under the named job");
        assert_eq!(filed.workstreams.len(), 2);
        assert_eq!(filed.tasks.len(), 5);
        // A DONE row in the backlog is never resurrected by a restated title: new row.
        {
            let ws = &mut data.windows[0].workspaces[0];
            let mut old = task("olddone", "Deploy to staging", None, None);
            old.status = "done".into();
            ws.tasks.push(old);
        }
        let fresh = create_in(&mut data, &designated, now, &tab, None, vec![spec("Deploy to staging", true)]).unwrap();
        assert_ne!(fresh.rows[0]["id"], "olddone", "a closed-out task is not re-owned because a new tab restated it");
        assert_eq!(fresh.rows[0]["status"], "todo");
        assert_eq!(fresh.tasks.len(), 7);
        // Two tabs each legitimately own "Write the tests" (t2 is this tab's); a released copy
        // sits first in the list. Restating it from THIS tab must hit this tab's row, not
        // re-own the released one — the tiered match, not first-in-list.
        {
            let ws = &mut data.windows[0].workspaces[0];
            ws.tasks.insert(0, task("released", "Write the test", None, None));
        }
        let mine = create_in(&mut data, &designated, now, &tab, None, vec![spec("Write the test", true)]).unwrap();
        assert_eq!(mine.rows[0]["id"], "t2", "exact same-tab match wins over a released twin earlier in the list");
        assert!(mine.tasks.iter().find(|t| t.id == "released").unwrap().tab_id.is_none(), "the released twin stays released");
        // assign:false leaves the row in the backlog of the tab's workspace.
        let loose = create_in(&mut data, &designated, now, &tab, None, vec![spec("Think about it", false)]).unwrap();
        assert!(loose.rows[0]["tabId"].is_null());
        // Validation.
        assert_eq!(
            create_in(&mut data, &designated, now, &tab, None, vec![CreateSpec { status: Some("urgent".into()), ..spec("x", true) }]).err(),
            Some(WriteError::BadStatus)
        );
        assert_eq!(create_in(&mut data, &designated, now, "no-such-tab", None, vec![spec("x", true)]).err(), Some(WriteError::NotFound));
        assert_eq!(create_in(&mut data, &designated, now, &tab, None, vec![spec("   ", true)]).err(), Some(WriteError::Empty));
    }

    #[test]
    fn updating_from_the_phone_stamps_and_stays_inside_the_gate() {
        let (app, tab) = fixture();
        {
            // Add an excluded tab holding a row the phone must not be able to touch.
            let mut data = app.app_data.write();
            let ws = &mut data.windows[0].workspaces[0];
            let mut secret = agent_tab("client-secrets");
            secret.mailink_excluded = true;
            let hidden = secret.id.clone();
            ws.panes[0].tabs.push(secret);
            ws.tasks.push(task("s1", "Rotate the prod DB password", Some(&hidden), None));
        }
        let designated = designated_set(&app);
        let mut data = app.app_data.write();
        let now = "2026-09-06T11:00:00.000Z";
        let w = update_in(&mut data, &designated, now, "t2", UpdatePatch { status: Some("done".into()), ..Default::default() }).unwrap();
        assert_eq!(w.rows[0]["status"], "done");
        assert_eq!(w.rows[0]["updatedAt"], now, "stamped here so every writer gets it");
        assert_eq!(w.rows[0]["createdAt"], "2026-09-06T00:00:00Z", "creation is history");
        let w = update_in(&mut data, &designated, now, "t2", UpdatePatch { title: Some("  Write the TESTS ".into()), ..Default::default() }).unwrap();
        assert_eq!(w.rows[0]["title"], "Write the TESTS");
        assert_eq!(w.tasks.iter().find(|t| t.id == "t2").unwrap().normalized_title, "write the tests", "dedup key follows the title");
        // The gate: a row on an excluded tab reads as not found, same as GET would say.
        assert_eq!(update_in(&mut data, &designated, now, "s1", UpdatePatch { status: Some("done".into()), ..Default::default() }).err(), Some(WriteError::NotFound));
        // Reassigning to a tab the phone can't see is refused; to nothing (backlog) is fine.
        let hidden = data.windows[0].workspaces[0].panes[0].tabs.iter().find(|t| t.name == "client-secrets").unwrap().id.clone();
        assert_eq!(update_in(&mut data, &designated, now, "t1", UpdatePatch { tab_id: Some(Some(hidden)), ..Default::default() }).err(), Some(WriteError::BadTarget));
        assert!(update_in(&mut data, &designated, now, "t1", UpdatePatch { tab_id: Some(None), ..Default::default() }).unwrap().rows[0]["tabId"].is_null());
        assert_eq!(update_in(&mut data, &designated, now, "t1", UpdatePatch { status: Some("later".into()), ..Default::default() }).err(), Some(WriteError::BadStatus));
        assert_eq!(update_in(&mut data, &designated, now, "nope", UpdatePatch::default()).err(), Some(WriteError::NotFound));
        let _ = tab;
    }

    #[test]
    fn starting_a_task_resolves_the_owning_window_and_stops_at_the_gate() {
        let (app, tab) = fixture();
        let hidden = {
            let mut data = app.app_data.write();
            let ws = &mut data.windows[0].workspaces[0];
            let mut secret = agent_tab("client-secrets");
            secret.mailink_excluded = true;
            let hidden = secret.id.clone();
            ws.panes[0].tabs.push(secret);
            ws.tasks.push(task("s1", "Rotate the prod DB password", Some(&hidden), None));
            hidden
        };
        // A row on a designated tab, and the unassigned backlog row, both resolve to the window
        // whose webview must type the notice.
        assert_eq!(window_for_task(&app, "t1").as_deref(), Some("main"));
        assert_eq!(window_for_task(&app, "t3").as_deref(), Some("main"), "an unassigned row is startable — it just tells nobody");
        // The gate: a row on an excluded tab is not found, exactly as the patch path answers.
        assert_eq!(window_for_task(&app, "s1"), None);
        assert_eq!(window_for_task(&app, "nope"), None);
        // A row on a tab that no longer exists is not startable either — nothing to tell.
        assert_eq!(window_for_task(&app, "t4"), None);
        let _ = (tab, hidden);
    }

    #[test]
    fn a_started_task_answers_with_its_row_including_an_unassigned_one() {
        // The row is how an UNASSIGNED task's move to Active reaches the phone at all: the WS
        // `tasks` event is keyed by tab, so a backlog row has no other channel.
        let (app, tab) = fixture();
        assert!(tab_change_keys(&app).get("").is_none(), "a backlog row is in no tab's change key");
        let row = task_row(&app, "t3").expect("the unassigned backlog row is visible");
        assert_eq!(row["id"], "t3");
        assert!(row["tabId"].is_null());
        assert_eq!(row["status"], "todo");
        {
            let mut data = app.app_data.write();
            data.windows[0].workspaces[0].tasks.iter_mut().find(|t| t.id == "t3").unwrap().status = "active".into();
        }
        assert_eq!(task_row(&app, "t3").unwrap()["status"], "active", "the row is read AFTER the write");
        // Gated exactly like every other read: an excluded tab's row is not found.
        {
            let mut data = app.app_data.write();
            let ws = &mut data.windows[0].workspaces[0];
            let mut secret = agent_tab("client-secrets");
            secret.mailink_excluded = true;
            let hidden = secret.id.clone();
            ws.panes[0].tabs.push(secret);
            ws.tasks.push(task("s1", "Rotate the prod DB password", Some(&hidden), None));
        }
        assert!(task_row(&app, "s1").is_none());
        assert!(task_row(&app, "nope").is_none());
        assert_eq!(task_row(&app, "t1").unwrap()["tabTitle"], "worker");
        let _ = tab;
    }

    #[test]
    fn iso_now_has_the_shape_the_frontend_stamps() {
        let s = iso_now();
        // 2026-09-06T10:00:00.000Z — 24 chars, T at 10, Z at the end, all-numeric elsewhere.
        assert_eq!(s.len(), 24, "{s}");
        assert_eq!(&s[10..11], "T");
        assert!(s.ends_with('Z'));
        assert!(s.starts_with("20"), "{s}");
    }

    #[test]
    fn the_board_groups_by_workspace_and_names_what_it_can() {
        let (app, _tab) = fixture();
        let b = board(&app);
        let ws = &b["workspaces"][0];
        assert_eq!(ws["workspace"], "Proj");
        assert_eq!(ws["windowLabel"], "main");
        assert_eq!(ws["overlord"], false);
        assert_eq!(ws["workstreams"][0]["name"], "Auth refactor");
        let tasks = ws["tasks"].as_array().unwrap();
        // t4 sits on a tab id that resolves to nothing — not designated, so not shown.
        assert_eq!(tasks.len(), 3, "the board carries the backlog; a row on an unknown tab is gated out");
        assert!(tasks.iter().all(|t| t["id"] != "t4"));
        let backlog = tasks.iter().find(|t| t["id"] == "t3").unwrap();
        assert!(backlog["tabId"].is_null());
    }

    #[test]
    fn the_board_honours_make_unavailable_in_mailink() {
        // The review's case: "Make unavailable in maiLink" is documented as a real gate. A task
        // on an excluded tab — title, detail, the tab's NAME — must not come back from /tasks,
        // and a workspace with nothing designated must not appear at all.
        let app = AppState::new();
        let (shown_tab, hidden_tab) = {
            let mut data = app.app_data.write();
            data.preferences.mailink_expose_all = true;
            let mut win = WindowData::new("main".into());
            let mut ws = Workspace::new("Proj".into());
            let shown = ws.panes[0].tabs[0].id.clone();
            ws.panes[0].tabs[0].runtime = Some(AgentRuntime::Claude);
            ws.panes[0].tabs[0].name = "public-work".into();
            let mut secret = agent_tab("client-secrets");
            secret.mailink_excluded = true;
            let hidden = secret.id.clone();
            ws.panes[0].tabs.push(secret);
            ws.tasks.push(task("ok", "Ship the thing", Some(&shown), None));
            let mut s = task("s1", "Rotate the prod DB password", Some(&hidden), None);
            s.detail = Some("root password is in vault X".into());
            ws.tasks.push(s);
            ws.tasks.push(task("loose", "Backlog item", None, None));
            win.workspaces.push(ws);
            // A whole workspace with no designated tab: a plain shell, no runtime.
            let mut private = Workspace::new("Personal".into());
            private.tasks.push(task("p1", "Taxes", None, None));
            win.workspaces.push(private);
            data.windows.push(win);
            (shown, hidden)
        };
        let b = board(&app);
        let text = b.to_string();
        assert!(!text.contains("client-secrets"), "an excluded tab's name leaked");
        assert!(!text.contains("Rotate the prod DB"), "an excluded tab's task leaked");
        assert!(!text.contains("vault X"), "an excluded tab's task detail leaked");
        assert!(!text.contains("Personal") && !text.contains("Taxes"), "an undesignated workspace leaked");
        let wss = b["workspaces"].as_array().unwrap();
        assert_eq!(wss.len(), 1);
        let ids: Vec<&str> = wss[0]["tasks"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec!["ok", "loose"], "the designated tab's row and the unassigned backlog row, in board order");
        // The per-tab paths are gated by their callers, but the excluded tab's NAME must not
        // resolve through them either.
        assert!(tasks_for_tab(&app, &hidden_tab)[0]["tabTitle"].is_null());
        assert_eq!(tasks_for_tab(&app, &shown_tab)[0]["tabTitle"], "public-work");
    }
}
