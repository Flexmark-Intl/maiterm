//! maiLink mobile-companion LAN bridge (P2a: gated TLS listener + heartbeat).
//!
//! A *separate*, opt-in HTTPS listener bound to the LAN interface — distinct from the
//! localhost-only Claude-Code IDE/MCP server in `claude_code/server.rs`. It is started only
//! when `preferences.mailink_enabled` is true. The phone connects over self-signed TLS and
//! pins the cert by SHA-256 fingerprint (carried out-of-band in the pairing QR).
//!
//! P2a stands up the TLS stack and a `/heartbeat` probe so the cert + fingerprint pipeline
//! can be validated end-to-end. Pairing/auth and `/chats` land in P2b. Full contract:
//! `docs/mailink-protocol.md`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        DefaultBodyLimit, Path, Query, State,
    },
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use axum_server::tls_rustls::RustlsConfig;
use base64::Engine as _;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::Emitter;

use crate::state::app_state::AgentSessionState;
use crate::state::workspace::TabType;
use crate::state::{AgentRuntime, AppState, MailinkDevice};

pub(crate) mod accounts;
pub(crate) mod assets;
pub(crate) mod mirror;
pub(crate) mod models;
pub(crate) mod shells;
pub(crate) mod subagents;
pub(crate) mod trust;
pub(crate) mod permission;
pub(crate) mod input_box;
mod question_keys;
pub(crate) mod tasks;
pub(crate) mod board;
pub(crate) mod decision_files;
pub(crate) mod decision_serve;
pub(crate) mod follow_ups;
pub(crate) mod inline_image;
pub(crate) mod draft_hold;
pub(crate) mod queue;
pub(crate) mod overlord;
pub(crate) mod rpc;
pub(crate) mod transcript;
mod uploads;

/// Default LAN port. The pairing QR carries the actual host:port, so this is just a
/// sensible default until a `mailink_port` preference is wired (P2b).
///
/// Not a port any common tool defaults to: it was 8765 until 2026-10-20, when an agent's test
/// server shared that port and its `kill $(lsof -ti:8765)` cleanup quit maiTerm too. Below 32768,
/// so Linux never hands it out to an outgoing connection. Changing it cuts off every paired
/// phone until it scans a new code (the phone stores the port from the QR).
const DEFAULT_PORT: u16 = 27365;

/// Everything the async listener needs, resolved synchronously during app setup.
pub struct MailinkConfig {
    pub port: u16,
    pub cert_pem: String,
    pub key_pem: String,
    /// `"sha256/" + base64(SHA256(leaf-cert DER))` — the value the phone pins (see
    /// docs/mailink-protocol.md §3.1, agreed format with the maiLink app).
    pub fingerprint: String,
    /// Long-lived bearer token for development integration: lets the maiLink app point its
    /// pinned transport at the live endpoint without the full QR→/pair handshake (which lands
    /// in P2b proper). Persisted; logged at startup. NOT a substitute for per-device pairing.
    pub dev_token: String,
}

/// Shared, cheap-to-clone handler state for the API surface.
#[derive(Clone)]
struct ApiState {
    app: Arc<AppState>,
    /// Emit target for desktop-side reflection of backend-initiated mutations (e.g. a phone
    /// rename must update the live tab title in every open window, not just on next reload).
    /// `None` only in router unit tests, which construct `ApiState` directly and never emit.
    app_handle: Option<tauri::AppHandle>,
    server_name: String,
    fingerprint: String,
    dev_token: String,
}

/// Decrements the live-WS coverage count when a WS connection ends (any exit path), and stamps
/// the drop time so the doorbell can hold a short grace window before treating the tab as
/// uncovered (a foregrounded phone's WS blip must not ring the bell).
struct WsCoverageGuard(Arc<AppState>);
impl Drop for WsCoverageGuard {
    fn drop(&mut self) {
        self.0
            .mailink_ws_count
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        self.0
            .mailink_ws_last_drop_ms
            .store(now_ms(), std::sync::atomic::Ordering::SeqCst);
    }
}

/// How long after a WS disconnect the doorbell keeps treating tabs as covered. A foregrounded
/// phone that briefly loses its socket reconnects in well under a second; this window (spanning a
/// couple of doorbell ticks) absorbs that blip so a coincident attention transition doesn't ring.
const WS_COVERAGE_GRACE_MS: u64 = 3000;

/// Heartbeat for a maiLink WS, and the deadline for the answer: one unanswered ping closes it.
///
/// This is a correctness constant, not a hygiene one. A live WS SUPPRESSES the doorbell, on the
/// reasoning that a phone receiving events directly doesn't need a push. That reasoning only holds
/// while "live" is true, and TCP will not tell us: a phone that leaves the network (or whose app
/// iOS suspends) leaves the socket ESTABLISHED, so without a heartbeat the desktop believes a phone
/// is watching when nothing is.
///
/// The consequence was worse than a delay. The doorbell records each attention transition as it
/// observes it, and skips ringing while covered — so a transition that occurred during phantom
/// coverage is consumed, and no push is ever sent for it even after the socket finally errors out
/// minutes later. Agent finishes while the phone is in a pocket → notification lost, silently, in
/// exactly the situation maiLink exists for.
///
/// 20s keeps that window to one interval. Answering costs a phone one frame per 20s; not answering
/// costs it the notification, so the trade is not close.
///
/// The first ping goes out at connect rather than after an interval, and an unanswered ping always
/// closes the socket — there is no "maybe this client can't pong" escape hatch. Verified against
/// both maiLink transports: iOS `URLSessionWebSocketTask` and Android OkHttp `RealWebSocket` both
/// answer at framework level, with control frames never reaching app code.
const WS_PING_INTERVAL: std::time::Duration = std::time::Duration::from_secs(20);

/// Doorbell coverage decision: a phone is receiving events directly (suppress the push) if a WS is
/// live now, OR one disconnected within the grace window (`last_drop_ms == 0` means never dropped).
fn ws_covered(live: bool, last_drop_ms: u64, now_ms: u64) -> bool {
    live || (last_drop_ms != 0 && now_ms.saturating_sub(last_drop_ms) < WS_COVERAGE_GRACE_MS)
}

/// The per-tab attention signature the WS/doorbell tickers diff: chat state PLUS the open-prompt
/// kind (the `prompt` field build_chats computes). Including the prompt kind means an
/// AskUserQuestion that opens without moving `state` (no coincident permission notification)
/// still registers as a transition.
///
/// It does NOT make `permission` → `question` re-fire, and shouldn't: `rings_attention` needs the
/// PREVIOUS key to be outside attention, and `permission|` is already inside it. Both keys are
/// attention, so the key changing is not an edge. That is the wanted behaviour — it is one ask
/// changing shape, and the human was already rung for it (see the `attn_key` test).
fn attn_key(state: &str, prompt: Option<&str>) -> String {
    format!("{state}|{}", prompt.unwrap_or(""))
}

/// The diff key for a tab's live status line — the running tool and its argument, from a
/// `build_chats`/`build_chat_summaries` row. Both halves, because two consecutive `Bash` calls are
/// a change the phone must see and only `detail` distinguishes them.
///
/// Deliberately SEPARATE from `attn_key` above, and not folded into it. This key changes many
/// times inside one turn without the agent ever leaving `active`, whereas `attn_key` is also the
/// doorbell's edge rule — `is_attn` splits it on `|` positionally, so a third field would both
/// break that parse and make every tool call look like an attention transition.
fn tool_key(c: &Value) -> String {
    format!(
        "{}\u{1}{}",
        c.get("tool").and_then(|v| v.as_str()).unwrap_or(""),
        c.get("detail").and_then(|v| v.as_str()).unwrap_or(""),
    )
}

/// The diff key for a tab's auto-continue (v0.32, §13.6): the switch, the stop line and the note.
fn queue_key(c: &Value) -> String {
    format!(
        "{}\u{1}{}\u{1}{}",
        c["autoContinue"].as_bool().unwrap_or(false),
        c["stopAfter"].as_str().unwrap_or(""),
        c["queueNote"].as_str().unwrap_or(""),
    )
}

/// Whether an `attn_key` means "the agent wants a human": an open permission/question prompt, or
/// a finished turn waiting on input.
fn is_attn(key: &str) -> bool {
    let (state, prompt) = key.split_once('|').unwrap_or((key, ""));
    state == "permission" || state == "idle" || prompt == "question"
}

/// Whether a tab just crossed INTO attention in a way worth announcing — the shared edge rule for
/// both announcers, the push doorbell and the WS `attention` frame (unit-tested).
///
/// Two things must hold, and the second is the one that cost a push storm. The edge must be an
/// OBSERVED transition into attention, so a first sighting baselines silently. And the tab must
/// already have had a tracked session when we last saw it: a session row APPEARING is a
/// registration edge, not a turn ending.
///
/// A restart walks every tab across that second edge at once. `agent_sessions` is in-memory, so at
/// launch every tab reports `dormant` + `registered:false`; seconds later each agent's SessionStart
/// hook inserts a row, which maps to "idle", which `is_attn` counts as attention. Nothing finished
/// — the roster was merely coming up — but the desktop had been down, so nothing was `covered` and
/// every resumed tab rang "Agent finished".
///
/// Nothing real is suppressed. A genuine finish happens on a tab whose row already existed (the
/// agent had to be running to finish anything), and a compaction updates an existing row (keeping
/// an idle compaction idle, and a mid-turn compaction Active), so it is not a registration edge
/// either. The one case this does swallow is a row dropped
/// and recreated mid-work — which arrives as "the process just came up" and should stay silent.
///
/// Sibling guard: `tab_looks_live_despite_no_session` reports "active" rather than "idle" for the
/// UNregistered case for exactly this reason. This is that same rule for the registered path.
///
/// One exception, and it is not a registration edge: attention on a tab that is STILL
/// unregistered. The only way such a tab reaches attention is a prompt read off its screen
/// (Claude's workspace-trust dialog, which comes before any session exists), so nothing is
/// "coming up" — a human is being asked. Registration edges stay silent: they arrive with
/// `registered` true.
fn rings_attention(prev_key: Option<&str>, prev_registered: bool, key: &str, registered: bool) -> bool {
    prev_key.is_some_and(|p| (prev_registered || !registered) && !is_attn(p)) && is_attn(key)
}

/// `~/Library/Application Support/<slug>/mailink/` (or the OS equivalent).
fn mailink_dir() -> Option<PathBuf> {
    crate::state::persistence::app_data_dir().map(|p| p.join("mailink"))
}

/// Load the persisted self-signed cert, or generate + persist one on first run. Persisting
/// keeps the fingerprint stable across restarts, so a paired phone's pin stays valid (the
/// pin only rotates when the cert is regenerated — e.g. the files are deleted).
fn load_or_generate_cert() -> Result<(String, String), String> {
    let dir = mailink_dir().ok_or("no data dir")?;
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");

    if let (Ok(cert), Ok(key)) = (
        std::fs::read_to_string(&cert_path),
        std::fs::read_to_string(&key_path),
    ) {
        if !cert.trim().is_empty() && !key.trim().is_empty() {
            return Ok((cert, key));
        }
    }

    // SAN-agnostic: the phone verifies by pinned fingerprint only and bypasses hostname/SAN
    // (docs §3.1), so the same cert validates at any LAN/WireGuard IP.
    let certified = rcgen::generate_simple_self_signed(vec!["maiterm-mailink".to_string()])
        .map_err(|e| format!("rcgen: {e}"))?;
    let cert_pem = certified.cert.pem();
    let key_pem = certified.key_pair.serialize_pem();

    std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir {dir:?}: {e}"))?;
    if let Err(e) = std::fs::write(&cert_path, &cert_pem) {
        log::warn!("[maiLink] could not persist cert: {e}");
    }
    if let Err(e) = std::fs::write(&key_path, &key_pem) {
        log::warn!("[maiLink] could not persist key: {e}");
    }
    Ok((cert_pem, key_pem))
}

/// Decode a single-cert PEM to its DER bytes (strip the armor lines, base64-decode the body).
fn pem_to_der(pem: &str) -> Vec<u8> {
    let body: String = pem
        .lines()
        .filter(|l| !l.starts_with("-----"))
        .collect::<Vec<_>>()
        .join("");
    base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .unwrap_or_default()
}

/// `"sha256/" + base64(SHA256(DER))` over the full leaf cert DER (NOT SPKI). Standard
/// Base64, `=`-padded. Matches `openssl x509 -outform DER | openssl dgst -sha256 -binary | base64`.
fn fingerprint_of_pem(cert_pem: &str) -> String {
    let der = pem_to_der(cert_pem);
    let digest = Sha256::digest(&der);
    format!(
        "sha256/{}",
        base64::engine::general_purpose::STANDARD.encode(digest)
    )
}

/// Load the persisted dev bearer token, or mint + persist a fresh 32-char one.
fn load_or_generate_dev_token() -> Result<String, String> {
    let dir = mailink_dir().ok_or("no data dir")?;
    let path = dir.join("dev-token.txt");
    if let Ok(t) = std::fs::read_to_string(&path) {
        let t = t.trim().to_string();
        if !t.is_empty() {
            return Ok(t);
        }
    }
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let token: String = {
        use rand::Rng;
        let mut rng = rand::thread_rng();
        (0..32)
            .map(|_| CHARS[rng.gen_range(0..CHARS.len())] as char)
            .collect()
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir {dir:?}: {e}"))?;
    if let Err(e) = std::fs::write(&path, &token) {
        log::warn!("[maiLink] could not persist dev token: {e}");
    }
    Ok(token)
}

/// Start the bridge if it isn't already running. Idempotent (a no-op if `mailink_info` is
/// already published). Called at boot when the pref is on, and on a runtime enable toggle.
/// Returns `Err` (already logged) if cert/token/TLS init fails.
pub fn start(app_state: &Arc<AppState>, app_handle: tauri::AppHandle) -> Result<(), String> {
    if app_state.mailink_info.read().is_some() {
        return Ok(()); // already running
    }
    if let Some(why) = crate::instance::mailink_refusal() {
        return Err(why);
    }
    let cfg = prepare(app_state).ok_or("maiLink bridge failed to initialize (see logs)")?;
    let st = Arc::clone(app_state);
    tauri::async_runtime::spawn(async move {
        serve(st, cfg, app_handle).await;
    });
    Ok(())
}

/// Stop a running bridge (runtime disable). Clears the published info so `create_pairing`
/// reports not-running and the doorbell loop self-exits on its next tick, then graceful-
/// shutdowns the axum listener so the port is released. Idempotent.
pub fn shutdown(app_state: &Arc<AppState>) {
    *app_state.mailink_info.write() = None;
    if let Some(handle) = app_state.mailink_shutdown.write().take() {
        handle.graceful_shutdown(Some(std::time::Duration::from_secs(1)));
        log::info!("[maiLink] bridge disabled — listener stopped");
    }
}

/// Synchronous setup during Tauri `setup()`: resolve the cert + fingerprint + dev token and
/// log the pin. Returns `None` (with a logged reason) if init fails — the app still boots.
pub fn prepare(app_state: &Arc<AppState>) -> Option<MailinkConfig> {
    let (cert_pem, key_pem) = match load_or_generate_cert() {
        Ok(v) => v,
        Err(e) => {
            log::error!("[maiLink] cert init failed, bridge not started: {e}");
            return None;
        }
    };
    let fingerprint = fingerprint_of_pem(&cert_pem);
    let dev_token = match load_or_generate_dev_token() {
        Ok(t) => t,
        Err(e) => {
            log::error!("[maiLink] dev-token init failed, bridge not started: {e}");
            return None;
        }
    };
    // An isolated instance runs maiLink only on the port it was given (crate::instance).
    let port = crate::instance::mailink_port().ok().flatten().unwrap_or(DEFAULT_PORT);
    // Publish (fp, port) so the pairing-code command can build the QR payload.
    *app_state.mailink_info.write() = Some((fingerprint.clone(), port));
    log::info!("[maiLink] bridge enabled — listening on 0.0.0.0:{port} (TLS). Pin fp = {fingerprint}");
    // Never the token itself: the log is read by agents and attached to reports.
    log::info!("[maiLink] dev bearer token is in {:?}", mailink_dir().map(|d| d.join("dev-token.txt")));
    Some(MailinkConfig {
        port,
        cert_pem,
        key_pem,
        fingerprint,
        dev_token,
    })
}

/// Max body for POST /chats/{tabId}/message. Sized to the published 6-inline-image contract with
/// headroom — axum's 2 MiB default rejects a realistic batch at the extractor, before the handler
/// runs (no log line, generic failure on the phone).
const MAX_MESSAGE_BODY_BYTES: usize = 32 * 1024 * 1024;

/// The v1 route table. Split out of `serve` so tests can exercise the real router (notably the
/// per-route body limit) without standing up TLS or a listener.
fn build_router(api: ApiState) -> Router {
    Router::new()
        .route("/mailink/v1/heartbeat", get(heartbeat))
        .route("/mailink/v1/models", get(models_list))
        .route("/mailink/v1/accounts", get(accounts_get))
        .route("/mailink/v1/accounts/active", post(post_accounts_active))
        // Files an agent sent, newest first across every tab — the phone's Files view. Static
        // segment, and `{asset_id}` is a uuid, so neither can shadow the other.
        .route("/mailink/v1/assets", get(assets_list))
        .route("/mailink/v1/assets/{asset_id}", get(asset_bytes))
        .route("/mailink/v1/chats", get(chats_list))
        // The whole maiTerm task board — every workspace's workstreams + rows (mailink/board.rs).
        // Per-tab rows also ride on `chat_detail.tasks` and the WS `tasks` event.
        // POST creates rows in the workspace that owns `tabId`; synchronous, answered with the
        // rows, and it works while the desktop's screen is asleep (board.rs "Writes").
        .route("/mailink/v1/tasks", get(tasks_board).post(post_tasks_create))
        .route("/mailink/v1/tasks/{task_id}", post(post_task_update))
        // START is a separate verb from "set the lane to active", deliberately — see the handler.
        .route("/mailink/v1/tasks/{task_id}/start", post(post_task_start))
        .route("/mailink/v1/tasks/{task_id}/answer", post(post_task_answer))
        .route("/mailink/v1/tasks/{task_id}/run", post(post_task_run))
        .route("/mailink/v1/tasks/{task_id}/dismiss", post(post_task_dismiss))
        .route("/mailink/v1/tasks/{task_id}/check", post(post_task_check))
        // The Overlord engine mirror, every window (mailink/overlord.rs). Baseline on connect;
        // the WS `overlord` frame carries changes inline.
        .route("/mailink/v1/overlord", get(overlord_windows))
        // Overlord ACTIONS run inside the named window's webview (mailink/rpc.rs) and answer
        // `{accepted, confirmed}` — the webview may be asleep, and the phone must not read a
        // timeout as either success or failure.
        .route(
            "/mailink/v1/overlord/{window}/escalations/{id}/dismiss",
            post(post_overlord_dismiss_escalation),
        )
        .route("/mailink/v1/overlord/{window}/proposals/{id}", post(post_overlord_proposal))
        .route(
            "/mailink/v1/overlord/{window}/rule-changes/{batch_id}",
            post(post_overlord_rule_changes),
        )
        .route("/mailink/v1/overlord/{window}/drive", post(post_overlord_drive))
        .route("/mailink/v1/overlord/{window}/rules/{rule_id}/fire", post(post_overlord_fire))
        .route("/mailink/v1/overlord/{window}/recover", post(post_overlord_recover))
        // Static segment — must be registered before `/chats/{tab_id}` so it isn't shadowed.
        .route("/mailink/v1/chats/archived", get(chats_archived))
        .route("/mailink/v1/chats/{tab_id}", get(chat_detail))
        .route("/mailink/v1/chats/{tab_id}/context", get(chat_context))
        // Image sends carry base64 inline (mailink-protocol §12), so this is the one route that
        // outgrows axum's 2 MiB default: 6 images × ~750 KB × 1.37 base64 inflation ≈ 6 MB worst
        // case. 32 MiB leaves real headroom; every other route keeps the tight default.
        .route(
            "/mailink/v1/chats/{tab_id}/message",
            post(post_message).layer(DefaultBodyLimit::max(MAX_MESSAGE_BODY_BYTES)),
        )
        // v0.36: audio and video, streamed to disk. The handler enforces its own limit
        // (`uploads::MAX_UPLOAD_BYTES`, against the Content-Length it requires).
        .route(
            "/mailink/v1/chats/{tab_id}/uploads",
            post(uploads::post_upload).layer(DefaultBodyLimit::disable()),
        )
        .route("/mailink/v1/chats/{tab_id}/uploads/{upload_id}", axum::routing::delete(uploads::delete_upload))
        .route("/mailink/v1/chats/{tab_id}/respond", post(post_respond))
        .route("/mailink/v1/chats/{tab_id}/interrupt", post(post_interrupt))
        .route("/mailink/v1/chats/{tab_id}/keys", post(post_keys))
        .route(
            "/mailink/v1/chats/{tab_id}/shells/{shell_id}/stop",
            post(post_shell_stop),
        )
        .route("/mailink/v1/chats/{tab_id}/wake", post(post_wake))
        // v0.18: an image the agent showed by its path, fetched for the phone to draw.
        .route("/mailink/v1/chats/{tab_id}/image", post(post_chat_image))
        // v0.15: a watch script's approval card (docs/follow-ups.md §5.1).
        .route(
            "/mailink/v1/chats/{tab_id}/scripts/{follow_up_id}/approve",
            post(post_script_approve),
        )
        .route(
            "/mailink/v1/chats/{tab_id}/scripts/{follow_up_id}/reject",
            post(post_script_reject),
        )
        // v0.23: agent requests only the human approves (docs/agent-requests.md).
        .route("/mailink/v1/requests", get(get_requests))
        .route("/mailink/v1/requests/{id}/approve", post(post_request_approve))
        .route("/mailink/v1/requests/{id}/deny", post(post_request_deny))
        .route(
            "/mailink/v1/chats/{tab_id}/queue/cancel",
            post(post_queue_cancel),
        )
        .route("/mailink/v1/chats/{tab_id}/new", post(post_new_conversation))
        .route("/mailink/v1/chats/{tab_id}/rename", post(post_rename))
        // v0.32 (§13.6): the auto-continue switch and the stop line.
        .route("/mailink/v1/chats/{tab_id}/auto-continue", post(post_auto_continue))
        .route("/mailink/v1/chats/{tab_id}/stop-after", post(post_stop_after))
        .route(
            "/mailink/v1/chats/{tab_id}/resume-workspace",
            post(post_resume_workspace),
        )
        .route(
            "/mailink/v1/chats/{tab_id}/mesh-init",
            post(post_mesh_init),
        )
        .route("/mailink/v1/chats/{tab_id}/archive", post(post_archive))
        .route("/mailink/v1/chats/{tab_id}/close", post(post_close))
        .route("/mailink/v1/chats/{tab_id}/restore", post(post_restore))
        .route("/mailink/v1/ws", get(ws_handler))
        .route("/mailink/v1/pair", post(post_pair))
        .route("/mailink/v1/push-register", post(post_push_register))
        .route("/mailink/v1/unpair", post(post_unpair))
        .route(
            "/mailink/v1/push-prefs",
            get(get_push_prefs).post(post_push_prefs),
        )
        // Outermost, so it sees the final status of every route including the WS upgrade (which
        // authenticates itself and never calls `authorize`).
        .layer(axum::middleware::from_fn_with_state(api.clone(), log_rejections))
        .with_state(api)
}

/// Background task: install the rustls crypto provider, build the router, and serve over TLS.
pub async fn serve(app_state: Arc<AppState>, cfg: MailinkConfig, app_handle: tauri::AppHandle) {
    // rustls 0.23 needs a process-default crypto provider before any TLS config is built.
    // Pin ring explicitly (idempotent; ignore the Err if another component already set one).
    let _ = rustls::crypto::ring::default_provider().install_default();

    // Doorbell: a single global trigger task that watches maiLink-native tabs and fires a
    // content-free push when one needs a human and no phone is connected (docs §6).
    tokio::spawn(doorbell_loop(app_state.clone()));

    // A shutdown handle stored in shared state so a runtime disable can stop this listener
    // (set before `app_state` is moved into ApiState below).
    let handle = axum_server::Handle::new();
    *app_state.mailink_shutdown.write() = Some(handle.clone());

    let api = ApiState {
        app: app_state,
        app_handle: Some(app_handle),
        server_name: machine_name(),
        fingerprint: cfg.fingerprint.clone(),
        dev_token: cfg.dev_token.clone(),
    };
    // Only requests addressed to this computer or its network (host_guard.rs): the phone dials
    // the IP its QR carried. Outside `build_router`, whose tests send no Host.
    let router = build_router(api).layer(axum::middleware::from_fn(crate::host_guard::require_local_host));

    let tls = match RustlsConfig::from_pem(cfg.cert_pem.into_bytes(), cfg.key_pem.into_bytes()).await
    {
        Ok(t) => t,
        Err(e) => {
            log::error!("[maiLink] TLS config failed, bridge not started: {e}");
            return;
        }
    };

    let addr = std::net::SocketAddr::from(([0, 0, 0, 0], cfg.port));
    log::info!("[maiLink] serving https://0.0.0.0:{}", cfg.port);
    if let Err(e) = axum_server::bind_rustls(addr, tls)
        .handle(handle)
        .serve(router.into_make_service())
        .await
    {
        log::error!("[maiLink] listener stopped: {e}");
    }
}

// ─── handlers ───────────────────────────────────────────────────────────────────────────

/// Unauthenticated liveness probe: confirms the bridge is up and echoes the pinned
/// fingerprint so a client (or a human with curl) can cross-check the trust anchor.
async fn heartbeat(State(s): State<ApiState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "now": now_ms(),
        "server_name": s.server_name,
        "fp": s.fingerprint,
        // The wire contract this desktop speaks (docs/mailink-protocol.md changelog). The phone
        // gates compatibility shims on this, not on a calendar — added when the second breaking
        // change in a week found there was no version anywhere on the wire.
        "protocolVersion": PROTOCOL_VERSION,
        // v0.36: the largest `POST /chats/{tabId}/uploads`, so the phone refuses a bigger file
        // before sending a byte.
        "maxUploadBytes": uploads::MAX_UPLOAD_BYTES,
    }))
}

/// Bump with the changelog at the top of docs/mailink-protocol.md.
/// Bump with the changelog at the top of docs/mailink-protocol.md — and bump it for an ADDITIVE
/// field too, not only a breaking one. A client gates its compatibility shims on this string; if
/// two desktops both answer "0.5" and one of them has a field the other doesn't, the version has
/// stopped answering the only question it exists to answer. That is not hypothetical: `windowLabel`,
/// `rules` and `agentTabIds` were added under an unchanged "0.5" and a phone that assumed them
/// present crashed its Overlord screen against a desktop that predated them.
const PROTOCOL_VERSION: &str = "0.40";

/// GET /mailink/v1/chats — the maiLink-native tabs as chats, with live agent state.
async fn chats_list(
    State(s): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    Ok(Json(json!(build_chats(&s.app))))
}

/// GET /mailink/v1/models — what this machine can switch a Claude tab to.
///
/// Exists so the phone stops hardcoding a list that goes stale on every Claude release. Each entry
/// says where it came from (`source`), because the two sources are not equally trustworthy — see
/// `models.rs`.
#[derive(serde::Deserialize)]
struct ModelsQuery {
    tab: Option<String>,
}

/// `GET /models[?tab=]` — §14.4. With a tab, the list is THAT tab's: a managed local tab reads its
/// own account root, and an unknown or remote tab gets builtins only, because pinned account rows
/// guessed from someone else's cache are rule 2's mistake in another field.
async fn models_list(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Query(q): Query<ModelsQuery>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    let Some(tab) = q.tab else {
        return Ok(Json(json!(models::available())));
    };
    if !is_designated(&s.app, &tab) {
        return Err(StatusCode::NOT_FOUND);
    }
    let app = s.app.clone();
    let list = tokio::task::spawn_blocking(move || models_for_tab(&app, &tab))
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!(list)))
}

/// What THIS tab can be switched to: Antigravity (`agy`) tabs query `agy models`, while Claude
/// tabs read their own account root (or builtins for unknown/remote tabs). Shared by
/// `GET /models?tab=` and the Loom's picker.
pub(crate) fn models_for_tab(app: &AppState, tab: &str) -> Vec<models::ModelOption> {
    let tab_runtime = resolved_session_for_tab(app, tab)
        .map(|(rt, _)| rt)
        .or_else(|| {
            let data = app.app_data.read();
            data.windows
                .iter()
                .flat_map(|w| &w.workspaces)
                .flat_map(|ws| &ws.panes)
                .flat_map(|p| &p.tabs)
                .find(|t| t.id == tab)
                .and_then(|t| t.runtime)
        });
    if tab_runtime == Some(AgentRuntime::Gemini) {
        return models::available_agy();
    }
    let source = if accounts::tab_runs_remote(app, tab) {
        models::Cache::None
    } else {
        match app.tab_accounts.read().get(tab) {
            None => models::Cache::None,
            Some(r) => match r.local.get("claude") {
                None => models::Cache::Home,
                Some(a) => match crate::accounts::account_root(crate::accounts::Runtime::Claude, &a.id) {
                    Some(root) => models::Cache::At(root.join(".claude.json")),
                    None => models::Cache::None,
                },
            },
        }
    };
    // A tab whose Claude predates 2.1.311 still has distinct `[1m]` windows (an ssh host that
    // hasn't updated); its transcript says which version wrote it.
    let legacy = resolved_session_for_tab(app, tab)
        .filter(|(rt, _)| *rt == AgentRuntime::Claude)
        .and_then(|(_, sid)| transcript::claude_session_version(&sid))
        .is_some_and(|v| models::pairs_windows(&v));
    models::available_from(source, legacy)
}

/// `GET /accounts` — §14.3 `AccountsSnapshot`.
async fn accounts_get(
    State(s): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    Ok(Json(accounts::snapshot(&s.app)))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActiveAccountBody {
    runtime: String,
    account_id: String,
}

/// `POST /accounts/active` — §14.3. Switches what NEW tabs launch as; respawns nothing.
async fn post_accounts_active(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<ActiveAccountBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    Ok(Json(accounts::set_active(&s.app, s.app_handle.as_ref(), &body.runtime, &body.account_id)))
}

/// `GET /tasks` — the maiTerm task board across every workspace (mailink/board.rs). Pure
/// in-memory read of persisted state; no transcript I/O, so it's safe to poll.
async fn tasks_board(
    State(s): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    Ok(Json(board::board(&s.app)))
}

/// `GET /overlord` — each window's last published engine snapshot (mailink/overlord.rs).
/// In-memory read; `windows: []` until a webview has published.
async fn overlord_windows(
    State(s): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    Ok(Json(overlord::snapshots(&s.app)))
}

// ─── Task writes (board.rs "Writes") ───────────────────────────────────────────────────────

/// `Option<Option<T>>` from JSON: absent → `None` (leave alone), `null` → `Some(None)` (clear),
/// value → `Some(Some(v))`. Serde's default collapses absent and null; a patch must not.
fn some_opt<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    <Option<T> as serde::Deserialize>::deserialize(d).map(Some)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TasksCreateBody {
    tab_id: String,
    workstream: Option<String>,
    tasks: Vec<TaskSpecBody>,
}

#[derive(serde::Deserialize)]
struct TaskSpecBody {
    title: String,
    detail: Option<String>,
    status: Option<String>,
    /// Default true: the row is this chat's. `false` parks it in the workspace backlog.
    assign: Option<bool>,
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct TaskPatchBody {
    status: Option<String>,
    title: Option<String>,
    #[serde(default, deserialize_with = "some_opt")]
    detail: Option<Option<String>>,
    #[serde(default, deserialize_with = "some_opt")]
    tab_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "some_opt")]
    workstream_id: Option<Option<String>>,
}

fn write_status(e: board::WriteError) -> StatusCode {
    use board::WriteError::*;
    match e {
        NotFound => StatusCode::NOT_FOUND,
        BadStatus | BadTarget | Empty => StatusCode::BAD_REQUEST,
        Persist(msg) => {
            log::error!("[maiLink] task write persisted in memory but not to disk: {msg}");
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}

/// The frontend tasks store owns its copy and persists WHOLE lists — a row it never saw is
/// clobbered by its next edit. Same rule as every phone-initiated tab mutation: a backend
/// mutation needs a frontend event. App-wide; each window applies only workspaces it holds.
fn announce_tasks(s: &ApiState, w: &board::Written) {
    if let Some(h) = &s.app_handle {
        let _ = h.emit(
            "mailink-tasks-changed",
            json!({ "workspaceId": w.workspace_id, "tasks": w.tasks, "workstreams": w.workstreams, "rev": w.rev }),
        );
    }
}

/// `POST /tasks` → `{ tasks: MaitermTask[] }`, one row per spec (an existing row for a repeated
/// title). Synchronous: the write is in Rust state and on disk before this answers.
async fn post_tasks_create(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<TasksCreateBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    if !is_designated(&s.app, &body.tab_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let specs = body
        .tasks
        .into_iter()
        .map(|t| board::CreateSpec {
            title: t.title,
            detail: t.detail,
            status: t.status,
            assign: t.assign.unwrap_or(true),
        })
        .collect();
    let w = board::create_tasks(&s.app, &body.tab_id, body.workstream.as_deref(), specs)
        .map_err(write_status)?;
    announce_tasks(&s, &w);
    Ok(Json(json!({ "tasks": w.rows })))
}

/// `POST /tasks/{id}` → `{ tasks: [MaitermTask] }`. 404 for a row the phone cannot see, 400 for
/// a lane outside the six or a target (tab/workstream) outside the workspace or the gate.
async fn post_task_update(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(body): Json<TaskPatchBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    let patch = board::UpdatePatch {
        status: body.status,
        title: body.title,
        detail: body.detail,
        tab_id: body.tab_id,
        workstream_id: body.workstream_id,
    };
    let w = board::update_task(&s.app, &task_id, patch).map_err(write_status)?;
    announce_tasks(&s, &w);
    Ok(Json(json!({ "tasks": w.rows })))
}

/// `POST /tasks/{id}/start` — the board's "Do it": move the task to Active AND TELL the agent.
///
/// **A separate verb, not a flag on the patch, and the distinction is the safety property.**
/// Setting a lane and telling an agent are different acts: `POST /tasks/{id} {status:"active"}`
/// stays exactly as silent as it is, because that is the path an AGENT uses to mark its own row
/// as it picks work up. If telling were inferred from the transition instead, every agent that
/// set its own row Active would type "please pick up this task now" at itself, mid-turn, about
/// the thing it is already doing. A distinct endpoint carries the human's intent in its name and
/// cannot be reached by an agent updating its own status.
///
/// Crosses into the webview (rpc.rs) rather than writing state here: the notice is TYPED into the
/// tab, and only the owning window's engine can do that — so this answers `{accepted, confirmed}`
/// like the Overlord actions, not a row like the other task writes.
///
/// `result.told` is the point of the call — `"tab"` the agent was told directly, `"agent"` the tab
/// could not be typed into so Overlord will relay it, `"nobody"` it is Active and no one was told
/// (unassigned, or nothing available to relay). "Active on the board" and "the agent has been
/// told" are different facts, and a button implying the second while doing only the first is how
/// a task sits Active for an hour with nobody working on it.
async fn post_task_start(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    let window = board::window_for_task(&s.app, &task_id).ok_or(StatusCode::NOT_FOUND)?;
    let mut out = overlord_act(&s, &window, "tasks.start", json!({ "id": task_id })).await;
    log_task_write("start", &task_id, &out);
    // Answer with the row, like every other task write, so the client can patch its model.
    // Load-bearing for an UNASSIGNED row: the WS `tasks` event is keyed by tab, so a backlog
    // task's move to Active reaches the phone through no other channel and it would sit in its
    // old lane until a manual full GET. The frontend's persist has landed by now — both
    // `set_workspace_tasks` and `claude_code_respond` are sync commands on the main thread, so
    // the write is in Rust state before the oneshot this awaited could resolve.
    if out.0["accepted"] == Value::Bool(true) {
        if let Some(row) = board::task_row(&s.app, &task_id) {
            out.0["result"]["task"] = row;
        }
        // `told: "nobody"` has three causes with three different remedies (unassigned, exempt,
        // no relay available). The desktop knows which and says it in words; lift that to the
        // envelope's `reason`, where §13.4 already puts explanations, rather than growing the
        // enum — a fourth value would cost every client a branch and an exhaustiveness check
        // forever, for something a sentence covers.
        if let Some(reason) = out.0["result"]["reason"].as_str().map(str::to_string) {
            out.0["reason"] = json!(reason);
        }
    }
    Ok(out)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaskAnswerBody {
    /// The `blocker.askedAt` the human was looking at. Required: an answer that names no
    /// question could land on one the agent asked after the phone last refreshed.
    asked_at: String,
    option: Option<u32>,
    /// v0.26: the options ticked on a `pick: "many"` question (indexes into its `picks`); `[]`
    /// is "none of them". Refused on a pick-one question, and `option` on a pick-several one.
    options: Option<Vec<u32>>,
    text: Option<String>,
}

/// `POST /tasks/{id}/answer` (v0.13) — answer a task's blocker: log it, move the task to Active,
/// and type the answer into the carrying tab (docs/tasks.md §3.1). The same human-only verb as
/// the desktop's answer controls, reached through the owning window's webview like `/start`,
/// and for the same reason: it types into a terminal with the human's authority, so no MCP
/// path reaches it. A refusal (stale, no longer blocked, a bad answer) is the envelope's
/// `accepted:false` with the sentence as `reason`, like every other refusal.
async fn post_task_answer(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(body): Json<TaskAnswerBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize_human(&s, &headers)?;
    let window = board::window_for_task(&s.app, &task_id).ok_or(StatusCode::NOT_FOUND)?;
    let args = json!({ "id": task_id, "askedAt": body.asked_at, "option": body.option, "options": body.options, "text": body.text });
    let mut out = overlord_act(&s, &window, "tasks.answer", args).await;
    log_task_write("answer", &task_id, &out);
    attach_confirmed_row(&s, &task_id, &mut out);
    Ok(out)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaskDismissBody {
    /// The `blocker.askedAt` the human was looking at: a dismiss must not clear a question the
    /// agent asked after the phone last refreshed.
    asked_at: String,
}

/// `POST /tasks/{id}/dismiss` (v0.17) — "Already handled in the tab": clear a task's blocker
/// WITHOUT telling the agent (the desktop BlockerCard's Dismiss, `overlordStore.dismissBlocker`).
/// The task goes back to Active with a note that the human handled it. Same envelope as
/// `/answer`; a stale or no-longer-blocked task is `accepted:false` with the sentence as `reason`.
async fn post_task_dismiss(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(body): Json<TaskDismissBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize_human(&s, &headers)?;
    let window = board::window_for_task(&s.app, &task_id).ok_or(StatusCode::NOT_FOUND)?;
    let args = json!({ "id": task_id, "askedAt": body.asked_at });
    let mut out = overlord_act(&s, &window, "tasks.dismiss", args).await;
    log_task_write("dismiss", &task_id, &out);
    attach_confirmed_row(&s, &task_id, &mut out);
    Ok(out)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaskCheckBody {
    /// true: Looks good. false: Needs changes, with `note` saying what.
    ok: bool,
    note: Option<String>,
}

/// `POST /tasks/{id}/check` (v0.35) — the human's answer to a Done task `awaitingCheck`
/// (docs/tasks-run-order.md §6.5). `ok:true` clears the flag; `ok:false` with a `note` sends the
/// task back to To-do, first in its tab's order, with the note on it, and tells the agent (or
/// leaves it to auto-continue). The panel's strip runs the same code (`stores/taskCheck.ts`).
/// Human-only like `/answer`: it can type into a terminal. `result.told` is `delivered` |
/// `held` | `queue` | `nobody`, or null for `ok:true`. A row no longer awaiting a check is
/// `accepted:false` with the sentence as `reason`.
async fn post_task_check(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(body): Json<TaskCheckBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize_human(&s, &headers)?;
    let window = board::window_for_task(&s.app, &task_id).ok_or(StatusCode::NOT_FOUND)?;
    let args = json!({ "id": task_id, "ok": body.ok, "note": body.note });
    let mut out = overlord_act(&s, &window, "tasks.check", args).await;
    log_task_write("check", &task_id, &out);
    attach_confirmed_row(&s, &task_id, &mut out);
    Ok(out)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaskRunBody {
    /// The `blocker.askedAt` the human was looking at: Run must not run a command the agent
    /// put on the card after the phone last refreshed.
    asked_at: String,
}

/// `POST /tasks/{id}/run` (v0.27) — the card's Run: run an action blocker's `command` where its
/// `blocker.run` says (docs/tasks.md §3.1.2, `board::run_place`). `agent`: typed into the agent's
/// tab as a shell-mode line, refused (not held) while the agent works or the human has a draft
/// there, and the question closes. `tab`: a new terminal tab beside the agent on the desktop, and
/// the question stays open for the human's "I've done it". Human-only like `/answer`: it runs a
/// command with the human's authority. Same envelope; `result.ran` is `agent` | `tab`.
async fn post_task_run(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(task_id): Path<String>,
    Json(body): Json<TaskRunBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize_human(&s, &headers)?;
    let window = board::window_for_task(&s.app, &task_id).ok_or(StatusCode::NOT_FOUND)?;
    let args = json!({ "id": task_id, "askedAt": body.asked_at, "from": "phone" });
    let mut out = overlord_act(&s, &window, "tasks.run", args).await;
    log_task_write("run", &task_id, &out);
    attach_confirmed_row(&s, &task_id, &mut out);
    Ok(out)
}

/// One line per phone task write that may type into a tab, so "the agent never got it" can be
/// traced to what the desktop answered (`told`) rather than reconstructed from the ledger.
fn log_task_write(verb: &str, task_id: &str, out: &Json<Value>) {
    let o = &out.0;
    log::info!(
        "[maiLink] task {verb} {}: accepted={} confirmed={} told={} reason={}",
        task_id.chars().take(8).collect::<String>(),
        o["accepted"],
        o["confirmed"],
        o["result"]["told"],
        o["reason"]
    );
}

/// A confirmed task write (answer, dismiss) answers with the row as it now stands.
fn attach_confirmed_row(s: &ApiState, task_id: &str, out: &mut Json<Value>) {
    // Only a CONFIRMED answer gets the row. On a timeout (accepted, unconfirmed) the webview
    // hasn't acted, so the row would still show the open question with its askedAt, and a
    // `result` holding only `task` reads to a client like an answer that told nobody.
    if out.0["accepted"] == Value::Bool(true) && out.0["confirmed"] == Value::Bool(true) {
        if let Some(row) = board::task_row(&s.app, task_id) {
            out.0["result"]["task"] = row;
        }
    }
}

// ─── Overlord actions (rpc.rs) ─────────────────────────────────────────────────────────────

async fn overlord_act(s: &ApiState, window: &str, verb: &str, args: Value) -> Json<Value> {
    Json(rpc::response(rpc::request(&s.app, s.app_handle.as_ref(), window, verb, args).await))
}

#[derive(serde::Deserialize)]
struct ProposalActionBody {
    action: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuleChangesBody {
    approved_idx: Vec<u32>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct DriveBody {
    tab_id: String,
    kind: Option<String>,
    text: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TabBody {
    tab_id: String,
}

async fn post_overlord_dismiss_escalation(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path((window, id)): Path<(String, String)>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    Ok(overlord_act(&s, &window, "overlord.dismissEscalation", json!({ "id": id })).await)
}

/// `{action: "approve" | "dismiss"}`. Approve answers `result.outcome` of `started | stale |
/// permission` — a proposal is a snapshot, so `stale` is a normal outcome, not an error.
async fn post_overlord_proposal(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path((window, id)): Path<(String, String)>,
    Json(body): Json<ProposalActionBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    let verb = match body.action.as_str() {
        "approve" => "overlord.approveProposal",
        "dismiss" => "overlord.dismissProposal",
        _ => return Err(StatusCode::BAD_REQUEST),
    };
    Ok(overlord_act(&s, &window, verb, json!({ "id": id })).await)
}

async fn post_overlord_rule_changes(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path((window, batch_id)): Path<(String, String)>,
    Json(body): Json<RuleChangesBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    Ok(overlord_act(
        &s,
        &window,
        "overlord.resolveRuleChanges",
        json!({ "batchId": batch_id, "approvedIdx": body.approved_idx }),
    )
    .await)
}

/// Type into a tab with the human's authority, THROUGH the engine (ledgered, and the reply
/// harvest sees it) rather than as a bare `/message`. Only a designated tab — the phone can
/// drive what it can see.
async fn post_overlord_drive(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(window): Path<String>,
    Json(body): Json<DriveBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    if !is_designated(&s.app, &body.tab_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    if body.text.trim().is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let kind = match body.kind.as_deref() {
        Some("slash") => "slash",
        _ => "process",
    };
    Ok(overlord_act(
        &s,
        &window,
        "overlord.driveTab",
        json!({ "tabId": body.tab_id, "kind": kind, "text": body.text }),
    )
    .await)
}

async fn post_overlord_fire(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path((window, rule_id)): Path<(String, String)>,
    Json(body): Json<TabBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    if !is_designated(&s.app, &body.tab_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(overlord_act(&s, &window, "overlord.fireRule", json!({ "tabId": body.tab_id, "ruleId": rule_id })).await)
}

async fn post_overlord_recover(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(window): Path<String>,
    Json(body): Json<TabBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    if !is_designated(&s.app, &body.tab_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(overlord_act(&s, &window, "overlord.recoverTab", json!({ "tabId": body.tab_id })).await)
}

/// How many assets `GET /assets` returns. The phone's Files view is a browse surface, not an
/// archive; the transcript is where an older file is found in context.
const ASSET_LIST_LIMIT: usize = 200;

/// Bytes per streamed chunk. Large enough that a LAN transfer isn't syscall-bound, small enough
/// that a 1 GB asset never becomes 1 GB of maiTerm RSS.
const ASSET_CHUNK_BYTES: u64 = 256 * 1024;

/// GET /mailink/v1/assets — every file an agent has sent, newest first, across all tabs.
async fn assets_list(
    State(s): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    // Filtered to designated tabs. Without this, a file sent from a tab the human had explicitly
    // kept out of maiLink still appeared in the Files view — tagged with a tabId the phone has no
    // chat for. Exposure is a real gate, not a visibility toggle (§ the same rule every tab-scoped
    // endpoint follows), and it has to hold on the cross-chat surface too.
    let designated: std::collections::HashSet<String> =
        designated_tabs(&s.app).into_iter().map(|t| t.tab_id).collect();
    let visible: Vec<assets::AssetRecord> = assets::list(ASSET_LIST_LIMIT)
        .into_iter()
        .filter(|a| designated.contains(&a.tab_id))
        .collect();
    Ok(Json(json!(visible)))
}

/// What a `Range` header asks for, resolved against a known length (unit-tested).
#[derive(Debug, PartialEq)]
enum RangeAsk {
    /// No range, or a form we don't implement — answer 200 with the whole file, which is always
    /// a legal response to a range request.
    Whole,
    /// Inclusive byte offsets, both within the file.
    Part(u64, u64),
    /// Syntactically a byte range, but off the end of the file — 416, never a silent full body.
    /// Answering 200 here corrupts a resume: the client writes file-start bytes at its offset.
    Unsatisfiable,
}

/// Parse a single `bytes=` range. Multi-range (`bytes=0-9,20-29`) is deliberately `Whole`: a
/// multipart/byteranges body is a lot of machinery for something no client here sends, and a full
/// body is a correct answer to any range request.
fn parse_range(header: &str, len: u64) -> RangeAsk {
    let Some(spec) = header.trim().strip_prefix("bytes=") else { return RangeAsk::Whole };
    if spec.contains(',') {
        return RangeAsk::Whole;
    }
    let Some((from, to)) = spec.split_once('-') else { return RangeAsk::Whole };
    let (from, to) = (from.trim(), to.trim());
    if len == 0 {
        return RangeAsk::Unsatisfiable;
    }
    match (from.is_empty(), to.is_empty()) {
        // `bytes=-N` — the LAST n bytes. n > len is not an error; it means the whole file.
        (true, false) => match to.parse::<u64>() {
            Ok(0) => RangeAsk::Unsatisfiable,
            Ok(n) => RangeAsk::Part(len.saturating_sub(n), len - 1),
            Err(_) => RangeAsk::Whole,
        },
        // `bytes=N-` — from n to the end.
        (false, true) => match from.parse::<u64>() {
            Ok(n) if n < len => RangeAsk::Part(n, len - 1),
            Ok(_) => RangeAsk::Unsatisfiable,
            Err(_) => RangeAsk::Whole,
        },
        // `bytes=N-M` — inclusive, clamped to the end (a client may ask past it).
        (false, false) => match (from.parse::<u64>(), to.parse::<u64>()) {
            (Ok(a), Ok(b)) if a < len && a <= b => RangeAsk::Part(a, b.min(len - 1)),
            (Ok(_), Ok(_)) => RangeAsk::Unsatisfiable,
            _ => RangeAsk::Whole,
        },
        (true, true) => RangeAsk::Whole,
    }
}

/// `Content-Disposition` for a downloaded file. The plain `filename=` is ASCII-only and quoted;
/// `filename*=` carries the real name for anything else, so a file called `résumé.pdf` saves under
/// its own name rather than a mangled one.
fn content_disposition(name: &str) -> String {
    let safe: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || " ._-()[]".contains(c) { c } else { '_' })
        .collect();
    let encoded: String = name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"._-~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    format!("attachment; filename=\"{safe}\"; filename*=UTF-8''{encoded}")
}

/// GET /mailink/v1/assets/{assetId} — the bytes.
///
/// Streamed in chunks rather than read into memory: the per-file cap is 1 GB, and a phone pulling
/// one must not cost maiTerm the same. Honours `Range`, which matters less than first thought —
/// the phone plays from a downloaded copy in its own container, not from this URL — but is what
/// lets an interrupted 1 GB download resume instead of restarting.
async fn asset_bytes(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(asset_id): Path<String>,
) -> Result<Response, StatusCode> {
    authorize(&s, &headers)?;
    // 404 covers both "no such asset" and "evicted": the phone should never be discovering
    // availability here, because the descriptor already told it (`available`).
    let (record, path) = assets::resolve(&asset_id).ok_or(StatusCode::NOT_FOUND)?;
    let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(record.bytes);

    let ask = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|h| parse_range(h, len))
        .unwrap_or(RangeAsk::Whole);

    let (status, start, end) = match ask {
        RangeAsk::Whole => (StatusCode::OK, 0, len.saturating_sub(1)),
        RangeAsk::Part(a, b) => (StatusCode::PARTIAL_CONTENT, a, b),
        RangeAsk::Unsatisfiable => {
            return Ok((
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{len}"))],
            )
                .into_response())
        }
    };

    let mut file = tokio::fs::File::open(&path).await.map_err(|e| {
        log::warn!("[maiLink] asset {asset_id} unreadable: {e}");
        StatusCode::NOT_FOUND
    })?;
    if start > 0 {
        use tokio::io::AsyncSeekExt;
        file.seek(std::io::SeekFrom::Start(start))
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    }
    let count = end.saturating_sub(start).saturating_add(1).min(len);

    let stream = futures_util::stream::try_unfold(
        (file, count),
        |(mut file, remaining)| async move {
            use tokio::io::AsyncReadExt;
            if remaining == 0 {
                return Ok::<_, std::io::Error>(None);
            }
            let want = remaining.min(ASSET_CHUNK_BYTES) as usize;
            let mut buf = vec![0u8; want];
            let read = file.read(&mut buf).await?;
            if read == 0 {
                return Ok(None); // truncated under us — end cleanly rather than hang
            }
            buf.truncate(read);
            Ok(Some((buf, (file, remaining - read as u64))))
        },
    );

    let mut resp = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, record.mime.clone())
        .header(header::CONTENT_LENGTH, count.to_string())
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_DISPOSITION, content_disposition(&record.name))
        .body(axum::body::Body::from_stream(stream))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if status == StatusCode::PARTIAL_CONTENT {
        if let Ok(v) = format!("bytes {start}-{end}/{len}").parse() {
            resp.headers_mut().insert(header::CONTENT_RANGE, v);
        }
    }
    Ok(resp)
}

/// GET /mailink/v1/chats/{tabId} — one chat with a (v1: distilled-tail) transcript + any
/// open prompt. `before`/`limit` paging params are accepted but ignored in v1 (reserved).
async fn chat_detail(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    build_chat_detail(&s.app, &tab_id)
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

#[derive(serde::Deserialize)]
struct ContextQuery {
    lines: Option<usize>,
}

/// GET /mailink/v1/chats/{tabId}/context — distilled recent plain-text for the tab.
async fn chat_context(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
    Query(q): Query<ContextQuery>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    if !is_designated(&s.app, &tab_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let lines = q.lines.unwrap_or(40).min(500);
    let text = pty_for_tab(&s.app, &tab_id)
        .and_then(|pty| crate::commands::terminal::recent_text(&s.app, &pty, lines).ok())
        .unwrap_or_default();
    Ok(Json(json!({ "text": text, "truncated": false })))
}

#[derive(serde::Deserialize)]
struct MessageBody {
    /// Optional so the phone can send images with no caption (empty allowed once `images` is set).
    #[serde(default)]
    text: String,
    #[serde(default)]
    submit: bool,
    /// Inline images to attach to this message (mailink-protocol §12 image send). Absent/empty ⇒
    /// today's plain-text message, unchanged for every runtime. See ImageInput.
    #[serde(default)]
    images: Vec<ImageInput>,
    /// v0.36: audio and video uploaded first (`uploads.rs`), by `uploadId`. Their paths are typed
    /// after the images'. Used up only when typed or held.
    #[serde(default)]
    uploads: Vec<String>,
}

impl MessageBody {
    fn has_attachments(&self) -> bool {
        !self.images.is_empty() || !self.uploads.is_empty()
    }
}

/// One inline image from the phone, or since 0.30 a text file (see `attachment_ext`). `data` is
/// base64 with NO `data:` prefix; `mime` carries the type separately ("image/png" | "image/jpeg"
/// | "image/webp" | "text/plain" | "text/csv" | "text/markdown"); `name` picks a text file's
/// extension when its mime is generic, and names it in a refusal. The
/// phone pre-downscales each to <=1568px and caps 6/message. Per-image size varies a lot by
/// source — JPEG photos land under ~500 KB, but PNG screenshots have been seen at ~750 KB, and
/// base64 inflates ~1.37× on top. Budget by TOTAL bytes, not count: the real ceiling is
/// MAX_MESSAGE_BODY_BYTES on the route, and exceeding it is a 413 from the extractor.
#[derive(serde::Deserialize)]
struct ImageInput {
    data: String,
    mime: String,
    /// The temp filename stays uuid-based; only the extension may come from this.
    #[serde(default)]
    name: Option<String>,
}

/// POST /chats/{tabId}/message — inject a free-text message / proactive command into the
/// tab's agent. Rides the same bracketed-paste + deferred-CR convention the agent bridge
/// uses. 409 if the tab has no live PTY (dormant — nothing to inject into yet).
async fn post_message(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
    Json(body): Json<MessageBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    if !is_designated(&s.app, &tab_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    // v0.25: a Done Hive's coordinator has no agent, and the human's message wakes the Hive
    // (docs/hive.md §11.4). Before the terminal check: the wake relaunches it either way.
    if let Some(reply) = phone_hive_send(&s, &headers, &tab_id, &body).await? {
        return Ok(Json(reply));
    }
    // Image/file attach: Claude and Antigravity (`agy`). Gate BEFORE touching the PTY, and before
    // the wake (a refused send must not relaunch an exited agent), and return a machine-readable
    // `status:"unsupported"` (HTTP 200) so the phone reframes it as an in-app notice — never a
    // "do it on the desktop" deferral. Text-only messages are unchanged for all runtimes.
    if body.has_attachments() {
        if !supports_attachments(runtime_for_tab(&s.app, &tab_id)) {
            return Ok(Json(json!({ "status": "unsupported", "reason": "unsupported_runtime",
                "detail": "This agent can't take attachments yet." })));
        }
        // 0.30: an image or a .log/.txt/.csv/.md file. Anything else is refused whole, before a
        // byte is staged, rather than saved as a .png.
        if let Some(bad) = body.images.iter().find(|i| attachment_ext(&i.mime, i.name.as_deref()).is_none()) {
            let what = bad.name.as_deref().filter(|n| !n.trim().is_empty()).unwrap_or(&bad.mime);
            return Ok(Json(json!({ "status": "unsupported", "reason": "unsupported_attachment",
                "detail": format!("{what} can't be attached. Attach an image, or a .log, .txt, .csv or .md file.") })));
        }
        // 0.36: every upload this chat's, unused and unexpired, before anything is staged.
        if let Err(detail) = uploads::check(&tab_id, &body.uploads) {
            return Ok(Json(json!({ "status": "unsupported", "reason": "bad_upload", "detail": detail })));
        }
    }
    let pty = pty_for_tab(&s.app, &tab_id).ok_or(StatusCode::CONFLICT)?;
    let woke = match ready_to_type(&s.app, s.app_handle.as_ref(), &tab_id).await {
        Ok(woke) => woke,
        Err(unreachable) => return Ok(Json(unreachable)),
    };

    if body.has_attachments() {
        // foreground_command is Some only for a live ssh/mosh: the temp files are LOCAL paths the
        // remote claude can't see. With a live bridge tunnel we stage the bytes on the remote host
        // over its mux socket and type THOSE paths; no tunnel (mosh, bridge down/disabled) or a
        // failed transfer degrades to the same `unsupported_ssh` the app already renders.
        let is_ssh = crate::pty::get_pty_info(&s.app, &pty)
            .map(|i| i.foreground_command.is_some())
            .unwrap_or(false);
        let paths = if is_ssh {
            let tunnel = {
                let tunnels = s.app.ssh_tunnels.read();
                tunnels
                    .values()
                    .find(|t| t.tab_ids.contains(&tab_id))
                    .map(|t| (t.host_key.clone(), t.ssh_args.clone()))
            };
            let Some((host_key, ssh_args)) = tunnel else {
                return Ok(Json(json!({ "status": "unsupported", "reason": "unsupported_ssh",
                    "detail": "Attachments need the maiTerm SSH bridge, which isn't connected for this tab." })));
            };
            let mut paths = match stage_images_remote(&host_key, &ssh_args, &body.images).await {
                Ok(paths) => paths,
                Err(e) => {
                    log::warn!("[maiLink] remote image staging failed for tab {tab_id}: {e}");
                    return Ok(Json(json!({ "status": "unsupported", "reason": "unsupported_ssh",
                        "detail": "Couldn't stage the images on the remote host." })));
                }
            };
            // The copy started when each upload ended; this waits for it, however long it takes.
            match uploads::remote_paths(&body.uploads, &host_key, &ssh_args).await {
                Ok(more) => paths.extend(more),
                Err(e) => {
                    log::warn!("[maiLink] remote upload staging failed for tab {tab_id}: {e}");
                    return Ok(Json(json!({ "status": "unsupported", "reason": "unsupported_ssh",
                        "detail": "Couldn't copy the files to the remote host." })));
                }
            }
            paths
        } else {
            let mut paths = Vec::with_capacity(body.images.len() + body.uploads.len());
            for img in &body.images {
                paths.push(save_image_temp(img).map_err(|e| {
                    log::warn!("[maiLink] local image staging failed for tab {tab_id}: {e}");
                    StatusCode::INTERNAL_SERVER_ERROR
                })?);
            }
            match uploads::local_paths(&body.uploads) {
                Ok(more) => paths.extend(more),
                Err(detail) => return Ok(Json(json!({ "status": "unsupported", "reason": "bad_upload", "detail": detail }))),
            }
            paths
        };
        // Used up here, typed or held: a send that typed nothing above left them for a retry.
        // None if another message took one meanwhile.
        let Some(taken) = uploads::take(&tab_id, &body.uploads) else {
            return Ok(Json(json!({ "status": "unsupported", "reason": "bad_upload",
                "detail": "That file is no longer waiting to be sent: upload it again." })));
        };
        // Staging can take minutes (an upload's ssh copy), and a dialog may have opened since
        // `ready_to_type` looked: typed into it, the CR would answer it. Held instead; the hold
        // worker types only once no dialog is up.
        let dialog = draft_hold::dialog_open(&s.app, &tab_id);
        if body.submit && (dialog || draft_hold::must_hold(&s.app, &tab_id)) {
            let msg_id = draft_hold::new_msg_id();
            draft_hold::hold(s.app.clone(), &tab_id, draft_hold::Held { msg_id: msg_id.clone(), paths, text: body.text.clone(), what: "phone message", desktop: false }, if dialog { "dialog" } else { "draft" });
            let mut reply = held_reply(msg_id, woke);
            if dialog {
                reply["detail"] = json!("Waiting until the question on the computer is answered.");
            }
            return Ok(Json(reply));
        }
        if let Err(e) = inject_image_paths_and_text(&s.app, &pty, &paths, &body).await {
            log::warn!("[maiLink] typing a phone message with files into tab {tab_id} failed: {e:?}");
            taken.restore();
            return Err(StatusCode::INTERNAL_SERVER_ERROR);
        }
        return Ok(Json(
            json!({ "status": "delivered", "msg_id": format!("m_{}", now_ms()), "woke": woke }),
        ));
    }

    // v0.19: a submitted message never rides on top of a human's draft (it would send the draft
    // with it) — it waits, in order, for the box to empty (`draft_hold.rs`). Unless the tab's
    // mod submits it, which leaves the draft where it is.
    if body.submit {
        let hold = |s: &ApiState| {
            let msg_id = draft_hold::new_msg_id();
            draft_hold::hold(s.app.clone(), &tab_id, draft_hold::Held { msg_id: msg_id.clone(), paths: Vec::new(), text: body.text.clone(), what: "phone message", desktop: false }, "draft");
            Ok(Json(held_reply(msg_id, woke)))
        };
        if draft_hold::has_held(&tab_id) || draft_blocks_prompt(&s.app, &tab_id, crate::claude_code::mod_inbox::offerable(&body.text)) {
            return hold(&s);
        }
        return match submit_prompt(&s.app, &tab_id, &pty, &body.text).await {
            // `Delivered::AgentPending` is answered `delivered` too, though it isn't confirmed:
            // the wire has no word for "with the agent's mod, not yet run" without a protocol
            // bump, and nothing is lost by it — maiTerm, not the phone, settles a pending prompt
            // (a drop is typed through the hold queue, an unconfirmed one is put to the human on
            // the desktop), and a resend from the phone could make it run twice.
            Ok(_) => Ok(Json(json!({ "status": "delivered", "msg_id": format!("m_{}", now_ms()), "woke": woke }))),
            // The mod was asked and didn't take it, and the box holds a draft.
            Err(_) if draft_hold::draft_in_box(&s.app, &tab_id) => hold(&s),
            Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR),
        };
    }
    inject_text(&s.app, &pty, &body.text, body.submit)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(
        json!({ "status": "delivered", "msg_id": format!("m_{}", now_ms()), "woke": woke }),
    ))
}

/// `POST /message` held for a draft (v0.19): accepted, NOT typed yet. It is typed when the
/// agent's input box on the desktop next reads empty, and dropped (logged) after 30 minutes or
/// when the tab's terminal goes. Which of those happened is `ChatDetail.held` / `heldOutcomes`,
/// keyed by this `msg_id`.
fn held_reply(msg_id: String, woke: Option<&'static str>) -> Value {
    json!({ "status": "held", "reason": "draft", "msg_id": msg_id, "woke": woke,
        "detail": "Waiting until your draft on the computer is sent or cleared." })
}

/// `POST /message` to a Hive's coordinator that a wake is for (v0.25): a Done one, or one a wake
/// is still relaunching, which joins the first message. None: send as usual. The same route the
/// desktop composer takes (`finish::route_send`); only a paired phone wakes a Hive, never the dev
/// token any local agent can read.
async fn phone_hive_send(s: &ApiState, headers: &HeaderMap, tab_id: &str, body: &MessageBody) -> Result<Option<Value>, StatusCode> {
    use crate::hive::finish::{self, Route};
    let route = finish::route_send(&s.app.app_data.read(), tab_id, !body.has_attachments());
    let caller = match route {
        Route::Send => return Ok(None),
        Route::Refuse(detail) => return Ok(Some(hive_unreachable("hive", detail))),
        Route::Wake(caller) => caller,
    };
    authorize_human(s, headers)?;
    let Some(h) = s.app_handle.as_ref() else {
        return Ok(Some(hive_unreachable("hive", "No maiTerm window is open to relaunch this Hive's queen in.")));
    };
    let ctx = crate::hive::tools::app_ctx(&s.app, h, &caller);
    // Owed with the message, so `ChatDetail.held` lists it until the session start types it.
    let msg_id = format!("hw-{}", uuid::Uuid::new_v4());
    let reply = phone_wake_reply(finish::wake(&ctx, &caller, &body.text, finish::BY_PHONE, Some(&msg_id)).await, &msg_id);
    if reply.as_ref().is_some_and(|r| r["status"] == "held") {
        draft_hold::hold_for_wake(tab_id, &msg_id);
    }
    Ok(reply)
}

/// What the phone is answered for a wake. None when the Hive wasn't done after all (woken from the
/// desktop meanwhile): the message goes the ordinary way. A relaunch is `held` under `msg_id`: the
/// message is typed at the coordinator's session start, listed in `ChatDetail.held` until then and
/// in `heldOutcomes` as typed after (`wake_held_detail`), since a phone reads an id in neither as
/// a message maiTerm lost.
fn phone_wake_reply(outcome: Result<crate::hive::finish::WakeOutcome, String>, msg_id: &str) -> Option<Value> {
    use crate::hive::finish::{WakeOutcome, NOT_DONE};
    let held = |detail: &str| json!({ "status": "held", "reason": "hive_wake", "msg_id": msg_id, "woke": "hive", "detail": detail });
    Some(match outcome {
        Ok(WakeOutcome::Relaunching) => held("This Hive was done; its queen is resuming and gets your message once it's up."),
        Ok(WakeOutcome::Unconfirmed) => held("This Hive was done. Its window didn't confirm the queen's relaunch (its screen may be asleep); your message waits for the queen's next start."),
        Ok(WakeOutcome::Delivered) => json!({ "status": "delivered", "msg_id": format!("m_{}", now_ms()), "woke": "hive",
            "detail": "Woke the Hive: its queen was still up and has your message." }),
        Err(e) if e == NOT_DONE => return None,
        Err(e) => hive_unreachable("hive", &e),
    })
}

fn hive_unreachable(reason: &str, detail: &str) -> Value {
    json!({ "status": "unreachable", "reason": reason, "detail": detail })
}

/// A Hive agent's tab whose agent is gone has no generic resume (v0.25): it starts only through
/// its Hive's launch builder (docs/hive.md §11.1), and a Done coordinator by a message.
fn hive_wake_refusal(data: &crate::state::AppData, tab_id: &str) -> Option<&'static str> {
    crate::hive::find_hive_tab(data, tab_id)?;
    Some(if crate::hive::finish::done_coordinator(data, tab_id).is_some() { "hive_done" } else { "hive" })
}

/// Bring a tab to where typing a message into it is safe, or say why it can't be. `Ok` carries
/// the wake remedy used (`None` for an already-registered or already-running tab); `Err` is the
/// `unreachable` reply. Shared by the phone's `POST /message` and the desktop Loom's composer.
///
/// Auto-wake: an unregistered tab isn't merely untracked — if its agent EXITED, the PTY is a
/// bash prompt and injecting the message would run it as a shell command. So bring the tab back
/// to a state where typing is safe before typing (no-op for a registered tab, which is the whole
/// point: never touch a live, possibly-mid-turn agent).
async fn ready_to_type(
    app: &Arc<AppState>,
    handle: Option<&tauri::AppHandle>,
    tab_id: &str,
) -> Result<Option<&'static str>, Value> {
    let woke = match wake_tab(app, handle, tab_id).await {
        Wake::AlreadyRegistered | Wake::AlreadyRunning => None,
        Wake::Woke(action) => Some(action),
        Wake::Unreachable(reason) => {
            return Err(json!({ "status": "unreachable", "reason": reason, "detail": wake_detail(reason) }))
        }
    };
    // Once more at the last moment before typing. Every path ends in a CR, and at the trust
    // dialog that CR is "No, exit".
    if trust_dialog_open(app, tab_id) {
        return Err(json!({ "status": "unreachable", "reason": "trust_dialog",
            "detail": wake_detail("trust_dialog") }));
    }
    Ok(woke)
}

/// Type a message into a tab's agent from the desktop (the Loom's composer), under the same
/// rules as the phone's `POST /message`, plus one: a message is refused while a permission or
/// question prompt is open. Typed there, its characters go to the dialog (a digit picks a row,
/// the rest lands in "tell Claude what to do differently") instead of reaching the agent. A
/// human's draft in the agent's input box refuses it too (`status: "draft"`), where the phone
/// would hold it.
pub(crate) async fn send_tab_message(
    app: &Arc<AppState>,
    handle: Option<&tauri::AppHandle>,
    tab_id: &str,
    text: &str,
    files: &[String],
) -> Value {
    if text.trim().is_empty() && files.is_empty() {
        return json!({ "status": "empty" });
    }
    // A Done Hive's coordinator has no agent: the human's message wakes the Hive (docs/hive.md
    // §11.4). Only this human path routes there; nothing an agent sends reaches it.
    let route = crate::hive::finish::route_send(&app.app_data.read(), tab_id, files.is_empty());
    match route {
        crate::hive::finish::Route::Send => {}
        crate::hive::finish::Route::Refuse(detail) => return json!({ "status": "failed", "detail": detail }),
        crate::hive::finish::Route::Wake(caller) => {
            let Some(h) = handle else {
                return json!({ "status": "failed", "detail": "No maiTerm window to relaunch the Hive's queen in." });
            };
            let ctx = crate::hive::tools::app_ctx(app, h, &caller);
            match crate::hive::finish::wake(&ctx, &caller, text, crate::hive::finish::BY_DESKTOP, None).await {
                Ok(crate::hive::finish::WakeOutcome::Relaunching) => {
                    return json!({ "status": "delivered", "woke": "hive",
                        "detail": "This Hive was done; its queen is resuming and gets your message once it's up." });
                }
                Ok(crate::hive::finish::WakeOutcome::Unconfirmed) => {
                    return json!({ "status": "delivered", "woke": "hive",
                        "detail": "This Hive was done. Its window didn't confirm the queen's relaunch (its screen may be asleep); your message waits for the queen's next start." });
                }
                Ok(crate::hive::finish::WakeOutcome::Delivered) => {
                    return json!({ "status": "delivered", "woke": "hive", "detail": "Woke the Hive: its queen was still up and has your message." });
                }
                // Woken meanwhile (the phone): an ordinary message now.
                Err(e) if e == crate::hive::finish::NOT_DONE => {}
                Err(e) => return json!({ "status": "failed", "detail": e }),
            }
        }
    }
    // Any dialog at all, not only a prompt the hooks reported: a picker or a question the hooks
    // missed takes the text and its CR just the same.
    let prompt_up = || {
        open_prompt(app, tab_id).map(|(kind, _, _)| kind).or_else(|| {
            live_screen_text(app, tab_id)
                .is_some_and(|s| permission::any_dialog_open(&s))
                .then_some("dialog")
        })
    };
    let refuse = |kind: &str| json!({ "status": "prompt_open", "reason": kind,
        "detail": "Answer the open prompt first: typing now would go into it, not to the agent." });
    if let Some(kind) = prompt_up() {
        return refuse(kind);
    }
    let Some(pty) = pty_for_tab(app, tab_id) else {
        return json!({ "status": "unreachable", "reason": "no-pty", "detail": wake_detail("no-pty") });
    };
    let woke = match ready_to_type(app, handle, tab_id).await {
        Ok(woke) => woke,
        Err(unreachable) => return unreachable,
    };
    // Again after the wake, which can take 45 s: a dialog may have opened meanwhile.
    if let Some(kind) = prompt_up() {
        return refuse(kind);
    }
    // Nothing typed may submit the human's draft: the CR would send it along with this. The
    // phone holds its message until the box empties (draft_hold.rs); here the human is at the
    // desktop and the composer keeps the text, so it is refused with the reason. A text the tab's
    // mod takes now goes around the draft; attachments are always typed, so any draft stops them.
    let draft = || json!({ "status": "draft", "reason": "draft",
        "detail": "That tab has an unsent draft in the agent's input box. Send or clear it there first: typed now, this would be sent together with it." });
    let typed = if files.is_empty() {
        if draft_blocks_prompt(app, tab_id, crate::claude_code::mod_inbox::offerable(text)) {
            return draft();
        }
        submit_prompt(app, tab_id, &pty, text).await.map(|_| ())
    } else {
        if draft_hold::draft_in_box(app, tab_id) {
            return draft();
        }
        let paths = match stage_files_for_tab(app, tab_id, &pty, files).await {
            Ok(p) => p,
            Err(refusal) => return refusal,
        };
        // Staging a large file can take a while: once more, the last look before typing.
        if let Some(kind) = prompt_up() {
            return refuse(kind);
        }
        if draft_hold::draft_in_box(app, tab_id) {
            return draft();
        }
        // Typed, these would overtake a prompt the tab's mod submitted that still waits for its
        // turn.
        if app.mod_inbox.has_unstarted(tab_id) {
            return json!({ "status": "failed",
                "detail": "An earlier message is still waiting for the agent's turn. Send this once it has started." });
        }
        inject_paths_then_text(app, &pty, &paths, text, true).await
    };
    match typed {
        Ok(()) => json!({ "status": "delivered", "woke": woke }),
        // The mod was asked and didn't take it after all, and the box holds a draft.
        Err(_) if draft_hold::draft_in_box(app, tab_id) => draft(),
        Err(e) => {
            log::warn!("[loom] message to tab {tab_id} failed: {e}");
            json!({ "status": "failed", "detail": "The message couldn't be typed into that tab." })
        }
    }
}

/// How long a wake holds its caller. A local `claude --resume` is usually up inside 10 s; an
/// ssh hop plus a remote agent boot can take 20–30 s. Past this we stop waiting and say so —
/// the wake itself keeps going, so a retry a few seconds later normally delivers instantly.
const WAKE_BUDGET_MS: u64 = 45_000;
/// Registration poll interval. Cheap — an in-memory `agent_sessions` scan, no process probe.
const WAKE_POLL_MS: u64 = 400;

/// Outcome of a wake attempt (see `wake_tab`).
enum Wake {
    /// A tracked session already exists — nothing was done, nothing needed doing.
    AlreadyRegistered,
    /// An agent process (or live ssh hop) is already running in the PTY, just unregistered.
    /// Nothing is typed (`/maiterm init` is retired) — delivery proceeds immediately and `/wake`
    /// reports that the agent is already up without stalling for `WAKE_BUDGET_MS`.
    AlreadyRunning,
    /// The tab is now reachable. Carries the remedy that was applied, for the wire.
    Woke(&'static str),
    /// The tab could not be made safe to type into. Carries the wire `reason`.
    Unreachable(&'static str),
}

/// Human-readable companion to an `unreachable` (or `already-running`) reason. The phone renders
/// these verbatim, so they must read as a state the user can act on — never as an instruction to
/// go to the desktop.
fn wake_detail(reason: &str) -> &'static str {
    match reason {
        "no-pty" => "This tab has no live terminal — resume its workspace first.",
        "no-agent" => "This tab's agent has exited and it has no resume command to restart it.",
        "already-running" => "An agent is already running in this tab.",
        "trust_dialog" => "The agent is asking whether to trust this folder. Answer that first.",
        "hive_done" => "This Hive is done. Send a message to wake it.",
        "hive" => "A Hive agent starts through its Hive: its queen restarts a worker, and a queen comes back when its Hive is resumed.",
        _ => "The agent is still starting up — try again in a moment.",
    }
}

/// Which remedy an unregistered tab needs (unit-tested; `wake_tab` wires the real probes).
///
/// A live agent NEVER takes a resume replay — replaying ssh+resume into a running agent injects
/// junk and nests ssh, and `/maiterm init` is retired (agents register automatically), so
/// `Ok(None)` leaves a running agent untouched. Only a tab whose agent is gone gets
/// `Ok(Some("resume"))`, and never a Hive agent's (`hive`: its `hive_wake_refusal`).
fn wake_remedy(
    agent_up: bool,
    has_resume: bool,
    hive: Option<&'static str>,
) -> Result<Option<&'static str>, &'static str> {
    if agent_up {
        Ok(None)
    } else if let Some(reason) = hive {
        Err(reason)
    } else if has_resume {
        Ok(Some("resume"))
    } else {
        Err("no-agent")
    }
}

/// Bring an unregistered tab back to a state where a remote message can land in its agent.
///
/// The remedy depends on whether the agent PROCESS is still alive — an ssh+resume replay typed
/// into a running agent injects junk and nests ssh — so the choice is made here, from a
/// process-tree probe, and the frontend only executes `resume` (`mailink-wake-tab` → `wakeTab`).
///
/// Four rules, in order:
///  1. A registered tab is never touched. It may be mid-turn, and typing into a running turn is
///     the one thing guaranteed to corrupt it. This is exactly the `registered:false` condition
///     the phone already renders.
///  2. No live PTY ⇒ unreachable. A suspended workspace has to be resumed first; there is no
///     terminal to type into. A Hive tab says `hive` / `hive_done` instead (rule 3's reasons).
///  3. Agent alive (or live ssh hop) ⇒ `AlreadyRunning` immediately: never replay resume and
///     never type obsolete `/maiterm init`. Agent gone with no auto-resume ⇒ unreachable. A Hive
///     agent's too (`hive` / `hive_done`): a generic resume would drop its sandbox and add-dirs.
///  4. Past the resume budget, fall back to the process probe. Registration is the goal, but
///     delivery only needs a live agent — and for a runtime that never registers, that's the only
///     signal there is. A live agent is safe to type into whether or not it registered.
async fn wake_tab(app: &Arc<AppState>, handle: Option<&tauri::AppHandle>, tab_id: &str) -> Wake {
    if tab_registered(app, tab_id) {
        return Wake::AlreadyRegistered;
    }
    // Before the PTY: a hidden Hive tab often has no terminal at all (nothing mounts it after a
    // restart), and "resume its workspace" is no remedy for a Hive agent.
    let hive = hive_wake_refusal(&app.app_data.read(), tab_id);
    let Some(pty) = pty_for_tab(app, tab_id) else {
        return Wake::Unreachable(hive.unwrap_or("no-pty"));
    };
    // Claude's trust dialog is the one pre-session screen where any wake is destructive: a resume
    // ends in an Enter, which confirms "No, exit", and the next resume stops at the same dialog.
    // It is answered as its own prompt card (`trust`).
    if trust_dialog_open(app, tab_id) {
        return Wake::Unreachable("trust_dialog");
    }
    let action = match wake_remedy(
        agent_is_up(app, &pty).await,
        tab_has_resume(app, tab_id),
        hive,
    ) {
        Ok(Some(action)) => action,
        Ok(None) => return Wake::AlreadyRunning,
        Err(reason) => return Wake::Unreachable(reason),
    };
    let Some(h) = handle else {
        return Wake::Unreachable("no-pty");
    };
    // tab ids are app-unique — the owning window acts, every other window finds no instance.
    let _ = h.emit(
        "mailink-wake-tab",
        json!({ "tabId": tab_id, "action": action, "budgetMs": WAKE_BUDGET_MS }),
    );
    log::info!("[maiLink] waking tab {tab_id} via {action}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(WAKE_BUDGET_MS);
    while std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(WAKE_POLL_MS)).await;
        if tab_registered(app, tab_id) {
            return Wake::Woke(action);
        }
        // The remedy itself is what usually OPENS the dialog: `resume` types `claude --resume`
        // in an untrusted folder and Claude stops there, alive and never registering. The
        // check at the top saw a shell; this is the one that sees the dialog.
        if trust_dialog_open(app, tab_id) {
            return Wake::Unreachable("trust_dialog");
        }
    }
    if trust_dialog_open(app, tab_id) {
        return Wake::Unreachable("trust_dialog");
    }
    if agent_is_up(app, &pty).await {
        log::info!("[maiLink] tab {tab_id} woke but never registered — delivering anyway");
        return Wake::Woke(action);
    }
    Wake::Unreachable("wake-timeout")
}

/// POST /chats/{tabId}/wake — the per-tab wake the phone offers on `registered:false`.
/// Same machinery and same rules as the auto-wake on send, exposed on its own because
/// `mesh-init` is workspace-scoped AND mesh-only: a lone unregistered tab had no affordance.
/// Always 200 (`404` only if the tab isn't maiLink-available); `woke` is null when nothing was
/// done, with `reason` saying why.
async fn post_wake(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    if !is_designated(&s.app, &tab_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(match wake_tab(&s.app, s.app_handle.as_ref(), &tab_id).await {
        Wake::AlreadyRegistered => {
            json!({ "ok": true, "woke": null, "reason": "already-registered" })
        }
        Wake::AlreadyRunning => {
            json!({ "ok": true, "woke": null, "reason": "already-running", "detail": wake_detail("already-running") })
        }
        Wake::Woke(action) => json!({ "ok": true, "woke": action }),
        Wake::Unreachable(reason) => {
            json!({ "ok": true, "woke": null, "reason": reason, "detail": wake_detail(reason) })
        }
    }))
}

/// Whether a tab has a tracked agent session — the same predicate that produces the wire's
/// `registered` flag, so "the phone shows Initialize" and "a wake will fire" can't disagree.
fn tab_registered(app: &AppState, tab_id: &str) -> bool {
    app.agent_sessions
        .read()
        .values()
        .any(|s| s.tab_id == tab_id)
}

/// Whether the tab has something to replay when its agent is gone. Mirrors what
/// `replayAutoResume` will actually act on — either arm alone is enough (an ssh command with no
/// agent command still puts the tab back on the remote host).
fn tab_has_resume(app: &AppState, tab_id: &str) -> bool {
    let data = app.app_data.read();
    data.windows
        .iter()
        .flat_map(|w| &w.workspaces)
        .flat_map(|ws| &ws.panes)
        .flat_map(|p| &p.tabs)
        .find(|t| t.id == tab_id)
        .is_some_and(|t| t.auto_resume_command.is_some() || t.auto_resume_ssh_command.is_some())
}

/// Is an agent CLI still alive in this PTY? `ssh_foreground` stands in for a REMOTE agent, whose
/// process isn't in the local tree. Spawns `ps`, so it runs on the blocking pool and is called
/// twice per wake at most — never on a poll path (see the mesh-liveness pinwheel).
async fn agent_is_up(app: &Arc<AppState>, pty_id: &str) -> bool {
    let app = app.clone();
    let pty_id = pty_id.to_string();
    tauri::async_runtime::spawn_blocking(move || crate::pty::get_agent_liveness(&app, &pty_id))
        .await
        .ok()
        .and_then(|r| r.ok())
        .is_some_and(|l| l.agent_running || l.ssh_foreground)
}

/// The persisted runtime for a tab (Claude/Codex/Gemini), or None if it isn't/was never an agent
/// tab. Runtime persists after the agent process dies (see designated_tabs), so this is stable.
fn runtime_for_tab(app: &AppState, tab_id: &str) -> Option<AgentRuntime> {
    let data = app.app_data.read();
    data.windows
        .iter()
        .flat_map(|w| &w.workspaces)
        .flat_map(|ws| &ws.panes)
        .flat_map(|p| &p.tabs)
        .find(|t| t.id == tab_id)
        .and_then(|t| t.runtime)
}

#[derive(serde::Deserialize)]
struct RespondBody {
    /// Permission prompts only: the chosen menu label/number. Absent for question prompts.
    #[serde(default)]
    choice: Option<String>,
    /// AskUserQuestion prompts: one entry per question (aligned by index to `questions[]`),
    /// each carrying the chosen option LABELS. Absent for permission prompts. See docs §12.1.
    #[serde(default)]
    answers: Option<Vec<Answer>>,
    #[serde(default)]
    prompt_id: Option<String>,
}

/// One question's answer from the phone (docs §12.1). `selected` holds the chosen option labels
/// verbatim from `questions[i].options[].label`; multiSelect ⇒ 0..n; a chosen "Other" ⇒ `other`
/// is set (and for single-select, `selected` is empty when Other is used).
#[derive(serde::Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Answer {
    #[serde(default)]
    pub(crate) selected: Vec<String>,
    #[serde(default)]
    pub(crate) other: Option<String>,
}

/// What is currently blocking a tab, if anything — the read half of the prompt surface.
///
/// Distinguishes the two kinds, which look alike in the agent-state machine but are not the
/// same decision: `permission` is a tool gate ("allow this Bash command?"), `question` is an
/// AskUserQuestion the agent raised. Overlord needs the difference to judge whether it may
/// answer or must escalate, so the caller gets the tool being approved (permission) or the
/// structured questions and options (question) rather than just a state word.
pub(crate) fn tab_prompt_view(app: &AppState, tab_id: &str) -> Option<Value> {
    let (kind, prompt_id, runtime) = open_prompt(app, tab_id)?;
    let mut v = json!({ "kind": kind, "prompt_id": &prompt_id, "runtime": runtime.as_key() });
    if kind == "trust" {
        if let Some(d) = trust_dialog_for_tab(app, tab_id) {
            v["path"] = json!(d.path);
            v["options"] = json!(d.options);
        }
        let brand = if runtime == AgentRuntime::Gemini { "Antigravity" } else { "Claude" };
        v["note"] = json!(format!(
            "{brand} is asking whether to trust this folder before it starts. \
             Trusting a folder lets the agent read, edit and run everything in it: the human's \
             decision. answerTabPrompt refuses it, and the human already sees it on their board: \
             leave it, and do not ask them about it yourself."
        ));
    } else if kind == "question" {
        if let Some(t) = pending_question_for_tab(app, tab_id) {
            if let Some(q) = t.get("questions") {
                v["questions"] = q.clone();
            }
        }
        if let Some(at) = pending_question_at_for_tab(app, tab_id) {
            v["asked_at"] = json!(at);
        }
    } else {
        v["options"] = if runtime == AgentRuntime::Codex {
            json!(codex_menu_for_tab(app, tab_id)?.labels())
        } else {
            json!(claude_permission_options(app, tab_id))
        };
        let (tool, detail) = prompt_tool(app, tab_id, runtime);
        if let Some(t) = tool {
            v["tool"] = json!(t);
        }
        if let Some(d) = detail {
            v["detail"] = json!(d);
        } else if runtime != AgentRuntime::Codex {
            if let Some(dlg) = permission_dialog_for_tab(app, tab_id) {
                if !dlg.text.is_empty() {
                    v["detail"] = json!(dlg.text);
                }
            }
        }
    }
    // A Hive worker's prompt: who answers it, and when the human is told (docs/hive.md §4.7).
    if let Some(h) = crate::hive::prompts::holder(tab_id, &prompt_id) {
        v["owner"] = json!(h.owner);
        v["owner_why"] = json!(h.why);
        v["due_at"] = json!(h.due_ms);
        v["timed_out"] = json!(h.timed_out);
    }
    Some(v)
}

/// The tool a tab's open permission is for, and its compact detail, off its most attention-worthy
/// session. For Codex, prefers `oldest_approval` so a parallel tool's PreToolUse/PostToolUse
/// cannot overwrite or clear the tool description of the approval currently open on screen.
fn prompt_tool(app: &AppState, tab_id: &str, runtime: AgentRuntime) -> (Option<String>, Option<String>) {
    if runtime == AgentRuntime::Codex {
        if let Some(a) = oldest_approval(app, tab_id) {
            let tool = (!a.tool_name.is_empty()).then_some(a.tool_name);
            let detail = a.description.or(a.detail);
            return (tool, detail);
        }
    }
    let sessions = app.agent_sessions.read();
    sessions
        .iter()
        .filter(|(_, s)| s.tab_id == tab_id && s.runtime == runtime)
        .max_by_key(|(_, s)| rank(s.state))
        .map(|(_, s)| (s.tool_name.clone(), s.tool_detail.clone()))
        .unwrap_or_default()
}

/// A Hive worker's open prompt as its router reads it (docs/hive.md §7.4): the screen's dialog
/// (rows, shape, words) or the question's options, under the same id the responder checks.
pub(crate) fn hive_prompt_view(app: &AppState, tab_id: &str) -> Option<crate::hive::prompts::PromptView> {
    let (kind, key, runtime) = open_prompt(app, tab_id)?;
    let mut view = crate::hive::prompts::PromptView { key, kind: kind.to_string(), ..Default::default() };
    match kind {
        "question" => {
            view.questions = pending_question_for_tab(app, tab_id).and_then(|t| t.get("questions").cloned()).unwrap_or(Value::Null);
        }
        "permission" => {
            let (tool, detail) = prompt_tool(app, tab_id, runtime);
            (view.tool, view.detail) = (tool, detail);
            // The call the dialog belongs to, which stays put while the screen's digest moves.
            let asking: Vec<String> = app
                .agent_sessions
                .read()
                .values()
                .filter(|s| s.tab_id == tab_id)
                .filter_map(|s| s.claude_gate.asking().map(str::to_string))
                .collect();
            if let [one] = asking.as_slice() {
                view.asking = one.clone();
            }
            // Codex's approvals aren't Claude's dialogs: no shape, so the coordinator never gets one.
            if let Some(d) = (runtime != AgentRuntime::Codex).then(|| permission_dialog_for_tab(app, tab_id)).flatten() {
                view.shape = match d.shape {
                    permission::DialogShape::Tool => "tool",
                    permission::DialogShape::Plan => "plan",
                    permission::DialogShape::Bare => "bare",
                }
                .to_string();
                (view.options, view.text) = (d.options, d.text);
            }
        }
        _ => {}
    }
    Some(view)
}

/// The human answering a tab's prompt, from the phone or the Loom: refused while a Hive's
/// coordinator holds it (take it over first, plan D12), and logged and told to the coordinator
/// once it went through (`hive::prompts::human_answered`).
pub(crate) async fn respond_as_human(
    app: &Arc<AppState>,
    handle: Option<&tauri::AppHandle>,
    tab_id: &str,
    prompt_id: Option<&str>,
    choice: Option<&str>,
    answers: Option<&[Answer]>,
) -> Value {
    use crate::hive::prompts;
    let routed = open_prompt(app, tab_id).map(|(_, k, _)| k).filter(|k| prompts::holder(tab_id, k).is_some());
    let Some(key) = routed else {
        return respond_to_prompt(app, tab_id, prompt_id, choice, answers).await;
    };
    if prompts::coordinator_holds(tab_id, &key) {
        log::info!("[maiLink] refusing a human answer for tab {tab_id}: its Hive coordinator holds {key}");
        return json!({ "ok": false, "reason": "coordinator",
            "detail": "Your Hive's queen answers this prompt; take it over in the worker's column" });
    }
    if !prompts::begin_answer(tab_id, &key) {
        return json!({ "ok": false, "reason": "coordinator", "detail": "Your Hive's queen is answering this prompt right now" });
    }
    let out = respond_to_prompt(app, tab_id, prompt_id, choice, answers).await;
    prompts::end_answer(tab_id, &key);
    if out["ok"].as_bool() == Some(true) {
        prompts::human_answered(app, handle, tab_id, &key, &prompts::answer_summary(choice, answers)).await;
    }
    out
}

/// Answer a tab's currently-open prompt.
///
/// Shared by the phone's `POST /chats/{id}/respond` and by Overlord, which supervises the
/// same tabs and hits exactly the same fragile TUI affordances. One implementation on
/// purpose: the runtime-specific keymaps, the one-shot selector guard and the
/// did-it-actually-submit check are all hard-won, and a second copy would drift.
///
/// `prompt_id` is the stale-guard — a mismatch refuses rather than injecting a keystroke
/// into whatever prompt happens to be open NOW. A permission choice of `Esc` on a Claude tool
/// dialog is its reject (the deny meaning to the mod), never an approval: a Hive coordinator's
/// No where the dialog has no plain No row (`permission::permission_key_for`).
pub(crate) async fn respond_to_prompt(
    app: &Arc<AppState>,
    tab_id: &str,
    prompt_id: Option<&str>,
    choice: Option<&str>,
    answers: Option<&[Answer]>,
) -> Value {
    // Every refusal is logged: an answer that silently didn't go through left nothing to read.
    let Some((kind, cur_id, runtime)) = open_prompt(app, tab_id) else {
        log::info!("[maiLink] refusing an answer for tab {tab_id}: no prompt is open (asked for {prompt_id:?})");
        return json!({ "ok": false, "reason": "stale" });
    };
    if let Some(pid) = prompt_id {
        if pid != cur_id {
            log::info!("[maiLink] refusing an answer for tab {tab_id}: it was for {pid}, the open {kind} is {cur_id}");
            return json!({ "ok": false, "reason": "stale" });
        }
    }
    let Some(pty) = pty_for_tab(app, tab_id) else {
        log::info!("[maiLink] refusing an answer for tab {tab_id}: no terminal");
        return json!({ "ok": false, "reason": "no_pty" });
    };
    match kind {
        // Claude's workspace-trust dialog. Answered by walking the highlight to the chosen row
        // and pressing Enter, read off the screen at THIS moment: the dialog may have closed,
        // or the human may have moved the highlight at the desktop, since the card was built.
        "trust" => {
            let Some(dialog) = trust_dialog_for_tab(app, tab_id) else {
                return json!({ "ok": false, "reason": "stale",
                    "detail": "that dialog is no longer open in the terminal" });
            };
            // The same folder the stale-guard approved, read again at the moment of typing.
            if trust_prompt_id(tab_id, &dialog.path) != cur_id {
                return json!({ "ok": false, "reason": "stale",
                    "detail": "the dialog on screen now asks about a different folder" });
            }
            let Some(keys) = dialog.keys_for(choice.unwrap_or("")) else {
                return json!({ "ok": false, "reason": "stale",
                    "detail": "that isn't one of the options the dialog shows" });
            };
            if let Err(e) = send_keys(app, &pty, &keys).await {
                log::warn!("[maiLink] trust dialog keys failed for tab {tab_id}: {e}");
                return json!({ "ok": false, "reason": "inject_failed" });
            }
            // Confirm it closed rather than claim it: Claude either starts or exits, and both
            // take the dialog off the bottom of the screen.
            let mut closed = false;
            for _ in 0..20 {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                if trust_dialog_for_tab(app, tab_id).is_none() {
                    closed = true;
                    break;
                }
            }
            if !closed {
                return json!({ "ok": false, "reason": "inject_failed",
                    "detail": "the dialog was still open after the keys went in" });
            }
            log::info!("[maiLink] trust dialog answered for tab {tab_id}: {:?} ({})",
                choice.unwrap_or(""), dialog.path);
        }
        // permission menu: a single keystroke selects the option (no bracketed paste);
        // the key is runtime-specific — see permission_key.
        "permission" => {
            // Re-checked at the moment of injection, not only when the card was built: automatic
            // review can settle an approval between the phone rendering it and the human tapping,
            // and the keystroke would then land in the composer of a working agent. Reported as
            // `stale` so the phone takes its existing "prompt went away" branch (review C7).
            let choice = choice.unwrap_or("");
            // The row the choice names, as the dialog on screen words it (Claude only), or No
            // for an Esc: what the mod takes by meaning.
            let mut row_label: Option<String> = None;
            let key = if runtime == AgentRuntime::Codex {
                let Some(key) = codex_menu_for_tab(app, tab_id).and_then(|menu| menu.key(choice)) else {
                    return json!({ "ok": false, "reason": "stale",
                        "detail": "that choice is no longer available in the Codex approval menu" });
                };
                key.to_string()
            } else {
                // Claude's rows vary by request, so the choice is matched against the rows on
                // screen NOW (mailink/permission.rs). A label the dialog doesn't show is refused,
                // never mapped to a digit: on a two-row dialog, 2 is No. Unread rows take only
                // Yes or No, and only while a tool dialog's footer ends the screen: the hook's
                // permission state holds through an approved command's whole run, and an Esc
                // then would interrupt the working agent.
                let screen = live_screen_text(app, tab_id).unwrap_or_default();
                let dialog = permission::parse(&screen);
                match permission::permission_key_for(dialog.as_ref(), permission::footer_open(&screen), choice) {
                    Ok(k) => {
                        row_label = k.meaning().map(str::to_string);
                        k.bytes()
                    }
                    Err(why) => {
                        log::info!("[maiLink] refusing permission choice {choice:?} for tab {tab_id}: {why} ({:?})", dialog.map(|d| d.options));
                        return json!({ "ok": false, "reason": "stale", "detail": why });
                    }
                }
            };
            // The maiterm-tab mod, when its hook is behind this dialog, takes Yes and No by their
            // MEANING (allow / deny, wherever the row sits) and closes the dialog itself, with no
            // key pressed. Any other row (don't ask again, auto mode, the plan dialog's) goes in
            // as the keystroke below: the dialog alone knows what it would save
            // (mod_asks::permission_decision). The row was still matched against the
            // screen above, so a stale or unknown choice is refused the same either way.
            if let Some(label) = row_label.as_deref() {
                if let Some(ask) = mod_ask_for_prompt(app, tab_id, "permission") {
                    if matches!(ask.kind, crate::claude_code::mod_asks::AskKind::Permission { .. }) {
                        if let Some(decision) = crate::claude_code::mod_asks::permission_decision(label) {
                            if !app.mod_asks.deliver(&ask.id, json!({ "decision": decision })).await {
                                log::info!("[maiLink] permission for tab {tab_id}: the agent didn't take {label:?}, withdrawn");
                                return json!({ "ok": false, "reason": "inject_failed", "delivery": "agent",
                                    "detail": "the agent didn't take the answer; nothing was applied" });
                            }
                            log::info!("[maiLink] permission answered for tab {tab_id}: {label:?} → the agent, as {}", decision["behavior"]);
                            return json!({ "ok": true, "delivery": "agent" });
                        }
                    }
                }
            }
            if crate::pty::write_pty(app, &pty, key.as_bytes()).is_err() {
                return json!({ "ok": false, "reason": "inject_failed" });
            }
            log::info!("[maiLink] permission answered for tab {tab_id}: {choice:?} → {key:?}");
        }
        // AskUserQuestion: replay per-question answers into the open selector.
        "question" => {
            let Some(tool_input) = pending_question_for_tab(app, tab_id) else {
                log::info!("[maiLink] refusing an answer for tab {tab_id}: the question's options are gone");
                return json!({ "ok": false, "reason": "stale" });
            };
            let answers = match answers {
                Some(a) if !a.is_empty() => a,
                _ => {
                    log::info!("[maiLink] refusing an answer for tab {tab_id}: no answers were sent for the question");
                    return json!({ "ok": false, "reason": "bad_request" });
                }
            };
            // The maiterm-tab mod, when its hook is behind this selector, takes the answers as
            // data: no keys, so no selector position to lose, and a failed delivery is withdrawn
            // whole (mod_asks::deliver) — which is why this path needs no one-attempt claim, and
            // why it runs before the claim is taken. It runs before the screen check too: a live
            // ask IS the open dialog, and the screen shows only the question the selector is on,
            // so one the human began answering in the terminal (the first question ticked, the
            // selector on the second) would read as closed.
            if let Some(ask) = mod_ask_for_prompt(app, tab_id, "question") {
                if let crate::claude_code::mod_asks::AskKind::Question { questions } = &ask.kind {
                    let pairs: Vec<(Vec<String>, Option<String>)> =
                        answers.iter().map(|a| (a.selected.clone(), a.other.clone())).collect();
                    let Some(answered) = crate::claude_code::mod_asks::question_answers(questions, &pairs) else {
                        log::info!("[maiLink] refusing an answer for tab {tab_id}: it doesn't fit the questions asked");
                        return json!({ "ok": false, "reason": "bad_request",
                            "detail": "the answers don't match the questions' options" });
                    };
                    if !app.mod_asks.deliver(&ask.id, json!({ "answers": answered })).await {
                        log::info!("[maiLink] AskUserQuestion for tab {tab_id}: the agent didn't take the answers, withdrawn");
                        return json!({ "ok": false, "reason": "inject_failed", "delivery": "agent",
                            "detail": "the agent didn't take the answers; nothing was applied" });
                    }
                    log::info!("[maiLink] AskUserQuestion answered (tab {tab_id}, {} question(s)) → the agent", answers.len());
                    return json!({ "ok": true, "delivery": "agent" });
                }
            }
            // Keystrokes: THIS question must be what is on screen, as the permission and trust
            // paths check: a question record can outlive its dialog (or belong to a dead session),
            // and the Down/Enter keys that answer it would pick a row in whatever else is open.
            let screen = live_screen_text(app, tab_id).unwrap_or_default();
            if !question_on_screen(&tool_input, &screen) {
                // A ticked question in the selector's header: it is open, but the selector has
                // moved past the first question, and keys walk from row 0 of the first.
                let started = screen.lines().any(|l| l.contains('☒') && l.contains("Submit"));
                log::info!("[maiLink] refusing an answer for tab {tab_id}: no question selector on screen (started in the terminal: {started})");
                return json!({ "ok": false, "reason": "stale",
                    "detail": if started {
                        "this question was partly answered in the terminal; finish it there"
                    } else {
                        "that question is no longer open in the terminal"
                    } });
            }
            // A SECOND attempt at the same ask is refused, and this is the important guard.
            // Navigation is relative and assumes the highlight starts at row 0, true only for
            // an untouched selector. After a failed attempt the highlight is wherever the
            // keystrokes left it, and it cannot be re-homed (the selector unbinds ↑/↓ while
            // the free-text row holds focus). A retry walks from an unknown origin, and the
            // row it lands on decides what the operator is recorded as having said.
            if !claim_question_inject(tab_id, &cur_id) {
                log::warn!("[maiLink] refusing a second injection into ask {cur_id} (tab {tab_id}): selector position is unknown after the first attempt");
                return json!({ "ok": false, "reason": "selector_dirty",
                    "detail": "this ask was already injected once; its selector position is now unknown, so send the answer as a message instead" });
            }
            let driven = match PtySelector::new(app, &pty) {
                Ok(mut term) => question_keys::drive_question_answers(&mut term, &tool_input, answers).await,
                Err(e) => Err(e),
            };
            if let Err(e) = driven {
                log::warn!("[maiLink] AskUserQuestion answer injection failed: {e}");
                return json!({ "ok": false, "reason": "inject_failed", "detail": e });
            }
            // Confirm the selector actually submitted before claiming success: the PostToolUse
            // hook clears pending_question when the ask resolves, so if it is still open after
            // a grace window the keystrokes didn't drive it to Submit.
            let mut submitted = false;
            for _ in 0..20 {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                if pending_question_for_tab(app, tab_id).is_none() {
                    submitted = true;
                    break;
                }
            }
            if submitted {
                let used_other = answers.iter().any(|a| a.other.as_deref().is_some_and(|t| !t.trim().is_empty()));
                log::info!("[maiLink] AskUserQuestion answered (tab {tab_id}, {} question(s){})",
                    answers.len(), if used_other { ", via the Other free-text row" } else { "" });
            } else {
                log::warn!("[maiLink] AskUserQuestion still open ~2s after inject — reporting inject_failed (tab {tab_id})");
                return json!({ "ok": false, "reason": "inject_failed",
                    "detail": "selector still open after injection" });
            }
        }
        // free-text fallback: treat choice as a plain message → paste + submit
        _ => {
            if let Some(c) = choice {
                if inject_text(app, &pty, c, true).await.is_err() {
                    return json!({ "ok": false, "reason": "inject_failed" });
                }
            }
        }
    }
    json!({ "ok": true })
}

/// POST /chats/{tabId}/respond — answer the tab's currently-open prompt. `prompt_id` is the
/// stale-guard: if it doesn't match the open prompt, we reject with `{ok:false,
/// reason:"stale"}` rather than inject the keystroke into whatever prompt is open NOW.
async fn post_respond(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
    Json(body): Json<RespondBody>,
) -> Result<Json<Value>, StatusCode> {
    // A paired phone only: answering a permission prompt is the human's approval of a tool call.
    authorize_human(&s, &headers)?;
    if !is_designated(&s.app, &tab_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    // Order matters and is the pre-extraction order: "no prompt open" wins over "no PTY".
    // The phone routinely taps a cached permission card whose tab has since lost its agent
    // (suspended workspace, exited session) — that must stay a graceful 200 `stale` body,
    // not a 409 the app has no branch for.
    if open_prompt(&s.app, &tab_id).is_none() {
        return Ok(Json(json!({ "ok": false, "reason": "stale" })));
    }
    // The tab must still have a PTY — kept here so the phone's HTTP contract still answers
    // 409 for that case rather than the shared function's `{ok:false}`.
    pty_for_tab(&s.app, &tab_id).ok_or(StatusCode::CONFLICT)?;
    Ok(Json(
        respond_as_human(
            &s.app,
            s.app_handle.as_ref(),
            &tab_id,
            body.prompt_id.as_deref(),
            body.choice.as_deref(),
            body.answers.as_deref(),
        )
        .await,
    ))
}

#[derive(serde::Deserialize)]
struct KeysBody {
    keys: Vec<String>,
}

/// At most this many keys per request. The phone sends one per press; the cap only bounds a
/// malformed or hostile body.
const MAX_KEYS_PER_REQUEST: usize = 16;

/// Which named keys a `/keys` body may carry: all of them known, none missing. `Err` means
/// nothing is sent, so a phone never delivers half a sequence.
fn validate_keys(keys: &[String]) -> Result<Vec<&str>, ()> {
    if keys.is_empty() || keys.len() > MAX_KEYS_PER_REQUEST {
        return Err(());
    }
    keys.iter()
        .map(|k| NAMED_KEYS.contains(&k.as_str()).then_some(k.as_str()).ok_or(()))
        .collect()
}

/// POST /chats/{tabId}/keys — press named keys in the tab's terminal (docs §4.1, v0.12). The
/// escape hatch for any screen maiTerm has not learned to read: a pre-session picker, a pager,
/// a dialog from a Claude release newer than this build. Works on an unregistered tab, since
/// those screens come before any session. `400` for an unknown, empty or oversized list, with
/// nothing sent; `409` when the tab has no terminal.
async fn post_keys(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
    Json(body): Json<KeysBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    if !is_designated(&s.app, &tab_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let keys = validate_keys(&body.keys).map_err(|_| StatusCode::BAD_REQUEST)?;
    let pty = pty_for_tab(&s.app, &tab_id).ok_or(StatusCode::CONFLICT)?;
    send_keys(&s.app, &pty, &keys)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    log::info!("[maiLink] keys {:?} → tab {tab_id}", keys);
    Ok(Json(json!({ "ok": true })))
}

/// POST /chats/{tabId}/interrupt — send Esc to the agent (the documented "human interrupts"
/// gesture).
async fn post_interrupt(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    if !is_designated(&s.app, &tab_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let pty = pty_for_tab(&s.app, &tab_id).ok_or(StatusCode::CONFLICT)?;
    crate::pty::write_pty(&s.app, &pty, b"\x1b").map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    // Claude Code does NOT fire its Stop hook on a user interrupt (ESC) — only on a normal turn
    // completion. Our whole chat-state machine is hook-driven, so after an interrupt the session
    // stays `Active` forever and the tab latches "Working" on the phone. We caused the interrupt,
    // so we authoritatively settle the tab's running sessions to `Stopped` (mirroring the Stop
    // hook): the next WS tick / REST poll then reports `idle`. Fixing the SOURCE — not emitting a
    // transient event — is what survives the phone's 2s REST-poll floor; an event would be
    // overwritten within a tick. If the ESC didn't actually land (agent keeps working), the next
    // real PreToolUse hook flips it back to `Active`, so a spurious idle self-heals.
    let settled = settle_tab_interrupt(&s.app, &tab_id);

    // Cancelling a running turn makes Claude Code RESTORE that turn's prompt into the composer so
    // a human can edit and resubmit it. Our injects are a bracketed paste APPENDED to whatever the
    // composer holds, so the next message from the phone lands on the restored text and the CR
    // submits both as ONE concatenated prompt (observed: "what's that show running?what's that
    // shell running?" as a single user turn). Clear the composer so a remote stop leaves it empty.
    //
    // Only when `settled` — i.e. we actually cancelled a running turn, which is exactly when the
    // restore happens. An already-idle tab is left alone, so a phone Stop can never wipe a draft
    // the desktop operator is typing at an idle prompt. (With a turn running, a draft could still
    // be lost — but today it would instead be merged into the next phone message and submitted,
    // which is worse.) Desktop-side ESC is deliberately untouched: the operator SEES the restored
    // text and can edit it; only a blind remote send has the merge problem.
    // Logged because `settled` is the whole gate, and when a merge is reported afterwards this
    // line is what says whether the gate was even reached. `registered` distinguishes the two
    // ways it can read false: a genuinely idle tab, versus a tab with no tracked session at all
    // (per-turn hooks only mutate an existing row, so an unregistered tab can never go Active and
    // can never settle). Without this, diagnosing a merge means guessing between them.
    log::info!(
        "[maiLink] interrupt {tab_id}: settled={settled} registered={}",
        tab_registered(&s.app, &tab_id)
    );
    let cleared = if settled {
        clear_composer_after_cancel(&s.app, &pty).await
    } else {
        false
    };
    Ok(Json(json!({ "ok": true, "settled": settled, "composerCleared": cleared })))
}

/// Send the composer clear once the cancel's repaint has landed and finished.
///
/// Two phases, both bounded. First wait for the ESC to actually produce output — that repaint IS
/// the restore, and clearing before it arrives is the bug this exists to fix. Then wait for the
/// output to stop, so the clear isn't swallowed mid-redraw. No output at all within the cap means
/// nothing was cancelled and nothing was restored, so we leave the composer alone rather than
/// wipe whatever is in it.
///
/// Returns whether the clear was sent, which the caller reports as `composerCleared` — without it
/// a merge report can't distinguish "we never cleared" from "we cleared and it didn't take".
async fn clear_composer_after_cancel(app: &Arc<AppState>, pty: &str) -> bool {
    let before = crate::pty::last_output_ms(app, pty);
    let start = std::time::Instant::now();
    let cap = std::time::Duration::from_millis(COMPOSER_SETTLE_CAP_MS);
    let poll = std::time::Duration::from_millis(COMPOSER_POLL_MS);

    let mut repainted = false;
    while start.elapsed() < cap {
        tokio::time::sleep(poll).await;
        if crate::pty::last_output_ms(app, pty) != before {
            repainted = true;
            break;
        }
    }
    if !repainted {
        log::info!("[maiLink] interrupt: no repaint after ESC — leaving the composer untouched");
        return false;
    }
    while start.elapsed() < cap {
        tokio::time::sleep(poll).await;
        let quiet_for = crate::pty::last_output_ms(app, pty)
            .map_or(u64::MAX, |last| now_ms().saturating_sub(last));
        if quiet_for >= COMPOSER_QUIET_MS {
            break;
        }
    }
    crate::pty::write_pty(app, pty, COMPOSER_CLEAR).is_ok()
}

/// Tail scanned for the pending input queue. Queue traffic sits near the end of the file, and an
/// entry older than this window has almost certainly been consumed already.
const QUEUE_SCAN_BYTES: u64 = 2 * 1024 * 1024;

/// Cursor-up. In Claude Code's chat input this recalls the input queue when one exists (falling
/// back to prompt history when it doesn't) — see `post_queue_cancel` for why that matters.
const QUEUE_RECALL: &[u8] = b"\x1b[A";
/// How long to wait for the recall to show up in the transcript as the queue emptying.
const QUEUE_RECALL_WAIT_MS: u64 = 2500;
const QUEUE_RECALL_POLL_MS: u64 = 150;

/// POST /chats/{tabId}/queue/cancel — pull back the message waiting in this tab's input queue,
/// before the agent gets to it.
///
/// **Only when EXACTLY ONE message is queued**, and that isn't caution — it's the contract.
/// Reading Claude Code 2.1.220: cursor-up in the chat input calls `popAllEditable`, which recalls
/// the WHOLE queue into the composer as one blob. There is a per-message variant
/// (`popEditableAt`, driven by a `queueEditIndex` the arrow keys move), but it's behind
/// `CLAUDE_CODE_KB_COHESION_FIXES`, which is unset by default. So with two messages queued, one
/// cursor-up recalls BOTH, and clearing the composer would silently destroy the one the user
/// didn't choose. With exactly one, "pop all" and "pop that one" are the same operation.
///
/// It also verifies rather than assumes. We do not depend on knowing which recall variant is
/// live, or on a keystroke landing: after the cursor-up we watch the transcript for the queue to
/// actually empty, and the composer is only cleared once it has. If the recall didn't happen the
/// composer is left untouched and the caller is told `cancelled:false` — never a false success,
/// and never a clear that could wipe something we didn't put there.
async fn post_queue_cancel(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    if !is_designated(&s.app, &tab_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    // Typing into a tab whose agent isn't there is the failure mode the wake work exists to
    // prevent; here there's nothing to cancel anyway, so refuse rather than wake.
    if !tab_registered(&s.app, &tab_id) {
        return Ok(Json(
            json!({ "ok": true, "cancelled": false, "reason": "not-registered" }),
        ));
    }
    let pty = pty_for_tab(&s.app, &tab_id).ok_or(StatusCode::CONFLICT)?;
    let Some((AgentRuntime::Claude, sid)) = resolved_session_for_tab(&s.app, &tab_id) else {
        return Ok(Json(
            json!({ "ok": true, "cancelled": false, "reason": "unsupported_runtime" }),
        ));
    };

    let queued = transcript::pending_queue(&sid, QUEUE_SCAN_BYTES);
    let text = match queued.len() {
        1 => queued[0].0.clone(),
        // Consumed between the phone rendering the affordance and the tap landing. Expected, not
        // an error — the message is already a real turn by now.
        0 => {
            return Ok(Json(
                json!({ "ok": true, "cancelled": false, "reason": "already-consumed" }),
            ))
        }
        n => {
            return Ok(Json(json!({ "ok": true, "cancelled": false,
                "reason": "multiple-queued", "queuedCount": n })))
        }
    };

    crate::pty::write_pty(&s.app, &pty, QUEUE_RECALL).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    // The recall is observable: emptying the queue writes a `popAll` op, which the replay reads.
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_millis(QUEUE_RECALL_WAIT_MS);
    let mut recalled = false;
    while std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(QUEUE_RECALL_POLL_MS)).await;
        if transcript::pending_queue(&sid, QUEUE_SCAN_BYTES).is_empty() {
            recalled = true;
            break;
        }
    }
    if !recalled {
        log::info!("[maiLink] queue cancel on {tab_id}: queue never emptied — composer untouched");
        return Ok(Json(
            json!({ "ok": true, "cancelled": false, "reason": "not-recalled" }),
        ));
    }

    // It's out of the queue and sitting in the composer now; clearing is what makes it cancelled
    // rather than merely deferred. Same settle-then-clear the interrupt uses, for the same reason.
    let cleared = clear_composer_after_cancel(&s.app, &pty).await;
    Ok(Json(
        json!({ "ok": true, "cancelled": true, "text": text, "composerCleared": cleared }),
    ))
}

/// A tab's background-shell roster (mailink/shells.rs), or empty when it has none / can't be
/// determined. Claude + LOCAL only: an SSH tab's background shells are the REMOTE host's
/// processes, invisible to the local process table, so their liveness can't be confirmed and a
/// Stop button couldn't signal them — a roster we can't stand behind is worse than none, so SSH
/// tabs report nothing (the phone renders no strip).
fn shell_roster(app: &AppState, tab_id: &str, exact: bool) -> Vec<shells::AgentShell> {
    let Some((AgentRuntime::Claude, sid)) = resolved_session_for_tab(app, tab_id) else {
        return Vec::new();
    };
    let Some(pty) = pty_for_tab(app, tab_id) else { return Vec::new() };
    if tab_is_ssh(app, tab_id) {
        return Vec::new();
    }
    shells::roster(&sid, crate::pty::manager::pty_child_pid_of(app, &pty), exact).unwrap_or_default()
}

/// A tab's delegation roster (mailink/subagents.rs), or empty when it has none.
///
/// Supported for Claude (`Agent`) and Antigravity (`invoke_subagent`), and — unlike `shell_roster`
/// — NOT local-only. A background shell is a remote PROCESS whose liveness the local process table
/// can't see, so an SSH tab reports none; a subagent's whole lifecycle is written into the parent
/// transcript, which the mirror shadows (mirror.rs). So an SSH tab gets correct start/finish here
/// and merely loses `lastLine`, whose sidecar stays on the remote host. There is no Stop button to
/// be wrong about.
fn subagent_roster(app: &AppState, tab_id: &str) -> Vec<subagents::Subagent> {
    let Some((rt, sid)) = resolved_session_for_tab(app, tab_id) else {
        return Vec::new();
    };
    if !matches!(rt, AgentRuntime::Claude | AgentRuntime::Gemini) {
        return Vec::new();
    }
    subagents::roster_for(rt, &sid).unwrap_or_default()
}

/// Whether the tab rides a live SSH/mosh session (its agent runs on another host).
fn tab_is_ssh(app: &AppState, tab_id: &str) -> bool {
    let tunnels = app.ssh_tunnels.read();
    tunnels.values().any(|t| t.tab_ids.contains(tab_id))
}

/// POST /chats/{tabId}/new — start a NEW conversation from this one.
///
/// A LIGHT clone: the source tab is a template for WHERE to run (SSH host + cwd) and nothing
/// else — the new tab gets a fresh agent session, not a copy of this one. Deliberately not the
/// duplicate path, which copies the session-id variable (right for reload/`/branch`, exactly
/// wrong here — the copy would re-render the same conversation instead of starting one).
///
/// The source is never touched and needn't be idle. Creation happens in the owning window (the
/// Svelte store owns tab state), so this emits and then waits for the new tab to appear, and
/// returns its id only once the phone can actually navigate to it.
async fn post_new_conversation(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    if !is_designated(&s.app, &tab_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    // Snapshot the owning pane's tabs so the newcomer can be identified by difference — the id is
    // minted by createTab in the frontend, so there's nothing to pass in.
    let before = sibling_tab_ids(&s.app, &tab_id);
    let h = s.app_handle.as_ref().ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    let _ = h.emit("mailink-new-conversation", json!({ "tabId": tab_id }));

    // Spawning involves a round trip through the store and a PTY create; poll briefly rather than
    // returning an id the phone would 404 on. Failure here is a timeout, not an error state — the
    // tab may still appear a moment later and the roster will pick it up via chats_changed.
    //
    // Existing in state is NOT the readiness condition: a tab record with no runtime isn't
    // designated, so GET /chats/{id} 404s on it. Wait for designated — the same predicate the
    // phone's first read will apply — so the id we hand back is addressable when it arrives.
    for _ in 0..NEW_TAB_WAIT_TICKS {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let new_id = sibling_tab_ids(&s.app, &tab_id)
            .into_iter()
            .find(|id| !before.contains(id));
        if let Some(new_id) = new_id {
            if is_designated(&s.app, &new_id) {
                return Ok(Json(json!({ "ok": true, "tabId": new_id })));
            }
        }
    }
    log::warn!("[maiLink] new conversation from {tab_id}: no new tab appeared within the wait window");
    Ok(Json(json!({ "ok": false, "reason": "timeout" })))
}

/// How long `post_new_conversation` waits for the frontend to mint the tab (ticks × 100 ms).
const NEW_TAB_WAIT_TICKS: u32 = 50;

/// Every tab id in the pane that owns `tab_id` (including it). Used to spot a newly created tab.
fn sibling_tab_ids(app: &AppState, tab_id: &str) -> Vec<String> {
    let data = app.app_data.read();
    for win in &data.windows {
        for ws in &win.workspaces {
            for pane in &ws.panes {
                if pane.tabs.iter().any(|t| t.id == tab_id) {
                    return pane.tabs.iter().map(|t| t.id.clone()).collect();
                }
            }
        }
    }
    Vec::new()
}

/// POST /chats/{tabId}/shells/{shellId}/stop — terminate one background shell.
///
/// IDEMPOTENT by design: a shell that has already exited (or was never live) returns `ok:true`
/// rather than 404. The phone's roster is up to ~2 s stale, so "stop something that just finished"
/// is the normal race, not a client error — and reporting failure would only invite a retry loop.
/// Signals the shell's own pid (SIGTERM, then SIGKILL if it lingers): a real signal to the process
/// rather than driving the TUI's `/bashes` picker blind. 404 only for an unknown/undesignated tab.
async fn post_shell_stop(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path((tab_id, shell_id)): Path<(String, String)>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    if !is_designated(&s.app, &tab_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    // Exact: this one signals a pid (see `shells::roster`).
    let target = shell_roster(&s.app, &tab_id, true)
        .into_iter()
        .find(|sh| sh.id == shell_id)
        .and_then(|sh| sh.pid);
    let Some(pid) = target else {
        // Unknown id, or known but no longer running — nothing to signal, and that IS the
        // requested end state.
        return Ok(Json(json!({ "ok": true, "stopped": false })));
    };
    let stopped = kill_pid(pid).await;
    Ok(Json(json!({ "ok": true, "stopped": stopped })))
}

/// SIGTERM a pid, escalating to SIGKILL if it's still there shortly after. Returns whether the
/// process is gone by the end. Unix-only signalling; a no-op elsewhere (background shells are a
/// unix construct here).
async fn kill_pid(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let alive = || {
            // signal 0 probes existence without delivering anything.
            unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
        };
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
        for _ in 0..10 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            if !alive() {
                return true;
            }
        }
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        !alive()
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// Ctrl+L — Claude Code's `chat:clearInput` binding (its Chat keymap is
/// `{escape:"chat:cancel", "ctrl+l":"chat:clearInput", "cmd+k":"chat:clearScreen"}`). A single
/// unambiguous keystroke, unlike the discoverable double-tap-escape, which is overloaded. A no-op
/// on an already-empty composer.
const COMPOSER_CLEAR: &[u8] = b"\x0c";

/// The composer clear has to land AFTER Claude Code has finished cancelling and repainted the
/// restored prompt — clear too early and it no-ops on a still-empty composer, the restore paints
/// afterwards, and the next remote message merges into it.
///
/// This was a fixed 150 ms delay, and in the field it lost the race: three phone sends, each
/// followed by Stop, concatenated into one prompt (`test message onetest message twotest message
/// three`) on a registered tab where `settled` was true and the clear had definitely fired. So
/// don't guess the interval — watch the PTY. Wait for the cancel to actually produce output, then
/// for that output to stop, then clear.
const COMPOSER_QUIET_MS: u64 = 250;
const COMPOSER_POLL_MS: u64 = 50;
const COMPOSER_SETTLE_CAP_MS: u64 = 3000;

/// Settle a tab's mid-turn agent sessions to `Stopped` after an interrupt, mirroring the Stop
/// hook's reset (state + tool + pending-question cleared). Only touches sessions that are actually
/// running (`Active` / `WaitingPermission`) so an already-idle tab is left alone. Returns true if
/// any session was transitioned — i.e. the interrupt settled a running turn.
fn settle_tab_interrupt(app: &AppState, tab_id: &str) -> bool {
    let mut sessions = app.agent_sessions.write();
    let mut changed = false;
    for sess in sessions.values_mut() {
        if sess.tab_id == tab_id
            && matches!(
                sess.state,
                AgentSessionState::Active | AgentSessionState::WaitingPermission
            )
        {
            sess.state = AgentSessionState::Stopped;
            sess.tool_name = None;
            sess.tool_detail = None;
            sess.pending_question = None;
            sess.pending_question_at = None;
            changed = true;
        }
    }
    changed
}

/// Max tab title accepted from the phone. Titles are one-line chat labels; a runaway string would
/// wreck the desktop tab strip. We normalize rather than reject on length: trim, then cap by CHAR
/// count (not bytes — never split a multibyte grapheme's code point).
const MAX_TAB_TITLE_CHARS: usize = 120;

/// Normalize a phone-supplied tab title: trim surrounding whitespace, then cap by CHAR count so a
/// runaway string can't wreck the desktop tab strip. Returns `None` for empty/whitespace-only
/// input (the caller rejects with 400 — an empty title is a client bug, not a way to clear it).
fn normalize_tab_title(raw: &str) -> Option<String> {
    let t: String = raw.trim().chars().take(MAX_TAB_TITLE_CHARS).collect();
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

#[derive(serde::Deserialize)]
struct RenameBody {
    title: String,
}

/// POST /chats/{tabId}/rename — set the tab's title from the phone. Sets `custom_name` so the
/// chosen title pins against later OSC/agent title overrides (same semantics as a desktop rename),
/// persists it (survives resume/restart), and emits `mailink-tab-renamed` so every open desktop
/// window updates the live tab strip. The WS poller carries the new label to the phone as
/// `chats_changed` within one tick. Returns the normalized title actually stored.
async fn post_rename(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
    Json(body): Json<RenameBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    if !is_designated(&s.app, &tab_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let title = normalize_tab_title(&body.title).ok_or(StatusCode::BAD_REQUEST)?;
    if !set_tab_name(&s.app, &tab_id, &title) {
        return Err(StatusCode::NOT_FOUND);
    }
    // Reflect on every open desktop window's tab strip immediately (the frontend store owns its
    // own copy of tab.name and has no other signal that the backend changed it).
    if let Some(h) = &s.app_handle {
        let _ = h.emit("mailink-tab-renamed", json!({ "tabId": tab_id, "name": title }));
    }
    Ok(Json(json!({ "ok": true, "title": title })))
}

// ─── Auto-continue (v0.32, §13.6) ──────────────────────────────────────────────────────────

#[derive(serde::Deserialize)]
struct AutoContinueBody {
    on: bool,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopAfterBody {
    /// `null` (or absent) removes the line.
    #[serde(default)]
    task_id: Option<String>,
}

/// A refusal decided before anything crosses into a window: a status and `{error, reason}`.
type Refusal = (StatusCode, Json<Value>);

fn refusal(code: StatusCode, error: &str, reason: &str) -> Refusal {
    (code, Json(json!({ "error": error, "reason": reason })))
}

/// The window an auto-continue write for `tab_id` goes to, or why it doesn't go anywhere. The
/// window re-checks the tab when it acts (the engine's own `placeOf` gate), so this is the answer
/// the phone can be given without waiting on a webview that may be asleep. `stop_task`: the task
/// a stop line would sit under, which must be one of THIS tab's.
fn auto_continue_target(app: &AppState, tab_id: &str, stop_task: Option<&str>) -> Result<String, Refusal> {
    let meta = designated_tabs(app)
        .into_iter()
        .find(|t| t.tab_id == tab_id)
        .ok_or_else(|| refusal(StatusCode::NOT_FOUND, "unknown_tab", "That tab isn't on this desktop, or isn't available in maiLink."))?;
    if meta.strip_hidden {
        return Err(refusal(
            StatusCode::CONFLICT,
            "hidden_tab",
            "Auto-continue is for the tabs in the strip, not a Hive agent or a stack service.",
        ));
    }
    if meta.workspace_suspended {
        return Err(refusal(StatusCode::CONFLICT, "workspace_suspended", "That tab's workspace is suspended. Resume it first."));
    }
    if let Some(task) = stop_task {
        let mine = app
            .app_data
            .read()
            .windows
            .iter()
            .flat_map(|w| &w.workspaces)
            .filter(|ws| ws.id == meta.workspace_id)
            .flat_map(|ws| &ws.tasks)
            .any(|t| t.id == task && t.tab_id.as_deref() == Some(tab_id));
        if !mine {
            return Err(refusal(StatusCode::BAD_REQUEST, "not_this_tabs_task", "That task isn't one of this tab's."));
        }
    }
    Ok(meta.window_label)
}

/// `POST /chats/{tabId}/auto-continue {on}` — the panel's switch, from the phone. Crosses into
/// the window that holds the tab, which runs `autoContinueStore.setOn` exactly as the panel does:
/// switched on at an idle agent it starts the first task at once. Human-only like `/answer`:
/// with the switch on, maiTerm types tasks into the agent with the human's authority, and the
/// dev token is readable by every agent on this machine.
async fn post_auto_continue(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
    Json(body): Json<AutoContinueBody>,
) -> Response {
    if let Err(code) = authorize_human(&s, &headers) {
        return code.into_response();
    }
    let window = match auto_continue_target(&s.app, &tab_id, None) {
        Ok(w) => w,
        Err(r) => return r.into_response(),
    };
    let out = overlord_act(&s, &window, "autoContinue.set", json!({ "tabId": tab_id, "on": body.on })).await;
    log::info!(
        "[maiLink] auto-continue {} on {}: accepted={} confirmed={} reason={}",
        if body.on { "on" } else { "off" },
        tab_id.chars().take(8).collect::<String>(),
        out.0["accepted"],
        out.0["confirmed"],
        out.0["reason"]
    );
    out.into_response()
}

/// `POST /chats/{tabId}/stop-after {taskId}` — move the stop line under one of the tab's tasks,
/// or remove it with `null`. Through the window like the switch, so the engine and the panel
/// see it the moment it lands.
async fn post_stop_after(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
    Json(body): Json<StopAfterBody>,
) -> Response {
    if let Err(code) = authorize_human(&s, &headers) {
        return code.into_response();
    }
    let window = match auto_continue_target(&s.app, &tab_id, body.task_id.as_deref()) {
        Ok(w) => w,
        Err(r) => return r.into_response(),
    };
    let out = overlord_act(&s, &window, "autoContinue.stopAfter", json!({ "tabId": tab_id, "taskId": body.task_id })).await;
    log::info!(
        "[maiLink] stop line on {}: accepted={} confirmed={} reason={}",
        tab_id.chars().take(8).collect::<String>(),
        out.0["accepted"],
        out.0["confirmed"],
        out.0["reason"]
    );
    out.into_response()
}

#[derive(serde::Deserialize)]
struct ChatImageBody {
    /// The path exactly as the agent wrote it.
    path: String,
}

/// `POST /chats/{tabId}/image` (v0.18): an image an agent showed by its path (`![…](/Users/…png)`),
/// copied into the asset store for the phone to draw — `{ ok: true, asset: FileAsset }`, then
/// `GET /assets/{id}`. `{ ok: false, reason }` when refused (not in the agent's messages, not an
/// image, missing, too big), shown verbatim. mailink/inline_image.rs has the rules.
async fn post_chat_image(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
    Json(body): Json<ChatImageBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    match inline_image::fetch(&s.app, &tab_id, &body.path).await {
        Ok(asset) => Ok(Json(json!({ "ok": true, "asset": asset }))),
        Err(inline_image::Refusal::NotFound) => Err(StatusCode::NOT_FOUND),
        Err(inline_image::Refusal::Refused(reason)) => {
            log::info!("[maiLink] image for tab {} refused: {reason}", &tab_id[..8.min(tab_id.len())]);
            Ok(Json(json!({ "ok": false, "reason": reason })))
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScriptDecisionBody {
    /// The `scriptHash` of the card the human read. Required: the approval is for that text.
    script_hash: String,
}

/// `GET /requests` (v0.23): agent requests waiting for the human (src-tauri/src/agent_requests.rs,
/// docs/agent-requests.md), oldest first. In memory: the phone re-reads it on every inbox refresh.
async fn get_requests(State(s): State<ApiState>, headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    Ok(Json(requests_json(&s.app)))
}

/// Pending requests from tabs exposed to maiLink only (`is_designated`, the gate for the chat
/// list, the WS and the doorbell): an excluded tab's name and words never reach the phone. Its
/// requests are answered on the desktop.
fn requests_json(app: &AppState) -> Value {
    let tabs = designated_tabs(app);
    let pending: Vec<Value> = crate::agent_requests::list()
        .iter()
        .filter_map(|r| {
            let meta = tabs.iter().find(|t| t.tab_id == r.tab_id).filter(|_| r.status == "pending")?;
            let mut v = crate::agent_requests::wire(r);
            // v0.33: the asker's workspace's parent, read now (the request keeps its own name).
            put_parent(&mut v["asker"], &meta.parent_workspace);
            Some(v)
        })
        .collect();
    json!({ "requests": pending })
}

/// `POST /requests/{id}/approve` (v0.23): the human's approval, from the phone. Waits up to
/// `REQUEST_SETTLE_WAIT` for the desktop to carry it out, so the card can say what happened:
/// `{ok:true, status:"done"|"failed", detail}`, or `status:"approved"` if it is still running.
/// A restart answers at once (`detail` says maiTerm is restarting): the desktop goes away next.
async fn post_request_approve(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    authorize_human(&s, &headers)?;
    request_decision(&s, &id, true).await
}

/// `POST /requests/{id}/deny` (v0.23). The agent is told.
async fn post_request_deny(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    authorize_human(&s, &headers)?;
    request_decision(&s, &id, false).await
}

const REQUEST_SETTLE_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

async fn request_decision(s: &ApiState, id: &str, approve: bool) -> Result<Json<Value>, StatusCode> {
    let Some(app) = s.app_handle.as_ref() else { return Err(StatusCode::SERVICE_UNAVAILABLE) };
    // An excluded tab's request is never served, so the phone can't have its id; refuse it all
    // the same rather than lean on that.
    if crate::agent_requests::get(id).is_some_and(|r| !is_designated(&s.app, &r.tab_id)) {
        return Ok(Json(json!({ "ok": false, "reason": "not_pending", "detail": "It was already answered, or it no longer applies." })));
    }
    let Some(r) = crate::agent_requests::decide(app, id, approve, "phone") else {
        return Ok(Json(json!({ "ok": false, "reason": "not_pending", "detail": "It was already answered, or it no longer applies." })));
    };
    if !approve {
        return Ok(Json(json!({ "ok": true, "status": "denied", "detail": "Denied. The agent is told." })));
    }
    if r.kind == "restart" {
        return Ok(Json(json!({ "ok": true, "status": "approved", "detail": "maiTerm is restarting." })));
    }
    let deadline = std::time::Instant::now() + REQUEST_SETTLE_WAIT;
    while std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        if let Some(now) = crate::agent_requests::get(id).filter(|r| r.status != "approved") {
            return Ok(Json(json!({ "ok": true, "status": now.status, "detail": now.outcome })));
        }
    }
    Ok(Json(json!({ "ok": true, "status": "approved", "detail": "Approved. The desktop is still carrying it out." })))
}

/// `POST /chats/{tabId}/scripts/{id}/approve` (v0.15): the human read a watch script on the
/// phone's card and said yes. Synchronous, written in Rust like the desktop's approve.
async fn post_script_approve(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path((tab_id, follow_up_id)): Path<(String, String)>,
    Json(body): Json<ScriptDecisionBody>,
) -> Result<Json<Value>, StatusCode> {
    // A paired phone only: the dev token is readable by any local agent (`authorize_human`).
    authorize_human(&s, &headers)?;
    script_decision(&s, &tab_id, &follow_up_id, &body.script_hash, follow_ups::Decision::Approve)
}

/// `POST /chats/{tabId}/scripts/{id}/reject` (v0.15): decline the watch script, as the desktop's
/// Don't allow does. It will not run, and the agent is told, there and here.
async fn post_script_reject(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path((tab_id, follow_up_id)): Path<(String, String)>,
    Json(body): Json<ScriptDecisionBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize_human(&s, &headers)?;
    script_decision(&s, &tab_id, &follow_up_id, &body.script_hash, follow_ups::Decision::Reject)
}

/// `{ ok: true, scriptApprovals }` (the tab's waiting scripts now), or `{ ok: false, reason }`
/// when the card is stale — show `reason` verbatim and re-read. 404 for a tab the phone can't see.
fn script_decision(
    s: &ApiState,
    tab_id: &str,
    follow_up_id: &str,
    script_hash: &str,
    decision: follow_ups::Decision,
) -> Result<Json<Value>, StatusCode> {
    match follow_ups::decide(&s.app, tab_id, follow_up_id, script_hash, decision) {
        Ok(d) => {
            // The window's follow-ups store mirrors its tabs' lists: without this its card stays
            // up, and its next operation on the tab works from the old list.
            if let Some(h) = &s.app_handle {
                let _ = h.emit_to(
                    d.window_label.as_str(),
                    crate::watch::CHANGED_EVENT,
                    json!({ "workspace_id": d.workspace_id, "tab_id": tab_id, "follow_ups": d.follow_ups }),
                );
            }
            Ok(Json(json!({ "ok": true, "scriptApprovals": follow_ups::waiting_for_tab(&s.app, tab_id) })))
        }
        Err(follow_ups::Refusal::NotFound) => Err(StatusCode::NOT_FOUND),
        Err(follow_ups::Refusal::Stale(reason)) => Ok(Json(json!({ "ok": false, "reason": reason }))),
    }
}

/// Find the terminal tab `tab_id` across all windows and set its name + `custom_name`, persisting
/// eagerly (like the frontend `rename_tab` command). Returns false if the tab id isn't found.
fn set_tab_name(app: &AppState, tab_id: &str, name: &str) -> bool {
    let data_clone = {
        let mut data = app.app_data.write();
        let mut found = false;
        'outer: for win in &mut data.windows {
            for ws in &mut win.workspaces {
                for pane in &mut ws.panes {
                    if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.name = name.to_string();
                        tab.custom_name = true;
                        found = true;
                        break 'outer;
                    }
                }
            }
        }
        if !found {
            return false;
        }
        data.clone()
    };
    let _ = crate::state::save_state(&data_clone);
    true
}

/// POST /chats/{tabId}/resume-workspace — wake the SUSPENDED workspace that owns this tab so its
/// tabs come back live. Tab-scoped (not workspace-scoped) so the phone keeps addressing everything
/// by tabId; the server resolves tab → workspace. Suspension is a frontend-driven operation (the
/// PTY respawn + agent auto-resume lives in the Svelte store, which the backend can't do), so this
/// emits `mailink-resume-workspace` and the owning window's frontend runs `resumeWorkspace()` —
/// which respawns exactly the tabs that were live at suspend and re-inits their agents. After that
/// the tab is live on its own; the phone does NOT need a separate per-tab Initialize.
///
/// Returns `{ ok, resumed }`: `resumed=false` (200) when the workspace was already awake (nothing
/// to do — the phone can Initialize per-tab as usual); `resumed=true` when a resume was kicked off.
/// `404` if the tab isn't maiLink-available.
async fn post_resume_workspace(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    let meta = designated_tabs(&s.app)
        .into_iter()
        .find(|t| t.tab_id == tab_id)
        .ok_or(StatusCode::NOT_FOUND)?;
    if !meta.workspace_suspended {
        return Ok(Json(json!({ "ok": true, "resumed": false })));
    }
    // Workspace ids are app-unique (uuid), so a global emit reaches exactly one owning window; the
    // store's `resumeWorkspace` guards `!ws || !ws.suspended` → every other window no-ops.
    let h = s.app_handle.as_ref().ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    let _ = h.emit(
        "mailink-resume-workspace",
        json!({ "workspaceId": meta.workspace_id }),
    );
    Ok(Json(json!({
        "ok": true,
        "resumed": true,
        "workspaceId": meta.workspace_id,
    })))
}

/// POST /chats/{tabId}/mesh-init — bring the MESH workspace that owns this tab back to ready
/// (the phone's one-tap "Initialize all", typically after a maiTerm restart). Tab-scoped like
/// resume-workspace: the phone addresses by tabId, the server resolves tab → workspace.
///
/// The triage is frontend-owned — per member: an exited agent gets its auto-resume replayed,
/// while live or still-running/ssh members are left untouched (agents register automatically) —
/// so this emits `mailink-mesh-init` and the owning window's `agentMeshStore.initializeMesh()`
/// does the work headlessly. Progress is observable on the phone as members re-register:
/// chat_state flips dormant → active/idle.
///
/// Returns `{ ok, initiated }`: `initiated=false` (200, with `reason`) when the workspace isn't
/// a mesh (`"not-mesh"`) or is suspended (`"workspace-suspended"` — resume it first; mesh-init
/// needs live PTYs). `404` if the tab isn't maiLink-available.
async fn post_mesh_init(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    let meta = designated_tabs(&s.app)
        .into_iter()
        .find(|t| t.tab_id == tab_id)
        .ok_or(StatusCode::NOT_FOUND)?;
    if !meta.mesh {
        return Ok(Json(json!({ "ok": true, "initiated": false, "reason": "not-mesh" })));
    }
    if meta.workspace_suspended {
        return Ok(Json(
            json!({ "ok": true, "initiated": false, "reason": "workspace-suspended" }),
        ));
    }
    // Workspace ids are app-unique, so a global emit reaches exactly one owning window; the
    // store's `initializeMesh` guards `!ws?.bridge_all` → every other window no-ops.
    let h = s.app_handle.as_ref().ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    let _ = h.emit(
        "mailink-mesh-init",
        json!({ "workspaceId": meta.workspace_id }),
    );
    Ok(Json(json!({
        "ok": true,
        "initiated": true,
        "workspaceId": meta.workspace_id,
    })))
}

/// POST /chats/{tabId}/archive — archive a live tab (RECOVERABLE). The tab leaves the workspace's
/// live tabs into its `archived_tabs`; scrollback + restore context (cwd, ssh) are preserved and
/// it can be restored later. Archiving needs the frontend (serialize the live xterm buffer, kill
/// the PTY, reselect the active tab), so — like resume-workspace — this emits and the owning
/// window's `workspacesStore.archiveTab(...)` does the work. It drops from GET /chats and a
/// `chats_changed` follows on the next WS tick (≤1.5 s).
async fn post_archive(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    // Must be a currently-live maiLink tab (archive/close operate on GET /chats entries).
    if !designated_tabs(&s.app).iter().any(|t| t.tab_id == tab_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let h = s.app_handle.as_ref().ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    // tab ids are app-unique — the owning window resolves ws+pane and acts; others no-op.
    let _ = h.emit("mailink-archive-tab", json!({ "tabId": tab_id }));
    Ok(Json(json!({ "ok": true })))
}

/// POST /chats/{tabId}/close — end a tab permanently (DESTRUCTIVE, NOT recoverable). This is the
/// genuine-close path (desktop Cmd+W / × button): the PTY is killed, the tab is removed from
/// state, its scrollback is deleted, and any agent bridge on it is torn down — there is no
/// archive entry afterward. Frontend-driven for the same reasons as archive; emits
/// `mailink-close-tab`. The phone should confirm before calling this.
async fn post_close(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    if !designated_tabs(&s.app).iter().any(|t| t.tab_id == tab_id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let h = s.app_handle.as_ref().ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    let _ = h.emit("mailink-close-tab", json!({ "tabId": tab_id }));
    Ok(Json(json!({ "ok": true })))
}

/// POST /chats/{tabId}/restore — un-archive a tab back into its workspace (reverses archive). The
/// tab id here is an ARCHIVED tab (from GET /chats/archived), not a live one, so it's resolved
/// against `archived_tabs` rather than `designated_tabs`. Restoring respawns the PTY + replays
/// auto-resume (frontend), so this emits `mailink-restore-tab` with the resolved workspace id and
/// the owning window runs `workspacesStore.restoreArchivedTab(...)`. It reappears in GET /chats on
/// the next `chats_changed`.
async fn post_restore(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Path(tab_id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    let workspace_id = archived_workspace_of(&s.app, &tab_id).ok_or(StatusCode::NOT_FOUND)?;
    let h = s.app_handle.as_ref().ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    let _ = h.emit(
        "mailink-restore-tab",
        json!({ "workspaceId": workspace_id, "tabId": tab_id }),
    );
    Ok(Json(json!({ "ok": true, "workspaceId": workspace_id })))
}

/// GET /chats/archived — the flat list of archived tabs across every window/workspace (they're
/// NOT in GET /chats, which only lists live/designated tabs). `workspaceId` on each entry lets the
/// phone group by workspace client-side; the id is what POST /chats/{tabId}/restore takes.
async fn chats_archived(
    State(s): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    Ok(Json(json!(archived_chats(&s.app))))
}

#[derive(serde::Deserialize)]
struct PairBody {
    code: String,
    #[serde(default)]
    device_name: Option<String>,
    /// v0.38: the hardware model ("iPhone17,1") and OS ("iOS 27.2"), for Preferences.
    #[serde(default)]
    device_model: Option<String>,
    #[serde(default)]
    os_version: Option<String>,
}

/// The longest device name kept, in characters (a phone's, or one the human typed).
pub(crate) const DEVICE_NAME_MAX: usize = 60;
/// The longest `device_model` / `os_version` kept, in characters.
const DEVICE_FACT_MAX: usize = 40;

/// Blank → none; otherwise trimmed and cut to `max` characters.
pub(crate) fn clean_device_text(text: Option<String>, max: usize) -> Option<String> {
    let text = text?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.chars().take(max).collect::<String>().trim_end().to_string())
}

/// POST /pair — redeem a one-time pairing code (from the QR) → mint a per-device bearer
/// token, persist the device (token stored hashed), return the raw token ONCE.
async fn post_pair(
    State(s): State<ApiState>,
    Json(body): Json<PairBody>,
) -> Result<Json<Value>, StatusCode> {
    // validate + consume the code atomically
    let valid = {
        let mut codes = s.app.mailink_pairing_codes.write();
        match codes.remove(&body.code) {
            Some(expiry) => expiry > std::time::Instant::now(),
            None => false,
        }
    };
    if !valid {
        return Err(StatusCode::UNAUTHORIZED);
    }

    let token = gen_token(32);
    let device = MailinkDevice {
        id: uuid::Uuid::new_v4().to_string(),
        name: clean_device_text(body.device_name, DEVICE_NAME_MAX)
            .unwrap_or_else(|| "maiLink device".to_string()),
        token_hash: sha256_hex(token.as_bytes()),
        push_token: None,
        push_platform: None,
        push_env: None,
        push_cap: None,
        push_mute: Vec::new(),
        alert_name: None,
        device_model: clean_device_text(body.device_model, DEVICE_FACT_MAX),
        os_version: clean_device_text(body.os_version, DEVICE_FACT_MAX),
        name_set_on_desktop: false,
        created_at: now_ms() as i64,
        last_seen_at: now_ms() as i64,
    };
    let device_id = device.id.clone();
    let data_clone = {
        let mut data = s.app.app_data.write();
        data.preferences.mailink_devices.push(device);
        data.clone()
    };
    let _ = crate::state::save_state(&data_clone);
    log::info!("[maiLink] paired new device {device_id}");
    Ok(Json(json!({
        "device_id": device_id,
        "token": token,
        "server_name": s.server_name,
    })))
}

#[derive(serde::Deserialize)]
struct PushRegBody {
    token: String,
    platform: String,
    #[serde(default)]
    env: Option<String>,
    /// The per-device capability the phone minted from the shared relay's /push-capability
    /// (HMAC over platform:push_token). Required for the multi-tenant doorbell to ring it.
    #[serde(default)]
    cap: Option<String>,
    /// What the phone calls this desktop, for the alert's subtitle (§6.3). Sent only while the
    /// phone holds several pairings; absent or blank clears it.
    #[serde(default)]
    alert_name: Option<String>,
    /// v0.38: the phone's own name, model and OS, as on `/pair`, so a phone paired before it
    /// sent them refreshes its row. Absent leaves the stored value alone (unlike `alert_name`),
    /// and the name is taken only while the human hasn't renamed the device here.
    #[serde(default)]
    device_name: Option<String>,
    #[serde(default)]
    device_model: Option<String>,
    #[serde(default)]
    os_version: Option<String>,
}

/// Apply what a `/push-register` says about the device itself to its record.
fn apply_device_facts(
    d: &mut MailinkDevice,
    name: Option<String>,
    model: Option<String>,
    os: Option<String>,
) {
    if let Some(name) = clean_device_text(name, DEVICE_NAME_MAX) {
        if !d.name_set_on_desktop {
            d.name = name;
        }
    }
    if let Some(model) = clean_device_text(model, DEVICE_FACT_MAX) {
        d.device_model = Some(model);
    }
    if let Some(os) = clean_device_text(os, DEVICE_FACT_MAX) {
        d.os_version = Some(os);
    }
}

/// The longest `alert_name` kept, in characters: a subtitle, not a sentence.
const ALERT_NAME_MAX: usize = 40;

/// Blank → none; otherwise trimmed and cut to [`ALERT_NAME_MAX`] characters.
fn clean_alert_name(name: Option<String>) -> Option<String> {
    clean_device_text(name, ALERT_NAME_MAX)
}

/// POST /push-register — store the device's push token (APNs/FCM) + relay capability so the
/// doorbell can reach it. Must be called by a PAIRED device (not the dev token), since it
/// attaches to a device record.
async fn post_push_register(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<PushRegBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    let hash = sha256_hex(bearer_token(&headers).as_bytes());
    let data_clone = {
        let mut data = s.app.app_data.write();
        // A push token names one app install. When a phone re-pairs (a new device row) its old
        // row keeps the same token, and `ring_devices` rings every row, so the phone got every
        // ring twice. The newest registration owns the token; any other row holding it loses it.
        if data.preferences.mailink_devices.iter().any(|d| d.token_hash == hash) {
            for d in data.preferences.mailink_devices.iter_mut() {
                if d.token_hash != hash && d.push_token.as_deref() == Some(body.token.as_str()) {
                    log::info!("[maiLink] push token moved from device {:?} to its re-pairing", d.name);
                    d.push_token = None;
                    d.push_cap = None;
                }
            }
        }
        match data
            .preferences
            .mailink_devices
            .iter_mut()
            .find(|d| d.token_hash == hash)
        {
            Some(d) => {
                d.push_token = Some(body.token);
                d.push_platform = Some(body.platform);
                d.push_env = body.env;
                d.push_cap = body.cap;
                d.alert_name = clean_alert_name(body.alert_name);
                apply_device_facts(d, body.device_name, body.device_model, body.os_version);
                d.last_seen_at = now_ms() as i64;
            }
            // authed via the dev token (no device record) — push must target a paired device
            None => return Err(StatusCode::CONFLICT),
        }
        data.clone()
    };
    let _ = crate::state::save_state(&data_clone);
    Ok(Json(json!({ "ok": true })))
}

/// POST /unpair — the phone forgets this desktop (§6.3): drop the calling device's record, and
/// with it its push token, so this desktop stops ringing it and its bearer stops working. The
/// device is its bearer; the dev token has no record, so it gets 409 as `/push-register` does.
async fn post_unpair(
    State(s): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    let hash = sha256_hex(bearer_token(&headers).as_bytes());
    let data_clone = {
        let mut data = s.app.app_data.write();
        let devices = &mut data.preferences.mailink_devices;
        let Some(at) = devices.iter().position(|d| d.token_hash == hash) else {
            return Err(StatusCode::CONFLICT);
        };
        let gone = devices.remove(at);
        log::info!("[maiLink] device {} ({:?}) unpaired itself", gone.id, gone.name);
        data.clone()
    };
    let _ = crate::state::save_state(&data_clone);
    Ok(Json(json!({ "ok": true })))
}

/// The permission card's text when maiTerm cannot say which command the Approve button answers —
/// two agents asking at once (claude_code/gate.rs), or a request with no tool recorded.
/// **The phone matches this string EXACTLY** (maiLink 9a60619) and replaces it with a warning to
/// check the terminal before approving. Changing it silently turns that warning off; tell the
/// maiLink side, or move them to an explicit wire flag first.
const UNATTRIBUTED_PERMISSION_TEXT: &str = "Permission requested";

/// Every `kind` the doorbell can ring (docs §6.2). The phone shows one switch per entry, so a
/// kind belongs here only once something in this build actually rings it.
const DOORBELL_KINDS: &[&str] = &["permission", "question", "idle_done", "escalation", "account", "ask", "script", "request", "queue"];

fn push_prefs_json(muted: &[String]) -> Value {
    json!({ "kinds": DOORBELL_KINDS, "muted": muted })
}

/// Blank and repeated entries dropped, order kept. Unknown kinds are KEPT: a newer phone may mute
/// a kind this desktop doesn't ring yet, and rejecting it would make the two fight.
fn normalize_mutes(muted: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for m in muted {
        let m = m.trim().to_string();
        if !m.is_empty() && !out.contains(&m) {
            out.push(m);
        }
    }
    out
}

/// GET /push-prefs — which doorbell kinds this device has muted. The device is its bearer token;
/// the dev token has no device record, so it gets 409 exactly as `/push-register` does.
async fn get_push_prefs(
    State(s): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    let hash = sha256_hex(bearer_token(&headers).as_bytes());
    let data = s.app.app_data.read();
    match data.preferences.mailink_devices.iter().find(|d| d.token_hash == hash) {
        Some(d) => Ok(Json(push_prefs_json(&d.push_mute))),
        None => Err(StatusCode::CONFLICT),
    }
}

#[derive(serde::Deserialize)]
struct PushPrefsBody {
    muted: Vec<String>,
}

/// POST /push-prefs — replace this device's muted kinds; answers what was stored.
async fn post_push_prefs(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<PushPrefsBody>,
) -> Result<Json<Value>, StatusCode> {
    authorize(&s, &headers)?;
    let hash = sha256_hex(bearer_token(&headers).as_bytes());
    let muted = normalize_mutes(body.muted);
    let data_clone = {
        let mut data = s.app.app_data.write();
        match data
            .preferences
            .mailink_devices
            .iter_mut()
            .find(|d| d.token_hash == hash)
        {
            Some(d) => d.push_mute = muted.clone(),
            None => return Err(StatusCode::CONFLICT),
        }
        data.clone()
    };
    let _ = crate::state::save_state(&data_clone);
    log::info!("[maiLink] push prefs: muted {:?}", muted);
    Ok(Json(push_prefs_json(&muted)))
}

#[derive(serde::Deserialize)]
struct WsQuery {
    token: Option<String>,
}

/// GET /mailink/v1/ws — upgrade to the live event stream. Auth via `Authorization: Bearer`
/// header (native clients) or `?token=` query (browsers can't set WS headers).
async fn ws_handler(
    State(s): State<ApiState>,
    headers: HeaderMap,
    Query(q): Query<WsQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let header_ok = token_valid(&s, bearer_token(&headers));
    let query_ok = q.token.as_deref().map(|t| token_valid(&s, t)).unwrap_or(false);
    if !header_ok && !query_ok {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    // The WS is the connection a phone holds open for hours, so it's the best liveness evidence
    // there is — and it doesn't go through `authorize`.
    let token = if header_ok { bearer_token(&headers) } else { q.token.as_deref().unwrap_or("") };
    touch_device(&s, token);
    let device = device_label(&s, token);
    ws.on_upgrade(move |socket| ws_event_loop(socket, s, device))
}

/// Which paired client a socket belongs to, for the liveness log lines: the device's name and
/// the first 8 of its id (two phones can share a name). Never the token.
fn device_label(s: &ApiState, token: &str) -> String {
    if token == s.dev_token {
        return "dev token".to_string();
    }
    let hash = sha256_hex(token.as_bytes());
    let data = s.app.app_data.read();
    data.preferences
        .mailink_devices
        .iter()
        .find(|d| d.token_hash == hash)
        .map(|d| format!("\"{}\" ({})", d.name, d.id.chars().take(8).collect::<String>()))
        .unwrap_or_else(|| "an unknown device".to_string())
}

/// Live event loop. v1 is an internal poller (~1.5s): it diffs the chat snapshot and pushes
/// `chat_state` on any state change, `attention` when a tab enters permission/idle, and
/// `chats_changed` when the roster changes. (A push-based variant driven directly off the
/// hook state machine is a later refinement — this gives the client the WS interface now.)
async fn ws_event_loop(mut socket: WebSocket, s: ApiState, device: String) {
    let opened = std::time::Instant::now();
    // Coverage: while this WS is alive, a phone is receiving events directly → suppress the
    // doorbell. The guard decrements on any exit path (return, error, close).
    s.app
        .mailink_ws_count
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let _coverage = WsCoverageGuard(s.app.clone());
    // And while someone is on the other end, their requests are answered at normal speed.
    let _awake = crate::util::awake::Awake::hold("maiLink: a phone is connected");

    let mut last: HashMap<String, String> = HashMap::new();
    // Per-tab last-seen title. A rename doesn't move `state`/`prompt` (the attn_key), so it needs
    // its own diff to trigger a `chats_changed` and re-fetch the label on the phone.
    let mut titles: HashMap<String, String> = HashMap::new();
    // Per-tab last-seen workspace-suspended flag. Suspending/resuming a workspace doesn't move any
    // tab's state either (its sessions were already dormant), so it too needs its own diff to fire
    // `chats_changed` → the phone re-GETs /chats and swaps Initialize ⇄ Resume-workspace.
    let mut suspended: HashMap<String, bool> = HashMap::new();
    // Per-tab last-seen mesh flag — enabling/disabling a Mesh Workspace from the desktop must
    // re-badge the phone's inbox group the same way (state/prompt don't move).
    let mut mesh: HashMap<String, bool> = HashMap::new();
    // The desktop mute flag (v0.31), diffed like `mesh`: muting moves nothing else.
    let mut muted: HashMap<String, bool> = HashMap::new();
    // v0.33 the workspace a tab's workspace is shown under, diffed like `mesh`.
    let mut parents: HashMap<String, Option<String>> = HashMap::new();
    // v0.32 auto-continue: the switch, the stop line and the note, as one key. The engine
    // switching itself off moves none of state/prompt either.
    let mut queue_keys: HashMap<String, String> = HashMap::new();
    // v0.13 `asks`: questions on a tab's tasks. Diffed like the other roster flags, not folded
    // into `attn_key` (that key is the doorbell's edge rule and splits positionally).
    let mut asks: HashMap<String, u64> = HashMap::new();
    // v0.15 `scriptsWaiting`: watch scripts waiting for approval. Same treatment as `asks`.
    let mut scripts: HashMap<String, u64> = HashMap::new();
    // v0.23: the agent-request revision this socket was last sent (0 = never, so the first tick
    // sends the baseline).
    let mut requests_rev: u64 = 0;
    // v0.25 `Chat.hive`: a worker's phase or a Hive's status moves no tab's state. Read before
    // the snapshot below, which already carries what this revision stands for.
    let mut hive_rev = crate::hive::phone::revision();
    // Per-tab last-seen registration flag. A tab registering (or losing its registration) changes
    // the re-initialize affordance without moving state/prompt, so it needs its own diff.
    let mut registered: HashMap<String, bool> = HashMap::new();
    // Per-tab last-seen running tool + its argument. This moves WITHIN a turn while `state` sits
    // at "active", so it is the one diff the attention key structurally cannot cover — see
    // `state_frame_needed`.
    let mut tools: HashMap<String, String> = HashMap::new();
    // §14: the served `account` per tab. A switch flips `stale` on tabs whose state did not move,
    // and the phone has no predicate to recompute it — so a change here owes a frame on its own.
    let mut account_keys: HashMap<String, String> = HashMap::new();
    // 0.24: the Hive worker prompts each tab's coordinator holds alone. Its timeout or a take-over
    // makes one the human's without moving state/prompt, and the open card must learn it.
    let mut hive_held: HashMap<String, Vec<String>> = HashMap::new();
    // Streaming state (mailink-protocol §12): per-tab last-window msg_ids + transcript mtime, so the
    // message ticker diffs cheaply and emits only newly-appended turns.
    let mut seen: HashMap<String, std::collections::HashSet<String>> = HashMap::new();
    let mut mtimes: HashMap<String, u64> = HashMap::new();
    // Per-tab task change key (board::tab_change_key) — the `tasks` WS event fires only when a
    // tab's maiTerm task rows actually changed. Baseline emission on connect is deliberate: the
    // phone gets every tab's tasks without opening threads, and a reconnect catches changes it
    // slept through.
    let mut task_keys: HashMap<String, u64> = HashMap::new();
    // Overlord mirror versions this socket has been sent, per window — empty means the first
    // tick is the baseline (mailink/overlord.rs::changed_frames).
    let mut overlord_versions: HashMap<String, u64> = HashMap::new();
    // §14.3 WS `accounts`: the last snapshot this socket was sent. None ⇒ send on the first tick,
    // so a phone never has to GET before the frames start meaning anything. Full replace.
    let mut accounts_sent: Option<String> = None;
    // Same discipline for the background-shell roster.
    let mut shell_keys: HashMap<String, u64> = HashMap::new();
    let mut subagent_stream = SubagentStream::default();
    // Asset batches already streamed, per tab, plus the manifest mtime that gates the whole pass.
    // Seeded with everything already sent, right here at connect: the snapshot the phone is about
    // to GET carries that history, and the streamer cannot baseline for itself (see
    // `stream_new_assets`). Seeding at the same instant as the snapshot is what makes "already
    // delivered" and "already shown" the same set.
    let mut asset_seen: HashMap<String, std::collections::HashSet<String>> = HashMap::new();
    let mut asset_rev: u64 = assets::revision();
    {
        // ONE parse for the whole roster. Asking per tab re-read and re-parsed the entire manifest
        // once per designated tab — ~386 of them here — which is the O(tabs x filesystem) shape
        // that produced the chat-list storm.
        let grouped = assets::by_tab();
        for t in designated_tabs(&s.app) {
            if let Some(records) = grouped.get(&t.tab_id) {
                asset_seen.insert(t.tab_id, batch_ids(records));
            }
        }
    }

    // initial snapshot: one chat_state per chat
    for c in build_chats(&s.app) {
        let tab = c["tabId"].as_str().unwrap_or_default().to_string();
        let key = attn_key(c["state"].as_str().unwrap_or_default(), c["prompt"].as_str());
        if socket.send(Message::Text(chat_state_event(&c).to_string().into())).await.is_err() {
            return;
        }
        titles.insert(tab.clone(), c["title"].as_str().unwrap_or_default().to_string());
        suspended.insert(tab.clone(), c["workspaceSuspended"].as_bool().unwrap_or(false));
        mesh.insert(tab.clone(), c["mesh"].as_bool().unwrap_or(false));
        muted.insert(tab.clone(), c["muted"].as_bool().unwrap_or(false));
        parents.insert(tab.clone(), c["parentWorkspaceId"].as_str().map(str::to_string));
        queue_keys.insert(tab.clone(), queue_key(&c));
        asks.insert(tab.clone(), c["asks"].as_u64().unwrap_or(0));
        scripts.insert(tab.clone(), c["scriptsWaiting"].as_u64().unwrap_or(0));
        registered.insert(tab.clone(), c["registered"].as_bool().unwrap_or(true));
        tools.insert(tab.clone(), tool_key(&c));
        last.insert(tab, key);
    }

    let mut ticker = tokio::time::interval(std::time::Duration::from_millis(1500));
    // A faster, mtime-gated ticker for per-turn message streaming: near-instant delivery without
    // paying the full chat rebuild (build_chats) at this cadence.
    let mut msg_ticker = tokio::time::interval(std::time::Duration::from_millis(400));
    // Delay, not Burst: the select below is `biased`, and a pass slower than 400 ms (cold
    // subagent parses right after a connect) left this ticker overdue every time round, so it
    // won every iteration and the chat ticker's state frames waited until passes sped up.
    msg_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // SSH transcript mirror keep-fresh: hook events drive most fetches, but a long assistant
    // turn appends JSONL with no hook until Stop — while a phone is actually watching, pull
    // the delta on a slow tick too. Which tabs a tick really fetches is `mirror::tick_due`'s to
    // say (an agent at rest: only now and then); non-SSH tabs are filtered out inside.
    let mut mirror_ticker = tokio::time::interval(std::time::Duration::from_secs(5));
    // Liveness. Everything else in this loop only writes when something CHANGES, so on a quiet
    // desktop a dead peer is never written to and never discovered — and even when there is a
    // write, a half-open TCP socket accepts it into the send buffer and only errors after the
    // retransmit timeout, minutes later. See WS_PING_INTERVAL for why that matters more here than
    // it looks.
    // First tick fires IMMEDIATELY (tokio's default, deliberately not reset here): the client is
    // provably awake at the instant it completes a handshake, so pinging now is the only moment a
    // pong is guaranteed to be answerable. Waiting an interval instead would mean the first ping
    // routinely lands in a suspended app — open maiLink, glance, pocket the phone — and "this
    // client has never ponged" would be a race with iOS rather than a fact about the client.
    //
    // The deadline is measured from the ping, never counted in ticks. tokio's default `Burst`
    // fires every overdue tick back to back after a stall, so a loop held up 30 s sent its ping
    // and then took the next tick a moment later as the deadline: a phone that answered at once
    // was closed as "never answered a ping" every 30–60 s (2026-10-08, 75 times in two hours,
    // reproduced with a client that pongs every ping).
    let mut ping_ticker = tokio::time::interval(WS_PING_INTERVAL);
    ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ping_sent: Option<std::time::Instant> = None;
    let mut answered_a_ping = false;
    let mut last_ping_tick = std::time::Instant::now();
    loop {
        tokio::select! {
            // Frames first: a pong already waiting must be read before a tick can judge it missing.
            biased;
            msg = socket.recv() => {
                match msg {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    // The phone is alive and its app is running. (A suspended app answers
                    // nothing — which is the point; see WS_PING_INTERVAL.)
                    Some(Ok(Message::Pong(_))) => {
                        ping_sent = None;
                        answered_a_ping = true;
                    }
                    // inbound client frames are ignored in v1 — the client uses REST for actions
                    Some(Ok(_)) => {}
                }
            }
            _ = ping_ticker.tick() => {
                // A tick this late means the loop itself was held up: every event this socket
                // owes the phone was held up with it.
                let gap = last_ping_tick.elapsed();
                last_ping_tick = std::time::Instant::now();
                if gap > WS_PING_INTERVAL + std::time::Duration::from_secs(5) {
                    log::warn!("[maiLink] ws: event loop for {device} stalled — ping tick {}s late", (gap - WS_PING_INTERVAL).as_secs());
                }
                if ping_sent.is_some_and(|t| t.elapsed() < WS_PING_INTERVAL) {
                    continue;
                }
                if ping_sent.is_some() {
                    // Closing is the SAFE direction either way: a phone that isn't answering
                    // isn't receiving events either, so it must go back to being reachable by
                    // doorbell. Both cases below close — only the diagnosis differs.
                    if answered_a_ping {
                        log::info!("[maiLink] ws: no pong within {}s from {device} (socket lived {}s) — treating the phone as gone", WS_PING_INTERVAL.as_secs(), opened.elapsed().as_secs());
                    } else {
                        // Never answered even the connect-time ping. Most likely a client that
                        // went away immediately; possibly one that doesn't implement pong. It is
                        // NOT treated as the latter: an earlier version disabled liveness
                        // detection on this evidence, which restored the very bug the heartbeat
                        // fixes — silently, and in the commonest usage pattern. Absence of a pong
                        // is not proof of a specific cause, and the branch that assumed one
                        // resolved the ambiguity by switching the check off. A reconnect loop is
                        // loud and self-announcing; phantom coverage is silent and eats
                        // notifications. Prefer the loud failure.
                        log::warn!("[maiLink] ws: {device} never answered a ping (not even at connect; socket lived {}s) — closing. If a client legitimately cannot pong, that is a client bug: RFC 6455 requires it and both maiLink transports answer at framework level.", opened.elapsed().as_secs());
                    }
                    break;
                }
                // Stamped BEFORE the send, so it is never later than this tick: stamped after,
                // the next on-time tick read a hair under the interval and waited another whole
                // one, and a dead phone took 40 s to notice.
                ping_sent = Some(std::time::Instant::now());
                if socket.send(Message::Ping(Default::default())).await.is_err() {
                    return;
                }
            }
            _ = msg_ticker.tick() => {
                if stream_new_messages(&mut socket, &s.app, &mut seen, &mut mtimes, &mut task_keys, &mut shell_keys, &mut subagent_stream).await.is_err() {
                    return;
                }
                if stream_new_assets(&mut socket, &s.app, &mut asset_seen, &mut asset_rev).await.is_err() {
                    return;
                }
            }
            _ = mirror_ticker.tick() => {
                let tabs: Vec<String> = designated_tabs(&s.app).into_iter().map(|t| t.tab_id).collect();
                mirror::refresh_tabs(&s.app, &tabs);
            }
            _ = ticker.tick() => {
                // v0.23 agent requests: the pending list, full replace, whenever it moved (a
                // baseline on the first tick), and `chats_changed` so the per-tab
                // `requestsWaiting` counts are re-read with it.
                let rev = crate::agent_requests::revision();
                if rev != requests_rev {
                    requests_rev = rev;
                    let mut frame = requests_json(&s.app);
                    frame["type"] = json!("requests");
                    frame["ts"] = json!(now_ms());
                    if socket.send(Message::Text(frame.to_string().into())).await.is_err() {
                        return;
                    }
                    if socket.send(Message::Text(json!({ "type": "chats_changed" }).to_string().into())).await.is_err() {
                        return;
                    }
                }
                let rev = crate::hive::phone::revision();
                if rev != hive_rev {
                    hive_rev = rev;
                    if socket.send(Message::Text(json!({ "type": "chats_changed" }).to_string().into())).await.is_err() {
                        return;
                    }
                }
                // Overlord mirror: any window whose published snapshot moved goes out inline,
                // full replace (docs §13). In-memory diff on a version stamp; nothing else.
                for frame in overlord::changed_frames(&s.app, &mut overlord_versions) {
                    if socket.send(Message::Text(frame.to_string().into())).await.is_err() {
                        return;
                    }
                }
                let snap = accounts::snapshot(&s.app);
                let snap_key = snap.to_string();
                if accounts_sent.as_deref() != Some(snap_key.as_str()) {
                    let frame = json!({ "type": "accounts", "accounts": snap, "ts": now_ms() });
                    if socket.send(Message::Text(frame.to_string().into())).await.is_err() {
                        return;
                    }
                    accounts_sent = Some(snap_key);
                }
                // Summaries, not full chats: this fires forever at 1.5s, and the full build's
                // scrollback + per-tab transcript reads were constant background lock pressure.
                // The rare transitioning tab is enriched below.
                let (chats, interrupted_tabs) = build_chat_summaries_with_interrupted(&s.app);
                let mut current_ids = std::collections::HashSet::new();
                let mut roster_changed = false;
                for c in &chats {
                    let tab = c["tabId"].as_str().unwrap_or_default().to_string();
                    let st = c["state"].as_str().unwrap_or_default().to_string();
                    let key = attn_key(&st, c["prompt"].as_str());
                    current_ids.insert(tab.clone());
                    let prev = last.get(&tab).cloned();
                    if prev.is_none() {
                        roster_changed = true;
                    }
                    // A rename of an already-known tab changes the label but not state/prompt —
                    // fire `chats_changed` so the inbox + open thread re-fetch the new title.
                    let title = c["title"].as_str().unwrap_or_default().to_string();
                    if prev.is_some() && titles.get(&tab).map(String::as_str) != Some(title.as_str()) {
                        roster_changed = true;
                    }
                    titles.insert(tab.clone(), title);
                    // Workspace suspend/resume flips this without touching state/prompt — diff it
                    // so the phone re-fetches and swaps the Initialize ⇄ Resume-workspace control.
                    let ws_susp = c["workspaceSuspended"].as_bool().unwrap_or(false);
                    if prev.is_some() && suspended.get(&tab) != Some(&ws_susp) {
                        roster_changed = true;
                    }
                    suspended.insert(tab.clone(), ws_susp);
                    // Same for the mesh flag (toggled from the desktop's mesh cockpit / workspace menu).
                    let ws_mesh = c["mesh"].as_bool().unwrap_or(false);
                    if prev.is_some() && mesh.get(&tab) != Some(&ws_mesh) {
                        roster_changed = true;
                    }
                    mesh.insert(tab.clone(), ws_mesh);
                    let is_muted = c["muted"].as_bool().unwrap_or(false);
                    if prev.is_some() && muted.get(&tab) != Some(&is_muted) {
                        roster_changed = true;
                    }
                    muted.insert(tab.clone(), is_muted);
                    let parent = c["parentWorkspaceId"].as_str().map(str::to_string);
                    if prev.is_some() && parents.get(&tab) != Some(&parent) {
                        roster_changed = true;
                    }
                    parents.insert(tab.clone(), parent);
                    let qk = queue_key(c);
                    if prev.is_some() && queue_keys.get(&tab) != Some(&qk) {
                        roster_changed = true;
                    }
                    queue_keys.insert(tab.clone(), qk);
                    // A question set on (or answered for) one of the tab's tasks. The agent may be
                    // mid-turn on other work, so neither state nor prompt moves: without this the
                    // inbox would not pin the chat until something else re-fetched the roster.
                    let n_asks = c["asks"].as_u64().unwrap_or(0);
                    if prev.is_some() && asks.get(&tab) != Some(&n_asks) {
                        roster_changed = true;
                    }
                    asks.insert(tab.clone(), n_asks);
                    // A watch script asked for (or approved, rejected, delivered) — same reason.
                    let n_scripts = c["scriptsWaiting"].as_u64().unwrap_or(0);
                    if prev.is_some() && scripts.get(&tab) != Some(&n_scripts) {
                        roster_changed = true;
                    }
                    scripts.insert(tab.clone(), n_scripts);
                    // Registration flips when an agent finally re-registers (or a restart drops
                    // its session entry) — the phone must re-render the re-initialize control.
                    let reg = c["registered"].as_bool().unwrap_or(true);
                    // Captured before the insert: the attention edge below needs to know whether
                    // this tab had a tracked session LAST tick, not this one.
                    let prev_reg = registered.get(&tab).copied().unwrap_or(false);
                    let reg_changed = prev.is_some() && registered.get(&tab) != Some(&reg);
                    if reg_changed {
                        roster_changed = true;
                    }
                    registered.insert(tab.clone(), reg);
                    // A first sighting is NOT a tool change: `prev.is_none()` already emits a
                    // frame, and treating an unseen tab as "changed" would only double it.
                    let tk = tool_key(c);
                    let tool_changed = prev.is_some() && tools.get(&tab) != Some(&tk);
                    tools.insert(tab.clone(), tk);
                    let ak = c["account"].to_string();
                    let account_changed = prev.is_some() && account_keys.get(&tab) != Some(&ak);
                    account_keys.insert(tab.clone(), ak);
                    let held = crate::hive::prompts::held_keys(&tab);
                    let (hold_changed, released) = match hive_held.insert(tab.clone(), held.clone()) {
                        Some(before) if prev.is_some() => hive_hold_edge(&tab, &before, &held),
                        _ => (false, false),
                    };
                    // `chats_changed` alone is a ROSTER signal — it says "re-GET /chats", which
                    // refreshes the inbox but not an already-open thread. Registration usually
                    // flips with the attention key UNCHANGED (the live-agent fallback already
                    // reported "active", and a registered session reports "active" too), so
                    // without the `|| reg_changed` arm an open thread got no frame at all and
                    // the "Running but not registered" banner survived the very init that fixed
                    // it, until the user backed out and re-opened the thread.
                    if state_frame_needed(prev.as_deref(), &key, reg_changed, tool_changed || account_changed || hold_changed) {
                        // Enrichment (lastActivityTs + meta) costs two transcript tail reads, and
                        // `build_chat_summaries` omits them precisely so they are paid only on real
                        // transitions. A tool change fires MANY times per turn, so paying it there
                        // would reintroduce the per-tab-per-tick load that was the chat-list storm.
                        //
                        // It is also unnecessary there: enrichment exists because a tab can
                        // transition after a long quiet spell, where stamping `now` would be a
                        // lie. A tab that just STARTED a tool is active this instant, so the
                        // frame's own `now` is the honest answer — and `meta` is the contract's
                        // one merge-only-when-present field, so omitting it strands nothing.
                        // An account change enriches too (§14): the summary has no lastActivityTs,
                        // so an unenriched frame stamps `now`, and one switch would float every chat
                        // it flipped to the top of the inbox as "just now". Rare — switches and ssh
                        // edges, not tool cadence — so the two tail reads do not recur.
                        let ev = if prev.as_deref() != Some(key.as_str()) || reg_changed || account_changed {
                            enriched_chat_state_event(&s.app, c)
                        } else {
                            chat_state_event(c)
                        };
                        if socket.send(Message::Text(ev.to_string().into())).await.is_err() {
                            return;
                        }
                        // Same edge rule the push doorbell uses — see `rings_attention`. A tab
                        // that merely APPEARS in the roster already idle, or whose session row is
                        // being created for the first time, must not announce "finished".
                        // A held Hive prompt that became the human's too: the attention frame's
                        // `prompt` is the card, now respondable, with no follow-up GET.
                        if released
                            || (rings_attention(prev.as_deref(), prev_reg, &key, c["registered"].as_bool().unwrap_or(true))
                                && !(st == "idle" && c["prompt"].is_null() && interrupted_tabs.contains(&tab)))
                        {
                            let ev = attention_event(&s.app, &tab, &st, c["title"].as_str().unwrap_or_default());
                            if socket.send(Message::Text(ev.to_string().into())).await.is_err() {
                                return;
                            }
                        }
                        last.insert(tab, key);
                    }
                }
                // drop tabs that disappeared from the designated set
                let removed: Vec<String> = last.keys().filter(|k| !current_ids.contains(*k)).cloned().collect();
                if !removed.is_empty() {
                    roster_changed = true;
                    for k in removed { last.remove(&k); titles.remove(&k); suspended.remove(&k); mesh.remove(&k); muted.remove(&k); parents.remove(&k); asks.remove(&k); scripts.remove(&k); registered.remove(&k); tools.remove(&k); account_keys.remove(&k); hive_held.remove(&k); }
                }
                if roster_changed {
                    let _ = socket.send(Message::Text(json!({ "type": "chats_changed" }).to_string().into())).await;
                }
            }
        }
    }
}

/// `chat_state_event` for a ticker SUMMARY row (build_chat_summaries): fills in the two fields
/// the summary deliberately omits — lastActivityTs and meta — for just this one transitioning
/// tab, so the per-tick cost of the heavy sources is paid only on actual state changes.
fn enriched_chat_state_event(app: &AppState, c: &Value) -> Value {
    let tab_id = c["tabId"].as_str().unwrap_or_default();
    let mut c = c.clone();
    c["lastActivityTs"] = json!(last_activity_ts(
        app,
        tab_id,
        scrollback_time_for(app, tab_id),
        now_ms(),
    ));
    if let Some(meta) = build_meta(app, tab_id) {
        c["meta"] = meta;
    }
    chat_state_event(&c)
}

/// Whether the roster ticker owes a tab a `chat_state` frame this tick (unit-tested; the ticker
/// wires the real diffs).
///
/// The attention key is the usual trigger, but two things flip independently of it. Registration:
/// the live-agent fallback already reports "active", and a tab that registers reports "active"
/// too, so a key-only test emitted nothing on the one transition the phone's banner is bound to.
/// And the running tool, which moves WITHIN a turn — an agent grinding through Read/Bash/Edit
/// never leaves `active`, so a key-only test would emit one frame when the turn began and freeze
/// the status line on whichever tool happened to be running then, for the whole turn.
///
/// `attn_key` deliberately does NOT grow to cover either. It is also the doorbell's edge rule
/// (`is_attn` splits it on `|` and matches the halves), so widening it would both change what
/// counts as an attention transition and break that positional parse.
fn state_frame_needed(prev: Option<&str>, key: &str, reg_changed: bool, tool_changed: bool) -> bool {
    prev != Some(key) || reg_changed || tool_changed
}

/// A tab's held Hive prompts since last tick (protocol 0.24): whether they changed (a frame is
/// owed), and whether one is still open but no longer the coordinator's alone (its timeout, a
/// take-over, Ask me), which owes the open card an `attention` frame carrying it respondable.
fn hive_hold_edge(tab: &str, before: &[String], now: &[String]) -> (bool, bool) {
    (before != now, crate::hive::prompts::released(tab, before, now))
}

/// A `chat_state` frame.
///
/// **Every field here is ALWAYS present, `meta` excepted.** That is a contract, not an accident:
/// the client MERGES these frames over rows built by `build_chats`, so it cannot distinguish a
/// field this producer omitted from a field this producer is claiming is empty. Omitting one
/// therefore either strands a stale value (the answered-ask pin, see `prompt` below) or clobbers
/// a good one (absent `registered` read as `true` would have hidden the re-initialize banner on
/// exactly the desktops that still needed it). Send a real `null`, never nothing.
///
/// `meta` is the single deliberate exception: `build_meta` returns None for a non-Claude tab or a
/// transcript it cannot resolve right now, and that is "unknown", not "no telemetry" — a
/// transient miss must not blank a live context gauge. Clients merge it only when present.
///
/// So: adding a field to `build_chats` that the phone RENDERS means adding it here too, or the
/// live path silently disagrees with the REST path. Two producers, one row.
fn chat_state_event(c: &Value) -> Value {
    // Carry the chat's REAL per-tab last-activity (build_chats computed it) as both `ts` and
    // `lastActivityTs`. The initial WS snapshot replays one chat_state per existing chat, so
    // stamping `now_ms()` here made every chat land at the same age and jump to "now" together —
    // the reported lockstep. On a genuine live transition this value ≈ now anyway.
    let ts = c.get("lastActivityTs").cloned().unwrap_or_else(|| json!(now_ms()));
    let mut ev = json!({
        "type": "chat_state",
        "tabId": c["tabId"],
        "state": c["state"],
        "runtime": c["runtime"],
        // The banner an unregistered chat renders lives INSIDE the thread, and `state` cannot
        // express registration (a live agent reads "active" whether or not it registered). This
        // is the only live signal an open thread gets, so the phone binds the banner to it and
        // the affordance disappears the moment the init it asked for actually lands.
        "registered": c.get("registered").cloned().unwrap_or_else(|| json!(true)),
        // Explicitly present, and explicitly `null` when there is no open prompt. This frame
        // FIRES on a prompt change — `attn_key` is state+prompt — so omitting the prompt half
        // told the phone "something moved" while withholding what moved. Answering an ask
        // (prompt question → null, state stays "active") emits exactly this frame, raises no
        // `attention` event (that only fires INTO attention) and no `chats_changed` (the roster
        // diff doesn't watch prompt), so nothing made the phone re-GET: the row kept its stale
        // prompt and the answered ask stayed pinned at the top of the inbox.
        "prompt": c.get("prompt").cloned().unwrap_or(Value::Null),
        // The live status line: the tool the agent is running and its primary argument. Explicit
        // `null` when nothing is running, for the same merge reason as `prompt` — a turn ENDING
        // has to clear the line, and an omitted field would leave the last tool of the last turn
        // pinned under an idle agent. maiTerm has tracked these on every PreToolUse since the
        // hooks went in; until now they were only ever emitted nested inside a permission card,
        // so a client reading them at top level was reading a field with no producer.
        "tool": c.get("tool").cloned().unwrap_or(Value::Null),
        "detail": c.get("detail").cloned().unwrap_or(Value::Null),
        "ts": ts.clone(),
        "lastActivityTs": ts,
    });
    // Carry the per-agent meta so the phone's context gauge steps live per turn (peer merges it
    // into the acting participant). Present only for Claude tabs with a resolvable transcript.
    if let Some(meta) = c.get("meta") {
        ev["meta"] = meta.clone();
    }
    // §14. Every producer of `c` sets it, so it is always here in practice — but carried only when
    // present rather than defaulted, because its default would be `null`, which on this wire is a
    // CLAIM ("known unmanaged"). An absent field makes the phone keep what it had; a fabricated
    // null would tell it the tab has no account.
    if let Some(account) = c.get("account") {
        ev["account"] = account.clone();
    }
    ev
}

/// A `message` WS frame for one appended transcript turn (mailink-protocol §12 streaming). Carries
/// the SAME msg_id/role/text/ts that GET returns for this turn (turns_for_session), so the phone's
/// dedup-by-msg_id collapses the streamed frame and the REST re-fetch into one entry.
fn message_event(tab_id: &str, turn: &Value) -> Value {
    let mut ev = json!({
        "type": "message",
        "tabId": tab_id,
        "role": turn.get("role"),
        "text": turn.get("text"),
        "msg_id": turn.get("msg_id"),
        "ts": turn.get("ts"),
    });
    // Typed turns (`peer_message`, …) must carry their tag on the LIVE path too: a streamed turn
    // that arrives untagged renders as a plain message and then silently changes shape when the
    // next GET returns the tagged version.
    for key in ["kind", "peer", "assets"] {
        if let Some(v) = turn.get(key) {
            ev[key] = v.clone();
        }
    }
    ev
}

/// Emit a `message` frame for any file batch the phone hasn't been sent yet.
///
/// Assets are synthesized turns, so they are invisible to the transcript-mtime path that streams
/// everything else — they need their own diff. Gated on the manifest's mtime so the common case
/// (nobody has sent a file) costs one stat per tick rather than a parse per designated tab; that
/// per-tab shape is what made the chat-list storm. A tab's first observation baselines silently:
/// the phone's GET already carried its history, and replaying it would duplicate every row.
async fn stream_new_assets(
    socket: &mut WebSocket,
    app: &AppState,
    seen: &mut HashMap<String, std::collections::HashSet<String>>,
    last_rev: &mut u64,
) -> Result<(), ()> {
    let rev = assets::revision();
    if rev == *last_rev {
        return Ok(());
    }
    *last_rev = rev;
    let grouped = assets::by_tab();
    for t in designated_tabs(app) {
        let Some(records) = grouped.get(&t.tab_id) else { continue };
        let turns = turns_from_records(records);
        if turns.is_empty() {
            continue;
        }
        let entry = seen.entry(t.tab_id.clone()).or_default();
        // NO first-observation baseline here, unlike the message streamer. That pass runs every
        // tick, so a tab is always baselined on a tick before its first new turn. This one runs
        // ONLY when the manifest changed — which is precisely the tick an asset was added — so
        // baselining on an empty set would swallow the first file ever sent to a tab, every
        // time. History is baselined once at connect instead (`asset_seen` is seeded there),
        // which is the moment the phone's own GET carried it.
        for turn in &turns {
            let Some(id) = turn.get("msg_id").and_then(|v| v.as_str()) else { continue };
            if !entry.insert(id.to_string()) {
                continue;
            }
            if socket
                .send(Message::Text(message_event(&t.tab_id, turn).to_string().into()))
                .await
                .is_err()
            {
                return Err(());
            }
        }
    }
    Ok(())
}

/// Stream newly-appended agent/tool turns for every designated tab as `message` frames. Never
/// streams the phone's OWN user turns (peer option iii: those are rendered optimistically on send
/// and stay in GET for the full-replace refresh) — only turns the phone can't already have. Cheap
/// when idle: an mtime gate skips tabs whose transcript hasn't changed. `seen` holds the last-window
/// msg_ids per tab; a tab's FIRST observation baselines silently (no history replay), then only ids
/// not previously seen are emitted. Returns Err if the socket died (caller exits the loop).
async fn stream_new_messages(
    socket: &mut WebSocket,
    app: &AppState,
    seen: &mut HashMap<String, std::collections::HashSet<String>>,
    mtimes: &mut HashMap<String, u64>,
    task_keys: &mut HashMap<String, u64>,
    shell_keys: &mut HashMap<String, u64>,
    subagent_stream: &mut SubagentStream,
) -> Result<(), ()> {
    // maiTerm task change keys for the whole roster, ONE pass under one read lock per tick
    // (per-tab it was O(tabs × tasks); see board::tab_change_keys). In-memory, no I/O.
    let keys = board::tab_change_keys(app);
    // Spent by tabs this connection has not parsed yet — see SUBAGENT_COLD_PARSES_PER_TICK.
    let mut cold_budget = SUBAGENT_COLD_PARSES_PER_TICK;
    for t in designated_tabs(app) {
        // maiTerm tasks — BEFORE the session gate and the transcript-mtime gate: a task is
        // edited on the board, by an agent over MCP, or from the phone, none of which touches
        // the transcript, and a tab with no live session can still own rows. Any runtime: the
        // task store is maiTerm's, not the agent's (docs/tasks.md).
        stream_tasks_if_changed(socket, app, &t.tab_id, keys.get(&t.tab_id).copied(), task_keys).await?;
        let Some((rt, sid)) = resolved_session_for_tab(app, &t.tab_id) else { continue };
        if rt == AgentRuntime::Claude {
            // Background shells: also outside the transcript-mtime gate — a shell EXITING appends
            // nothing to the transcript, and that transition is exactly what the strip must show.
            stream_shells_if_changed(socket, app, &t.tab_id, shell_keys).await?;
        }
        if matches!(rt, AgentRuntime::Claude | AgentRuntime::Gemini) {
            // Delegations: outside the mtime gate for the same reason, but only HALF of it is —
            // the roster's transcript parse is gated internally, while its progress lines come
            // from per-subagent sidecars the parent transcript never sees move.
            //
            // A live PTY decides only whether an UNSEEN tab is worth the first 32 MB parse: a tab
            // with no agent cannot start a delegation, so its roster holds nothing new, and an
            // opened thread gets it from `GET /chats/{id}` anyway. It deliberately does not gate
            // a tab already being streamed — see `stream_subagents_if_changed`, where losing that
            // distinction removed the stale settle from the one case it exists for.
            let has_pty = pty_for_tab(app, &t.tab_id).is_some();
            stream_subagents_if_changed(socket, &t.tab_id, rt, &sid, has_pty, subagent_stream, &mut cold_budget).await?;
        }
        // mtime gate: an unchanged transcript means no new turns, so skip the tail re-parse.
        if let Some(mt) = transcript::mtime_for(rt, &sid) {
            if mtimes.get(&t.tab_id) == Some(&mt) {
                continue;
            }
            mtimes.insert(t.tab_id.clone(), mt);
        }
        // Same call GET uses (limit 40, Marker) so streamed ids are byte-identical to the REST path.
        let Some(turns) = transcript::turns_for(rt, &sid, 40, transcript::ToolRender::Marker)
        else {
            continue;
        };
        let entry = seen.entry(t.tab_id.clone()).or_default();
        let baseline = entry.is_empty();
        let mut window: std::collections::HashSet<String> = std::collections::HashSet::new();
        for turn in &turns {
            let Some(id) = turn.get("msg_id").and_then(|v| v.as_str()) else { continue };
            window.insert(id.to_string());
            if baseline || entry.contains(id) {
                continue;
            }
            // Skip the phone's own user turns; stream agent/tool/system content only.
            if turn.get("role").and_then(|v| v.as_str()) == Some("user") {
                continue;
            }
            if socket
                .send(Message::Text(message_event(&t.tab_id, turn).to_string().into()))
                .await
                .is_err()
            {
                return Err(());
            }
        }
        // Replace (not merge) → bounded to the window; the transcript only grows, so an id that
        // leaves the window never returns, making replacement safe against re-emitting.
        *entry = window;
    }
    Ok(())
}

/// Per-connection state for the `subagents` stream.
///
/// Two maps: `rosters` holds the last roster per tab (its presence is what marks a tab warm for
/// the cold-parse budget; the parse itself is memoized process-wide in `roster_from_transcript`),
/// while `keys` is the usual emitted-frame diff. Bundled so the message ticker's signature doesn't grow a sixth and
/// seventh loose `HashMap`.
#[derive(Default)]
struct SubagentStream {
    rosters: HashMap<String, Vec<subagents::Subagent>>,
    keys: HashMap<String, u64>,
}

/// How many tabs may pay a COLD transcript parse in one tick.
///
/// `SubagentStream` is per-connection, so on the first tick after every WS connect — and the
/// phone reconnects on each foreground — every tab is uncached and would parse in one go, inline
/// in the socket's `select!` arm, stalling pings and message frames behind it. Measured on this
/// machine's real transcripts: 0.10 s for 48 MB, 0.35 s for 220 MB (the commit that introduced
/// this assumed 26-48 MB; the largest here is 220 MB). Warming a few tabs per 400 ms tick keeps
/// any one tick short and still has a busy desktop fully warm within seconds — and the roster is
/// served complete by `GET /chats/{id}` meanwhile, which is what an opened thread actually reads.
const SUBAGENT_COLD_PARSES_PER_TICK: usize = 3;

/// Emit a `subagents` WS frame when the tab's delegation roster changed. Same full-array replace
/// + baseline-on-connect discipline as `shells`; `[]` clears the strip.
///
/// The change key folds in `lastLine` as well as status, so a running delegation re-emits as its
/// progress line moves — that IS the frame's job, and a status-only key would send one frame at
/// launch and one at completion, leaving the phone showing a five-minute-old sentence in between.
async fn stream_subagents_if_changed(
    socket: &mut WebSocket,
    tab_id: &str,
    rt: AgentRuntime,
    session_id: &str,
    has_live_pty: bool,
    st: &mut SubagentStream,
    cold_budget: &mut usize,
) -> Result<(), ()> {
    use std::hash::{Hash, Hasher};
    // Both deferrals apply ONLY to a tab this connection has never parsed. Tested by key
    // presence, not by a zero mtime: a tab whose transcript can't be resolved caches `(0, [])`
    // legitimately, and treating that as cold forever would burn the budget every tick.
    //
    // Once a tab is cached it is refreshed unconditionally, and the live-PTY condition must NOT
    // extend to that. The settle is a transition the parent transcript by definition never
    // announces, so a thread already open on the phone has no other source for it — and gating
    // the whole call left one reading "running 4m" with a timer climbing forever. `GET
    // /chats/{id}` computes it correctly but only when the thread is OPENED.
    //
    // Note `pty_for_tab` reads `tab_pty_map`, which is the TERMINAL's PTY: it survives the agent
    // process exiting and goes None on suspend/archive/unload. So it is not the "dead agent"
    // signal it might read as — which is the whole reason it can only be allowed to decide
    // whether an unseen tab is worth a first parse, never whether a known one keeps updating.
    if !st.rosters.contains_key(tab_id) {
        if !has_live_pty || *cold_budget == 0 {
            return Ok(());
        }
        *cold_budget -= 1;
    }
    let subagent_keys = &mut st.keys;
    // Asked every tick: `roster_from_transcript` is memoized process-wide and re-parses a moving
    // transcript at most every few seconds, so a value it served stale is replaced only if we ask
    // again. Gating on the mtime here kept that stale roster for good once the transcript went
    // quiet. The roster is then refreshed from the sidecars every tick, which is what keeps a
    // running delegation's progress line live while the parent transcript sits still.
    let roster = st.rosters.entry(tab_id.to_string()).or_default();
    let previous = std::mem::replace(roster, subagents::roster_from_transcript_for(rt, session_id).unwrap_or_default());
    subagents::refresh_progress_for(rt, roster, session_id);
    // A sidecar read that finds no line (the tail is one huge tool_result, say) leaves the fresh
    // copy's `last_line` empty; the line shown last tick for the same delegation still stands.
    for a in roster.iter_mut().filter(|a| a.last_line.is_none()) {
        if let Some(p) = previous.iter().find(|p| p.id == a.id && p.started_at == a.started_at) {
            a.last_line = p.last_line.clone();
            a.last_line_ts = p.last_line_ts;
        }
    }
    let roster = &*roster;
    let key = {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for a in roster {
            a.id.hash(&mut h);
            a.status.as_str().hash(&mut h);
            a.last_line.hash(&mut h);
            a.ended_at.hash(&mut h);
        }
        roster.len().hash(&mut h);
        h.finish()
    };
    if roster.is_empty() {
        if subagent_keys.remove(tab_id).is_none() {
            return Ok(());
        }
        let ev = json!({ "type": "subagents", "tabId": tab_id, "subagents": [], "ts": now_ms() });
        return socket.send(Message::Text(ev.to_string().into())).await.map_err(|_| ());
    }
    if subagent_keys.get(tab_id) == Some(&key) {
        return Ok(());
    }
    subagent_keys.insert(tab_id.to_string(), key);
    let ev = json!({
        "type": "subagents",
        "tabId": tab_id,
        "subagents": roster.iter().map(|s| s.to_json()).collect::<Vec<_>>(),
        "ts": now_ms(),
    });
    socket.send(Message::Text(ev.to_string().into())).await.map_err(|_| ())
}

/// Emit a `shells` WS frame when the tab's background-shell roster changed. Same full-array
/// replace + baseline-on-connect discipline as `tasks`; `[]` clears the strip. The change key
/// folds in each shell's status and pid, so a shell EXITING (which appends nothing to the
/// transcript) still fires — that transition is the whole point of the strip.
async fn stream_shells_if_changed(
    socket: &mut WebSocket,
    app: &AppState,
    tab_id: &str,
    shell_keys: &mut HashMap<String, u64>,
) -> Result<(), ()> {
    use std::hash::{Hash, Hasher};
    let roster = shell_roster(app, tab_id, false);
    let key = {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for sh in &roster {
            sh.id.hash(&mut h);
            sh.status.as_str().hash(&mut h);
            sh.pid.hash(&mut h);
            sh.tail.hash(&mut h);
        }
        roster.len().hash(&mut h);
        h.finish()
    };
    if roster.is_empty() {
        // Nothing to report: emit one clearing frame only if this tab previously had a roster.
        if shell_keys.remove(tab_id).is_none() {
            return Ok(());
        }
        let ev = json!({ "type": "shells", "tabId": tab_id, "shells": [], "ts": now_ms() });
        return socket.send(Message::Text(ev.to_string().into())).await.map_err(|_| ());
    }
    if shell_keys.get(tab_id) == Some(&key) {
        return Ok(());
    }
    shell_keys.insert(tab_id.to_string(), key);
    let ev = json!({
        "type": "shells",
        "tabId": tab_id,
        "shells": roster.iter().map(|s| s.to_json()).collect::<Vec<_>>(),
        "ts": now_ms(),
    });
    socket.send(Message::Text(ev.to_string().into())).await.map_err(|_| ())
}

/// Emit a `tasks` WS frame when the tab's Claude task board changed (mailink/tasks.rs).
/// Full-array replace semantics — boards are tiny, so no per-task diffing. A board that
/// disappears (session ended, tasks all deleted) emits one final empty array so the phone
/// clears its strip.
/// Emit the tab's maiTerm task rows when they changed since the last tick (full replace — a
/// tab's rows are few). `key` is this tab's entry from the tick's `board::tab_change_keys`;
/// `None` means the tab owns no rows: emit `[]` once if it used to, and nothing at all if it
/// never did, so a socket with 300 task-less tabs isn't sent 300 empty arrays on connect.
async fn stream_tasks_if_changed(
    socket: &mut WebSocket,
    app: &AppState,
    tab_id: &str,
    key: Option<u64>,
    task_keys: &mut HashMap<String, u64>,
) -> Result<(), ()> {
    let event = match key {
        Some(key) => {
            if task_keys.get(tab_id) == Some(&key) {
                return Ok(());
            }
            task_keys.insert(tab_id.to_string(), key);
            json!({
                "type": "tasks",
                "tabId": tab_id,
                "tasks": board::tasks_for_tab(app, tab_id),
                "ts": now_ms(),
            })
        }
        None => {
            if task_keys.remove(tab_id).is_none() {
                return Ok(());
            }
            json!({ "type": "tasks", "tabId": tab_id, "tasks": [], "ts": now_ms() })
        }
    };
    socket
        .send(Message::Text(event.to_string().into()))
        .await
        .map_err(|_| ())
}

/// Build an `attention` event for a tab, inlining the open prompt (delta 1) so the client can
/// render decision buttons on the live path without a follow-up GET.
fn attention_event(app: &AppState, tab_id: &str, state: &str, title: &str) -> Value {
    let detail = build_chat_detail(app, tab_id);
    let pp = detail.as_ref().and_then(|d| d.get("pendingPrompt"));
    // Prefer the actual pending prompt's kind: an open AskUserQuestion yields kind:"question" even
    // though its coincident state is "permission" (see build_chat_detail). Fall back to state.
    let (kind, what) = match pp.and_then(|p| p.get("kind")).and_then(|k| k.as_str()) {
        Some("question") => ("question", "Has a question"),
        Some("permission") => ("permission", "Needs your approval"),
        _ => match state {
            "permission" => ("permission", "Needs your approval"),
            "idle" => ("idle_done", "Finished"),
            _ => ("question", "Has a question"),
        },
    };
    // Real per-tab last-activity (from the detail we just built) so the phone can sort a chat that
    // enters attention consistently with the /chats list, rather than by request time.
    let ts = detail
        .as_ref()
        .and_then(|d| d.get("lastActivityTs").cloned())
        .unwrap_or_else(|| json!(now_ms()));
    let mut ev = json!({
        "type": "attention",
        "tabId": tab_id,
        "kind": kind,
        "summary": format!("{title}: {what}"),
        "ts": ts.clone(),
        "lastActivityTs": ts,
    });
    if let Some(p) = pp {
        ev["prompt"] = p.clone();
    }
    // v0.31: muted on the desktop (docs/mute.md). The doorbell rings no push for it
    // (`ring_devices`); the phone skips its in-app banner too. Only sent when true.
    if app.app_data.read().tab_muted(tab_id) {
        ev["muted"] = json!(true);
    }
    ev
}

// ─── helpers ────────────────────────────────────────────────────────────────────────────

/// Build the bracketed-paste payload for `text`, or `None` when `text` is empty.
/// Skipping an empty `\x1b[200~\x1b[201~` is load-bearing for Antigravity (`agy`), which treats a
/// zero-length bracketed paste as an implicit Cmd+V and pulls media off the host clipboard.
fn bracketed_paste_bytes(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() {
        return None;
    }
    Some(format!("\x1b[200~{text}\x1b[201~").into_bytes())
}

/// Inject text into a PTY: bracketed paste, then (if submit) a deferred CR — the same
/// convention as `agentPrompt.ts::bracketedPasteSubmit`, so a multi-line message stays one
/// prompt and submits cleanly into the agent's TUI. When `text` is empty, skip the bracketed
/// paste and (if `submit`) write only `\r` so runtimes like Antigravity (`agy`) do not treat an
/// empty paste as an implicit clipboard media paste.
pub(crate) async fn inject_text(
    app: &Arc<AppState>,
    pty_id: &str,
    text: &str,
    submit: bool,
) -> Result<(), String> {
    if let Some(paste) = bracketed_paste_bytes(text) {
        crate::pty::write_pty(app, pty_id, &paste)?;
        if submit {
            // settle delay so the TUI finishes absorbing the paste before the CR submits it
            let settle = 120 + (text.len() as u64 / 8).min(800);
            tokio::time::sleep(std::time::Duration::from_millis(settle)).await;
        }
    }
    if submit {
        crate::pty::write_pty(app, pty_id, b"\r")?;
    }
    Ok(())
}

/// How a prompt reached the agent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Delivered {
    /// Handed to the tab's maiterm-tab mod, which submitted it, and Claude ran it
    /// (claude_code/mod_inbox.rs).
    Agent,
    /// Handed to the tab's maiterm-tab mod, with no confirmation that Claude ran it: no report
    /// yet (a turn began first, or it was sent mid-turn), or one that can't say (`Unconfirmed`).
    /// Unknown, not delivered. It must not be typed — it may run, or have run — and the inbox
    /// settles it: a drop is typed then, and an unconfirmed one is put to the human.
    AgentPending,
    /// Typed into the terminal and submitted with a CR.
    Keys,
}

/// Hand a text prompt to this tab's agent: to its maiterm-tab mod when it takes it now
/// (`mod_inbox::takes_now`), else typed. Callers make their usual checks for typing first, and
/// may skip only the draft check when `draft_blocks_prompt` says the mod covers it — which is why
/// a tab with a mod is never typed into over a draft: not when the mod didn't take the prompt,
/// and not for a slash command, which must be typed.
pub(crate) async fn submit_prompt(
    app: &Arc<AppState>,
    tab_id: &str,
    pty_id: &str,
    text: &str,
) -> Result<Delivered, String> {
    use crate::claude_code::mod_inbox;
    if mod_inbox::offerable(text) && mod_inbox::takes_now(app, tab_id) {
        match app.mod_inbox.deliver(tab_id, text, mod_inbox::agent_between_turns(app, tab_id)).await {
            mod_inbox::Handover::Ran => {
                log::info!("[maiLink] prompt for tab {tab_id} → the agent ({} chars)", text.chars().count());
                return Ok(Delivered::Agent);
            }
            mod_inbox::Handover::Pending | mod_inbox::Handover::Unconfirmed => {
                log::info!("[maiLink] prompt for tab {tab_id} → the agent, not confirmed run ({} chars)", text.chars().count());
                return Ok(Delivered::AgentPending);
            }
            // Nothing was submitted, or nothing ran: typed below.
            mod_inbox::Handover::NotTaken | mod_inbox::Handover::Dropped => {}
        }
    }
    if app.mod_inbox.is_live(tab_id) && draft_hold::draft_in_box(app, tab_id) {
        return Err("the human has a draft in the agent's input box, and the prompt can't go around it".into());
    }
    inject_text(app, pty_id, text, true).await.map(|()| Delivered::Keys)
}

/// The human's draft in this tab's agent input box keeps a prompt out: there is one, and the
/// tab's mod won't take the prompt now to submit it around the draft (`submit_prompt`; mid-turn
/// it doesn't). `offerable`: the prompt may go to a mod at all (`mod_inbox::offerable`).
pub(crate) fn draft_blocks_prompt(app: &AppState, tab_id: &str, offerable: bool) -> bool {
    draft_hold::draft_in_box(app, tab_id) && !(offerable && crate::claude_code::mod_inbox::takes_now(app, tab_id))
}

/// Pause between image-path writes (and before the caption/submit) so the Claude Code TUI converts
/// each pasted path into an `[Image #N]` chip before the next path — or the CR — arrives. Mirrors
/// the desktop drag-drop path's 200ms inter-path delay, with a little headroom.
const IMAGE_SETTLE_MS: u64 = 220;

/// Type pre-staged image paths plus an optional caption into a Claude Code TUI, then submit once
/// for the whole batch. The paths must already exist on the host where claude RUNS (local temp
/// files, or remote-staged for SSH tabs — staging happens before any typing so a failed transfer
/// never leaves half a batch in the prompt). Mechanism (matches the desktop drag-drop/clipboard
/// path and CC's image-attach contract): type each BARE ABSOLUTE PATH — raw, NOT wrapped in
/// bracketed paste (wrapping defeats CC's path→image detection) — followed by a space, pausing
/// between images so the TUI attaches each before the next arrives. Then paste the caption via the
/// normal bracketed-paste path and submit with CR. CC reads the files at submit time; we leave the
/// temp files for the OS tmp reaper (small; deleting risks racing that read).
async fn inject_image_paths_and_text(
    app: &Arc<AppState>,
    pty_id: &str,
    paths: &[String],
    body: &MessageBody,
) -> Result<(), String> {
    inject_paths_then_text(app, pty_id, paths, &body.text, body.submit).await
}

/// Type file paths one at a time (each settles into its attachment chip before the next), then
/// the text. Shared by the phone's image send and the Loom composer's attachments.
async fn inject_paths_then_text(
    app: &Arc<AppState>,
    pty_id: &str,
    paths: &[String],
    text: &str,
    submit: bool,
) -> Result<(), String> {
    for (i, path) in paths.iter().enumerate() {
        if i > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(IMAGE_SETTLE_MS)).await;
        }
        let mut buf = path.clone().into_bytes();
        buf.push(b' '); // trailing space delimits the path from the next path / the caption
        crate::pty::write_pty(app, pty_id, &buf)?;
    }
    // Let the TUI finish attaching the final image before the caption + CR land.
    tokio::time::sleep(std::time::Duration::from_millis(IMAGE_SETTLE_MS)).await;
    // Caption may be empty — `inject_text` skips the bracketed paste when `text` is empty (an
    // empty `\x1b[200~\x1b[201~` triggers `agy`'s clipboard media paste) and submits `\r` directly.
    inject_text(app, pty_id, text, submit).await
}

/// The largest single file the Loom composer copies to an SSH tab's host.
const MAX_ATTACHMENT_BYTES: u64 = 50 * 1024 * 1024;

/// Runtimes whose TUI accepts staged absolute file/image paths typed ahead of the caption.
/// Claude Code and Antigravity (`agy`) both read typed image/file paths natively; Codex stays
/// refused until verified end to end.
fn supports_attachments(rt: Option<AgentRuntime>) -> bool {
    matches!(rt, Some(AgentRuntime::Claude | AgentRuntime::Gemini))
}

/// Whether the tab's terminal is in a live ssh/mosh session now, as the image send decides it
/// (`tab_is_ssh` asks only whether a bridge tunnel lists the tab).
fn tab_in_ssh_session(app: &Arc<AppState>, tab_id: &str) -> bool {
    pty_for_tab(app, tab_id)
        .and_then(|pty| crate::pty::get_pty_info(app, &pty).ok())
        .is_some_and(|i| i.foreground_command.is_some())
}

/// The bridge tunnel a tab rides, `(host_key, ssh_args)`.
fn tunnel_for_tab(app: &AppState, tab_id: &str) -> Option<(String, String)> {
    app.ssh_tunnels.read().values().find(|t| t.tab_ids.iter().any(|t| t == tab_id)).map(|t| (t.host_key.clone(), t.ssh_args.clone()))
}

/// The paths to type for a Loom composer's attachments: the local files as they are, or on an
/// SSH tab, copies staged on the remote host over the bridge (the phone's image route, for any
/// file). The remote copy keeps the file's name after a unique prefix, so the agent sees a
/// recognisable name and Claude/agy still sniff images by extension.
async fn stage_files_for_tab(app: &Arc<AppState>, tab_id: &str, pty: &str, files: &[String]) -> Result<Vec<String>, Value> {
    if !supports_attachments(runtime_for_tab(app, tab_id)) {
        return Err(json!({ "status": "unsupported", "reason": "unsupported_runtime",
            "detail": "This agent can't take attachments yet." }));
    }
    let safe_name = |path: &std::path::Path| -> String {
        // Only characters every shell and Claude's path detection take as they are.
        path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
            .chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect()
    };
    let is_ssh = crate::pty::get_pty_info(app, pty).map(|i| i.foreground_command.is_some()).unwrap_or(false);
    if !is_ssh {
        // A path is typed raw, and a space would end it early ("Screenshot … at 10.45.png"), so
        // such a file is attached through a temp copy with a plain name.
        return files.iter().map(|f| {
            if !f.chars().any(char::is_whitespace) {
                return Ok(f.clone());
            }
            let src = std::path::Path::new(f);
            let copy = std::env::temp_dir().join(format!("maiterm-loom-{}-{}", &uuid::Uuid::new_v4().to_string()[..8], safe_name(src)));
            std::fs::copy(src, &copy)
                .map(|_| copy.to_string_lossy().to_string())
                .map_err(|e| json!({ "status": "failed", "detail": format!("Couldn't read {}: {e}", src.display()) }))
        }).collect();
    }
    let tunnel = {
        let tunnels = app.ssh_tunnels.read();
        tunnels.values().find(|t| t.tab_ids.contains(&tab_id.to_string())).map(|t| (t.host_key.clone(), t.ssh_args.clone()))
    };
    let Some((host_key, ssh_args)) = tunnel else {
        return Err(json!({ "status": "unsupported", "reason": "unsupported_ssh",
            "detail": "Attachments to a remote tab need the maiTerm SSH bridge, which isn't connected for this tab." }));
    };
    let mut out = Vec::with_capacity(files.len());
    for f in files {
        let path = std::path::Path::new(f);
        let too_big = std::fs::metadata(path).map(|m| m.len() > MAX_ATTACHMENT_BYTES).unwrap_or(false);
        if too_big {
            return Err(json!({ "status": "failed", "detail": format!("{} is over 50 MB, too large to copy to the remote host.", path.display()) }));
        }
        let bytes = std::fs::read(path)
            .map_err(|e| json!({ "status": "failed", "detail": format!("Couldn't read {}: {e}", path.display()) }))?;
        let remote = format!("/tmp/maiterm-loom-{}-{}", &uuid::Uuid::new_v4().to_string()[..8], safe_name(path));
        push_bytes_remote(&host_key, &ssh_args, &bytes, &remote).await.map_err(|e| {
            log::warn!("[loom] staging {} on {host_key} failed: {e}", path.display());
            json!({ "status": "failed", "detail": "Couldn't copy the attachments to the remote host." })
        })?;
        out.push(remote);
    }
    Ok(out)
}

/// The text files the phone may attach (0.30), by the extension they are saved under.
const TEXT_ATTACHMENT_EXTS: &[&str] = &["log", "txt", "csv", "md"];

/// The temp-file extension for one attachment, or `None` when it is neither an image nor one of
/// [`TEXT_ATTACHMENT_EXTS`]. Claude Code sniffs images BY EXTENSION, so an unknown `image/*` mime
/// still defaults to a recognized one (as before 0.30). A text file keeps its own extension: the
/// mime picks it, or the name does when the phone reports a generic type (an Android `.log` is
/// often `application/octet-stream`). Anything else is refused rather than saved as a `.png`
/// Claude would try to read as a picture.
fn attachment_ext(mime: &str, name: Option<&str>) -> Option<&'static str> {
    let mime = mime.trim().to_ascii_lowercase();
    let mime = mime.split(';').next().unwrap_or("").trim();
    let named = name
        .and_then(|n| n.rsplit_once('.'))
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .and_then(|ext| TEXT_ATTACHMENT_EXTS.iter().copied().find(|e| *e == ext));
    match mime {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/webp" => Some("webp"),
        "image/gif" => Some("gif"),
        m if m.starts_with("image/") => Some("png"),
        "text/csv" => Some("csv"),
        "text/markdown" | "text/x-markdown" => Some("md"),
        "text/plain" => Some(named.unwrap_or("txt")),
        m if m.starts_with("text/") || m.is_empty() || m == "application/octet-stream" => named,
        _ => None,
    }
}

fn image_ext(img: &ImageInput) -> &'static str {
    attachment_ext(&img.mime, img.name.as_deref()).unwrap_or("png")
}

fn decode_image(data_base64: &str) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::STANDARD
        .decode(data_base64.as_bytes())
        .map_err(|e| format!("invalid image base64: {e}"))
}

/// Decode a base64 image and write it to a temp file whose extension Claude Code recognizes as an
/// image. Returns the absolute path. Sibling of commands::editor::save_clipboard_image; kept local
/// so the maiLink path has no UI-command dep.
fn save_image_temp(img: &ImageInput) -> Result<String, String> {
    let bytes = decode_image(&img.data)?;
    let path = std::env::temp_dir()
        .join(format!("maiterm-mailink-{}.{}", uuid::Uuid::new_v4(), image_ext(img)));
    std::fs::write(&path, &bytes).map_err(|e| format!("cannot write temp image: {e}"))?;
    log::info!("[maiLink] staged {} image bytes → {:?}", bytes.len(), path);
    Ok(path.to_string_lossy().to_string())
}

/// Stage a message's images in the SSH tab's REMOTE /tmp, returning the remote paths to type.
/// Bytes stream over `ssh … 'cat > path'` mux'd through the bridge tunnel's ControlMaster
/// socket — ssh (not scp) so the tunnel's recorded ssh_args apply verbatim (scp's -P port flag
/// diverges from ssh's -p). All-or-nothing: any failed transfer fails the batch before a single
/// path is typed. Fixed /tmp (not $TMPDIR) so the typed path is knowable without a round trip;
/// like local temps, the files are left to the remote's tmp reaper. Caveat: staging lands on the
/// tunnel host — if the user ssh'd onward to a third host, claude there can't see the files and
/// renders dead path chips (recoverable; same class of mismatch as the transcript mirror, which
/// simply finds no file).
async fn stage_images_remote(
    host_key: &str,
    ssh_args: &str,
    images: &[ImageInput],
) -> Result<Vec<String>, String> {
    let mut paths = Vec::with_capacity(images.len());
    for img in images {
        let bytes = decode_image(&img.data)?;
        let remote_path =
            format!("/tmp/maiterm-mailink-{}.{}", uuid::Uuid::new_v4(), image_ext(img));
        push_bytes_remote(host_key, ssh_args, &bytes, &remote_path).await?;
        log::info!(
            "[maiLink] staged {} image bytes → {}:{}",
            bytes.len(), host_key, remote_path
        );
        paths.push(remote_path);
    }
    Ok(paths)
}

/// The most an image copy to or from an ssh host may take before it is stopped and reported.
const REMOTE_COPY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);

/// Write `bytes` to `remote_path` on an SSH bridge host via `cat > path` with the bytes on
/// stdin. ~tens of ms over the mux socket; BatchMode direct fallback when the socket is dead.
/// pub(crate): the comms attachment staging (screenshots → SSH tabs) reuses it.
pub(crate) async fn push_bytes_remote(
    host_key: &str,
    ssh_args: &str,
    bytes: &[u8],
    remote_path: &str,
) -> Result<(), String> {
    let quoted = format!("'{}'", remote_path.replace('\'', "'\\''"));
    let cmd_args = crate::commands::ssh_tunnel::mux_argv(host_key, ssh_args, format!("cat > {quoted}"));

    // kill_on_drop: a timeout below drops the child, and without it the ssh (and the remote
    // `cat` it holds open) would keep running long after the caller was told it failed.
    let mut child = tokio::process::Command::new(crate::util::proc::program("ssh"))
        .args(&cmd_args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("ssh spawn failed: {e}"))?;

    let mut stdin = child.stdin.take().ok_or("no ssh stdin")?;
    use tokio::io::AsyncWriteExt;
    // The write is under the same cap as the wait: a host that stops reading would otherwise
    // block `write_all` for ever, before the timeout below ever started.
    let transfer = async move {
        stdin
            .write_all(bytes)
            .await
            .map_err(|e| format!("streaming image bytes failed: {e}"))?;
        drop(stdin); // EOF ends the remote `cat`
        child.wait_with_output().await.map_err(|e| format!("ssh wait failed: {e}"))
    };
    let output = tokio::time::timeout(REMOTE_COPY_DEADLINE, transfer)
        .await
        .map_err(|_| format!("image transfer to {host_key} timed out after {} s; the ssh was stopped", REMOTE_COPY_DEADLINE.as_secs()))??;

    if !output.status.success() {
        return Err(format!(
            "remote write failed (exit {:?}): {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}

/// Read `remote_path`'s bytes from an SSH bridge host via `cat < path` — the pull mirror
/// of push_bytes_remote, muxing over the same tunnel-owned CM socket. Used by the comms
/// integration to fetch an SSH-tab agent's screenshot before uploading it to the chat.
pub(crate) async fn fetch_bytes_remote(
    host_key: &str,
    ssh_args: &str,
    remote_path: &str,
) -> Result<Vec<u8>, String> {
    let quoted = format!("'{}'", remote_path.replace('\'', "'\\''"));
    let cmd_args = crate::commands::ssh_tunnel::mux_argv(host_key, ssh_args, format!("cat < {quoted}"));

    // kill_on_drop: on a timeout the `output()` future is dropped, and with it the child — which
    // without this flag kept running, an ssh per stuck read.
    let output = tokio::time::timeout(
        REMOTE_COPY_DEADLINE,
        tokio::process::Command::new(crate::util::proc::program("ssh"))
            .args(&cmd_args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| format!("remote read from {host_key} timed out after {} s; the ssh was stopped", REMOTE_COPY_DEADLINE.as_secs()))?
    .map_err(|e| format!("ssh spawn failed: {e}"))?;

    if !output.status.success() {
        return Err(format!(
            "remote read failed (exit {:?}): {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

/// How long one key may take to show on the selector's screen. Not a pause: each key waits for
/// the terminal's own signal that output reached the grid (`TerminalHandle::screen_seq`), and this
/// only turns a screen that never shows the key's result into a clear failure.
const KEY_SHOWN_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

/// A tab's PTY and grid, as `question_keys` drives them: keys go in through `write_pty`, the
/// screen is read off the live grid, and a repaint is the grid's change counter moving.
struct PtySelector<'a> {
    app: &'a Arc<AppState>,
    pty: String,
    seq: tokio::sync::watch::Receiver<u64>,
    deadline: tokio::time::Instant,
}

impl<'a> PtySelector<'a> {
    fn new(app: &'a Arc<AppState>, pty: &str) -> Result<Self, String> {
        let seq = app
            .terminal_registry
            .read()
            .get(pty)
            .map(|h| h.screen_seq.subscribe())
            .ok_or("the tab has no terminal")?;
        Ok(PtySelector { app, pty: pty.to_string(), seq, deadline: tokio::time::Instant::now() + KEY_SHOWN_DEADLINE })
    }
}

impl question_keys::SelectorTerm for PtySelector<'_> {
    fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.deadline = tokio::time::Instant::now() + KEY_SHOWN_DEADLINE;
        crate::pty::write_pty(self.app, &self.pty, bytes)
    }

    fn screen(&mut self) -> String {
        // Seen BEFORE reading: output that lands after the read moves the counter past it, so
        // `repainted` can't sleep through the change that matters.
        self.seq.borrow_and_update();
        let registry = self.app.terminal_registry.read();
        registry.get(&self.pty).map(|h| crate::terminal::render::screen_text(&h.term)).unwrap_or_default()
    }

    fn repainted(&mut self) -> impl std::future::Future<Output = Result<(), String>> + Send {
        async move {
            match tokio::time::timeout_at(self.deadline, self.seq.changed()).await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(_)) => Err("the terminal closed".to_string()),
                Err(_) => Err(format!("the screen never showed it within {} s", KEY_SHOWN_DEADLINE.as_secs())),
            }
        }
    }
}

/// Claim the one permitted keystroke injection into a given open ask. `true` for the first call
/// per (tab, prompt_id); `false` for every repeat.
///
/// One slot per tab, keyed by the ask's prompt_id, so a new ask replaces the old entry and the map
/// stays bounded by tab count. Deliberately NOT cleared on success: a resolved ask can't be
/// answered twice anyway, and clearing on failure is exactly the case that must stay refused.
fn claim_question_inject(tab_id: &str, prompt_id: &str) -> bool {
    static CLAIMED: std::sync::OnceLock<std::sync::Mutex<HashMap<String, String>>> =
        std::sync::OnceLock::new();
    let map = CLAIMED.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let Ok(mut m) = map.lock() else { return true }; // a poisoned lock must not block answering
    match m.get(tab_id) {
        Some(seen) if seen == prompt_id => false,
        _ => {
            m.insert(tab_id.to_string(), prompt_id.to_string());
            true
        }
    }
}

/// Shell, edit, permission, terminal, network and tool prompts. Variable
/// names and hosts leave only a stable fragment. Connector menus instead
/// identify the operation in the description of their Allow row.
const CODEX_APPROVAL_HEADERS: &[&str] = &[
    "Would you like to run the following command?",
    "Would you like to make the following edits?",
    "Would you like to grant these permissions?",
    "Would you like to send input to the existing terminal?",
    // `Would you like to send input to terminal {name}?` — the parameterized sibling of the
    // line above. Matching one and not the other is what made this a regression rather than a
    // gap: before the overlay gate, every approval was answerable.
    "Would you like to send input to terminal",
    // `Do you want to approve network access to "{host}"?`
    "Do you want to approve network access to",
    // `{tool} needs your approval.` — the tool name comes FIRST, so only the tail is stable.
    "needs your approval.",
];

/// Whether `tab_id`'s terminal is showing a Codex approval overlay RIGHT NOW.
///
/// Session state cannot answer this. Codex's `PermissionRequest` hook fires before the approval
/// flow has decided anything, so automatic review can settle a request without the human ever
/// seeing an overlay (review C7) — and a permission keystroke sent when nothing is open does not
/// vanish. It lands in the composer, or on whatever selector is there instead.
///
/// Reads the LIVE screen (`screen_text`), never scrollback: scrolling up must neither hide an
/// open overlay nor revive one that has already scrolled off. FAILS CLOSED — no PTY, no terminal
/// handle, or incomplete controls all read as "not open", because the cost of a false negative is
/// a card the human answers in the terminal instead, and the cost of a false positive is a stray
/// keystroke in a live agent.
///
/// Known limit: Codex fires no hook when a request is DENIED, and the overlay text lingers for a
/// redraw, so there is a brief window where this still reads true after a denial. The per-request
/// prompt id is what stops that window answering a LATER approval, and the overlay watcher /
/// turn-boundary clear closes the window itself.
pub(crate) fn codex_approval_overlay_open(app: &AppState, tab_id: &str) -> bool {
    codex_menu_for_tab(app, tab_id).is_some()
}

/// Whether Claude's workspace-trust dialog is open on this tab. For every automated path that
/// types into a tab (wake, mesh init, Overlord's re-bind): a bare Enter or a pasted command's CR
/// confirms the dialog's highlighted "No, exit", and Claude quits to the shell.
pub(crate) fn trust_dialog_open(app: &AppState, tab_id: &str) -> bool {
    trust_dialog_for_tab(app, tab_id).is_some()
}

/// Claude's workspace-trust dialog, when it is OPEN on this tab's screen (`mailink/trust.rs`).
/// Only a tab with no session can be sitting at it — the dialog comes before any session exists.
fn trust_dialog_for_tab(app: &AppState, tab_id: &str) -> Option<trust::TrustDialog> {
    let pty = pty_for_tab(app, tab_id)?;
    let registry = app.terminal_registry.read();
    let handle = registry.get(&pty)?;
    // The live screen, not the scrolled viewport: the question is what Claude is drawing, and
    // a human scrolled up a few lines must neither hide an open dialog nor revive a dead one.
    trust::parse(&crate::terminal::render::screen_text(&handle.term))
}

/// Claude/Antigravity tool-permission dialog, when it is open on this tab's screen, with the rows it
/// offers (`mailink/permission.rs`). Read from the live screen for the same reason as the trust
/// dialog: a human scrolled up must not hide it.
fn permission_dialog_for_tab(app: &AppState, tab_id: &str) -> Option<permission::PermissionDialog> {
    permission::parse(&live_screen_text(app, tab_id)?)
}

/// True when a full tool-permission dialog is currently parsed off `tab_id`'s live screen.
/// Used by `claude_code/server.rs`'s `watch_agy_permission` to surface `WaitingPermission` for
/// Antigravity (`agy`), which has no `PermissionRequest` hook.
pub(crate) fn permission_dialog_open_for_tab(app: &AppState, tab_id: &str) -> bool {
    permission_dialog_for_tab(app, tab_id).is_some()
}

/// What the agent's input box on this tab holds, read off the live screen with dimmed
/// placeholder text blanked (`mailink/input_box.rs`). `Unknown` when there is no terminal or no
/// box this recognises.
pub(crate) fn agent_input_box(app: &AppState, tab_id: &str) -> input_box::InputBox {
    let Some(pty) = pty_for_tab(app, tab_id) else { return input_box::InputBox::Unknown };
    let registry = app.terminal_registry.read();
    let Some(handle) = registry.get(&pty) else { return input_box::InputBox::Unknown };
    input_box::parse_screens(
        &crate::terminal::render::screen_text_undimmed(&handle.term),
        &crate::terminal::render::screen_text(&handle.term),
    )
}

/// The tab's live screen as text (not the scrolled viewport).
fn live_screen_text(app: &AppState, tab_id: &str) -> Option<String> {
    let pty = pty_for_tab(app, tab_id)?;
    let registry = app.terminal_registry.read();
    let handle = registry.get(&pty)?;
    Some(crate::terminal::render::screen_text(&handle.term))
}

/// Whether a Claude permission dialog is on this tab's screen now, readable rows or not.
fn claude_dialog_on_screen(app: &AppState, tab_id: &str) -> bool {
    live_screen_text(app, tab_id).is_some_and(|s| permission::dialog_open(&s))
}

/// Whether a Claude tab's screen proves no dialog of any kind is open: none ends the screen and
/// the agent's input box is drawn (a dialog replaces it). `false` whenever that can't be read,
/// so a dialog of a shape maiTerm doesn't know is never read as closed.
pub(crate) fn claude_screen_shows_no_dialog(app: &AppState, tab_id: &str) -> bool {
    let Some(screen) = live_screen_text(app, tab_id) else { return false };
    !permission::any_dialog_open(&screen)
        && !matches!(agent_input_box(app, tab_id), input_box::InputBox::Unknown)
}

/// True when `tab_id` has an active Codex session with at least one pending approval.
/// Gates every live-screen fallback check of `codex_approval_overlay_open` so the intentionally
/// broad `CODEX_APPROVAL_HEADERS` substrings can never fire on ordinary prose or an exited shell.
pub(crate) fn has_pending_codex_approval(app: &AppState, tab_id: &str) -> bool {
    let sessions = app.agent_sessions.read();
    sessions.values().any(|s| {
        s.tab_id == tab_id
            && s.runtime == AgentRuntime::Codex
            && !s.pending_approvals.is_empty()
    })
}

/// The prompt open on a tab, for everything that ANSWERS one or must not type over one (the
/// responder, `getTabPrompt`, the Loom's composer): `current_prompt`, corrected by the live
/// screen in both directions. Claude's hook is late (~6 s) and lingers until PostToolUse;
/// Codex's `PermissionRequest` fires before guardian decides and defers `WaitingPermission` to
/// the 250 ms overlay watcher. Checking the live screen on both `Some("permission")` and `None`
/// (gated on `!pending_approvals.is_empty()` for Codex so `CODEX_APPROVAL_HEADERS` never fires on
/// idle prose) keeps automated injectors from typing into a freshly drawn overlay and drops stale
/// prompts once the overlay closes.
fn open_prompt(app: &AppState, tab_id: &str) -> Option<(&'static str, String, AgentRuntime)> {
    let cur = current_prompt(app, tab_id);
    match cur {
        Some(("permission", _, AgentRuntime::Codex)) => {
            if codex_approval_overlay_open(app, tab_id) { cur } else { None }
        }
        Some(("permission", _, _)) => {
            if claude_dialog_on_screen(app, tab_id) { cur } else { None }
        }
        Some(_) => cur,
        // Live-screen fallback for the pre-poll window before `watch_codex_permission` flips
        // `WaitingPermission`: gated on a real pending approval (`PermissionRequest` always fires
        // before Codex draws the overlay) so ordinary screen text can never trigger a phantom card.
        None if has_pending_codex_approval(app, tab_id)
            && codex_approval_overlay_open(app, tab_id) =>
        {
            Some(("permission", permission_prompt_id(app, tab_id), AgentRuntime::Codex))
        }
        // Inventing a prompt the hooks haven't reported takes more than a footer: the rows must
        // read as a permission dialog's, so nothing else on screen is ever answered as one.
        None if matches!(runtime_for_tab(app, tab_id), Some(AgentRuntime::Claude | AgentRuntime::Gemini))
            && permission_dialog_for_tab(app, tab_id).is_some() =>
        {
            let rt = runtime_for_tab(app, tab_id).unwrap_or(AgentRuntime::Claude);
            Some(("permission", permission_prompt_id(app, tab_id), rt))
        }
        None => None,
    }
}

/// The options a Claude permission card offers: the rows on screen, or Yes/No when they can't
/// be read. Never a fixed three: that list is how "Yes, don't ask again" became a rejection.
fn claude_permission_options(app: &AppState, tab_id: &str) -> Vec<String> {
    permission_dialog_for_tab(app, tab_id)
        .map(|d| d.options)
        .unwrap_or_else(|| permission::FALLBACK_OPTIONS.iter().map(|s| s.to_string()).collect())
}

/// Keys the phone may send by name (`POST /chats/{tabId}/keys`). A fixed allowlist of real key
/// sequences, never a paste, so a pre-session screen (the trust dialog, a picker nobody has
/// taught maiTerm to read) can still be driven from the phone. No ctrl-c: `/interrupt` owns
/// stopping.
const NAMED_KEYS: &[&str] = &["up", "down", "left", "right", "enter", "esc", "tab", "space", "backspace"];

/// The bytes for one named key. Arrows follow the terminal's cursor-key mode (DECCKM): an
/// application in APP_CURSOR mode expects `ESC O x`, everything else `ESC [ x`.
fn key_bytes(name: &str, app_cursor: bool) -> Option<&'static [u8]> {
    let arrow = |normal: &'static [u8], app: &'static [u8]| if app_cursor { app } else { normal };
    Some(match name {
        "up" => arrow(b"\x1b[A", b"\x1bOA"),
        "down" => arrow(b"\x1b[B", b"\x1bOB"),
        "right" => arrow(b"\x1b[C", b"\x1bOC"),
        "left" => arrow(b"\x1b[D", b"\x1bOD"),
        "enter" => b"\r",
        "esc" => b"\x1b",
        "tab" => b"\t",
        "space" => b" ",
        "backspace" => b"\x7f",
        _ => return None,
    })
}

/// Write named keys to a PTY one at a time. The gap is not politeness: a lone ESC followed at
/// once by another key reads as Alt+that key, so "esc" then "down" written together is a
/// different keystroke from the two the caller asked for.
async fn send_keys(app: &Arc<AppState>, pty: &str, keys: &[&str]) -> Result<(), String> {
    for (i, name) in keys.iter().enumerate() {
        if i > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
        let app_cursor = app.terminal_registry.read().get(pty).is_some_and(|h| {
            h.term.mode().contains(alacritty_terminal::term::TermMode::APP_CURSOR)
        });
        let bytes = key_bytes(name, app_cursor).ok_or_else(|| format!("unknown key {name}"))?;
        crate::pty::write_pty(app, pty, bytes)?;
    }
    Ok(())
}

#[derive(Debug)]
struct CodexMenu(Vec<(String, char)>);

impl CodexMenu {
    fn labels(&self) -> Vec<&str> {
        self.0.iter().map(|(label, _)| label.as_str()).collect()
    }

    fn key(&self, choice: &str) -> Option<char> {
        let choice = choice.trim();
        // The phone echoes the label. Older callers sent semantic aliases and
        // 1/2/3 for once/session/deny, never the actual row numbers. In
        // particular, a remembered prefix (p) is NOT a session grant (a).
        match choice.to_ascii_lowercase().as_str() {
            "1" | "yes" | "approve" | "allow" => self.0.first().map(|r| r.1),
            "3" | "no" | "deny" | "cancel" => self.0.last().map(|r| r.1),
            "2" => self.0.iter().find(|r| r.1 == 'a').map(|r| r.1),
            _ => self.0.iter().find(|r| r.0 == choice).map(|r| r.1),
        }
    }
}

fn codex_menu_for_tab(app: &AppState, tab_id: &str) -> Option<CodexMenu> {
    parse_codex_menu(&live_screen_text(app, tab_id)?)
}

#[cfg(test)]
fn viewport_shows_codex_approval(text: &str) -> bool {
    parse_codex_menu(text).is_some()
}

/// Match the bottom-most menu, including its focused row and footer. A pending
/// PermissionRequest can still be in automatic review while tool output (even
/// this source file) is visible above the composer. Captured with Codex 0.177.3.
fn parse_codex_menu(text: &str) -> Option<CodexMenu> {
    // Retain line boundaries for the menu markers. Ignore whitespace within
    // labels and footers because a narrow pane can wrap even in mid-word.
    fn row(line: &str) -> Option<(usize, bool, &str)> {
        let line = line.trim_start();
        let selected = line.strip_prefix('›');
        let (number, label) = selected.unwrap_or(line).trim_start().split_once(". ")?;
        Some((number.parse().ok()?, selected.is_some(), label))
    }

    let lines: Vec<_> = text.lines().collect();
    let Some(start) = lines.iter().rposition(|l| matches!(row(l), Some((1, _, _)))) else {
        return None;
    };
    let mut options = Vec::<String>::new();
    let mut focused = 0;
    for &line in &lines[start..] {
        let part = if let Some((n, selected, label)) = row(line) {
            if n != options.len() + 1 {
                return None;
            }
            focused += usize::from(selected);
            options.push(String::new());
            label
        } else {
            line
        };
        let label = options.last_mut()?;
        if !label.is_empty() && !part.trim().is_empty() {
            label.push(' ');
        }
        label.push_str(part.trim());
    }
    if focused != 1 || !(2..=9).contains(&options.len()) {
        return None;
    }
    let compact = |s: &str| s.split_whitespace().collect::<String>();
    let first = compact(&options[0]);
    let last = compact(options.last()?);
    if first.starts_with("Allow") && last.ends_with("entertosubmit|esctocancel") {
        // MCP forms ignore y/a/n. A digit submits that row immediately,
        // regardless of which row is highlighted. Never follow it with Enter.
        if !(first.starts_with("AllowRunthetoolandcontinue")
            || first.starts_with("AllowAllowthisrequestandcontinue"))
        {
            return None;
        }
        let mut rows = vec![("Allow".to_string(), '1')];
        for (i, row) in options.iter().enumerate().skip(1) {
            let line = compact(row);
            let label = if i == options.len() - 1 {
                if line.starts_with("Cancel") {
                    "Cancel"
                } else if line.starts_with("Decline") {
                    "Decline"
                } else {
                    return None;
                }
            } else if line.starts_with("Allowforthissession") {
                "Allow for this session"
            } else if line.starts_with("Alwaysallow") {
                "Always allow"
            } else {
                continue;
            };
            rows.push((label.to_string(), char::from_digit((i + 1) as u32, 10)?));
        }
        return Some(CodexMenu(rows));
    }
    if !first.starts_with("Yes")
        || !first.ends_with("(y)")
        || !last.starts_with("No")
        || !last.ends_with("Pressentertoconfirmoresctocancel")
    {
        return None;
    }
    let above: String = lines[..start].iter().flat_map(|l| l.split_whitespace()).collect();
    if !CODEX_APPROVAL_HEADERS.iter().any(|h| above.contains(&compact(h))) {
        return None;
    }
    let mut rows = vec![("Yes".to_string(), 'y')];
    for row in &options[1..options.len() - 1] {
        // Expose the scope exactly as displayed. Only a visible shortcut can
        // authorize more than this one call.
        if let Some((label, shortcut)) = row.rsplit_once(" (") {
            if label.starts_with("Yes,") && matches!(shortcut, "a)" | "p)") {
                rows.push((label.to_string(), shortcut.chars().next()?));
            }
        }
    }
    rows.push(("No".to_string(), 'n'));
    Some(CodexMenu(rows))
}

/// The approval a Codex tab is currently gated on: prefers the oldest `announced` (on-screen)
/// approval so an earlier unannounced/auto-approved call still in flight cannot shadow the live
/// overlay, falling back to the newest pending entry during the pre-poll window before the
/// watcher marks it announced. `None` for Claude, which files no approvals here.
fn oldest_approval(app: &AppState, tab_id: &str) -> Option<crate::state::app_state::PendingApproval> {
    let sessions = app.agent_sessions.read();
    let announced = sessions
        .values()
        .filter(|s| s.tab_id == tab_id && s.runtime == AgentRuntime::Codex)
        .flat_map(|s| s.pending_approvals.iter().filter(|a| a.announced))
        .min_by_key(|a| a.seq)
        .cloned();
    announced.or_else(|| {
        sessions
            .values()
            .filter(|s| s.tab_id == tab_id && s.runtime == AgentRuntime::Codex)
            .filter_map(|s| s.pending_approvals.last().cloned())
            .max_by_key(|a| a.seq)
    })
}

/// Prompt id for a permission card. Per-REQUEST for Codex (`p_<tab>_<seq>`), so a card built for
/// an approval that has since been retired can never pass the stale-guard and answer a newer one;
/// Claude keeps the per-tab form, which is all its single-gate model needs.
fn permission_prompt_id(app: &AppState, tab_id: &str) -> String {
    match oldest_approval(app, tab_id) {
        Some(a) => format!("p_{tab_id}_{}", a.seq),
        // Claude: the dialog on screen names itself. Its hooks can't tell one dialog from the
        // next, so a per-tab id let the phone's answered-card guard hide the dialog stacked
        // under the one just answered (same id, no state change), leaving the agent blocked
        // with nothing on the phone. Per-tab only when the screen can't be read.
        None => match permission_dialog_for_tab(app, tab_id) {
            Some(d) => format!("p_{tab_id}_{}", d.digest),
            None => format!("p_{tab_id}"),
        },
    }
}

/// The prompt id of a trust dialog: `t_<tab>_<digest of the folder>`. The folder is in it
/// because it is the whole question. A per-tab id let a card reading "Trust /a?" answer a later
/// dialog for /b on the same tab (Esc at the desktop, `cd`, `claude` again): the id still
/// matched, and the phone trusted a folder its human never saw.
fn trust_prompt_id(tab_id: &str, path: &str) -> String {
    format!("t_{tab_id}_{}", &sha256_hex(path.as_bytes())[..12])
}

/// What prompt is open on a tab: `question`, `permission`, or `trust` — Claude's workspace-trust
/// dialog on a tab with no session. `trust` is internal: every surface shows it as a
/// `permission`, but it is answered with different keys and must never reach `permission_key`.
fn current_prompt(app: &AppState, tab_id: &str) -> Option<(&'static str, String, AgentRuntime)> {
    let states = session_states(app);
    let Some(s) = states.get(tab_id) else {
        let Some(rt) = runtime_for_tab(app, tab_id) else {
            return None;
        };
        if !matches!(rt, AgentRuntime::Claude | AgentRuntime::Gemini) {
            return None;
        }
        return trust_dialog_for_tab(app, tab_id)
            .map(|d| ("trust", trust_prompt_id(tab_id, &d.path), rt));
    };
    // AskUserQuestion first: it coincides with a permission_prompt state (see build_chat_detail),
    // but the open ask is the structured question — the stale-guard must agree with what was shown.
    // Read from the tab's current session (`open_question`), not whichever record
    // `session_states` ranked first, so the answer is the same on every poll.
    if open_question(app, tab_id).is_some() {
        Some(("question", question_prompt_id(app, tab_id), s.runtime))
    } else if map_state(s.state) == "permission" {
        Some(("permission", permission_prompt_id(app, tab_id), s.runtime))
    } else {
        None
    }
}

/// Per-ASK prompt id for an open AskUserQuestion: `q_<tab>_<asked_at>`. The capture timestamp
/// makes successive asks on one tab distinct, so a late `/respond` against an ask that is no
/// longer the open one can never pass the stale-guard and answer a newer question that opened
/// meanwhile. Opaque to the app — it just echoes it.
///
/// The guard does NOT depend on asks expiring, and must not be justified by a timer: whether an
/// unanswered ask auto-resolves at all is version- and setting-gated (`ask_deadline_ms` — never
/// before CC 2.1.198, a hard 60s in 2.1.198–2.1.199 only, opt-in and defaulting to NEVER from
/// 2.1.200). Superseding is enough on its own — the human answering in the TUI, or a second ask
/// opening, both move `asked_at` with no timer involved.
fn question_prompt_id(app: &AppState, tab_id: &str) -> String {
    let at = pending_question_at_for_tab(app, tab_id).unwrap_or(0);
    format!("q_{tab_id}_{at}")
}

/// Extract the `Authorization: Bearer <token>` value (empty string if absent).
fn bearer_token(headers: &HeaderMap) -> &str {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("")
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// True if `token` is the dev token OR a paired device's token (compared by hash).
fn token_valid(s: &ApiState, token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    if token == s.dev_token && !s.dev_token.is_empty() {
        return true;
    }
    let hash = sha256_hex(token.as_bytes());
    s.app
        .app_data
        .read()
        .preferences
        .mailink_devices
        .iter()
        .any(|d| d.token_hash == hash)
}

/// Bearer-token gate for authed endpoints. 401 unless the token is the dev token or a paired
/// device token.
fn authorize(s: &ApiState, headers: &HeaderMap) -> Result<(), StatusCode> {
    let token = bearer_token(headers);
    if token_valid(s, token) {
        touch_device(s, token);
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

/// The gate for endpoints that stand for the HUMAN's answer (an agent request, a watch script, a
/// permission or question prompt via `/respond`, a task blocker's answer or dismiss): a paired
/// device's token only. The dev token is refused because it sits in plain text in the maiLink
/// data dir and the API listens on every interface, so any agent on this machine could read it
/// and approve its own request, or answer another tab's permission prompt, with `curl` — the
/// bypass these answers exist to prevent (review of c11db1f3; Darryl locked `/respond` and task
/// answers the same way, 2026-10-10). A paired token is stored only as a hash here; the phone
/// holds it.
fn authorize_human(s: &ApiState, headers: &HeaderMap) -> Result<(), StatusCode> {
    authorize(s, headers)?;
    let token = bearer_token(headers);
    if !s.dev_token.is_empty() && token == s.dev_token {
        log::warn!("[maiLink] an approval endpoint was called with the dev token — refused (only a paired phone approves)");
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(())
}

/// How often a device's `last_seen_at` is allowed to cost a state write. The phone polls every
/// couple of seconds, so this is purely about not saving state on every request.
const LAST_SEEN_THROTTLE_MS: u64 = 5 * 60 * 1000;

/// Record that a paired device just made an authenticated request.
///
/// Until this existed, `last_seen_at` was written ONLY when a device paired or re-registered its
/// push token — so a phone that had been talking to the desktop all morning could show a
/// `last_seen_at` two days old, in Preferences and to anything else reading it. A field named
/// "last seen" that doesn't track being seen isn't a stale value, it's a wrong one: it reads as
/// "this device is gone" at exactly the moment the device is busiest.
///
/// No-op for the dev token, which has no device record.
fn touch_device(s: &ApiState, token: &str) {
    if token.is_empty() || token == s.dev_token {
        return;
    }
    let hash = sha256_hex(token.as_bytes());
    let now = now_ms() as i64;
    // Read first: the common case is "seen recently", which must not take the write lock or
    // rewrite state on a 2-second poll.
    {
        let data = s.app.app_data.read();
        match data.preferences.mailink_devices.iter().find(|d| d.token_hash == hash) {
            Some(d) if now - d.last_seen_at < LAST_SEEN_THROTTLE_MS as i64 => return,
            Some(_) => {}
            None => return,
        }
    }
    let data_clone = {
        let mut data = s.app.app_data.write();
        let Some(d) =
            data.preferences.mailink_devices.iter_mut().find(|d| d.token_hash == hash)
        else {
            return;
        };
        d.last_seen_at = now;
        data.clone()
    };
    let _ = crate::state::save_state(&data_clone);
}

/// Log every request maiLink turns away.
///
/// A rejected maiLink client was previously invisible: no request logging, and `authorize` returned
/// a bare 401. An expired or rotated device token therefore produced a phone stuck on "no
/// conversations" and a desktop log with nothing in it at all — the one failure shape you cannot
/// diagnose from the phone, and the one most likely to happen (tokens are the only thing that can
/// silently stop matching). Successful requests stay unlogged; the phone polls every couple of
/// seconds and would drown the log.
async fn log_rejections(
    State(s): State<ApiState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let who = describe_caller(&s, req.headers());
    let res = next.run(req).await;
    if res.status().as_u16() >= 400 {
        log::warn!("[maiLink] {} {} → {} ({})", method, path, res.status().as_u16(), who);
    }
    res
}

/// Who a request claims to be, safe to log: never the token itself, only a short hash prefix and
/// whether anything on this desktop matches it.
fn describe_caller(s: &ApiState, headers: &HeaderMap) -> String {
    let Some(raw) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) else {
        return "no Authorization header".to_string();
    };
    let Some(token) = raw.strip_prefix("Bearer ") else {
        return "Authorization header is not a Bearer token".to_string();
    };
    if token.is_empty() {
        return "empty bearer token".to_string();
    }
    if token == s.dev_token && !s.dev_token.is_empty() {
        return "dev token".to_string();
    }
    let hash = sha256_hex(token.as_bytes());
    let short = &hash[..8.min(hash.len())];
    let data = s.app.app_data.read();
    match data.preferences.mailink_devices.iter().find(|d| d.token_hash == hash) {
        Some(d) => format!("device \"{}\" (token {short}…)", d.name),
        // The actionable one: the phone holds a token this desktop has no record of, so the fix
        // is re-pairing, not restarting anything.
        None => format!(
            "token {short}… matches none of the {} paired device(s) — re-pair the phone",
            data.preferences.mailink_devices.len()
        ),
    }
}

/// Owned snapshot of a maiLink-native tab (taken under the app_data lock, then released).
struct TabMeta {
    tab_id: String,
    title: String,
    workspace: String,
    /// Owning workspace id — lets the phone resolve tab → workspace for the resume flow without
    /// having to model workspace ids itself (it resumes by tabId; the server does the lookup).
    workspace_id: String,
    /// Owning WINDOW label. Overlord is per window and every Overlord action is addressed
    /// `POST /overlord/{windowLabel}/…`, so without this a phone looking at an ordinary thread —
    /// no escalation naming it, no tasks — could not name the window and could not call
    /// `recover` or `fireRule` at all. Free here: `designated_tabs` already walks windows.
    window_label: String,
    /// Whether the owning workspace is suspended (PTYs killed, tabs restore-on-demand). A tab in a
    /// suspended workspace can't be Initialized per-tab — the workspace must be resumed first — so
    /// the phone shows a "Resume workspace" affordance instead of a dead-end Initialize button.
    workspace_suspended: bool,
    /// Whether the owning workspace is a Mesh Workspace (`Workspace.bridge_all`). The phone
    /// badges the workspace group and offers the mesh Initialize-all action on it.
    mesh: bool,
    /// The tab or its workspace is muted on the desktop (docs/mute.md, `AppData::tab_muted`).
    muted: bool,
    /// v0.32 (§13.6): the tab's auto-continue switch and stop line (`Tab.auto_continue`,
    /// `Tab.stop_after`).
    auto_continue: bool,
    stop_after: Option<String>,
    /// v0.33: the workspace this one is shown under in the sidebar, `(id, name)` (`shown_under`).
    parent_workspace: Option<(String, String)>,
    /// A Hive or stack-service tab (`Tab::is_strip_hidden`): never driven by auto-continue.
    strip_hidden: bool,
    runtime: AgentRuntime,
}

/// Enumerate the terminal tabs available to maiLink. Two modes, chosen by the
/// `mailink_expose_all` preference:
///   * expose-all (default): every *agent* tab (a runtime was ever detected) is available,
///     minus per-tab opt-outs (`Tab.mailink_excluded`). Runtime persists after the agent
///     process dies, so a downed agent stays reachable for maiLink auto-resume.
///   * designate-only: only tabs the user explicitly marks (`Tab.mailink_native` OR the
///     workspace-wide `Workspace.mailink_native`).
fn designated_tabs(app: &AppState) -> Vec<TabMeta> {
    let data = app.app_data.read();
    let expose_all = data.preferences.mailink_expose_all;
    let mut out = Vec::new();
    for win in &data.windows {
        for ws in &win.workspaces {
            let ws_native = ws.mailink_native;
            let parent = shown_under(win, ws).map(|p| (p.id.clone(), p.name.clone()));
            for pane in &ws.panes {
                for tab in &pane.tabs {
                    if !matches!(tab.tab_type, TabType::Terminal) {
                        continue;
                    }
                    let available = if expose_all {
                        tab.runtime.is_some() && !tab.mailink_excluded
                    } else {
                        tab.mailink_native || ws_native
                    };
                    if !available {
                        continue;
                    }
                    out.push(TabMeta {
                        tab_id: tab.id.clone(),
                        title: tab.name.clone(),
                        workspace: ws.name.clone(),
                        workspace_id: ws.id.clone(),
                        window_label: win.label.clone(),
                        workspace_suspended: ws.suspended,
                        mesh: ws.bridge_all,
                        muted: ws.muted || tab.muted,
                        auto_continue: tab.auto_continue,
                        stop_after: tab.stop_after.clone(),
                        parent_workspace: parent.clone(),
                        strip_hidden: tab.is_strip_hidden(),
                        runtime: tab.runtime.unwrap_or_default(),
                    });
                }
            }
        }
    }
    out
}

/// v0.33: the workspace `ws` is shown under in the sidebar (`Workspace.parent_id`, a Hive under
/// its project), when that id names another workspace still in the same window. A dangling id
/// shows at the top level, as in the sidebar. Nesting is one level: a parent that is itself
/// nested holds no children (the sidebar's `nestRows`). Moving a parent to another window and
/// back can leave such a chain, since a move keeps `parent_id`.
pub(crate) fn shown_under<'a>(
    win: &'a crate::state::workspace::WindowData,
    ws: &crate::state::workspace::Workspace,
) -> Option<&'a crate::state::workspace::Workspace> {
    let in_window = |id: &str| win.workspaces.iter().find(|w| w.id == id);
    let parent = in_window(ws.parent_id.as_deref()?).filter(|p| p.id != ws.id)?;
    match parent.parent_id.as_deref() {
        Some(grand) if in_window(grand).is_some() => None,
        _ => Some(parent),
    }
}

/// Add v0.33's `parentWorkspaceId` + `parentWorkspace` (the parent's name) to a wire object. A
/// top-level workspace gets neither: the phone reads a missing field as top level.
pub(crate) fn put_parent(obj: &mut Value, parent: &Option<(String, String)>) {
    if let Some((id, name)) = parent {
        obj["parentWorkspaceId"] = json!(id);
        obj["parentWorkspace"] = json!(name);
    }
}

/// Resolve an ARCHIVED tab id → its owning workspace id (searching every window/workspace's
/// `archived_tabs`). `None` if no archived tab has that id. Used by POST /chats/{tabId}/restore.
fn archived_workspace_of(app: &AppState, tab_id: &str) -> Option<String> {
    let data = app.app_data.read();
    for win in &data.windows {
        for ws in &win.workspaces {
            if ws.archived_tabs.iter().any(|t| t.id == tab_id) {
                return Some(ws.id.clone());
            }
        }
    }
    None
}

/// The flat archived-tab list for GET /chats/archived — every workspace's `archived_tabs` across
/// all windows, newest-archived first. Only terminal tabs are exposed (editor/diff archives aren't
/// maiLink chats). `runtime` is best-effort (persisted from when it was live); `cwd` is the
/// restore cwd captured at archive time.
fn archived_chats(app: &AppState) -> Vec<Value> {
    let data = app.app_data.read();
    let mut out = Vec::new();
    for win in &data.windows {
        for ws in &win.workspaces {
            for tab in &ws.archived_tabs {
                if !matches!(tab.tab_type, TabType::Terminal) {
                    continue;
                }
                let mut row = json!({
                    "tabId": tab.id,
                    // The resolved name shown in the archive list (falls back to the raw tab name).
                    "name": tab.archived_name.clone().unwrap_or_else(|| tab.name.clone()),
                    "workspace": ws.name,
                    "workspaceId": ws.id,
                    "runtime": tab.runtime.map(runtime_key),
                    "archivedAt": tab.archived_at,
                    "cwd": tab.restore_cwd,
                });
                put_parent(&mut row, &shown_under(win, ws).map(|p| (p.id.clone(), p.name.clone())));
                out.push(row);
            }
        }
    }
    // Newest archived first; entries without a timestamp sort last.
    out.sort_by(|a, b| b["archivedAt"].as_str().cmp(&a["archivedAt"].as_str()));
    out
}

/// True if `tab_id` is currently available to maiLink — the same gate that governs the chat
/// list, WS stream, and doorbell. The write + context endpoints call this so a tab held back
/// via the exposure settings (designate-only mode, or `mailink_excluded` in expose-all mode)
/// is genuinely unreachable, not merely hidden from discovery. Returns NOT_FOUND-worthy false
/// for unknown or non-designated tab_ids alike.
pub(crate) fn is_designated(app: &AppState, tab_id: &str) -> bool {
    designated_tabs(app).iter().any(|t| t.tab_id == tab_id)
}

/// The tracked session a tab is showing, when it has one.
///
/// A struct rather than a tuple because `tool` and `detail` are adjacent `Option<String>`s and
/// positional destructuring would let them swap silently — the detail is the argument, the tool
/// is the verb, and a card reading `src/lib.rs(Bash)` would look merely odd rather than wrong.
struct SessionState {
    state: AgentSessionState,
    runtime: AgentRuntime,
    /// The tool the agent is running right now, from the PreToolUse hook; cleared on Stop.
    tool: Option<String>,
    /// That tool's compact primary argument (`compact_tool_arg`) — the half that says WHICH file
    /// or command, without which "Bash" is barely more than "working".
    detail: Option<String>,
    /// What `unread` keys on. `state` can't answer it: `"idle"` covers both "finished, go read it"
    /// and "alive at an empty prompt", and the second is the resting state of every tab after a
    /// restart. See `AgentSessionInfo::finished_a_turn`.
    finished: bool,
    /// True when the winning session row ended its last turn via `HookPhase::Interrupt` (Esc).
    /// Snapshotted alongside `finished` so WS attention frames and the push doorbell never suffer
    /// a TOCTOU race across `.await`s or tie-break divergence from `session_states`.
    interrupted: bool,
}

/// tab_id → its `SessionState`, choosing the most attention-worthy session if a tab somehow has
/// more than one tracked session. Among idle rows (`WaitingInput` vs `Stopped`), prefers the most
/// recently seen session (`agent_session_seen`) so a stale interrupted `WaitingInput` row cannot
/// shadow a newer normally-stopped row's `finished` flag.
fn session_states(app: &AppState) -> HashMap<String, SessionState> {
    let rows: Vec<(String, String, SessionState)> = {
        let sessions = app.agent_sessions.read();
        sessions
            .iter()
            .map(|(sid, sess)| {
                let st = SessionState {
                    state: sess.state,
                    runtime: sess.runtime,
                    // An open ask IS the session's tool for every reader here, whatever started since. A
                    // background subagent's hooks carry the parent's session id, so its next call
                    // rewrote `tool_name` while the parent's AskUserQuestion stayed open: the question
                    // vanished from every surface and an answer sent then was refused as stale.
                    // `pending_question` already survives those calls (server.rs, PreToolUse).
                    tool: if sess.pending_question.is_some() {
                        Some("AskUserQuestion".to_string())
                    } else {
                        sess.tool_name.clone()
                    },
                    // The detail belongs to the tool: never the subagent's command beside the ask.
                    detail: if sess.pending_question.is_some() { None } else { sess.tool_detail.clone() },
                    finished: sess.finished_a_turn && !sess.interrupted,
                    interrupted: sess.interrupted,
                };
                (sid.clone(), sess.tab_id.clone(), st)
            })
            .collect()
    };
    let seen = app.agent_session_seen.read();
    let priority = |sid: &str, state: AgentSessionState| {
        let attention = match state {
            AgentSessionState::WaitingPermission => 2u8,
            AgentSessionState::Active => 1u8,
            AgentSessionState::WaitingInput | AgentSessionState::Stopped => 0u8,
        };
        (attention, seen.get(sid).copied(), rank(state))
    };
    let mut best: HashMap<String, (String, SessionState)> = HashMap::new();
    for (sid, tab_id, st) in rows {
        match best.entry(tab_id) {
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert((sid, st));
            }
            std::collections::hash_map::Entry::Occupied(mut o) => {
                if (priority(&sid, st.state), sid.as_str())
                    > (priority(&o.get().0, o.get().1.state), o.get().0.as_str())
                {
                    *o.get_mut() = (sid, st);
                }
            }
        }
    }
    best.into_iter().map(|(tab_id, (_, st))| (tab_id, st)).collect()
}

/// What the roster shows for one tab: its tracked session when it has one, else the liveness
/// fallback. The three build paths (summaries, list, detail) resolved this identically three
/// times over; the shape is fiddly enough (an unregistered tab has no session, so it can have
/// neither a tool nor a finished turn) that one copy is worth more than three.
struct TabView {
    state: &'static str,
    runtime: &'static str,
    tool: Option<String>,
    detail: Option<String>,
    registered: bool,
    finished: bool,
    /// Claude's workspace-trust dialog, open on an unregistered tab's screen. Makes the tab a
    /// `permission` with a card of its own (`mailink/trust.rs`).
    trust: Option<trust::TrustDialog>,
}

impl TabView {
    /// An open AskUserQuestion outranks the (usually coincident) permission state — the ask IS
    /// the structured question, so every surface must agree on that ordering.
    fn ask_open(&self) -> bool {
        self.tool.as_deref() == Some("AskUserQuestion")
    }

    fn prompt_kind(&self) -> Option<&'static str> {
        if self.ask_open() {
            Some("question")
        } else if self.state == "permission" {
            Some("permission")
        } else {
            None
        }
    }
}

fn tab_view(
    app: &AppState,
    states: &HashMap<String, SessionState>,
    tab_id: &str,
    tab_runtime: AgentRuntime,
    now: u64,
) -> TabView {
    match states.get(tab_id) {
        Some(s) => TabView {
            state: map_state(s.state),
            runtime: runtime_key(s.runtime),
            tool: s.tool.clone(),
            detail: s.detail.clone(),
            registered: true,
            finished: s.finished,
            trust: None,
        },
        None => {
            // The trust dialog comes before any session exists, so only this arm can be sitting
            // at it (Claude and Antigravity `agy` both show one).
            let trust = matches!(tab_runtime, AgentRuntime::Claude | AgentRuntime::Gemini)
                .then(|| trust_dialog_for_tab(app, tab_id))
                .flatten();
            TabView {
                state: if trust.is_some() {
                    "permission"
                } else if tab_looks_live_despite_no_session(app, tab_id, now) {
                    "active"
                } else {
                    "dormant"
                },
                runtime: runtime_key(tab_runtime),
                // An unregistered tab has no session that could be running a tool or have
                // finished a turn — the fallback knows a tab is alive and nothing more than that.
                tool: None,
                detail: None,
                registered: false,
                finished: false,
                trust,
            }
        }
    }
}

/// How recently a tab's transcript must have produced a REAL turn for the live-agent fallback to
/// override "dormant". Long enough to bridge a slow tool call / thinking gap, short enough that a
/// genuinely finished-and-quiet agent reverts to dormant so the operator sees the real state.
const LIVE_STATE_FALLBACK_MS: u64 = 10 * 60 * 1000;

/// Pure decision for the dormant→live fallback (unit-tested; the impl below wires the real reads).
fn live_fallback_decision(has_live_pty: bool, last_turn_ts: Option<u64>, now: u64) -> bool {
    has_live_pty && last_turn_ts.is_some_and(|ts| now.saturating_sub(ts) <= LIVE_STATE_FALLBACK_MS)
}

/// Self-correcting liveness fallback for a designated tab that has NO tracked `agent_sessions`
/// entry (would report "dormant"). Such a tab can still be a fully-live, producing agent whose
/// session entry was simply never created: on a mesh/SSH resume, SessionStart buffers to `pending`
/// (Claude http hooks carry no tab_id to insert directly) and initSession may catch neither a
/// sessionId nor a still-unclaimed pending entry (the pending pool is shared across all tabs, so a
/// sibling's init can consume it) — and once no entry exists, the running agent's per-turn hooks
/// only MUTATE an existing entry, so they can never heal it. When such a tab has a LIVE PTY and its
/// transcript produced a real turn within LIVE_STATE_FALLBACK_MS, report "active" (NOT "idle":
/// active is not an attention state, so this drops the phone's dormant/Initialize banner without
/// firing a phantom "done" doorbell). Self-correcting: PTY death or a transcript that stops
/// advancing reverts to "dormant". Cheap: an in-memory PTY-map lookup + a bounded transcript tail
/// read (the same read `last_activity_ts` already does per tab) — no process scan.
fn tab_looks_live_despite_no_session(app: &AppState, tab_id: &str, now: u64) -> bool {
    // Order matters, and it is not style. Rust evaluates both arguments before the call, so
    // passing the transcript read positionally paid for it on every dormant tab — the ones where
    // the PTY check has already decided the answer is false. That was ~206 pointless transcript
    // lookups per tick once every agent tab became designated. Check the cheap in-memory half
    // first and return.
    if pty_for_tab(app, tab_id).is_none() {
        return false;
    }
    live_fallback_decision(
        true,
        resolved_session_for_tab(app, tab_id).and_then(|(rt, sid)| transcript::last_turn_ts_for(rt, &sid)),
        now,
    )
}

fn rank(s: AgentSessionState) -> u8 {
    match s {
        AgentSessionState::WaitingPermission => 3,
        AgentSessionState::Active => 2,
        AgentSessionState::WaitingInput => 1,
        AgentSessionState::Stopped => 0,
    }
}

/// Map backend session state → the contract's chat state. No live session ⇒ "dormant".
fn map_state(s: AgentSessionState) -> &'static str {
    match s {
        AgentSessionState::Active => "active",
        AgentSessionState::WaitingPermission => "permission",
        AgentSessionState::WaitingInput | AgentSessionState::Stopped => "idle",
    }
}

fn runtime_key(r: AgentRuntime) -> &'static str {
    match r {
        AgentRuntime::Claude => "claude",
        AgentRuntime::Codex => "codex",
        AgentRuntime::Gemini => "gemini",
    }
}

pub(crate) fn pty_for_tab(app: &AppState, tab_id: &str) -> Option<String> {
    app.tab_pty_map.read().get(tab_id).cloned()
}

/// The (runtime, session id) whose transcript we read for a tab: its CURRENT session
/// (`current_session_id`).
///
/// A tab can hold a second, stale record: a SessionEnd that never arrived (Git Bash on Windows
/// can miss the hook's 5 s), a resume that minted a new id. This used to pick the most
/// attention-worthy record, as `session_states` does for the status, with no tie-break. While
/// the live agent worked it was `Active` and won; once it went idle the stale record tied or
/// outranked it and won instead, so the phone's thread fell back to the pre-reload transcript
/// whenever the agent rested (Darryl's Windows PC, 2026-11-22).
fn live_session_for_tab(app: &AppState, tab_id: &str) -> Option<(AgentRuntime, String)> {
    let id = current_session_id(app, tab_id)?;
    let runtime = app.agent_sessions.read().get(&id)?.runtime;
    Some((runtime, id))
}

/// The tab's persisted resume session id — the runtime's `<runtime>SessionId` trigger variable
/// that the auto-resume command interpolates (`claude --resume %claudeSessionId`,
/// `codex resume %codexSessionId`). Used to resolve a transcript for an agent that has
/// auto-resumed but NOT yet re-registered: in that window `agent_sessions` has no live entry, so
/// without this the phone falls back to a raw terminal scrape (wide, unwrapped) or empty, and
/// the app shows stale/duplicated detail.
fn persisted_session_for_tab(app: &AppState, tab_id: &str) -> Option<(AgentRuntime, String)> {
    let data = app.app_data.read();
    // Tab ids are app-unique, so the first match is the only match — stop there. This is called
    // 2–3× per designated tab per tick by three loops; walking all ~490 tabs to the end each
    // time was hundreds of thousands of pointless comparisons a second once every agent tab
    // became designated.
    let found: Option<(AgentRuntime, String)> = data
        .windows
        .iter()
        .flat_map(|w| &w.workspaces)
        .flat_map(|ws| &ws.panes)
        .flat_map(|p| &p.tabs)
        .find(|tab| tab.id == tab_id)
        .and_then(|tab| {
            // None → Claude (matches designated_tabs' default): tabs persisted by app versions
            // predating Tab.runtime can still carry claudeSessionId.
            let rt = tab.runtime.unwrap_or_default();
            let var = crate::state::agent_runtime::descriptor(rt).session_id_var;
            tab.trigger_variables
                .get(var)
                .cloned()
                .filter(|s| !s.is_empty())
                .map(|sid| (rt, sid))
        });
    let (rt, sid) = found?;
    // Contested-sid resolution: tab duplication copies the session-id var ON PURPOSE (reload =
    // duplicate + close original; fork = duplicate + branch), so two tabs claiming one sid is a
    // legitimate transient state — but only ONE of them may render the conversation, or both
    // tabs show the same (possibly someone else's) transcript. The transcript itself names its
    // rightful renderer: Claude's SessionStart hook echoes the hosting tab id on every
    // start/resume/compact, and `agy`'s PreInvocation priming echoes it on the first invocation
    // for a `(tab, session_id)` in a maiTerm run and after each `CHECKPOINT` compaction, so the
    // last marker follows actual usage — the original keeps rendering until the duplicate
    // resumes the session, then it flips. Unknown
    // host (unlocatable transcript, marker out of tail range, unsupported runtime) → None for
    // every claimant: the snapshot fallback beats rendering someone else's conversation. A LIVE
    // registration (live_session_for_tab, tried before this fn) is unaffected.
    if data.session_id_claimants(&sid) > 1 {
        let owns = matches!(rt, AgentRuntime::Claude | AgentRuntime::Gemini)
            && transcript::session_host_tab(rt, &sid).as_deref() == Some(tab_id);
        if !owns {
            return None;
        }
    }
    Some((rt, sid))
}

/// (runtime, session id) for reading a tab's transcript: the LIVE session if one is registered,
/// else the PERSISTED resume id (covers the resume-before-initSession window after a relaunch).
fn resolved_session_for_tab(app: &AppState, tab_id: &str) -> Option<(AgentRuntime, String)> {
    live_session_for_tab(app, tab_id).or_else(|| persisted_session_for_tab(app, tab_id))
}

/// The captured AskUserQuestion `tool_input` for a tab (most attention-worthy session), if an
/// elicitation is currently open. Mirrors how `live_session_for_tab` resolves the tab's session.
fn pending_question_for_tab(app: &AppState, tab_id: &str) -> Option<Value> {
    open_question(app, tab_id).map(|(q, _)| q)
}

/// Whether this AskUserQuestion's selector is what the screen shows: its first question's text
/// (compared without whitespace, so a wrap in a narrow pane doesn't matter) with no permission
/// or plan dialog drawn below it. Not the footer: its "Enter to select · … · Esc to cancel" line
/// wraps in a narrow pane, and a footer can't say WHICH question is up.
/// False only while the tab's open prompt is a question whose selector isn't drawn at its first
/// question: closed, or moved on by the human in the terminal. Any other prompt, or none, is true.
pub(crate) fn open_question_untouched(app: &AppState, tab_id: &str) -> bool {
    let Some((tool_input, _)) = open_question(app, tab_id) else { return true };
    question_on_screen(&tool_input, &live_screen_text(app, tab_id).unwrap_or_default())
}

fn question_on_screen(tool_input: &Value, screen: &str) -> bool {
    let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let q0 = tool_input.get("questions").and_then(|q| q.get(0));
    let Some(first) = q0.and_then(|q| q.get("question")).and_then(|q| q.as_str()) else {
        return false;
    };
    // Its first option must be drawn below it too, as selector row 1: the same question text left
    // higher up the screen (an earlier ask, answered or dead) sits above a different selector,
    // and an answered ask shows its choice without the row number.
    let option: String = q0
        .and_then(|q| q.get("options"))
        .and_then(|o| o.get(0))
        .and_then(|o| o.get("label"))
        .and_then(|l| l.as_str())
        // 12 characters: a label wrapped beside an option preview interleaves the preview's
        // text into the squashed screen after its first line.
        .map(|l| format!("1.{}", squash(l).chars().take(12).collect::<String>()))
        .unwrap_or_default();
    // A prefix: a very long question may be cut short on screen.
    let want: String = squash(first).chars().take(40).collect();
    if want.is_empty() {
        return false;
    }
    // A multiSelect row draws a checkbox between number and label ("1. [ ] Postgres", ticked
    // "[✓]"); without it every row reads like a single-select one.
    let shown = squash(screen).replace("[]", "").replace("[✓]", "");
    let Some(at) = shown.rfind(&want) else { return false };
    let below = &shown[at + want.len()..];
    (option.is_empty() || below.contains(&option))
        && !["Doyouwant", "Wouldyoulike", "ctrl+gtoeditin"].iter().any(|p| below.contains(p))
}

/// The tab's open AskUserQuestion and when it was asked, from the tab's CURRENT session only.
/// Whether a question is open, its id and its options all come from here, so they can't
/// disagree. Picking a session by state rank let a stale same-rank session (left over after a
/// resume) hide the question on one poll and show it on the next, and the Loom card was rebuilt
/// under the human's typing each time. Reading ANY session's question instead let a dead one
/// (its SessionEnd lost with an ssh link) win over the live session's real prompt, so an answer
/// to it drove keys into the live session's permission dialog.
fn open_question(app: &AppState, tab_id: &str) -> Option<(Value, i64)> {
    let current = current_session_id(app, tab_id)?;
    let sessions = app.agent_sessions.read();
    let s = sessions.get(&current)?;
    s.pending_question.clone().map(|q| (q, s.pending_question_at.unwrap_or(0)))
}

/// The maiterm-tab mod's ask standing behind the tab's open `kind` prompt, from the tab's
/// current session only (claude_code/mod_asks.rs). `None` sends an answer in as keystrokes.
///
/// A question's ask must carry the very questions the tab's open question holds. A permission
/// needs exactly ONE permission ask live: dialogs stack (a subagent's behind the main thread's),
/// the hook's event names no call, and only the front dialog is on screen, so with two asks
/// there is no telling which one the human is looking at.
pub(crate) fn mod_ask_for_prompt(app: &AppState, tab_id: &str, kind: &str) -> Option<crate::claude_code::mod_asks::LiveAsk> {
    use crate::claude_code::mod_asks::AskKind;
    let session = current_session_id(app, tab_id)?;
    let live = app.mod_asks.live_for(tab_id, &session);
    match kind {
        "permission" => {
            let mut asks: Vec<_> = live.into_iter().filter(|a| matches!(a.kind, AskKind::Permission { .. })).collect();
            if asks.len() == 1 { asks.pop() } else { None }
        }
        "question" => {
            let open = open_question(app, tab_id)?.0;
            let open = open.get("questions")?;
            live.into_iter().find(|a| matches!(&a.kind, AskKind::Question { questions } if questions == open))
        }
        _ => None,
    }
}

/// The tab's current agent session. With more than one record on the tab, the one maiTerm last
/// received a hook event for (`AppState::agent_session_seen`): the running agent sends them, a
/// leftover record never does. Then the session id saved on the tab, then rank, then id, so
/// every poll agrees.
///
/// The saved id alone is not enough. It reaches the tab through the webview (`agent-init-session`
/// → the `claudeSessionId` variable), only from a SessionStart that arrived; when that event was
/// lost it still names the OLD session, and following it showed the pre-reload conversation every
/// time (Darryl's Windows PC on v3.18.0, 2026-11-24).
pub(crate) fn current_session_id(app: &AppState, tab_id: &str) -> Option<String> {
    let mine: Vec<(String, AgentSessionState)> = app
        .agent_sessions
        .read()
        .iter()
        .filter(|(_, s)| s.tab_id == tab_id)
        .map(|(id, s)| (id.clone(), s.state))
        .collect();
    if mine.len() <= 1 {
        return mine.into_iter().next().map(|(id, _)| id);
    }
    let seen: Vec<Option<std::time::Instant>> = {
        let seen = app.agent_session_seen.read();
        mine.iter().map(|(id, _)| seen.get(id).copied()).collect()
    };
    let saved = persisted_session_for_tab(app, tab_id).map(|(_, id)| id);
    let chosen = mine
        .iter()
        .zip(&seen)
        .max_by(|((a, x), at_a), ((b, y), at_b)| {
            at_a.cmp(at_b)
                .then_with(|| (saved.as_ref() == Some(a)).cmp(&(saved.as_ref() == Some(b))))
                .then_with(|| rank(*x).cmp(&rank(*y)))
                .then_with(|| a.cmp(b))
        })
        .map(|((id, _), _)| id.clone());
    if let (Some(c), Some(s)) = (&chosen, &saved) {
        if c != s && mine.iter().any(|(id, _)| id == s) {
            log_once_saved_session_passed_over(tab_id, s, c);
        }
    }
    chosen
}

/// Logged once per (tab, saved, chosen): the tab's saved session id lost to a record that sent a
/// hook event more recently, i.e. the saved id was not updated when the agent started.
fn log_once_saved_session_passed_over(tab_id: &str, saved: &str, chosen: &str) {
    static LOGGED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
    let key = format!("{tab_id}/{saved}/{chosen}");
    let mut logged = LOGGED.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if logged.len() < 256 && logged.insert(key) {
        log::info!(
            "maiLink: tab {} holds two agent sessions; following {} (latest hook event), not the saved {}",
            &tab_id[..tab_id.len().min(8)], &chosen[..chosen.len().min(8)], &saved[..saved.len().min(8)]
        );
    }
}

/// Unix-ms when the tab's open AskUserQuestion was captured. Display-only on the phone
/// ("asked 2m ago"); expiry is derived from `question_expires_at`, never from this.
fn pending_question_at_for_tab(app: &AppState, tab_id: &str) -> Option<i64> {
    open_question(app, tab_id).map(|(_, at)| at)
}

/// Millis until an unanswered AskUserQuestion auto-resolves, given the session's Claude Code
/// version and the user's `askUserQuestionTimeout` setting — `None` when the ask waits
/// indefinitely. The timer's history (verified against the CC changelog AND a sweep of every
/// local ask's resolution latency by version, 2026-07-03):
///   - < 2.1.198: no timer ever (asks observed answered hours later).
///   - 2.1.198–2.1.199: hard-coded 60s auto-resolve, non-configurable.
///   - ≥ 2.1.200: opt-in via `askUserQuestionTimeout` in ~/.claude/settings.json (USER scope
///     only): "never" (default) | "60s" | "5m" | "10m". Parsed generically (`<n>s`/`<n>m`) so a
///     future value like "2m" still works.
/// Unknown version ⇒ None: a missing countdown on an ask that does expire degrades safely
/// (stale-guard + composer fallback), while a false countdown expires a live question — the
/// strictly worse failure.
pub(crate) fn ask_deadline_ms(version: Option<&str>, setting: Option<&str>) -> Option<i64> {
    let v = parse_cc_version(version?)?;
    if v < (2, 1, 198) {
        return None;
    }
    if v < (2, 1, 200) {
        return Some(60_000);
    }
    let s = setting?.trim().to_ascii_lowercase();
    let (num, unit) = s.split_at(s.len().checked_sub(1)?);
    let n: i64 = num.parse().ok().filter(|n| *n > 0)?;
    match unit {
        "s" => Some(n * 1_000),
        "m" => Some(n * 60_000),
        _ => None, // "never" and anything unrecognized
    }
}

/// "2.1.200" → (2, 1, 200). Tolerates a suffix on the patch part ("2.2.0-beta1").
fn parse_cc_version(s: &str) -> Option<(u64, u64, u64)> {
    let mut it = s.split('.').map(|p| {
        p.chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse::<u64>()
            .ok()
    });
    Some((it.next()??, it.next()??, it.next()??))
}

/// The user's `askUserQuestionTimeout` from `~/.claude/settings.json` — the only scope Claude
/// Code reads that key from (not project/local settings). `None` when unset or unreadable.
fn ask_timeout_setting() -> Option<String> {
    let path = dirs::home_dir()?.join(".claude").join("settings.json");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    v.get("askUserQuestionTimeout")
        .and_then(|s| s.as_str())
        .map(String::from)
}

/// Absolute unix-ms deadline of the tab's open AskUserQuestion, when one applies to this
/// session's CC build + settings. `None` ⇒ the ask waits indefinitely (the phone must show no
/// countdown). Claude-only: codex/gemini have no AskUserQuestion.
fn question_expires_at(app: &AppState, tab_id: &str) -> Option<i64> {
    let at = pending_question_at_for_tab(app, tab_id)?;
    let (rt, sid) = resolved_session_for_tab(app, tab_id)?;
    if !matches!(rt, AgentRuntime::Claude) {
        return None;
    }
    let ver = transcript::claude_session_version(&sid);
    let deadline = ask_deadline_ms(ver.as_deref(), ask_timeout_setting().as_deref())?;
    Some(at + deadline)
}

/// The compact argument label of the tab's current tool (e.g. the Bash command awaiting
/// approval), resolved like `pending_question_for_tab`. Feeds the permission card text.
fn tool_detail_for_tab(app: &AppState, tab_id: &str) -> Option<String> {
    let sessions = app.agent_sessions.read();
    sessions
        .iter()
        .filter(|(_, s)| s.tab_id == tab_id)
        .max_by_key(|(_, s)| rank(s.state))
        .and_then(|(_, s)| s.tool_detail.clone())
}

/// Map Claude's AskUserQuestion `tool_input` into the mailink-protocol §12.1 AskQuestion[] shape
/// (header, question, multiSelect, options:[{label, description}], allowOther). Returns None on an
/// unrecognized shape so the caller falls back to a generic prompt. `allowOther` is always true —
/// Claude's elicitation always offers a free-text "Other".
fn map_ask_questions(tool_input: &Value) -> Option<Value> {
    let arr = tool_input.get("questions")?.as_array()?;
    if arr.is_empty() {
        return None;
    }
    let out: Vec<Value> = arr
        .iter()
        .map(|q| {
            let options: Vec<Value> = q
                .get("options")
                .and_then(|v| v.as_array())
                .map(|opts| {
                    opts.iter()
                        .map(|o| {
                            let mut opt = json!({
                                "label": o.get("label").and_then(|v| v.as_str()).unwrap_or(""),
                                "description": o.get("description").and_then(|v| v.as_str()),
                            });
                            // Newer Claude Code asks attach a per-option `preview` (ASCII
                            // mockup / code snippet). Additive passthrough — the app can
                            // render it in the card whenever it wants to.
                            if let Some(p) = o.get("preview").and_then(|v| v.as_str()) {
                                opt["preview"] = json!(p);
                            }
                            opt
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "header": q.get("header").and_then(|v| v.as_str()).unwrap_or(""),
                "question": q.get("question").and_then(|v| v.as_str()).unwrap_or(""),
                "multiSelect": q.get("multiSelect").and_then(|v| v.as_bool()).unwrap_or(false),
                "options": options,
                "allowOther": true,
            })
        })
        .collect();
    Some(json!(out))
}

/// Build the chat transcript: per-turn source markdown from the session's transcript file
/// (Claude JSONL / Codex rollout) when we can find it, otherwise a single-system-turn scrape of
/// the tab's own live terminal (SSH tabs — whose transcripts live on the remote host — pruned
/// local sessions, Gemini, plain shells).
/// One synthesized transcript turn per `sendFilesToPhone` call, oldest first.
///
/// Synthesized, not injected: nothing is written into Claude's JSONL — the same move
/// `goal_status` and `terminal_snapshot` make. `text` is a real human sentence rather than a
/// placeholder, because a client that doesn't know `kind: "asset"` falls through to rendering it,
/// and "Sent 2 files: report.pdf, clip.mov" degrades usefully where an empty string would not.
/// The `msg_id`s a tab's asset records render as — the streamer's dedup key.
fn batch_ids(records: &[assets::AssetRecord]) -> std::collections::HashSet<String> {
    records.iter().map(|r| format!("asset_{}", r.batch_id)).collect()
}

fn asset_turns(tab_id: &str) -> Vec<Value> {
    turns_from_records(&assets::for_tab(tab_id))
}

/// Group already-loaded records into turns. Split from `asset_turns` so a caller walking the whole
/// roster parses the manifest once (`assets::by_tab`) instead of once per tab.
fn turns_from_records(records: &[assets::AssetRecord]) -> Vec<Value> {
    let mut by_batch: Vec<(String, Vec<assets::AssetRecord>)> = Vec::new();
    for record in records.iter().cloned() {
        match by_batch.iter_mut().find(|(b, _)| *b == record.batch_id) {
            Some((_, group)) => group.push(record),
            None => by_batch.push((record.batch_id.clone(), vec![record])),
        }
    }
    by_batch
        .into_iter()
        .filter_map(|(batch_id, group)| {
            let first = group.first()?;
            let names: Vec<&str> = group.iter().map(|r| r.name.as_str()).collect();
            let text = match (group.len(), first.caption.as_deref()) {
                (_, Some(c)) => format!("{c} ({})", names.join(", ")),
                (1, None) => format!("Sent {}", names[0]),
                (n, None) => format!("Sent {n} files: {}", names.join(", ")),
            };
            Some(json!({
                "msg_id": format!("asset_{batch_id}"),
                "role": "system",
                "kind": "asset",
                "text": text,
                "ts": first.ts,
                "assets": group,
            }))
        })
        .collect()
}

/// A tab's chat exactly as the phone's thread gets it: the distilled transcript (or the live
/// screen for a tab without one) with the files the agent sent merged in by time. The desktop's
/// Focus view reads this, so the two surfaces never parse a transcript two ways.
pub(crate) fn tab_transcript(app: &AppState, tab_id: &str) -> Vec<Value> {
    let mut turns = build_transcript(app, tab_id, now_ms());
    let sent = asset_turns(tab_id);
    if !sent.is_empty() {
        turns.extend(sent);
        turns.sort_by_key(|t| t.get("ts").and_then(|v| v.as_u64()).unwrap_or(0));
    }
    tag_typed_turns(app, tab_id, &mut turns);
    turns
}

/// Mark the "user" turns maiTerm typed rather than the human (§12 `typedBy`): an Overlord
/// rule's directive, or a message maiTerm sent for the human (a task answer, "Do it", a rule run
/// by hand). In the transcript they are ordinary user turns, so the phone and the Loom drew them
/// as the human's own words, and in a chat being steered the human couldn't tell what they had
/// said from what was said for them.
///
/// Matched by text AND time: a ledger entry for this tab (every injection, verbatim) typed
/// within 15 min before the turn was recorded (a queued message waits for the turn to end) or
/// 2 min after (a remote host's clock), the nearest one, each entry naming one turn. So a rule
/// and a hand run of the same text keep their own origins, and the human typing the same words
/// at another time isn't tagged. Past the ledger's reach (500 entries, about 11 days here) the
/// fixed openings maiTerm's own messages carry still identify them, and a rule's step text
/// does when it is long enough (40+ characters) that nobody types it by chance.
fn tag_typed_turns(app: &AppState, tab_id: &str, turns: &mut [Value]) {
    const BEFORE_MS: i64 = 15 * 60 * 1000;
    const AFTER_MS: i64 = 2 * 60 * 1000;
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    if !turns.iter().any(|t| t.get("role").and_then(|r| r.as_str()) == Some("user")) {
        return;
    }
    let data = app.app_data.read();
    let rule_name = |id: &str| data.preferences.overlord_rules.iter().find(|r| r.id == id).map(|r| r.name.clone());
    // (text, at, by, rule) per ledger entry for this tab.
    let ledger: Vec<(String, i64, &'static str, Option<String>)> = data
        .windows
        .iter()
        .flat_map(|w| &w.overlord_ledger)
        .filter(|e| e.get("tab_id").and_then(|v| v.as_str()) == Some(tab_id))
        .filter(|e| e.get("outcome").and_then(|v| v.as_str()) == Some("sent"))
        .filter_map(|e| {
            let text = norm(e.get("text")?.as_str()?);
            let at = transcript::rfc3339_to_ms(e.get("ts")?.as_str()?);
            let by = if e.get("origin").and_then(|v| v.as_str()) == Some("human") { "maiterm" } else { "overlord" };
            let rule = e.get("rule_id").and_then(|v| v.as_str()).and_then(rule_name);
            Some((text, at, by, rule))
        })
        .collect();
    // Where the ledger still reaches. It is a per-window ring (LEDGER_MAX), so an old directive's
    // entry may be gone, and only for a turn OLDER than its oldest entry does the rule-step
    // fallback below get a say. Inside it, no entry means maiTerm didn't type it: a human who
    // sends a rule step's exact text by hand is still the human (maiLink review of 0.14).
    let ledger_from: Option<i64> = data
        .windows
        .iter()
        .find(|w| w.workspaces.iter().any(|ws| ws.panes.iter().flat_map(|p| p.tabs.iter()).any(|t| t.id == tab_id)))
        .and_then(|w| {
            w.overlord_ledger
                .iter()
                .filter_map(|e| e.get("ts").and_then(|v| v.as_str()).map(transcript::rfc3339_to_ms))
                .filter(|&ms| ms > 0)
                .min()
        });
    let mut used = vec![false; ledger.len()];
    for t in turns.iter_mut() {
        if t.get("role").and_then(|r| r.as_str()) != Some("user") {
            continue;
        }
        let Some(text) = t.get("text").and_then(|v| v.as_str()).map(norm) else { continue };
        if text.is_empty() {
            continue;
        }
        let ts = t.get("ts").and_then(|v| v.as_i64()).unwrap_or(0);
        let hit = ledger
            .iter()
            .enumerate()
            .filter(|(i, (l, at, _, _))| !used[*i] && *l == text && *at > 0 && ts > 0 && *at >= ts - BEFORE_MS && *at <= ts + AFTER_MS)
            .min_by_key(|(_, (_, at, _, _))| (ts - at).abs())
            .map(|(i, _)| i);
        let tag = hit
            .map(|i| {
                used[i] = true;
                (ledger[i].2, ledger[i].3.clone())
            })
            .or_else(|| {
                // maiTerm's own messages: task answers, "Do it", the task-tracking check.
                if text.starts_with("[maiTerm]") || text.starts_with("Board update:") {
                    Some(("maiterm", None))
                } else if text.starts_with("Overlord check —") {
                    Some(("overlord", None))
                } else {
                    None
                }
            })
            .or_else(|| {
                if text.chars().count() < 40 {
                    return None;
                }
                // Only older than the ledger reaches (it is a ring): inside it, no entry means the
                // human typed it, even a rule step's exact words. Letting a step claim an unused
                // entry outside the time window (for a remote clock that runs slow, never observed)
                // was tried in b2bab2c: an earlier human turn took a later directive's entry, and a
                // repeat took one whose turn had scrolled out — both tagged the human. Don't.
                if !ledger_from.is_none_or(|from| ts > 0 && ts < from) {
                    return None;
                }
                data.preferences
                    .overlord_rules
                    .iter()
                    .find(|r| r.sequence.iter().any(|s| norm(&s.text) == text))
                    .map(|r| ("overlord", Some(r.name.clone())))
            });
        if let Some((by, rule)) = tag {
            t["typedBy"] = match rule {
                Some(r) => json!({ "by": by, "rule": r }),
                None => json!({ "by": by }),
            };
        }
    }
}

fn build_transcript(app: &AppState, tab_id: &str, now: u64) -> Vec<Value> {
    // Resolve via the LIVE session, or (post-relaunch, pre-initSession) the persisted resume
    // id — so a dormant/resuming agent still shows its real distilled conversation, keyed to
    // THIS tab, instead of a raw terminal scrape or empty (which the app rendered as
    // stale/duplicated "all agents look the same" detail).
    if let Some((rt, sid)) = resolved_session_for_tab(app, tab_id) {
        if let Some(turns) = transcript::turns_for(rt, &sid, 40, transcript::ToolRender::Marker) {
            if !turns.is_empty() {
                return turns;
            }
        }
    }
    // Codex rollouts stay on the SSH host. Claude and agy also reach this fallback
    // if their SSH mirror is unavailable or a local transcript has been pruned.
    // Field bug 2026-07-03: Claude used to return empty here "to
    // avoid a scrape being misread", which blanked MOST of the inbox; the scrape is this tab's
    // own live PTY content (keyed via the LIVE tab→pty map, not the stale persisted tab.pty_id),
    // so showing it as a single system turn is strictly better than nothing. Dormant tabs have
    // no live PTY and still come back empty — the app renders its "no messages captured yet"
    // empty-state for those.
    let recent = pty_for_tab(app, tab_id)
        .and_then(|p| crate::commands::terminal::recent_text(app, &p, 40).ok())
        .unwrap_or_default();
    let mut out = Vec::new();
    if !recent.trim().is_empty() {
        // `kind: "terminal_snapshot"` is an explicit signal to the phone renderer: this is a raw
        // scrape of the live terminal grid (newline-delimited, may contain TUI chrome), NOT a
        // distilled conversation turn — render it preformatted (pre-wrap + break-word), badged as
        // a live snapshot, and treat it as a single replaceable block (stable msg_id, re-scraped
        // every GET) rather than appended history. The `ctx_` msg_id prefix carries the same
        // signal for older clients that sniff it.
        out.push(json!({
            "msg_id": format!("ctx_{tab_id}"),
            "role": "system",
            "kind": "terminal_snapshot",
            "text": recent,
            "ts": now,
        }));
    }
    out
}

/// Short, state-derived inbox preview. (Real distilled previews from terminal text are a
/// later refinement — keeps the list path off the terminal lock.)
fn preview_for(state: &str, tool: Option<&str>) -> String {
    // An open AskUserQuestion is a human ask regardless of the coincident session state
    // (permission_prompt Notification, or active if a build stops sending it) — label it as such.
    if tool == Some("AskUserQuestion") {
        return "Has a question".to_string();
    }
    match state {
        "permission" => "Needs your approval".to_string(),
        "active" => tool
            .map(|t| format!("Working… ({t})"))
            .unwrap_or_else(|| "Working…".to_string()),
        "idle" => "Waiting for you".to_string(),
        _ => "Idle".to_string(),
    }
}

/// Model families whose 1M-context variant is the one in use here, keyed by the id as it appears
/// in the transcript. Needed only because of the exposure gap below; entries are deliberately
/// specific (`opus-5`, not `opus`) — a blanket family rule would also claim 1M for older Opus
/// releases that don't have it, and being wrong in that direction UNDERSTATES context usage,
/// which is the harmful direction (no warning before a surprise compaction).
///
/// `fable-5` covers `claude-fable-5` and `claude-fable-5-1`, which is how live transcripts spell
/// it (29k+ lines across this machine's sessions, never once with `[1m]`). A handful say bare
/// `fable`; those fall to the `observed_tokens` backstop, which is the right place for a spelling
/// we have seen eight times.
///
/// **The residual risk is per-ACCOUNT, not per-version, and there is no backstop for it.** These
/// entries assert an entitlement, and entitlements differ between maiLink users — a 1M grant on
/// this account says nothing about anyone else's. Guessing 1M for an account that only has 200k
/// OVERSTATES the window, the gauge reads a fifth of the truth, and unlike the understating
/// direction nothing self-corrects it. Add a family here only when that tier has no 200k variant
/// to be wrong about.
///
/// `sonnet-5-5` and `haiku-5-5` qualify on Claude Code's own model catalog (2.1.312 ships every
/// 5.5 model with `max_input_tokens: 1e6`, and drops `[1m]` where it has no effect): measured,
/// a Sonnet 5.5 session reports a 1,000,000 window through the mod.
const ASSUMED_1M_MODELS: [&str; 5] = ["opus-4-8", "opus-5", "fable-5", "sonnet-5-5", "haiku-5-5"];

/// The context window GUESSED from a model id: 1M-context variants vs the 200k default.
///
/// The fallback only. Since 2.1.311 Claude Code drops the `[1m]` marker from ids where it has no
/// effect, and the transcript's `message.model` never carried it, so the window Claude Code
/// reports through the maiterm-tab mod (`SessionMeta.context_window`) answers first. This runs
/// until a session's first turn ends under the mod, for an older Claude, or with no mod at all.
///
/// `observed_tokens` is the session's current context usage and acts as a self-correcting
/// backstop: a session that has already exceeded 200k is definitively on a larger window,
/// whatever its id says. That keeps an unrecognized future 1M model merely wrong-until-200k
/// rather than permanently pegged at 100%, without needing a code change per model.
fn context_limit_for(model_id: &str, observed_tokens: u64) -> u64 {
    if model_id.contains("[1m]") || model_id.contains("-1m") || model_id.starts_with("gemini-") {
        return 1_000_000;
    }
    if ASSUMED_1M_MODELS.iter().any(|m| model_id.contains(m)) {
        return 1_000_000;
    }
    if observed_tokens > 200_000 {
        return 1_000_000;
    }
    200_000
}

/// Normalize a model id to a friendly display string, per runtime. Claude ids go through
/// `display_model` ("claude-opus-4-8[1m]" → "Opus 4.8"); Codex ids capitalize `GPT`;
/// Antigravity (`agy`) ids strip the trailing effort suffix (`-low`/`-medium`/`-high`/`-xhigh`/`-max`)
/// and title-case ("gemini-4-neon-high" → "Gemini 4 Neon", "gemini-3.8-flash-low" → "Gemini 3.8 Flash").
fn display_model_for(rt: AgentRuntime, model_id: &str) -> String {
    match rt {
        AgentRuntime::Claude => display_model(model_id),
        AgentRuntime::Codex => match model_id.strip_prefix("gpt") {
            Some(rest) => format!("GPT{rest}"),
            None => model_id.to_string(),
        },
        AgentRuntime::Gemini => display_agy_model(model_id),
    }
}

fn display_agy_model(model_id: &str) -> String {
    let trimmed = model_id.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // Strip trailing effort tier (`-low`, `-medium`, `-high`, `-xhigh`, `-max`), which is
    // already surfaced separately in `meta.effort`.
    let base = ["xhigh", "medium", "high", "low", "max"]
        .iter()
        .find_map(|tier| trimmed.strip_suffix(&format!("-{tier}")))
        .unwrap_or(trimmed);
    if base.starts_with("claude-") {
        return display_model(base);
    }
    if let Some(rest) = base.strip_prefix("gpt-") {
        return format!("GPT-{}", rest.to_uppercase());
    }
    base.split('-')
        .filter(|p| !p.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(c) if c.is_ascii_alphabetic() => c.to_uppercase().collect::<String>() + chars.as_str(),
                _ => part.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Normalize a Claude model id to a friendly display string: "claude-opus-4-8[1m]" → "Opus 4.8".
/// Strips the provider prefix and 1M marker, title-cases the family, and dot-joins the version.
fn display_model(model_id: &str) -> String {
    let s = model_id.trim();
    let s = s.strip_prefix("claude-").unwrap_or(s);
    let s = s.replace("[1m]", "");
    let s = s.strip_suffix("-1m").unwrap_or(&s);
    let parts: Vec<&str> = s.split('-').filter(|p| !p.is_empty()).collect();
    let Some((family, version)) = parts.split_first() else {
        return model_id.to_string();
    };
    let family_disp = {
        let mut chars = family.chars();
        match chars.next() {
            Some(f) => f.to_uppercase().collect::<String>() + chars.as_str(),
            None => family.to_string(),
        }
    };
    if version.is_empty() {
        family_disp
    } else {
        format!("{family_disp} {}", version.join("."))
    }
}

/// Per-agent telemetry (mailink-protocol §12.1 `meta`): model display name + context gauge, read
/// from the session's transcript file — Claude JSONL `message.usage` (the SessionStart hook's
/// model is often null), a Codex rollout's `token_count`/`turn_context` (which state the window
/// and model directly), or an Antigravity (`agy`) `PLANNER_RESPONSE`'s `input_tokens` +
/// `cache_read_tokens`. Live/persisted session id so it also resolves during the
/// resume-before-init window. `effort` rides the Claude assistant JSONL line or Antigravity's
/// model id suffix. None before the first assistant turn.
fn build_meta(app: &AppState, tab_id: &str) -> Option<Value> {
    let (rt, sid) = resolved_session_for_tab(app, tab_id)?;
    let meta = transcript::meta_for(rt, &sid)?;
    let model_id = meta.model_id.as_deref().unwrap_or("");
    // Codex rollouts carry the window, and Claude's mod reports it; otherwise guessed from the id.
    let limit = meta
        .context_window
        .unwrap_or_else(|| context_limit_for(model_id, meta.context_tokens));
    let pct = ((meta.context_tokens as f64 / limit as f64) * 100.0)
        .round()
        .clamp(0.0, 100.0) as u64;
    let mut m = json!({
        "contextUsed": meta.context_tokens,
        "contextLimit": limit,
        "contextPct": pct,
    });
    if !model_id.is_empty() {
        m["model"] = json!(display_model_for(rt, model_id));
    }
    // Reasoning-effort level (low/medium/high/xhigh/max) read from Claude's transcript `effort`
    // field or Antigravity's model id suffix. Optional — omitted for effort-less models.
    if let Some(effort) = meta.effort {
        m["effort"] = json!(effort);
    }
    Some(m)
}

/// A chat's `meta` (§12.1) plus its runtime, for the Loom's chat header. The same read the
/// phone's thread header gets, so the two never disagree about model, effort or context.
/// Also `queued`: messages Claude holds but hasn't taken yet (the phone's thread `queued`), so
/// the Loom can say a sent message is waiting rather than let it look lost.
pub(crate) fn tab_meta_view(app: &AppState, tab_id: &str) -> Option<Value> {
    let (rt, sid) = resolved_session_for_tab(app, tab_id)?;
    let mut m = build_meta(app, tab_id).unwrap_or_else(|| json!({}));
    m["runtime"] = json!(rt.as_key());
    if rt == AgentRuntime::Claude {
        let queued: Vec<Value> = transcript::pending_queue(&sid, QUEUE_SCAN_BYTES)
            .into_iter()
            .map(|(text, ts)| json!({ "text": text, "queuedAt": ts }))
            .collect();
        m["queued"] = json!(queued);
    }
    Some(m)
}

/// `tab_meta_view` without `queued`: what a Hive worker's card is pushed on each Stop (docs/hive.md
/// §4.4), which mustn't scan the transcript's tail for queued messages every time.
pub(crate) fn tab_agent_meta(app: &AppState, tab_id: &str) -> Option<Value> {
    let (rt, _) = resolved_session_for_tab(app, tab_id)?;
    let mut m = build_meta(app, tab_id).unwrap_or_else(|| json!({}));
    m["runtime"] = json!(rt.as_key());
    Some(m)
}

/// Everything the tab's agent has SAID since `since_ms`, joined oldest-first.
///
/// This is the tail Overlord reads to harvest an answer to a directive it typed. Overlord
/// injects raw text with no envelope (docs/overlord.md §3), so the agent on the other end
/// answers in its own terminal exactly as it would answer the human — it has no reason to
/// call `replyToOverlord` unless the directive asked it to. Without this, a directive that
/// asks a question gets answered into a void.
///
/// `since_ms` must come from the same clock as the transcript (pass the tab's previous
/// `last_turn_ts`, not the local wall clock): an SSH tab's transcript is written on the
/// REMOTE host, so comparing its timestamps against this machine's clock skews.
pub(crate) fn agent_reply_since(app: &AppState, tab_id: &str, since_ms: i64) -> Option<String> {
    let (rt, sid) = resolved_session_for_tab(app, tab_id)?;
    let turns = transcript::turns_for(rt, &sid, 40, transcript::ToolRender::Marker)?;
    let mut parts: Vec<String> = Vec::new();
    for t in turns.iter() {
        if t.get("role").and_then(|r| r.as_str()) != Some("agent") {
            continue;
        }
        if t.get("ts").and_then(|v| v.as_i64()).unwrap_or(0) <= since_ms {
            continue;
        }
        if let Some(text) = t.get("text").and_then(|v| v.as_str()) {
            if !text.trim().is_empty() {
                parts.push(text.to_string());
            }
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("\n\n"))
}

/// The answer to a directive, anchored on the directive itself: `(prompt_ts, reply, has_response)`,
/// where `prompt_ts` is when the directive shows up as a user turn at or after `since_ms` (`None`:
/// not yet), `reply` is everything the agent said after it, and `has_response` is true once any
/// agent, tool, or outgoing peer turn appears after the directive (even when its whole-second
/// timestamp ties `prompt_ts`, which happens routinely on Antigravity `agy` because `agy` stamps
/// `created_at` with whole-second precision at step start).
///
/// A directive is typed into a BUSY agent too, so "everything since it was sent" would hand back
/// the end of whatever the agent was already doing. Claude records a message typed mid-turn either
/// as a user turn at the turn boundary or as a `queued_command` attachment folded into the running
/// turn — `turns_for` renders both as user turns — so the reply starts after that turn.
pub(crate) fn agent_reply_after_prompt(
    app: &AppState,
    tab_id: &str,
    prompt: &str,
    since_ms: i64,
    min_offset: Option<u64>,
) -> (Option<i64>, Option<String>, bool) {
    let Some((rt, sid)) = resolved_session_for_tab(app, tab_id) else {
        return (None, None, false);
    };
    // The whole cached window (`transcript::TURNS_KEEP`): a long reply after the directive must
    // not push the directive out of sight, or its answer is never found.
    let Some(turns) = transcript::turns_for(rt, &sid, 200, transcript::ToolRender::Marker) else {
        return (None, None, false);
    };
    extract_reply_after_prompt(&turns, rt, prompt, since_ms, min_offset)
}

/// Parse the global byte offset baked into an `agy` turn's `msg_id` (`ag<offset>` or
/// `ag<offset>:<suffix>`).
fn agy_msg_offset(t: &Value) -> Option<u64> {
    let id = t.get("msg_id").and_then(|v| v.as_str())?;
    let rest = id.strip_prefix("ag")?;
    let digits = rest.split(':').next()?;
    digits.parse::<u64>().ok()
}

fn extract_reply_after_prompt(
    turns: &[Value],
    rt: AgentRuntime,
    prompt: &str,
    since_ms: i64,
    min_offset: Option<u64>,
) -> (Option<i64>, Option<String>, bool) {
    let ts = |t: &Value| t.get("ts").and_then(|v| v.as_i64()).unwrap_or(0);
    let text = |t: &Value| t.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
    // `agy` writes whole-second `created_at` timestamps (`.000Z`), so a millisecond `since_ms`
    // baseline (e.g. `Date.now()` fallback on a fresh tab) sits up to 999 ms ahead of a prompt
    // written in the same second. Floor `since_ms` to whole seconds for Gemini, and when a
    // `min_offset` (the transcript byte length at send time) is supplied, require the matched
    // user turn's byte offset to sit at or past `min_offset` so an already-completed prior turn
    // in the same second can never be re-matched as the new directive.
    let floor_ms = if rt == AgentRuntime::Gemini {
        since_ms.div_euclid(1000) * 1000
    } else {
        since_ms
    };
    let offset_ok = |t: &Value| match (rt, min_offset) {
        (AgentRuntime::Gemini, Some(min_off)) => agy_msg_offset(t).is_some_and(|off| off >= min_off),
        _ => true,
    };
    // The LAST matching user turn: the same directive sent twice answers to the newer one.
    let Some(at) = turns.iter().rposition(|t| {
        t.get("role").and_then(|r| r.as_str()) == Some("user")
            && ts(t) >= floor_ms
            && offset_ok(t)
            && prompt_matches(prompt, &text(t))
    }) else {
        return (None, None, false);
    };
    let tail = &turns[at + 1..];
    let has_response = tail.iter().any(|t| {
        let role = t.get("role").and_then(|r| r.as_str());
        matches!(role, Some("agent" | "tool"))
            || (role == Some("system")
                && t.get("kind").and_then(|k| k.as_str()) == Some("peer_message")
                && t.get("peer")
                    .and_then(|p| p.get("direction"))
                    .and_then(|d| d.as_str())
                    == Some("out"))
    });
    let parts: Vec<String> = tail
        .iter()
        .filter(|t| t.get("role").and_then(|r| r.as_str()) == Some("agent"))
        .map(text)
        .filter(|s| !s.trim().is_empty())
        .collect();
    (Some(ts(&turns[at])), (!parts.is_empty()).then(|| parts.join("\n\n")), has_response)
}

/// Is this user turn the directive that was typed? Compared on collapsed whitespace and the
/// directive's opening (a runtime may reflow a long paste or prefix it), never on the whole text.
fn prompt_matches(prompt: &str, turn: &str) -> bool {
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let p = norm(prompt);
    let head: String = p.chars().take(160).collect();
    !head.is_empty() && norm(turn).contains(&head)
}

/// Per-tab agent facts for the Overlord engine (docs/overlord.md §5 detection table) — the
/// cheap, cached signals the frontend rules engine polls: context gauge, last-real-turn
/// timestamp, runtime, session id. Everything comes from the (mtime,len)-gated tail-facts
/// cache in `transcript.rs`, so steady-state cost per tab is one stat. snake_case keys —
/// this is a maiTerm frontend surface, not the mailink phone protocol.
///
/// NOTE `last_turn_ts` is absent for a tab whose transcript this machine cannot read.
/// Callers must treat its absence as "unknown", never as "no turns". For an SSH tab the
/// JSONL lives on the remote host, and the mirror shadows it whenever Overlord or maiLink is
/// enabled — for Claude and Antigravity (`agy`), while the tab's bridge tunnel is up. A Codex
/// SSH tab, or one whose bridge is down, still has no facts at all.
pub(crate) fn overlord_tab_facts(app: &AppState, tab_id: &str) -> Option<Value> {
    let (rt, sid) = resolved_session_for_tab(app, tab_id)?;
    let mut v = json!({
        "runtime": rt.as_key(),
        "session_id": sid,
    });
    if let Some(meta) = transcript::meta_for(rt, &sid) {
        let model_id = meta.model_id.as_deref().unwrap_or("");
        let window = meta
            .context_window
            .unwrap_or_else(|| context_limit_for(model_id, meta.context_tokens));
        // The Overlord measures against where Claude compacts on its own, not the model window:
        // a 1M session compacts near 400k by default (Claude Code 2.1.335+), and a 55% rule
        // read against 1M would never fire before it. The phone's gauge (`build_meta`) keeps
        // the model window.
        let limit = meta.compaction.map_or(window, |c| c.ceiling(window));
        let pct = ((meta.context_tokens as f64 / limit as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u64;
        v["context_used"] = json!(meta.context_tokens);
        v["context_limit"] = json!(limit);
        v["context_pct"] = json!(pct);
        if !model_id.is_empty() {
            v["model"] = json!(display_model_for(rt, model_id));
        }
    }
    if let Some(ts) = transcript::last_turn_ts_for(rt, &sid) {
        v["last_turn_ts"] = json!(ts);
    }
    if let Some(of) = transcript::overlord_facts_for(rt, &sid) {
        if let Some(ts) = of.last_commit_ts {
            v["last_commit_ts"] = json!(ts);
        }
        if let Some(ts) = of.todos_ts {
            v["todos_ts"] = json!(ts);
        }
        if let Some(ts) = of.last_compact_ts {
            v["last_compact_ts"] = json!(ts);
        }
        if let Some(bytes) = of.transcript_bytes {
            v["transcript_bytes"] = json!(bytes);
        }
        // Task lists, best source first. Claude Code's own store is authoritative and
        // COMPLETE; the transcript tail only ever saw whatever fit in its window. An SSH
        // session's store lives on the remote host, so `claude_task_store` reads the
        // mirror's shadow of it — the tail is the floor for those tabs now, not the norm.
        //
        // `tracked` is the fact the tail cannot supply: whether this session has a task
        // list AT ALL. Claude Code deletes the task files once every task is completed, so
        // an empty-but-present store means "finished everything", not "never tracked" —
        // conflating those makes the board freeze finished rows and makes Overlord nudge
        // an agent to start a list at the moment it completed one.
        let store = if rt == AgentRuntime::Claude {
            transcript::claude_task_store(&sid).or_else(|| transcript::claude_todo_store(&sid))
        } else {
            None
        };
        match store {
            Some(todos) => {
                v["tracked"] = json!(true);
                v["todos"] = todos;
                v["todos_source"] = json!("store");
            }
            None => {
                if let Some(todos) = of.todos {
                    v["tracked"] = json!(true);
                    v["todos"] = todos;
                    v["todos_source"] = json!("transcript");
                }
            }
        }
    }
    Some(v)
}

/// tab_id → scrollback `updated_at` in unix ms (one DB read). SQLite stores `datetime('now')` as
/// `YYYY-MM-DD HH:MM:SS` UTC; normalize to RFC3339 (`T` + `Z`) for the shared transcript parser.
/// Used as the last-activity fallback for tabs without a transcript yet (Codex, or a Claude /
/// Antigravity tab before its first turn).
fn scrollback_times(app: &AppState) -> HashMap<String, u64> {
    let mut out = HashMap::new();
    if let Ok(rows) = app.scrollback_db.tab_times() {
        for (tab, updated) in rows {
            let ms = scrollback_ts_to_ms(&updated);
            if ms > 0 {
                out.insert(tab, ms as u64);
            }
        }
    }
    out
}

/// SQLite `datetime('now')` (`YYYY-MM-DD HH:MM:SS` UTC) → unix ms via the shared RFC3339 parser.
fn scrollback_ts_to_ms(updated: &str) -> i64 {
    transcript::rfc3339_to_ms(&format!("{}Z", updated.replace(' ', "T")))
}

/// Single-tab scrollback `updated_at` in unix ms — chat_detail's counterpart to
/// `scrollback_times`, so a one-tab build doesn't scan the whole roster.
fn scrollback_time_for(app: &AppState, tab_id: &str) -> Option<u64> {
    let updated = app.scrollback_db.tab_time(tab_id).ok().flatten()?;
    let ms = scrollback_ts_to_ms(&updated);
    (ms > 0).then_some(ms as u64)
}

/// Per-tab last-activity timestamp (unix ms) that the phone's inbox sorts by. A REAL signal, not
/// request time and not file mtime: the timestamp of the tab's last actual turn (assistant/tool
/// output or a genuine human message) from its Claude transcript, else the persisted scrollback
/// `updated_at` (any runtime), else `now` for a brand-new tab that has neither (legitimately "just
/// now"). We deliberately do NOT use the JSONL mtime here: a resume/replay rewrites the transcript
/// (hook context, `mode`/`last-prompt` metadata, `<system-reminder>`s) WITHOUT adding a real turn,
/// so mtime bumps for every restored tab on a restart and flattens the whole inbox to "now" —
/// exactly the recency clump this signal exists to prevent. The last-real-turn ts does not advance
/// on a pure resume. (mtime is still the right change-gate for WS streaming, where "anything
/// appended → re-scan" is the intended semantics — see stream_new_messages.)
///
/// **A suspended tab answers its `suspended_at`, never `now`.** Suspend kills the PTY, and a tab
/// parked long enough loses its scrollback row and never had a resolvable session, so it reached
/// the `now` arm — stamped with request time on every read, walking forward in step with the
/// clock and pinning months-old tabs to the top of the phone's Focus ("today and yesterday").
/// `now` is only the right answer for a tab that is genuinely new, and a suspended one is not.
fn last_activity_ts(app: &AppState, tab_id: &str, scrollback_ts: Option<u64>, now: u64) -> u64 {
    resolved_session_for_tab(app, tab_id)
        .and_then(|(rt, sid)| transcript::last_turn_ts_for(rt, &sid))
        .or(scrollback_ts)
        .or_else(|| suspended_at_ms(app, tab_id))
        .unwrap_or(now)
}

/// `last_activity_ts` for one tab, read the way the phone's chat detail reads it — the desktop
/// Loom's Focus list sorts by this so it agrees with the phone's (a restart does not move it).
pub(crate) fn tab_last_activity_ms(app: &AppState, tab_id: &str) -> u64 {
    last_activity_ts(app, tab_id, scrollback_time_for(app, tab_id), now_ms())
}

/// The tab's `suspended_at` (RFC3339) in unix ms: the last moment it had a live PTY. Only read on
/// `last_activity_ts`'s fallback arm, so the tab walk is not paid for tabs with a real signal.
fn suspended_at_ms(app: &AppState, tab_id: &str) -> Option<u64> {
    let data = app.app_data.read();
    let at = data
        .windows
        .iter()
        .flat_map(|w| &w.workspaces)
        .flat_map(|ws| &ws.panes)
        .flat_map(|p| &p.tabs)
        .find(|tab| tab.id == tab_id)?
        .suspended_at
        .clone()?;
    let ms = transcript::rfc3339_to_ms(&at);
    (ms > 0).then_some(ms as u64)
}

/// The in-memory-only slice of `build_chats` that the periodic tickers (WS diff loop, doorbell)
/// actually consume: identity + the diffed flags + state/prompt. Deliberately NO lastActivityTs,
/// meta, or preview — those need the scrollback DB and transcript tails, and rebuilding them for
/// every tab every ~2s was the permanent background load that kept the scrollback mutex ~40%
/// held and made human-initiated fetches queue for seconds (the "chat-list storm" was maiTerm's
/// own tickers, not the phone). The one per-tab I/O left is the dormant fallback's stat-gated
/// tail read, and only for tabs with no session entry. Tabs that actually transition get
/// enriched on demand (enriched_chat_state_event); full builds remain for REST + the
/// once-per-connection WS snapshot.
#[cfg(test)]
fn build_chat_summaries(app: &AppState) -> Vec<Value> {
    build_chat_summaries_with_interrupted(app).0
}

fn build_chat_summaries_with_interrupted(app: &AppState) -> (Vec<Value>, HashSet<String>) {
    let states = session_states(app);
    let interrupted_tabs: HashSet<String> = states
        .iter()
        .filter(|(_, st)| st.interrupted)
        .map(|(tab_id, _)| tab_id.clone())
        .collect();
    let now = now_ms();
    let asks = board::asks_by_tab(app);
    let scripts = follow_ups::waiting_by_tab(app);
    let requests = crate::agent_requests::waiting_by_tab();
    let accounts_pass = accounts::AccountPass::default();
    let summaries = designated_tabs(app)
        .into_iter()
        .map(|t| {
            let v = tab_view(app, &states, &t.tab_id, t.runtime, now);
            let mut summary = json!({
                // v0.13, diffed by the WS ticker as a roster change (chats_changed).
                "asks": asks.get(&t.tab_id).copied().unwrap_or(0),
                // v0.15, diffed the same way.
                "scriptsWaiting": scripts.get(&t.tab_id).copied().unwrap_or(0),
                // v0.23: agent requests from this tab waiting for the human (GET /requests).
                "requestsWaiting": requests.get(&t.tab_id).copied().unwrap_or(0),
                "tabId": t.tab_id,
                "title": t.title,
                "workspaceSuspended": t.workspace_suspended,
                "mesh": t.mesh,
                // v0.31, diffed by the WS ticker as a roster change (chats_changed).
                "muted": t.muted,
                // v0.32 (§13.6), diffed the same way.
                "autoContinue": t.auto_continue,
                "stopAfter": t.stop_after,
                "queueNote": queue::note_for(&t.window_label, &t.tab_id),
                "runtime": v.runtime,
                "state": v.state,
                // Diffed by the WS ticker like the other flags, so a tab that registers (or
                // loses its registration) re-renders the re-initialize affordance promptly.
                "registered": v.registered,
                "prompt": v.prompt_kind(),
                // Diffed too — the live status line moves tool-by-tool WITHIN a turn, so it
                // changes far more often than `state` does. See `state_frame_needed`.
                "tool": v.tool,
                "detail": v.detail,
                // §14 — diffed by the WS ticker, which is also how a switch reaches every tab
                // whose `stale` it flipped: the field is recomputed here each tick.
                "account": accounts::chat_account(app, &t.tab_id, t.runtime.as_key(), &accounts_pass),
            });
            // v0.33, diffed by the WS ticker: "Show under ▸" moves nothing else.
            put_parent(&mut summary, &t.parent_workspace);
            summary
        })
        .collect();
    (summaries, interrupted_tabs)
}

fn build_chats(app: &AppState) -> Vec<Value> {
    use std::{cell::Cell, time::Duration};
    let t_total = std::time::Instant::now();
    let ph = std::time::Instant::now();
    let tabs = designated_tabs(app);
    let ms_tabs = ph.elapsed().as_millis(); // app_data read lock + workspace scan
    let ph = std::time::Instant::now();
    let states = session_states(app);
    let ms_states = ph.elapsed().as_millis();
    let now = now_ms();
    let ph = std::time::Instant::now();
    let scrollback = scrollback_times(app);
    let ms_scrollback = ph.elapsed().as_millis(); // scrollback_db mutex + one SQLite query
    let tab_count = tabs.len();
    let asks = board::asks_by_tab(app);
    let scripts = follow_ups::waiting_by_tab(app);
    let requests = crate::agent_requests::waiting_by_tab();
    // v0.25: one worker listing per Hive for the whole roster.
    let hives = crate::hive::phone::hive_tabs(&app.app_data);
    let accounts_pass = accounts::AccountPass::default();
    // Where the per-tab loop's time goes, for the slow line below.
    let (view_t, account_t, activity_t, meta_t) = <(Cell<Duration>, Cell<Duration>, Cell<Duration>, Cell<Duration>)>::default();
    let ph = std::time::Instant::now();
    let chats: Vec<Value> = tabs
        .into_iter()
        .map(|t| {
            let v = timed(&view_t, || tab_view(app, &states, &t.tab_id, t.runtime, now));
            let (state, runtime, tool, registered, finished) =
                (v.state, v.runtime, v.tool.clone(), v.registered, v.finished);
            let ask_open = v.ask_open();
            // The kind of prompt currently open, if any. An open AskUserQuestion outranks the
            // (usually coincident) permission state — mirrors build_chat_detail/attention_event.
            let prompt_kind = v.prompt_kind();
            let mut chat = json!({
                "tabId": t.tab_id,
                "title": t.title,
                "workspace": t.workspace,
                "workspaceId": t.workspace_id,
                // Which window's Overlord governs this tab — the address of every
                // `POST /overlord/{windowLabel}/…` the phone might make from this thread.
                "windowLabel": t.window_label,
                // §14: which account this chat runs as — recorded at spawn, never inferred.
                "account": timed(&account_t, || accounts::chat_account(app, &t.tab_id, t.runtime.as_key(), &accounts_pass)),
                // Surfaced so the phone shows "Resume workspace" instead of a dead-end Initialize.
                "workspaceSuspended": t.workspace_suspended,
                // Mesh Workspace flag — the phone badges the group and offers Initialize-all.
                "mesh": t.mesh,
                // v0.31: muted on the desktop (docs/mute.md) — no push rings for it.
                "muted": t.muted,
                // v0.32 (§13.6): the auto-continue switch, the stop line, and why it paused or
                // stopped (the window's own sentence, published — mailink/queue.rs).
                "autoContinue": t.auto_continue,
                "stopAfter": t.stop_after,
                "queueNote": queue::note_for(&t.window_label, &t.tab_id),
                "runtime": runtime,
                "state": state,
                // Additive field: lets clients (and our own tickers) see prompt-kind changes
                // that don't move `state` — e.g. an AskUserQuestion opening at state=="active".
                "prompt": prompt_kind,
                // v0.13: how many of this tab's tasks are waiting on the human (a decision or
                // action blocker, docs/tasks.md §3.1). Separate from `prompt`: the agent may be
                // working on something else while a question on one of its tasks waits. The
                // phone pins `asks > 0` in "Needs you".
                "asks": asks.get(&t.tab_id).copied().unwrap_or(0),
                // v0.15: how many of this tab's watch scripts wait for the human to approve them
                // (docs/follow-ups.md §5.1). Pinned in "Needs you" like `asks`: a script does
                // nothing until approved, and the agent has moved on meanwhile.
                "scriptsWaiting": scripts.get(&t.tab_id).copied().unwrap_or(0),
                // v0.23: agent requests from this tab waiting for the human (GET /requests).
                "requestsWaiting": requests.get(&t.tab_id).copied().unwrap_or(0),
                // v0.25: the Hive this tab's agent belongs to, its role and phase; null otherwise.
                "hive": hives.get(&t.tab_id),
                // ask_open guards the case where a build leaves an open AskUserQuestion at
                // state=="active" — it still needs to surface as unread in the inbox.
                // NOT plain `state == "idle"`. Since a starting session registers as idle, that
                // word also means "alive at an empty prompt" — the resting state of every tab
                // after a maiTerm restart — which made every chat permanently unread and the
                // phone's Focus filter identical to All. `finished` is the direct answer to the
                // question `unread` is actually asking: has a turn ENDED here.
                "unread": ask_open || state == "permission" || (state == "idle" && finished),
                // `state` alone can't express "a live agent that never registered": the fallback
                // has to pick a word, and both are wrong — it isn't dormant (there's a live agent)
                // and it isn't working (it's sitting at a prompt). Reporting it as active also hid
                // the Initialize affordance, which is the fix for exactly this state. So the claim
                // is split out: `registered:false` means the state came from the liveness fallback
                // rather than a tracked session, and the client should offer re-initialize.
                "registered": registered,
                "lastActivityTs": timed(&activity_t, || last_activity_ts(app, &t.tab_id, scrollback.get(&t.tab_id).copied(), now)),
                "preview": preview_for(state, tool.as_deref()),
                // The live status line's two halves — the verb and its argument. `preview` above
                // is maiTerm's own phrasing of the same facts ("Working… (Bash)"); these are the
                // raw pair, so the phone can render its own and doesn't have to parse ours.
                "tool": v.tool,
                "detail": v.detail,
            });
            put_parent(&mut chat, &t.parent_workspace);
            if let Some(meta) = timed(&meta_t, || build_meta(app, &t.tab_id)) {
                chat["meta"] = meta;
            }
            chat
        })
        .collect();
    let ms_loop = ph.elapsed().as_millis(); // per-tab: locate_jsonl + last-turn + meta tail reads
    let ms_total = t_total.elapsed().as_millis();
    if ms_total > SLOW_BUILD_LOG_MS {
        log::warn!(
            "mailink slow chat-list tabs={} total={}ms [tabs(app_data)={} states(sessions)={} scrollback(db)={} per_tab_loop={} (view={} account={} activity={} meta={})]",
            tab_count, ms_total, ms_tabs, ms_states, ms_scrollback, ms_loop,
            view_t.get().as_millis(), account_t.get().as_millis(), activity_t.get().as_millis(), meta_t.get().as_millis(),
        );
    }
    chats
}

/// Run `f`, adding how long it took to `total`.
fn timed<T>(total: &std::cell::Cell<std::time::Duration>, f: impl FnOnce() -> T) -> T {
    let t = std::time::Instant::now();
    let out = f();
    total.set(total.get() + t.elapsed());
    out
}

/// A chat_detail / chat-list build slower than this logs a per-phase WARN breakdown. Opening a
/// thread is a handful of ms of CPU (transcript tail read + parse), so anything past this is
/// almost always LOCK-WAIT — an `app_data.read()` queued behind a `save_state` writer, or the
/// `scrollback_db` mutex behind a scrollback `save()`. The per-phase timings localize which lock.
const SLOW_BUILD_LOG_MS: u128 = 500;

/// A Hive worker's prompt its coordinator holds (protocol 0.24, docs/hive.md §4.7): served with
/// `owner`, not respondable and with nothing to tap, so the phone can't race the coordinator. A
/// question keeps what it asks as `text`. Past the timeout or after a take-over it is the human's.
fn held_by_coordinator(pp: &mut Value, tab_id: &str) {
    let Some(key) = pp["prompt_id"].as_str().map(str::to_string) else { return };
    if !crate::hive::prompts::coordinator_holds(tab_id, &key) {
        return;
    }
    pp["owner"] = json!("coordinator");
    pp["respondable"] = json!(false);
    pp["options"] = json!([]);
    if let Some(qs) = pp.as_object_mut().and_then(|o| o.remove("questions")) {
        let asked: Vec<&str> = qs.as_array().into_iter().flatten().filter_map(|q| q["question"].as_str()).collect();
        pp["text"] = json!(if asked.is_empty() { "The agent is asking its queen a question.".to_string() } else { asked.join(" · ") });
    }
}

fn build_chat_detail(app: &AppState, tab_id: &str) -> Option<Value> {
    let t_total = std::time::Instant::now();

    let ph = std::time::Instant::now();
    let meta = designated_tabs(app).into_iter().find(|t| t.tab_id == tab_id)?;
    let ms_tabs = ph.elapsed().as_millis(); // app_data read lock + workspace scan

    let ph = std::time::Instant::now();
    let states = session_states(app);
    let ms_states = ph.elapsed().as_millis(); // agent_sessions read lock

    let now = now_ms();

    let ph = std::time::Instant::now();
    // Single-row lookup — a one-tab build has no business scanning the whole roster's times.
    let scrollback_ts = scrollback_time_for(app, tab_id);
    let ms_scrollback = ph.elapsed().as_millis(); // scrollback_db read conn + one indexed row

    let ph = std::time::Instant::now();
    let last_activity = last_activity_ts(app, tab_id, scrollback_ts, now);
    let ms_activity = ph.elapsed().as_millis(); // locate_jsonl + last-turn tail read
    let v = tab_view(app, &states, tab_id, meta.runtime, now);
    let (state, runtime, tool, registered, finished) =
        (v.state, v.runtime, v.tool.clone(), v.registered, v.finished);

    // Per-turn source markdown from the session transcript (Claude) so the phone's GFM renderer
    // lights up; falls back to the distilled terminal scrape for other runtimes / when no
    // transcript is found. See mailink/transcript.rs.
    let ph = std::time::Instant::now();
    // Files an agent sent belong where it sent them, so they are merged by ts rather than
    // appended. The live terminal_snapshot turn carries `now`, so it stays last on its own.
    let transcript = tab_transcript(app, tab_id);
    let ms_transcript = ph.elapsed().as_millis(); // 8 MiB tail read + distill

    let mut detail = json!({
        "tabId": meta.tab_id,
        "title": meta.title,
        "workspace": meta.workspace,
        "workspaceId": meta.workspace_id,
        "windowLabel": meta.window_label,
        "account": accounts::chat_account(app, &meta.tab_id, meta.runtime.as_key(), &accounts::AccountPass::default()),
        "workspaceSuspended": meta.workspace_suspended,
        "mesh": meta.mesh,
        "muted": meta.muted,
        "autoContinue": meta.auto_continue,
        "stopAfter": meta.stop_after,
        "queueNote": queue::note_for(&meta.window_label, &meta.tab_id),
        "runtime": runtime,
        "state": state,
        // Same rule as build_chats, both halves: an open AskUserQuestion is unread even if a
        // build leaves the session state at "active", and a bare "idle" is not a result.
        "unread": tool.as_deref() == Some("AskUserQuestion")
            || state == "permission"
            || (state == "idle" && finished),
        "registered": registered,
        "lastActivityTs": last_activity,
        "transcript": transcript,
        // Same live status-line pair the list and the WS frame carry, so an open thread and the
        // inbox row it came from can't disagree about what the agent is doing.
        "tool": v.tool,
        "detail": v.detail,
        // v0.25, as on Chat.
        "hive": crate::hive::phone::hive_tab(&app.app_data, tab_id),
    });
    // v0.33, as on Chat.
    put_parent(&mut detail, &meta.parent_workspace);

    // Per-agent telemetry strip (model + context gauge). See build_meta.
    let ph = std::time::Instant::now();
    if let Some(agent_meta) = build_meta(app, tab_id) {
        detail["meta"] = agent_meta;
    }
    let ms_meta = ph.elapsed().as_millis(); // locate_jsonl + meta tail read

    // This tab's maiTerm tasks (docs/tasks.md) — ALWAYS present, `[]` when it owns none, so a
    // phone that sees no key knows the server is old rather than the tab idle. Live updates ride
    // the WS `tasks` event (stream_tasks_if_changed). This replaced the Claude session board in
    // v0.5: the importer already folds that board into these rows, so serving both showed the
    // same work twice. mailink/board.rs.
    detail["tasks"] = json!(board::tasks_for_tab(app, tab_id));

    // v0.15: the tab's watch scripts waiting for the human's approval, each the whole script the
    // card must show. ALWAYS present (`[]`), for the same reason as `tasks`. mailink/follow_ups.rs.
    let scripts = follow_ups::waiting_for_tab(app, tab_id);
    detail["scriptsWaiting"] = json!(scripts.len());
    detail["scriptApprovals"] = json!(scripts);

    // v0.19: phone sends held for a draft in the agent's box, and what became of recent ones —
    // the phone can't tell typed from dropped by watching for an echo. Only when non-empty.
    // A Hive wake's sends (v0.25) are settled first against what its coordinator is still owed
    // (on disk, so a restart keeps them held).
    let coordinator = crate::hive::tools::caller_for_tab(&app.app_data.read(), tab_id).filter(|c| c.tab_id == tab_id);
    if coordinator.is_some() || draft_hold::wake_held(tab_id) {
        let owed = coordinator.map(|c| crate::hive::owed::read(&c.paths.coordinator_task()));
        // Within the hour an outcome is kept, or a pruned one would be recorded again.
        let recent = |at: u64| now_ms().saturating_sub(at) < crate::hive::owed::TYPED_KEEP_MS;
        let typed: Vec<String> = owed.iter().flat_map(|o| o.typed.iter().filter(|t| recent(t.at)).map(|t| t.msg_id.clone())).collect();
        draft_hold::wake_typed(tab_id, &typed);
        let still_owed = owed.map(|o| o.wake.map(|w| w.msg_ids).unwrap_or_default());
        draft_hold::settle_wake(tab_id, still_owed.as_deref());
    }
    let held = draft_hold::held_for_tab(tab_id);
    if !held.is_empty() {
        detail["held"] = json!(held);
    }
    let outcomes = draft_hold::outcomes_for_tab(tab_id);
    if !outcomes.is_empty() {
        detail["heldOutcomes"] = json!(outcomes);
    }

    // Messages typed while the agent was busy and NOT yet consumed. The phone renders these as
    // genuinely "queued" rather than a spinner, and it's the precondition for offering to pull one
    // back — an already-consumed message can't be recalled. Same text the queued turn will echo.
    if let Some((AgentRuntime::Claude, sid)) = resolved_session_for_tab(app, tab_id) {
        let queued: Vec<Value> = transcript::pending_queue(&sid, QUEUE_SCAN_BYTES)
            .into_iter()
            .map(|(text, ts)| json!({ "text": text, "queuedAt": ts }))
            .collect();
        if !queued.is_empty() {
            detail["queued"] = json!(queued);
        }
    }

    // The `/goal` condition the agent is being held to, if any — the answer to "is it actually
    // going to finish, and what's left" from a phone. Detail-only on purpose: it costs a tail read
    // per call, which is fine for one open thread and is exactly what must never go near the
    // roster tickers. See transcript::goal_for_session.
    if let Some((AgentRuntime::Claude, sid)) = resolved_session_for_tab(app, tab_id) {
        if let Some(goal) = transcript::goal_for_session(&sid) {
            detail["goal"] = json!(goal);
        }
    }

    // Background shells (`Bash run_in_background` — the TUI's /bashes list), with liveness settled
    // against the process table so no Stop button is offered for a dead process. mailink/shells.rs.
    let ph = std::time::Instant::now();
    let shells = shell_roster(app, tab_id, false);
    if !shells.is_empty() {
        detail["shells"] = json!(shells.iter().map(|s| s.to_json()).collect::<Vec<_>>());
    }
    let ms_shells = ph.elapsed().as_millis(); // transcript scan + the agent's child processes

    // Delegations (the `Agent` tool). Overlord asks for a review on nearly every change, so this
    // is the most frequent minutes-long thing an agent does — and it reached the phone as one
    // static chip at launch, which is why a thread that was reviewing code said only "working…".
    let pa = std::time::Instant::now();
    let subs = subagent_roster(app, tab_id);
    if !subs.is_empty() {
        detail["subagents"] = json!(subs.iter().map(|s| s.to_json()).collect::<Vec<_>>());
    }
    let ms_subagents = pa.elapsed().as_millis(); // transcript scan + one sidecar tail per entry

    // pendingPrompt: the agent's native human ask (mailink-protocol §12). thread_id == tab_id
    // for a solo thread.
    //
    // AskUserQuestion is checked FIRST, keyed on tool_name (NOT state): while an AskUserQuestion
    // waits, Claude fires a permission_prompt Notification that flips the session to
    // WaitingPermission (state=="permission"). If we checked state first we'd synthesize a generic
    // "approve AskUserQuestion?" card — exactly the bug where the phone showed something totally
    // different from the real question the desktop was showing. The open ask IS the structured
    // question; render THAT. It carries the REAL questions captured from the PreToolUse hook
    // (tool_input.questions). The answer-injection path (`drive_question_answers` + the "question"
    // arm of post_respond) is enabled: single-select (incl. Other free-text), multiSelect, and
    // mixed multi-question forms are verified end-to-end against the live TUI; the one remaining
    // combo (multiSelect + Other simultaneously) uses a best-guess gesture pending device
    // validation (docs §12.3).
    if let Some(dialog) = v.trust.as_ref() {
        // Claude's workspace-trust dialog (mailink/trust.rs). A permission card of its own: the
        // rows are read off the screen in screen order ("No, exit" first, as displayed), and
        // `/respond` walks the highlight to the chosen one.
        detail["pendingPrompt"] = json!({
            "prompt_id": trust_prompt_id(tab_id, &dialog.path),
            "thread_id": tab_id,
            "kind": "permission",
            "respondable": true,
            "delivery": "keys",
            "text": format!("Trust {}?", dialog.path),
            "options": dialog.options,
        });
    } else if tool.as_deref() == Some("AskUserQuestion") {
        let mut pp = json!({
            // Per-ask id (q_<tab>_<asked_at>) — must agree with current_prompt's stale-guard.
            "prompt_id": question_prompt_id(app, tab_id),
            "thread_id": tab_id,
            "kind": "question",
            "respondable": true,
            // How `/respond` will answer it (protocol 0.22): "agent" when the maiterm-tab mod's
            // hook is behind it and takes the answers as data, so a failed attempt changes
            // nothing and may be retried; "keys" when they are typed into the selector.
            "delivery": if mod_ask_for_prompt(app, tab_id, "question").is_some() { "agent" } else { "keys" },
        });
        match pending_question_for_tab(app, tab_id).as_ref().and_then(map_ask_questions) {
            Some(qs) => { pp["questions"] = qs; }
            None => { pp["text"] = json!("The agent is asking a question — see the terminal for details."); }
        }
        // asked_at is display-only on the phone ("asked 2m ago"). expires_at is AUTHORITATIVE
        // for expiry: present only when this session's CC build + settings actually auto-resolve
        // the ask (see ask_deadline_ms); absent ⇒ the app shows NO countdown and the question is
        // answerable until the prompt clears. The real deadline is sent un-buffered — the app
        // closes the tappable window at expires_at − 5s (keystroke-inject headroom) itself.
        if let Some(at) = pending_question_at_for_tab(app, tab_id) {
            pp["asked_at"] = json!(at);
            if let Some(exp) = question_expires_at(app, tab_id) {
                pp["expires_at"] = json!(exp);
            }
        }
        held_by_coordinator(&mut pp, tab_id);
        detail["pendingPrompt"] = pp;
    } else if state == "permission" {
        // The hook carries no structured options; the keystroke response path uses the compact
        // tool_detail (captured from PreToolUse / Codex PermissionRequest tool_input) to describe
        // the requested operation, e.g. "Bash(rm -rf ./dist) — approve?".
        let approval = oldest_approval(app, tab_id);
        // Describe THIS request from its own record. The session's live tool_name/tool_detail
        // move on to whatever Codex is doing now, which for a parallel call is a different tool
        // than the one being approved. Codex's own `description` beats both when present.
        let text = match approval.as_ref() {
            Some(a) => match (a.description.as_deref(), a.detail.as_deref()) {
                (Some(d), _) => d.to_string(),
                (None, Some(d)) => format!("{}({}) — approve?", a.tool_name, d),
                (None, None) if !a.tool_name.is_empty() => format!("{} — approve?", a.tool_name),
                _ => UNATTRIBUTED_PERMISSION_TEXT.to_string(),
            },
            None => match (tool.as_deref(), tool_detail_for_tab(app, tab_id).as_deref()) {
                (Some(t), Some(d)) => format!("{t}({d}) — approve?"),
                (Some(t), None) => format!("{t} — approve?"),
                _ => UNATTRIBUTED_PERMISSION_TEXT.to_string(),
            },
        };
        // For Codex the state is NOT proof a human was asked, so the card is answerable only
        // while the overlay is really on screen; a request automatic review already settled
        // renders as context, not as something to tap. Claude sends the same Notification for
        // its own dialogs (the Mods "Enable hot reloading?" one), which `/respond` refuses
        // (`open_prompt` wants a permission dialog on screen): that card is not answerable
        // and offers no rows, so the phone shows the terminal and its key row, never a guessed
        // Yes that would press row 1 of whatever is up.
        let codex = runtime == AgentRuntime::Codex.as_key();
        let menu = approval.as_ref().and_then(|_| codex_menu_for_tab(app, tab_id));
        let claude_dialog = !codex && claude_dialog_on_screen(app, tab_id);
        let respondable = menu.is_some() || claude_dialog;
        let mut pp = json!({
            "prompt_id": permission_prompt_id(app, tab_id),
            "thread_id": tab_id,
            "kind": "permission",
            "respondable": respondable,
            // "agent": the maiterm-tab mod answers Yes and No by their meaning, wherever the row
            // sits; any other row (don't ask again, auto mode) still goes in as its key.
            "delivery": if approval.is_none() && mod_ask_for_prompt(app, tab_id, "permission").is_some() { "agent" } else { "keys" },
            "text": text,
            "options": if let Some(menu) = menu {
                json!(menu.labels())
            } else if claude_dialog {
                json!(claude_permission_options(app, tab_id))
            } else {
                json!([])
            },
        });
        // Display-only, like the question card's: how long this request has been sitting. No
        // expires_at — nothing auto-resolves a Codex approval on a clock.
        if let Some(a) = approval.as_ref() {
            pp["asked_at"] = json!(a.requested_at);
        }
        held_by_coordinator(&mut pp, tab_id);
        detail["pendingPrompt"] = pp;
    }

    let ms_total = t_total.elapsed().as_millis();
    if ms_total > SLOW_BUILD_LOG_MS {
        // A slow open is near-always lock-wait, not CPU: whichever phase dominates names the
        // contended lock (tabs=app_data, scrollback=scrollback_db) vs real work (transcript/meta).
        log::warn!(
            "mailink slow chat_detail tab={} total={}ms [tabs(app_data)={} states(sessions)={} scrollback(db)={} activity={} transcript={} meta={} shells={} subagents={}]",
            &tab_id[..tab_id.len().min(8)],
            ms_total,
            ms_tabs,
            ms_states,
            ms_scrollback,
            ms_activity,
            ms_transcript,
            ms_meta,
            ms_shells,
            ms_subagents,
        );
    }

    Some(detail)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// What this desktop calls itself to a phone: the QR `name`, `/pair`'s and the heartbeat's
/// `server_name` (§6.3). A phone paired with several desktops names each pairing by this until
/// the human renames it, so it must tell computers apart — "maiTerm" on every one did not.
/// macOS's Computer Name ("Darryl's Mac Studio") is what its owner recognises; elsewhere the host
/// name without a `.local`. LAN-only: the relay never sees it (pushes carry the phone's own name).
fn machine_name() -> String {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        #[cfg(target_os = "macos")]
        if let Ok(out) = std::process::Command::new("/usr/sbin/scutil").args(["--get", "ComputerName"]).output() {
            let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if out.status.success() && !name.is_empty() {
                return name;
            }
        }
        sysinfo::System::host_name()
            .map(|h| h.trim().trim_end_matches(".local").to_string())
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| "maiTerm".to_string())
    })
    .clone()
}

/// Mint a one-time pairing code (120s TTL) and build the QR payload the desktop displays for
/// scanning. Errors if the listener isn't running yet (no fp/port published).
pub fn create_pairing(app: &Arc<AppState>) -> Result<Value, String> {
    let (fp, port) = app
        .mailink_info
        .read()
        .clone()
        .ok_or("maiLink listener is not running")?;
    let code = gen_token(8).to_uppercase();
    app.mailink_pairing_codes.write().insert(
        code.clone(),
        std::time::Instant::now() + std::time::Duration::from_secs(120),
    );
    let host = local_ip().unwrap_or_else(|| "127.0.0.1".to_string());
    Ok(json!({
        "v": 1,
        "host": host,
        "port": port,
        "fp": fp,
        "code": code,
        "name": machine_name(),
    }))
}

fn gen_token(n: usize) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    use rand::Rng;
    let mut rng = rand::thread_rng();
    (0..n)
        .map(|_| CHARS[rng.gen_range(0..CHARS.len())] as char)
        .collect()
}

/// Best-effort primary LAN IPv4, resolved via the routing table (no packets sent).
fn local_ip() -> Option<String> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    sock.local_addr().ok().map(|a| a.ip().to_string())
}

/// Default shared push relay (Flexmark-operated Cloudflare worker). maiLink is multi-tenant:
/// every install points here by default so the doorbell works with zero config. A user can
/// override it via Preferences.mailink_relay_url (e.g. to self-host). See docs/mailink-protocol.md
/// §6.1.
const DEFAULT_MAILINK_RELAY_URL: &str = "https://updates.maiterm.dev/push";

/// Global doorbell trigger. Every ~2s: when a maiLink-native tab transitions INTO an
/// attention state (permission / idle-done) AND no phone holds a live WS (uncovered), POST a
/// content-free wake to the relay for each paired device that registered a push token + relay
/// capability. The shared relay (Cloudflare worker) verifies the capability, signs, and forwards
/// to APNs/FCM; the phone wakes and pulls the real content over LAN. See docs/mailink-protocol.md
/// §6. No-op while no such device exists.
async fn doorbell_loop(app: Arc<AppState>) {
    let client = reqwest::Client::new();
    // tab_id → (last observed attn_key, whether it had a tracked session then). Both halves are
    // load-bearing — see `rings_attention`: the first sighting of a tab baselines silently, and so
    // does the tab's session row first appearing, which is a registration edge rather than a
    // finished turn.
    let mut last: HashMap<String, (String, bool)> = HashMap::new();
    // v0.16: every task question / watch script seen waiting, on ANY tab, and when last seen. Keyed
    // by the wait, never by its tab: a reload mints the tab a new id first and moves its tasks
    // and follow-ups onto it later, so a per-tab comparison saw them arrive on the new tab and
    // rang for something that had been waiting all along (review of 7e4fc49).
    let mut seen_asks: HashMap<String, u64> = HashMap::new();
    let mut seen_scripts: HashMap<String, u64> = HashMap::new();
    // tab_id → when it last rang for a wait (`waiting_ring_due`). Cleared while a phone is
    // connected: once the human has looked, the next ask is news again.
    let mut last_waiting_ring: HashMap<String, u64> = HashMap::new();
    let mut ticker = tokio::time::interval(std::time::Duration::from_millis(2000));
    // Anything queued for a loop that wasn't running is stale by definition — an escalation
    // raised while maiLink was off has been sitting on the desktop board since. Discard, don't
    // burst.
    let stale = overlord::take_pending_rings(&app).len();
    if stale > 0 {
        log::info!("[maiLink] doorbell: discarded {stale} escalation ring(s) queued while the loop was down");
    }
    loop {
        ticker.tick().await;
        // Stop ringing once the bridge is disabled (runtime toggle clears mailink_info). A fresh
        // enable spawns a new loop, so this one can exit cleanly.
        if app.mailink_info.read().is_none() {
            break;
        }
        // The relay URL is baked in (shared infra); an explicit pref overrides it for self-hosters.
        let relay_url = {
            let p = &app.app_data.read().preferences;
            p.mailink_relay_url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| DEFAULT_MAILINK_RELAY_URL.to_string())
        };
        // Covered if a phone is connected now, OR one disconnected within the grace window (its
        // WS may just be blipping while foregrounded — don't ring on that momentary count==0).
        let covered = ws_covered(
            app.mailink_ws_count
                .load(std::sync::atomic::Ordering::SeqCst)
                > 0,
            app.mailink_ws_last_drop_ms
                .load(std::sync::atomic::Ordering::SeqCst),
            now_ms(),
        );
        let tick_ms = now_ms();
        if covered {
            last_waiting_ring.clear();
        }
        last_waiting_ring.retain(|_, at| tick_ms.saturating_sub(*at) < WAITING_RING_COLLAPSE_MS);

        // Overlord escalations queued by the publish path (mailink/overlord.rs) — rung HERE
        // because this loop is what knows coverage and holds the relay client. Covered means a
        // phone holds the WS and got the snapshot frame, so the ring is dropped, same as every
        // attention edge below. `kind:"escalation"` is new to the relay: it falls back to
        // "Needs you" at time-sensitive until the relay's copy table learns the word, which is
        // the fallback direction that made adding a kind before a relay deploy safe.
        for (tab_id, title, kind) in overlord::take_pending_rings(&app) {
            if !covered && ring_due(&app, &mut last_waiting_ring, &tab_id, kind, tick_ms) {
                ring_devices(&client, &app, &relay_url, &tab_id, &title, kind).await;
            }
        }

        // Summaries only — the doorbell consumes tabId/title/state/prompt and nothing else, and
        // this loop runs forever at 2s whether or not a phone exists (being UNcovered is exactly
        // when it must ring). The full build_chats here was the fixed-interval "chat-list storm":
        // scrollback + per-tab transcript reads for 100 tabs, every 2s, holding the scrollback
        // mutex ~40% of wall-clock so every human-initiated fetch queued behind it.
        let (chats, interrupted_tabs) = build_chat_summaries_with_interrupted(&app);
        // v0.16: what waits on the human without moving the tab's prompt — a task question, a
        // watch script to allow. Rung for a key not seen last tick, never for a count: one
        // answered and another asked inside a tick leaves the count where it was.
        let mut asks = board::ask_keys_by_tab(&app);
        let mut scripts = follow_ups::waiting_ids_by_tab(&app);
        seen_asks.retain(|_, at| tick_ms.saturating_sub(*at) < WAIT_SEEN_TTL_MS);
        seen_scripts.retain(|_, at| tick_ms.saturating_sub(*at) < WAIT_SEEN_TTL_MS);
        let mut current = std::collections::HashSet::new();
        for c in &chats {
            let tab = c["tabId"].as_str().unwrap_or_default().to_string();
            let tab_asks = asks.remove(&tab).unwrap_or_default();
            let tab_scripts = scripts.remove(&tab).unwrap_or_default();
            // A tab's first sighting records what it holds without ringing, like the attention
            // key: what was already waiting when maiLink came up (or the tab became designated)
            // is not news. `last` is filled further down this iteration, so this is last tick's.
            let first_sighting = !last.contains_key(&tab);
            let new_ask = note_waits(first_sighting, &tab_asks, &mut seen_asks, tick_ms);
            let new_script = note_waits(first_sighting, &tab_scripts, &mut seen_scripts, tick_ms);
            if !covered {
                let title = c["title"].as_str().unwrap_or_default();
                if new_ask && ring_due(&app, &mut last_waiting_ring, &tab, "ask", tick_ms) {
                    ring_devices(&client, &app, &relay_url, &tab, title, "ask").await;
                }
                if new_script && ring_due(&app, &mut last_waiting_ring, &tab, "script", tick_ms) {
                    ring_devices(&client, &app, &relay_url, &tab, title, "script").await;
                }
            }
            let key = attn_key(
                c["state"].as_str().unwrap_or_default(),
                c["prompt"].as_str(),
            );
            let title = c["title"].as_str().unwrap_or_default().to_string();
            let reg = c["registered"].as_bool().unwrap_or(true);
            current.insert(tab.clone());
            let prev = last.insert(tab.clone(), (key.clone(), reg));

            // Fire only on an announceable edge, while uncovered — see `rings_attention`.
            if covered {
                continue;
            }
            let (prev_key, prev_reg) = match &prev {
                Some((k, r)) => (Some(k.as_str()), *r),
                None => (None, false),
            };
            if rings_attention(prev_key, prev_reg, &key, reg) {
                // Distinguish an open AskUserQuestion (state coincides with "permission") from a
                // real approval prompt so the push line/route matches what the card will show.
                let kind = match current_prompt(&app, &tab) {
                    Some(("question", _, _)) => "question",
                    Some(_) => "permission",
                    None => "idle_done",
                };
                // Pressing Esc (`Interrupt`) cancels a turn on the desktop; it must never fire a
                // phantom `"Finished"` (`idle_done`) push even if an earlier turn completed.
                if !(kind == "idle_done" && interrupted_tabs.contains(&tab))
                    && ring_due(&app, &mut last_waiting_ring, &tab, kind, tick_ms)
                {
                    ring_devices(&client, &app, &relay_url, &tab, &title, kind).await;
                }
            }
        }
        last.retain(|k, _| current.contains(k));
    }
}

/// How long a wait the doorbell has seen is remembered after it was last seen anywhere: longer
/// than any reload's gap between minting the new tab and moving the wait onto it (an account
/// switch reloads many tabs back to back).
const WAIT_SEEN_TTL_MS: u64 = 10 * 60 * 1000;

/// Record a tab's waits as seen now. True when one of them is NEW — not seen on any tab within
/// the TTL — and this isn't the tab's first sighting, which only records.
fn note_waits(first_sighting: bool, keys: &HashSet<String>, seen: &mut HashMap<String, u64>, now: u64) -> bool {
    let mut new = false;
    for k in keys {
        if seen.insert(k.clone(), now).is_none() && !first_sighting {
            new = true;
        }
    }
    new
}

/// How long after a tab rang for something waiting on the human another such ring is dropped.
/// Agents ask one thing through two channels in one breath — a task blocker plus their own
/// question dialog, or a blocker plus an escalation — and each channel rings: two pushes for
/// one question, seen up to 24 s apart. One push reaches the chat, which shows all of it.
const WAITING_RING_COLLAPSE_MS: u64 = 30_000;

/// Whether a ring for `tab` goes out: never for a Hive worker's prompt its coordinator answers
/// (docs/hive.md §4.7), and asked BEFORE `waiting_ring_due` records the tab, or a ring nobody
/// heard would collapse the human's own prompt right after it.
fn ring_due(app: &AppState, last: &mut HashMap<String, u64>, tab: &str, kind: &str, now: u64) -> bool {
    ring_due_unless(crate::hive::owns_prompt(&app.app_data.read(), tab, kind), last, tab, kind, now)
}

fn ring_due_unless(coordinator_owns: bool, last: &mut HashMap<String, u64>, tab: &str, kind: &str, now: u64) -> bool {
    if coordinator_owns {
        log::debug!("[maiLink] doorbell: tab {tab}'s {kind} is its Hive coordinator's, no push");
        return false;
    }
    waiting_ring_due(last, tab, kind, now)
}

/// Whether a waiting ring (anything but `idle_done`) for `tab` goes out, recording it if so.
/// `idle_done` always rings and is not recorded: "finished" is not a second ask.
fn waiting_ring_due(last: &mut HashMap<String, u64>, tab: &str, kind: &str, now: u64) -> bool {
    // `queue` (v0.32) is an FYI too: a queue that finished must not hush the ask that follows.
    if kind == "idle_done" || kind == "queue" {
        return true;
    }
    if last.get(tab).is_some_and(|at| now.saturating_sub(*at) < WAITING_RING_COLLAPSE_MS) {
        log::info!("[maiLink] doorbell: tab {tab} rang for a wait under {}s ago, no second push ({kind})", WAITING_RING_COLLAPSE_MS / 1000);
        return false;
    }
    last.insert(tab.to_string(), now);
    true
}

/// One ring's body for the relay. `server_fp` and `server_name` are left out when there is none,
/// so an older relay and a single-pairing phone see exactly the old shape.
#[allow(clippy::too_many_arguments)]
fn ring_body(
    push_token: &str,
    platform: &str,
    env: Option<String>,
    cap: &str,
    tab_id: &str,
    kind: &str,
    title: &str,
    server_fp: Option<&str>,
    server_name: Option<&str>,
) -> Value {
    let mut body = json!({
        "push_token": push_token,
        "platform": platform,
        "env": env,
        "cap": cap,
        "tab_id": tab_id,
        "kind": kind,
        "title": title,
    });
    if let Some(fp) = server_fp {
        body["server_fp"] = json!(fp);
    }
    if let Some(name) = server_name {
        body["server_name"] = json!(name);
    }
    body
}

/// A push's title: "Workspace / Tab". The tab alone when its workspace is unknown (a window-level
/// Overlord ring), unnamed, or already the tab's name.
fn push_title(workspace: Option<&str>, tab_title: &str) -> String {
    match workspace.map(str::trim) {
        Some(ws) if !ws.is_empty() && ws != tab_title.trim() => {
            if tab_title.trim().is_empty() {
                ws.to_string()
            } else {
                format!("{ws} / {tab_title}")
            }
        }
        _ => tab_title.to_string(),
    }
}

/// POST the content-free wake to the shared relay, once per paired device that registered BOTH a
/// push token and a relay capability (without the cap the multi-tenant relay rejects the wake).
/// Payload carries ONLY {push_token, platform, env, cap, tab_id, kind, title, server_fp} and,
/// when the phone gave one, `server_name` — never terminal content (docs §6: content-light
/// boundary; tab title + kind are allowed). `server_fp` is this desktop's pinned fingerprint, so
/// a phone paired with several desktops opens the tap on the one that rang (§6.3).
async fn ring_devices(
    client: &reqwest::Client,
    app: &Arc<AppState>,
    url: &str,
    tab_id: &str,
    title: &str,
    kind: &str,
) {
    // A muted tab or workspace pushes nothing (docs/mute.md). Like a device's own mutes, only
    // the push: the phone still sees the wait over the WS and in the chat list.
    if app.app_data.read().tab_muted(tab_id) {
        log::debug!("[maiLink] doorbell: tab {tab_id} is muted, no push ({kind})");
        return;
    }
    // The alert names the chat as "Workspace / Tab": tab names repeat across workspaces
    // ("core", "Claude Code"), and the alert is all the human has to tell them apart.
    let workspace = app
        .app_data
        .read()
        .windows
        .iter()
        .flat_map(|w| &w.workspaces)
        .find(|ws| ws.panes.iter().flat_map(|p| &p.tabs).any(|t| t.id == tab_id))
        .map(|ws| ws.name.clone());
    let title = &push_title(workspace.as_deref(), title);
    let server_fp = app.mailink_info.read().as_ref().map(|(fp, _)| fp.clone());
    let targets: Vec<(String, String, Option<String>, String, Option<String>)> = app
        .app_data
        .read()
        .preferences
        .mailink_devices
        .iter()
        // A device that muted this kind is skipped (§6.2). Only the push: the attention it
        // stands for still reaches every phone over the WS and the chat list.
        .filter(|d| !d.push_mute.iter().any(|m| m == kind))
        .filter_map(|d| match (d.push_token.as_ref(), d.push_cap.as_ref()) {
            (Some(t), Some(cap)) => Some((
                t.clone(),
                d.push_platform.clone().unwrap_or_else(|| "apns".to_string()),
                d.push_env.clone(),
                cap.clone(),
                d.alert_name.clone(),
            )),
            _ => None,
        })
        .collect();

    for (push_token, platform, env, cap, alert_name) in targets {
        let body = ring_body(&push_token, &platform, env, &cap, tab_id, kind, title, server_fp.as_deref(), alert_name.as_deref());
        match client.post(url).json(&body).send().await {
            Ok(resp) => log::info!(
                "[maiLink] doorbell → {platform} for tab {tab_id} ({kind}): {}",
                resp.status()
            ),
            Err(e) => log::warn!("[maiLink] doorbell POST failed: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_push_title_names_the_workspace_before_the_tab() {
        assert_eq!(push_title(Some("maiTerm"), "core"), "maiTerm / core");
        // No workspace (a window-level ring), an unnamed one, or one named like the tab.
        assert_eq!(push_title(None, "Overlord"), "Overlord");
        assert_eq!(push_title(Some("  "), "core"), "core");
        assert_eq!(push_title(Some("core"), "core"), "core");
        assert_eq!(push_title(Some("maiTerm"), ""), "maiTerm");
    }

    #[test]
    fn a_directive_is_found_in_its_own_turn_however_it_was_wrapped() {
        let d = "[Overlord] Relaying Darryl's answer:\n  please install the cron";
        // Typed whole, or reflowed into one line by the runtime.
        assert!(prompt_matches(d, d));
        assert!(prompt_matches(d, "[Overlord] Relaying Darryl's answer: please install the cron"));
        // Folded into a turn with a prefix the runtime added.
        assert!(prompt_matches(d, "⟦queued⟧ [Overlord] Relaying Darryl's answer: please   install the cron"));
        // Another message is not it, and an empty directive matches nothing.
        assert!(!prompt_matches(d, "please install the cron"));
        assert!(!prompt_matches("   ", "anything"));
    }

    /// `/keys` sends all of a list or none of it: one unknown name must not leave the phone
    /// having pressed the keys before it.
    #[test]
    fn a_keys_list_is_all_known_or_rejected_whole() {
        let ok = vec!["down".to_string(), "enter".to_string()];
        assert_eq!(validate_keys(&ok), Ok(vec!["down", "enter"]));
        assert!(validate_keys(&["down".to_string(), "ctrl-c".to_string()]).is_err());
        assert!(validate_keys(&[]).is_err());
        assert!(validate_keys(&vec!["space".to_string(); MAX_KEYS_PER_REQUEST + 1]).is_err());
        // Every allowlisted name has bytes, in both cursor modes.
        for k in NAMED_KEYS {
            assert!(key_bytes(k, false).is_some() && key_bytes(k, true).is_some(), "{k}");
        }
        assert_eq!(key_bytes("down", false), Some(&b"\x1b[B"[..]), "the byte verified against the trust dialog");
        assert_eq!(key_bytes("down", true), Some(&b"\x1bOB"[..]), "DECCKM application mode");
    }

    /// A mute the desktop doesn't recognise is KEPT — it is a newer phone's word, and dropping it
    /// would make the two fight. Only blanks and repeats go.
    #[test]
    fn push_mutes_keep_unknown_kinds_and_drop_blanks_and_repeats() {
        let got = normalize_mutes(vec![
            "idle_done".into(),
            " idle_done ".into(),
            "".into(),
            "   ".into(),
            "some_future_kind".into(),
            "permission".into(),
        ]);
        assert_eq!(got, vec!["idle_done", "some_future_kind", "permission"]);
        let body = push_prefs_json(&got);
        assert_eq!(body["kinds"].as_array().unwrap().len(), DOORBELL_KINDS.len());
        assert_eq!(body["muted"][1], "some_future_kind");
    }

    /// A suspended tab with no transcript and no scrollback row used to answer `now` — a
    /// months-old tab reading as "just active" on every GET, walking forward with the clock.
    #[test]
    fn a_suspended_tab_with_no_other_signal_answers_its_suspend_time_not_now() {
        let app = AppState::new();
        let (suspended, fresh) = {
            let mut data = app.app_data.write();
            let mut win = crate::state::WindowData::new("main".into());
            let mut ws = crate::state::Workspace::new("Proj".into());
            let mut second = ws.panes[0].tabs[0].clone();
            second.id = "fresh-tab".into();
            ws.panes[0].tabs[0].suspended_at = Some("2026-07-15T16:50:37Z".into());
            let suspended = ws.panes[0].tabs[0].id.clone();
            ws.panes[0].tabs.push(second);
            win.workspaces.push(ws);
            data.windows.push(win);
            (suspended, "fresh-tab".to_string())
        };
        let now = 1_790_000_000_000;
        assert_eq!(
            last_activity_ts(&app, &suspended, None, now),
            transcript::rfc3339_to_ms("2026-07-15T16:50:37Z") as u64,
        );
        // A scrollback row still wins over the suspend time — it is the later, real signal.
        assert_eq!(last_activity_ts(&app, &suspended, Some(42), now), 42);
        // And a genuinely new tab is still "just now".
        assert_eq!(last_activity_ts(&app, &fresh, None, now), now);
    }

    /// Drive the real router with a JSON body of `body_len` bytes and report the status.
    /// The token is deliberately wrong, so a body that survives the extractor lands on
    /// `authorize` and returns 401 — nothing is ever injected into a PTY. That makes
    /// 413-vs-401 a clean read on "rejected before the handler" vs "reached the handler".
    async fn post_message_status(body_len: usize) -> StatusCode {
        use tower::ServiceExt as _;

        let api = ApiState {
            app: Arc::new(AppState::new()),
            app_handle: None,
            server_name: "maiTerm".to_string(),
            fingerprint: "sha256/test".to_string(),
            dev_token: "correct-token".to_string(),
        };
        // {"text":"<pad>"} padded to exactly body_len bytes.
        let prefix = br#"{"text":""#;
        let suffix = br#""}"#;
        let pad = body_len - prefix.len() - suffix.len();
        let mut body = Vec::with_capacity(body_len);
        body.extend_from_slice(prefix);
        body.resize(prefix.len() + pad, b'x');
        body.extend_from_slice(suffix);
        assert_eq!(body.len(), body_len);

        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/mailink/v1/chats/no-such-tab/message")
            .header("content-type", "application/json")
            .header("authorization", "Bearer wrong-token")
            .body(axum::body::Body::from(body))
            .unwrap();

        build_router(api).oneshot(req).await.unwrap().status()
    }

    /// Regression: the message route carries base64 images inline, so axum's 2 MiB default
    /// body limit rejected a realistic 6-image batch at the extractor — before the handler
    /// ran, hence no log line and a generic "Failed to send" on the phone. Bodies well past
    /// 2 MiB must now reach the handler.
    #[tokio::test]
    async fn message_route_accepts_bodies_past_axum_default_limit() {
        // Control: comfortably under the old 2 MiB default — always reached the handler.
        assert_eq!(post_message_status(1_500_000).await, StatusCode::UNAUTHORIZED);

        // The regression: these are the sizes that used to 413.
        for len in [3 * 1024 * 1024, 8 * 1024 * 1024] {
            assert_eq!(
                post_message_status(len).await,
                StatusCode::UNAUTHORIZED,
                "{len}-byte body should reach the handler, not 413 at the extractor",
            );
        }

        // The new ceiling still holds: past MAX_MESSAGE_BODY_BYTES we do reject.
        assert_eq!(
            post_message_status(MAX_MESSAGE_BODY_BYTES + 1024).await,
            StatusCode::PAYLOAD_TOO_LARGE,
        );
    }

    /// The other routes have no reason to accept large bodies; they keep the tight default.
    #[tokio::test]
    async fn other_routes_keep_the_default_limit() {
        use tower::ServiceExt as _;

        let api = ApiState {
            app: Arc::new(AppState::new()),
            app_handle: None,
            server_name: "maiTerm".to_string(),
            fingerprint: "sha256/test".to_string(),
            dev_token: "correct-token".to_string(),
        };
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/mailink/v1/chats/no-such-tab/respond")
            .header("content-type", "application/json")
            .header("authorization", "Bearer wrong-token")
            .body(axum::body::Body::from(vec![b'x'; 3 * 1024 * 1024]))
            .unwrap();
        let status = build_router(api).oneshot(req).await.unwrap().status();
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    }

    /// Any local agent can read the dev token, so the routes that stand for the human's answer
    /// refuse it: an agent must not answer another tab's permission prompt or a task's blocker.
    #[tokio::test]
    async fn the_dev_token_cannot_answer_for_the_human() {
        use tower::ServiceExt as _;

        let api = ApiState {
            app: Arc::new(AppState::new()),
            app_handle: None,
            server_name: "maiTerm".to_string(),
            fingerprint: "sha256/test".to_string(),
            dev_token: "dev-token".to_string(),
        };
        for (uri, body) in [
            ("/mailink/v1/chats/some-tab/respond", r#"{"choice":"1"}"#),
            ("/mailink/v1/tasks/some-task/answer", r#"{"askedAt":"x","option":0}"#),
            ("/mailink/v1/tasks/some-task/dismiss", r#"{"askedAt":"x"}"#),
            ("/mailink/v1/tasks/some-task/check", r#"{"ok":true}"#),
            ("/mailink/v1/requests/some-request/approve", ""),
            ("/mailink/v1/chats/some-tab/auto-continue", r#"{"on":true}"#),
            ("/mailink/v1/chats/some-tab/stop-after", r#"{"taskId":null}"#),
        ] {
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .header("authorization", "Bearer dev-token")
                .body(axum::body::Body::from(body))
                .unwrap();
            let status = build_router(api.clone()).oneshot(req).await.unwrap().status();
            assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
        }
    }

    /// v0.32: where a phone's auto-continue write may go, and the refusals decided in Rust.
    #[test]
    fn auto_continue_writes_reach_only_a_strip_tab_in_a_live_workspace() {
        use crate::state::workspace::{Task, WindowData, Workspace};
        let app = AppState::new();
        let (tab, other, hidden) = {
            let mut data = app.app_data.write();
            data.preferences.mailink_expose_all = true;
            let mut win = WindowData::new("main".into());
            let mut ws = Workspace::new("Proj".into());
            let tab = ws.panes[0].tabs[0].id.clone();
            ws.panes[0].tabs[0].runtime = Some(AgentRuntime::Claude);
            ws.panes[0].tabs[0].auto_continue = true;
            ws.panes[0].tabs[0].stop_after = Some("mine".into());
            let mut svc = crate::state::workspace::Tab::new("dev server".into());
            svc.runtime = Some(AgentRuntime::Claude);
            svc.service_id = Some("svc".into());
            let hidden = svc.id.clone();
            ws.panes[0].tabs.push(svc);
            let task = |id: &str, tab: &str| {
                let mut t: Task = serde_json::from_value(json!({
                    "id": id, "title": id, "status": "todo", "origin": "human",
                    "created_at": "", "updated_at": ""
                }))
                .unwrap();
                t.tab_id = Some(tab.into());
                t
            };
            ws.tasks.push(task("mine", &tab));
            ws.tasks.push(task("theirs", "another-tab"));
            win.workspaces.push(ws);
            let mut parked = Workspace::new("Parked".into());
            parked.suspended = true;
            parked.panes[0].tabs[0].runtime = Some(AgentRuntime::Claude);
            let other = parked.panes[0].tabs[0].id.clone();
            win.workspaces.push(parked);
            data.windows.push(win);
            (tab, other, hidden)
        };
        assert_eq!(auto_continue_target(&app, &tab, None).unwrap(), "main");
        assert_eq!(auto_continue_target(&app, &tab, Some("mine")).unwrap(), "main");
        let code = |r: Result<String, Refusal>| {
            let (status, body) = r.unwrap_err();
            (status, body.0["error"].as_str().unwrap().to_string())
        };
        assert_eq!(code(auto_continue_target(&app, &tab, Some("theirs"))), (StatusCode::BAD_REQUEST, "not_this_tabs_task".into()));
        assert_eq!(code(auto_continue_target(&app, &tab, Some("nope"))), (StatusCode::BAD_REQUEST, "not_this_tabs_task".into()));
        assert_eq!(code(auto_continue_target(&app, "nope", None)), (StatusCode::NOT_FOUND, "unknown_tab".into()));
        assert_eq!(code(auto_continue_target(&app, &hidden, None)), (StatusCode::CONFLICT, "hidden_tab".into()));
        assert_eq!(code(auto_continue_target(&app, &other, None)), (StatusCode::CONFLICT, "workspace_suspended".into()));

        // The roster carries the switch, the line and the published note.
        queue::publish("main", HashMap::from([(tab.clone(), "Paused: x".to_string())]));
        let chats = build_chat_summaries(&app);
        let c = chats.iter().find(|c| c["tabId"] == tab.as_str()).unwrap();
        assert_eq!((c["autoContinue"].as_bool(), c["stopAfter"].as_str(), c["queueNote"].as_str()), (Some(true), Some("mine"), Some("Paused: x")));
        let k0 = queue_key(c);
        app.app_data.write().windows[0].workspaces[0].panes[0].tabs[0].auto_continue = false;
        let chats = build_chat_summaries(&app);
        let c = chats.iter().find(|c| c["tabId"] == tab.as_str()).unwrap();
        assert_ne!(queue_key(c), k0, "switching off is a roster change the phone hears");
        let o = chats.iter().find(|c| c["tabId"] == other.as_str()).unwrap();
        assert_eq!((o["autoContinue"].as_bool(), o["stopAfter"].is_null(), o["queueNote"].is_null()), (Some(false), true, true));
    }

    #[test]
    fn a_queue_ring_is_an_fyi_that_never_hushes_an_ask() {
        let mut last = HashMap::new();
        assert!(waiting_ring_due(&mut last, "t", "queue", 1_000));
        assert!(waiting_ring_due(&mut last, "t", "ask", 2_000), "a queue ring does not collapse the ask after it");
        assert!(waiting_ring_due(&mut last, "t", "queue", 3_000), "and an ask does not hush the queue ring");
        assert!(DOORBELL_KINDS.contains(&"queue"));
    }

    #[test]
    fn normalize_tab_title_trims_rejects_empty_and_caps_length() {
        // trims surrounding whitespace
        assert_eq!(normalize_tab_title("  deploy box  ").as_deref(), Some("deploy box"));
        // empty / whitespace-only → None (handler turns this into 400)
        assert_eq!(normalize_tab_title(""), None);
        assert_eq!(normalize_tab_title("   \t\n "), None);
        // capped by CHAR count, and the cap never splits a multibyte code point
        let long = "é".repeat(MAX_TAB_TITLE_CHARS + 40);
        let out = normalize_tab_title(&long).unwrap();
        assert_eq!(out.chars().count(), MAX_TAB_TITLE_CHARS);
        assert!(out.chars().all(|c| c == 'é'), "must not split a multibyte grapheme");
    }

    /// The one subtle, breakage-prone property: our PEM→DER extraction (which feeds the
    /// pinned fingerprint) must yield the exact bytes `openssl x509 -outform DER` produces.
    /// A mismatch silently breaks pairing. Skips gracefully if openssl is unavailable.
    #[test]
    fn pem_to_der_matches_openssl() {
        let certified =
            rcgen::generate_simple_self_signed(vec!["maiterm-mailink".to_string()]).unwrap();
        let cert_pem = certified.cert.pem();
        let my_der = pem_to_der(&cert_pem);
        assert!(!my_der.is_empty(), "pem_to_der returned empty");

        // fingerprint is well-formed regardless of openssl availability
        let fp = fingerprint_of_pem(&cert_pem);
        assert!(fp.starts_with("sha256/"));
        assert!(fp.len() > "sha256/".len() + 40);

        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let pem_path = dir.join(format!("mailink-test-{pid}.pem"));
        let der_path = dir.join(format!("mailink-test-{pid}.der"));
        std::fs::write(&pem_path, &cert_pem).unwrap();

        let out = std::process::Command::new("openssl")
            .args([
                "x509",
                "-in",
                pem_path.to_str().unwrap(),
                "-outform",
                "DER",
                "-out",
                der_path.to_str().unwrap(),
            ])
            .output();
        let _ = std::fs::remove_file(&pem_path);

        match out {
            Ok(o) if o.status.success() => {
                let openssl_der = std::fs::read(&der_path).unwrap();
                let _ = std::fs::remove_file(&der_path);
                assert_eq!(
                    my_der, openssl_der,
                    "pem_to_der must equal openssl -outform DER (pin would mismatch otherwise)"
                );
            }
            _ => {
                let _ = std::fs::remove_file(&der_path);
                eprintln!("[mailink test] openssl unavailable — skipped DER cross-check");
            }
        }
    }

    #[test]
    fn ws_coverage_grace_window() {
        let now = 100_000u64;
        // A live WS is always covered, regardless of drop time.
        assert!(ws_covered(true, 0, now));
        assert!(ws_covered(true, now, now));
        // No WS and never dropped ⇒ uncovered (a real, un-covered attention should ring).
        assert!(!ws_covered(false, 0, now));
        // No WS but dropped just now / within grace ⇒ still covered (absorb the blip).
        assert!(ws_covered(false, now, now));
        assert!(ws_covered(false, now - (WS_COVERAGE_GRACE_MS - 1), now));
        // No WS and the drop is older than the grace ⇒ uncovered again (phone really left).
        assert!(!ws_covered(false, now - WS_COVERAGE_GRACE_MS, now));
        assert!(!ws_covered(false, now - 60_000, now));
    }

    #[test]
    fn model_display_and_context_limit() {
        assert_eq!(display_model("claude-opus-4-8[1m]"), "Opus 4.8");
        assert_eq!(display_model("claude-opus-4-8"), "Opus 4.8");
        assert_eq!(display_model("claude-sonnet-4-5"), "Sonnet 4.5");
        assert_eq!(display_model("claude-haiku-4-5-20251001"), "Haiku 4.5.20251001");
        assert_eq!(display_model("opus-4-8-1m"), "Opus 4.8");
        assert_eq!(display_model("claude-opus-5[1m]"), "Opus 5");
        assert_eq!(display_model("claude-opus-5"), "Opus 5");
        // 1M-context variants vs the 200k default. The marker resolves 1M outright…
        assert_eq!(context_limit_for("claude-opus-4-8[1m]", 0), 1_000_000);
        assert_eq!(context_limit_for("claude-opus-4-8-1m", 0), 1_000_000);
        // …and the assumed-1M ids resolve without one, since the transcript id never carries it.
        assert_eq!(context_limit_for("claude-opus-4-8", 0), 1_000_000);
        assert_eq!(context_limit_for("claude-opus-5", 0), 1_000_000);
        // Both spellings Fable actually uses in live transcripts. Missing these read a 200k gauge
        // on a 1M session, pegging it at ~100% until the observed-tokens backstop tripped.
        assert_eq!(context_limit_for("claude-fable-5", 0), 1_000_000);
        assert_eq!(context_limit_for("claude-fable-5-1", 0), 1_000_000);
        // The 5.5 models are 1M with no marker at all (Claude Code's catalog, 2.1.312).
        assert_eq!(context_limit_for("claude-opus-5-5", 0), 1_000_000);
        assert_eq!(context_limit_for("claude-sonnet-5-5", 0), 1_000_000);
        assert_eq!(context_limit_for("claude-haiku-5-5", 0), 1_000_000);
        // Everything else defaults to 200k — including other Opus releases, which a blanket
        // "any opus is 1M" rule would have wrongly promoted.
        assert_eq!(context_limit_for("claude-sonnet-4-5", 0), 200_000);
        assert_eq!(context_limit_for("claude-opus-4-7", 0), 200_000);
        // Backstop: an unrecognized model already past 200k is definitively on a bigger window,
        // so the gauge self-corrects instead of pegging at 100% forever.
        assert_eq!(context_limit_for("claude-something-new", 200_000), 200_000);
        assert_eq!(context_limit_for("claude-something-new", 200_001), 1_000_000);
    }

    #[test]
    fn a_tab_coming_up_after_a_restart_must_not_ring_finished() {
        let dormant = attn_key("dormant", None);
        let active = attn_key("active", None);
        let idle = attn_key("idle", None);

        // THE REPORTED STORM. `agent_sessions` is in-memory, so at launch every tab baselines
        // dormant + unregistered; seconds later its SessionStart hook inserts a row that maps to
        // "idle". That is a textbook transition into attention, and the desktop having been down
        // means nothing is `covered` — so every resumed tab rang "Agent finished" at once.
        assert!(!rings_attention(Some(&dormant), false, &idle, true));
        // Same edge from the live-agent fallback's "active" — also a registration edge.
        assert!(!rings_attention(Some(&active), false, &idle, true));

        // What must still ring: a real turn ending on a tab whose session row already existed.
        assert!(rings_attention(Some(&active), true, &idle, true));
        // ...and a prompt opening on one.
        assert!(rings_attention(Some(&active), true, &attn_key("permission", Some("permission")), true));
        assert!(rings_attention(Some(&active), true, &attn_key("active", Some("question")), true));

        // Unchanged guards: a first sighting baselines silently whatever its registration...
        assert!(!rings_attention(None, true, &idle, true));
        // ...and a tab that was ALREADY wanting a human doesn't re-ring.
        assert!(!rings_attention(Some(&idle), true, &idle, true));
        assert!(!rings_attention(Some(&idle), true, &attn_key("permission", Some("permission")), true));
        // Leaving attention is not an edge into it.
        assert!(!rings_attention(Some(&idle), true, &active, true));
    }

    /// Claude's workspace-trust dialog comes before any session, so the tab is unregistered on
    /// both sides of the edge. It must ring — a human is being asked, and from the phone nothing
    /// else will get this tab going. The storm guard above still holds, because a registration
    /// edge arrives with `registered` true.
    #[test]
    fn a_trust_dialog_on_an_unregistered_tab_rings() {
        let dormant = attn_key("dormant", None);
        let trust = attn_key("permission", Some("permission"));
        assert!(rings_attention(Some(&dormant), false, &trust, false));
        // First sighting still baselines — a restart finding a tab already at the dialog.
        assert!(!rings_attention(None, false, &trust, false));
        // And it rings once, not on every tick it stays open.
        assert!(!rings_attention(Some(&trust), false, &trust, false));
    }

    #[test]
    fn attn_key_transitions_cover_question_without_state_change() {
        // Plain states.
        assert!(!is_attn(&attn_key("active", None)));
        assert!(!is_attn(&attn_key("dormant", None)));
        assert!(is_attn(&attn_key("permission", Some("permission"))));
        assert!(is_attn(&attn_key("idle", None)));
        // The case the state-only diff missed: an AskUserQuestion opening while the session
        // state stays "active" (no coincident permission notification).
        assert!(is_attn(&attn_key("active", Some("question"))));
        // And the key CHANGES for that transition, so the tickers see it.
        assert_ne!(attn_key("active", None), attn_key("active", Some("question")));
        // permission → permission+question changes the key but stays attention-worthy
        // (no re-ring for the same underlying ask).
        assert_ne!(
            attn_key("permission", Some("permission")),
            attn_key("permission", Some("question"))
        );
        assert!(is_attn(&attn_key("permission", Some("question"))));
    }

    #[test]
    fn codex_permission_keys_match_the_offered_scope() {
        let screen = format!("{}\n{COMMAND_MENU}", super::CODEX_APPROVAL_HEADERS[0]);
        let menu = super::parse_codex_menu(&screen).unwrap();
        let labels = menu.labels();
        assert_eq!(labels.len(), 3);
        assert!(labels[1].contains("commands that start with"));
        assert_eq!(menu.key(labels[1]), Some('p'));
        assert_eq!(menu.key("1"), Some('y'));
        assert_eq!(menu.key("3"), Some('n'));
        for stale in ["2", "always", "Yes, don't ask again", "5", "unknown", ""] {
            assert_eq!(menu.key(stale), None);
        }
        let session = super::parse_codex_menu(&screen.replace("(p)", "(a)")).unwrap();
        assert_eq!(session.key("2"), Some('a'));
        let short = screen.lines().filter(|l| !l.contains("(p)")).collect::<Vec<_>>().join("\n").replace("3. No", "2. No");
        let short = super::parse_codex_menu(&short).unwrap();
        assert_eq!(short.labels(), ["Yes", "No"]);
        assert_eq!(short.key(labels[1]), None);
        assert_eq!(short.key("2"), None);
    }

    #[test]
    fn ask_deadline_is_version_and_setting_gated() {
        // The 60s timer existed ONLY in CC 2.1.198–2.1.199.
        assert_eq!(ask_deadline_ms(Some("2.1.197"), None), None);
        assert_eq!(ask_deadline_ms(Some("2.1.198"), None), Some(60_000));
        assert_eq!(ask_deadline_ms(Some("2.1.199"), Some("never")), Some(60_000)); // setting didn't exist yet
        // ≥ 2.1.200: opt-in via askUserQuestionTimeout; default (unset/"never") = no deadline.
        assert_eq!(ask_deadline_ms(Some("2.1.200"), None), None);
        assert_eq!(ask_deadline_ms(Some("2.1.200"), Some("never")), None);
        assert_eq!(ask_deadline_ms(Some("2.1.200"), Some("60s")), Some(60_000));
        assert_eq!(ask_deadline_ms(Some("2.1.201"), Some("5m")), Some(300_000));
        assert_eq!(ask_deadline_ms(Some("2.2.0"), Some("10m")), Some(600_000));
        assert_eq!(ask_deadline_ms(Some("2.2.0-beta1"), Some("garbage")), None);
        // Unknown version ⇒ no deadline (a false countdown expires a live question — worse
        // than a missing one, which degrades to stale-guard + composer fallback).
        assert_eq!(ask_deadline_ms(None, Some("60s")), None);
        assert_eq!(ask_deadline_ms(Some("weird"), Some("60s")), None);
    }

    // ─── Codex approval respondability (review C7) ───────────────────────────

    const COMMAND_MENU: &str = "\
    › 1. Yes, proceed (y)
      2. Yes, and don't ask again for commands that start with `pwd` (p)
      3. No, and tell Codex what to do differently (esc)

      Press enter to confirm or esc to cancel";

    #[test]
    fn codex_approval_requires_live_options_and_footer_during_automatic_review() {
        use super::viewport_shows_codex_approval as open;
        for header in super::CODEX_APPROVAL_HEADERS {
            assert!(!open(header));
            assert!(!open(&format!("    {header:?},\n› Ask Codex to do anything")));
            assert!(open(&format!("{header}\n{COMMAND_MENU}")));
        }
        let header = "Would you like to run the fol\nlowing command?";
        let menu = format!("{header}\n  $ pwd\n{COMMAND_MENU}");
        assert!(open(&menu));
        assert!(open(
            &menu
                .replace("› 1.", "  1.")
                .replace("  3.", "› 3.")
                .replace("esc to cancel", "esc to\n cancel")
        ));
        assert!(!open(&menu.replace("›", " ")));
        assert!(!open(&menu.replace("  2.", "› 2.")));
        assert!(!open(&menu.replace("(y)", "")));
        assert!(!open(&menu.replace("Press enter", "")));
        assert!(!open(&format!("{menu}\n› Ask Codex to do anything")));
        assert!(!open(COMMAND_MENU));
        assert!(!open(&format!(
            "{header}\n› 1. Yes\n  2. No\n  enter to submit | esc to cancel"
        )));
    }

    #[test]
    fn codex_connector_menu_requires_a_live_selection_and_submit_footer() {
        use super::viewport_shows_codex_approval as open;
        let menu = "  Field 1/1\n  Allow the fixture MCP server to\n  run tool \"sample\"?\n\
                        › 1. Allow   Run the tool and\n               continue\n\
                          2. Cancel  Cancel this tool call\n  enter to submit | esc to cancel";
        let parsed = super::parse_codex_menu(menu).unwrap();
        assert_eq!(parsed.labels(), ["Allow", "Cancel"]);
        assert_eq!(parsed.key("Allow"), Some('1'));
        assert_eq!(parsed.key("Cancel"), Some('2'));
        assert_eq!(parsed.key("No"), Some('2'));
        assert_eq!(parsed.key("2"), None);
        assert_eq!(parsed.key("always"), None);
        let moved = menu.replace("› 1.", "  1.").replace("2. Cancel", "› 2. Cancel");
        assert_eq!(super::parse_codex_menu(&moved).unwrap().key("Allow"), Some('1'));
        assert!(open(
            &menu.replace("› 1.", "  1.").replace("2. Cancel", "› 2. Cancel")
        ));
        assert!(open(&menu.replace("Run the tool and", "Allow this request and")));
        for label in ["Run the tool and continue", "Allow this request and continue"] {
            assert!(!open(label));
            assert!(!open(&format!(
                "  1. Allow {label}\n  2. Cancel\nenter to submit | esc to cancel"
            )));
        }
        assert!(!open(&menu.replace("Run the tool and", "Read docs and")));
        assert!(!open(&menu.replace("enter to submit", "")));
        assert!(!open(&format!("{menu}\nWorking (esc to interrupt)")));
    }

    #[test]
    fn codex_approval_follows_the_live_grid_through_scroll_and_dismissal() {
        use crate::terminal::{
            handle::TermDimensions,
            render::{screen_text, viewport_text},
        };
        use alacritty_terminal::{
            event::VoidListener,
            grid::Scroll,
            term::{Config, Term},
        };
        let size = TermDimensions { cols: 38, rows: 16 };
        let mut term = Term::new(
            Config {
                scrolling_history: 100,
                ..Config::default()
            },
            &size,
            VoidListener,
        );
        let mut vte: alacritty_terminal::vte::ansi::Processor = Default::default();
        let prompt = format!("{}\n{COMMAND_MENU}", super::CODEX_APPROVAL_HEADERS[0]).replace('\n', "\r\n");
        let output = "ordinary result\r\n".repeat(16);
        let open = super::viewport_shows_codex_approval;
        vte.advance(&mut term, output.as_bytes());
        vte.advance(&mut term, prompt.as_bytes());
        term.scroll_display(Scroll::Delta(16));
        assert!(open(&screen_text(&term)));
        assert!(!open(&viewport_text(&term)));
        term.scroll_display(Scroll::Bottom);
        vte.advance(&mut term, b"\r\n");
        vte.advance(&mut term, output.as_bytes());
        term.scroll_display(Scroll::Delta(17));
        assert!(!open(&screen_text(&term)));
        assert!(open(&viewport_text(&term)));
        term.scroll_display(Scroll::Bottom);
        vte.advance(&mut term, prompt.as_bytes());
        assert!(open(&screen_text(&term)));
        vte.advance(&mut term, b"\x1b[2J\x1b[HConversation interrupted");
        assert!(!open(&screen_text(&term)));
    }

    #[test]
    fn codex_permission_prompt_id_is_per_request() {
        use crate::state::app_state::{AgentSessionInfo, PendingApproval};
        let app = AppState::new();
        let mk = |tab: &str, rt: AgentRuntime, approvals: Vec<PendingApproval>| AgentSessionInfo {
            runtime: rt,
            tab_id: tab.to_string(),
            cwd: None,
            state: AgentSessionState::WaitingPermission,
            tool_name: None,
            tool_detail: None,
            pending_question: None,
            pending_question_at: None,
            pending_approvals: approvals,
            approval_seq: 0,
            recent_tool_calls: Vec::new(),
            claude_gate: Default::default(),
            model: None,
            transcript_path: None,
            finished_a_turn: false,
            interrupted: false,
            connection_id: None,
        };
        let approval = |seq: u64| PendingApproval {
            seq,
            turn_id: "turn-1".into(),
            tool_name: "Bash".into(),
            tool_use_id: Some(format!("exec-{seq}")),
            detail: None,
            description: None,
            requested_at: 0,
            announced: true,
        };
        {
            let mut s = app.agent_sessions.write();
            // Two outstanding approvals: the card must describe the OLDER one, which is what the
            // TUI is showing, and carry its seq so answering the retired one can't hit the newer.
            s.insert("sid-codex".into(), mk("tab-codex", AgentRuntime::Codex, vec![approval(4), approval(5)]));
            s.insert("sid-claude".into(), mk("tab-claude", AgentRuntime::Claude, vec![]));
        }
        assert_eq!(super::permission_prompt_id(&app, "tab-codex"), "p_tab-codex_4");
        // An earlier unannounced (guardian-reviewing) entry must not shadow a newer announced
        // entry whose overlay is actually on screen.
        {
            let mut s = app.agent_sessions.write();
            let mut unannounced = approval(3);
            unannounced.announced = false;
            s.get_mut("sid-codex").unwrap().pending_approvals.insert(0, unannounced);
        }
        assert_eq!(super::permission_prompt_id(&app, "tab-codex"), "p_tab-codex_4");
        // Claude files no approvals here. Its id comes from the dialog on screen, and this tab
        // has no terminal, so it falls back to the per-tab id.
        assert_eq!(super::permission_prompt_id(&app, "tab-claude"), "p_tab-claude");

        // `prompt_tool` (used by `getTabPrompt` / Overlord) must also read from `oldest_approval`
        // so a parallel tool overwriting or clearing `session.tool_name` / `tool_detail` never
        // corrupts the description of the Codex approval currently on screen.
        {
            let mut s = app.agent_sessions.write();
            let codex = s.get_mut("sid-codex").unwrap();
            codex.tool_name = Some("Read".into());
            codex.tool_detail = Some("unrelated.rs".into());
            codex.pending_approvals[1].tool_name = "Bash".into();
            codex.pending_approvals[1].detail = Some("rm -rf dist".into());
            codex.pending_approvals[1].description = Some("Remove dist folder".into());
        }
        assert_eq!(
            super::prompt_tool(&app, "tab-codex", AgentRuntime::Codex),
            (Some("Bash".into()), Some("Remove dist folder".into()))
        );
        // Non-Codex runtime must not read stale Codex pending_approvals.
        assert_eq!(
            super::prompt_tool(&app, "tab-codex", AgentRuntime::Claude),
            (None, None)
        );
    }

    #[test]
    fn codex_interrupted_turn_suppresses_idle_done_and_unread() {
        use crate::state::app_state::{AgentSessionInfo, AgentSessionState};
        let app = AppState::new();
        app.agent_sessions.write().insert(
            "sid-codex".into(),
            AgentSessionInfo {
                runtime: AgentRuntime::Codex,
                tab_id: "tab-codex".into(),
                cwd: None,
                state: AgentSessionState::WaitingInput,
                tool_name: None,
                tool_detail: None,
                pending_question: None,
                pending_question_at: None,
                pending_approvals: Vec::new(),
                approval_seq: 0,
                recent_tool_calls: Vec::new(),
                claude_gate: Default::default(),
                model: None,
                transcript_path: None,
                finished_a_turn: true,
                interrupted: true,
                connection_id: None,
            },
        );
        let states = super::session_states(&app);
        let st = states.get("tab-codex").unwrap();
        assert!(st.interrupted);
        assert!(
            !st.finished,
            "an interrupted turn must not mark the chat unread on maiLink"
        );
        // Once a later turn completes normally, interrupted clears and finished restores.
        app.agent_sessions.write().get_mut("sid-codex").unwrap().interrupted = false;
        let states = super::session_states(&app);
        let st = states.get("tab-codex").unwrap();
        assert!(!st.interrupted);
        assert!(st.finished);
    }

    #[test]
    fn codex_stale_interrupted_row_cannot_shadow_newer_stopped_session() {
        use crate::state::app_state::{AgentSessionInfo, AgentSessionState};
        let app = AppState::new();
        let older = std::time::Instant::now();
        let newer = older + std::time::Duration::from_secs(60);
        {
            let mut sessions = app.agent_sessions.write();
            // Stale older session ended via Interrupt (WaitingInput, rank 1).
            sessions.insert(
                "sid-stale".into(),
                AgentSessionInfo {
                    runtime: AgentRuntime::Codex,
                    tab_id: "tab-multi".into(),
                    cwd: None,
                    state: AgentSessionState::WaitingInput,
                    tool_name: None,
                    tool_detail: None,
                    pending_question: None,
                    pending_question_at: None,
                    pending_approvals: Vec::new(),
                    approval_seq: 0,
                    recent_tool_calls: Vec::new(),
                    claude_gate: Default::default(),
                    model: None,
                    transcript_path: None,
                    finished_a_turn: true,
                    interrupted: true,
                    connection_id: None,
                },
            );
            // Live newer session completed normally via Stop (Stopped, rank 0).
            sessions.insert(
                "sid-live".into(),
                AgentSessionInfo {
                    runtime: AgentRuntime::Codex,
                    tab_id: "tab-multi".into(),
                    cwd: None,
                    state: AgentSessionState::Stopped,
                    tool_name: None,
                    tool_detail: None,
                    pending_question: None,
                    pending_question_at: None,
                    pending_approvals: Vec::new(),
                    approval_seq: 0,
                    recent_tool_calls: Vec::new(),
                    claude_gate: Default::default(),
                    model: None,
                    transcript_path: None,
                    finished_a_turn: true,
                    interrupted: false,
                    connection_id: None,
                },
            );
        }
        {
            let mut seen = app.agent_session_seen.write();
            seen.insert("sid-stale".into(), older);
            seen.insert("sid-live".into(), newer);
        }
        let states = super::session_states(&app);
        let st = states.get("tab-multi").unwrap();
        assert!(
            !st.interrupted,
            "newer normally-stopped row must win over stale interrupted WaitingInput row"
        );
        assert!(
            st.finished,
            "newer normally-stopped row must remain finished/unread on maiLink"
        );
    }

    #[test]
    fn a_tab_with_no_terminal_is_never_respondable() {
        // Fails closed: the cost of a false negative is answering in the terminal instead, the
        // cost of a false positive is a stray keystroke in a working agent.
        let app = AppState::new();
        assert!(!super::codex_approval_overlay_open(&app, "tab-with-no-pty"));
    }

    #[test]
    fn a_resumed_agent_is_not_unread_until_it_finishes_something() {
        use crate::state::app_state::AgentSessionInfo;
        use crate::state::workspace::{WindowData, Workspace};
        let app = AppState::new();
        let (fresh_tab, done_tab) = {
            let mut data = app.app_data.write();
            data.preferences.mailink_expose_all = true;
            let mut win = WindowData::new("main".into());
            let mut ws = Workspace::new("ENAGIC".into());
            ws.panes[0].tabs.push(crate::state::workspace::Tab::new("agent-2".into()));
            for t in &mut ws.panes[0].tabs {
                t.runtime = Some(AgentRuntime::Claude);
            }
            let ids = (ws.panes[0].tabs[0].id.clone(), ws.panes[0].tabs[1].id.clone());
            win.workspaces.push(ws);
            data.windows.push(win);
            ids
        };
        let mk = |tab: &str, state: AgentSessionState, finished: bool| AgentSessionInfo {
            runtime: AgentRuntime::Claude,
            tab_id: tab.to_string(),
            cwd: None,
            state,
            tool_name: None,
            tool_detail: None,
            pending_question: None,
            pending_question_at: None,
            pending_approvals: Vec::new(),
            approval_seq: 0,
            recent_tool_calls: Vec::new(),
            claude_gate: Default::default(),
            model: None,
            transcript_path: None,
            finished_a_turn: finished,
            interrupted: false,
            connection_id: None,
        };
        {
            let mut s = app.agent_sessions.write();
            // What a maiTerm restart produces: the SessionStart hook registers the agent, and
            // nothing has happened since.
            s.insert("s1".into(), mk(&fresh_tab, AgentSessionState::WaitingInput, false));
            // A real finished turn. Note it is ALSO reported as state "idle" — which is exactly
            // why `state` alone could not tell these two apart, and why every chat became a
            // permanent member of the phone's Focus list.
            s.insert("s2".into(), mk(&done_tab, AgentSessionState::Stopped, true));
        }
        let chats = build_chats(&app);
        let unread = |tab: &str| {
            chats
                .iter()
                .find(|c| c["tabId"] == json!(tab))
                .expect("tab listed")["unread"]
                .as_bool()
                .expect("unread present")
        };
        assert_eq!(unread(&done_tab), true, "a finished turn is a result to read");
        assert_eq!(unread(&fresh_tab), false, "coming up is not a result");
        // Both still report the same wire state — the fix is NOT a state change.
        for t in [&fresh_tab, &done_tab] {
            let c = chats.iter().find(|c| c["tabId"] == json!(t)).unwrap();
            assert_eq!(c["state"], json!("idle"));
        }
    }

    #[test]
    fn turns_maiterm_typed_are_marked_and_the_humans_are_not() {
        let app = AppState::new();
        {
            let mut data = app.app_data.write();
            let mut win = crate::state::WindowData::new("main".into());
            let e = |at: &str, tab: &str, origin: &str, rule: Option<&str>, outcome: &str, text: &str| json!({
                "ts": format!("2026-10-02T{at}.000Z"), "tab_id": tab, "origin": origin,
                "rule_id": rule, "outcome": outcome, "text": text });
            const STEP: &str = "Prepare for compaction: commit your work and update the task board.";
            win.overlord_ledger = vec![
                e("10:00:00", "tab", "rule", Some("r1"), "sent", STEP),
                // The same rule run by hand.
                e("11:00:00", "tab", "human", Some("r1"), "sent", STEP),
                e("12:00:00", "tab", "human", None, "sent", "go ahead"),
                e("12:00:00", "other", "rule", Some("r1"), "sent", "only elsewhere"),
                e("12:00:00", "tab", "rule", Some("r1"), "blocked_busy", "never typed"),
                // An entry 5 minutes after its matching-text turn (as a slow remote clock would show).
                e("13:00:00", "tab", "rule", Some("r1"), "sent", STEP),
            ];
            // The tab lives in this window, so this ledger is the one that speaks for it.
            let mut ws = crate::state::Workspace::new("W".into());
            let mut tab = crate::state::workspace::Tab::new("t".into());
            tab.id = "tab".into();
            ws.panes[0].tabs.push(tab);
            win.workspaces.push(ws);
            data.windows.push(win);
            data.preferences.overlord_rules = serde_json::from_value(json!([
                { "id": "r1", "name": "Compaction", "enabled": true, "workspaces": [], "cooldown": 0,
                  "when": { "event": "turn_end" }, "guards": { "require_live_repl": true, "only_if_no_outstanding": true },
                  "sequence": [{ "kind": "process", "text": STEP }] },
                { "id": "r2", "name": "Nudge", "enabled": true, "workspaces": [], "cooldown": 0,
                  "when": { "event": "turn_end" }, "guards": { "require_live_repl": true, "only_if_no_outstanding": true },
                  "sequence": [{ "kind": "process", "text": "Continue." }] }
            ])).unwrap();
        }
        let ms = |at: &str| transcript::rfc3339_to_ms(&format!("2026-10-02T{at}.000Z"));
        let u = |id: &str, at: &str, text: &str| json!({ "msg_id": id, "role": "user", "text": text, "ts": ms(at) });
        let mut turns = vec![
            u("a", "10:00:05", "Prepare for compaction:\n  commit your work and update the task board."),
            u("b", "11:00:03", "Prepare for compaction: commit your work and update the task board."),
            u("c", "12:00:01", "go ahead"),
            u("d", "15:00:00", "go ahead"),
            u("e", "12:00:01", "only elsewhere"),
            u("f", "12:00:01", "never typed"),
            u("g", "12:30:00", "[maiTerm] The human answered your question."),
            u("h", "12:31:00", "Continue."),
            u("l", "12:55:00", "Prepare for compaction: commit your work and update the task board."),
            u("i","20:00:00", "Prepare for compaction: commit your work and update the task board."),
            json!({ "msg_id": "j", "role": "agent", "text": "go ahead", "ts": ms("12:00:01") }),
            u("k", "09:00:00", "Prepare for compaction: commit your work and update the task board."),
        ];
        tag_typed_turns(&app, "tab", &mut turns);
        // A rule run and a hand run of the same text keep their own origins.
        assert_eq!(turns[0]["typedBy"], json!({ "by": "overlord", "rule": "Compaction" }));
        assert_eq!(turns[1]["typedBy"], json!({ "by": "maiterm", "rule": "Compaction" }));
        assert_eq!(turns[2]["typedBy"], json!({ "by": "maiterm" }));
        assert!(turns[3].get("typedBy").is_none(), "the human saying the same words hours later");
        assert!(turns[4].get("typedBy").is_none(), "another tab's injection");
        assert!(turns[5].get("typedBy").is_none(), "an injection that was never typed");
        assert_eq!(turns[6]["typedBy"], json!({ "by": "maiterm" }));
        assert!(turns[7].get("typedBy").is_none(), "a short rule step the human can type themselves");
        // Outside the time window and inside the ledger's reach, nothing claims an entry by text
        // alone: an earlier or later human turn would take it (review of b2bab2c).
        assert!(turns[8].get("typedBy").is_none(), "no text-only claim inside the ledger's reach");
        // Inside the time the ledger covers, no entry left means the human typed it — even a rule
        // step's exact words.
        assert!(turns[9].get("typedBy").is_none(), "the human sending a rule step's text by hand");
        assert!(turns[10].get("typedBy").is_none(), "only user turns");
        // Older than the ledger's oldest entry (rolled out of the ring), a long rule step still
        // identifies it.
        assert_eq!(turns[11]["typedBy"], json!({ "by": "overlord", "rule": "Compaction" }));
    }

    #[test]
    fn the_doorbell_rings_for_a_new_wait_not_a_count() {
        let set = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<HashSet<String>>();
        let mut seen = HashMap::new();
        // A tab's first sighting records without ringing.
        assert!(!note_waits(true, &set(&["a"]), &mut seen, 1));
        assert!(!note_waits(false, &set(&["a"]), &mut seen, 2), "still waiting");
        assert!(note_waits(false, &set(&["a", "b"]), &mut seen, 3));
        assert!(!note_waits(false, &set(&["a"]), &mut seen, 4), "one answered");
        // One answered and another asked in the same tick: same count, still new.
        assert!(note_waits(false, &set(&["c"]), &mut seen, 5));
        // A reload: the new tab is first seen empty, then the same wait lands on it.
        assert!(!note_waits(true, &set(&[]), &mut seen, 6));
        assert!(!note_waits(false, &set(&["a"]), &mut seen, 7), "moved, not new");
    }

    #[test]
    fn one_question_asked_two_ways_rings_once() {
        let mut last = HashMap::new();
        // A blocker, then the agent's own dialog for the same question a second later.
        assert!(waiting_ring_due(&mut last, "t", "ask", 1_000));
        assert!(!waiting_ring_due(&mut last, "t", "question", 2_000));
        // An escalation of it inside the window: still the one push.
        assert!(!waiting_ring_due(&mut last, "t", "escalation", 25_000));
        // "Finished" is not a second ask.
        assert!(waiting_ring_due(&mut last, "t", "idle_done", 26_000));
        // Another tab is its own.
        assert!(waiting_ring_due(&mut last, "u", "permission", 26_000));
        // Past the window, measured from the ring that went out, a new ask rings.
        assert!(waiting_ring_due(&mut last, "t", "permission", 31_000));
    }

    /// A Hive worker's blocker its coordinator holds rings nobody, and must not collapse the
    /// worker's next prompt, which is the human's, into it.
    #[test]
    fn a_ring_the_hive_coordinator_owns_records_nothing() {
        let mut last = HashMap::new();
        assert!(!ring_due_unless(true, &mut last, "w", "ask", 1_000));
        assert!(last.is_empty());
        assert!(ring_due_unless(false, &mut last, "w", "permission", 2_000), "the human's own prompt still rings");
        assert!(!ring_due_unless(false, &mut last, "w", "question", 3_000), "and collapses what follows it");
    }

    /// A held Hive prompt timing out (or taken over) moves no state or prompt, so the hold diff is
    /// what owes the phone a frame, and the attention frame carrying the card respondable.
    #[test]
    fn a_held_hive_prompt_timing_out_owes_the_phone_a_frame() {
        let tab = format!("w-{}", uuid::Uuid::new_v4());
        let key = format!("p_{tab}_1");
        assert_eq!(crate::hive::prompts::held_keys(&tab), Vec::<String>::new());
        crate::hive::prompts::hold_for_test(&tab, &key, "permission");
        let before = crate::hive::prompts::held_keys(&tab);
        assert_eq!(before, vec![key.clone()]);
        assert_eq!(hive_hold_edge(&tab, &before, &before), (false, false), "nothing moved");
        crate::hive::prompts::time_out_for_test(&tab, &key);
        let now = crate::hive::prompts::held_keys(&tab);
        assert_eq!(hive_hold_edge(&tab, &before, &now), (true, true), "still open, now the human's too");
        // No longer routed (answered, or closed): a frame, but no card to offer.
        assert_eq!(hive_hold_edge("another-tab", &before, &now), (true, false));
    }

    #[test]
    fn a_reload_carries_the_ledger_to_the_new_tab_id() {
        let mut ledger = vec![
            json!({ "tab_id": "old", "text": "a" }),
            json!({ "tab_id": "other", "text": "b" }),
            json!({ "tab_id": "old", "text": "c" }),
        ];
        crate::commands::workspace::remap_ledger_tab(&mut ledger, "old", "new");
        let ids: Vec<_> = ledger.iter().map(|e| e["tab_id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["new", "other", "new"]);
    }

    #[test]
    fn a_question_is_answered_only_while_its_own_selector_is_on_screen() {
        let ask = json!({ "questions": [{ "question": "Which database should the new service use for its queue?",
            "options": [{ "label": "Postgres" }, { "label": "Redis" }] }] });
        let selector = "● Thinking…\n\n Which database should the new service use for its queue?\n\n ❯ 1. Postgres\n   2. Redis\n   3. Type something.\n\n Enter to select · ↑/↓ to navigate · Esc to cancel\n";
        assert!(question_on_screen(&ask, selector));
        // A narrow pane wraps the question and the footer; the text still matches.
        let narrow = " Which database should the new\n service use for its queue?\n\n ❯ 1. Postgres\n   2. Redis\n\n Enter to select · ↑/↓ to\n navigate · Esc to cancel\n";
        assert!(question_on_screen(&ask, narrow));
        // The question left above a permission dialog is not an open selector.
        let perm = format!("{selector}\n────────\n Bash command\n   rm -rf build\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel · Tab to amend\n");
        assert!(!question_on_screen(&ask, &perm));
        // Nor is it when a different question's selector is the one drawn below it.
        let other = " Which database should the new service use for its queue?\n\n ⎿ Postgres\n\n Deploy to staging now?\n ❯ 1. Yes\n   2. Later\n\n Enter to select · Esc to cancel\n";
        assert!(!question_on_screen(&ask, other));
        assert!(!question_on_screen(&ask, "$ \n"));
        // A multiSelect selector draws a checkbox in each row, ticked or not.
        let multi = " Which database should the new service use for its queue?\n\n ❯ 1. [ ] Postgres\n   2. [✓] Redis\n   3. Submit\n\n Enter to select · Esc to cancel\n";
        assert!(question_on_screen(&ask, multi));
        assert!(question_on_screen(&ask, &multi.replace("[ ] Postgres", "[✓] Postgres")));
    }

    #[test]
    fn an_open_ask_stays_the_prompt_while_a_subagent_runs_tools() {
        use crate::state::app_state::AgentSessionInfo;
        let app = AppState::new();
        // The parent's AskUserQuestion is open; a background subagent's Bash call (same session
        // id) has since rewritten tool_name. The ask must still be what is open.
        app.agent_sessions.write().insert("s".into(), AgentSessionInfo {
            runtime: AgentRuntime::Claude,
            tab_id: "tab".into(),
            cwd: None,
            state: AgentSessionState::Active,
            tool_name: Some("Bash".into()),
            tool_detail: Some("npm test".into()),
            pending_question: Some(json!({ "questions": [] })),
            pending_question_at: Some(123),
            pending_approvals: Vec::new(),
            approval_seq: 0,
            recent_tool_calls: Vec::new(),
            claude_gate: Default::default(),
            model: None,
            transcript_path: None,
            finished_a_turn: false,
            interrupted: false,
            connection_id: None,
        });
        let (kind, id, _) = current_prompt(&app, "tab").expect("the ask is open");
        assert_eq!(kind, "question");
        assert_eq!(id, "q_tab_123");
    }

    /// Protocol 0.24 (docs/hive.md §4.7): a Hive worker's prompt its coordinator holds is served
    /// with `owner`, not respondable and with nothing to tap; one that isn't routed is untouched.
    #[test]
    fn a_prompt_a_hive_coordinator_holds_is_served_read_only() {
        let tab = format!("w-{}", uuid::Uuid::new_v4());
        let key = format!("q_{tab}_1");
        crate::hive::prompts::hold_for_test(&tab, &key, "question");
        let card = || json!({ "prompt_id": key, "kind": "question", "respondable": true,
            "questions": [{ "question": "Which store?", "options": [{ "label": "Redis" }] }] });
        let mut pp = card();
        held_by_coordinator(&mut pp, &tab);
        assert_eq!((pp["owner"].as_str(), pp["respondable"].as_bool()), (Some("coordinator"), Some(false)));
        assert_eq!(pp["options"], json!([]));
        assert!(pp.get("questions").is_none(), "nothing to tap");
        assert_eq!(pp["text"], "Which store?");
        let mut other = card();
        held_by_coordinator(&mut other, "another-tab");
        assert_eq!(other, card(), "not routed: as before");
        // Past its timeout it is the human's too.
        crate::hive::prompts::time_out_for_test(&tab, &key);
        let mut late = card();
        held_by_coordinator(&mut late, &tab);
        assert_eq!(late, card());
    }

    /// The phone's `/respond` and the Loom's answer both go through `respond_as_human`, which
    /// refuses a prompt the coordinator holds (plan D12) and lets it through past the timeout.
    #[tokio::test]
    async fn the_human_answer_paths_refuse_a_prompt_the_coordinator_holds() {
        use crate::state::app_state::AgentSessionInfo;
        let app = Arc::new(AppState::new());
        let tab = format!("w-{}", uuid::Uuid::new_v4());
        app.agent_sessions.write().insert("s".into(), AgentSessionInfo {
            runtime: AgentRuntime::Claude,
            tab_id: tab.clone(),
            cwd: None,
            state: AgentSessionState::WaitingPermission,
            tool_name: Some("AskUserQuestion".into()),
            tool_detail: None,
            pending_question: Some(json!({ "questions": [{ "question": "Which?", "options": [{ "label": "A" }] }] })),
            pending_question_at: Some(123),
            pending_approvals: Vec::new(),
            approval_seq: 0,
            recent_tool_calls: Vec::new(),
            claude_gate: Default::default(),
            model: None,
            transcript_path: None,
            finished_a_turn: false,
            interrupted: false,
            connection_id: None,
        });
        let key = format!("q_{tab}_123");
        crate::hive::prompts::hold_for_test(&tab, &key, "question");
        let answers = [Answer { selected: vec!["A".into()], other: None }];
        let out = respond_as_human(&app, None, &tab, Some(&key), None, Some(&answers)).await;
        assert_eq!((out["ok"].as_bool(), out["reason"].as_str()), (Some(false), Some("coordinator")), "{out}");
        assert!(out["detail"].as_str().unwrap().contains("take it over"));
        crate::hive::prompts::time_out_for_test(&tab, &key);
        let out = respond_as_human(&app, None, &tab, Some(&key), None, Some(&answers)).await;
        assert_eq!(out["reason"], "no_pty", "past the timeout it goes on to the responder: {out}");
    }

    #[test]
    fn interrupt_settles_only_the_targeted_tabs_running_sessions() {
        use crate::state::app_state::AgentSessionInfo;
        let app = AppState::new();
        let mk = |tab: &str, state: AgentSessionState| AgentSessionInfo {
            runtime: AgentRuntime::Claude,
            tab_id: tab.to_string(),
            cwd: None,
            state,
            tool_name: Some("Bash".into()),
            tool_detail: Some("ls".into()),
            pending_question: Some(json!({ "q": 1 })),
            pending_question_at: Some(123),
            pending_approvals: Vec::new(),
            approval_seq: 0,
            recent_tool_calls: Vec::new(),
            claude_gate: Default::default(),
            model: None,
            transcript_path: None,
            finished_a_turn: false,
            interrupted: false,
            connection_id: None,
        };
        {
            let mut s = app.agent_sessions.write();
            s.insert("a".into(), mk("tab-1", AgentSessionState::Active));
            s.insert("b".into(), mk("tab-1", AgentSessionState::WaitingInput)); // already idle
            s.insert("c".into(), mk("tab-2", AgentSessionState::Active)); // other tab
        }

        // Interrupting tab-1 settles its running session and clears its tool/question, but leaves
        // the already-idle session and the other tab untouched.
        assert!(settle_tab_interrupt(&app, "tab-1"));
        {
            let s = app.agent_sessions.read();
            assert!(matches!(s["a"].state, AgentSessionState::Stopped));
            assert!(s["a"].tool_name.is_none() && s["a"].tool_detail.is_none());
            assert!(s["a"].pending_question.is_none() && s["a"].pending_question_at.is_none());
            assert!(matches!(s["b"].state, AgentSessionState::WaitingInput));
            assert!(s["b"].tool_name.is_some()); // untouched — we only reset running sessions
            assert!(matches!(s["c"].state, AgentSessionState::Active));
        }

        // Nothing left running on tab-1 → no-op, reported as false (nothing was interrupted).
        assert!(!settle_tab_interrupt(&app, "tab-1"));

        // An open permission gate counts as running and settles too (ESC dismisses it).
        app.agent_sessions
            .write()
            .insert("d".into(), mk("tab-3", AgentSessionState::WaitingPermission));
        assert!(settle_tab_interrupt(&app, "tab-3"));
        assert!(matches!(
            app.agent_sessions.read()["d"].state,
            AgentSessionState::Stopped
        ));
    }

    #[test]
    fn designated_tabs_surface_workspace_id_and_suspension() {
        use crate::state::workspace::{WindowData, Workspace};
        let app = AppState::new();
        let (ws_id, tab_id) = {
            let mut data = app.app_data.write();
            data.preferences.mailink_expose_all = true;
            let mut win = WindowData::new("main".into());
            let mut ws = Workspace::new("ENAGIC".into());
            ws.suspended = true;
            ws.bridge_all = true;
            // The auto-created Terminal tab needs a detected runtime to be exposed in expose-all.
            ws.panes[0].tabs[0].runtime = Some(AgentRuntime::Claude);
            let ids = (ws.id.clone(), ws.panes[0].tabs[0].id.clone());
            win.workspaces.push(ws);
            data.windows.push(win);
            ids
        };
        let metas = designated_tabs(&app);
        let m = metas
            .iter()
            .find(|m| m.tab_id == tab_id)
            .expect("suspended-workspace tab is still exposed to maiLink");
        assert!(m.workspace_suspended);
        assert_eq!(m.workspace_id, ws_id);
        assert!(m.mesh, "bridge_all surfaces as the mesh flag");
    }

    /// v0.33: a chat names the workspace its own is shown under, only while that parent exists
    /// in the same window, and the wire carries neither field at the top level.
    #[test]
    fn a_chat_names_its_parent_workspace_only_while_the_parent_is_in_its_window() {
        use crate::state::workspace::{WindowData, Workspace};
        let app = AppState::new();
        let (child_tab, orphan_tab, parent_id) = {
            let mut data = app.app_data.write();
            data.preferences.mailink_expose_all = true;
            let mut win = WindowData::new("main".into());
            let parent = Workspace::new("maiTerm".into());
            let mut child = Workspace::new("Hive".into());
            child.parent_id = Some(parent.id.clone());
            let mut orphan = Workspace::new("Other".into());
            // The parent lives in ANOTHER window, so the sidebar shows this at the top level.
            let elsewhere = Workspace::new("Elsewhere".into());
            orphan.parent_id = Some(elsewhere.id.clone());
            for ws in [&mut child, &mut orphan] {
                ws.panes[0].tabs[0].runtime = Some(AgentRuntime::Claude);
            }
            let ids = (child.panes[0].tabs[0].id.clone(), orphan.panes[0].tabs[0].id.clone(), parent.id.clone());
            win.workspaces.extend([parent, child, orphan]);
            let mut other = WindowData::new("w2".into());
            other.workspaces.push(elsewhere);
            data.windows.extend([win, other]);
            ids
        };
        let metas = designated_tabs(&app);
        let child = metas.iter().find(|m| m.tab_id == child_tab).unwrap();
        assert_eq!(child.parent_workspace, Some((parent_id.clone(), "maiTerm".to_string())));
        let orphan = metas.iter().find(|m| m.tab_id == orphan_tab).unwrap();
        assert_eq!(orphan.parent_workspace, None);

        // A chain (moving a parent away and back keeps parent_id): the sidebar shows the
        // grandchild at the top level, so the phone must too.
        {
            let mut data = app.app_data.write();
            let win = &mut data.windows[0];
            let hive_id = win.workspaces[1].id.clone();
            win.workspaces[2].parent_id = Some(hive_id);
        }
        let metas = designated_tabs(&app);
        let grandchild = metas.iter().find(|m| m.tab_id == orphan_tab).unwrap();
        assert_eq!(grandchild.parent_workspace, None, "a nested parent holds no children");

        let mut row = json!({});
        put_parent(&mut row, &orphan.parent_workspace);
        assert!(row.get("parentWorkspaceId").is_none() && row.get("parentWorkspace").is_none());
        put_parent(&mut row, &child.parent_workspace);
        assert_eq!(row["parentWorkspace"], "maiTerm");
        assert_eq!(row["parentWorkspaceId"], parent_id.as_str());
    }

    #[test]
    fn contested_session_id_resolves_only_to_the_transcript_named_host() {
        // Tab duplication copies the session-id var on purpose (reload / fork workflows), so
        // two claimants is a legitimate transient state — but only the transcript-named host
        // may render the conversation. Unknown host (no locatable transcript) → None for BOTH:
        // rendering nothing beats rendering someone else's conversation. Unique sids resolve
        // as before.
        use crate::state::workspace::{WindowData, Workspace};
        let app = AppState::new();
        let sid = "contested-0000-4000-8000-aiterm-test000";
        let (dup_a, dup_b, solo) = {
            let mut data = app.app_data.write();
            let mut win = WindowData::new("main".into());
            let mut ws = Workspace::new("ENAGIC".into());
            while ws.panes[0].tabs.len() < 3 {
                let n = ws.panes[0].tabs.len();
                ws.panes[0].tabs.push(crate::state::workspace::Tab::new(format!("t{n}")));
            }
            for tab in &mut ws.panes[0].tabs {
                tab.runtime = Some(AgentRuntime::Claude);
            }
            ws.panes[0].tabs[0].trigger_variables.insert("claudeSessionId".into(), sid.into());
            ws.panes[0].tabs[1].trigger_variables.insert("claudeSessionId".into(), sid.into());
            ws.panes[0].tabs[2].trigger_variables.insert("claudeSessionId".into(), "sid-solo".into());
            let ids = (
                ws.panes[0].tabs[0].id.clone(),
                ws.panes[0].tabs[1].id.clone(),
                ws.panes[0].tabs[2].id.clone(),
            );
            win.workspaces.push(ws);
            data.windows.push(win);
            ids
        };

        // Phase 1 — no transcript anywhere: unknown host, both claimants refuse.
        assert_eq!(persisted_session_for_tab(&app, &dup_a), None);
        assert_eq!(persisted_session_for_tab(&app, &dup_b), None);
        assert_eq!(
            persisted_session_for_tab(&app, &solo),
            Some((AgentRuntime::Claude, "sid-solo".to_string()))
        );

        // Phase 2 — a transcript whose SessionStart hook line names dup_b as the most recent
        // host: dup_b resolves, dup_a still refuses. (Shadow-mirror dir, same resolution path
        // as the locate_jsonl test.)
        let dir = super::mirror::shadow_dir().expect("data dir resolvable");
        std::fs::create_dir_all(&dir).expect("create shadow dir");
        let path = dir.join(format!("{sid}.jsonl"));
        let line = json!({
            "type": "user",
            "message": { "content": format!(
                "SessionStart hook success: Your maiTerm tab ID is {dup_b}. Your session ID is {sid}."
            )}
        });
        std::fs::write(&path, format!("{line}\n")).expect("write shadow transcript");
        // Phase 1's lookups failed and locate_jsonl remembers that for LOCATE_MISS_TTL. Writing
        // the shadow file by hand is standing in for the SSH mirror's fetch, which is the only
        // real producer of a transcript that did not exist a moment ago — so do what it does.
        transcript::forget_locate_miss(sid);
        let resolved_a = persisted_session_for_tab(&app, &dup_a);
        let resolved_b = persisted_session_for_tab(&app, &dup_b);
        let _ = std::fs::remove_file(&path); // clean up before asserting
        assert_eq!(resolved_a, None, "non-host claimant refuses");
        assert_eq!(
            resolved_b,
            Some((AgentRuntime::Claude, sid.to_string())),
            "transcript-named host renders"
        );
    }

    #[test]
    fn chat_summaries_carry_every_field_the_tickers_diff() {
        // The WS ticker diffs title/workspaceSuspended/mesh/registered and keys on attn_key(state,
        // prompt);
        // the doorbell needs tabId/title/state/prompt; chat_state events need runtime. If a field
        // the tickers consume ever drops out of the summary shape, the diff silently degrades
        // (e.g. every tick looks like a rename) — pin the shape here.
        use crate::state::workspace::{WindowData, Workspace};
        let app = AppState::new();
        let tab_id = {
            let mut data = app.app_data.write();
            data.preferences.mailink_expose_all = true;
            let mut win = WindowData::new("main".into());
            let mut ws = Workspace::new("ENAGIC".into());
            ws.suspended = true;
            ws.bridge_all = true;
            ws.panes[0].tabs[0].runtime = Some(AgentRuntime::Claude);
            let id = ws.panes[0].tabs[0].id.clone();
            win.workspaces.push(ws);
            data.windows.push(win);
            id
        };
        let summaries = build_chat_summaries(&app);
        let s = summaries
            .iter()
            .find(|c| c["tabId"] == json!(tab_id))
            .expect("designated tab summarized");
        assert!(s["title"].is_string());
        assert_eq!(s["workspaceSuspended"], json!(true));
        assert_eq!(s["mesh"], json!(true));
        assert_eq!(s["runtime"], json!("claude"));
        assert_eq!(s["state"], json!("dormant"), "no session entry, no live PTY");
        assert_eq!(
            s["registered"], json!(false),
            "no tracked session ⇒ the state came from the fallback, so the phone must be able to \
             offer re-initialize instead of trusting the word in `state`"
        );
        assert!(s["prompt"].is_null());
        // And the heavy fields must NOT be here — their absence is the whole point.
        assert!(s.get("lastActivityTs").is_none() && s.get("meta").is_none());
    }

    #[test]
    fn archived_chats_lists_and_resolves_by_tab_id() {
        use crate::state::workspace::{Tab, WindowData, Workspace};
        let app = AppState::new();
        let (ws_id, older_id, newer_id) = {
            let mut data = app.app_data.write();
            let mut win = WindowData::new("main".into());
            let mut ws = Workspace::new("ENAGIC".into());
            let mut older = Tab::new("agent-old".into());
            older.runtime = Some(AgentRuntime::Claude);
            older.archived_name = Some("Old Agent".into());
            older.archived_at = Some("2026-07-20T10:00:00Z".into());
            older.restore_cwd = Some("/tmp/old".into());
            let mut newer = Tab::new("agent-new".into());
            newer.archived_at = Some("2026-07-22T10:00:00Z".into());
            let ids = (ws.id.clone(), older.id.clone(), newer.id.clone());
            ws.archived_tabs.push(older);
            ws.archived_tabs.push(newer);
            win.workspaces.push(ws);
            data.windows.push(win);
            ids
        };

        let list = archived_chats(&app);
        assert_eq!(list.len(), 2);
        // Newest-archived first.
        assert_eq!(list[0]["tabId"].as_str(), Some(newer_id.as_str()));
        assert_eq!(list[1]["tabId"].as_str(), Some(older_id.as_str()));
        // Resolved name + workspace + captured cwd surface on the older entry.
        assert_eq!(list[1]["name"].as_str(), Some("Old Agent"));
        assert_eq!(list[1]["workspaceId"].as_str(), Some(ws_id.as_str()));
        assert_eq!(list[1]["runtime"].as_str(), Some("claude"));
        assert_eq!(list[1]["cwd"].as_str(), Some("/tmp/old"));

        // restore resolves an archived tab id → its owning workspace; unknown ids → None.
        assert_eq!(archived_workspace_of(&app, &older_id).as_deref(), Some(ws_id.as_str()));
        assert_eq!(archived_workspace_of(&app, "nope"), None);
    }

    #[test]
    fn live_fallback_flips_dormant_only_for_a_live_pty_with_a_recent_turn() {
        let now = 10_000_000u64;
        let recent = now - 1000; // 1s ago
        let stale = now - (LIVE_STATE_FALLBACK_MS + 1); // just past the window
        // Live PTY + a recent real turn → treat as active (drops the dormant banner).
        assert!(live_fallback_decision(true, Some(recent), now));
        // No live PTY → genuinely dormant regardless of transcript recency (e.g. suspended).
        assert!(!live_fallback_decision(false, Some(recent), now));
        // Live PTY but the last real turn aged out → revert to dormant (self-correcting).
        assert!(!live_fallback_decision(true, Some(stale), now));
        // Live PTY but no resolvable transcript turn at all → dormant.
        assert!(!live_fallback_decision(true, None, now));
        // A turn timestamp slightly in the future (clock skew) is still "recent", not underflow.
        assert!(live_fallback_decision(true, Some(now + 5000), now));
    }

    #[test]
    fn registering_reaches_an_open_thread_even_when_the_state_word_never_moves() {
        // The reported failure: a live-but-unregistered tab already reads "active" (the liveness
        // fallback), so the init that registers it moves nothing the attention key can see. A
        // key-only test emitted no frame, `chats_changed` only refreshes the ROSTER, and the
        // "Running but not registered" banner outlived the init the operator asked for.
        assert!(
            state_frame_needed(Some("active"), "active", true, false),
            "a registration flip must reach the open thread on its own"
        );
        // And the flip must be the only extra reason — a settled tab still stays quiet.
        assert!(!state_frame_needed(Some("active"), "active", false, false));
        // The ordinary trigger is untouched.
        assert!(state_frame_needed(Some("active"), "idle_done", false, false));
        assert!(state_frame_needed(None, "active", false, false), "a tab we've never seen");
    }

    #[test]
    fn the_running_tool_moving_reaches_an_open_thread_too() {
        // An agent grinding through Read → Bash → Edit never leaves "active", so the attention
        // key is identical across the whole turn. Without its own diff the status line would
        // freeze on whichever tool happened to be running when the turn began — the same
        // "one line that never changes" the delegation strip exists to fix, one level down.
        assert!(
            state_frame_needed(Some("active"), "active", false, true),
            "a tool change must reach the open thread on its own"
        );
    }

    #[test]
    fn tool_key_separates_the_verb_from_its_argument() {
        // Two consecutive Bash calls are a change the phone must see, and only `detail`
        // distinguishes them — a tool-name-only key would show the first command all turn.
        let row = |t: &str, d: &str| json!({ "tool": t, "detail": d });
        assert_ne!(tool_key(&row("Bash", "npm test")), tool_key(&row("Bash", "npm run build")));
        assert_ne!(tool_key(&row("Read", "a.rs")), tool_key(&row("Edit", "a.rs")));
        assert_eq!(tool_key(&row("Bash", "npm test")), tool_key(&row("Bash", "npm test")));
        // A tab with no tool running is one stable key, however the nulls arrive: an idle agent
        // must not re-emit a frame every tick.
        assert_eq!(tool_key(&json!({})), tool_key(&json!({ "tool": null, "detail": null })));
        // And it must not collide with a real tool whose argument is empty.
        assert_ne!(tool_key(&json!({})), tool_key(&row("Bash", "")));
    }

    #[test]
    fn chat_state_clears_the_status_line_rather_than_omitting_it() {
        // Frames are MERGED over build_chats rows, so an omitted field is indistinguishable from
        // one claimed empty — a turn ENDING has to clear the line, or the last tool of the last
        // turn stays pinned under an idle agent. Same rule as `prompt`.
        let ev = chat_state_event(&json!({ "tabId": "t1", "state": "idle", "runtime": "claude" }));
        assert_eq!(ev.get("tool"), Some(&Value::Null));
        assert_eq!(ev.get("detail"), Some(&Value::Null));
        let ev = chat_state_event(&json!({
            "tabId": "t1", "state": "active", "runtime": "claude",
            "tool": "Bash", "detail": "npm test",
        }));
        assert_eq!(ev["tool"], json!("Bash"));
        assert_eq!(ev["detail"], json!("npm test"));
    }

    #[test]
    fn a_byte_range_is_resolved_or_refused_but_never_guessed() {
        use RangeAsk::*;
        let len = 1000;
        // The ordinary forms.
        assert_eq!(parse_range("bytes=0-99", len), Part(0, 99));
        assert_eq!(parse_range("bytes=500-", len), Part(500, 999), "resume from an offset");
        assert_eq!(parse_range("bytes=-100", len), Part(900, 999), "the last N bytes");
        assert_eq!(parse_range(" bytes=0-0 ", len), Part(0, 0), "one byte, whitespace tolerated");
        // A client may ask past the end; that is a clamp, not an error.
        assert_eq!(parse_range("bytes=900-99999", len), Part(900, 999));
        assert_eq!(parse_range("bytes=-99999", len), Part(0, 999), "suffix longer than the file");

        // THE ONE THAT MATTERS. A start past the end must be 416, never a silent 200 with the
        // whole file: a resuming client writes those bytes at ITS offset, so answering from the
        // beginning corrupts the download rather than failing it.
        assert_eq!(parse_range("bytes=1000-", len), Unsatisfiable);
        assert_eq!(parse_range("bytes=1200-1300", len), Unsatisfiable);
        assert_eq!(parse_range("bytes=50-40", len), Unsatisfiable, "backwards");
        assert_eq!(parse_range("bytes=-0", len), Unsatisfiable, "zero-length suffix");
        assert_eq!(parse_range("bytes=0-0", 0), Unsatisfiable, "empty file");

        // Anything we don't implement or can't parse falls back to the whole file, which is a
        // legal answer to any range request.
        assert_eq!(parse_range("bytes=0-9,20-29", len), Whole, "multi-range not implemented");
        assert_eq!(parse_range("items=0-99", len), Whole, "not a byte range");
        assert_eq!(parse_range("bytes=abc-def", len), Whole);
        assert_eq!(parse_range("garbage", len), Whole);
    }

    #[test]
    fn a_download_keeps_its_real_filename() {
        let d = content_disposition("report.pdf");
        assert!(d.contains("filename=\"report.pdf\""));
        // Non-ASCII survives via filename*, and the plain form stays ASCII-safe rather than
        // emitting raw bytes a header parser may reject.
        let d = content_disposition("résumé.pdf");
        assert!(d.contains("filename*=UTF-8''r%C3%A9sum%C3%A9.pdf"), "{d}");
        assert!(d.contains("filename=\"r_sum_.pdf\""), "{d}");
        // A quote in the name must not escape the quoted string.
        assert!(!content_disposition("a\"b.txt").contains("\"a\"b.txt\""));
    }

    #[test]
    fn a_state_frame_never_omits_what_the_phone_merges() {
        // The frame is merged over a row the REST build produced, so a field it leaves out is
        // indistinguishable from a field it is claiming is empty. Every field but `meta` must
        // therefore be present on every frame, carrying a real null where there is nothing.
        let ev = chat_state_event(&json!({
            "tabId": "t1", "state": "active", "runtime": "claude",
            "registered": true, "prompt": Value::Null,
        }));
        for f in ["type", "tabId", "state", "runtime", "registered", "prompt", "ts", "lastActivityTs"] {
            assert!(ev.get(f).is_some(), "`{f}` must be present on every chat_state frame");
        }
        // `meta` is the one deliberate omission: absent means "unknown", so a transient failure
        // to resolve a transcript can't blank a live context gauge.
        assert!(ev.get("meta").is_none());
    }

    #[test]
    fn answering_an_ask_tells_the_phone_the_prompt_is_gone() {
        // This frame is what an answered AskUserQuestion produces: attn_key moves from
        // "active|question" to "active|", so a frame fires — but no `attention` event (those
        // only fire INTO attention) and no `chats_changed` (the roster diff doesn't watch
        // prompt). If the frame withholds `prompt`, nothing ever tells the phone the ask is
        // over and it stays pinned on a stale value.
        let ev = chat_state_event(&json!({
            "tabId": "t1", "state": "active", "runtime": "claude", "registered": true,
            "prompt": Value::Null,
        }));
        assert_eq!(ev["prompt"], Value::Null, "an explicit null, not an omission");
        // And the opening edge still carries the kind, so the pin can be raised from the frame.
        let ev = chat_state_event(&json!({
            "tabId": "t1", "state": "active", "runtime": "claude", "registered": true,
            "prompt": "question",
        }));
        assert_eq!(ev["prompt"], json!("question"));
    }

    #[test]
    fn a_state_frame_says_whether_the_tab_is_registered() {
        // `state` cannot carry this: a live agent reads "active" registered or not, which is why
        // the banner needs its own field on the live path rather than a re-GET of the thread.
        let ev = chat_state_event(&json!({
            "tabId": "t1", "state": "active", "runtime": "claude", "registered": false,
        }));
        assert_eq!(ev["registered"], json!(false));
        // Absent (a caller that never computed it) must not read as "needs re-initialize".
        let ev = chat_state_event(&json!({ "tabId": "t1", "state": "active", "runtime": "claude" }));
        assert_eq!(ev["registered"], json!(true));
    }

    #[test]
    fn an_ask_may_be_injected_once_and_a_retry_is_refused() {
        let (tab, ask) = ("tab-inject-test", "q_tab-inject-test_1");
        assert!(claim_question_inject(tab, ask), "the first attempt must run");
        // The selector cannot be re-homed after a failed attempt (↑/↓ are unbound while the
        // free-text row holds focus), so a retry navigates from an unknown origin and can type
        // the operator's answer into a row that discards it.
        assert!(!claim_question_inject(tab, ask), "a retry on the same ask must be refused");
        assert!(!claim_question_inject(tab, ask));
        // A NEW ask on that tab starts a fresh untouched selector.
        assert!(claim_question_inject(tab, "q_tab-inject-test_2"));
        // Tabs don't interfere: one tab's spent ask says nothing about another's.
        assert!(claim_question_inject("other-tab", ask));
    }

    #[test]
    fn wake_never_replays_a_resume_into_a_running_agent() {
        // Agent alive → leave untouched (no resume replay and no obsolete `/maiterm init`).
        assert_eq!(wake_remedy(true, true, None), Ok(None));
        assert_eq!(wake_remedy(true, false, None), Ok(None));
        // Agent gone → restart it.
        assert_eq!(wake_remedy(false, true, None), Ok(Some("resume")));
        // Agent gone with nothing to restart → refuse. This is the case that used to type the
        // user's message straight into bash, which then executed it.
        assert_eq!(wake_remedy(false, false, None), Err("no-agent"));
        // A Hive agent: left untouched while it runs, never resumed generically (v0.25).
        assert_eq!(wake_remedy(true, false, Some("hive")), Ok(None));
        assert_eq!(wake_remedy(false, true, Some("hive")), Err("hive"), "even with a resume stored");
        assert_eq!(wake_remedy(false, false, Some("hive_done")), Err("hive_done"));
    }

    // ── v0.25: Hive tabs on the phone ──

    /// A Hive workspace (coordinator `coord`, worker `w1`) beside an ordinary tab `plain`, all
    /// designated. The Hive's id is fresh, so its folder under the app's data doesn't exist and
    /// nothing reads or writes there.
    fn hive_app(status: &str) -> Arc<AppState> {
        use crate::state::workspace::{Tab, WindowData, Workspace};
        let app = Arc::new(AppState::new());
        {
            let mut data = app.app_data.write();
            data.preferences.mailink_expose_all = true;
            let tab = |id: &str, role: Option<&str>| {
                let mut t = Tab::new(id.into());
                t.id = id.into();
                t.runtime = Some(AgentRuntime::Claude);
                t.hive_role = role.map(str::to_string);
                t
            };
            let mut ws = Workspace::new("Ship it".into());
            ws.hive = Some(crate::hive::Hive { id: uuid::Uuid::new_v4().to_string(), status: status.into(), done_at: Some(1_760_000_000_000), ..Default::default() });
            ws.panes[0].tabs = vec![tab("coord", Some(crate::hive::ROLE_COORDINATOR)), tab("w1", Some(crate::hive::ROLE_WORKER))];
            let mut plain = Workspace::new("Plain".into());
            plain.panes[0].tabs = vec![tab("plain", None)];
            let mut win = WindowData::new("main".into());
            win.workspaces = vec![ws, plain];
            data.windows.push(win);
        }
        app
    }

    #[test]
    fn the_roster_says_which_hive_a_tab_s_agent_belongs_to() {
        let app = hive_app(crate::hive::record::STATUS_DONE);
        let chats = build_chats(&app);
        let chat = |tab: &str| chats.iter().find(|c| c["tabId"] == tab).unwrap_or_else(|| panic!("{tab} listed")).clone();
        let plain = chat("plain");
        assert!(plain.as_object().unwrap().contains_key("hive") && plain["hive"].is_null(), "present and null on an ordinary tab");
        let c = chat("coord");
        assert_eq!((c["hive"]["role"].as_str(), c["hive"]["status"].as_str(), c["hive"]["doneAt"].as_i64()), (Some("coordinator"), Some("done"), Some(1_760_000_000_000)));
        assert_eq!(chat("w1")["hive"]["role"], "worker");
        let detail = build_chat_detail(&app, "coord").expect("designated");
        assert_eq!(detail["hive"], c["hive"]);
        assert!(build_chat_detail(&app, "plain").unwrap()["hive"].is_null());
    }

    #[test]
    fn a_hive_agent_whose_agent_is_gone_is_never_offered_a_generic_resume() {
        let done = hive_app(crate::hive::record::STATUS_DONE);
        let data = done.app_data.read();
        assert_eq!(hive_wake_refusal(&data, "coord"), Some("hive_done"));
        assert_eq!(hive_wake_refusal(&data, "w1"), Some("hive"), "a worker of a Done Hive is no way to wake it");
        assert_eq!(hive_wake_refusal(&data, "plain"), None);
        let active = hive_app(crate::hive::record::STATUS_ACTIVE);
        assert_eq!(hive_wake_refusal(&active.app_data.read(), "coord"), Some("hive"));
    }

    /// A hidden Hive tab often has no terminal (nothing mounts it after a restart): its wake says
    /// what the Hive needs, never "resume its workspace".
    #[tokio::test]
    async fn a_hive_tab_with_no_terminal_is_told_how_its_hive_wakes() {
        let reason = |w: Wake| match w {
            Wake::Unreachable(r) => r,
            _ => panic!("expected unreachable"),
        };
        let done = hive_app(crate::hive::record::STATUS_DONE);
        assert!(pty_for_tab(&done, "coord").is_none());
        assert_eq!(reason(wake_tab(&done, None, "coord").await), "hive_done");
        assert_eq!(reason(wake_tab(&done, None, "w1").await), "hive");
        assert_eq!(reason(wake_tab(&done, None, "plain").await), "no-pty");
        let active = hive_app(crate::hive::record::STATUS_ACTIVE);
        assert_eq!(reason(wake_tab(&active, None, "w1").await), "hive");
    }

    #[test]
    fn a_phone_wake_is_held_until_the_coordinator_takes_it() {
        use crate::hive::finish::{WakeOutcome, NOT_DONE};
        let r = phone_wake_reply(Ok(WakeOutcome::Relaunching), "hw-1").unwrap();
        assert_eq!((r["status"].as_str(), r["reason"].as_str(), r["woke"].as_str()), (Some("held"), Some("hive_wake"), Some("hive")));
        assert_eq!(r["msg_id"], "hw-1", "the id the owed message carries");
        assert_eq!(phone_wake_reply(Ok(WakeOutcome::Unconfirmed), "hw-1").unwrap()["reason"], "hive_wake");
        let r = phone_wake_reply(Ok(WakeOutcome::Delivered), "hw-1").unwrap();
        assert_eq!((r["status"].as_str(), r["woke"].as_str()), (Some("delivered"), Some("hive")));
        let r = phone_wake_reply(Err("This Hive stays done: its coordinator couldn't be relaunched.".into()), "hw-1").unwrap();
        assert_eq!((r["status"].as_str(), r["reason"].as_str()), (Some("unreachable"), Some("hive")));
        assert!(r["detail"].as_str().unwrap().contains("stays done"));
        assert!(phone_wake_reply(Err(NOT_DONE.into()), "hw-1").is_none(), "woken meanwhile: sent as usual");
    }

    /// A phone's wake message is `held` while its coordinator is owed it and `typed` once the
    /// session start took it: a phone reads an id in neither list as a message maiTerm lost.
    #[test]
    fn a_phone_wake_is_listed_held_then_typed() {
        let tab = "tab-wake-listed";
        draft_hold::hold_for_wake(tab, "hw-a");
        draft_hold::hold_for_wake(tab, "hw-b");
        draft_hold::settle_wake(tab, Some(&["hw-a".to_string(), "hw-b".to_string()]));
        let held: Vec<Value> = draft_hold::held_for_tab(tab);
        assert_eq!(held.iter().map(|h| h["msg_id"].as_str().unwrap()).collect::<Vec<_>>(), vec!["hw-a", "hw-b"]);
        assert!(draft_hold::outcomes_for_tab(tab).is_empty());
        // The session start typed the owed wake: nothing owed any more.
        draft_hold::settle_wake(tab, Some(&[]));
        assert!(draft_hold::held_for_tab(tab).is_empty());
        let out = draft_hold::outcomes_for_tab(tab);
        assert_eq!(out.iter().map(|o| (o["msg_id"].as_str().unwrap(), o["outcome"].as_str().unwrap())).collect::<Vec<_>>(), vec![("hw-a", "typed"), ("hw-b", "typed")]);
        assert!(!draft_hold::wake_held(tab));
        // After a restart nothing is known in memory: what the owed record still carries is held.
        draft_hold::settle_wake("tab-wake-restart", Some(&["hw-r".to_string()]));
        assert_eq!(draft_hold::held_for_tab("tab-wake-restart")[0]["msg_id"], "hw-r");
        // Typed at delivery: said once, even if a detail settled it first; a second hold is one entry.
        draft_hold::hold_for_wake("tab-wake-typed", "hw-t");
        draft_hold::hold_for_wake("tab-wake-typed", "hw-t");
        assert_eq!(draft_hold::held_for_tab("tab-wake-typed").len(), 1);
        draft_hold::wake_typed("tab-wake-typed", &["hw-t".to_string()]);
        draft_hold::wake_typed("tab-wake-typed", &["hw-t".to_string()]);
        draft_hold::settle_wake("tab-wake-typed", Some(&[]));
        assert!(draft_hold::held_for_tab("tab-wake-typed").is_empty());
        assert_eq!(draft_hold::outcomes_for_tab("tab-wake-typed").len(), 1);
        // A Hive that is gone took nothing.
        draft_hold::hold_for_wake("tab-wake-gone", "hw-c");
        draft_hold::settle_wake("tab-wake-gone", None);
        assert_eq!(draft_hold::outcomes_for_tab("tab-wake-gone")[0]["outcome"], "dropped");
    }

    /// Only the human wakes a Hive: the dev token any local agent can read is refused, a paired
    /// phone is let through (and with no window to relaunch in, told so), and attachments wait.
    #[tokio::test]
    async fn only_a_paired_phone_wakes_a_done_hive_from_the_phone() {
        use tower::ServiceExt as _;
        let app = hive_app(crate::hive::record::STATUS_DONE);
        app.app_data.write().preferences.mailink_devices.push(
            serde_json::from_value(json!({ "id": "d1", "name": "phone", "token_hash": sha256_hex(b"phone-token"),
                "created_at": 0, "last_seen_at": now_ms() as i64 })).unwrap(),
        );
        let api = ApiState { app: app.clone(), app_handle: None, server_name: "maiTerm".into(), fingerprint: "sha256/test".into(), dev_token: "dev-token".into() };
        let send = |token: &'static str, body: Value| {
            let api = api.clone();
            async move {
                let req = axum::http::Request::builder()
                    .method("POST")
                    .uri("/mailink/v1/chats/coord/message")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(axum::body::Body::from(body.to_string()))
                    .unwrap();
                let res = build_router(api).oneshot(req).await.unwrap();
                let status = res.status();
                let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
                (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
            }
        };
        let text = json!({ "text": "Add a dark mode too.", "submit": true });
        assert_eq!(send("dev-token", text.clone()).await.0, StatusCode::FORBIDDEN);
        let (status, reply) = send("phone-token", text).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!((reply["status"].as_str(), reply["reason"].as_str()), (Some("unreachable"), Some("hive")), "{reply}");
        let image = json!({ "text": "", "submit": true, "images": [{ "data": "AAAA", "mime": "image/png" }] });
        let (_, reply) = send("phone-token", image).await;
        assert_eq!(reply["status"], "unreachable");
        assert!(reply["detail"].as_str().unwrap().contains("attach files once"), "{reply}");
        assert_eq!(app.app_data.read().windows[0].workspaces[0].hive.as_ref().unwrap().status, crate::hive::record::STATUS_DONE, "nothing woke it");
    }

    /// v0.36 over the router: a length is required, only audio and video are taken, the bytes
    /// land on disk under a safe name, a short body leaves nothing, and DELETE releases it.
    #[tokio::test]
    async fn an_upload_streams_to_disk_and_a_delete_releases_it() {
        use crate::state::workspace::{WindowData, Workspace};
        use tower::ServiceExt as _;
        let app = Arc::new(AppState::new());
        let tab = {
            let mut data = app.app_data.write();
            let mut win = WindowData::new("main".into());
            let mut ws = Workspace::new("w".into());
            ws.panes[0].tabs[0].runtime = Some(AgentRuntime::Claude);
            let id = ws.panes[0].tabs[0].id.clone();
            win.workspaces.push(ws);
            data.windows.push(win);
            data.preferences.mailink_devices.push(
                serde_json::from_value(json!({ "id": "d1", "name": "phone", "token_hash": sha256_hex(b"phone-token"),
                    "created_at": 0, "last_seen_at": now_ms() as i64 })).unwrap(),
            );
            id
        };
        app.tab_pty_map.write().insert(tab.clone(), "pty-upload".into());
        assert!(is_designated(&app, &tab), "the test needs a chat the phone can see");
        let api = ApiState { app: app.clone(), app_handle: None, server_name: "maiTerm".into(), fingerprint: "sha256/test".into(), dev_token: "dev-token".into() };
        let call = |method: &'static str, uri: String, headers: Vec<(&'static str, String)>, body: Vec<u8>| {
            let api = api.clone();
            async move {
                let mut req = axum::http::Request::builder().method(method).uri(uri).header("authorization", "Bearer phone-token");
                for (k, v) in headers {
                    req = req.header(k, v);
                }
                let res = build_router(api).oneshot(req.body(axum::body::Body::from(body)).unwrap()).await.unwrap();
                let status = res.status();
                let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
                (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
            }
        };
        let url = format!("/mailink/v1/chats/{tab}/uploads");
        let clip = b"not really a movie".to_vec();
        let named = |len: usize, mime: &str, name: &str| vec![("content-length", len.to_string()), ("content-type", mime.to_string()), ("x-filename", name.to_string())];

        let (status, _) = call("POST", url.clone(), vec![("content-type", "video/quicktime".into())], Vec::new()).await;
        assert_eq!(status, StatusCode::LENGTH_REQUIRED);
        let (status, reply) = call("POST", url.clone(), named(clip.len(), "application/zip", "a.zip"), clip.clone()).await;
        assert_eq!((status, reply["reason"].as_str()), (StatusCode::UNSUPPORTED_MEDIA_TYPE, Some("unsupported_attachment")));
        let (status, reply) = call("POST", url.clone(), named((uploads::MAX_UPLOAD_BYTES + 1) as usize, "video/mp4", "big.mp4"), Vec::new()).await;
        assert_eq!((status, reply["maxUploadBytes"].as_u64()), (StatusCode::PAYLOAD_TOO_LARGE, Some(uploads::MAX_UPLOAD_BYTES)));

        let (status, reply) = call("POST", url.clone(), named(clip.len(), "video/quicktime", "Take%203.MOV"), clip.clone()).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!((reply["bytes"].as_u64(), reply["ext"].as_str(), reply["name"].as_str()), (Some(clip.len() as u64), Some("mov"), Some("Take 3.MOV")));
        let id = reply["uploadId"].as_str().unwrap().to_string();
        let path = uploads::local_paths(std::slice::from_ref(&id)).unwrap().remove(0);
        assert!(path.ends_with(&format!("maiterm-mailink-{id}-Take_3.mov")), "{path}");
        assert_eq!(std::fs::read(&path).unwrap(), clip);

        // A message naming an unknown id types nothing and leaves this one waiting.
        let message = json!({ "text": "", "submit": true, "uploads": [id.clone(), "nope"] }).to_string().into_bytes();
        let (_, reply) = call("POST", format!("/mailink/v1/chats/{tab}/message"), vec![("content-type", "application/json".into())], message).await;
        assert_eq!((reply["status"].as_str(), reply["reason"].as_str()), (Some("unsupported"), Some("bad_upload")), "{reply}");
        assert!(uploads::check(&tab, std::slice::from_ref(&id)).is_ok(), "a refused send uses nothing up");

        let (status, _) = call("DELETE", format!("{url}/{id}"), Vec::new(), Vec::new()).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(!std::path::Path::new(&path).exists(), "released");
        let (status, _) = call("DELETE", format!("{url}/{id}"), Vec::new(), Vec::new()).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "idempotent");
    }

    #[test]
    fn a_stale_session_on_the_tab_never_takes_the_transcript_from_the_current_one() {
        use crate::state::app_state::AgentSessionInfo;
        use crate::state::workspace::{WindowData, Workspace};
        let app = AppState::new();
        let tab = {
            let mut data = app.app_data.write();
            let mut win = WindowData::new("main".into());
            let mut ws = Workspace::new("w".into());
            let t = &mut ws.panes[0].tabs[0];
            t.runtime = Some(AgentRuntime::Claude);
            t.trigger_variables.insert("claudeSessionId".into(), "live".into());
            let id = t.id.clone();
            win.workspaces.push(ws);
            data.windows.push(win);
            id
        };
        let row = |state| AgentSessionInfo {
            runtime: AgentRuntime::Claude, tab_id: tab.clone(), cwd: None, state,
            tool_name: None, tool_detail: None, pending_question: None, pending_question_at: None,
            pending_approvals: Vec::new(), approval_seq: 0, recent_tool_calls: Vec::new(),
            claude_gate: Default::default(), model: None, transcript_path: None,
            finished_a_turn: false, interrupted: false, connection_id: None,
        };
        // The leftover row sits at an empty prompt; the live agent has just stopped (rank 0).
        app.agent_sessions.write().insert("stale".into(), row(AgentSessionState::WaitingInput));
        app.agent_sessions.write().insert("live".into(), row(AgentSessionState::Stopped));
        assert_eq!(live_session_for_tab(&app, &tab), Some((AgentRuntime::Claude, "live".into())));
        // With no saved session to go by, rank decides and a tie breaks the same way every time.
        app.app_data.write().windows[0].workspaces[0].panes[0].tabs[0].trigger_variables.clear();
        assert_eq!(live_session_for_tab(&app, &tab).unwrap().1, "stale", "the higher rank");
        app.agent_sessions.write().get_mut("live").unwrap().state = AgentSessionState::WaitingInput;
        assert_eq!(live_session_for_tab(&app, &tab).unwrap().1, "stale", "ties go to the larger id, on every poll");
        // The saved id still names the old session (its successor's SessionStart was lost), but
        // the live agent is the one sending events: it wins, idle or not.
        app.app_data.write().windows[0].workspaces[0].panes[0].tabs[0]
            .trigger_variables.insert("claudeSessionId".into(), "stale".into());
        // Later by addition: `now - 10 min` panics on a machine up for less than that.
        let then = std::time::Instant::now();
        app.agent_session_seen.write().insert("stale".into(), then);
        app.agent_session_seen.write().insert("live".into(), then + std::time::Duration::from_secs(600));
        assert_eq!(live_session_for_tab(&app, &tab).unwrap().1, "live", "the latest hook event wins over the saved id");
        // A record that has sent nothing since maiTerm started loses to one that has.
        app.agent_session_seen.write().remove("stale");
        assert_eq!(live_session_for_tab(&app, &tab).unwrap().1, "live");
    }

    #[test]
    fn an_attachment_is_an_image_or_one_of_four_text_files() {
        assert_eq!(attachment_ext("image/jpeg", None), Some("jpg"));
        assert_eq!(attachment_ext("image/heic", None), Some("png"), "unknown image mimes keep the old default");
        assert_eq!(attachment_ext("text/plain", Some("app.LOG")), Some("log"));
        assert_eq!(attachment_ext("text/plain", Some("notes")), Some("txt"));
        assert_eq!(attachment_ext("text/plain; charset=utf-8", Some("README.md")), Some("md"));
        assert_eq!(attachment_ext("text/csv", Some("x.txt")), Some("csv"));
        assert_eq!(attachment_ext("text/markdown", None), Some("md"));
        assert_eq!(attachment_ext("application/octet-stream", Some("crash.log")), Some("log"));
        assert_eq!(attachment_ext("", Some("data.csv")), Some("csv"));
        assert_eq!(attachment_ext("application/octet-stream", Some("tool.exe")), None);
        assert_eq!(attachment_ext("application/pdf", Some("a.txt")), None, "a declared non-text type is not renamed");
        assert_eq!(attachment_ext("text/html", Some("page.html")), None);
    }

    #[test]
    fn a_ring_names_its_desktop_only_with_what_it_has() {
        let old = ring_body("t", "apns", None, "c", "tab", "ask", "T", None, None);
        assert!(old.get("server_fp").is_none() && old.get("server_name").is_none(), "{old}");
        let new = ring_body("t", "apns", None, "c", "tab", "ask", "T", Some("sha256/x"), Some("Studio"));
        assert_eq!((new["server_fp"].as_str(), new["server_name"].as_str()), (Some("sha256/x"), Some("Studio")));
        let unnamed = ring_body("t", "apns", None, "c", "tab", "ask", "T", Some("sha256/x"), None);
        assert!(unnamed.get("server_name").is_none(), "{unnamed}");
    }

    #[test]
    fn an_alert_name_is_trimmed_capped_and_blank_clears_it() {
        assert_eq!(clean_alert_name(None), None);
        assert_eq!(clean_alert_name(Some("   ".into())), None);
        assert_eq!(clean_alert_name(Some(" Studio ".into())).as_deref(), Some("Studio"));
        let long = "é".repeat(ALERT_NAME_MAX + 5);
        assert_eq!(clean_alert_name(Some(long)).unwrap().chars().count(), ALERT_NAME_MAX);
    }

    fn device_named(name: &str, set_here: bool) -> MailinkDevice {
        MailinkDevice {
            id: "d".into(),
            name: name.into(),
            token_hash: "h".into(),
            push_token: None,
            push_platform: None,
            push_env: None,
            push_cap: None,
            push_mute: Vec::new(),
            alert_name: None,
            device_model: Some("iPhone16,2".into()),
            os_version: Some("iOS 27.1".into()),
            name_set_on_desktop: set_here,
            created_at: 0,
            last_seen_at: 0,
        }
    }

    #[test]
    fn a_push_register_refreshes_the_phone_name_unless_the_human_renamed_it() {
        let mut d = device_named("maiLink (iOS)", false);
        apply_device_facts(&mut d, Some(" iPad (iPad13,8) ".into()), Some("iPad13,8".into()), Some("iOS 27.2".into()));
        assert_eq!((d.name.as_str(), d.device_model.as_deref(), d.os_version.as_deref()), ("iPad (iPad13,8)", Some("iPad13,8"), Some("iOS 27.2")));

        // Renamed here: the human's name stays, the model and OS still refresh.
        let mut d = device_named("dPad", true);
        apply_device_facts(&mut d, Some("iPad (iPad13,8)".into()), Some("iPad13,8".into()), None);
        assert_eq!((d.name.as_str(), d.device_model.as_deref(), d.os_version.as_deref()), ("dPad", Some("iPad13,8"), Some("iOS 27.1")));

        // An older phone sends none of them: nothing is cleared.
        let mut d = device_named("Phone", false);
        apply_device_facts(&mut d, None, Some("  ".into()), None);
        assert_eq!((d.name.as_str(), d.device_model.as_deref()), ("Phone", Some("iPhone16,2")));
    }

    #[test]
    fn the_protocol_version_is_the_doc_s_last_row() {
        let doc = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/mailink-protocol.md")).unwrap();
        let last = doc.lines().rfind(|l| l.starts_with("| `0.")).expect("§13.5's table");
        assert!(last.starts_with(&format!("| `{PROTOCOL_VERSION}` |")), "PROTOCOL_VERSION {PROTOCOL_VERSION} vs {last}");
        assert!(doc.contains(&format!("**v{PROTOCOL_VERSION} changelog**")), "a changelog block at the top");
    }

    #[test]
    fn every_unreachable_reason_explains_itself_without_deferring_to_the_desktop() {
        let details: Vec<&str> = ["no-pty", "no-agent", "wake-timeout", "hive", "hive_done"]
            .iter()
            .map(|r| wake_detail(r))
            .collect();
        for d in &details {
            assert!(!d.is_empty());
            // maiLink's standing rule: a phone-reachable flow never tells the user to go to the
            // desktop — that defeats the point of the app.
            assert!(!d.to_lowercase().contains("desktop"), "{d}");
        }
        // Distinct reasons must not collapse to the same sentence — the fallback arm is
        // wake-timeout's, and a new reason added without a match arm would silently inherit it.
        let unique: std::collections::HashSet<&&str> = details.iter().collect();
        assert_eq!(unique.len(), details.len());
    }

    #[test]
    fn state_mapping_is_contract_correct() {
        assert_eq!(map_state(AgentSessionState::Active), "active");
        assert_eq!(map_state(AgentSessionState::WaitingPermission), "permission");
        assert_eq!(map_state(AgentSessionState::WaitingInput), "idle");
        assert_eq!(map_state(AgentSessionState::Stopped), "idle");
        // attention ordering: permission outranks active outranks idle/stopped
        assert!(rank(AgentSessionState::WaitingPermission) > rank(AgentSessionState::Active));
        assert!(rank(AgentSessionState::Active) > rank(AgentSessionState::WaitingInput));
        assert!(rank(AgentSessionState::WaitingInput) > rank(AgentSessionState::Stopped));
        assert_eq!(runtime_key(AgentRuntime::Claude), "claude");
    }

    #[test]
    fn agy_reply_after_prompt_handles_same_second_timestamps_and_ms_baseline() {
        let prompt = "Give me a one-line status update.";
        let sec = 1_795_796_246_000_i64;

        // 1. Fresh tab (min_offset = None): prompt + agent reply share the exact same whole second;
        //    since_ms has ms precision from a fresh-tab `Date.now()` fallback (+450 ms).
        let turns = vec![
            json!({ "msg_id": "ag100", "role": "user", "text": prompt, "ts": sec }),
            json!({ "msg_id": "ag240:text", "role": "agent", "text": "All tests pass.", "ts": sec }),
        ];
        assert_eq!(
            extract_reply_after_prompt(&turns, AgentRuntime::Gemini, prompt, sec + 450, None),
            (Some(sec), Some("All tests pass.".to_string()), true)
        );
        // Claude keeps strict ms comparison (its transcripts carry millisecond timestamps).
        assert_eq!(
            extract_reply_after_prompt(&turns, AgentRuntime::Claude, prompt, sec + 450, None),
            (None, None, false)
        );

        // 2. Repeated identical directive on an existing `agy` tab (min_offset = 400 = transcript
        //    byte length after the old turn): the already-completed turn at ag100 (< 400) MUST NOT
        //    match, even when an unrelated busy turn later appends bytes.
        let with_unrelated = vec![
            json!({ "msg_id": "ag100", "role": "user", "text": prompt, "ts": sec }),
            json!({ "msg_id": "ag240:text", "role": "agent", "text": "Old stale reply.", "ts": sec }),
            json!({ "msg_id": "ag420:text", "role": "agent", "text": "Unrelated busy turn.", "ts": sec + 1000 }),
        ];
        assert_eq!(
            extract_reply_after_prompt(&with_unrelated, AgentRuntime::Gemini, prompt, sec, Some(400)),
            (None, None, false)
        );

        // 3. Once the NEW directive lands at >= min_offset (even in the same whole second `sec`!),
        //    only the new directive and its reply are returned.
        let with_new_same_sec = vec![
            json!({ "msg_id": "ag100", "role": "user", "text": prompt, "ts": sec }),
            json!({ "msg_id": "ag240:text", "role": "agent", "text": "Old stale reply.", "ts": sec }),
            json!({ "msg_id": "ag400", "role": "user", "text": prompt, "ts": sec }),
            json!({ "msg_id": "ag520:text", "role": "agent", "text": "Fresh same-second reply.", "ts": sec }),
        ];
        assert_eq!(
            extract_reply_after_prompt(&with_new_same_sec, AgentRuntime::Gemini, prompt, sec, Some(400)),
            (Some(sec), Some("Fresh same-second reply.".to_string()), true)
        );

        // 4. Prompt landed alone (no response yet) -> has_response is false.
        let prompt_only = vec![json!({ "msg_id": "ag400", "role": "user", "text": prompt, "ts": sec })];
        assert_eq!(
            extract_reply_after_prompt(&prompt_only, AgentRuntime::Gemini, prompt, sec, Some(400)),
            (Some(sec), None, false)
        );

        // 5. Compaction divider alone is not an agent response.
        let with_divider = vec![
            json!({ "msg_id": "ag400", "role": "user", "text": prompt, "ts": sec }),
            json!({ "msg_id": "ag500", "role": "system", "text": "Context compacted · 500k → 6k", "ts": sec }),
        ];
        assert_eq!(
            extract_reply_after_prompt(&with_divider, AgentRuntime::Gemini, prompt, sec, Some(400)),
            (Some(sec), None, false)
        );

        // 6. Same-second tool-only response sets has_response=true with reply=None.
        let tool_only = vec![
            json!({ "msg_id": "ag400", "role": "user", "text": prompt, "ts": sec }),
            json!({ "msg_id": "ag520:t0", "role": "tool", "text": "replyToOverlord", "ts": sec }),
        ];
        assert_eq!(
            extract_reply_after_prompt(&tool_only, AgentRuntime::Gemini, prompt, sec, Some(400)),
            (Some(sec), None, true)
        );

        // 7. Same-second outgoing peer message also counts as a response.
        let peer_out = vec![
            json!({ "msg_id": "ag400", "role": "user", "text": prompt, "ts": sec }),
            json!({
                "msg_id": "ag520:t0",
                "role": "system",
                "kind": "peer_message",
                "peer": { "direction": "out", "name": "QA" },
                "text": "Done.",
                "ts": sec
            }),
        ];
        assert_eq!(
            extract_reply_after_prompt(&peer_out, AgentRuntime::Gemini, prompt, sec, Some(400)),
            (Some(sec), None, true)
        );
    }

    #[test]
    fn supports_attachments_allows_claude_and_agy_only() {
        assert!(super::supports_attachments(Some(AgentRuntime::Claude)));
        assert!(super::supports_attachments(Some(AgentRuntime::Gemini)));
        assert!(!super::supports_attachments(Some(AgentRuntime::Codex)));
        assert!(!super::supports_attachments(None));
    }

    #[test]
    fn bracketed_paste_bytes_skips_empty_text() {
        assert_eq!(super::bracketed_paste_bytes(""), None);
        assert_eq!(
            super::bracketed_paste_bytes("look at this"),
            Some(b"\x1b[200~look at this\x1b[201~".to_vec())
        );
    }
}
