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
//! back if its partner still names it.

use crate::state::{AgentBridge, AppData, AppState, Tab};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tauri::{Emitter, State};

pub(crate) const CHANGED_EVENT: &str = "agent-bridge-changed";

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

fn find_mut<'a>(data: &'a mut AppData, tab_id: &str) -> Option<&'a mut Tab> {
    data.windows
        .iter_mut()
        .flat_map(|w| &mut w.workspaces)
        .flat_map(|ws| &mut ws.panes)
        .flat_map(|p| &mut p.tabs)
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

/// Clear `tab_id`'s record if it names `partner`, and say so to its window.
fn clear_end(data: &mut AppData, tab_id: &str, partner: &str) -> Option<Addressed> {
    if recorded_partner(data, tab_id) != Some(partner) {
        return None;
    }
    let window = describe(data, tab_id)?.window_label;
    find_mut(data, tab_id)?.agent_bridge = None;
    Some(Addressed { window, change: BridgeChange::Closed { tab_id: tab_id.to_string(), partner_tab_id: partner.to_string() } })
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

    let mut out = Vec::new();
    if fresh {
        for (end, old) in [(target, &target_old), (caller, &caller_old)] {
            if let Some(old) = old {
                out.extend(clear_end(data, old, end));
            }
        }
    }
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

/// Close the bridge between these two. Either may be gone already (a closing tab), and an end that
/// has since been paired with another is left alone.
pub(crate) fn disconnect(data: &mut AppData, tab_id: &str, partner_tab_id: &str) -> Vec<Addressed> {
    [clear_end(data, tab_id, partner_tab_id), clear_end(data, partner_tab_id, tab_id)].into_iter().flatten().collect()
}

/// A reload replaced `old` with `new`, which already carries its record: point the partner at the
/// new id. The original's own record is cleared by `release_moved_claims`, in the same write.
pub(crate) fn remap(data: &mut AppData, old: &str, new: &str) {
    let Some(partner) = recorded_partner(data, new).map(str::to_string) else { return };
    if let Some(b) = find_mut(data, &partner).and_then(|t| t.agent_bridge.as_mut()).filter(|b| b.partner_tab_id == old) {
        b.partner_tab_id = new.to_string();
    }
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

/// Tell the windows that hold the changed tabs, except `caller`, which has them from its command's
/// result (telling it twice would introduce the agents twice).
fn publish(app: &tauri::AppHandle, caller: &str, changes: Vec<Addressed>) -> Vec<BridgeChange> {
    let (mine, others): (Vec<_>, Vec<_>) = changes.into_iter().partition(|a| a.window == caller);
    for a in others {
        if let Err(e) = app.emit_to(&a.window, CHANGED_EVENT, &a.change) {
            log::error!("agent_bridge: could not tell window {}: {e}", a.window);
        }
    }
    mine.into_iter().map(|a| a.change).collect()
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
        crate::state::save_state(&data)?;
        changes
    };
    Ok(publish(&app, window.label(), changes))
}

/// Close the bridge between two tabs. The caller has already dropped it from its own memory.
#[tauri::command]
pub fn bridge_disconnect(
    window: tauri::Window,
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
    tab_id: String,
    partner_tab_id: String,
) -> Result<(), String> {
    let changes = {
        let mut data = state.app_data.write();
        let changes = disconnect(&mut data, &tab_id, &partner_tab_id);
        if changes.is_empty() {
            return Ok(());
        }
        crate::state::save_state(&data)?;
        changes
    };
    publish(&app, window.label(), changes);
    Ok(())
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
            [("other", "y", true), ("main", "b", true), ("other", "x", false), ("main", "a", false)]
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
        assert_eq!(told(&disconnect(&mut d, "a", "x")), [("other".to_string(), "x".to_string(), true)]);
        assert!(pairs(&d).is_empty());

        connect(&mut d, &req("b", "x", (None, None))).unwrap();
        assert!(disconnect(&mut d, "a", "x").is_empty(), "a late close of the old pair");
        assert_eq!(pairs(&d), owned(&[("b", "x"), ("x", "b")]));
    }

    #[test]
    fn a_reload_points_the_partner_at_the_new_id_in_whatever_window_it_is() {
        let mut d = data();
        connect(&mut d, &req("a", "x", (None, None))).unwrap();
        // What carry_tab_state_on_reload has done by then: c is a's replacement.
        let record = find_mut(&mut d, "a").unwrap().agent_bridge.take();
        find_mut(&mut d, "c").unwrap().agent_bridge = record;
        remap(&mut d, "a", "c");
        assert_eq!(pairs(&d), owned(&[("c", "x"), ("x", "c")]));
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
}
