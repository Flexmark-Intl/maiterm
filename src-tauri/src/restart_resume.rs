//! Agents that are working when maiTerm quits carry on after it starts again (docs/follow-ups.md
//! §6.4). At shutdown every tab whose agent is working gets a follow-up on `Tab.follow_ups`; the
//! next launch delivers it through the ordinary follow-up gate once the agent is back.
//!
//! Marked HERE, in Rust, because a Dock quit and the deploy script's AppleEvent never reach a
//! webview: `run_shutdown_cleanup` is the one place every quit passes.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::Value;

use crate::state::app_state::{AgentSessionInfo, AgentSessionState, AppState};
use crate::state::workspace::{FollowUp, FollowUpDue, Tab};
use crate::state::AppData;

/// `FollowUpDue::label` of a restart note. With `author: "maiterm"` it is what tells one from any
/// other follow-up; the kind stays `at`, which every older build can deliver. The frontend's
/// `isRestartNote` (followUps/model.ts) matches the same two.
pub const LABEL: &str = "restart";
/// Later than this, what the agent was doing is no longer "in progress".
const EXPIRES_SECS: i64 = 12 * 3600;
const MAX_NAMED: usize = 8;
const MAX_NAME_CHARS: usize = 120;

/// The human answered "quit without resuming" for the quit now under way.
static SKIP: AtomicBool = AtomicBool::new(false);

/// Notes this process wrote, and when. The passes of one way out come within seconds of each
/// other; an older one is left from an attempt that didn't end the process (an update whose
/// relaunch failed), and says nothing about what its agent is doing now.
static WRITTEN: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());
const ONE_WAY_OUT: Duration = Duration::from_secs(120);

pub fn set_skip(skip: bool) {
    SKIP.store(skip, Ordering::SeqCst);
}

/// A subagent or background command still running after its session's turn ended.
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundTask {
    pub id: String,
    pub subagent: bool,
    pub name: String,
}

/// The running `background_tasks` of a Claude `Stop` / `SubagentStop` (2.1.355), without
/// `stopping`: a stopping subagent still lists itself. None when the event has no such field.
fn running_tasks(event: &Value, stopping: &str) -> Option<Vec<BackgroundTask>> {
    let list = event.get("background_tasks")?.as_array()?;
    let text = |t: &Value, k: &str| t.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    Some(
        list.iter()
            .filter(|t| matches!(text(t, "status").as_str(), "running" | "pending"))
            .map(|t| {
                let description = text(t, "description");
                let name = if description.is_empty() { text(t, "command") } else { description };
                BackgroundTask { id: text(t, "id"), subagent: text(t, "type") == "subagent", name }
            })
            .filter(|t| stopping.is_empty() || t.id != stopping)
            .collect(),
    )
}

/// A turn ended: what it left running. An event that doesn't say leaves no claim.
pub fn turn_ended(state: &AppState, session_id: &str, event: &Value) {
    store(state, session_id, running_tasks(event, "").unwrap_or_default());
}

pub fn subagent_ended(state: &AppState, session_id: &str, agent_id: &str, event: &Value) {
    if let Some(tasks) = running_tasks(event, agent_id) {
        store(state, session_id, tasks);
    }
}

/// The process behind this session ended, a new one took it over, or a new turn began: that
/// turn's own end says what is running, and one stopped with Esc never says.
pub fn forget(state: &AppState, session_id: &str) {
    if !state.agent_background_tasks.read().contains_key(session_id) {
        return;
    }
    state.agent_background_tasks.write().remove(session_id);
}

fn store(state: &AppState, session_id: &str, tasks: Vec<BackgroundTask>) {
    if session_id.is_empty() {
        return;
    }
    let mut all = state.agent_background_tasks.write();
    if tasks.is_empty() {
        all.remove(session_id);
    } else {
        all.insert(session_id.to_string(), tasks);
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Work {
    MidTurn,
    /// At a permission prompt or a question.
    Waiting,
    /// Its turn is over; only these were still running.
    Background(Vec<BackgroundTask>),
}

fn work_of(session: &AgentSessionInfo, background: Option<&Vec<BackgroundTask>>) -> Option<Work> {
    if session.pending_question.is_some() || session.state == AgentSessionState::WaitingPermission {
        return Some(Work::Waiting);
    }
    if session.state == AgentSessionState::Active {
        return Some(Work::MidTurn);
    }
    background.filter(|b| !b.is_empty()).map(|b| Work::Background(b.clone()))
}

/// Whether something other than the tab's own shell has its terminal. A session record outlives an
/// agent that never said goodbye (its ssh dropped, it was killed): the tab is then back at a shell
/// prompt, or has no shell. Can't tell reads as an agent: a wrong note costs a turn, a missing one
/// drops work.
fn terminal_in_use(state: &AppState, tab_id: &str) -> bool {
    let Some(pty) = state.tab_pty_map.read().get(tab_id).cloned() else { return false };
    let Some(shell) = crate::pty::pty_child_pid_of(state, &pty) else { return false };
    crate::pty::shell_holds_tty(shell) != Some(true)
}

/// Tab id → what its agent is doing, for every tab whose agent is working now. `in_use` is
/// `terminal_in_use`, asked with no lock held.
fn working_tabs(state: &AppState, in_use: impl Fn(&str) -> bool) -> HashMap<String, Work> {
    let mut working = by_session(state);
    working.retain(|tab, _| in_use(tab));
    working
}

fn by_session(state: &AppState) -> HashMap<String, Work> {
    let sessions = state.agent_sessions.read();
    let seen = state.agent_session_seen.read();
    let background = state.agent_background_tasks.read();
    // A tab can hold a leftover record beside its running agent's: the one heard from last counts.
    let mut current: HashMap<&str, (&String, &AgentSessionInfo)> = Default::default();
    for (id, s) in sessions.iter() {
        let newer = current.get(s.tab_id.as_str()).is_none_or(|(other, _)| seen.get(id) > seen.get(*other));
        if newer {
            current.insert(&s.tab_id, (id, s));
        }
    }
    current
        .into_iter()
        .filter_map(|(tab, (id, s))| work_of(s, background.get(id)).map(|w| (tab.to_string(), w)))
        .collect()
}

/// A Hive's coordinator is already owed a digest after a restart (`hive/owed.rs`).
fn wants_note(tab: &Tab) -> bool {
    tab.hive_role.as_deref() != Some(crate::hive::ROLE_COORDINATOR)
}

fn live_tabs(data: &mut AppData) -> impl Iterator<Item = &mut Tab> {
    data.windows
        .iter_mut()
        .flat_map(|w| w.workspaces.iter_mut())
        .flat_map(|ws| ws.panes.iter_mut())
        .flat_map(|p| p.tabs.iter_mut())
}

/// How many agents would carry on after a quit now: the ones working, and any still holding a note
/// from the last one. 0 while the feature is off.
pub fn resume_count(state: &AppState) -> usize {
    // The quit withdraws these first, so counting them would ask about agents that won't carry on.
    withdraw_stale(state);
    count(state, |tab| terminal_in_use(state, tab))
}

fn count(state: &AppState, in_use: impl Fn(&str) -> bool) -> usize {
    if !state.app_data.read().preferences.restart_resume_live() {
        return 0;
    }
    let working = working_tabs(state, in_use);
    let data = state.app_data.read();
    data.windows
        .iter()
        .flat_map(|w| w.workspaces.iter())
        .flat_map(|ws| ws.panes.iter())
        .flat_map(|p| p.tabs.iter())
        .filter(|t| t.follow_ups.iter().any(is_note) || (wants_note(t) && working.contains_key(&t.id)))
        .count()
}

/// Leave a note on every tab whose agent is working. Call before anything stops a shell and
/// before the final flush. Safe to call twice on one way out: a tab holds one note, a later call
/// replaces it, and a tab that has gone quiet since keeps the one it has.
pub fn mark_working_agents(state: &Arc<AppState>) {
    if SKIP.load(Ordering::SeqCst) {
        // Theirs from the last quit too: not told yet, they would carry on after this one.
        live_tabs(&mut state.app_data.write()).for_each(|t| t.follow_ups.retain(|f| !is_note(f)));
        log::info!("restart-resume: the human chose to quit without resuming agents");
        return;
    }
    withdraw_stale(state);
    mark(state, |tab| terminal_in_use(state, tab));
}

fn withdraw_stale(state: &AppState) {
    // Let go of before `app_data` is taken: `mark` takes them the other way round.
    let stale: Vec<String> = {
        let mut written = WRITTEN.lock();
        let (old, recent): (Vec<_>, Vec<_>) = written.drain(..).partition(|(_, at)| at.elapsed() > ONE_WAY_OUT);
        *written = recent;
        old.into_iter().map(|(id, _)| id).collect()
    };
    if stale.is_empty() {
        return;
    }
    live_tabs(&mut state.app_data.write()).for_each(|t| t.follow_ups.retain(|f| !stale.contains(&f.id)));
}

fn mark(state: &AppState, in_use: impl Fn(&str) -> bool) {
    if !state.app_data.read().preferences.restart_resume_live() {
        return;
    }
    let working = working_tabs(state, in_use);
    let now = unix_now();
    let mut data = state.app_data.write();
    let mut marked = 0;
    for tab in live_tabs(&mut data) {
        let Some(work) = working.get(&tab.id).filter(|_| wants_note(tab)) else { continue };
        tab.follow_ups.retain(|f| !is_note(f));
        let note = note(work, now);
        WRITTEN.lock().push((note.id.clone(), Instant::now()));
        tab.follow_ups.push(note);
        marked += 1;
    }
    log::info!("restart-resume: {marked} working agent(s) will be told to carry on after the restart");
}

pub fn is_note(f: &FollowUp) -> bool {
    f.author == "maiterm" && f.due.label.as_deref() == Some(LABEL)
}

fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn note(work: &Work, now: i64) -> FollowUp {
    let at = crate::mail::iso(now);
    FollowUp {
        id: uuid::Uuid::new_v4().to_string(),
        text: note_text(work),
        due: FollowUpDue { kind: "at".into(), at: Some(at.clone()), label: Some(LABEL.into()), ..Default::default() },
        author: "maiterm".into(),
        created_at: at,
        expires_at: Some(crate::mail::iso(now + EXPIRES_SECS)),
    }
}

fn named(tasks: &[BackgroundTask]) -> String {
    let mut lines: Vec<String> = tasks
        .iter()
        .take(MAX_NAMED)
        .map(|t| {
            let one_line = t.name.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut name: String = one_line.chars().take(MAX_NAME_CHARS).collect();
            if name.len() < one_line.len() {
                name.push('…');
            }
            format!("- {}: {name}", if t.subagent { "subagent" } else { "command" })
        })
        .collect();
    if tasks.len() > MAX_NAMED {
        lines.push(format!("- and {} more", tasks.len() - MAX_NAMED));
    }
    lines.join("\n")
}

fn note_text(work: &Work) -> String {
    let what = match work {
        Work::MidTurn => "You were in the middle of a turn. Carry on where you left off, and check whether your last step finished before you repeat it. Any subagents or background commands you had running stopped too: resume the subagents by messaging them, and start a command again only if you still need it.".to_string(),
        Work::Waiting => "You were waiting for your human to answer a prompt, and that prompt is gone. Nothing was approved or answered: carry on, and ask again if you still need it.".to_string(),
        Work::Background(tasks) => format!(
            "Your turn was over, but these were still running for you and stopped with it:\n{}\nResume a subagent by messaging it. Start a command again only if you still need its result, and check first whether it had finished.",
            named(tasks)
        ),
    };
    format!(
        "{what}\nIf you started this restart yourself (a deploy, an update, restartMaiterm), it is done: check its result, and don't run it again.\nIf your human had stopped you or asked for something else, follow that instead. If nothing of yours was interrupted, there is nothing to do."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::workspace::{Pane, WindowData, Workspace};
    use serde_json::json;

    fn app(tabs: &[&str]) -> Arc<AppState> {
        let state = AppState::new();
        {
            let mut d = state.app_data.write();
            d.preferences.overlord_enabled = true;
            let mut ws = Workspace::new("W".into());
            let mut pane = Pane::new("P".into());
            pane.tabs = tabs
                .iter()
                .map(|id| {
                    let mut t = Tab::new((*id).to_string());
                    t.id = (*id).to_string();
                    t
                })
                .collect();
            ws.panes = vec![pane];
            let mut win = WindowData::new("main".into());
            win.workspaces = vec![ws];
            d.windows = vec![win];
        }
        Arc::new(state)
    }

    fn session(state: &AppState, id: &str, tab: &str, s: AgentSessionState) {
        state.agent_sessions.write().insert(id.into(), AgentSessionInfo::for_test(tab, s));
        state.agent_session_seen.write().insert(id.into(), Instant::now());
    }

    fn notes(state: &AppState, tab: &str) -> Vec<FollowUp> {
        let mut d = state.app_data.write();
        let found = live_tabs(&mut d).find(|t| t.id == tab).unwrap().follow_ups.clone();
        found.into_iter().filter(is_note).collect()
    }

    fn bg(id: &str, kind: &str, status: &str) -> Value {
        json!({ "id": id, "type": kind, "status": status, "description": format!("the {id} job"), "command": "x" })
    }

    #[test]
    fn marks_working_agents_and_leaves_idle_ones() {
        let state = app(&["busy", "asking", "idle", "shell"]);
        session(&state, "s1", "busy", AgentSessionState::Active);
        session(&state, "s2", "asking", AgentSessionState::WaitingPermission);
        session(&state, "s3", "idle", AgentSessionState::Stopped);
        assert_eq!(count(&state, |_| true), 2);
        mark(&state, |_| true);
        assert!(notes(&state, "busy")[0].text.starts_with("You were in the middle of a turn"));
        assert!(notes(&state, "asking")[0].text.starts_with("You were waiting for your human"));
        assert!(notes(&state, "idle").is_empty());
        assert!(notes(&state, "shell").is_empty());
        let n = &notes(&state, "busy")[0];
        assert_eq!(n.due.kind, "at", "an older build has to be able to deliver it");
        assert!(n.expires_at.as_ref().unwrap() > n.due.at.as_ref().unwrap());
    }

    #[test]
    fn a_second_quit_replaces_the_note_and_never_clears_an_undelivered_one() {
        let state = app(&["a", "b"]);
        session(&state, "s1", "a", AgentSessionState::Active);
        session(&state, "s2", "b", AgentSessionState::Active);
        mark(&state, |_| true);
        let first = notes(&state, "a")[0].id.clone();
        let kept = notes(&state, "b")[0].id.clone();
        state.agent_sessions.write().remove("s2");
        assert_eq!(count(&state, |_| true), 2, "a note not delivered yet still counts");
        mark(&state, |_| true);
        assert_eq!(notes(&state, "a").len(), 1);
        assert_ne!(notes(&state, "a")[0].id, first);
        assert_eq!(notes(&state, "b")[0].id, kept);
    }

    #[test]
    fn other_follow_ups_stay() {
        let state = app(&["a"]);
        session(&state, "s1", "a", AgentSessionState::Active);
        let mut own = note(&Work::MidTurn, 0);
        own.author = "agent".into();
        live_tabs(&mut state.app_data.write()).next().unwrap().follow_ups.push(own.clone());
        mark(&state, |_| true);
        mark(&state, |_| true);
        let mut d = state.app_data.write();
        let list = &live_tabs(&mut d).next().unwrap().follow_ups;
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, own.id);
    }

    #[test]
    fn off_marks_nobody() {
        for turn_off in [
            (|p| p.overlord_enabled = false) as fn(&mut crate::state::Preferences),
            |p| p.follow_ups_enabled = false,
            |p| p.restart_resume_agents = false,
        ] {
            let state = app(&["a"]);
            session(&state, "s1", "a", AgentSessionState::Active);
            turn_off(&mut state.app_data.write().preferences);
            assert_eq!(count(&state, |_| true), 0);
            mark(&state, |_| true);
            assert!(notes(&state, "a").is_empty());
        }
    }

    #[test]
    fn a_hive_coordinator_is_left_to_its_digest_and_a_worker_is_marked() {
        let state = app(&["queen", "worker"]);
        for (t, role) in live_tabs(&mut state.app_data.write()).zip([crate::hive::ROLE_COORDINATOR, crate::hive::ROLE_WORKER]) {
            t.hive_role = Some(role.into());
        }
        session(&state, "s1", "queen", AgentSessionState::Active);
        session(&state, "s2", "worker", AgentSessionState::Active);
        mark(&state, |_| true);
        assert!(notes(&state, "queen").is_empty());
        assert_eq!(notes(&state, "worker").len(), 1);
    }

    #[test]
    fn a_leftover_session_record_does_not_make_an_idle_agent_look_busy() {
        let state = app(&["a"]);
        session(&state, "old", "a", AgentSessionState::Active);
        session(&state, "new", "a", AgentSessionState::Stopped);
        let base = Instant::now();
        state.agent_session_seen.write().insert("old".into(), base);
        state.agent_session_seen.write().insert("new".into(), base + Duration::from_secs(5));
        assert_eq!(count(&state, |_| true), 0);
    }

    #[test]
    fn background_work_after_the_turn_counts_until_it_ends() {
        let state = app(&["a"]);
        session(&state, "s1", "a", AgentSessionState::Stopped);
        turn_ended(&state, "s1", &json!({ "background_tasks": [bg("a1", "subagent", "running"), bg("b1", "shell", "running"), bg("b2", "shell", "completed")] }));
        mark(&state, |_| true);
        let text = &notes(&state, "a")[0].text;
        assert!(text.contains("- subagent: the a1 job\n- command: the b1 job\n"), "{text}");
        assert!(!text.contains("b2"), "{text}");

        // The stopping subagent still lists itself.
        subagent_ended(&state, "s1", "a1", &json!({ "background_tasks": [bg("a1", "subagent", "running")] }));
        assert!(working_tabs(&state, |_| true).is_empty());
    }

    #[test]
    fn an_event_without_the_list() {
        let state = app(&["a"]);
        session(&state, "s1", "a", AgentSessionState::Stopped);
        let running = json!({ "background_tasks": [bg("a1", "subagent", "running")] });
        turn_ended(&state, "s1", &running);
        subagent_ended(&state, "s1", "zz", &json!({}));
        assert_eq!(count(&state, |_| true), 1, "a subagent's end that doesn't say changes nothing");
        turn_ended(&state, "s1", &json!({}));
        assert_eq!(count(&state, |_| true), 0, "a turn's end that doesn't say claims nothing");
        turn_ended(&state, "s1", &running);
        forget(&state, "s1");
        assert_eq!(count(&state, |_| true), 0);
    }

    #[test]
    fn a_session_record_without_its_agent_is_not_work() {
        let state = app(&["dropped", "live"]);
        session(&state, "s1", "dropped", AgentSessionState::Active);
        session(&state, "s2", "live", AgentSessionState::Active);
        mark(&state, |tab| tab == "live");
        assert!(notes(&state, "dropped").is_empty());
        assert_eq!(notes(&state, "live").len(), 1);
        assert!(!terminal_in_use(&state, "live"), "no shell in this test, so nothing runs there");
    }

    #[test]
    fn a_note_from_an_attempt_that_did_not_quit_is_withdrawn_and_one_from_the_last_run_stays() {
        let state = app(&["now-idle", "last-run"]);
        session(&state, "s1", "now-idle", AgentSessionState::Active);
        mark(&state, |_| true);
        let mine = notes(&state, "now-idle")[0].id.clone();
        live_tabs(&mut state.app_data.write()).nth(1).unwrap().follow_ups.push(note(&Work::MidTurn, 0));
        withdraw_stale(&state);
        assert_eq!(notes(&state, "now-idle").len(), 1, "the same way out");
        let Some(long_ago) = Instant::now().checked_sub(ONE_WAY_OUT * 2) else { return };
        WRITTEN.lock().iter_mut().filter(|(id, _)| *id == mine).for_each(|(_, at)| *at = long_ago);
        assert_eq!(resume_count(&state), 1, "the quit question counts what the quit will keep");
        assert!(notes(&state, "now-idle").is_empty());
        assert_eq!(notes(&state, "last-run").len(), 1);
    }

    #[test]
    fn declining_clears_notes_from_the_last_quit_too() {
        let state = app(&["a"]);
        live_tabs(&mut state.app_data.write()).next().unwrap().follow_ups.push(note(&Work::MidTurn, 0));
        set_skip(true);
        mark_working_agents(&state);
        set_skip(false);
        assert!(notes(&state, "a").is_empty());
    }
}
