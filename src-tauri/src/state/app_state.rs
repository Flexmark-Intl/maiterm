use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::Sender;
use std::time::Instant;

use super::persistence::app_data_dir;
use super::scrollback_db::ScrollbackDb;
use super::workspace::AppData;
use crate::terminal::handle::TerminalHandle;

pub enum PtyCommand {
    Write(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Kill,
}

pub struct PtyHandle {
    pub sender: Sender<PtyCommand>,
    pub child_pid: Option<u32>,
}

pub struct FileWatcherHandle {
    pub _debouncer: notify_debouncer_mini::Debouncer<notify::RecommendedWatcher>,
}

/// Per-PTY byte counter
pub struct PtyStats {
    pub bytes_written: AtomicU64,
    pub bytes_read: AtomicU64,
    /// Millis since UNIX_EPOCH of the last PTY read. Used to detect an
    /// actively-drawing TUI so resizes can be coalesced (see resize_pty).
    pub last_read_ms: AtomicU64,
    /// Millis since UNIX_EPOCH of the last key the HUMAN typed into this terminal (not one
    /// answering a permission prompt), stamped by `write_terminal`. Anything maiTerm types for
    /// someone else holds while it is under 2 s old (`mailink::draft_hold`).
    pub last_human_key_ms: AtomicU64,
}

/// A resize waiting for the trailing debounce while the PTY is streaming.
/// Coalescing rapid resize requests into one SIGWINCH matters because TUIs
/// (Claude Code) re-render retained content on every width change — each one
/// mid-stream leaves a permanent duplicate in scrollback.
pub struct PendingResize {
    pub cols: u16,
    pub rows: u16,
    pub last_request: Instant,
}

/// Ring buffer cap for memory_samples. 720 samples × 60s cadence = 12h of history.
/// At ~40 bytes per sample serialized, the on-disk JSON stays under ~30KB.
pub const MEMORY_SAMPLE_CAP: usize = 720;

/// Memory sample emitted by the periodic memory_sampler task.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct MemorySample {
    pub timestamp_secs: u64,
    pub rss_bytes: u64,
}

/// Remote file watch entry for SSH-based polling.
pub struct RemoteFileWatch {
    /// Where the file is: its host with the options that reach it (port, identity, jump, the
    /// bridge tunnel's socket), not just `user@host`.
    pub target: crate::util::ssh_target::SshTarget,
    pub remote_path: String,
    pub last_mtime: Option<u64>,
}

/// Active SSH MCP tunnel info (reverse port forward to expose local MCP on remote).
pub struct SshTunnel {
    pub pid: u32,
    pub remote_port: u16,
    pub host_key: String,
    pub tab_ids: std::collections::HashSet<String>,
    /// The ssh destination args the tunnel was started with (e.g. "-p 2222 user@host").
    /// Reused verbatim by the SSH transcript mirror so its fetch commands hit the same
    /// destination (and can mux over the tunnel's ControlMaster socket).
    pub ssh_args: String,
}

/// Per-session coalescing state for the SSH transcript mirror (mailink/mirror.rs).
/// One fetch in flight per session; events landing mid-fetch set `dirty` so the worker
/// loops once more instead of overlapping ssh processes.
#[derive(Default)]
pub struct RemoteMirrorEntry {
    pub in_flight: bool,
    pub dirty: bool,
    /// Unix-ms until which new fetches are skipped after a failure (backoff).
    pub backoff_until_ms: u64,
    /// Unix-ms the last fetch started (0 = never), and until when the phone's slow tick keeps
    /// following this session though its agent is at rest (`mirror::tick_due`, `follow`).
    pub started_at_ms: u64,
    pub follow_until_ms: u64,
}

/// Tracked Claude Code session (registered via hooks).
/// One tool call seen on a `PreToolUse` hook, kept only long enough to bind the
/// `PermissionRequest` that may follow it.
///
/// Codex's `PermissionRequest` payload carries NO `tool_use_id` (verified on the wire against
/// codex-cli 0.153.4), but the `PreToolUse` immediately before it does, and `PostToolUse` repeats
/// that exact id. Holding the pre-call lets an approval be bound to a real tool-call id, which is
/// what makes resolution correlated instead of "clear everything on any tool completion".
#[derive(Clone)]
pub struct RecentToolCall {
    pub turn_id: String,
    pub tool_name: String,
    pub tool_use_id: String,
    /// Stable digest of `tool_input`, so two parallel calls to the same tool don't collide.
    pub fingerprint: String,
}

/// An approval Codex is deciding on. NOT proof a human was asked: the `PermissionRequest` hook
/// runs *before* the normal approval flow, so automatic review ("guardian") may resolve it with
/// no human involvement at all. Respondability is corroborated separately.
#[derive(Clone)]
pub struct PendingApproval {
    /// Per-session monotonic id. Forms maiLink's `p_<tab>_<seq>` prompt id, so a card for a
    /// resolved approval can never answer a newer one.
    pub seq: u64,
    pub turn_id: String,
    pub tool_name: String,
    /// Bound from the matching `RecentToolCall` when one is found; `None` when the request
    /// arrived with no preceding `PreToolUse` we could match (resolution then falls back to
    /// the oldest same-turn, same-tool entry).
    pub tool_use_id: Option<String>,
    /// Compact primary argument of the gated call, e.g. `rm -rf ./dist`.
    pub detail: Option<String>,
    /// `tool_input.description` — Codex's own human-readable reason for the request, when present.
    pub description: Option<String>,
    pub requested_at: i64,
    /// True once the live Codex approval overlay has been observed on screen and surfaced as
    /// `WaitingPermission` / `permission_prompt`. Stays `false` while automatic review ("guardian")
    /// is deciding in the background so auto-approved calls never fire desktop/phone alerts.
    pub announced: bool,
}

pub struct AgentSessionInfo {
    /// Which agent runtime owns this session; detected at initSession (Stage 3 sets Claude everywhere as a placeholder).
    #[allow(dead_code)]
    pub runtime: crate::state::AgentRuntime,
    pub tab_id: String,
    pub cwd: Option<String>,
    pub state: AgentSessionState,
    /// Current tool being executed (set by PreToolUse, cleared by PostToolUse/Stop)
    pub tool_name: Option<String>,
    /// Compact primary-argument label for the current tool (e.g. `rm -rf ./dist` for Bash),
    /// extracted from the PreToolUse `tool_input` (or a Codex PermissionRequest, which carries
    /// tool_name/tool_input directly). Lets the maiLink permission card show WHAT is being
    /// approved, not just which tool. Cleared with tool_name.
    pub tool_detail: Option<String>,
    /// Structured content of an open AskUserQuestion: the raw `tool_input` captured from the
    /// PreToolUse hook (its `questions[]` drive the maiLink structured PendingPrompt). Set when
    /// AskUserQuestion starts, cleared when it completes (PostToolUse) or the turn stops.
    pub pending_question: Option<serde_json::Value>,
    /// Unix-ms when `pending_question` was captured. Claude Code auto-resolves an unanswered
    /// AskUserQuestion after ~60s ("user may be away"), so the phone needs the ask's age to
    /// show/expire its answer card. Set/cleared with pending_question.
    pub pending_question_at: Option<i64>,
    /// Model used in this session (set by SessionStart)
    pub model: Option<String>,
    /// Whether a turn has ENDED on this session row — set by the Stop hook, never cleared.
    ///
    /// Exists because `state` cannot answer "is there a result here for a human to read". Both
    /// `WaitingInput` and `Stopped` map to the wire's `"idle"`, and since a starting session
    /// registers as `WaitingInput`, plain `"idle"` also means "a process is alive and sitting at
    /// an empty prompt" — the steady state of every tab after a maiTerm restart. maiLink's
    /// `unread` keys on this instead, so a restored roster isn't uniformly unread.
    ///
    /// A timestamp comparison (last transcript turn vs. session start) would answer the same
    /// question inferentially; this answers it directly, needs no transcript read on the unread
    /// path, and doesn't drift when an SSH tab's mirrored JSONL lags behind its hooks. It also
    /// survives Claude's `idle_prompt` Notification, which rewrites the state back to
    /// `WaitingInput` ~60s after a turn ends and would otherwise un-read a real result.
    pub finished_a_turn: bool,
    /// True when the last turn ended via `HookPhase::Interrupt` (the human pressed Esc). Cleared
    /// on the next `UserPromptSubmit`, `Stop`, or new `SessionStart` (preserved symmetrically with
    /// `finished_a_turn` when `SessionStart` replaces an existing live row). Prevents maiLink's
    /// doorbell / WS attention ticker from announcing an interrupted turn as `"idle_done"` ("Finished").
    pub interrupted: bool,
    /// Absolute path of the session's transcript JSONL *on the host where the agent runs* — a
    /// REMOTE path for SSH tabs. Every Claude hook payload carries it verbatim (even through the
    /// SSH reverse tunnel); captured/refreshed by hooks_handler so the SSH transcript mirror
    /// (mailink/mirror.rs) knows exactly what file to fetch. Claude-only today.
    pub transcript_path: Option<String>,
    /// MCP connection ID that called initSession for this session.
    /// Used to recover affinity after SSE reconnects: if a session's
    /// connection_id is no longer in connection_tabs, it's orphaned.
    pub connection_id: Option<String>,
    /// Approvals Codex is currently deciding, oldest first. Always empty for Claude. Its
    /// permission Notification means the human really is being asked. Its `PermissionRequest`
    /// hook files nothing here: it only tells `claude_gate` which call is asking.
    ///
    /// `WaitingPermission` is entered only once an entry is corroborated on screen (`announced`)
    /// by `watch_codex_permission` (or at hook time if the overlay is already open), and left
    /// once no announced entry remains — so guardian auto-reviews stay `Active` and a gate held
    /// for one tool is never cleared by an unrelated tool finishing.
    pub pending_approvals: Vec<PendingApproval>,
    /// Mints `PendingApproval::seq`. Monotonic for the life of the session row.
    pub approval_seq: u64,
    /// `PreToolUse` calls seen in the active turn, newest last, bounded by
    /// `MAX_RECENT_TOOL_CALLS`. Dropped wholesale when the turn changes.
    pub recent_tool_calls: Vec<RecentToolCall>,
    /// Claude only: which calls are in flight, and which of them an open permission prompt may be
    /// holding. Subagent hooks share the parent's session id and the prompt names no agent, so
    /// this is what stops a busy subagent clearing its parent's prompt (`claude_code/gate.rs`).
    pub claude_gate: crate::claude_code::gate::GateLedger,
}

#[cfg(test)]
impl AgentSessionInfo {
    pub fn for_test(tab_id: &str, state: AgentSessionState) -> Self {
        Self {
            runtime: crate::state::AgentRuntime::Claude,
            tab_id: tab_id.to_string(),
            cwd: None,
            state,
            tool_name: None,
            tool_detail: None,
            pending_question: None,
            pending_question_at: None,
            model: None,
            finished_a_turn: false,
            interrupted: false,
            transcript_path: None,
            connection_id: None,
            pending_approvals: Vec::new(),
            approval_seq: 0,
            recent_tool_calls: Vec::new(),
            claude_gate: Default::default(),
        }
    }
}

/// How many `PreToolUse` records to retain per session for approval binding. Codex runs tools in
/// parallel, so this must exceed the realistic parallel fan-out; it is bounded only to stop a long
/// turn growing the row without limit.
pub const MAX_RECENT_TOOL_CALLS: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSessionState {
    Active,
    WaitingInput,
    WaitingPermission,
    Stopped,
}

/// One service's live status as the frontend stack store last published it (docs/stack.md
/// §3: status is runtime state owned by the webview, never persisted). Rust holds a mirror
/// only so `session_priming_text` can tell an agent what is up without a webview round
/// trip — the same reason the Overlord board is mirrored for the phone.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StackRuntimeRow {
    pub service_id: String,
    /// Which copy (docs/hive.md §6.9): `""` is the service's own folder, the only copy an
    /// older store publishes. With `service_id` it makes the mirror's key (`stack::copy_key`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target: String,
    /// The folder the copy runs in, as `stack_resolve_copy` gave it; empty means the
    /// service's own `cwd`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cwd: String,
    /// What to call the copy ("session-store", a worker's slug); empty for the own folder.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// "stopped" | "starting" | "running" | "ready" | "crashed"
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// Live PTY running this copy (if started in a tab), for graceful service stop on quit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pty_id: Option<String>,
    /// Foreground job leader PID (or adopted leftover PID), for graceful stop on quit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// Observed runtime authentication failure (`StopFailure` with `error == "authentication_failed"`)
/// on a local Claude tab running under a managed account. In memory only: cleared when the
/// account is re-authenticated, verified live, or completes a normal local turn.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AccountAuthFailure {
    pub account_id: String,
    /// Unix seconds when the failure was last observed.
    pub at: u64,
    pub tab_id: String,
    /// True if the failing tab spawned with the opt-in 1-year local token rather than `/login`.
    pub via_local_token: bool,
    /// Short redacted detail from the runtime, if any.
    pub message: Option<String>,
}

pub struct AppState {
    pub scrollback_db: ScrollbackDb,
    /// Stack service status mirror, keyed by copy key (`stack::copy_key`). See `StackRuntimeRow`.
    pub stack_runtime: RwLock<HashMap<String, StackRuntimeRow>>,
    pub pty_registry: RwLock<HashMap<String, PtyHandle>>,
    /// alacritty_terminal instances keyed by pty_id
    pub terminal_registry: RwLock<HashMap<String, TerminalHandle>>,
    /// Maps tab_id → pty_id so we can auto-kill a previous PTY when a new one
    /// is spawned for the same tab (e.g. HMR remount, frontend crash recovery).
    pub tab_pty_map: RwLock<HashMap<String, String>>,
    /// PTYs whose size never changes: every Hive agent's (docs/hive.md §4.5). `resize_pty`
    /// refuses them, whatever the frontend asks.
    pub fixed_size_ptys: RwLock<std::collections::HashSet<String>>,
    pub app_data: RwLock<AppData>,
    // File watchers keyed by tab ID
    pub file_watchers: RwLock<HashMap<String, FileWatcherHandle>>,
    // In-flight SCP uploads: upload_id → cooperative cancel flag
    pub scp_uploads: RwLock<HashMap<String, std::sync::Arc<std::sync::atomic::AtomicBool>>>,
    // Embedded MCP / IDE server (shared across agent runtimes; one server, one port/auth)
    pub mcp_port: RwLock<Option<u16>>,
    pub mcp_auth: RwLock<Option<String>>,
    pub ide_pending: RwLock<HashMap<String, tokio::sync::oneshot::Sender<serde_json::Value>>>,
    pub ide_connected: RwLock<bool>,
    pub ide_notify_tx: parking_lot::Mutex<Option<tokio::sync::mpsc::UnboundedSender<String>>>,
    pub mcp_shutdown: parking_lot::Mutex<Option<tokio::sync::watch::Sender<bool>>>,
    // SSH MCP tunnels: keyed by ssh_words::bridge_key (route including identity and port)
    pub ssh_tunnels: RwLock<HashMap<String, SshTunnel>>,
    // Tabs bridged over ssh, until detached. Unlike `SshTunnel::tab_ids` it survives a drop: a
    // new tunnel gets its tabs back one at a time, while their agents all redial at once.
    pub ssh_bridged_tabs: RwLock<std::collections::HashSet<String>>,
    // Hosts (`bridge_key`) a tunnel has come up to since launch: maiTerm can log in there itself.
    pub ssh_bridged_hosts: RwLock<std::collections::HashSet<String>>,
    // Per-host single-flight locks for tunnel establishment: an app restart re-bridges
    // many tabs at once, often to the same server — serialize same-host starts so the
    // first caller spawns the tunnel and the rest reuse it. Remember a recent failure
    // so waiters do not repeat the entire port walk for every tab.
    pub ssh_tunnel_start_locks:
        parking_lot::Mutex<HashMap<String, std::sync::Arc<tokio::sync::Mutex<Option<std::time::Instant>>>>>,
    // Remote file watchers (SSH stat polling): keyed by tab_id
    pub remote_file_watchers: RwLock<HashMap<String, RemoteFileWatch>>,
    // SSH transcript mirror fetch coalescing: keyed by session_id
    pub remote_mirrors: RwLock<HashMap<String, RemoteMirrorEntry>>,
    pub remote_watcher_running: std::sync::atomic::AtomicBool,
    // Resizes deferred while the PTY is actively streaming (keyed by pty_id)
    pub pending_resizes: RwLock<HashMap<String, PendingResize>>,
    // Diagnostics
    pub pty_stats: RwLock<HashMap<String, PtyStats>>,
    pub memory_samples: RwLock<Vec<MemorySample>>,
    // Agent hook sessions (Claude/Codex/…): session_id → session info
    pub agent_sessions: RwLock<HashMap<String, AgentSessionInfo>>,
    // Pending session IDs from SessionStart HTTP hooks awaiting initSession to assign a tab
    pub pending_agent_sessions: RwLock<Vec<(String, Option<String>, crate::state::AgentRuntime, Instant)>>, // (session_id, cwd, runtime, timestamp)
    // Session IDs seen bound to more than one tab (a duplicate/reload clone resuming the same
    // session, or a stale $MAITERM_TAB_ID). For these, and only these, a SessionEnd that cannot
    // name its own tab must not clear the mapping — it may belong to the OTHER claimant.
    pub contested_agent_sessions: RwLock<HashMap<String, Instant>>, // session_id → last rebind
    // "<session>\0<event>" → when the maiterm-tab mod last sent that event for that Claude
    // session (`/hooks?via=mod`). The settings.json hooks still fire beneath the mod, and their
    // copies of an event it sent moments ago are dropped (claude_code/server.rs hooks_handler).
    pub mod_agent_sessions: RwLock<HashMap<String, Instant>>,
    // Agent session id → when maiTerm last received a hook event for it (claude_code/server.rs
    // hooks_handler, after the mod dedup). Picks which of a tab's session records is the agent
    // actually running (mailink `current_session_id`): a leftover record sends nothing.
    pub agent_session_seen: RwLock<HashMap<String, Instant>>,
    // Agent session id → what its last turn left running (restart_resume.rs).
    pub agent_background_tasks: RwLock<HashMap<String, Vec<crate::restart_resume::BackgroundTask>>>,
    // Permission dialogs and questions a maiterm-tab mod hook is waiting to be answered on
    // (claude_code/mod_asks.rs): the delivery path that replaces keystrokes for those tabs.
    pub mod_asks: crate::claude_code::mod_asks::ModAsks,
    // Prompts offered to a tab's maiterm-tab mod to submit rather than typed
    // (claude_code/mod_inbox.rs).
    pub mod_inbox: crate::claude_code::mod_inbox::ModInbox,
    // maiLink: outstanding one-time pairing codes → expiry instant (docs/mailink-protocol.md §3.2)
    pub mailink_pairing_codes: RwLock<HashMap<String, Instant>>,
    // maiLink: the live listener's (fingerprint, port), set when the bridge starts so the
    // pairing-code command can build the QR payload without re-reading the cert. None ⇒ the
    // listener is not running (boot-with-bridge-off, or toggled off at runtime).
    pub mailink_info: RwLock<Option<(String, u16)>>,
    // maiLink: graceful-shutdown handle for the running axum listener, so a runtime disable can
    // stop it (the bridge can be toggled on/off without an app restart).
    pub mailink_shutdown: RwLock<Option<axum_server::Handle>>,
    // maiLink doorbell coverage: count of live WS connections. >0 ⇒ a phone is connected and
    // receiving events directly, so the push doorbell is suppressed.
    pub mailink_ws_count: std::sync::atomic::AtomicUsize,
    // maiLink doorbell coverage: millis-since-epoch of the last WS disconnect. A foregrounded
    // phone's WS can blip (drop+reconnect) in well under a second; without a grace window that
    // momentary count==0 lets an attention transition ring the doorbell spuriously. The doorbell
    // treats a tab as covered for a short grace after this instant even at count==0. 0 ⇒ never dropped.
    pub mailink_ws_last_drop_ms: AtomicU64,
    /// Overlord engine mirrors, keyed by window label (mailink/overlord.rs). The engine is a
    /// per-window FRONTEND store; it publishes a snapshot here on change so maiLink can serve
    /// the phone without a webview round trip — which stalls when the screen is asleep. In
    /// memory only: the engine republishes on launch.
    pub overlord_snapshots: RwLock<HashMap<String, serde_json::Value>>,
    /// `(tab_id, title)` doorbell rings queued by the Overlord publish path, drained by the
    /// maiLink doorbell loop — the one place that knows whether a phone is covered.
    pub mailink_pending_rings: parking_lot::Mutex<Vec<(String, String, &'static str)>>,
    /// Which account each tab spawned under, keyed by tab id (maiLink §14). Written at
    /// `pty::spawn_pty` and by the §6 handoff; never inferred from the active account. In memory
    /// only: a record describes a live shell and every respawn writes a fresh one.
    pub tab_accounts: RwLock<HashMap<String, crate::accounts::tab_record::TabAccount>>,
    /// Most recent observed local `StopFailure(authentication_failed)` per managed account id.
    /// In memory only; surfaced in Preferences → Accounts and during account switching.
    pub account_auth_failures: RwLock<HashMap<String, AccountAuthFailure>>,
    /// When this process started. maiLink §14.5 treats observations inside a window after it as
    /// session-restore baseline rather than transitions.
    pub started_at: Instant,
}

impl AppState {
    pub fn new() -> Self {
        let db_path = if cfg!(test) {
            test_scrollback_db_path()
        } else {
            app_data_dir().expect("No data directory found").join("aiterm-scrollback.db")
        };
        let scrollback_db = ScrollbackDb::open(db_path)
            .expect("Failed to open scrollback database");

        Self {
            scrollback_db,
            pty_registry: RwLock::new(HashMap::new()),
            terminal_registry: RwLock::new(HashMap::new()),
            tab_pty_map: RwLock::new(HashMap::new()),
            fixed_size_ptys: RwLock::new(std::collections::HashSet::new()),
            app_data: RwLock::new(AppData::default()),
            file_watchers: RwLock::new(HashMap::new()),
            scp_uploads: RwLock::new(HashMap::new()),
            mcp_port: RwLock::new(None),
            mcp_auth: RwLock::new(None),
            ide_pending: RwLock::new(HashMap::new()),
            ide_connected: RwLock::new(false),
            ide_notify_tx: parking_lot::Mutex::new(None),
            mcp_shutdown: parking_lot::Mutex::new(None),
            ssh_tunnels: RwLock::new(HashMap::new()),
            ssh_bridged_tabs: RwLock::new(std::collections::HashSet::new()),
            ssh_bridged_hosts: RwLock::new(std::collections::HashSet::new()),
            ssh_tunnel_start_locks: parking_lot::Mutex::new(HashMap::new()),
            remote_file_watchers: RwLock::new(HashMap::new()),
            remote_mirrors: RwLock::new(HashMap::new()),
            remote_watcher_running: std::sync::atomic::AtomicBool::new(false),
            pending_resizes: RwLock::new(HashMap::new()),
            stack_runtime: RwLock::new(HashMap::new()),
            pty_stats: RwLock::new(HashMap::new()),
            memory_samples: RwLock::new(Vec::new()),
            agent_sessions: RwLock::new(HashMap::new()),
            pending_agent_sessions: RwLock::new(Vec::new()),
            contested_agent_sessions: RwLock::new(HashMap::new()),
            mod_agent_sessions: RwLock::new(HashMap::new()),
            agent_session_seen: RwLock::new(HashMap::new()),
            agent_background_tasks: RwLock::new(HashMap::new()),
            mod_asks: Default::default(),
            mod_inbox: Default::default(),
            mailink_pairing_codes: RwLock::new(HashMap::new()),
            mailink_info: RwLock::new(None),
            mailink_shutdown: RwLock::new(None),
            mailink_ws_count: std::sync::atomic::AtomicUsize::new(0),
            mailink_ws_last_drop_ms: AtomicU64::new(0),
            overlord_snapshots: RwLock::new(HashMap::new()),
            mailink_pending_rings: parking_lot::Mutex::new(Vec::new()),
            tab_accounts: RwLock::new(HashMap::new()),
            account_auth_failures: RwLock::new(HashMap::new()),
            started_at: Instant::now(),
        }
    }

    /// Current alacritty grid size for a live PTY, if one exists.
    pub fn live_grid_size(&self, pty_id: &str) -> Option<(u16, u16)> {
        use alacritty_terminal::grid::Dimensions;
        let registry = self.terminal_registry.read();
        let handle = registry.get(pty_id)?;
        Some((handle.term.columns() as u16, handle.term.screen_lines() as u16))
    }
}

/// A fresh scrollback DB for each test `AppState`. Sharing the real one raced: on a runner
/// where the file doesn't exist yet, parallel tests all create it and switch it to WAL, which
/// needs exclusive access and can fail "database is locked" without waiting out busy_timeout.
/// It also kept tests out of the developer's own dev scrollback.
fn test_scrollback_db_path() -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir()
        .join("aiterm-test-scrollback")
        .join(format!("{}-{}.db", std::process::id(), n))
}
