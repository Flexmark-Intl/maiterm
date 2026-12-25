//! Agent requests that only the human can approve (docs/agent-requests.md).
//!
//! Some MCP tools change things an agent must not change on its own say-so: which tabs share a
//! mesh or a bridge (who can message whom), starting a new agent tab, and restarting or updating maiTerm. Those tools do not act.
//! They file a request here and answer "awaiting approval"; the human approves or denies it on a
//! card (the Loom's Decisions, a toast, the phone), and only then does the window that owns the
//! target carry it out, from the arguments stored HERE — never from anything the agent sends
//! later.
//!
//! The approval is decided only through `decide` — the Tauri command a click invokes and the
//! phone's authenticated endpoint. Nothing on the MCP side can reach it. An agent's own
//! AskUserQuestion is not evidence (its answer is whatever the agent says it was), and Claude's
//! tool-permission dialog is skipped by an allowlist or auto mode, so neither counts.
//!
//! A request waits for as long as the human takes (2026-12-24, Darryl: a time limit only lost
//! work). It ends unanswered only when nobody is left to tell or to carry it out
//! (`end_orphans`). So a card can be days old: whoever carries it out checks that what it says is
//! still true, and refuses with "ask again" when it isn't.
//!
//! The waiting ones are saved (`agent-requests.json` in the data folder), so they outlive a
//! restart. Only those: an approval halfway through when maiTerm stops must not run again.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use tauri::{AppHandle, Emitter};

/// How long a settled request is kept for `getRequestStatus` and the card's outcome line.
const SETTLED_TTL_MS: u64 = 60 * 60 * 1000;
/// How long an approved request may take to be carried out before it is reported failed.
const APPROVED_TTL_MS: u64 = 5 * 60 * 1000;
const RESTART_APPROVED_TTL_MS: u64 = 30 * 60 * 1000;
/// Pending requests one tab may hold: enough for a real reorganisation, not a flood of cards.
const MAX_PENDING_PER_TAB: usize = 5;
/// Rust carries an approved Hive land out itself and settles it once it is under way; a lock
/// wait or a merge in a big repo can take a while before that.
const HIVE_APPROVED_TTL_MS: u64 = 30 * 60 * 1000;

/// What a request asks for. A string on the wire (never a serde enum: an unknown variant in
/// stored state wipes it on a downgrade), checked against this list when filed.
pub const KINDS: [&str; 22] = [
    "mesh_enable",
    "mesh_disable",
    "mesh_link",
    "mesh_unlink",
    "tab_move",
    "workspace_move",
    "tab_create",
    "restart",
    // Reloading another agent's tab interrupts it; reloading a window drops its interface state
    // (editor buffers). An agent's reload of its OWN tab is not asked (it is the one interrupted).
    "tab_reload",
    "window_reload",
    // A 1:1 Agent Bridge (bridgeWith): the other way two agents come to message each other.
    // Closing its own (disconnectBridge) isn't asked: it only takes access away. The phone draws a
    // kind from its text fields, so new kinds need no protocol change (docs/mailink-protocol.md §4.4).
    "bridge_connect",
    "bridge_fork",
    // A remote MCP server maiTerm signs in to and serves to every agent (docs/mcp-proxy.md §7).
    // Asked like a new agent: it changes what every agent session in its workspaces can reach.
    "mcp_add",
    // A Hive's land the human approves (docs/hive.md §8.1's config rule, Landing = Ask me, §8.3's
    // integration mode), and the coordinator's undo of one (§8.6). Filed and carried out by Rust
    // alone (`hive::land::approval`), never by a window.
    "hive_land",
    "hive_undo",
    // The coordinator's change of its Hive's settings (docs/hive.md §3.4): workers at once,
    // models, the hosts workers reach. Filed and carried out by Rust (`hive::change`).
    "hive_settings",
    // The coordinator's ask for a media capability its Hive lacks (`hiveRequestCapability`,
    // docs/hive-media.md §8). Filed by Rust (`hive::tool_setup`); approving it opens the setup
    // sheet in the Hive's window, and the capability joins the Hive once it is Ready.
    crate::hive::tool_setup::KIND,
    // An ordinary agent's offer of a Hive (`proposeHive`, docs/hive.md §3.7). Filed and carried
    // out by its window like any request: on the desktop an approval opens the Create sheet
    // filled in, from the phone it is the Create. Not a Hive kind: no Hive exists yet.
    PROPOSE_KIND,
    // A Mattermost post the agent may not make on its own: a new thread, a post in a thread it
    // isn't bound to, the first post in a thread it bound itself. Filed by the comms tools
    // (claude_code/server.rs); the filing window's approval calls `comms_carry_out_request`,
    // which posts the stored message and the attachment copies made at filing.
    crate::claude_code::server::COMMS_POST_KIND,
    // Files an agent puts into a web page through a linked Chrome tab from outside its own
    // folders, and a folder it may upload from (docs/browser-link.md §4.1). Filed by
    // `browser_link::upload`; the filing window's approval calls `browser_upload_carry_out`,
    // which uploads the copies made at filing.
    crate::browser_link::upload::KIND,
    // Chrome tabs an agent found among its human's open tabs, or a new tab at an address, to link
    // to it (docs/browser-link.md §4.2). Filed by `browser_link::find`; the filing window's
    // approval calls `browser_link_carry_out`, which has the extension link them.
    "browser_link",
    // Chrome tabs to close that the agent didn't open itself (docs/browser-link.md §4.4). Filed by
    // `browser_link::close`; the filing window's approval calls `browser_close_carry_out`.
    crate::browser_link::close::KIND,
];

/// `proposeHive`'s request (docs/hive.md §3.7).
pub const PROPOSE_KIND: &str = "hive_propose";

/// The kinds Rust files and carries out itself: no window files one, and an approval runs in
/// Rust (`hive::land::approval::on_approved`) instead of being handed to a window.
pub fn is_hive_kind(kind: &str) -> bool {
    matches!(kind, "hive_land" | "hive_undo" | "hive_settings" | crate::hive::tool_setup::KIND)
}

/// Which module carries out a Hive kind. Every kind is named: a Hive kind this build doesn't
/// route is refused, never run as a land (a `tool_setup` approval once fell through to one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HiveRoute {
    Settings,
    ToolSetup,
    Land,
    Unknown,
}

fn hive_route(kind: &str) -> HiveRoute {
    match kind {
        crate::hive::change::KIND => HiveRoute::Settings,
        crate::hive::tool_setup::KIND => HiveRoute::ToolSetup,
        "hive_land" | "hive_undo" => HiveRoute::Land,
        _ => HiveRoute::Unknown,
    }
}

/// An approved Hive request, carried out in Rust by the module that filed it.
fn hive_approved(app: &AppHandle, r: &AgentRequest) {
    match hive_route(&r.kind) {
        HiveRoute::Settings => crate::hive::change::on_approved(app, r),
        HiveRoute::ToolSetup => crate::hive::tool_setup::on_approved(app, r),
        HiveRoute::Land => crate::hive::land::approval::on_approved(app, r),
        HiveRoute::Unknown => {
            log::warn!("[requests] {} approved, but this build carries out no such Hive request ({})", r.kind, r.id);
            settle(app, &r.id, false, format!("this build of maiTerm can\u{2019}t carry out a {} request", r.kind));
        }
    }
}

/// A Hive request denied, or ended unanswered: the module that filed it tells the coordinator.
fn hive_closed(app: &AppHandle, r: &AgentRequest) {
    match hive_route(&r.kind) {
        HiveRoute::Settings => crate::hive::change::on_closed(app, r),
        HiveRoute::ToolSetup => crate::hive::tool_setup::on_closed(app, r),
        HiveRoute::Land => crate::hive::land::approval::on_closed(app, r),
        HiveRoute::Unknown => {}
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRequest {
    pub id: String,
    /// The tab whose agent asked (a STATED identity — see the tools' refusal lists).
    pub tab_id: String,
    /// The window that filed it, which owns the target and carries it out.
    pub window_label: String,
    pub kind: String,
    /// Exactly what runs on approval. Built by maiTerm from the tool call, never edited after.
    pub args: Value,
    /// What the card says will happen, written by maiTerm (not the agent), one line.
    pub summary: String,
    /// Consequences the human should weigh, one line each.
    pub effects: Vec<String>,
    /// The agent's stated reason, shown as the agent's words.
    pub reason: Option<String>,
    /// Who asked, as the tab read when it asked: a request can outlive the tab's name, or the
    /// tab (maiLink 0.23 shows it to approve against).
    pub asker_title: String,
    pub asker_workspace: String,
    pub requested_at: u64,
    /// pending → approved → done | failed; pending → denied | failed (ended unanswered).
    pub status: String,
    pub decided_at: Option<u64>,
    /// "desktop" | "phone".
    pub decided_by: Option<String>,
    pub outcome: Option<String>,
}

/// Filled from disk by whoever touches it first, so nobody sees a list still to be loaded: the
/// sweeps of staged attachments delete every copy no open request points at.
static REQUESTS: LazyLock<parking_lot::Mutex<Vec<AgentRequest>>> =
    LazyLock::new(|| parking_lot::Mutex::new(store_path().map(|p| load_waiting(&p)).unwrap_or_default()));

// ── On disk ─────────────────────────────────────────────────────────────────────────────────

/// Kinds that don't outlive the run: a restart has done what the reloads and the restart asked
/// for, and the Hive files its own lands and undos again at startup (`refile_pending`).
const NOT_SAVED: [&str; 5] = ["restart", "tab_reload", "window_reload", "hive_land", "hive_undo"];

fn is_saved(r: &AgentRequest) -> bool {
    r.status == "pending" && KINDS.contains(&r.kind.as_str()) && !NOT_SAVED.contains(&r.kind.as_str())
}

fn store_path() -> Option<PathBuf> {
    // Tests never touch the real data folder; they pass `load_waiting` and `write_waiting` a path.
    #[cfg(test)]
    return None;
    #[cfg(not(test))]
    crate::state::persistence::app_data_dir().map(|p| p.join("agent-requests.json"))
}

/// The saved requests, all pending. One this build can't read or doesn't know is left out; a file
/// it can't read at all is moved aside for a human rather than overwritten by the next save.
fn load_waiting(path: &Path) -> Vec<AgentRequest> {
    let read = match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str::<Vec<Value>>(&raw).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => Err(e.to_string()),
    };
    match read {
        Ok(rows) => rows.into_iter().filter_map(|v| serde_json::from_value::<AgentRequest>(v).ok()).filter(is_saved).collect(),
        Err(e) => {
            let aside = path.with_extension(format!("unreadable-{}.json", now_ms()));
            let _ = std::fs::rename(path, &aside);
            log::error!("[requests] {} is unreadable ({e}); moved aside to {}", path.display(), aside.display());
            Vec::new()
        }
    }
}

/// 0600: a request holds what an agent wants to post.
fn write_waiting(path: &Path, json: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let written = open.open(&tmp).and_then(|mut f| f.write_all(json.as_bytes())).and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// What the file holds, and the lock that keeps two saves in order. Taken before REQUESTS, which
/// is never held while writing.
static SAVED: LazyLock<parking_lot::Mutex<Option<String>>> = LazyLock::new(Default::default);

/// Write the waiting requests, when they differ from what was last written. False when it couldn't.
fn save() -> bool {
    let Some(path) = store_path() else { return true };
    let mut saved = SAVED.lock();
    let waiting: Vec<AgentRequest> = REQUESTS.lock().iter().filter(|r| is_saved(r)).cloned().collect();
    let written = serde_json::to_string_pretty(&waiting).map_err(std::io::Error::other).and_then(|json| {
        if saved.as_ref() != Some(&json) {
            write_waiting(&path, &json)?;
            *saved = Some(json);
        }
        Ok(())
    });
    if let Err(e) = written {
        *saved = None;
        log::error!("[requests] cannot save the waiting requests to {}: {e}", path.display());
        return false;
    }
    true
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// For the events an unreported approval owes: set by whatever approves one.
static APP: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();
/// Approvals a sweep found nobody reported on, waiting to be announced once the lock that found
/// them is released.
static UNREPORTED: LazyLock<parking_lot::Mutex<Vec<AgentRequest>>> = LazyLock::new(Default::default);

/// Announce what a sweep failed, like any other settle: the asking agent is told
/// (`agent-request-settled`). Call with the REQUESTS lock released.
fn flush_unreported() {
    let failed = std::mem::take(&mut *UNREPORTED.lock());
    if failed.is_empty() {
        return;
    }
    if let Some(app) = APP.get() {
        for r in &failed {
            log::info!("[requests] {} {} ({}): never reported back", r.kind, r.status, r.id);
            let _ = app.emit("agent-request-settled", r);
            if is_hive_kind(&r.kind) {
                hive_closed(app, r);
            }
        }
        let _ = app.emit("agent-requests-changed", ());
    }
}

/// Fail an approval nobody reported back on, forget what settled long ago. A pending request has
/// no deadline.
fn sweep(list: &mut Vec<AgentRequest>, now: u64) {
    let mut moved = Vec::new();
    for r in list.iter_mut() {
        // Approved but never reported back: the window that was to carry it out closed or
        // reloaded. Said so, rather than showing "approved" for good.
        // A restart that installs an update first downloads it, which can take longer than any
        // other kind runs; reporting it failed meanwhile told the agent so while it went ahead.
        let ttl = match r.kind.as_str() {
            "restart" => RESTART_APPROVED_TTL_MS,
            k if is_hive_kind(k) => HIVE_APPROVED_TTL_MS,
            _ => APPROVED_TTL_MS,
        };
        if r.status == "approved" && now.saturating_sub(r.decided_at.unwrap_or(now)) >= ttl {
            r.status = "failed".into();
            r.outcome = Some("approved, but the window that was to carry it out never reported back".into());
            moved.push(r.clone());
        }
    }
    let moved = !moved.is_empty() && {
        UNREPORTED.lock().extend(moved);
        true
    };
    // Found here, on a read, so it moves the revision itself.
    if moved {
        REVISION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    list.retain(|r| {
        r.status == "pending"
            || r.status == "approved"
            || now.saturating_sub(r.decided_at.unwrap_or(r.requested_at)) < SETTLED_TTL_MS
    });
}

/// Moves on every change, so the phone's socket sends the list only when it moved.
static REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The current revision, after a sweep: a poller's check is what finds an unreported approval.
pub fn revision() -> u64 {
    sweep(&mut REQUESTS.lock(), now_ms());
    flush_unreported();
    REVISION.load(std::sync::atomic::Ordering::Relaxed)
}

fn changed(app: &AppHandle) {
    save();
    REVISION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let _ = app.emit("agent-requests-changed", ());
}

/// Pending requests per asking tab (`Chat.requestsWaiting`, maiLink 0.23).
pub fn waiting_by_tab() -> std::collections::HashMap<String, u64> {
    let mut out = std::collections::HashMap::new();
    for r in list().iter().filter(|r| r.status == "pending") {
        *out.entry(r.tab_id.clone()).or_insert(0) += 1;
    }
    out
}

/// 2100-01-01. A phone older than maiLink 0.40 drops a request whose `expiresAt` isn't a number
/// and hides one past it, so it is served a time that never comes.
const NO_DEADLINE_MS: u64 = 4_102_444_800_000;

/// A request as the phone draws it (maiLink protocol 0.23 `AgentRequest`). Every word on the card
/// is maiTerm's except `reason`.
pub fn wire(r: &AgentRequest) -> Value {
    serde_json::json!({
        "id": r.id,
        "tabId": r.tab_id,
        "asker": { "tabId": r.tab_id, "title": r.asker_title, "workspace": r.asker_workspace },
        "kind": r.kind,
        "summary": r.summary,
        "effects": r.effects,
        "reason": r.reason,
        "onDeny": "The agent is told you denied it.",
        "status": r.status,
        "requestedAt": r.requested_at,
        "expiresAt": NO_DEADLINE_MS,
        "noDeadline": true,
    })
}

/// File a request (the tool side). An identical one already pending is returned instead of a
/// second card. `Err` when the kind is unknown or the tab already has its fill of pending ones.
#[allow(clippy::too_many_arguments)]
pub fn file(
    app: &AppHandle,
    state: &crate::state::AppState,
    tab_id: &str,
    window_label: &str,
    kind: &str,
    args: Value,
    summary: String,
    effects: Vec<String>,
    reason: Option<String>,
) -> Result<AgentRequest, String> {
    if !KINDS.contains(&kind) {
        return Err(format!("unknown request kind {kind}"));
    }
    // Its card's words and arguments are Rust's, from the Hive's own records: a window (and so
    // an agent's tool call through one) never files one.
    if is_hive_kind(kind) {
        return Err("maiTerm files a Hive's land and undo requests itself".to_string());
    }
    crate::hive::refuse_request(&state.app_data.read(), kind, &args)?;
    // One route for a media capability (docs/hive-media.md §8): a Hive agent asks for it with
    // hiveRequestCapability, whose approval runs the setup sheet's own add.
    if kind == "mcp_add" && crate::hive::is_hive_role_tab(&state.app_data.read(), tab_id) {
        if let Some(e) = crate::hive::tool_setup::refuse_mcp_add(args.get("url").and_then(Value::as_str).unwrap_or_default()) {
            return Err(e);
        }
    }
    if kind == PROPOSE_KIND {
        // Principle 5 (docs/hive.md §7.3): a Hive agent never starts another Hive.
        if crate::hive::is_hive_role_tab(&state.app_data.read(), tab_id) {
            return Err("A Hive agent can't propose a Hive.".to_string());
        }
        // One proposal per agent: a newer one is the one the human is asked about.
        let replaced = replace_proposals(&mut REQUESTS.lock(), tab_id, &args, now_ms());
        for r in &replaced {
            log::info!("[requests] {} failed ({}): replaced by a newer proposal", r.kind, r.id);
            let _ = app.emit("agent-request-settled", r);
        }
        if !replaced.is_empty() {
            changed(app);
        }
    }
    file_inner(app, state, tab_id, window_label, kind, args, summary, effects, reason, None)
}

/// The tab's pending proposals other than one with these exact arguments (which `file_inner`
/// returns as the same card), ended as failed.
fn replace_proposals(list: &mut [AgentRequest], tab_id: &str, args: &Value, now: u64) -> Vec<AgentRequest> {
    fail_open_where(
        list,
        |r| r.kind == PROPOSE_KIND && r.status == "pending" && r.tab_id == tab_id && r.args != *args,
        "replaced by a newer proposal from the same agent",
        now,
    )
}

/// A Hive's land or undo card (docs/hive.md §8.1, §8.3), filed by Rust from the coordinator's
/// tab. One per land (`args.land_id`): the same land again is the same card, and a newer land of
/// the same task supersedes an older card. `keep` is the id and filing time a restart re-files
/// it under, so it keeps its place.
#[allow(clippy::too_many_arguments)]
pub fn file_hive(
    app: &AppHandle,
    state: &crate::state::AppState,
    tab_id: &str,
    window_label: &str,
    kind: &str,
    args: Value,
    summary: String,
    effects: Vec<String>,
    reason: Option<String>,
    keep: Option<(String, u64)>,
) -> Result<AgentRequest, String> {
    if !is_hive_kind(kind) {
        return Err(format!("{kind} isn't a Hive request"));
    }
    let superseded = supersede(&mut REQUESTS.lock(), kind, &args, now_ms());
    for r in &superseded {
        log::info!("[requests] {} failed ({}): superseded", r.kind, r.id);
        let _ = app.emit("agent-request-settled", r);
    }
    file_inner(app, state, tab_id, window_label, kind, args, summary, effects, reason, keep)
}

/// Pending Hive requests of the same task for another land end as failed: the task's newer
/// land is the one the human is asked about.
fn supersede(list: &mut [AgentRequest], kind: &str, args: &Value, now: u64) -> Vec<AgentRequest> {
    let key = |a: &Value, k: &str| a.get(k).and_then(Value::as_str).map(str::to_string);
    let (hive, task, land) = (key(args, "hive_id"), key(args, "task_id"), key(args, "land_id"));
    if task.is_none() {
        return Vec::new();
    }
    list.iter_mut()
        .filter(|r| r.status == "pending" && r.kind == kind && key(&r.args, "hive_id") == hive && key(&r.args, "task_id") == task && key(&r.args, "land_id") != land)
        .map(|r| {
            r.status = "failed".into();
            r.decided_at = Some(now);
            r.outcome = Some("superseded by a newer land of the same work".to_string());
            r.clone()
        })
        .collect()
}

/// The pending one this would duplicate: the same land for a Hive kind, else the same arguments
/// from the same tab.
fn same_pending<'a>(list: &'a [AgentRequest], tab_id: &str, kind: &str, args: &Value) -> Option<&'a AgentRequest> {
    let land = |a: &Value| a.get("land_id").and_then(Value::as_str).map(str::to_string);
    list.iter().find(|r| {
        r.status == "pending"
            && r.kind == kind
            && if is_hive_kind(kind) { land(&r.args).is_some() && land(&r.args) == land(args) } else { r.tab_id == tab_id && r.args == *args }
    })
}

#[allow(clippy::too_many_arguments)]
fn file_inner(
    app: &AppHandle,
    state: &crate::state::AppState,
    tab_id: &str,
    window_label: &str,
    kind: &str,
    args: Value,
    summary: String,
    mut effects: Vec<String>,
    reason: Option<String>,
    keep: Option<(String, u64)>,
) -> Result<AgentRequest, String> {
    flush_unreported();
    let now = now_ms();
    let mut list = REQUESTS.lock();
    sweep(&mut list, now);
    if let Some(same) = keep.as_ref().and_then(|(id, _)| list.iter().find(|r| &r.id == id)).or_else(|| same_pending(&list, tab_id, kind, &args)) {
        return Ok(same.clone());
    }
    // A Hive's lands are one per worker, each already through its coordinator: not a flood. Its
    // settings changes are the coordinator's own asks, each its own card: limited like any tab's.
    if (!is_hive_kind(kind) || kind == crate::hive::change::KIND || kind == crate::hive::tool_setup::KIND) && list.iter().filter(|r| r.status == "pending" && r.tab_id == tab_id).count() >= MAX_PENDING_PER_TAB {
        return Err(format!(
            "this tab already has {MAX_PENDING_PER_TAB} requests waiting for the human; wait for those to be answered"
        ));
    }
    drop(list);
    let (asker_title, asker_workspace) = asker(state, tab_id);
    if kind == "restart" {
        // App-wide, so counted here rather than by the filing window, which sees only its own.
        let working = {
            let sessions = state.agent_sessions.read();
            let mut tabs: Vec<&str> = sessions
                .values()
                // Not the asker: it is mid-turn filing this, and restarting it is the point.
                .filter(|s| s.state == crate::state::app_state::AgentSessionState::Active && s.tab_id != tab_id)
                .map(|s| s.tab_id.as_str())
                .collect();
            tabs.sort_unstable();
            tabs.dedup();
            tabs.len()
        };
        effects.insert(0, match working {
            // As of filing: the human may approve hours later.
            0 => "When this was asked, no other agent was in the middle of a turn. Any that are when you approve are interrupted.".to_string(),
            1 => "When this was asked, 1 other agent was in the middle of a turn. Any that are when you approve are interrupted.".to_string(),
            n => format!("When this was asked, {n} other agents were in the middle of a turn. Any that are when you approve are interrupted."),
        });
    }
    let mut list = REQUESTS.lock();
    let refiled = keep.is_some();
    let (id, requested_at) = keep.unwrap_or_else(|| (format!("r_{}", uuid::Uuid::new_v4().simple()), now));
    let r = AgentRequest {
        id,
        tab_id: tab_id.to_string(),
        window_label: window_label.to_string(),
        kind: kind.to_string(),
        args,
        summary,
        effects,
        reason: reason.filter(|s| !s.trim().is_empty()),
        asker_title,
        asker_workspace,
        requested_at,
        status: "pending".into(),
        decided_at: None,
        decided_by: None,
        outcome: None,
    };
    list.push(r.clone());
    drop(list);
    log::info!("[requests] {} {} by tab {}: {}", r.kind, if refiled { "re-filed" } else { "filed" }, &r.tab_id[..r.tab_id.len().min(8)], r.summary);
    // The phone's doorbell (kind `request`), drained by its loop; a tap opens the asking chat.
    // Only for a tab exposed to maiLink: an excluded tab's title must not reach the relay. A card
    // re-filed after a restart rang when it was first filed.
    if !refiled && state.mailink_info.read().is_some() && crate::mailink::is_designated(state, tab_id) {
        let mut q = state.mailink_pending_rings.lock();
        q.push((r.tab_id.clone(), r.asker_title.clone(), "request"));
        if q.len() > crate::mailink::overlord::MAX_PENDING_RINGS {
            let excess = q.len() - crate::mailink::overlord::MAX_PENDING_RINGS;
            q.drain(..excess);
        }
    }
    changed(app);
    Ok(r)
}

/// The tab's name and its workspace's, as they read now.
fn asker(state: &crate::state::AppState, tab_id: &str) -> (String, String) {
    let data = state.app_data.read();
    for ws in data.windows.iter().flat_map(|w| w.workspaces.iter()) {
        if let Some(t) = ws.panes.iter().flat_map(|p| p.tabs.iter()).find(|t| t.id == tab_id) {
            return (t.name.clone(), ws.name.clone());
        }
    }
    ("an agent".to_string(), String::new())
}

/// Every pending request, then the settled ones still kept, oldest first.
pub fn list() -> Vec<AgentRequest> {
    let out = {
        let mut list = REQUESTS.lock();
        sweep(&mut list, now_ms());
        list.clone()
    };
    flush_unreported();
    out
}

/// The requests of `kind` still open (pending, or approved and not yet settled).
pub fn open_of_kind(kind: &str) -> Vec<AgentRequest> {
    list().into_iter().filter(|r| r.kind == kind && (r.status == "pending" || r.status == "approved")).collect()
}

pub fn get(id: &str) -> Option<AgentRequest> {
    let out = {
        let mut list = REQUESTS.lock();
        sweep(&mut list, now_ms());
        list.iter().find(|r| r.id == id).cloned()
    };
    flush_unreported();
    out
}

/// The HUMAN's answer (a click, or the phone). Only a pending request moves; anything else
/// returns `None` (already answered, ended, unknown). An approval is handed to the window that
/// filed it, which carries it out and reports back through `settle`.
pub fn decide(app: &AppHandle, id: &str, approve: bool, by: &str) -> Option<AgentRequest> {
    let _ = APP.set(app.clone());
    let now = now_ms();
    let r = {
        let mut list = REQUESTS.lock();
        sweep(&mut list, now);
        list.iter_mut().find(|r| r.id == id && r.status == "pending").map(|r| {
            r.status = if approve { "approved" } else { "denied" }.into();
            r.decided_at = Some(now);
            r.decided_by = Some(by.to_string());
            r.clone()
        })
    };
    flush_unreported();
    let r = r?;
    log::info!("[requests] {} {} ({}) by {by}", r.kind, r.status, &r.id);
    // Off the disk before anything runs: maiTerm stopping halfway must not bring back a card
    // whose approval would post or open it a second time. So when it can't be taken off, nothing
    // runs.
    if !save() && approve && !NOT_SAVED.contains(&r.kind.as_str()) {
        fail_request(app, id, "maiTerm couldn\u{2019}t write to its data folder, so nothing was done");
        if is_hive_kind(&r.kind) {
            hive_closed(app, &r);
        }
        return get(id);
    }
    if approve && is_hive_kind(&r.kind) {
        // Carried out in Rust from the stored arguments; it settles the request itself.
        hive_approved(app, &r);
    } else if approve {
        let _ = app.emit_to(r.window_label.as_str(), "agent-request-approved", &r);
    } else {
        let _ = app.emit("agent-request-settled", &r);
        if is_hive_kind(&r.kind) {
            hive_closed(app, &r);
        }
    }
    changed(app);
    Some(r)
}

/// The executing window's report. Only an approved request settles, once.
pub fn settle(app: &AppHandle, id: &str, ok: bool, outcome: String) -> Option<AgentRequest> {
    let (r, moot) = {
        let mut list = REQUESTS.lock();
        let r = list.iter_mut().find(|r| r.id == id && r.status == "approved")?;
        r.status = if ok { "done" } else { "failed" }.into();
        r.outcome = Some(outcome);
        let r = r.clone();
        let moot = if ok { fail_moot_reloads(&mut list, &r, now_ms()) } else { Vec::new() };
        (r, moot)
    };
    log::info!("[requests] {} {}: {}", r.kind, r.status, r.outcome.as_deref().unwrap_or(""));
    let _ = app.emit("agent-request-settled", &r);
    for m in &moot {
        log::info!("[requests] {} failed ({}): {}", m.kind, m.id, m.outcome.as_deref().unwrap_or(""));
        let _ = app.emit("agent-request-settled", m);
    }
    changed(app);
    Some(r)
}

/// Once a tab is reloaded it has a new id, so every other reload of it still waiting is moot:
/// approving one could only fail ("the tab is gone"). Two agents asking for the same reload is
/// ordinary (the Overlord and a deploy tab, 2026-12-17), and the leftovers stayed on the phone
/// with nothing left to answer.
fn fail_moot_reloads(list: &mut [AgentRequest], done: &AgentRequest, now: u64) -> Vec<AgentRequest> {
    if done.kind != "tab_reload" {
        return Vec::new();
    }
    let Some(target) = done.args.get("tab_id").and_then(Value::as_str) else { return Vec::new() };
    fail_open_where(
        list,
        |r| r.status == "pending" && r.kind == "tab_reload" && r.args.get("tab_id").and_then(Value::as_str) == Some(target),
        "another request already reloaded that tab; nothing was done",
        now,
    )
}

/// Every request those tabs filed that hasn't settled ends as failed, with `why` (their Hive was
/// deleted, docs/hive.md §11.2): nothing is left on a card for an approval no one can carry out.
pub fn fail_for_tabs(app: &AppHandle, tab_ids: &[String], why: &str) -> usize {
    let failed = fail_open(&mut REQUESTS.lock(), tab_ids, why, now_ms());
    for r in &failed {
        log::info!("[requests] {} failed ({}): {why}", r.kind, r.id);
        let _ = app.emit("agent-request-settled", r);
    }
    if !failed.is_empty() {
        changed(app);
    }
    failed.len()
}

/// One request withdrawn, with `why`, if it hasn't settled: a Hive land whose worker was stopped,
/// retired or reported again while its card waited.
pub fn fail_request(app: &AppHandle, id: &str, why: &str) -> bool {
    let failed = {
        let mut list = REQUESTS.lock();
        let ids = [id.to_string()];
        fail_open_where(&mut list, |r| ids.contains(&r.id), why, now_ms())
    };
    for r in &failed {
        log::info!("[requests] {} failed ({}): {why}", r.kind, r.id);
        let _ = app.emit("agent-request-settled", r);
    }
    if !failed.is_empty() {
        changed(app);
    }
    !failed.is_empty()
}

/// End every pending request nobody can be told about or carry out any more. The caller reads the
/// tree first and passes it in, so no app-data lock is held under this module's own.
///
/// Run from the windows' own reads of the list (on every change, and each 30 s), not from each
/// path that closes a tab: there are many, and one missed would leave a card for good.
pub fn end_orphaned(app: &AppHandle, state: &crate::state::AppState) {
    // A state file that didn't load has no tabs, which says nothing about these.
    if !crate::state::state_loaded_successfully() {
        return;
    }
    if !REQUESTS.lock().iter().any(|r| r.status == "pending") {
        return;
    }
    let (tabs, windows) = {
        let data = state.app_data.read();
        (data.all_tab_ids(), data.windows.iter().map(|w| w.label.clone()).collect::<Vec<_>>())
    };
    let ended = end_orphans(&mut REQUESTS.lock(), &tabs, &windows, now_ms());
    for r in &ended {
        log::info!("[requests] {} failed ({}): {}", r.kind, r.id, r.outcome.as_deref().unwrap_or(""));
        let _ = app.emit("agent-request-settled", r);
    }
    if !ended.is_empty() {
        changed(app);
    }
}

/// `tabs` holds the archived ones too: an archived agent can come back. A card is drawn only by
/// the window that filed it, which also carries it out, so a closed window ends it.
fn end_orphans(list: &mut [AgentRequest], tabs: &std::collections::HashSet<String>, windows: &[String], now: u64) -> Vec<AgentRequest> {
    let mut ended = fail_open_where(list, |r| r.status == "pending" && !tabs.contains(&r.tab_id), "the tab whose agent asked was closed", now);
    ended.extend(fail_open_where(
        list,
        |r| r.status == "pending" && !is_hive_kind(&r.kind) && !windows.contains(&r.window_label),
        "the maiTerm window it was asked in was closed; nothing was done, ask again if you still need it",
        now,
    ));
    ended
}

/// A reload gave a tab a new id (`carry_tab_state_on_reload`): its open requests go with it, and
/// so does every mention of it in what a request would do (whose tab to move, which agents a mesh
/// held). It is the same tab, so the card still says what it said. A window whose label changes at
/// startup (lib.rs: the first one is always "main") is followed the same way.
pub fn remap_id(app: &AppHandle, from: &str, to: &str) {
    if remap(&mut REQUESTS.lock(), from, to) {
        changed(app);
    }
}

fn remap(list: &mut [AgentRequest], from: &str, to: &str) -> bool {
    fn walk(v: &mut Value, from: &str, to: &str) -> bool {
        match v {
            Value::String(s) if s == from => {
                *s = to.to_string();
                true
            }
            Value::Array(a) => a.iter_mut().fold(false, |hit, v| walk(v, from, to) | hit),
            Value::Object(o) => o.iter_mut().fold(false, |hit, (k, v)| {
                let here = walk(v, from, to);
                // A mesh snapshot's agents are kept sorted, and compared in order (`snapshot` in
                // agentRequests.svelte.ts): left in the old id's place, the new one reads as a change.
                if let (true, "agents", Value::Array(a)) = (here, k.as_str(), v) {
                    a.sort_by(|x, y| x.as_str().cmp(&y.as_str()));
                }
                here | hit
            }),
            _ => false,
        }
    }
    let mut hit = false;
    for r in list.iter_mut() {
        if r.tab_id == from {
            r.tab_id = to.to_string();
            hit = true;
        }
        if r.window_label == from {
            r.window_label = to.to_string();
            hit = true;
        }
        hit |= walk(&mut r.args, from, to);
    }
    hit
}

fn fail_open(list: &mut [AgentRequest], tab_ids: &[String], why: &str, now: u64) -> Vec<AgentRequest> {
    fail_open_where(list, |r| tab_ids.contains(&r.tab_id), why, now)
}

fn fail_open_where(list: &mut [AgentRequest], pick: impl Fn(&AgentRequest) -> bool, why: &str, now: u64) -> Vec<AgentRequest> {
    list.iter_mut()
        .filter(|r| pick(r) && (r.status == "pending" || r.status == "approved"))
        .map(|r| {
            r.status = "failed".into();
            r.decided_at.get_or_insert(now);
            r.outcome = Some(why.to_string());
            r.clone()
        })
        .collect()
}

// ── Tauri commands ───────────────────────────────────────────────────────────────────────────
// `file_agent_request` is called by the frontend's tool handler; the agent's words reach it only
// as `reason`. `decide_agent_request` is the human's click. No MCP tool maps to either.

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn file_agent_request(
    app: AppHandle,
    state: tauri::State<'_, std::sync::Arc<crate::state::AppState>>,
    window: tauri::Window,
    tab_id: String,
    kind: String,
    args: Value,
    summary: String,
    effects: Vec<String>,
    reason: Option<String>,
) -> Result<AgentRequest, String> {
    file(&app, &state, &tab_id, window.label(), &kind, args, summary, effects, reason)
}

#[tauri::command]
pub fn list_agent_requests(app: AppHandle, state: tauri::State<'_, std::sync::Arc<crate::state::AppState>>) -> Vec<AgentRequest> {
    end_orphaned(&app, &state);
    list()
}

#[tauri::command]
pub fn decide_agent_request(app: AppHandle, id: String, approve: bool) -> Option<AgentRequest> {
    decide(&app, &id, approve, "desktop")
}

#[tauri::command]
pub fn settle_agent_request(app: AppHandle, id: String, ok: bool, outcome: String) -> Option<AgentRequest> {
    settle(&app, &id, ok, outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(status: &str, requested_at: u64, decided_at: Option<u64>) -> AgentRequest {
        AgentRequest {
            id: "r".into(),
            tab_id: "t".into(),
            window_label: "main".into(),
            kind: "restart".into(),
            args: Value::Null,
            summary: String::new(),
            effects: vec![],
            reason: None,
            asker_title: String::new(),
            asker_workspace: String::new(),
            requested_at,
            status: status.into(),
            decided_at,
            decided_by: None,
            outcome: None,
        }
    }

    const DAY_MS: u64 = 24 * 60 * 60 * 1000;

    #[test]
    fn an_unreported_approval_is_queued_once_to_be_announced() {
        // Its own id: tests run in parallel, and every sweep feeds the one shared queue.
        let mut l = vec![AgentRequest { id: "once".into(), kind: "tab_move".into(), ..req("approved", 0, Some(0)) }];
        sweep(&mut l, APPROVED_TTL_MS);
        sweep(&mut l, APPROVED_TTL_MS + 1);
        assert_eq!(UNREPORTED.lock().iter().filter(|r| r.id == "once").count(), 1);
    }

    #[test]
    fn a_pending_request_has_no_deadline_and_a_settled_one_is_kept_a_while() {
        let hive = AgentRequest { kind: "hive_land".into(), ..req("pending", 0, None) };
        let propose = AgentRequest { kind: PROPOSE_KIND.into(), ..req("pending", 0, None) };
        let mut l = vec![req("pending", 0, None), hive, propose, req("denied", 0, Some(0))];
        sweep(&mut l, SETTLED_TTL_MS - 1);
        assert_eq!(l.len(), 4);
        sweep(&mut l, 365 * DAY_MS);
        assert_eq!(l.iter().map(|r| r.status.as_str()).collect::<Vec<_>>(), ["pending"; 3]);
        // The phone hides one past `expiresAt`, and drops one without it.
        let w = wire(&l[0]);
        assert!(w["expiresAt"].as_u64().unwrap() > now_ms() + 3650 * DAY_MS);
        assert_eq!(w["noDeadline"], true);
    }

    #[test]
    fn a_request_ends_with_its_asker_or_its_window_and_not_before() {
        let r = |id: &str, tab: &str, window: &str, kind: &str, status: &str| AgentRequest {
            id: id.into(),
            tab_id: tab.into(),
            window_label: window.into(),
            kind: kind.into(),
            ..req(status, 0, None)
        };
        let mut l = vec![
            r("fine", "here", "main", "comms_post", "pending"),
            r("asker", "gone", "main", "comms_post", "pending"),
            r("window", "here", "closed", "tab_move", "pending"),
            r("hive", "here", "closed", "hive_land", "pending"),
            r("running", "gone", "main", "tab_move", "approved"),
        ];
        let tabs = ["here".to_string()].into_iter().collect();
        let ended: Vec<String> = end_orphans(&mut l, &tabs, &["main".to_string()], 7).into_iter().map(|r| r.id).collect();
        assert_eq!(ended, ["asker", "window"]);
        assert_eq!(l.iter().map(|r| r.status.as_str()).collect::<Vec<_>>(), ["pending", "failed", "failed", "pending", "approved"]);
        assert!(l[1].decided_by.is_none(), "nobody approved it, and the agent is told so");
    }

    #[test]
    fn a_reloaded_tab_keeps_its_requests_and_its_place_in_others() {
        let mut l = vec![
            AgentRequest { tab_id: "old".into(), args: serde_json::json!({ "message": "about old" }), ..req("pending", 0, None) },
            AgentRequest { args: serde_json::json!({ "target_tab_id": "old", "mesh": { "agents": ["old", "p"] } }), ..req("pending", 0, None) },
        ];
        assert!(remap(&mut l, "old", "z"));
        assert_eq!(l[0].tab_id, "z");
        assert_eq!(l[0].args["message"], "about old", "only a whole id is one");
        assert_eq!(l[1].args, serde_json::json!({ "target_tab_id": "z", "mesh": { "agents": ["p", "z"] } }), "still sorted");
        assert!(!remap(&mut l, "old", "z"));
    }

    #[test]
    fn a_window_renamed_at_startup_keeps_its_requests() {
        let mut l = vec![AgentRequest { window_label: "window-1".into(), args: serde_json::json!({ "to_window": "window-1" }), ..req("pending", 0, None) }];
        assert!(remap(&mut l, "window-1", "main"));
        assert_eq!((l[0].window_label.as_str(), &l[0].args["to_window"]), ("main", &serde_json::json!("main")));
    }

    #[test]
    fn waiting_requests_survive_a_restart_and_nothing_else_does() {
        let dir = std::env::temp_dir().join(format!("maiterm-requests-{}", uuid::Uuid::new_v4()));
        let path = dir.join("agent-requests.json");
        assert!(load_waiting(&path).is_empty(), "no file yet");
        let post = AgentRequest {
            id: "post".into(),
            kind: "comms_post".into(),
            args: serde_json::json!({ "message": "hi", "staged_dir": "d1" }),
            effects: vec!["Posts as the bot".into()],
            reason: Some("they asked".into()),
            ..req("pending", 7, None)
        };
        let row = |id: &str, kind: &str, status: &str| AgentRequest { id: id.into(), kind: kind.into(), ..req(status, 0, None) };
        // A hand-edited file, or another version's: only what this build may bring back.
        let rows = vec![
            post.clone(),
            row("halfway", "comms_post", "approved"),
            row("restart", "restart", "pending"),
            row("reload", "tab_reload", "pending"),
            row("land", "hive_land", "pending"),
            row("later", "a_kind_from_the_future", "pending"),
        ];
        let mut json = serde_json::to_value(&rows).unwrap();
        json.as_array_mut().unwrap().push(serde_json::json!({ "id": "another shape" }));
        write_waiting(&path, &json.to_string()).unwrap();
        let back = load_waiting(&path);
        assert_eq!(serde_json::to_value(&back).unwrap(), serde_json::to_value([&post]).unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Unreadable: kept for a human, not overwritten.
        std::fs::write(&path, "{ half").unwrap();
        assert!(load_waiting(&path).is_empty());
        assert!(!path.exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every kind is decided on: one added later is saved unless it is named here.
    #[test]
    fn every_kind_left_off_the_disk_is_a_real_one() {
        assert!(NOT_SAVED.iter().all(|k| KINDS.contains(k)));
    }

    #[test]
    fn an_approved_request_nobody_carries_out_is_reported_failed() {
        let mut l = vec![AgentRequest { id: "move".into(), kind: "tab_move".into(), ..req("approved", 0, Some(0)) }];
        sweep(&mut l, APPROVED_TTL_MS - 1);
        assert_eq!(l[0].status, "approved");
        sweep(&mut l, APPROVED_TTL_MS);
        assert_eq!(l[0].status, "failed");
    }

    #[test]
    fn a_deleted_hives_open_requests_fail_and_nothing_else_moves() {
        let mut l = vec![
            AgentRequest { id: "a".into(), ..req("pending", 0, None) },
            AgentRequest { id: "b".into(), ..req("approved", 0, Some(5)) },
            AgentRequest { id: "c".into(), ..req("denied", 0, Some(5)) },
            AgentRequest { id: "d".into(), tab_id: "other".into(), ..req("pending", 0, None) },
        ];
        let failed = fail_open(&mut l, &["t".to_string()], "its Hive was deleted", 9);
        assert_eq!(failed.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec!["a", "b"]);
        assert_eq!(l.iter().map(|r| r.status.as_str()).collect::<Vec<_>>(), vec!["failed", "failed", "denied", "pending"]);
        assert_eq!((l[0].decided_at, l[1].decided_at), (Some(9), Some(5)));
        assert_eq!(l[0].outcome.as_deref(), Some("its Hive was deleted"));
    }

    fn hive(id: &str, task: &str, land: &str) -> AgentRequest {
        AgentRequest {
            id: id.into(),
            kind: "hive_land".into(),
            args: serde_json::json!({ "hive_id": "h1", "task_id": task, "land_id": land }),
            ..req("pending", 0, None)
        }
    }

    #[test]
    fn an_approved_hive_land_has_time_to_run() {
        let mut l = vec![AgentRequest { id: "hive-approved".into(), ..hive("x", "t1", "L-1") }];
        l[0].status = "approved".into();
        l[0].decided_at = Some(0);
        sweep(&mut l, APPROVED_TTL_MS);
        assert_eq!(l[0].status, "approved");
        sweep(&mut l, HIVE_APPROVED_TTL_MS);
        assert_eq!(l[0].status, "failed");
    }

    #[test]
    fn a_hive_land_is_one_card_per_land_and_a_newer_land_supersedes_it() {
        let mut l = vec![hive("a", "t1", "L-1"), hive("b", "t2", "L-2"), AgentRequest { kind: "restart".into(), ..hive("c", "t1", "L-9") }];
        // The same land again, whatever tab or arguments, is the same card.
        let again = serde_json::json!({ "hive_id": "h1", "task_id": "t1", "land_id": "L-1", "why": "config" });
        assert_eq!(same_pending(&l, "other-tab", "hive_land", &again).map(|r| r.id.as_str()), Some("a"));
        assert!(same_pending(&l, "t", "hive_land", &serde_json::json!({ "task_id": "t1" })).is_none(), "no land id, no match");
        // Its task's newer land ends the older card; another task's and other kinds stay.
        let newer = serde_json::json!({ "hive_id": "h1", "task_id": "t1", "land_id": "L-3" });
        let gone = supersede(&mut l, "hive_land", &newer, 7);
        assert_eq!(gone.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec!["a"]);
        assert_eq!(l.iter().map(|r| r.status.as_str()).collect::<Vec<_>>(), vec!["failed", "pending", "pending"]);
        assert!(supersede(&mut l, "hive_land", &serde_json::json!({ "task_id": "t2", "hive_id": "h1", "land_id": "L-2" }), 8).is_empty(), "its own land");
    }

    /// Only the human approves (docs/agent-requests.md): `decide` is called by the click's Tauri
    /// command and the phone's authenticated endpoint, nowhere else, so no Hive path (an agent's
    /// tool call, a land) can approve its own card.
    #[test]
    fn decide_is_reached_only_from_the_click_and_the_phone() {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push(p);
                }
            }
        }
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        walk(&src, &mut files);
        // Split, so this test's own lines don't match.
        let (path_call, local_call) = (concat!("agent_requests::", "decide("), concat!(" decide", "(&app"));
        let mut callers = Vec::new();
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            let rel = f.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
            for (i, line) in text.lines().enumerate() {
                let code = line.split("//").next().unwrap_or_default();
                if code.contains(path_call) || (rel == "agent_requests.rs" && code.contains(local_call)) {
                    callers.push(format!("{rel}:{}", i + 1));
                }
            }
        }
        let mut files: Vec<&str> = callers.iter().map(|c| c.split(':').next().unwrap()).collect();
        files.sort_unstable();
        assert_eq!(files, vec!["agent_requests.rs", "mailink/mod.rs"], "{callers:?}");
    }

    #[test]
    fn a_newer_proposal_replaces_the_agents_pending_one() {
        let p = |id: &str, tab: &str, goal: &str| AgentRequest {
            id: id.into(),
            tab_id: tab.into(),
            kind: PROPOSE_KIND.into(),
            args: serde_json::json!({ "goal": goal }),
            ..req("pending", 0, None)
        };
        let mut l = vec![p("a", "t", "old"), p("b", "other", "theirs"), AgentRequest { kind: "restart".into(), ..p("c", "t", "x") }];
        let gone = replace_proposals(&mut l, "t", &serde_json::json!({ "goal": "new" }), 3);
        assert_eq!(gone.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec!["a"]);
        assert_eq!(l.iter().map(|r| r.status.as_str()).collect::<Vec<_>>(), vec!["failed", "pending", "pending"]);
        // The same proposal again is left for `file_inner` to return as the same card.
        let mut l = vec![p("a", "t", "same")];
        assert!(replace_proposals(&mut l, "t", &serde_json::json!({ "goal": "same" }), 3).is_empty());
    }

    /// The trap (docs/hive-media.md §8): every Hive kind but the settings change used to be run
    /// as a land. A `tool_setup` approval has its own arm, and a Hive kind no arm names is
    /// refused rather than landed.
    #[test]
    fn a_tool_setup_approval_is_never_run_as_a_land() {
        assert_eq!(hive_route(crate::hive::tool_setup::KIND), HiveRoute::ToolSetup);
        assert_eq!(hive_route(crate::hive::change::KIND), HiveRoute::Settings);
        assert_eq!(hive_route("hive_land"), HiveRoute::Land);
        assert_eq!(hive_route("hive_undo"), HiveRoute::Land);
        assert_eq!(hive_route("hive_something_later"), HiveRoute::Unknown, "a future Hive kind isn't a land");
        assert!(is_hive_kind(crate::hive::tool_setup::KIND) && KINDS.contains(&crate::hive::tool_setup::KIND));
        // Every Hive kind in the list has a route of its own.
        for k in KINDS.iter().filter(|k| is_hive_kind(k)) {
            assert_ne!(hive_route(k), HiveRoute::Unknown, "{k}");
        }
    }

    #[test]
    fn an_approved_restart_has_time_to_download_its_update() {
        let mut l = vec![AgentRequest { id: "restart-ttl".into(), ..req("approved", 0, Some(0)) }];
        sweep(&mut l, APPROVED_TTL_MS);
        assert_eq!(l[0].status, "approved");
        sweep(&mut l, RESTART_APPROVED_TTL_MS);
        assert_eq!(l[0].status, "failed");
    }

    #[test]
    fn a_done_reload_settles_only_the_other_waiting_reloads_of_that_tab() {
        let reload = |id: &str, status: &str, target: &str| AgentRequest {
            id: id.into(),
            kind: "tab_reload".into(),
            args: serde_json::json!({ "tab_id": target, "resumes": true }),
            ..req(status, 0, None)
        };
        let done = reload("done", "done", "a");
        let mut l = vec![
            done.clone(),
            reload("same-pending", "pending", "a"),
            reload("same-approved", "approved", "a"),
            reload("other-tab", "pending", "b"),
            AgentRequest { id: "other-kind".into(), kind: "tab_move".into(), args: serde_json::json!({ "tab_id": "a" }), ..req("pending", 0, None) },
        ];
        let moot: Vec<String> = fail_moot_reloads(&mut l, &done, 5).into_iter().map(|r| r.id).collect();
        assert_eq!(moot, ["same-pending"]);
        let status = |id: &str| l.iter().find(|r| r.id == id).unwrap().status.clone();
        assert_eq!(status("same-pending"), "failed");
        assert_eq!(status("same-approved"), "approved", "one being carried out is left to finish or fail itself");
        assert_eq!(status("other-tab"), "pending");
        assert_eq!(status("other-kind"), "pending");
        // Nothing else settles anything.
        let restart = req("done", 0, None);
        assert!(fail_moot_reloads(&mut l, &restart, 5).is_empty());
    }
}
