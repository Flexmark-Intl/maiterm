//! The `decision://` scheme: how a window reads the files behind a decision card's options
//! (protocol 0.37, `decision_files.rs`), to compare them the way the phone does.
//! `decision://localhost/<asset id>`, or `http://decision.localhost/<asset id>` on Windows.
//!
//! Served by asset id only, never a path: the webview can't name a file, and an ssh tab's option
//! path isn't on this computer anyway; the staged copy is. Only a `decision` asset is served, and
//! only to a window that holds the tab that asked, so one window can't read another's questions.
//! The bytes go out through the gallery's own file answer (`hive::gallery::serve::serve_file`):
//! `nosniff`, `sandbox`, nothing as HTML, and `Range` for seeking a long take.
//!
//! **`Access-Control-Allow-Origin`.** The page is another origin than this scheme, and Web Audio
//! plays a cross-origin media element as silence unless it was fetched with CORS. The compare
//! view routes every take through a gain node, so without this header every take is silent.

use std::sync::Arc;

use tauri::http::{header, HeaderValue, Method, Request, Response, StatusCode, Uri};
use tauri::{AppHandle, Manager, UriSchemeResponder};

use super::assets::{self, AssetRecord};
use crate::hive::gallery::serve::{empty, safe_mime, serve_file};
use crate::state::{AppData, AppState};

pub const SCHEME: &str = "decision";
/// The host on Windows, where a custom scheme is served as `http://<scheme>.localhost`.
pub const WINDOWS_HOST: &str = "decision.localhost";

/// An asset id as the store mints it: nothing that could leave the assets folder.
fn is_asset_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 80 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The asset a URL names, or None for anything else: another host, a port, a path with more
/// than one component, an id that isn't one.
pub fn parse_uri(uri: &Uri) -> Option<String> {
    let (scheme, host) = (uri.scheme_str()?, uri.host()?);
    let ours = (scheme == SCHEME && host == "localhost") || (matches!(scheme, "http" | "https") && host == WINDOWS_HOST);
    if !ours || uri.port().is_some() {
        return None;
    }
    let id = uri.path().strip_prefix('/')?;
    is_asset_id(id).then(|| id.to_string())
}

/// Whether window `label` holds tab `tab_id` in any of its workspaces.
pub fn window_holds_tab(data: &AppData, label: &str, tab_id: &str) -> bool {
    data.window(label)
        .is_some_and(|w| w.workspaces.iter().any(|ws| ws.panes.iter().any(|p| p.tabs.iter().any(|t| t.id == tab_id))))
}

/// Whether this record may be served to a window holding `holds(tab)`.
fn servable(r: &AssetRecord, holds: impl Fn(&str) -> bool) -> bool {
    r.decision && r.available && holds(&r.tab_id)
}

fn serve(app: &AppHandle, label: &str, req: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let head = req.method() == Method::HEAD;
    if !head && req.method() != Method::GET {
        return empty(StatusCode::METHOD_NOT_ALLOWED);
    }
    let Some(id) = parse_uri(req.uri()) else { return empty(StatusCode::NOT_FOUND) };
    let Some((record, path)) = assets::resolve(&id) else { return empty(StatusCode::NOT_FOUND) };
    let Some(state) = app.try_state::<Arc<AppState>>() else { return empty(StatusCode::NOT_FOUND) };
    if !servable(&record, |tab| window_holds_tab(&state.app_data.read(), label, tab)) {
        return empty(StatusCode::NOT_FOUND);
    }
    let range = req.headers().get(header::RANGE).and_then(|v| v.to_str().ok());
    let mut resp = serve_file(&path, safe_mime(&record.mime), range, "decision file");
    resp.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    if head {
        resp.body_mut().clear();
    }
    resp
}

/// The scheme's handler (`lib.rs`): the read runs off the webview's thread.
pub fn handle(app: AppHandle, label: String, req: Request<Vec<u8>>, responder: UriSchemeResponder) {
    tauri::async_runtime::spawn_blocking(move || responder.respond(serve(&app, &label, &req)));
}

/// What the compare view needs to know about one option's file before it loads it: its type
/// (the card compares only when every option's is the same kind), size, and whether it is still
/// on disk. The option itself carries only the path and the asset id.
#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct DecisionFileInfo {
    pub asset_id: String,
    pub mime: String,
    pub bytes: u64,
    pub available: bool,
}

/// The facts for each id that is a decision asset; anything else is left out.
pub fn file_infos(ids: &[String]) -> Vec<DecisionFileInfo> {
    let set: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
    let found = assets::by_ids(&set);
    ids.iter()
        .filter_map(|id| found.get(id))
        .filter(|r| r.decision)
        .map(|r| DecisionFileInfo { asset_id: r.asset_id.clone(), mime: r.mime.clone(), bytes: r.bytes, available: r.available })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uri(s: &str) -> Uri {
        s.parse().unwrap()
    }

    #[test]
    fn only_one_asset_id_on_our_host_is_a_url() {
        assert_eq!(parse_uri(&uri("decision://localhost/abc-123_X")), Some("abc-123_X".into()));
        assert_eq!(parse_uri(&uri("http://decision.localhost/abc")), Some("abc".into()));
        assert_eq!(parse_uri(&uri("decision://other/abc")), None);
        assert_eq!(parse_uri(&uri("decision://localhost:9/abc")), None);
        assert_eq!(parse_uri(&uri("decision://localhost/a/b")), None);
        assert_eq!(parse_uri(&uri("decision://localhost/..")), None);
        assert_eq!(parse_uri(&uri("decision://localhost/")), None);
        assert_eq!(parse_uri(&uri("gallery://localhost/abc")), None);
    }

    fn record(decision: bool, available: bool) -> AssetRecord {
        let mut r = assets::decision_record("a1".into(), "tab1", "take.wav", 10, None);
        r.decision = decision;
        r.available = available;
        r
    }

    #[test]
    fn only_a_decision_file_of_a_tab_the_window_holds_is_served() {
        let holds = |t: &str| t == "tab1";
        assert!(servable(&record(true, true), holds));
        assert!(!servable(&record(false, true), holds), "a sent file is not this scheme's");
        assert!(!servable(&record(true, false), holds), "evicted");
        assert!(!servable(&record(true, true), |_| false), "another window's question");
    }
}
