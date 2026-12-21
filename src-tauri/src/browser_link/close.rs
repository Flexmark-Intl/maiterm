//! Agents close Chrome tabs (docs/browser-link.md §4.4). One the agent opened itself closes at
//! once; any other (its human linked it, or it was only found) closes when the human approves the
//! card (`KIND`), one card for all of them (Darryl, 2026-12-21). A tab another agent is linked to
//! is refused.
//!
//! Whose a tab is, and what the card says it shows, is the EXTENSION's answer at that moment,
//! never the agent's text or maiTerm's copy, and the extension checks both again when it closes:
//! an own tab must still be the agent's own, an approved one must still show the page the card
//! named. Unsaved changes are lost only when the card said so: Chrome's "Leave site?" dialog, which
//! freezes the browser, is never left up (driver.js `answering`).

use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tauri::AppHandle;

use super::find::{conn_now, error, found, link_note, short, shown};
use super::{conn_request, current_id, links_of, Scope, REG};
use crate::state::AppState;

pub const KIND: &str = "browser_close";

/// Most tabs one call names: a card the human can still read.
const MAX_TABS: usize = 30;
/// The extension takes up to 14 s for a tab that is hard to attach to, check or close, all together.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(20);

/// One named tab: a linked one by its handle, or a found one by its id.
#[derive(Clone)]
struct Want {
    name: String,
    conn_id: String,
    client_id: Option<String>,
    browser: String,
    chrome_tab_id: i64,
    /// The caller's link to it, if it has one.
    handle: Option<String>,
    scope: Scope,
}

impl Want {
    fn frame(&self) -> Value {
        json!({ "chromeTabId": self.chrome_tab_id, "handle": self.handle })
    }
}

/// The tabs the agent named, each once, or every reason one can't be.
fn resolve(caller: &str, names: &[String]) -> Result<Vec<Want>, Vec<String>> {
    let mine = links_of(caller);
    let mut out: Vec<Want> = Vec::new();
    let mut problems = Vec::new();
    for name in names {
        let link = mine.iter().find(|l| l.handle == *name).cloned();
        let want = if let Some(l) = link {
            let client_id = REG.lock().conns.get(&l.conn_id).and_then(|c| c.client_id.clone());
            Want { name: name.clone(), conn_id: l.conn_id, client_id, browser: l.browser, chrome_tab_id: l.chrome_tab_id, handle: Some(l.handle), scope: l.scope }
        } else if let Some(f) = found(caller, name) {
            let Some(conn_id) = conn_now(&f.conn_id, f.client_id.as_deref()) else {
                problems.push(format!("{name}: its browser ({}) disconnected from maiTerm", f.browser));
                continue;
            };
            // Linked to the caller since it was found: the same tab as its handle.
            let l = mine.iter().find(|l| l.conn_id == conn_id && l.chrome_tab_id == f.chrome_tab_id);
            Want {
                name: name.clone(),
                conn_id,
                client_id: f.client_id,
                browser: f.browser,
                chrome_tab_id: f.chrome_tab_id,
                handle: l.map(|l| l.handle.clone()),
                scope: l.map_or(Scope::Tab, |l| l.scope),
            }
        } else {
            problems.push(format!("{name}: you have no tab by that name (use a handle from browserStatus, or an id from browserFindTabs)"));
            continue;
        };
        if !out.iter().any(|w| w.conn_id == want.conn_id && w.chrome_tab_id == want.chrome_tab_id) {
            out.push(want);
        }
    }
    if problems.is_empty() { Ok(out) } else { Err(problems) }
}

fn can_close(conn_id: &str) -> bool {
    REG.lock().conns.get(conn_id).is_some_and(|c| c.closes_tabs)
}

/// The wanted tabs per browser, in the order named.
fn by_conn<T: Clone>(items: &[(String, T)]) -> Vec<(String, Vec<T>)> {
    let mut out: Vec<(String, Vec<T>)> = Vec::new();
    for (conn, item) in items {
        match out.iter_mut().find(|(c, _)| c == conn) {
            Some((_, v)) => v.push(item.clone()),
            None => out.push((conn.clone(), vec![item.clone()])),
        }
    }
    out
}

fn answer_for(answer: &Value, chrome_tab_id: i64) -> Option<&Value> {
    answer.get("tabs")?.as_array()?.iter().find(|t| t.get("chromeTabId").and_then(Value::as_i64) == Some(chrome_tab_id))
}

/// What became of one tab, from the extension's answer: closed, or why not.
fn outcome(answer: &Result<Value, String>, chrome_tab_id: i64) -> Result<(), String> {
    match answer {
        Err(e) => Err(format!("no clear answer from the browser ({e}), so it may or may not have closed: check browserStatus or browserFindTabs")),
        Ok(v) => match answer_for(v, chrome_tab_id) {
            Some(t) if t.get("closed").and_then(Value::as_bool) == Some(true) => Ok(()),
            t => Err(t.and_then(|t| t.get("error")).and_then(Value::as_str).unwrap_or("it couldn't be closed").to_string()),
        },
    }
}

/// `browserCloseTabs`: close the caller's own tabs now, and file one card for the rest.
pub async fn request(state: &Arc<AppState>, app: &AppHandle, caller: &str, arguments: &Value) -> Value {
    let mut names: Vec<String> = Vec::new();
    for n in arguments.get("tabs").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let n = n.trim().to_string();
        if !n.is_empty() && !names.contains(&n) {
            names.push(n);
        }
    }
    if names.is_empty() {
        return error("Name the tabs to close with tabs: handles from browserStatus (b1…, s1…) or ids from browserFindTabs (c1…).");
    }
    if names.len() > MAX_TABS {
        return error(format!("At most {MAX_TABS} tabs in one call."));
    }
    let nothing = |why: Vec<String>| error(format!("Nothing was closed or asked. {}.", why.join("; ")));
    let wants = match resolve(caller, &names) {
        Ok(w) => w,
        Err(p) => return nothing(p),
    };
    if wants.iter().any(|w| !can_close(&w.conn_id)) {
        return error("Your human's maiTerm Chrome extension is too old to close tabs: it needs version 0.10.0 or later (Chrome updates it by itself; chrome://extensions → Update does it now).");
    }

    // What each tab is now, in the extension's words.
    let mut own = Vec::new();
    let mut ask = Vec::new();
    let mut problems = Vec::new();
    let keyed: Vec<(String, Want)> = wants.iter().map(|w| (w.conn_id.clone(), w.clone())).collect();
    for (conn_id, wants) in by_conn(&keyed) {
        let frames: Vec<Value> = wants.iter().map(Want::frame).collect();
        let answer = match conn_request(&conn_id, "closeTabs", json!({ "check": true, "target": { "id": caller }, "tabs": frames }), CLOSE_TIMEOUT).await {
            Ok(v) => v,
            Err(e) => return error(format!("Nothing was closed or asked. {e}")),
        };
        for w in wants {
            let Some(t) = answer_for(&answer, w.chrome_tab_id) else {
                problems.push(format!("{}: the browser said nothing about it", w.name));
                continue;
            };
            if let Some(e) = t.get("error").and_then(Value::as_str) {
                // Whose it is, said as a search says it.
                let whose = link_note(&conn_id, &json!({ "chromeTabId": w.chrome_tab_id, "linked": { "here": true } }), caller, state);
                let e = match whose {
                    Some(n) if e.contains("linked to another agent") => n,
                    _ => e.to_string(),
                };
                problems.push(format!("{}: {e}", w.name));
            } else if t.get("own").and_then(Value::as_bool) == Some(true) {
                own.push(w);
            } else {
                ask.push((w, t.clone()));
            }
        }
    }
    if !problems.is_empty() {
        return nothing(problems);
    }

    // The card first: if it can't be filed, nothing has happened yet.
    let mut filed = None;
    if !ask.is_empty() {
        match file(state, app, caller, &ask, arguments) {
            Ok(r) => filed = Some(r),
            Err(e) => return error(format!("Nothing was closed or asked. {e}")),
        }
    }

    let mut closed = Vec::new();
    let mut not_closed = Vec::new();
    let keyed: Vec<(String, Want)> = own.iter().map(|w| (w.conn_id.clone(), w.clone())).collect();
    for (conn_id, wants) in by_conn(&keyed) {
        let frames: Vec<Value> = wants
            .iter()
            .map(|w| {
                let mut f = w.frame();
                f["own"] = Value::Bool(true);
                f
            })
            .collect();
        let answer = conn_request(&conn_id, "closeTabs", json!({ "target": { "id": caller }, "tabs": frames }), CLOSE_TIMEOUT).await;
        for w in wants {
            match outcome(&answer, w.chrome_tab_id) {
                Ok(()) => closed.push(w.name),
                Err(e) => not_closed.push(format!("{}: {e}", w.name)),
            }
        }
    }
    let mut v = json!({});
    if !closed.is_empty() {
        v["closed"] = json!(closed);
    }
    if !not_closed.is_empty() {
        v["not_closed"] = json!(not_closed);
    }
    if let Some(r) = filed {
        v["status"] = json!("awaiting_approval");
        v["request_id"] = json!(r.id);
        v["summary"] = json!(r.summary);
        v["awaiting"] = json!(ask.iter().map(|(w, _)| w.name.clone()).collect::<Vec<_>>());
        v["note"] = json!("The tabs under awaiting aren't yours to close (you didn't open them, or they have unsaved changes), so they stay open until your human approves on a card in maiTerm or in maiLink; you are told the outcome in this tab (getRequestStatus reads it meanwhile). Don't ask them in chat: only the card counts.");
    }
    v
}

fn file(state: &Arc<AppState>, app: &AppHandle, caller: &str, ask: &[(Want, Value)], arguments: &Value) -> Result<crate::agent_requests::AgentRequest, String> {
    let window = crate::claude_code::server::find_window_for_tab(state, caller).ok_or("Your tab isn't in any maiTerm window, so there is nowhere to ask.")?;
    let s = |t: &Value, k: &str| t.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let mut tabs = Vec::new();
    let mut effects = Vec::new();
    for (w, t) in ask {
        let (title, url) = (short(&s(t, "title")), s(t, "url"));
        let dirty = t.get("dirty").and_then(Value::as_bool) == Some(true);
        effects.push(card_line(&title, &url, &w.browser, w.handle.is_some(), w.scope, dirty));
        tabs.push(json!({
            "conn_id": w.conn_id,
            "client_id": w.client_id,
            "browser": w.browser,
            "chrome_tab_id": w.chrome_tab_id,
            "handle": w.handle,
            "title": title,
            "url": url,
            "page": s(t, "page"),
            "dirty": dirty,
        }));
    }
    effects.push("A tab stays open if it shows another page by the time you approve, or has unsaved changes this card doesn't mention.".into());
    let summary = match ask {
        [(w, _)] => format!("Close a {} tab", w.browser),
        _ => format!("Close {} browser tabs", ask.len()),
    };
    let reason = arguments.get("reason").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    crate::agent_requests::file(app, state, caller, &window, KIND, json!({ "tabs": tabs }), summary, effects, reason)
}

fn card_line(title: &str, url: &str, browser: &str, linked: bool, scope: Scope, dirty: bool) -> String {
    let link = match (linked, scope) {
        (false, _) => "",
        (true, Scope::Tab) => ", linked to this agent",
        (true, Scope::Workspace) => ", shared with every agent in its workspace",
        (true, Scope::Window) => ", shared with every agent in its window",
    };
    let lost = if dirty { " It has unsaved changes, which are lost." } else { "" };
    format!("Closes {} \u{2014} \u{201C}{title}\u{201D} ({browser}{link}).{lost}", shown(url))
}

/// Carry out an approved request from what was stored at filing (the window's executor calls it).
pub async fn carry_out(state: &Arc<AppState>, id: &str) -> Result<String, String> {
    let r = crate::agent_requests::get(id).ok_or("the request is gone")?;
    if r.kind != KIND || r.status != "approved" {
        return Err("only an approved tab close request is carried out".into());
    }
    // The asking tab may have been reloaded (a new id) since it asked. Closed: the human approved
    // the closing itself, and its links went with it, so only free tabs still match.
    let target = {
        let reg = REG.lock();
        current_id(state, &reg, &r.tab_id)
    }
    .unwrap_or_else(|| r.tab_id.clone());
    let tabs = r.args.get("tabs").and_then(Value::as_array).cloned().unwrap_or_default();
    let name = |t: &Value| shown(t.get("url").and_then(Value::as_str).unwrap_or("the tab"));
    let mut said = Vec::new();
    let mut keyed = Vec::new();
    for t in tabs {
        let s = |k: &str| t.get(k).and_then(Value::as_str);
        match conn_now(s("conn_id").unwrap_or(""), s("client_id")) {
            Some(c) => keyed.push((c, t)),
            None => said.push(format!("not {}: its browser disconnected from maiTerm", name(&t))),
        }
    }
    let mut any = false;
    for (conn_id, tabs) in by_conn(&keyed) {
        let frames: Vec<Value> = tabs.iter().map(|t| json!({ "chromeTabId": t["chrome_tab_id"], "handle": t["handle"], "page": t["page"], "dirty": t["dirty"] })).collect();
        let answer = conn_request(&conn_id, "closeTabs", json!({ "target": { "id": target }, "tabs": frames }), CLOSE_TIMEOUT).await;
        for t in &tabs {
            match outcome(&answer, t["chrome_tab_id"].as_i64().unwrap_or(-1)) {
                Ok(()) => {
                    any = true;
                    said.push(format!("closed {}", name(t)));
                }
                Err(e) => said.push(format!("not {}: {e}", name(t))),
            }
        }
    }
    let line = said.join("; ");
    if any { Ok(line) } else { Err(if line.is_empty() { "nothing was closed".into() } else { line }) }
}

#[tauri::command]
pub async fn browser_close_carry_out(state: tauri::State<'_, Arc<AppState>>, id: String) -> Result<String, String> {
    carry_out(&state, &id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_counts_as_closed_only_when_the_browser_says_so() {
        let v = Ok(json!({ "tabs": [
            { "chromeTabId": 1, "closed": true },
            { "chromeTabId": 2, "closed": false, "error": "still open" },
            { "chromeTabId": 3 },
        ] }));
        assert!(outcome(&v, 1).is_ok());
        assert_eq!(outcome(&v, 2).unwrap_err(), "still open");
        assert!(outcome(&v, 3).is_err());
        assert!(outcome(&v, 4).is_err(), "one it said nothing about");
        assert!(outcome(&Err("timed out".into()), 1).unwrap_err().contains("may or may not"));
    }

    #[test]
    fn the_card_says_which_page_and_who_else_uses_it() {
        assert_eq!(card_line("Orders", "https://a.example.com/orders", "Chrome", false, Scope::Tab, false), "Closes a.example.com/orders \u{2014} \u{201C}Orders\u{201D} (Chrome).");
        assert!(card_line("x", "https://a.example.com/", "Chrome", true, Scope::Workspace, false).contains("every agent in its workspace"));
        assert!(card_line("x", "https://a.example.com/", "Chrome", true, Scope::Tab, true).ends_with("unsaved changes, which are lost."));
    }

    #[test]
    fn an_unknown_name_is_refused_by_name() {
        let e = resolve("close-test-agent", &["b9".into(), "c4".into()]).err().unwrap();
        assert_eq!(e.len(), 2);
        assert!(e[0].starts_with("b9: "));
    }
}
