//! 1:1 Agent Bridges: who is paired with whom (docs/cross-window-bridge.md §3).
//!
//! `Tab.agent_bridge` on BOTH tabs is the record, and this module is the only writer of the
//! pairing: every change writes both ends under one state lock, so two windows can't each pair the
//! same tab, and no tab is left pointing at one that moved on. Each window keeps a memory of its own
//! tabs' bridges (`agentBridge.svelte.ts`), and learns of changes from what these functions return:
//! the calling window from the command's result, the others from `agent-bridge-changed`.
//!
//! A pairing counts only while both ends are in some window's panes and name each other. An
//! archived tab is gone for this purpose; its record stays on it, so restoring it brings the bridge
//! back if its partner still names it. So every WRITE reaches archived tabs too: one left naming a
//! tab that has since been paired with another would come back bridged one way.
//!
//! A window's memory can still fall behind (it was reloading, or missed an event). It re-reads these
//! records with `bridge_state` when a connect is refused and when a tab changes id or comes back.

use crate::state::{AgentBridge, AppData, AppState, Tab};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tauri::{Emitter, State};

pub(crate) const CHANGED_EVENT: &str = "agent-bridge-changed";
/// What this module asks of another window. Never `claude-code-tool`: `tools/call` doesn't validate
/// tool names, so a verb there is any agent's to call.
const REQUEST_EVENT: &str = "agent-bridge-request";
/// How long the recipient's window has to take a message (§4).
const CLAIM_TIMEOUT: Duration = Duration::from_secs(15);

/// `bridge_connect`'s refusal when a side's partner is no longer the one the human was shown.
/// The frontend matches it, so it is a code, not a sentence.
pub(crate) const PARTNERS_CHANGED: &str = "bridge_partners_changed";

/// The other end of a bridge, as a window that may not hold that tab needs to show it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BridgePartner {
    pub tab_id: String,
    pub name: String,
    pub workspace_name: String,
    pub window_label: String,
    pub window_name: String,
}

/// What happened to ONE tab's bridge, for the window that holds the tab.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BridgeChange {
    Connected {
        tab_id: String,
        bridge: AgentBridge,
        partner: BridgePartner,
        /// The pair was new. False: the same two reconnected, so nobody is introduced again.
        fresh: bool,
        /// Name of the agent this tab was bridged with until now.
        replaced: Option<String>,
    },
    Closed { tab_id: String, partner_tab_id: String },
    /// Still bridged with the same agent, whose tab has a new id (a reload) or a new window.
    PartnerMoved { tab_id: String, old_partner_tab_id: String, partner: BridgePartner },
    /// Its partner in another window went into the archive or came back: read `bridge_state` again.
    Stale { tab_id: String },
}

/// A change and the window it is for.
#[derive(Debug, Clone)]
pub struct Addressed {
    pub window: String,
    pub change: BridgeChange,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ConnectRequest {
    pub caller_tab_id: String,
    pub target_tab_id: String,
    /// Each side's live partner as the human was shown it. Anything else refuses the connect.
    pub expected_caller_partner: Option<String>,
    pub expected_target_partner: Option<String>,
    /// How each end is named to the other.
    pub caller_label: String,
    pub target_label: String,
    pub caller_session_id: Option<String>,
    pub target_session_id: Option<String>,
    /// The target is a fork just made for this bridge.
    #[serde(default)]
    pub fork: bool,
}

/// What an unnamed window is called, as the "Move to Window" menus do (`windowLabel`,
/// windowMove.ts).
fn window_name(data: &AppData, index: usize) -> String {
    let w = &data.windows[index];
    if let Some(n) = w.name.as_ref().filter(|n| !n.is_empty()) {
        return n.clone();
    }
    match w.active_workspace_id.as_ref().and_then(|id| w.workspaces.iter().find(|ws| &ws.id == id)) {
        Some(ws) => format!("Window {} — {}", index + 1, ws.name),
        None => format!("Window {}", index + 1),
    }
}

/// A tab in some window's panes, described for the other end of its bridge.
fn describe(data: &AppData, tab_id: &str) -> Option<BridgePartner> {
    data.windows.iter().enumerate().find_map(|(i, w)| {
        w.workspaces.iter().find_map(|ws| {
            let tab = ws.panes.iter().flat_map(|p| &p.tabs).find(|t| t.id == tab_id)?;
            Some(BridgePartner {
                tab_id: tab.id.clone(),
                name: tab.name.clone(),
                workspace_name: ws.name.clone(),
                window_label: w.label.clone(),
                window_name: window_name(data, i),
            })
        })
    })
}

fn find<'a>(data: &'a AppData, tab_id: &str) -> Option<&'a Tab> {
    data.windows
        .iter()
        .flat_map(|w| &w.workspaces)
        .flat_map(|ws| &ws.panes)
        .flat_map(|p| &p.tabs)
        .find(|t| t.id == tab_id)
}

/// Every tab with the label of its window, archived ones included.
fn all_tabs(data: &AppData) -> impl Iterator<Item = (&str, &Tab)> {
    data.windows.iter().flat_map(|w| {
        w.workspaces
            .iter()
            .flat_map(|ws| ws.panes.iter().flat_map(|p| &p.tabs).chain(&ws.archived_tabs))
            .map(move |t| (w.label.as_str(), t))
    })
}

/// A tab in a pane or an archive.
fn find_mut<'a>(data: &'a mut AppData, tab_id: &str) -> Option<&'a mut Tab> {
    data.windows
        .iter_mut()
        .flat_map(|w| &mut w.workspaces)
        .flat_map(|ws| ws.panes.iter_mut().flat_map(|p| &mut p.tabs).chain(&mut ws.archived_tabs))
        .find(|t| t.id == tab_id)
}

fn recorded_partner<'a>(data: &'a AppData, tab_id: &str) -> Option<&'a str> {
    Some(find(data, tab_id)?.agent_bridge.as_ref()?.partner_tab_id.as_str())
}

/// The tab this one is really bridged with: present, and naming it back.
pub(crate) fn live_partner(data: &AppData, tab_id: &str) -> Option<String> {
    let partner = recorded_partner(data, tab_id)?;
    (partner != tab_id && recorded_partner(data, partner) == Some(tab_id)).then(|| partner.to_string())
}

/// Clear the record of every tab `stale` picks (given its id and the partner it names), and say so
/// to its window.
fn clear_ends(data: &mut AppData, stale: impl Fn(&str, &str) -> bool) -> Vec<Addressed> {
    let found: Vec<(String, String, String)> = all_tabs(data)
        .filter_map(|(w, t)| Some((w.to_string(), t.id.clone(), t.agent_bridge.as_ref()?.partner_tab_id.clone())))
        .filter(|(_, tab, partner)| stale(tab, partner))
        .collect();
    found
        .into_iter()
        .map(|(window, tab_id, partner_tab_id)| {
            if let Some(t) = find_mut(data, &tab_id) {
                t.agent_bridge = None;
            }
            Addressed { window, change: BridgeChange::Closed { tab_id, partner_tab_id } }
        })
        .collect()
}

/// Pair two tabs, closing the bridges they had. Nothing changes on a refusal.
pub(crate) fn connect(data: &mut AppData, r: &ConnectRequest) -> Result<Vec<Addressed>, String> {
    let (caller, target) = (r.caller_tab_id.as_str(), r.target_tab_id.as_str());
    if caller == target {
        return Err("Cannot bridge a tab to itself.".to_string());
    }
    let caller_info = describe(data, caller).ok_or("Caller tab not found.")?;
    let target_info = describe(data, target).ok_or("Target tab not found.")?;
    crate::hive::refuse_request(
        data,
        if r.fork { "bridge_fork" } else { "bridge_connect" },
        &serde_json::json!({ "caller_tab_id": caller, "target_tab_id": target }),
    )?;
    let (caller_old, target_old) = (live_partner(data, caller), live_partner(data, target));
    if caller_old != r.expected_caller_partner || target_old != r.expected_target_partner {
        return Err(PARTNERS_CHANGED.to_string());
    }
    let fresh = caller_old.as_deref() != Some(target);
    let turn = |data: &AppData, id: &str| match find(data, id).and_then(|t| t.agent_bridge.as_ref()) {
        Some(b) if !fresh => b.turn,
        _ => 0,
    };
    let (caller_turn, target_turn) = (turn(data, caller), turn(data, target));
    let name_of = |id: &Option<String>| id.as_deref().filter(|_| fresh).and_then(|id| find(data, id)).map(|t| t.name.clone());
    let (caller_replaced, target_replaced) = (name_of(&caller_old), name_of(&target_old));

    // Whoever else names either of them, its old partner first of all.
    let mut out = clear_ends(data, |tab, partner| tab != caller && tab != target && (partner == caller || partner == target));
    let ends = [
        (target, caller, &r.caller_label, &r.caller_session_id, if r.fork { "fork" } else { "peer" }, target_turn, &target_info, &caller_info, target_replaced),
        (caller, target, &r.target_label, &r.target_session_id, "caller", caller_turn, &caller_info, &target_info, caller_replaced),
    ];
    for (id, partner_id, label, session, role, turn, info, partner, replaced) in ends {
        let bridge = AgentBridge {
            partner_tab_id: partner_id.to_string(),
            partner_label: label.clone(),
            partner_session_id: session.clone(),
            role: role.to_string(),
            turn,
        };
        if let Some(t) = find_mut(data, id) {
            t.agent_bridge = Some(bridge.clone());
        }
        out.push(Addressed {
            window: info.window_label.clone(),
            change: BridgeChange::Connected { tab_id: id.to_string(), bridge, partner: partner.clone(), fresh, replaced },
        });
    }
    Ok(out)
}

/// Close `tab_id`'s bridge: its own end, whoever it names by now (its partner may have just been
/// reloaded under a new id), and every end that names it. It may be gone already (a closing tab).
pub(crate) fn disconnect(data: &mut AppData, tab_id: &str) -> Vec<Addressed> {
    clear_ends(data, |tab, partner| tab == tab_id || partner == tab_id)
}

/// A reload replaced `old` with `new`, which already carries its record: point the partner at the
/// new id. The original's own record is cleared by `release_moved_claims`, in the same write.
pub(crate) fn remap(data: &mut AppData, old: &str, new: &str) -> Option<Addressed> {
    let partner = recorded_partner(data, new)?.to_string();
    find_mut(data, &partner)?.agent_bridge.as_mut().filter(|b| b.partner_tab_id == old)?.partner_tab_id = new.to_string();
    partner_moved(data, new, old)
}

/// For the window of `tab_id`'s partner: where the partner finds `tab_id` now.
fn partner_moved(data: &AppData, tab_id: &str, old_id: &str) -> Option<Addressed> {
    let partner = live_partner(data, tab_id)?;
    Some(Addressed {
        window: describe(data, &partner)?.window_label,
        change: BridgeChange::PartnerMoved { tab_id: partner, old_partner_tab_id: old_id.to_string(), partner: describe(data, tab_id)? },
    })
}

/// These tabs went to another window and keep their bridges.
pub(crate) fn moved(data: &AppData, tab_ids: &[String]) -> Vec<Addressed> {
    tab_ids.iter().filter_map(|id| partner_moved(data, id, id)).collect()
}

/// For the window of `tab_id`'s partner, when that isn't `label`: `tab_id` is about to be archived,
/// or was just restored. The record stays, but whether it counts has changed.
pub(crate) fn stale_partner(data: &AppData, tab_id: &str, label: &str) -> Option<Addressed> {
    let partner = live_partner(data, tab_id)?;
    let window = describe(data, &partner)?.window_label;
    (window != label).then_some(Addressed { window, change: BridgeChange::Stale { tab_id: partner } })
}

/// These tabs are gone for good (closed, or with their workspace or window): close every bridge
/// into them.
pub(crate) fn release(data: &mut AppData, gone: &[String]) -> Vec<Addressed> {
    let gone: HashSet<&str> = gone.iter().map(String::as_str).collect();
    clear_ends(data, |_, partner| gone.contains(partner))
}

/// Clear every pairing that isn't one: the partner is in no window, or doesn't name this tab back,
/// or is the tab itself. Run where state arrives whole (load, import), before any window reads it.
pub(crate) fn sanitize(data: &mut AppData) -> usize {
    let orphans: Vec<String> = data
        .windows
        .iter()
        .flat_map(|w| &w.workspaces)
        .flat_map(|ws| &ws.panes)
        .flat_map(|p| &p.tabs)
        .filter(|t| t.agent_bridge.is_some() && live_partner(data, &t.id).is_none())
        .map(|t| t.id.clone())
        .collect();
    for id in &orphans {
        if let Some(t) = find_mut(data, id) {
            t.agent_bridge = None;
        }
    }
    orphans.len()
}

/// Tell every window that holds a changed tab, the calling one included. For changes no bridge
/// command asked for: a window that already knows ignores it.
pub(crate) fn publish_all(app: &tauri::AppHandle, changes: impl IntoIterator<Item = Addressed>) {
    for a in changes {
        if let Err(e) = app.emit_to(&a.window, CHANGED_EVENT, &a.change) {
            log::error!("agent_bridge: could not tell window {}: {e}", a.window);
        }
    }
}

/// Tell the windows that hold the changed tabs, except `caller`, which has them from its command's
/// result (telling it twice would introduce the agents twice).
fn publish(app: &tauri::AppHandle, caller: &str, changes: Vec<Addressed>) -> Vec<BridgeChange> {
    let (mine, others): (Vec<_>, Vec<_>) = changes.into_iter().partition(|a| a.window == caller);
    publish_all(app, others);
    mine.into_iter().map(|a| a.change).collect()
}

/// A failed save is logged, not returned: the change is made and in memory, the next save writes it,
/// and an error would tell the caller that nothing happened.
fn persist(data: &AppData) {
    if let Err(e) = crate::state::save_state(data) {
        log::error!("agent_bridge: could not save: {e}");
    }
}

/// Pair two agents' tabs. Returns what changed for the calling window's own tabs.
#[tauri::command]
pub fn bridge_connect(
    window: tauri::Window,
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
    request: ConnectRequest,
) -> Result<Vec<BridgeChange>, String> {
    let changes = {
        let mut data = state.app_data.write();
        let changes = connect(&mut data, &request)?;
        persist(&data);
        changes
    };
    Ok(publish(&app, window.label(), changes))
}

/// Close a tab's bridge. The caller has already dropped it from its own memory.
#[tauri::command]
pub fn bridge_disconnect(
    window: tauri::Window,
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
    tab_id: String,
) {
    let changes = {
        let mut data = state.app_data.write();
        let changes = disconnect(&mut data, &tab_id);
        if changes.is_empty() {
            return;
        }
        persist(&data);
        changes
    };
    publish(&app, window.label(), changes);
}

/// Save what a conversation changes on one end: messages sent, and the partner's session. Never the
/// pairing: ignored unless the tab is still bridged with `partner_tab_id`.
#[tauri::command]
pub fn bridge_note(
    state: State<'_, Arc<AppState>>,
    tab_id: String,
    partner_tab_id: String,
    turn: u32,
    partner_session_id: Option<String>,
) -> Result<(), String> {
    let mut data = state.app_data.write();
    let Some(b) = find_mut(&mut data, &tab_id).and_then(|t| t.agent_bridge.as_mut()).filter(|b| b.partner_tab_id == partner_tab_id) else {
        return Ok(());
    };
    b.turn = turn;
    b.partner_session_id = partner_session_id;
    crate::state::save_state(&data)
}

/// A tab's bridge as it really is.
#[derive(Debug, Clone, Serialize)]
pub struct BridgeState {
    pub bridge: AgentBridge,
    pub partner: BridgePartner,
}

/// The bridges of these tabs AND of their partners, for a window bringing its memory in line. A tab
/// left out has none.
#[tauri::command]
pub fn bridge_state(state: State<'_, Arc<AppState>>, tab_ids: Vec<String>) -> HashMap<String, BridgeState> {
    let data = state.app_data.read();
    let partners: Vec<String> = tab_ids.iter().filter_map(|id| live_partner(&data, id)).collect();
    tab_ids
        .into_iter()
        .chain(partners)
        .filter_map(|id| {
            let partner = describe(&data, &live_partner(&data, &id)?)?;
            let bridge = find(&data, &id)?.agent_bridge.clone()?;
            Some((id, BridgeState { bridge, partner }))
        })
        .collect()
}

/// An agent tab in ANOTHER window, as the picker lists it and `bridgeWith` checks it.
#[derive(Debug, Clone, Serialize)]
pub struct BridgeCandidate {
    pub tab: BridgePartner,
    pub runtime: &'static str,
    /// Its agent's folder, as its hooks report it.
    pub cwd: Option<String>,
    /// `active`, `idle`, `permission`, or null: no agent is running in it.
    pub state: Option<String>,
    pub session_id: Option<String>,
    /// How long since its agent last did anything.
    pub idle_ms: Option<u64>,
    /// Not a plain agent tab: a service, a Hive's, or not a terminal. Never bridged across windows.
    pub excluded: bool,
    pub bridged_with: Option<BridgePartner>,
}

/// The agents running in the other windows; or, given `tab_id`, that tab wherever it is and
/// whatever state it is in.
#[tauri::command]
pub fn bridge_candidates(window: tauri::Window, state: State<'_, Arc<AppState>>, tab_id: Option<String>) -> Vec<BridgeCandidate> {
    let mut found: Vec<BridgeCandidate> = {
        let data = state.app_data.read();
        data.windows
            .iter()
            .filter(|w| tab_id.is_some() || w.label != window.label())
            .flat_map(|w| &w.workspaces)
            .flat_map(|ws| &ws.panes)
            .flat_map(|p| &p.tabs)
            .filter(|t| tab_id.as_ref().is_none_or(|id| &t.id == id))
            .filter_map(|t| {
                Some(BridgeCandidate {
                    tab: describe(&data, &t.id)?,
                    runtime: t.runtime.unwrap_or_default().as_key(),
                    cwd: None,
                    state: None,
                    session_id: None,
                    idle_ms: None,
                    excluded: t.is_strip_hidden() || t.tab_type != crate::state::workspace::TabType::Terminal,
                    bridged_with: live_partner(&data, &t.id).and_then(|p| describe(&data, &p)),
                })
            })
            .filter(|c| tab_id.is_some() || !c.excluded)
            .collect()
    };
    let ids = found.iter().map(|c| c.tab.tab_id.clone()).collect();
    let mut live: HashMap<String, _> = crate::commands::claude_code::live_sessions(&state, ids).into_iter().map(|s| (s.tab_id.clone(), s)).collect();
    let seen = state.agent_session_seen.read();
    for c in &mut found {
        let Some(s) = live.remove(&c.tab.tab_id) else { continue };
        c.idle_ms = seen.get(&s.session_id).map(|at| at.elapsed().as_millis() as u64);
        c.runtime = s.runtime;
        c.cwd = s.cwd;
        c.state = Some(s.state.to_string());
        c.session_id = Some(s.session_id);
    }
    found.retain(|c| tab_id.is_some() || c.state.is_some());
    found
}

/// A message on its way to a partner in another window (§4).
#[derive(Debug, Clone, Serialize)]
pub struct BridgeMail {
    pub recipient_tab_id: String,
    /// The recipient's own end, for a window that missed the pairing being made.
    pub bridge: AgentBridge,
    pub sender: BridgePartner,
    pub sender_cwd: Option<String>,
    pub message: String,
    pub turn: u32,
    #[serde(skip)]
    window: String,
}

/// Messages posted and not yet taken. Whoever removes one decides it: the recipient's window (it
/// WILL be typed) or the sender's timeout (it never will).
static MAIL: LazyLock<Mutex<HashMap<String, BridgeMail>>> = LazyLock::new(Default::default);

/// The message as the partner's window gets it, or None: the two aren't bridged any more.
fn address(data: &AppData, sender: &str, message: String, turn: u32, sender_cwd: Option<String>) -> Option<BridgeMail> {
    let recipient = live_partner(data, sender)?;
    Some(BridgeMail {
        window: describe(data, &recipient)?.window_label,
        bridge: find(data, &recipient)?.agent_bridge.clone()?,
        sender: describe(data, sender)?,
        recipient_tab_id: recipient,
        sender_cwd,
        message,
        turn,
    })
}

/// Take a posted message, once, and only for the window it is addressed to.
fn claim(id: &str, window: &str) -> Option<BridgeMail> {
    let mut mail = MAIL.lock();
    if mail.get(id)?.window != window {
        return None;
    }
    mail.remove(id)
}

/// Hand a message to the partner's window, which types it through its own queue. Answers `status`:
/// `delivered`, `queued`, `offline` (queued, and no agent is running there), `unclaimed` (withdrawn;
/// it will never arrive) or `gone` (not bridged any more).
#[tauri::command]
pub async fn bridge_send(
    window: tauri::Window,
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
    tab_id: String,
    message: String,
    turn: u32,
    cwd: Option<String>,
) -> Result<serde_json::Value, String> {
    let mail = {
        let data = state.app_data.read();
        if describe(&data, &tab_id).is_none_or(|t| t.window_label != window.label()) {
            return Err("That tab is not in this window.".to_string());
        }
        address(&data, &tab_id, message, turn, cwd)
    };
    let Some(mail) = mail else { return Ok(json!({ "status": "gone" })) };
    let id = uuid::Uuid::new_v4().to_string();
    let (to, recipient) = (mail.window.clone(), mail.recipient_tab_id.clone());
    MAIL.lock().insert(id.clone(), mail);
    let app_state = state.inner().clone();
    let outcome = crate::mailink::rpc::request_on(&app_state, Some(&app), REQUEST_EVENT, &to, "deliver", json!({ "message_id": id, "tab_id": recipient }), CLAIM_TIMEOUT).await;
    let withdrawn = MAIL.lock().remove(&id).is_some();
    let answered = match outcome {
        crate::mailink::rpc::Outcome::Answered(v) => v.get("status").and_then(|s| s.as_str()).map(str::to_string),
        _ => None,
    };
    let status = if withdrawn { "unclaimed".to_string() } else { answered.unwrap_or_else(|| "queued".to_string()) };
    if withdrawn {
        log::warn!("agent_bridge: window {to} did not take a message from tab {tab_id}; withdrawn");
    }
    Ok(json!({ "status": status }))
}

/// The recipient's window takes a message it was told about. None: withdrawn, or not its to take.
#[tauri::command]
pub fn bridge_claim(window: tauri::Window, message_id: String) -> Option<BridgeMail> {
    claim(&message_id, window.label())
}

/// What a fork of an agent in another window starts from, read by the window that holds it: its
/// session, folder, and the ssh command it runs over (`forkTarget`, agentBridge.svelte.ts).
#[tauri::command]
pub async fn bridge_fork_target(app: tauri::AppHandle, state: State<'_, Arc<AppState>>, tab_id: String) -> Result<serde_json::Value, String> {
    let to = describe(&state.app_data.read(), &tab_id).map(|t| t.window_label);
    let Some(to) = to else { return Ok(json!({ "error": "Tab not found." })) };
    let app_state = state.inner().clone();
    match crate::mailink::rpc::request_on(&app_state, Some(&app), REQUEST_EVENT, &to, "forkTarget", json!({ "tab_id": tab_id }), CLAIM_TIMEOUT).await {
        crate::mailink::rpc::Outcome::Answered(v) => Ok(v),
        _ => Ok(json!({ "error": "The window that agent is in did not answer. Try again." })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{WindowData, Workspace};

    /// Two windows: `main` holds a, b, c; `other` holds x, y.
    fn data() -> AppData {
        let mut d = AppData::default();
        d.windows.clear();
        for (label, tabs) in [("main", vec!["a", "b", "c"]), ("other", vec!["x", "y"])] {
            let mut ws = Workspace::new(format!("{label} work"));
            ws.panes[0].tabs = tabs
                .into_iter()
                .map(|id| {
                    let mut t = Tab::new(format!("Agent {id}"));
                    t.id = id.to_string();
                    t
                })
                .collect();
            let mut w = WindowData::new(label.to_string());
            w.active_workspace_id = Some(ws.id.clone());
            w.workspaces = vec![ws];
            d.windows.push(w);
        }
        d
    }

    fn req(caller: &str, target: &str, expected: (Option<&str>, Option<&str>)) -> ConnectRequest {
        ConnectRequest {
            caller_tab_id: caller.into(),
            target_tab_id: target.into(),
            expected_caller_partner: expected.0.map(Into::into),
            expected_target_partner: expected.1.map(Into::into),
            caller_label: format!("Agent {caller}"),
            target_label: format!("Agent {target}"),
            caller_session_id: None,
            target_session_id: None,
            fork: false,
        }
    }

    fn pairs(d: &AppData) -> Vec<(String, String)> {
        d.windows
            .iter()
            .flat_map(|w| &w.workspaces)
            .flat_map(|ws| &ws.panes)
            .flat_map(|p| &p.tabs)
            .filter_map(|t| Some((t.id.clone(), t.agent_bridge.as_ref()?.partner_tab_id.clone())))
            .collect()
    }

    fn owned(p: &[(&str, &str)]) -> Vec<(String, String)> {
        p.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    /// (window, tab, closed?)
    fn told(changes: &[Addressed]) -> Vec<(String, String, bool)> {
        changes
            .iter()
            .map(|a| match &a.change {
                BridgeChange::Connected { tab_id, .. } => (a.window.clone(), tab_id.clone(), false),
                BridgeChange::Closed { tab_id, .. } => (a.window.clone(), tab_id.clone(), true),
                BridgeChange::PartnerMoved { tab_id, .. } | BridgeChange::Stale { tab_id } => (a.window.clone(), tab_id.clone(), false),
            })
            .collect()
    }

    #[test]
    fn of_two_approvals_for_one_tab_the_second_is_refused() {
        let mut d = data();
        connect(&mut d, &req("a", "b", (None, None))).unwrap();
        // Both cards were filed while b was free.
        assert_eq!(connect(&mut d, &req("x", "b", (None, None))).unwrap_err(), PARTNERS_CHANGED);
        assert_eq!(pairs(&d), owned(&[("a", "b"), ("b", "a")]), "a refusal changes nothing");
    }

    #[test]
    fn replacing_closes_both_old_bridges_and_tells_each_tabs_own_window() {
        let mut d = data();
        connect(&mut d, &req("a", "b", (None, None))).unwrap();
        connect(&mut d, &req("x", "y", (None, None))).unwrap();
        let out = connect(&mut d, &req("a", "x", (Some("b"), Some("y")))).unwrap();
        assert_eq!(pairs(&d), owned(&[("a", "x"), ("x", "a")]));
        assert_eq!(
            told(&out),
            [("main", "b", true), ("other", "y", true), ("other", "x", false), ("main", "a", false)]
                .map(|(w, t, c)| (w.to_string(), t.to_string(), c))
        );
        let BridgeChange::Connected { replaced, partner, fresh, .. } = &out[2].change else { panic!() };
        assert_eq!((replaced.as_deref(), partner.window_label.as_str(), *fresh), (Some("Agent y"), "main", true));
        assert_eq!(partner.window_name, "Window 1 — main work");
    }

    #[test]
    fn reconnecting_a_pair_keeps_its_turns_and_introduces_nobody() {
        let mut d = data();
        connect(&mut d, &req("a", "b", (None, None))).unwrap();
        find_mut(&mut d, "a").unwrap().agent_bridge.as_mut().unwrap().turn = 7;
        let out = connect(&mut d, &req("a", "b", (Some("b"), Some("a")))).unwrap();
        assert_eq!(out.len(), 2);
        for a in &out {
            let BridgeChange::Connected { fresh, replaced, .. } = &a.change else { panic!("nothing closes") };
            assert!(!fresh && replaced.is_none());
        }
        assert_eq!(find(&d, "a").unwrap().agent_bridge.as_ref().unwrap().turn, 7);
    }

    #[test]
    fn a_ghost_partner_counts_as_none() {
        let mut d = data();
        connect(&mut d, &req("a", "b", (None, None))).unwrap();
        d.windows[0].workspaces[0].panes[0].tabs.retain(|t| t.id != "b");
        assert_eq!(live_partner(&d, "a"), None);
        connect(&mut d, &req("a", "c", (None, None))).expect("a bridge to a closed tab is no bridge");
        assert_eq!(pairs(&d), owned(&[("a", "c"), ("c", "a")]));
    }

    #[test]
    fn disconnect_works_from_a_tab_that_is_already_gone_and_spares_a_newer_pair() {
        let mut d = data();
        connect(&mut d, &req("a", "x", (None, None))).unwrap();
        d.windows[0].workspaces[0].panes[0].tabs.retain(|t| t.id != "a");
        assert_eq!(told(&disconnect(&mut d, "a")), [("other".to_string(), "x".to_string(), true)]);
        assert!(pairs(&d).is_empty());

        connect(&mut d, &req("b", "x", (None, None))).unwrap();
        assert!(disconnect(&mut d, "a").is_empty(), "a late close of the old pair");
        assert_eq!(pairs(&d), owned(&[("b", "x"), ("x", "b")]));
    }

    #[test]
    fn a_reload_points_the_partner_at_the_new_id_in_whatever_window_it_is() {
        let mut d = data();
        connect(&mut d, &req("a", "x", (None, None))).unwrap();
        // What carry_tab_state_on_reload has done by then: c is a's replacement.
        let record = find_mut(&mut d, "a").unwrap().agent_bridge.take();
        find_mut(&mut d, "c").unwrap().agent_bridge = record;
        let told = remap(&mut d, "a", "c").expect("x's window learns the new id");
        let BridgeChange::PartnerMoved { tab_id, old_partner_tab_id, partner } = &told.change else { panic!() };
        assert_eq!((told.window.as_str(), tab_id.as_str(), old_partner_tab_id.as_str(), partner.tab_id.as_str()), ("other", "x", "a", "c"));
        assert_eq!(pairs(&d), owned(&[("c", "x"), ("x", "c")]));
    }

    fn archive(d: &mut AppData, tab: &str) {
        let ws = &mut d.windows[0].workspaces[0];
        let at = ws.panes[0].tabs.iter().position(|t| t.id == tab).unwrap();
        ws.archived_tabs.push(ws.panes[0].tabs.remove(at));
    }

    fn restore(d: &mut AppData) {
        let ws = &mut d.windows[0].workspaces[0];
        let t = ws.archived_tabs.pop().unwrap();
        ws.panes[0].tabs.push(t);
    }

    #[test]
    fn closing_a_bridge_while_the_partner_reloads_closes_it() {
        let mut d = data();
        connect(&mut d, &req("a", "b", (None, None))).unwrap();
        let record = find_mut(&mut d, "a").unwrap().agent_bridge.take();
        find_mut(&mut d, "c").unwrap().agent_bridge = record;
        remap(&mut d, "a", "c");
        // b's window still calls its partner "a".
        disconnect(&mut d, "b");
        assert!(pairs(&d).is_empty());
    }

    #[test]
    fn an_archived_end_never_comes_back_bridged_one_way() {
        let mut d = data();
        connect(&mut d, &req("a", "b", (None, None))).unwrap();
        archive(&mut d, "a");
        let out = connect(&mut d, &req("b", "c", (None, None))).unwrap();
        assert_eq!(told(&out)[0], ("main".to_string(), "a".to_string(), true), "its window forgets it too");
        restore(&mut d);
        assert_eq!(pairs(&d), owned(&[("b", "c"), ("c", "b")]));
    }

    #[test]
    fn archiving_and_restoring_an_end_is_told_to_a_partner_in_another_window_only() {
        let mut d = data();
        connect(&mut d, &req("a", "x", (None, None))).unwrap();
        connect(&mut d, &req("b", "c", (None, None))).unwrap();
        let leaving = stale_partner(&d, "a", "main").expect("x's window must hear of it");
        assert_eq!(told(&[leaving]), [("other".to_string(), "x".to_string(), false)]);
        assert!(stale_partner(&d, "b", "main").is_none(), "its own window sees the tab go");
        archive(&mut d, "a");
        assert!(live_partner(&d, "x").is_none());
        restore(&mut d);
        assert!(stale_partner(&d, "a", "main").is_some());
    }

    #[test]
    fn an_archived_end_follows_its_partners_reload() {
        let mut d = data();
        connect(&mut d, &req("a", "b", (None, None))).unwrap();
        archive(&mut d, "b");
        let record = find_mut(&mut d, "a").unwrap().agent_bridge.take();
        find_mut(&mut d, "c").unwrap().agent_bridge = record;
        remap(&mut d, "a", "c");
        restore(&mut d);
        assert_eq!(live_partner(&d, "b").as_deref(), Some("c"));
    }

    #[test]
    fn sanitize_keeps_a_pair_split_across_windows_and_clears_the_rest() {
        let mut d = data();
        connect(&mut d, &req("a", "x", (None, None))).unwrap();
        let stray = |p: &str| {
            Some(AgentBridge { partner_tab_id: p.into(), partner_label: String::new(), partner_session_id: None, role: "peer".into(), turn: 0 })
        };
        find_mut(&mut d, "b").unwrap().agent_bridge = stray("gone");
        find_mut(&mut d, "c").unwrap().agent_bridge = stray("c");
        find_mut(&mut d, "y").unwrap().agent_bridge = stray("a"); // a names x, not y
        assert_eq!(sanitize(&mut d), 3);
        assert_eq!(pairs(&d), owned(&[("a", "x"), ("x", "a")]));
    }

    #[test]
    fn a_tab_that_changes_window_keeps_its_bridge_and_its_partner_learns_where_it_is() {
        let mut d = data();
        connect(&mut d, &req("a", "b", (None, None))).unwrap();
        let tab = d.windows[0].workspaces[0].panes[0].tabs.remove(0);
        d.windows[1].workspaces[0].panes[0].tabs.push(tab);
        let out = moved(&d, &["a".to_string()]);
        let BridgeChange::PartnerMoved { tab_id, partner, .. } = &out[0].change else { panic!() };
        assert_eq!((out[0].window.as_str(), tab_id.as_str(), partner.window_label.as_str()), ("main", "b", "other"));
        assert_eq!(live_partner(&d, "a").as_deref(), Some("b"));
        assert!(moved(&d, &["c".to_string()]).is_empty(), "a tab with no bridge tells nobody");
    }

    #[test]
    fn a_closed_window_closes_the_bridges_into_it() {
        let mut d = data();
        connect(&mut d, &req("a", "x", (None, None))).unwrap();
        connect(&mut d, &req("b", "c", (None, None))).unwrap();
        d.windows.retain(|w| w.label != "other");
        assert_eq!(told(&release(&mut d, &["x".to_string(), "y".to_string()])), [("main".to_string(), "a".to_string(), true)]);
        assert_eq!(pairs(&d), owned(&[("b", "c"), ("c", "b")]));
    }

    #[test]
    fn a_message_is_taken_once_by_its_own_window_or_withdrawn_for_good() {
        let mut d = data();
        connect(&mut d, &req("a", "x", (None, None))).unwrap();
        let mail = address(&d, "a", "hello".into(), 3, None).unwrap();
        assert_eq!((mail.window.as_str(), mail.recipient_tab_id.as_str(), mail.sender.name.as_str()), ("other", "x", "Agent a"));
        assert_eq!(mail.bridge.partner_tab_id, "a");
        MAIL.lock().insert("m-taken".into(), mail.clone());
        assert!(claim("m-taken", "main").is_none(), "not this window's");
        assert_eq!(claim("m-taken", "other").unwrap().message, "hello");
        assert!(claim("m-taken", "other").is_none(), "never typed twice");
        // The sender gave up first: a window that wakes later finds nothing to type.
        MAIL.lock().insert("m-late".into(), mail);
        assert!(MAIL.lock().remove("m-late").is_some());
        assert!(claim("m-late", "other").is_none());
        disconnect(&mut d, "a");
        assert!(address(&d, "a", "hello".into(), 4, None).is_none(), "not bridged any more");
    }
}
