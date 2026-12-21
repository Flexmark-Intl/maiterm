//! The agents' browser tools (docs/browser-link.md §4). Each acts on the CALLER's links only: the
//! agent tab comes from the connection's stated identity (`OWN_TAB_ONLY_TOOLS`), and the optional
//! `tab` argument is a handle among that agent's own links, never a Chrome tab id.

use serde_json::Value;
use std::sync::Arc;
use tauri::AppHandle;

use super::{
    command, connected, current_handle, drop_dead_link, links_of, pick, prune, site_of,
    tab_name, take_news, Link,
};
use crate::state::AppState;

/// The tool → extension action table. `browserStatus` never reaches the extension.
fn action_for(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "browserNavigate" => "navigate",
        "browserSnapshot" => "snapshot",
        "browserClick" => "click",
        "browserType" => "type",
        "browserPressKey" => "press",
        "browserScreenshot" => "screenshot",
        "browserEval" => "eval",
        "browserConsole" => "console",
        "browserNetwork" => "network",
        "browserWaitFor" => "wait",
        "browserUpload" => "upload",
        _ => return None,
    })
}

pub fn is_browser_tool(tool: &str) -> bool {
    matches!(tool, "browserStatus" | "browserFindTabs" | "browserRequestTabs" | "browserCloseTabs") || action_for(tool).is_some()
}

/// What an agent without a usable link is told: the step only its human can take.
fn not_linked(state: &Arc<AppState>, tab_id: &str) -> String {
    let name = tab_name(state, tab_id).unwrap_or_else(|| "this tab".into());
    if !connected() {
        return "The maiTerm Chrome extension isn't connected. Ask your human to install it \
                (maiTerm → Preferences → Chrome extension) and make sure Chrome is open."
            .into();
    }
    format!(
        "Your tab isn't linked to a Chrome tab. Find the page among your human's open tabs with \
         browserFindTabs and ask for it with browserRequestTabs (they approve it on a card), or ask \
         them to open it in Chrome, click the maiTerm extension's icon, and choose \u{201C}{name}\u{201D}."
    )
}

fn error(msg: impl Into<String>) -> Value {
    serde_json::json!({ "error": msg.into() })
}

/// Hand the agent what changed about its linked tabs since its last call, on whatever it gets back.
fn with_news(mut v: Value, news: Vec<String>) -> Value {
    if news.is_empty() {
        return v;
    }
    if let Some(content) = v.get_mut("__mcp_content").and_then(|c| c.as_array_mut()) {
        content.insert(0, serde_json::json!({ "type": "text", "text": format!("Your linked tabs changed:\n- {}", news.join("\n- ")) }));
    } else if let Some(o) = v.as_object_mut() {
        o.insert("linked_tabs_changed".into(), serde_json::json!(news));
    }
    v
}

/// A ref names its tab (`b1:e42`, as browserSnapshot writes them), so a ref from one page can't
/// land on another when the agent's current tab has moved. A bare `e42` is taken as before.
fn split_ref(r: &str) -> (Option<&str>, &str) {
    match r.split_once(':') {
        Some((tab, rest)) if tab.starts_with(['b', 's']) && tab.len() > 1 && tab[1..].chars().all(|c| c.is_ascii_digit()) => (Some(tab), rest),
        _ => (None, r),
    }
}

fn tab_line(l: &Link) -> String {
    format!("Tab {}{}: {} — {}", l.handle, purpose_part(l), l.title, l.url)
}

/// ` (for "staging admin")`, or nothing when the human wrote no purpose.
fn purpose_part(l: &Link) -> String {
    if l.purpose.is_empty() {
        String::new()
    } else {
        format!(" (for \u{201C}{}\u{201D})", l.purpose)
    }
}

/// One tab in a list the agent chooses from: its handle, what it is for, and where it is now.
fn choice(l: &Link) -> String {
    format!("{}{} now on {}", l.handle, purpose_part(l), site_of(&l.url))
}

/// browserNavigate (and browserUpload) with several linked tabs and none named: refused. The
/// current tab is only the last one the agent named, and loading a page there is how a tab kept
/// for one job (a signed-in admin) ends up showing another's; a file sent to the wrong site is
/// worse.
fn navigate_needs_a_tab(mine: &[Link], verb: &str) -> Option<String> {
    (mine.len() > 1).then(|| {
        format!(
            "You have {} linked tabs, each for its own job: say which one should {verb} with tab. Yours: {}.",
            mine.len(),
            mine.iter().map(choice).collect::<Vec<_>>().join("; ")
        )
    })
}

/// Does `url` start with a scheme? The same rule as driver.js `navigate`: letters, digits, `+.-`,
/// then a colon, and not a port (`localhost:3000` is a host).
fn has_scheme(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else { return false };
    let mut c = scheme.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic())
        && c.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '.' | '-'))
        && !rest.starts_with(|ch: char| ch.is_ascii_digit())
}

/// Loading `url` in `target` when ANOTHER of the agent's tabs already has that site open, and
/// `target` isn't on it: likely the wrong tab. Said after the fact (the page has loaded), with the
/// way back.
fn same_site_warning(mine: &[Link], target: &Link, url: &str) -> Option<String> {
    let url = url.trim();
    if matches!(url, "back" | "forward" | "reload") {
        return None;
    }
    // As the extension loads it (driver.js `navigate`): no scheme is https, and a scheme without a
    // host (about:, data:, javascript:) names no site.
    let site = match has_scheme(url) {
        true if url.contains("://") => site_of(url),
        true => return None,
        false => site_of(&format!("https://{url}")),
    };
    if site_of(&target.url) == site {
        return None;
    }
    let others: Vec<&Link> = mine.iter().filter(|l| l.handle != target.handle && site_of(&l.url) == site).collect();
    if others.is_empty() {
        return None;
    }
    let back = if target.url.is_empty() { String::new() } else { format!(" To put {} back, navigate it to {}.", target.handle, target.url) };
    Some(format!(
        "{} already has {site} open: {}. If that is the tab you meant, use it next time.{back}",
        others.iter().map(|l| l.handle.as_str()).collect::<Vec<_>>().join(" and "),
        others.iter().map(|l| choice(l)).collect::<Vec<_>>().join("; "),
    ))
}

/// Run a browser tool. Results in `__mcp_content` are passed through as the MCP content array
/// (an image, or plain text that would read badly JSON-escaped).
pub async fn handle_tool(tool: &str, arguments: &Value, state: &Arc<AppState>, app: &AppHandle) -> Value {
    let Some(tab_id) = arguments.get("tabId").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) else {
        return error("tabId is required: run /maiterm init, then call this without one.");
    };
    // The tool list is cached by the agent, so a tool can outlive the switch being turned off.
    if !super::enabled(state) {
        return error("The browser link is turned off in maiTerm. Only your human can turn it on (Preferences → Chrome extension).");
    }
    prune(state, app);
    let news = take_news(tab_id);
    let handle = arguments.get("tab").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());

    // Finding and asking need no link: they are how an agent gets one (§4.2).
    if tool == "browserFindTabs" {
        return with_news(super::find::find(state, tab_id, arguments).await, news);
    }
    if tool == "browserRequestTabs" {
        return with_news(super::find::request(state, app, tab_id, arguments).await, news);
    }
    if tool == "browserCloseTabs" {
        return with_news(super::close::request(state, app, tab_id, arguments).await, news);
    }
    if tool == "browserStatus" {
        let links = links_of(tab_id);
        if links.is_empty() {
            let v = serde_json::json!({ "linked": false, "extension_connected": connected(), "how": not_linked(state, tab_id) });
            return with_news(v, news);
        }
        let current = current_handle(tab_id);
        let tabs: Vec<Value> = links
            .iter()
            .map(|l| {
                serde_json::json!({
                    "tab": l.handle,
                    "title": l.title,
                    "url": l.url,
                    "browser": l.browser,
                    "scope": l.scope,
                    "opened_by": l.opened_by,
                    "opened_by_you": l.agent_opened,
                    "purpose": (!l.purpose.is_empty()).then_some(&l.purpose),
                    "current": current.as_deref() == Some(l.handle.as_str()),
                })
            })
            .collect();
        let v = serde_json::json!({
            "linked": true,
            "tabs": tabs,
            "note": "A browser tool acts on the tab you name with tab, which then becomes current, or else on the current one; browserNavigate needs tab whenever you have several. A tab's purpose is what your human said it is for: load a page in the tab whose purpose fits. A tab your human links later, or one a page opens, doesn't become current until you name it. Refs from browserSnapshot carry their tab (b1:e42), so a click or type with one goes to that tab. When you are done with a tab you opened (opened_by_you) and nothing in it is left for your human to see, close it with browserCloseTabs.",
        });
        return with_news(v, news);
    }

    let Some(action) = action_for(tool) else {
        return error(format!("unknown browser tool {tool}"));
    };
    let raw_ref = arguments.get("ref").and_then(|v| v.as_str());
    let (ref_tab, bare_ref) = raw_ref.map(split_ref).unwrap_or((None, ""));
    if let (Some(t), Some(r)) = (handle, ref_tab) {
        if t != r {
            return with_news(error(format!("ref {} is from tab {r}, not {t}.", raw_ref.unwrap_or(""))), news);
        }
    }
    if tool == "browserNavigate" && handle.is_none() {
        if let Some(e) = navigate_needs_a_tab(&links_of(tab_id), "load this") {
            return with_news(error(e), news);
        }
    }
    if tool == "browserUpload" && handle.is_none() && ref_tab.is_none() {
        if let Some(e) = navigate_needs_a_tab(&links_of(tab_id), "get the files") {
            return with_news(error(e), news);
        }
    }
    let link = match pick(tab_id, handle.or(ref_tab)) {
        None => return with_news(error(not_linked(state, tab_id)), news),
        Some(Err(e)) => return with_news(error(e), news),
        Some(Ok(l)) => l,
    };
    if tool == "browserUpload" {
        let at = raw_ref.map(|_| Value::String(bare_ref.to_string())).unwrap_or(Value::Null);
        return with_news(super::upload::run(state, app, tab_id, &link, arguments, at).await, news);
    }
    let mut args = arguments.clone();
    if let Some(o) = args.as_object_mut() {
        o.remove("tabId");
        o.remove("tab");
        if raw_ref.is_some() {
            o.insert("ref".into(), Value::String(bare_ref.to_string()));
        }
    }
    let warning = match (action, arguments.get("url").and_then(|v| v.as_str())) {
        ("navigate", Some(url)) => same_site_warning(&links_of(tab_id), &link, url),
        _ => None,
    };
    let out = match command(state, tab_id, &link, action, args).await {
        Err(e) if e.is_dead_tab(action) => {
            let msg = if drop_dead_link(app, &link, false) {
                "That Chrome tab is no longer open and has been unlinked.".to_string()
            } else {
                e.message
            };
            serde_json::json!({ "tab": link.handle, "error": msg })
        }
        Err(e) => serde_json::json!({ "tab": link.handle, "error": e.message }),
        Ok(r) => match action {
            "screenshot" => match r.get("data").and_then(|d| d.as_str()) {
                Some(data) => serde_json::json!({ "__mcp_content": [
                    { "type": "text", "text": tab_line(&link) },
                    { "type": "image", "data": data, "mimeType": r.get("mimeType").and_then(|m| m.as_str()).unwrap_or("image/png") }
                ]}),
                None => error("The browser returned no image."),
            },
            "snapshot" => {
                let head = format!(
                    "Tab: {}{}\nPage: {}\nURL: {}\n\n",
                    link.handle,
                    purpose_part(&link),
                    r.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                    r.get("url").and_then(|v| v.as_str()).unwrap_or("")
                );
                let body = r.get("text").and_then(|v| v.as_str()).unwrap_or("").replace("[ref=e", &format!("[ref={}:e", link.handle));
                serde_json::json!({ "__mcp_content": [{ "type": "text", "text": format!("{head}{body}") }] })
            }
            _ => match r {
                Value::Object(mut o) => {
                    o.insert("tab".into(), Value::String(link.handle.clone()));
                    if let Some(w) = warning {
                        o.insert("warning".into(), Value::String(w));
                    }
                    Value::Object(o)
                }
                other => serde_json::json!({ "tab": link.handle, "result": other }),
            },
        },
    };
    with_news(out, news)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_keep_their_private_or_shared_handle() {
        assert_eq!(split_ref("s13:e42"), (Some("s13"), "e42"));
        assert_eq!(split_ref("b1:e42"), (Some("b1"), "e42"));
        assert_eq!(split_ref("e42"), (None, "e42"));
    }

    fn tab(handle: &str, url: &str, purpose: &str) -> Link {
        Link {
            target_id: "t".into(),
            scope: super::super::Scope::Tab,
            member_ids: vec![],
            chrome_tab_id: 1,
            handle: handle.into(),
            opened_by: None,
            agent_opened: false,
            conn_id: "c".into(),
            browser: "Chrome".into(),
            title: String::new(),
            url: url.into(),
            purpose: purpose.into(),
            told_label: String::new(),
        }
    }

    /// With several tabs, a navigation names its tab; the refusal lists each with its job.
    #[test]
    fn navigate_names_a_tab_when_several_are_linked() {
        let admin = tab("b1", "https://admin.example.com/users", "staging admin");
        let shop = tab("b2", "https://shop.example.com/", "");
        assert!(navigate_needs_a_tab(std::slice::from_ref(&admin), "load this").is_none());
        let e = navigate_needs_a_tab(&[admin, shop], "load this").unwrap();
        assert!(e.contains("b1 (for \u{201C}staging admin\u{201D}) now on admin.example.com"), "{e}");
        assert!(e.contains("b2 now on shop.example.com"), "{e}");
    }

    /// Loading a site another tab already holds, into a tab that isn't on it, is warned about.
    #[test]
    fn loading_another_tabs_site_is_warned_about() {
        let admin = tab("b1", "https://admin.example.com/users", "staging admin");
        let shop = tab("b2", "https://shop.example.com/cart", "");
        let mine = [admin.clone(), shop.clone()];
        let w = same_site_warning(&mine, &shop, "https://admin.example.com/settings").unwrap();
        assert!(w.starts_with("b1 already has admin.example.com open"), "{w}");
        assert!(w.contains("navigate it to https://shop.example.com/cart"), "{w}");
        // Within its own site, a new site, or back/reload: nothing to say.
        assert!(same_site_warning(&mine, &admin, "https://admin.example.com/settings").is_none());
        assert!(same_site_warning(&mine, &shop, "https://docs.example.com/").is_none());
        assert!(same_site_warning(&mine, &shop, "back").is_none());
        assert!(same_site_warning(&mine, &shop, "admin.example.com/settings").is_some(), "no scheme is https");
        let blank = tab("b3", "about:blank", "");
        let with_blank = [admin.clone(), shop.clone(), blank];
        assert!(same_site_warning(&with_blank, &shop, "about:blank").is_none(), "about: names no site");
        assert!(same_site_warning(&with_blank, &shop, "data:text/html,hi").is_none());
        let local = tab("b4", "http://localhost:3000/", "");
        assert!(same_site_warning(&[local, shop.clone()], &shop, "localhost:3000/x").is_some(), "a port is not a scheme");
    }
}
