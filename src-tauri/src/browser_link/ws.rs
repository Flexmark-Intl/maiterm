//! The extension's WebSocket (`/browser-link`, docs/browser-link.md §3).

use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;

use super::{
    drop_others_for_one_tab_extension, emit_changed, front_tab, holds_several, prune, remove_link_by_chrome, reserve_handles,
    set_link_for_conn, tab_exists, tab_used, tell, token, CommandError, Conn, Link, TabRequests, ALLOWED_EXTENSION_IDS, PROTOCOL, REG,
};
use crate::state::AppState;
use super::scope::{offered, shared_targets, Scope};

/// How long a fresh connection has to say `hello` before it is dropped.
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// How soon a link to a closed maiTerm tab is dropped (and its Chrome tab detached).
const PRUNE_EVERY: Duration = Duration::from_secs(5);
/// Send a WebSocket-level Ping probe if no frame arrived from the extension for this long
/// (the extension sends JSON `ping` every 20 s).
const WS_PING_AFTER: Duration = Duration::from_secs(45);
/// Drop a half-open connection if no frame (including Pong) arrives within this long AFTER
/// sending a Ping probe, so wake-from-sleep always gets a probe before closing.
const WS_PONG_TIMEOUT: Duration = Duration::from_secs(30);

/// Is this the upgrade's `Origin` one of our extensions? A web page can open a socket to
/// localhost too, but its Origin is its own site, and a browser won't let it forge one.
fn origin_allowed(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let Some(id) = origin.strip_prefix("chrome-extension://") else {
        return false;
    };
    ALLOWED_EXTENSION_IDS.contains(&id.trim_end_matches('/'))
}

pub fn upgrade(ws: WebSocketUpgrade, headers: HeaderMap, state: Arc<AppState>, app: AppHandle) -> Response {
    if !origin_allowed(&headers) {
        log::warn!("[browser-link] refused a connection from origin {:?}", headers.get("origin"));
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.on_upgrade(move |socket| run(socket, state, app))
}

fn reply(id: &Value, result: Result<Value, String>) -> String {
    match result {
        Ok(r) => serde_json::json!({ "id": id, "result": r }),
        Err(e) => serde_json::json!({ "id": id, "error": e }),
    }
    .to_string()
}

async fn run(socket: WebSocket, state: Arc<AppState>, app: AppHandle) {
    let (mut write, mut read) = socket.split();

    // hello: the token proves the native host gave it to this extension (§2).
    let hello = match tokio::time::timeout(HELLO_TIMEOUT, read.next()).await {
        Ok(Some(Ok(WsMessage::Text(t)))) => serde_json::from_str::<Value>(&t).ok(),
        _ => None,
    };
    let Some(hello) = hello.filter(|h| h.get("method").and_then(|m| m.as_str()) == Some("hello")) else {
        return;
    };
    let hid = hello.get("id").cloned().unwrap_or(Value::Null);
    let p = hello.get("params").cloned().unwrap_or(Value::Null);
    if p.get("token").and_then(|t| t.as_str()) != Some(token()) {
        let _ = write.send(WsMessage::Text(reply(&hid, Err("bad token".into())).into())).await;
        return;
    }
    if !super::enabled(&state) {
        let msg = "The browser link is turned off in maiTerm (Preferences → Chrome extension).";
        let _ = write.send(WsMessage::Text(reply(&hid, Err(msg.into())).into())).await;
        return;
    }
    let their_protocol = p.get("protocol").and_then(|v| v.as_u64()).unwrap_or(0);
    if their_protocol != PROTOCOL {
        let msg = if their_protocol < PROTOCOL {
            "This maiTerm needs a newer maiTerm Chrome extension. Update the extension."
        } else {
            "This extension needs a newer maiTerm. Update maiTerm."
        };
        let _ = write.send(WsMessage::Text(reply(&hid, Err(msg.into())).into())).await;
        return;
    }

    let conn_id = uuid::Uuid::new_v4().to_string();
    let browser = p.get("browser").and_then(|v| v.as_str()).unwrap_or("Chrome").to_string();
    let version = p.get("version").and_then(|v| v.as_str()).unwrap_or("?").to_string();
    let client_id = p
        .get("clientId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .map(str::to_string);
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    {
        let mut reg = REG.lock();
        // If the same browser profile reconnected while an older half-open socket is still
        // lingering, drop the stale socket and its links first so we never duplicate links
        // or keep a dead connection around.
        if let Some(cid) = client_id.as_deref() {
            for old_id in super::replace_stale_client_conns(&mut reg, cid) {
                log::info!("[browser-link] replacing stale {browser} connection {old_id} for reconnecting profile");
            }
        }
        reg.conns.insert(
            conn_id.clone(),
            Conn { tx, browser: browser.clone(), version: version.clone(), client_id, tab_requests: p.get("tabRequests").and_then(TabRequests::from_value), closes_tabs: p.get("closeTabs").and_then(Value::as_bool) == Some(true) },
        );
    }
    log::info!("[browser-link] {browser} extension {version} connected");

    // The links it already holds (it kept them across a service-worker restart or our relaunch).
    // Only for maiTerm tabs that still exist: a link to a closed tab must not come back.
    // A link whose tab was reloaded while we were apart comes back under the new id.
    // The highest handle each agent tab has had, kept by the extension: a restart must not hand a
    // closed tab's handle to a new page while the agent may still have the old one in mind.
    if let Some(floors) = p.get("handleFloors").and_then(|v| v.as_object()) {
        for (id, n) in floors {
            let n = n.as_u64().unwrap_or(0).min(u32::MAX as u64) as u32;
            // Under the id the tab has now; a tab maiTerm can't see now (archived) comes back under
            // the same id, so its floor is kept as it is.
            let now = {
                let reg = REG.lock();
                super::current_id(&state, &reg, id)
            };
            reserve_handles(now.as_deref().unwrap_or(id), n);
        }
    }
    if let Some(n) = p.get("sharedHandleFloor").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()) {
        let mut reg = REG.lock();
        reg.shared_floor = reg.shared_floor.max(n);
    }
    let mut accepted = Vec::new();
    // Beside `accepted`, not in it: an extension from before handles reads `accepted` as ids.
    let mut handles = serde_json::Map::new();
    let mut renamed = Vec::new();
    for l in p.get("links").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
        if let Some(mut link) = parse_link(&l, &conn_id, &browser) {
            if let Some(changed) = super::resolve_announced(&state, &mut link) {
                let Ok(stored) = set_link_for_conn(link, false) else { continue };
                accepted.push(stored.chrome_tab_id);
                handles.insert(stored.chrome_tab_id.to_string(), Value::String(stored.handle.clone()));
                if changed {
                    renamed.push(stored);
                }
            }
        }
    }
    let welcome = serde_json::json!({
        "instance": super::instance_label(),
        "protocol": PROTOCOL,
        "accepted": accepted,
        "handles": handles,
        "sharedLinks": true,
        // It may send `settings` when its switches change, and be asked to find and link tabs.
        "tabRequests": true,
    });
    if write.send(WsMessage::Text(reply(&hid, Ok(welcome)).into())).await.is_err() {
        drop_conn(&conn_id, &app);
        return;
    }
    {
        let reg = REG.lock();
        for l in &mut renamed {
            let names = super::group_names(&state, &l.target_id);
            super::notify_relinked(l, &reg.conns, names.as_ref());
        }
    }
    emit_changed(&app);

    let mut prune_tick = tokio::time::interval(PRUNE_EVERY);
    prune_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_rx = tokio::time::Instant::now();
    let mut probed_at: Option<tokio::time::Instant> = None;
    loop {
        tokio::select! {
            biased;
            out = rx.recv() => match out {
                Some(s) => {
                    if write.send(WsMessage::Text(s.into())).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
            _ = prune_tick.tick() => {
                if let Some(sent_at) = probed_at {
                    if sent_at.elapsed() >= WS_PONG_TIMEOUT {
                        log::warn!(
                            "[browser-link] {browser} extension did not answer ping within {}s; closing stale connection",
                            sent_at.elapsed().as_secs()
                        );
                        break;
                    }
                } else if last_rx.elapsed() >= WS_PING_AFTER {
                    if write.send(WsMessage::Ping(Vec::new().into())).await.is_err() {
                        break;
                    }
                    probed_at = Some(tokio::time::Instant::now());
                }
                prune(&state, &app);
            }
            msg = read.next() => match msg {
                Some(Ok(WsMessage::Text(t))) => {
                    last_rx = tokio::time::Instant::now();
                    probed_at = None;
                    let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
                    if let Some(out) = handle(&v, &conn_id, &browser, &version, &state, &app) {
                        if write.send(WsMessage::Text(out.into())).await.is_err() {
                            break;
                        }
                    }
                }
                Some(Ok(WsMessage::Ping(d))) => {
                    last_rx = tokio::time::Instant::now();
                    probed_at = None;
                    let _ = write.send(WsMessage::Pong(d)).await;
                }
                Some(Ok(WsMessage::Pong(_))) | Some(Ok(WsMessage::Binary(_))) => {
                    last_rx = tokio::time::Instant::now();
                    probed_at = None;
                }
                Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
            },
        }
    }
    drop_conn(&conn_id, &app);
    log::info!("[browser-link] {browser} extension disconnected");
}

/// Forget a connection: its links (re-announced if it comes back) and its unanswered commands,
/// whose waiters then answer "disconnected".
fn drop_conn(conn_id: &str, app: &AppHandle) {
    let mut reg = REG.lock();
    let existed = reg.conns.remove(conn_id).is_some();
    let before = reg.links.len();
    reg.links.retain(|l| l.conn_id != conn_id);
    reg.pending.retain(|_, (c, _)| c != conn_id);
    let changed = existed || reg.links.len() != before;
    drop(reg);
    if changed {
        emit_changed(app);
    }
}

fn parse_link(v: &Value, conn_id: &str, browser: &str) -> Option<Link> {
    // No maitermTabId fallback for a shared target: older apps must reject it on hello.
    let (scope, field) = match v.get("scope") {
        None => (Scope::Tab, "maitermTabId"),
        Some(s) => match s.as_str()? {
            "tab" => (Scope::Tab, "maitermTabId"),
            "workspace" => (Scope::Workspace, "targetId"),
            "window" => (Scope::Window, "targetId"),
            _ => return None,
        },
    };
    Some(Link {
        scope,
        target_id: v.get(field)?.as_str()?.to_string(),
        member_ids: vec![],
        chrome_tab_id: v.get("chromeTabId")?.as_i64()?,
        handle: v.get("handle").and_then(|t| t.as_str()).unwrap_or("").to_string(),
        opened_by: v.get("openedBy").and_then(|t| t.as_str()).map(str::to_string),
        agent_opened: scope == Scope::Tab && v.get("agentOpened").and_then(|t| t.as_bool()) == Some(true),
        conn_id: conn_id.to_string(),
        browser: browser.to_string(),
        title: v.get("title").and_then(|t| t.as_str()).unwrap_or("").to_string(),
        url: v.get("url").and_then(|t| t.as_str()).unwrap_or("").to_string(),
        purpose: super::clean_purpose(v.get("purpose").and_then(|t| t.as_str()).unwrap_or("")),
        told_label: String::new(),
    })
}

/// One frame from the extension. Returns the frame to send back, if any.
fn handle(v: &Value, conn_id: &str, browser: &str, version: &str, state: &Arc<AppState>, app: &AppHandle) -> Option<String> {
    let id = v.get("id").cloned();
    let Some(method) = v.get("method").and_then(|m| m.as_str()) else {
        // An answer to one of our commands.
        let id = id?.as_u64()?;
        let waiter = REG.lock().pending.remove(&id);
        if let Some((_, tx)) = waiter {
            let r = match v.get("error") {
                Some(e) if !e.is_null() => Err(CommandError {
                    message: e.as_str().map(str::to_string).unwrap_or_else(|| e.to_string()),
                    dead_tab: v.get("deadTab").and_then(|b| b.as_bool()),
                }),
                _ => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = tx.send(r);
        }
        return None;
    };
    let params = v.get("params").cloned().unwrap_or(Value::Null);
    let result: Result<Value, String> = match method {
        "ping" => Ok(serde_json::json!({})),
        "listTabs" => Ok(list_tabs(state, app)),
        "link" => {
            let Some(mut link) = parse_link(&params, conn_id, browser) else {
                return id.map(|i| reply(&i, Err("Choose a valid maiTerm target and Chrome tab.".into())));
            };
            // A tab a linked tab opened (§1.3): it must inherit the opener’s scope and target id.
            let opener = params.get("openerChromeTabId").and_then(|v| v.as_i64());
            let opener_link = opener.and_then(|o| {
                REG.lock().links.iter().find(|l| l.conn_id == conn_id && l.chrome_tab_id == o).cloned()
            });
            link.handle.clear();
            link.opened_by = opener_link.as_ref().map(|l| l.handle.clone());
            let live = if link.scope == Scope::Tab {
                tab_exists(state, &link.target_id)
            } else {
                super::resolve_announced(state, &mut link).is_some()
            };
            if !live {
                Err(format!("That maiTerm {} no longer exists.", link.scope.name()))
            } else if opener.is_some() && opener_link.as_ref().is_none_or(|l| !l.same_target(&link)) {
                Err("The opener no longer has the same link.".into())
            } else {
                match set_link_for_conn(link, true) {
                    Err(e) => Err(e),
                    Ok(stored) => {
                        if !holds_several(version) {
                            drop_others_for_one_tab_extension(&stored);
                        }
                        log::info!("[browser-link] {browser} tab {} linked to maiTerm {} {} as {}", stored.chrome_tab_id, stored.scope.name(), stored.target_id, stored.handle);
                        let msg = match &stored.opened_by {
                            Some(by) => format!(
                                "{by} opened a new tab (a popup, or a page it opened); it is linked to you as {}. browserStatus shows where it is.",
                                stored.handle
                            ),
                            None => format!("Your human linked a Chrome tab to you: {}.", stored.describe()),
                        };
                        if stored.scope == Scope::Tab { tell(&stored.target_id, msg); }
                        // The human linked it in Chrome; maiTerm says so where they'll see it (a
                        // notification from the window holding that tab). Not for a tab that
                        // joined: a sign-in flow would ring once per popup.
                        if stored.opened_by.is_none() {
                            let _ = app.emit("browser-link-linked", &stored);
                        }
                        emit_changed(app);
                        Ok(serde_json::json!({ "ok": true, "handle": stored.handle }))
                    }
                }
            }
        }
        "unlink" => {
            let chrome = params.get("chromeTabId").and_then(|v| v.as_i64()).unwrap_or(-1);
            let why = match params.get("reason").and_then(|v| v.as_str()) {
                Some("closed") => "was closed",
                // The agent asked (§4.4) and the answer to that says so: not news.
                Some("agent_closed") => "",
                Some("cancelled") => "was unlinked: your human cancelled Chrome's debugging bar",
                Some("moved") => "was linked to an agent in another maiTerm",
                _ => "was unlinked by your human",
            };
            if remove_link_by_chrome(conn_id, chrome, why) {
                emit_changed(app);
            }
            Ok(serde_json::json!({ "ok": true }))
        }
        "purpose" => {
            let chrome = params.get("chromeTabId").and_then(|v| v.as_i64()).unwrap_or(-1);
            let purpose = params.get("purpose").and_then(|v| v.as_str()).unwrap_or("");
            if super::set_purpose(conn_id, chrome, purpose) {
                emit_changed(app);
            }
            Ok(serde_json::json!({ "ok": true }))
        }
        "tabUpdated" => {
            let chrome = params.get("chromeTabId").and_then(|v| v.as_i64()).unwrap_or(-1);
            let mut reg = REG.lock();
            let mut changed = false;
            for l in reg.links.iter_mut().filter(|l| l.conn_id == conn_id && l.chrome_tab_id == chrome) {
                if let Some(t) = params.get("title").and_then(|v| v.as_str()) {
                    l.title = t.to_string();
                }
                if let Some(u) = params.get("url").and_then(|v| v.as_str()) {
                    l.url = u.to_string();
                }
                changed = true;
            }
            drop(reg);
            if changed {
                emit_changed(app);
            }
            Ok(Value::Null)
        }
        // The popup's switches changed (§4.2).
        "settings" => {
            if let Some(t) = params.get("tabRequests").and_then(TabRequests::from_value) {
                if let Some(c) = REG.lock().conns.get_mut(conn_id) {
                    c.tab_requests = Some(t);
                }
            }
            Ok(serde_json::json!({ "ok": true }))
        }
        other => Err(format!("unknown method {other}")),
    };
    id.map(|i| reply(&i, result))
}

/// The agent tabs the popup offers to link to, with what each holds now. Most recently used first,
/// and each window's front tab above everything else: the agent the human is looking at is the one
/// they most likely mean.
fn list_tabs(state: &Arc<AppState>, app: &AppHandle) -> Value {
    prune(state, app);
    let links = REG.lock().links.clone();
    let data = state.app_data.read();
    let mut tabs = Vec::new();
    for w in data.windows.iter().filter(|w| w.label != "preferences" && w.label != "help") {
        let front = front_tab(w);
        let window = w.name.clone().unwrap_or_else(|| w.label.clone());
        for ws in &w.workspaces {
            for t in ws.panes.iter().flat_map(|p| p.tabs.iter()) {
                if !offered(t) {
                    continue;
                }
                let linked: Vec<Value> = links
                    .iter()
                    .filter(|l| l.visible_to(&t.id))
                    .map(|l| serde_json::json!({ "handle": l.handle, "title": l.title, "browser": l.browser }))
                    .collect();
                let is_front = front == Some(t.id.as_str());
                tabs.push((
                    is_front,
                    tab_used(&t.id),
                    serde_json::json!({
                        "id": t.id,
                        // The name its Chrome group takes, the same `relinked` sends later: a
                        // Hive's coordinator is the Queen on every screen, whatever an older Hive
                        // named its tab (its workspace is the Hive's name), and a live title loses
                        // its status glyph.
                        "name": super::group_tab_name(t),
                        "workspace": ws.name,
                        "window": window,
                        "runtime": t.runtime,
                        "front": is_front,
                        "linked": linked,
                    }),
                ));
            }
        }
    }
    // Stable: tabs never used since launch keep their tree order below the rest.
    tabs.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    let windows = data.windows.iter().filter(|w| w.label != "preferences" && w.label != "help").count();
    serde_json::json!({ "tabs": tabs.into_iter().map(|t| t.2).collect::<Vec<_>>(), "windows": windows, "targets": shared_targets(&data) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_shared_targets_are_accepted() {
        let parse = |v: Value| parse_link(&v, "browser", "Chrome");
        let tab = parse(serde_json::json!({"maitermTabId":"t","chromeTabId":1})).unwrap();
        assert_eq!(tab.scope, Scope::Tab);
        let ws = parse(serde_json::json!({"targetId":"w","scope":"workspace","chromeTabId":1})).unwrap();
        let win = parse(serde_json::json!({"targetId":"w","scope":"window","chromeTabId":1})).unwrap();
        assert!(!ws.same_target(&win));
        assert!(!ws.same_target(&tab));
        assert!(parse(serde_json::json!({"maitermTabId":"t","scope":"workspace","chromeTabId":1})).is_none());
        assert!(parse(serde_json::json!({"maitermTabId":"t","scope":"unknown","chromeTabId":1})).is_none());
    }

    fn origin(v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("origin", v.parse().unwrap());
        h
    }

    /// Darryl wants to link Chrome to a Hive's Queen: she's offered, a worker never is.
    #[test]
    fn the_popup_offers_a_hives_queen_and_never_a_worker() {
        let tab = |role: Option<&str>| {
            let mut t = crate::state::Tab::new("t".into());
            t.runtime = Some(crate::state::AgentRuntime::Claude);
            t.hive_role = role.map(Into::into);
            t
        };
        assert!(offered(&tab(None)), "an ordinary agent tab");
        assert!(offered(&tab(Some(crate::hive::ROLE_COORDINATOR))), "the Queen");
        assert!(!offered(&tab(Some("worker"))), "a worker");
        let mut shell = tab(None);
        shell.runtime = None;
        assert!(!offered(&shell), "no agent");
        let mut service = tab(None);
        service.service_id = Some("s".into());
        assert!(!offered(&service), "a stack service");
    }

    #[test]
    fn only_our_extension_may_connect() {
        assert!(origin_allowed(&origin("chrome-extension://mdaccealpnngffgibmnijfgakddfgjpa")));
        assert!(origin_allowed(&origin("chrome-extension://mdaccealpnngffgibmnijfgakddfgjpa/")));
        assert!(!origin_allowed(&origin("chrome-extension://aaaabbbbccccddddeeeeffffgggghhhh")));
        assert!(!origin_allowed(&origin("https://mdaccealpnngffgibmnijfgakddfgjpa.example")));
        assert!(!origin_allowed(&HeaderMap::new()));
    }
}
