use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// Kept for migration from old state files
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    #[default]
    Horizontal,
    Vertical,
    Grid,
}

// Kept for migration from old state files
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PaneSizes {
    #[serde(default)]
    pub horizontal: HashMap<String, f64>,
    #[serde(default)]
    pub vertical: HashMap<String, f64>,
    #[serde(default)]
    pub grid: HashMap<String, f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum SplitDirection {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum SplitNode {
    #[serde(rename = "leaf")]
    Leaf { pane_id: String },
    #[serde(rename = "split")]
    Split {
        id: String,
        direction: SplitDirection,
        ratio: f64,
        children: Box<(SplitNode, SplitNode)>,
    },
}

impl SplitNode {
    #[allow(dead_code)]
    pub fn contains_pane(&self, pane_id: &str) -> bool {
        match self {
            SplitNode::Leaf { pane_id: id } => id == pane_id,
            SplitNode::Split { children, .. } => {
                children.0.contains_pane(pane_id) || children.1.contains_pane(pane_id)
            }
        }
    }

    /// `before` places the new pane on the left/top side of the target
    /// instead of the right/bottom.
    pub fn split_pane(
        &self,
        target_pane_id: &str,
        new_pane_id: &str,
        direction: SplitDirection,
        before: bool,
    ) -> SplitNode {
        match self {
            SplitNode::Leaf { pane_id } if pane_id == target_pane_id => {
                let target = SplitNode::Leaf {
                    pane_id: target_pane_id.to_string(),
                };
                let new = SplitNode::Leaf {
                    pane_id: new_pane_id.to_string(),
                };
                SplitNode::Split {
                    id: uuid::Uuid::new_v4().to_string(),
                    direction,
                    ratio: 0.5,
                    children: Box::new(if before { (new, target) } else { (target, new) }),
                }
            }
            SplitNode::Leaf { .. } => self.clone(),
            SplitNode::Split {
                id,
                direction: dir,
                ratio,
                children,
            } => SplitNode::Split {
                id: id.clone(),
                direction: dir.clone(),
                ratio: *ratio,
                children: Box::new((
                    children.0.split_pane(target_pane_id, new_pane_id, direction.clone(), before),
                    children.1.split_pane(target_pane_id, new_pane_id, direction, before),
                )),
            },
        }
    }

    pub fn remove_pane(&self, pane_id: &str) -> Option<SplitNode> {
        match self {
            SplitNode::Leaf { pane_id: id } if id == pane_id => None,
            SplitNode::Leaf { .. } => Some(self.clone()),
            SplitNode::Split {
                id,
                direction,
                ratio,
                children,
            } => {
                let left = children.0.remove_pane(pane_id);
                let right = children.1.remove_pane(pane_id);
                match (left, right) {
                    (None, None) => None,
                    (Some(node), None) | (None, Some(node)) => Some(node),
                    (Some(l), Some(r)) => Some(SplitNode::Split {
                        id: id.clone(),
                        direction: direction.clone(),
                        ratio: *ratio,
                        children: Box::new((l, r)),
                    }),
                }
            }
        }
    }

    pub fn set_ratio(&self, split_id: &str, new_ratio: f64) -> SplitNode {
        match self {
            SplitNode::Leaf { .. } => self.clone(),
            SplitNode::Split {
                id,
                direction,
                ratio,
                children,
            } => {
                let r = if id == split_id { new_ratio } else { *ratio };
                SplitNode::Split {
                    id: id.clone(),
                    direction: direction.clone(),
                    ratio: r,
                    children: Box::new((
                        children.0.set_ratio(split_id, new_ratio),
                        children.1.set_ratio(split_id, new_ratio),
                    )),
                }
            }
        }
    }

    #[allow(dead_code)]
    pub fn all_pane_ids(&self) -> Vec<String> {
        match self {
            SplitNode::Leaf { pane_id } => vec![pane_id.clone()],
            SplitNode::Split { children, .. } => {
                let mut ids = children.0.all_pane_ids();
                ids.extend(children.1.all_pane_ids());
                ids
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum TabType {
    #[default]
    Terminal,
    Editor,
    Diff,
    /// Overlord board (docs/overlord.md §11) — renders OverlordBoard, no PTY/editor state.
    Board,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffContext {
    pub request_id: String,
    pub file_path: String,
    pub old_content: String,
    pub new_content: String,
    pub tab_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditorFileInfo {
    pub file_path: String,
    #[serde(default)]
    pub is_remote: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_ssh_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

/// Agent Bridge: a durable pairing between two Claude tabs that can message each
/// other. Persisted on both tabs (symmetric) so the bridge survives app restart and
/// is rebuilt by the frontend once both tabs + their resumed sessions are back.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentBridge {
    /// The tab this one is bridged to.
    pub partner_tab_id: String,
    /// Human-readable label of the partner (for the agent's own awareness).
    pub partner_label: String,
    /// Partner's last-known Claude session id — refreshed when the partner
    /// re-initializes after a resume; used to detect/re-bind a drifted session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner_session_id: Option<String>,
    /// "caller" (initiated the bridge), "fork" (the forked peer), or "peer"
    /// (an existing tab connected without forking).
    #[serde(default)]
    pub role: String,
    /// Conversation turn counter (messages this tab has sent).
    #[serde(default)]
    pub turn: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tab {
    pub id: String,
    pub name: String,
    pub pty_id: Option<String>,
    #[serde(default)]
    pub scrollback: Option<String>,
    /// True when the user has explicitly renamed this tab (disables OSC title).
    #[serde(default)]
    pub custom_name: bool,
    /// True when the tab is pinned: it clusters at the front of the tab bar and is
    /// exempt from the active/suspended regrouping done by `group_active_tabs`.
    /// Drag-reordering a pinned tab sets its new pinned position. Display ordering
    /// is derived on the frontend; this is just the persisted flag.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Transient flag set after merge import — cleared on tab activation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub import_highlight: bool,
    /// Persisted restore context: local cwd from last session.
    #[serde(default)]
    pub restore_cwd: Option<String>,
    /// Persisted restore context: SSH command from last session.
    #[serde(default)]
    pub restore_ssh_command: Option<String>,
    /// Persisted restore context: remote cwd from last session.
    #[serde(default)]
    pub restore_remote_cwd: Option<String>,
    /// Auto-resume: local cwd to restore to on startup.
    #[serde(default)]
    pub auto_resume_cwd: Option<String>,
    /// Auto-resume: SSH command to replay on startup.
    #[serde(default, alias = "pinned_ssh_command")]
    pub auto_resume_ssh_command: Option<String>,
    /// Auto-resume: remote cwd — used with auto_resume_ssh_command.
    #[serde(default, alias = "pinned_remote_cwd")]
    pub auto_resume_remote_cwd: Option<String>,
    /// Auto-resume: command to run after connect (e.g. "claude").
    #[serde(default, alias = "pinned_command")]
    pub auto_resume_command: Option<String>,
    /// Auto-resume: last command entered by the user (for pre-fill memory).
    /// Only updated when user submits a command, never cleared on disable.
    #[serde(default)]
    pub auto_resume_remembered_command: Option<String>,
    /// Auto-resume: when true, prompt pre-fills from stored values, not live PTY.
    #[serde(default)]
    pub auto_resume_pinned: bool,
    /// Auto-resume: when false, stored settings are preserved but won't fire on restart.
    #[serde(default = "default_true")]
    pub auto_resume_enabled: bool,
    /// User-editable notes scratchpad for this tab.
    #[serde(default)]
    pub notes: Option<String>,
    /// Persisted source/render mode for the notes panel.
    #[serde(default)]
    pub notes_mode: Option<String>,
    /// Whether the notes panel is open for this tab.
    #[serde(default)]
    pub notes_open: bool,
    /// Whether this tab's task panel is open (docs/tasks.md §5). Same lifecycle as
    /// `notes_open` — persisted per tab so a reopened tab comes back as it was left.
    #[serde(default)]
    pub tasks_open: bool,
    /// Exempt from Overlord (docs/overlord.md §11): the engine never evaluates rules on,
    /// probes, proposes for, or shows a card for this tab, and the Overlord agent's tools
    /// refuse it. A workspace-level flag covers every tab in it; this one covers one tab
    /// inside a supervised workspace. Rides with the tab record on move/duplicate/reload.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overlord_exempt: bool,
    /// Muted (docs/mute.md): nothing from this tab notifies — no toast, OS notification,
    /// sound or maiLink push. What waits on the human still shows (the Loom, the corner card,
    /// the tab's own indicators). `Workspace::muted` covers every tab in a workspace.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub muted: bool,
    /// Whether the composer dock is open for this tab.
    /// `None` = inherit `composer_default_open` preference; `Some(x)` = user explicitly toggled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composer_open: Option<bool>,
    /// Persisted in-progress composer draft text for this tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composer_draft: Option<String>,
    /// Mesh Workspace: one-line purpose for this agent (what it owns), fed into its priming.
    /// Persisted so it survives restart (docs/mesh-workspace.md §11).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_purpose: Option<String>,
    /// Trigger-extracted variables (persisted across restarts).
    #[serde(default)]
    pub trigger_variables: HashMap<String, String>,
    /// Legacy single comms binding — deserialize-only; drained into `comms_bindings`
    /// by the load migration in persistence.rs. Never written back.
    #[serde(default, skip_serializing)]
    pub comms_binding: Option<CommsBinding>,
    /// Comms thread bindings (/maiterm resolve + chat-monitor pickups). A tab can work
    /// several threads at once (the skill tells the agent to fan out subagents when
    /// more than one is live); the watcher forwards each thread's @bot replies into
    /// this tab's agent session labeled with the thread they belong to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comms_bindings: Vec<CommsBinding>,
    /// Chat monitoring: operator designated this tab to pick up thread work summoned
    /// via @bot mentions in the listed channels. Persisted — survives suspend/restart
    /// (the watcher rescans tabs each tick; summons hold until the session is live).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comms_monitor: Option<CommsMonitor>,
    /// Threads this tab has worked and released — see `CommsThreadReceipt`. Bounded and
    /// aged out by `prune_comms_receipts`; a receipt is a memory, never a claim, so
    /// duplicating a tab must not copy it (a duplicate's agent has seen none of it).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comms_thread_receipts: Vec<CommsThreadReceipt>,
    /// Last known working directory (absolute path, updated live from OSC 7 / prompt patterns).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_cwd: Option<String>,
    /// Resolved display name shown in the archive list (original name/custom_name preserved).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_name: Option<String>,
    /// Timestamp when the tab was archived (ISO 8601).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    /// Timestamp when the tab was last suspended (ISO 8601). Set when the PTY is
    /// killed via suspend, cleared when it goes live again. Surfaced as the
    /// "age" of a suspended tab in the hidden-tabs menu.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suspended_at: Option<String>,
    /// This tab's task rows while it is ARCHIVED, moved out of `Workspace.tasks` by
    /// `archive_tab` and moved back by `restore_archived_tab`. Always empty on a live tab.
    ///
    /// Carrying them on the tab rather than flagging them in place is what keeps every
    /// board, panel and count correct without any of them learning a new rule: rows that
    /// are not in `Workspace.tasks` cannot be shown by anything that reads it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub archived_tasks: Vec<Task>,
    /// True when this tab was live at the moment its workspace was suspended.
    /// Resuming the workspace respawns exactly these tabs (mirrors app-restart
    /// session restore), and so does the next launch if the app quit before its turn.
    /// Cleared when the tab goes live again or is suspended by hand.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wake_on_resume: bool,
    /// The stack service this tab runs (docs/stack.md §3–§5), or None for an ordinary
    /// tab. The binding lives HERE and nowhere else: a reload carries it (whole-record
    /// copy), a duplicate never gets it (`Tab::new`), and a duplicated workspace clears
    /// it because none of its services are running in the copy. At most one tab per
    /// workspace may name a given service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    /// Which checkout this tab runs its service on (docs/hive.md §6.9): None (or `""`) for the
    /// service's own folder, `"checkout:<abs>"` or `"branch:<name>"` for a copy elsewhere
    /// (`crate::stack::target`). A STRING: an unknown kind still loads and is refused when used.
    /// One tab per `(service_id, target)`. Rides with `service_id`: carried on reload, never on a
    /// duplicate or clone, cleared by a move, never in a share file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_target: Option<String>,
    /// This tab's part in its workspace's Hive (docs/hive.md §5): `"coordinator"` or
    /// `"worker"`, None for an ordinary tab. A STRING, never an enum: an older build that
    /// meets an unknown variant loads empty state. Like a service tab it is out of the
    /// strip and never `pane.active_tab_id`, but unlike one it is an agent. A reload
    /// carries it (whole-record copy); a duplicate or cloned workspace never gets it, since
    /// a copy of a Hive agent is not a Hive agent; a share file never carries it (allowlist).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hive_role: Option<String>,
    /// Prompts scheduled to be delivered back into THIS tab's agent later (docs/follow-ups.md).
    /// Every path that copies a tab has to decide what happens to these (§3): a reload MOVES
    /// them (carried by the whole-record copy, then cleared on the original in
    /// `carry_tab_state_on_reload`), and a duplicate or cloned workspace starts empty —
    /// otherwise two agents would each get every follow-up.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub follow_ups: Vec<FollowUp>,
    /// Auto-continue (docs/tasks-run-order.md §6.3): each time this tab's agent ends a turn
    /// with nothing Active, maiTerm hands it the next runnable task. A reload carries it
    /// (whole-record copy) and MOVES it (`release_moved_claims`); a duplicate or cloned
    /// workspace starts with it off — two tabs working one queue would each take every task.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_continue: bool,
    /// The task id auto-continue stops after (the human's stop line). Travels with
    /// `auto_continue`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_after: Option<String>,
    /// The commit this tab's agent last had reviewed, recorded by `getReviewBrief`
    /// (claude_code/review_brief.rs, docs/overlord.md §9.5) so the next review covers every
    /// commit since it — the Overlord's review rule fires at most twice an hour, and an agent
    /// that commits logically makes several. A reload carries it (whole-record copy); a
    /// cloned window starts without one, so its first review falls back to the agent's own
    /// account of what it committed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_review: Option<ReviewMark>,
    #[serde(default)]
    pub tab_type: TabType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor_file: Option<EditorFileInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_context: Option<DiffContext>,
    /// Agent Bridge pairing (persisted both sides) — see AgentBridge. The `agent_link`
    /// alias migrates state written before the link→bridge rename.
    #[serde(default, alias = "agent_link", skip_serializing_if = "Option::is_none")]
    pub agent_bridge: Option<AgentBridge>,
    /// Which AI agent runtime this tab is running (Claude/Codex/…), detected at
    /// initSession from the MCP client. `None` until detected; populated by a later
    /// stage. Drives per-runtime resume command, fork capability, and bridge adapter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<crate::state::AgentRuntime>,
    /// maiLink: when true, this tab is exposed to the maiLink mobile companion as a
    /// "chat" (listed, streamable, remotely promptable). Opt-in per tab; also implied
    /// for every agent tab when its workspace has `mailink_native = true`. See
    /// docs/mailink-protocol.md.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mailink_native: bool,
    /// maiLink exception: when true, this tab is held back from maiLink even while the
    /// "make all tabs available in maiLink" preference is on. Only meaningful in that
    /// expose-all mode; ignored in "only tabs I designate" mode (which uses
    /// `mailink_native` instead). See docs/mailink-protocol.md.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mailink_excluded: bool,
}

/// Where a tab's last review ended (`Tab::last_review`). `repo` is the git top level as the
/// agent reported it — a path on the ssh host for a remote tab — so a tab that moves to
/// another repo gets no range rather than a SHA that means nothing there.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReviewMark {
    pub repo: String,
    pub head: String,
    /// Unix seconds.
    pub at: u64,
}

/// A prompt to deliver back into its tab's agent later (docs/follow-ups.md §3).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FollowUp {
    pub id: String,
    pub text: String,
    pub due: FollowUpDue,
    /// "agent" (created over MCP), "human" (from the UI) or "maiterm" (created on the agent's
    /// behalf, §9). A string for the same reason `FollowUpDue.kind` is one.
    pub author: String,
    /// RFC 3339, wall clock.
    pub created_at: String,
    /// Deliver no later than this; past it the follow-up is dropped, and the drop is shown
    /// rather than silent (§6.3). RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

/// When a follow-up comes due.
///
/// A struct with a STRING `kind`, never a Rust enum: this is persisted on `Tab`, and an enum
/// variant an older build doesn't know makes that build fail to parse AppData, load empty
/// state and overwrite the backup. With a string, an unknown kind still deserializes, and the
/// follow-up is simply never due on the older build.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FollowUpDue {
    /// "at" | "service_ready" | "service_stopped" | "task_done" | "script"
    pub kind: String,
    /// kind "at": RFC 3339, wall clock — compared against now on every tick, never turned
    /// into a duration, so a machine that slept through it delivers late rather than shifted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// The workspace the condition points at. Services stay per workspace when a tab moves
    /// (§3); for `task_done`, moving the task's owning tab retargets this to the destination
    /// workspace (`commands::tasks::retarget_task_follow_ups`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// What the condition was about, as it was named when set: the service's name or the task's
    /// title. For the envelope, the list and the priming — the service or task may be renamed or
    /// gone by the time anyone reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// An event condition that has HAPPENED (RFC 3339): from here on the follow-up is due, and
    /// waits only for the agent. Persisted, because the event is observed once — a service
    /// transition isn't seen again after a restart — and delivery may wait hours for the agent.
    /// Set only through `meet_tab_follow_up`, once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub met_at: Option<String>,
    /// What happened, in words for the agent: "it came up", "it crashed", "it was dropped",
    /// "the service was removed". Set with `met_at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    /// kind "script" (§5.1): the watch script itself, inline — never a path, which could be
    /// edited after the human approved what it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// kind "script": the folder it runs in, the tab's as of creation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// kind "remote_script" only (`watch::REMOTE_KIND`, an ssh tab's): the host it runs on (an
    /// ssh tunnel's `host_key`), with `cwd` a folder THERE. Part of the approval key. A separate
    /// kind because an older build ignores this field and would run a `script` here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// kind "script": seconds between runs, and how long one run may take.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_secs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u32>,
    /// kind "script": the human has approved it (or the preference waives approval). Set ONLY
    /// in Rust — by `add_tab_follow_up` from the approved set, or by the approve command — never
    /// taken from what the frontend sends.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approved: bool,
    /// kind "script": what the met run printed, for the envelope. Set with `met_at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pane {
    pub id: String,
    pub name: String,
    pub tabs: Vec<Tab>,
    pub active_tab_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceNote {
    pub id: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// A first-class conversation thread in a Mesh Workspace. Modeled on WorkspaceNote
/// (a persisted Vec on the workspace). Owned by the agent tab that started it; only the
/// owner — or the human, from the cockpit — can complete it. See docs/mesh-workspace.md.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MeshTopic {
    pub id: String,
    /// Human/agent-readable label ("auth-refactor").
    pub label: String,
    /// Case/separator-normalized label used for dedup, so two agents can't coin
    /// near-duplicate topics ("Auth Refactor" vs "auth_refactor") for one thread.
    pub normalized_label: String,
    /// Tab id of the agent that started the topic (the completion authority).
    pub owner_tab_id: String,
    #[serde(default)]
    pub state: MeshTopicState,
    /// Tab ids that have sent or received on this topic.
    #[serde(default)]
    pub participants: Vec<String>,
    /// Per-topic turn counter — drives the soft turn cap and the mesh-map edge weight.
    #[serde(default)]
    pub turn: u32,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum MeshTopicState {
    #[default]
    Open,
    Complete,
}

impl MeshTopic {
    /// Normalize a label for dedup: trim, lowercase, and collapse runs of whitespace /
    /// underscores / hyphens into single hyphens. "Auth Refactor", "auth_refactor", and
    /// "  AUTH   refactor " all map to "auth-refactor".
    pub fn normalize_label(label: &str) -> String {
        label
            .trim()
            .to_lowercase()
            .split(|c: char| c.is_whitespace() || c == '_' || c == '-')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-")
    }

    /// Create an Open topic owned by `owner_tab_id`, who is its first participant.
    /// Test-only constructor: at runtime the frontend `agentMesh` store is authoritative
    /// for topic creation (it mints ids + timestamps and persists the whole registry), so
    /// this is exercised by the Rust unit tests rather than the command layer.
    #[cfg(test)]
    pub fn new(id: String, label: String, owner_tab_id: String, now: String) -> Self {
        let normalized_label = Self::normalize_label(&label);
        let participants = vec![owner_tab_id.clone()];
        Self {
            id,
            label,
            normalized_label,
            owner_tab_id,
            state: MeshTopicState::Open,
            participants,
            turn: 0,
            created_at: now.clone(),
            updated_at: now,
        }
    }
}

/// A named group of tasks inside a workspace (docs/tasks.md §4).
///
/// One agent tab is routinely asked to do two unrelated things at once; a workstream is
/// how those stay apart. The workspace is still the project — this is a *job* within it,
/// named by whoever started it ("Auth refactor", "DB migration").
///
/// Deliberately NOT called a "task list": in kanban a list IS a column, and the board has
/// six of those. Deliberately carries no `tab_id` either — assignment stays on the Task,
/// where the release/remap machinery that survives tab-id churn already lives. In practice
/// every task in a workstream shares one tab, so the owner can be derived for display; a
/// second source of tab truth would fight that machinery.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Workstream {
    pub id: String,
    pub name: String,
    /// Case/whitespace-normalized name — the dedup key within a workspace, so an agent
    /// can't coin "Auth refactor" and "auth-refactor" as two separate jobs. Recomputed on
    /// persist, same contract as `Task::normalized_title`.
    #[serde(default)]
    pub normalized_name: String,
    pub created_at: String,
    pub updated_at: String,
}

/// One service in a workspace's stack (docs/stack.md §3): a dev server, an API, a db —
/// something the project runs, declared once and started as a tab maiTerm owns.
///
/// Deliberately carries NO `tab_id`. "Which tab runs `api`" is derived from the one tab
/// in the workspace whose `Tab::service_id` names this service, so reload (whole-record
/// carry), duplicate (fresh `Tab::new`) and restore need no remap — the tasks system
/// stores `tab_id` on the row and pays a `remapTab` call on every lifecycle path for it.
/// Runtime status is never persisted either: a parked workspace would wake up "crashed".
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Service {
    pub id: String,
    /// The handle agents use ("web", "api").
    pub name: String,
    /// Case/whitespace-normalized name — the dedup key within a workspace. Recomputed on
    /// persist, same contract as `Workstream::normalized_name`.
    #[serde(default)]
    pub normalized_name: String,
    /// Typed into the tab's shell verbatim.
    pub command: String,
    /// Absolute path; defaults to the creating tab's `last_cwd`.
    pub cwd: String,
    /// Exported before the command.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<(String, String)>,
    /// Mirrors `Tab::auto_resume_ssh_command`. Always `None` in v1 (local only); the field
    /// exists so a remote service is a flag flip rather than a schema change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_command: Option<String>,
    /// Start with the workspace.
    #[serde(default)]
    pub auto_start: bool,
    /// The human's last word on whether it runs: set by a start, cleared by a stop (or a
    /// Ctrl-C in its console), and NOT cleared by a crash, a suspend or the app quitting.
    /// A relaunch and a workspace resume start every service that has it, so the stack
    /// comes back as it was left (docs/stack.md §5). Intent, not status — status is still
    /// never persisted.
    #[serde(default)]
    pub was_running: bool,
    /// "never" | "on_crash". ("on_change" needs a file watcher — v3.)
    #[serde(default = "default_restart_policy")]
    pub restart: String,
    /// Regex over the tab's stripped output; first match → `ready`. An optional named
    /// group `port` captures the port. Evaluated by the store's output scan, where it
    /// OVERRIDES the built-in address shapes (docs/stack.md §9).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_pattern: Option<String>,
    /// Last known endpoint — written by maiTerm reading the service's own output, or by an
    /// agent over MCP (`updateService`), never by socket sniffing. Persisted because the
    /// next start usually lands on the same port; consumers label it stale until THIS run
    /// announces one of its own (docs/stack.md §9).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// "human" | "agent" | "suggested".
    pub origin: String,
    /// An agent wrote this definition (`createService`, or `updateService` on a field of it).
    /// A service is HUMAN-DEFINED only when `origin != "agent"` and this is false: agents may
    /// then report its endpoint but never edit it, and a Hive worker may run only those
    /// (docs/hive.md §13.1 spike 15). Kept on duplicate; a share import starts it false, the
    /// human having approved the file. An older build drops it, which only locks agents out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agent_edited: bool,
    /// Running intent for each copy on another checkout (docs/hive.md §6.9), by target: what a
    /// relaunch brings back besides the default copy, which keeps `was_running`. Cleared on
    /// duplicate (the copy would fight the source for its ports); never in a share file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub running_targets: Vec<String>,
    /// This service is another workspace's, used here (docs/hive.md §6.8): its port fills
    /// `{port:<name>}`, and it is never started, stopped or retargeted from here. Kept on
    /// duplicate (it names the other workspace, not this one); never in a share file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_from: Option<ServiceRef>,
    /// `"service"` | `"job"` (docs/hive.md §6.8). A job row is the run queue's, inserted by Rust
    /// while one job runs and removed when it ends: never restarted, never `was_running`, kept
    /// out of the priming, the rollup and the Overlord, and swept on load. A String, so an
    /// older build loads it; written only when it isn't `"service"`.
    #[serde(default = "default_service_kind", skip_serializing_if = "is_plain_service")]
    pub kind: String,
    pub created_at: String,
    pub updated_at: String,
}

pub const SERVICE_KIND: &str = "service";
pub const JOB_KIND: &str = "job";

fn default_service_kind() -> String {
    SERVICE_KIND.to_string()
}

fn is_plain_service(kind: &str) -> bool {
    kind == SERVICE_KIND
}

/// Where a `shared_from` service really lives. Strings only, all defaulted: persisted.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ServiceRef {
    pub workspace_id: String,
    pub service_id: String,
}

fn default_restart_policy() -> String {
    "on_crash".to_string()
}

impl Service {
    /// Same rule as `Workstream::normalize_name`: one normalizer for every human-typed
    /// name in a workspace, so "Web", "web " and "web." are one service.
    pub fn normalize_name(name: &str) -> String {
        Task::normalize_title(name)
    }

    /// A run-queue job's ephemeral row, not a definition.
    pub fn is_job(&self) -> bool {
        self.kind == JOB_KIND
    }

    /// A service cwd must be absolute: the store types it as `cd '<cwd>' && …`, and a
    /// single-quoted `~` is a literal to every shell. The paths that reach here are mostly
    /// human-shaped — a tab's `last_cwd` is displayed as `~/…`, and that is what the modals
    /// prefill and what people type — so expand a leading `~` on the way in, once.
    pub fn expand_cwd(cwd: &str) -> String {
        let cwd = cwd.trim();
        let Some(home) = dirs::home_dir() else { return cwd.to_string() };
        match cwd.strip_prefix("~/") {
            Some(rest) => home.join(rest).to_string_lossy().to_string(),
            None if cwd == "~" => home.to_string_lossy().to_string(),
            None => cwd.to_string(),
        }
    }
}

/// A unit of work owned by a workspace (docs/tasks.md). A workspace IS a project, so
/// tasks live here rather than on the window: they survive window moves and travel with a
/// duplicated or exported workspace. Tabs are an *assignee*, not an owner — a tab id dies
/// on reload, a project does not.
///
/// Written by the human (side panel), by agents over MCP, by Overlord, and by the Claude
/// task-store importer. maiTerm is the source of truth for all of them.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Task {
    pub id: String,
    pub title: String,
    /// Case/whitespace-normalized title, the dedup key within a tab. Recomputed on
    /// persist so it can never drift from `title` (same contract as
    /// `MeshTopic::normalized_label`).
    #[serde(default)]
    pub normalized_title: String,
    /// Longer body: acceptance criteria, links, notes. Markdown; human- and agent-editable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// "backlog" | "todo" | "active" | "blocked" | "review" | "done" | "dropped".
    pub status: String,
    /// Assignee tab; None = workspace backlog, unassigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    /// Task ids that must finish first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_by: Vec<String>,
    /// "human" | "agent" | "overlord" | "imported".
    pub origin: String,
    pub created_at: String,
    pub updated_at: String,
    /// The named job this task belongs to; None = a loose task on the workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workstream_id: Option<String>,
    /// Append-only progress log, oldest first (docs/tasks.md §5). Capped — see
    /// `TASK_NOTE_CAP`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<TaskNote>,
    /// Why a Blocked task is waiting, when the reason is not another task: a question for
    /// the human, something only the human can do, or something outside maiTerm. Lives only
    /// while `status` is "blocked" (`settle_blocker`). Waiting on other tasks is never stored
    /// here; it is derived from `blocked_by`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocker: Option<TaskBlocker>,
    /// Who judges this task once it is in Review (docs/tasks-run-order.md §6.1): `"agent"` (the
    /// agent checks its own work with fresh reviewers). A task that needs the human's look is
    /// Done with `awaiting_check` instead (§6.5). Empty in Review is a Hive worker's report
    /// waiting for the queen to land it. A String, never an enum: an older build
    /// meeting an unknown variant would load empty state.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reviewer: String,
    /// How many agent reviews sent this task back to To-do. Once it is 1, the next agent review
    /// becomes a decision for the human, so an agent can't loop on its own reviews.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub review_rounds: u32,
    /// "Check it" (docs/tasks-run-order.md §6.5): the task is Done, and the human has been asked
    /// to look at it. Done counts as done everywhere (prerequisites, the queue); this only puts a
    /// flag and Looks good / Needs changes on the row. Lives only while `status` is "done".
    #[serde(default, skip_serializing_if = "is_false")]
    pub awaiting_check: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

/// What a Blocked task is waiting for (docs/tasks.md §3.1).
///
/// Before this a blocker was a lane plus free text in `notes`, so nothing could tell "waiting
/// on your decision" from "waiting on eight other tasks", and a decision sat unanswered in a
/// terminal's scrollback while the agent moved on to other work.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskBlocker {
    /// "decision" (the human chooses) | "action" (only the human can do it: a sudo, a
    /// login) | "external" (waiting on something outside maiTerm: a review, CI, a person).
    pub kind: String,
    /// One line: the question, the action, or what is being waited on.
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// Choices for a decision. Empty means the answer is free text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<BlockerOption>,
    /// For an action: the exact command the human has to run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// "many" when the human may tick several of `options` (one Send answers them all), absent
    /// for the ordinary pick-one (docs/tasks.md §3.1.1). A String kind, never an enum: an older
    /// build loading an unknown variant would load empty state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick: Option<String>,
    /// For an action: the tab the command is FOR, when that is not the asking agent's own
    /// (docs/tasks.md §3.1.3). A tab id maiTerm resolved from a name the agent gave, and only
    /// ever one of its mesh peers or its bridge partner. Run runs it there, and the card shows
    /// on that tab's corner too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_in: Option<String>,
    pub asked_at: String,
    /// Same vocabulary as `TaskNote::by`.
    pub asked_by: String,
}

impl TaskBlocker {
    /// Whether the human may pick several options at once.
    pub fn picks_many(&self) -> bool {
        self.kind == "decision" && self.pick.as_deref() == Some(BLOCKER_PICK_MANY) && !self.options.is_empty()
    }
}

/// `TaskBlocker::pick` for a decision whose options the human ticks several of.
pub const BLOCKER_PICK_MANY: &str = "many";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BlockerOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recommended: bool,
    /// A file the human compares this choice by (maiLink 0.37, docs/tasks.md §3.1.4): logo
    /// variants, mixes, video takes. `None` for an ordinary option.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<OptionFile>,
}

/// The file behind a decision option.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OptionFile {
    /// The agent's absolute path, on the tab's ssh host for an ssh tab. Named in the answer
    /// typed back, so the agent never maps an index back to a path.
    pub path: String,
    /// The maiLink asset the file was copied into when the question was asked
    /// (`mailink/decision_files.rs`). `None` for a tab kept out of maiLink. Never the agent's:
    /// an agent-supplied id is stripped before staging, or an agent could put any stored file
    /// (another tab's) on its card. A row imported from another computer (share) may carry
    /// that computer's id, which resolves to nothing here and is served as no file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    /// Seconds into this file where the moment shared by all options starts, so an audio or
    /// video switcher lines take 1's verse at 0:42 up with take 2's at 0:38.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_at: Option<f64>,
}

impl TaskBlocker {
    /// Every asset id this question's options hold: pinned against eviction while it is open.
    pub fn asset_ids(&self) -> impl Iterator<Item = &str> {
        self.options.iter().filter_map(|o| o.file.as_ref()?.asset_id.as_deref())
    }
}

pub const BLOCKER_KINDS: &[&str] = &["decision", "action", "external"];
/// Most choices a decision may offer. MUST match `BLOCKER_OPTION_CAP` in src/lib/tasks/model.ts.
pub const BLOCKER_OPTION_CAP: usize = 6;

/// One line in a task's progress log.
///
/// `detail` is the SPEC — acceptance criteria, links, what "done" means — and it is a
/// whole-field replace, so an agent recording why something is blocked had to read it,
/// rewrite it, and destroy whatever reasoning was there before. There was no other place
/// for it: `replyToOverlord` carries `blockers[]` but that is a window-level escalation
/// which does not attach to the task, so the board showed rows sitting in Blocked with
/// nothing on them saying why.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskNote {
    pub at: String,
    pub text: String,
    /// Who wrote it — same vocabulary as `Task::origin` ("human" | "agent" | "overlord").
    pub by: String,
}

/// Newest notes kept per task. A log is for the last few things that happened, and an agent
/// in a retry loop will append forever; the whole list is persisted on every task write, so
/// an unbounded field costs every unrelated write too.
pub const TASK_NOTE_CAP: usize = 20;

impl Workstream {
    /// Same normalization as `Task::normalize_title` — one rule for every human-typed name
    /// in this subsystem, so "Auth refactor", "auth refactor" and "Auth Refactor." are one
    /// workstream rather than three.
    pub fn normalize_name(name: &str) -> String {
        Task::normalize_title(name)
    }
}

impl Task {
    /// Normalize a title for dedup: collapse whitespace, drop trailing separators,
    /// lowercase. Agents restate the same item with cosmetic drift ("Add auth guard" /
    /// "add auth guard." / "Add  auth   guard"), and both the importer and `createTasks`
    /// re-run over lists they have already recorded, so this key is what keeps
    /// re-migration idempotent (docs/tasks.md §4, §7.3).
    ///
    /// MUST stay in lockstep with `normalizeTitle` in src/lib/tasks/model.ts. The two
    /// languages' whitespace defaults do NOT agree — `char::is_whitespace` covers U+0085
    /// NEL but not U+FEFF, and JS `\s` is the mirror image — so the class is spelled out
    /// on both sides as the union. A pasted BOM is not hypothetical here: titles come from
    /// terminals and transcripts.
    /// Off the board for good, whichever way it left: finished (`done`) or retracted
    /// (`dropped`). Mirrors `isRetired` in src/lib/tasks/model.ts.
    ///
    /// Every "is this row still live" test has to ask THIS, not `status != "done"`. The
    /// release-and-reclaim machinery is the reason: a closing tab releases its live rows to
    /// the project backlog and a restating tab reclaims them by title, so a `dropped` row
    /// treated as live gets released, then reclaimed, then worked — putting back exactly
    /// the task somebody decided against.
    pub fn is_retired(&self) -> bool {
        self.status == "done" || self.status == "dropped"
    }

    /// Drop a blocker that no longer describes the task. One rule, applied by every writer
    /// before disk: a blocker lives only while the stored lane is "blocked". Moving the row out
    /// of Blocked by any route (panel, phone, agent, the answer verb) is what resolves it, so no
    /// surface has to remember to clear it. A blocker the frontend's validation would have
    /// refused (unknown kind, empty question) is dropped too, and so are options past the cap.
    /// Mirrors `settleBlocker` in src/lib/tasks/model.ts.
    pub fn settle_blocker(&mut self) {
        let Some(b) = self.blocker.as_mut() else { return };
        if self.status != "blocked" || !BLOCKER_KINDS.contains(&b.kind.as_str()) || b.question.trim().is_empty() {
            self.blocker = None;
            return;
        }
        b.options.retain(|o| !o.label.trim().is_empty());
        b.options.truncate(BLOCKER_OPTION_CAP);
    }

    /// A lane the HUMAN set (the phone's task writes). Moving into Review asks for the agent's
    /// review, as the panel's "Agent review" does: review for the human no longer exists
    /// (docs/tasks-run-order.md §6.5). Leaving Done clears a check flag.
    pub fn set_status_by_human(&mut self, status: String) {
        if status == "review" && self.status != "review" && self.reviewer != "agent" {
            self.reviewer = "agent".to_string();
        }
        self.status = status;
        self.settle_blocker();
        self.settle_check();
    }

    /// The one-time move off "Review: you" (docs/tasks-run-order.md §6.5, run once per profile
    /// under `Preferences::review_for_human_migrated`): a
    /// row in Review that waited for the human — `reviewer` "human", or empty on a row from
    /// before review kinds — becomes Done and awaiting the human's check. NOT for a Hive
    /// workspace, whose `review` with no reviewer means "reported, waiting for the queen to land
    /// it" and must stay unmet for the workers that depend on it (`hive/waiters.rs`). Never run
    /// at the save gate: a lane Rust changed there would never reach the frontend's copy.
    pub fn migrate_review_for_human(&mut self) {
        if self.status == "review" && self.reviewer != "agent" {
            self.status = "done".to_string();
            self.reviewer.clear();
            self.awaiting_check = true;
        }
        self.settle_check();
    }

    /// The check flag lives only on a Done row. Changes no lane, so it is safe at the save gate:
    /// the frontend reads the flag only on a Done row (`needsCheck`).
    pub fn settle_check(&mut self) {
        if self.status != "done" {
            self.awaiting_check = false;
        }
    }

    pub fn normalize_title(title: &str) -> String {
        fn is_title_ws(c: char) -> bool {
            c.is_whitespace() || c == '\u{feff}'
        }
        title
            .split(is_title_ws)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
            .trim_end_matches(|c: char| matches!(c, '.' | ',' | ';' | ':') || is_title_ws(c))
            .to_lowercase()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workspace {
    pub id: String,
    pub name: String,
    #[serde(alias = "windows")]
    pub panes: Vec<Pane>,
    #[serde(alias = "active_window_id")]
    pub active_pane_id: Option<String>,
    #[serde(default)]
    pub split_root: Option<SplitNode>,
    #[serde(default)]
    pub workspace_notes: Vec<WorkspaceNote>,
    /// Mesh Workspace flag: when true, every agent tab here is bridged to every other
    /// (N:M). Membership IS the roster. See docs/mesh-workspace.md.
    #[serde(default)]
    pub bridge_all: bool,
    /// maiLink flag: when true, every agent tab in this workspace is exposed to the
    /// maiLink mobile companion as a chat (a workspace-wide shortcut for per-tab
    /// `Tab.mailink_native`). See docs/mailink-protocol.md.
    #[serde(default)]
    pub mailink_native: bool,
    /// Topic threads for a Mesh Workspace (empty for normal workspaces). Modeled on
    /// workspace_notes (a persisted Vec).
    #[serde(default)]
    pub mesh_topics: Vec<MeshTopic>,
    /// Legacy group-based linked meshes; deserialize-only and drained into `mesh_links` by
    /// `migrate_app_data` (docs/mesh-workspace.md §17).
    #[serde(default, skip_serializing)]
    pub mesh_group: Option<String>,
    /// Explicitly linked mesh workspaces (docs/mesh-workspace.md §17): workspace IDs whose
    /// agents can message this workspace's agents directly. Non-transitive and symmetric — a
    /// link is active only when both workspaces are meshes (`bridge_all`) in the same window
    /// and list each other. Each topic stays persisted on its owner's workspace, so unlinking
    /// splits visibility without migration. A workspace moved to another window keeps its ids
    /// and only links with peers present there (rejoining if moved back).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mesh_links: Vec<String>,
    /// This workspace's task list (docs/tasks.md). Ordering is the Vec order — there is
    /// no rank field; reordering rewrites the vector.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<Task>,
    /// Named task groups (docs/tasks.md §4) — one per distinct job in this workspace.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workstreams: Vec<Workstream>,
    /// In-memory revision bumped by Rust-side task writers (tab moves, maiLink phone writes,
    /// Hive backend writes). Never serialized (`serde(skip)`): guards `set_workspace_tasks`
    /// against stale whole-list persists and orders `mailink-tasks-changed` deliveries.
    #[serde(skip)]
    pub task_rev: u64,
    /// The services this project runs (docs/stack.md §3). Definitions only — which tab
    /// runs each one is derived from `Tab::service_id`, and status lives in the frontend
    /// store. Travels with a duplicated/exported workspace like `tasks` does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stack: Vec<Service>,
    /// Overlord workspace flag (docs/overlord.md §11): this workspace hosts the Overlord
    /// board + agent tab. At most one per window; excluded from the ordinary workspace
    /// list and reordering. Suspending it stops the agent, never the engine.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overlord: bool,
    /// Exempt every tab in this workspace from Overlord (docs/overlord.md §11). See
    /// `Tab::overlord_exempt` for the per-tab form.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overlord_exempt: bool,
    /// Mute every tab in this workspace (docs/mute.md). See `Tab::muted`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub muted: bool,
    /// The Files root frozen for this workspace (docs/file-tree.md §4.2), in `watch::place`
    /// form: "/abs" locally, "user@host:/abs" on an ssh host. None = the tree follows the
    /// active tab. A String, never an enum, so an older build reading it can't lose state.
    /// Copied with a duplicated workspace, rebased by Move project, never in a share file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_tree_pin: Option<String>,
    /// This workspace is a Hive (docs/hive.md §3.2); None for an ordinary one. Never copied:
    /// a duplicate is refused, a window duplicate skips it, a move to another window is
    /// refused, and a share file leaves it out. An older build drops it on save, and its tabs
    /// come back as plain shells with the Hive's folders left on disk (accepted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hive: Option<crate::hive::Hive>,
    /// The workspace this one is shown under in the sidebar (a Hive under the project it works
    /// on), in the same window; one level deep. Only the human sets it ("Show under ▸");
    /// `set_workspace_parent` refuses a cycle or a second level. An id that no longer names a
    /// workspace in the window just shows this one at the top level, so nothing has to clean
    /// it up when the parent goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub archived_tabs: Vec<Tab>,
    /// Transient flag set after merge import — cleared on workspace activation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub import_highlight: bool,
    /// Whether this workspace is suspended (PTYs killed, resources freed).
    #[serde(default)]
    pub suspended: bool,
    // Old field kept for migration deserialization only
    #[serde(default, alias = "window_sizes", skip_serializing)]
    #[allow(dead_code)]
    pub pane_sizes: Option<PaneSizes>,
}

/// Saved window geometry for a specific monitor configuration.
///
/// `width` and `height` are always logical inner size (DIPs).
/// `x` and `y` are global logical outer origin on macOS/Linux (`physical_position == false`),
/// and unified physical virtual-desktop pixels on Windows (`physical_position == true`).
/// `scale_factor` records the saving monitor's DPI on Windows so mixed-DPI restores know the
/// exact physical footprint before moving across monitors.
/// Legacy Windows entries omit both optional fields and fall back to `x * window_scale` on
/// restore until overwritten on the next save.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowGeometry {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub physical_position: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale_factor: Option<f64>,
}

impl WindowGeometry {
    /// Whether this geometry represents a real, restorable window rect.
    ///
    /// On Windows, minimizing a window moves it to the Win32 off-screen sentinel
    /// `(-32000, -32000)` and collapses its inner size to `0x0` (or the iconic `160x28`
    /// bar). New Windows saves store raw physical coordinates (`physical_position == true`,
    /// sentinel at `-32000`), while legacy entries divided by DPI (100%–300% -> `-32000` to
    /// `-10667` on BOTH axes). Normal multi-monitor setups legitimately use negative
    /// coordinates (e.g. a secondary display at `x = -2560, y = 0`), so a negative coordinate
    /// alone is valid; tiny/extreme sizes and sentinel-range coordinates are not.
    pub fn is_valid(&self) -> bool {
        if !self.x.is_finite()
            || !self.y.is_finite()
            || !self.width.is_finite()
            || !self.height.is_finite()
        {
            return false;
        }
        if let Some(s) = self.scale_factor {
            if !s.is_finite() || s <= 0.0 || s > 10.0 {
                return false;
            }
        }
        // App windows enforce min_inner_size(800, 600); anything below 200x150 is a
        // minimized/collapsed rect (0x0 or Win32 iconic 160x28), and > 30_000 is corrupt.
        if self.width < 200.0
            || self.height < 150.0
            || self.width > 30_000.0
            || self.height > 30_000.0
        {
            return false;
        }
        // Win32 minimized sentinel (-32000, -32000): raw when physical_position is true,
        // or divided by DPI scale (up to 300% = -10667) in legacy entries.
        let sentinel = if self.physical_position { -30_000.0 } else { -10_000.0 };
        if self.x <= sentinel && self.y <= sentinel {
            return false;
        }
        if self.x.abs() > 30_000.0 || self.y.abs() > 30_000.0 {
            return false;
        }
        true
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowData {
    pub id: String,
    pub label: String,
    /// Human-given name for this window, shown in the titlebar and carried to maiLink /
    /// `listWindows`. `None` means unnamed: every surface falls back to something derived
    /// (the active workspace name in the titlebar, the label on the wire), which is why this
    /// stays an Option rather than being seeded with a default at creation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub workspaces: Vec<Workspace>,
    pub active_workspace_id: Option<String>,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: u32,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    /// The Files column (docs/file-tree.md §3.1). Only the human's toggle changes it: a width
    /// change at a streaming agent duplicates its scrollback, so nothing opens it on its own.
    #[serde(default)]
    pub file_tree_open: bool,
    /// Its width in px, clamped to 200–560 by the setter, committed once per resize gesture.
    #[serde(default = "default_file_tree_width")]
    pub file_tree_width: u32,
    /// Window geometry per monitor count (e.g. "1" for single monitor, "2" for dual).
    /// When monitors change, the window repositions to the saved geometry for that count.
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub window_geometry: std::collections::HashMap<String, WindowGeometry>,
    /// Which `window_geometry` entry was written most recently — i.e. which one describes
    /// where this window actually was. Read only when the monitor count is unknowable
    /// (a launch while the displays sleep), and then only for the SIZE.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_geometry_monitors: Option<usize>,
    /// Overlord injection ledger (docs/overlord.md §3): verbatim record of everything the
    /// engine/agent typed into supervised tabs. Frontend-owned format (Rust never
    /// interprets entries); ring-buffered at append time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlord_ledger: Vec<serde_json::Value>,
    /// Legacy Overlord board rows. Deserialize-only: `migrate_app_data` drains these onto
    /// the workspaces that own them (docs/tasks.md §3) and the next save drops the field.
    /// Kept as raw JSON so the retired `OverlordTask` struct doesn't have to live on.
    #[serde(default, skip_serializing)]
    pub overlord_tasks: Vec<serde_json::Value>,
    // Legacy flat fields — migrated to window_geometry on first save
    #[serde(default, skip_serializing)]
    window_x: Option<f64>,
    #[serde(default, skip_serializing)]
    window_y: Option<f64>,
    #[serde(default, skip_serializing)]
    window_width: Option<f64>,
    #[serde(default, skip_serializing)]
    window_height: Option<f64>,
}

impl WindowData {
    pub fn new(label: String) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            label,
            name: None,
            workspaces: Vec::new(),
            active_workspace_id: None,
            sidebar_width: default_sidebar_width(),
            sidebar_collapsed: false,
            file_tree_open: false,
            file_tree_width: default_file_tree_width(),
            window_geometry: std::collections::HashMap::new(),
            last_geometry_monitors: None,
            overlord_ledger: Vec::new(),
            overlord_tasks: Vec::new(),
            window_x: None,
            window_y: None,
            window_width: None,
            window_height: None,
        }
    }

    /// Get geometry for a given monitor count, ignoring any invalid/minimized entry.
    pub fn geometry_for(&self, monitor_count: usize) -> Option<&WindowGeometry> {
        self.window_geometry
            .get(&monitor_count.to_string())
            .filter(|g| g.is_valid())
    }

    /// The last geometry this window was known to have, whatever the display setup was
    /// at the time. For a launch with no readable monitor count: we can't say WHERE the
    /// window belongs, but we do know how big it was, and coming up at that size keeps
    /// the placement that follows the displays returning from changing the width — a
    /// width change at a live agent re-renders its retained transcript into permanent
    /// duplicate scrollback.
    pub fn last_geometry(&self) -> Option<&WindowGeometry> {
        self.last_geometry_monitors
            .and_then(|count| self.geometry_for(count))
            // Windows saved before that was recorded still have entries. With exactly one
            // valid configuration on file there is no ambiguity about which describes them.
            .or_else(|| {
                let mut valid = self.window_geometry.values().filter(|g| g.is_valid());
                let first = valid.next()?;
                valid.next().is_none().then_some(first)
            })
    }

    /// Migrate legacy flat fields into the geometry map (called on first save).
    pub fn migrate_legacy_geometry(&mut self, monitor_count: usize) {
        if let (Some(x), Some(y), Some(w), Some(h)) = (self.window_x, self.window_y, self.window_width, self.window_height) {
            let geom = WindowGeometry { x, y, width: w, height: h, physical_position: false, scale_factor: None };
            if geom.is_valid() {
                self.window_geometry.entry(monitor_count.to_string()).or_insert(geom);
            }
            self.window_x = None;
            self.window_y = None;
            self.window_width = None;
            self.window_height = None;
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AppData {
    #[serde(default)]
    pub windows: Vec<WindowData>,
    // Old fields kept for migration deserialization only
    #[serde(default, skip_serializing)]
    pub workspaces: Option<Vec<Workspace>>,
    #[serde(default, skip_serializing)]
    pub active_workspace_id: Option<String>,
    #[serde(default, skip_serializing)]
    pub layout: Option<Layout>,
    #[serde(default, skip_serializing)]
    pub sidebar_width: Option<u32>,
    #[serde(default, skip_serializing)]
    pub sidebar_collapsed: Option<bool>,
    #[serde(default)]
    pub preferences: Preferences,
    /// One-time marker for the tab-liveness reconcile (clears the stale `pty_id`
    /// high-watermark and stamps proper `suspended_at` on tabs that weren't
    /// actually running). Once set, `pty_id` is authoritative and steady-state
    /// restore never consults scrollback timestamps again.
    #[serde(default)]
    pub tab_liveness_reconciled: bool,
    /// Watch-script approvals (docs/follow-ups.md §5.1), as `watch::script_hash` digests: a script
    /// the human approved once re-arms without asking again. Newest last, capped
    /// (`watch::MAX_APPROVALS`). Here, not in `Preferences`, because the frontend writes
    /// preferences back whole and a stale copy would drop an approval. Written only by the
    /// approve command.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approved_watch_scripts: Vec<String>,
}

impl AppData {
    pub fn window(&self, label: &str) -> Option<&WindowData> {
        self.windows.iter().find(|w| w.label == label)
    }

    pub fn window_mut(&mut self, label: &str) -> Option<&mut WindowData> {
        self.windows.iter_mut().find(|w| w.label == label)
    }

    /// Whether nothing from this tab may notify the human (docs/mute.md): the tab is muted, or
    /// its workspace is. A tab this state doesn't know is not muted.
    pub fn tab_muted(&self, tab_id: &str) -> bool {
        self.windows.iter().flat_map(|w| &w.workspaces).any(|ws| {
            ws.panes
                .iter()
                .flat_map(|p| &p.tabs)
                .any(|t| t.id == tab_id && (ws.muted || t.muted))
        })
    }

    /// How many live tabs (any window) claim `session_id` via their OWN runtime's session-id
    /// trigger var. Duplicating a tab intentionally copies the var (reload = duplicate + close
    /// original; fork = duplicate + branch), so >1 claimant is a legitimate TRANSIENT state —
    /// but two tabs actually RUNNING one session is never intended. Callers use this to
    /// disambiguate: maiLink resolves a contested sid to the transcript-named host, and
    /// auto-resume replays fork (`--fork-session`) instead of plain-resuming a contested sid.
    pub fn session_id_claimants(&self, session_id: &str) -> usize {
        self.windows
            .iter()
            .flat_map(|w| &w.workspaces)
            .flat_map(|ws| &ws.panes)
            .flat_map(|p| &p.tabs)
            .filter(|t| {
                let var = crate::state::agent_runtime::descriptor(t.runtime.unwrap_or_default())
                    .session_id_var;
                t.trigger_variables.get(var).map(String::as_str) == Some(session_id)
            })
            .count()
    }

    /// Collect every tab ID across all windows (live + archived). Used to
    /// identify orphan rows in side tables (e.g. scrollback DB).
    pub fn all_tab_ids(&self) -> std::collections::HashSet<String> {
        let mut ids = std::collections::HashSet::new();
        for win in &self.windows {
            for ws in &win.workspaces {
                for pane in &ws.panes {
                    for tab in &pane.tabs {
                        ids.insert(tab.id.clone());
                    }
                }
                for tab in &ws.archived_tabs {
                    ids.insert(tab.id.clone());
                }
            }
        }
        ids
    }

    /// Every tab with its POSITION: (window, workspace, pane or `"archived"`, tab). Position,
    /// not id, is what says whether an import touched a tab — a moved tab keeps its id, so a
    /// copy restored into the pane it was moved out of shares that id with the live one. The
    /// window is part of it because an import writes only into the first window: a workspace
    /// that lives in another one is pushed in again whole, ids and all.
    fn tabs_with_position(&self) -> impl Iterator<Item = (TabPosition, &Tab)> {
        self.windows.iter().flat_map(|win| {
            win.workspaces.iter().flat_map(move |ws| {
                ws.panes
                    .iter()
                    .flat_map(move |p| p.tabs.iter().map(move |t| (tab_position(&win.label, &ws.id, &p.id, &t.id), t)))
                    .chain(ws.archived_tabs.iter().map(move |t| (tab_position(&win.label, &ws.id, "archived", &t.id), t)))
            })
        })
    }

    /// Taken just before an import, for `settle_follow_ups_after_import`.
    pub fn follow_up_snapshot(&self) -> FollowUpSnapshot {
        let mut snap = FollowUpSnapshot::default();
        for (pos, tab) in self.tabs_with_position() {
            snap.positions.insert(pos);
            for f in &tab.follow_ups {
                snap.ids.insert(f.id.clone(), tab.id.clone());
            }
        }
        snap
    }

    /// After an import, restore the one invariant follow-ups depend on — **no follow-up is held
    /// by two tabs** — and log any the import removed (docs/follow-ups.md §3).
    ///
    /// Imports put tabs back as straight clones, follow-ups and all, so a copy can land beside
    /// the tab its follow-ups have since moved to: A reloaded to A′ and then A restored, or A
    /// dragged to another pane and then restored into its old one. Each would deliver every
    /// follow-up twice. A move keeps the follow-up's id, so this is exact: a tab at a position
    /// that existed before the import keeps what it holds, and a tab the import put somewhere
    /// keeps only follow-ups nobody else holds yet. One that genuinely went away with its tab
    /// comes back with it.
    ///
    /// The losses are DERIVED, before minus after, rather than enumerated per import mode —
    /// an overwrite drops tabs created since the backup, a full replace drops everything, and
    /// neither needs its own bookkeeping to be reported.
    pub fn settle_follow_ups_after_import(&mut self, before: &FollowUpSnapshot) {
        // Positions the import didn't create hold first claim.
        let mut held: std::collections::HashSet<String> = std::collections::HashSet::new();
        for (pos, tab) in self.tabs_with_position() {
            if before.positions.contains(&pos) {
                held.extend(tab.follow_ups.iter().map(|f| f.id.clone()));
            }
        }
        // Everything else: first copy wins, later copies lose it. Same traversal order as
        // `tabs_with_position`, open-coded because it needs `&mut`.
        for win in &mut self.windows {
            let win_label = win.label.clone();
            for ws in &mut win.workspaces {
                let ws_id = ws.id.clone();
                let tabs = ws
                    .panes
                    .iter_mut()
                    .flat_map(|p| {
                        let pid = p.id.clone();
                        p.tabs.iter_mut().map(move |t| (pid.clone(), t))
                    })
                    .chain(ws.archived_tabs.iter_mut().map(|t| ("archived".to_string(), t)));
                for (container, tab) in tabs {
                    if before.positions.contains(&tab_position(&win_label, &ws_id, &container, &tab.id)) {
                        continue;
                    }
                    let had = tab.follow_ups.len();
                    tab.follow_ups.retain(|f| held.insert(f.id.clone()));
                    if tab.follow_ups.len() < had {
                        log::info!(
                            "follow-ups: import put tab {} back holding {} follow-up(s) another tab already has; kept them there only",
                            &tab.id[..tab.id.len().min(8)],
                            had - tab.follow_ups.len()
                        );
                    }
                }
            }
        }
        // Whatever existed before and exists nowhere now, the import dropped.
        for (id, tab_id) in &before.ids {
            if !held.contains(id) {
                log::warn!(
                    "follow-ups: follow-up {} on tab {} was dropped by the import",
                    &id[..id.len().min(8)],
                    &tab_id[..tab_id.len().min(8)]
                );
            }
        }
    }
}

/// What `settle_follow_ups_after_import` compares against: every tab position, and every
/// follow-up id with the tab holding it, from just before an import.
#[derive(Default)]
pub struct FollowUpSnapshot {
    positions: std::collections::HashSet<TabPosition>,
    ids: std::collections::HashMap<String, String>,
}

/// (window label, workspace id, pane id or `"archived"`, tab id) — see `tabs_with_position`.
type TabPosition = (String, String, String, String);

fn tab_position(window: &str, workspace: &str, container: &str, tab: &str) -> TabPosition {
    (window.to_string(), workspace.to_string(), container.to_string(), tab.to_string())
}

fn default_sidebar_width() -> u32 {
    // Keep in sync with SIDEBAR_DEFAULT_WIDTH in workspaces.svelte.ts.
    215
}

pub const FILE_TREE_MIN_WIDTH: u32 = 200;
pub const FILE_TREE_MAX_WIDTH: u32 = 560;

fn default_file_tree_width() -> u32 {
    280
}

fn default_file_tree_sticky_max() -> u32 {
    5
}

fn default_file_tree_density() -> String {
    "normal".to_string()
}

fn default_file_tree_icons() -> String {
    "color".to_string()
}

fn default_font_size() -> u32 {
    13
}

fn default_notes_font_size() -> u32 {
    13
}

fn default_font_family() -> String {
    "Menlo".to_string()
}

fn default_cursor_style() -> CursorStyle {
    CursorStyle::Block
}

fn default_cursor_blink() -> bool {
    true
}

fn default_auto_save_interval() -> u32 {
    10
}

/// Lines of history each terminal keeps in memory. Was 10,000: alacritty stores every row at
/// full width (24 bytes per cell, blank ones included), so a full terminal cost ~40 MB and
/// 167 of them held 6.7 GB. 3,000 is ~13 MB.
fn default_scrollback_limit() -> u32 {
    3000
}

/// The default before `default_scrollback_limit` was lowered — a stored value equal to this
/// was never chosen, so the one-time migration moves it to the new default.
pub(crate) const OLD_DEFAULT_SCROLLBACK_LIMIT: u32 = 10000;

fn default_prompt_patterns() -> Vec<String> {
    vec![
        "\\u@\\h:\\d\\p".to_string(),
        "\\h \\u[\\d]\\p".to_string(),
        "[\\u@\\h \\d]\\p".to_string(),
        "PS \\d>".to_string(),
        "\\d>".to_string(),
    ]
}

fn default_theme() -> String {
    "tokyo-night".to_string()
}

fn default_notify_min_duration() -> u32 {
    5
}

// Mesh loop-control limits default to 0 = OFF. By default a Mesh Workspace flows freely
// (no pause/backstop); a user can opt into any of the three caps in Preferences → Mesh.
fn default_mesh_soft_cap() -> u32 {
    0
}

fn default_mesh_hard_cap() -> u32 {
    0
}

fn default_mesh_topic_ttl_minutes() -> u32 {
    0
}

fn default_notification_mode() -> String {
    "auto".to_string()
}

/// Git Bash when Git for Windows is installed, else PowerShell (windows_setup::resolve_shell).
/// Saved preferences from before this default keep the "powershell" they were written with.
fn default_windows_shell() -> String {
    "auto".to_string()
}

fn default_file_link_action() -> String {
    "modifier_click".to_string()
}

fn default_backup_exclude_scrollback() -> bool {
    true
}

fn default_backup_trim_age() -> String {
    "1m".to_string()
}

fn default_tab_button_style() -> String {
    "hover".to_string()
}

/// Terminal renderer: "dom" (default — xterm.js DOM renderer, no GPU/canvas
/// compositing so it can't ghost) or "canvas" (legacy @xterm/addon-canvas).
/// DOM is correct here because Rust owns scrollback and we render only one
/// bounded viewport, so the canvas/webgl throughput advantage never applied.
fn default_terminal_renderer() -> String {
    "dom".to_string()
}

fn default_true() -> bool {
    true
}

/// Session restore scope: "all" (default — restore every workspace's active
/// tab(s) live) or "last_active" (only the last-active workspace).
fn default_session_restore_mode() -> String {
    "all".to_string()
}

fn default_notes_width() -> u32 {
    320
}

fn default_tasks_width() -> u32 {
    320
}

/// Height of the service console drawer (docs/stack.md §7). A drawer, not a dock: it
/// floats over the terminal area, so this height never resizes the tab underneath.
fn default_stack_console_height() -> u32 {
    300
}

fn default_toast_font_size() -> u32 {
    14
}

fn default_toast_width() -> u32 {
    400
}

fn default_toast_duration() -> u32 {
    8
}

fn default_notification_sound() -> String {
    "default".to_string()
}

fn default_notification_volume() -> u32 {
    50
}

/// Deserialize notification_sound: accepts string or bool (migration from old format).
fn deserialize_notification_sound<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StringOrBool {
        Str(String),
        Bool(bool),
    }
    match StringOrBool::deserialize(deserializer)? {
        StringOrBool::Str(s) => Ok(s),
        StringOrBool::Bool(true) => Ok("default".to_string()),
        StringOrBool::Bool(false) => Ok("none".to_string()),
    }
}

fn default_trigger_cooldown() -> f64 {
    5.0
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum TriggerActionType {
    #[default]
    Notify,
    #[serde(rename = "send_command")]
    SendCommand,
    #[serde(rename = "set_tab_state")]
    SetTabState,
    #[serde(rename = "enable_auto_resume")]
    EnableAutoResume,
    #[serde(rename = "replay_auto_resume")]
    ReplayAutoResume,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriggerActionEntry {
    pub action_type: TriggerActionType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_state: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VariableMapping {
    pub name: String,
    pub group: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Trigger {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub pattern: String,
    /// New: array of actions to execute on match
    #[serde(default)]
    pub actions: Vec<TriggerActionEntry>,
    pub enabled: bool,
    #[serde(default)]
    pub workspaces: Vec<String>,
    #[serde(default)]
    pub tabs: Vec<String>,
    #[serde(default = "default_trigger_cooldown")]
    pub cooldown: f64,
    /// Variable extraction from capture groups (ordered)
    #[serde(default)]
    pub variables: Vec<VariableMapping>,
    /// When true, the pattern is plain text matched against TUI-normalized output
    /// (spaces in the pattern match any gap caused by cursor positioning).
    #[serde(default)]
    pub plain_text: bool,
    /// Match mode: "regex" | "plain_text" | "variable". When present, takes precedence over plain_text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_mode: Option<String>,
    /// Links this trigger to an app-provided default template (e.g. "claude-resume").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_id: Option<String>,
    /// True when the user has manually edited this default trigger.
    /// Prevents auto-updating from the app-provided template.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub user_modified: bool,
}

// ─── Overlord (docs/overlord.md) ────────────────────────────────────────────────────────
//
// Rule schema for the per-window supervisor. Mirrors Trigger's lifecycle contract
// (default_id / user_modified / seeded defaults / hidden ids) but fires on semantic
// state (`when`) instead of output text, and the payload is a directive sequence
// instead of an action enum. TS mirror in src/lib/overlord/types.ts.

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum OverlordCondition {
    /// `min_tokens` is an absolute floor on top of the percentage. A percentage alone means
    /// very different things on a 200k and a 1M window. A field, not a new variant: an older
    /// build ignores it, where a new variant would make it load EMPTY state.
    ContextPct {
        at_or_above: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_tokens: Option<u64>,
    },
    TurnEnd,
    Commit,
    TabIdle { minutes: u64 },
    TaskStale { days: u64 },
    AgentUnready,
    NoTodoList,
    PermissionPending { minutes: u64 },
    DirectiveUnacked { minutes: u64 },
}

/// The mechanical floor that makes envelope-free injection safe. These fields are
/// deliberately NOT editable via Overlord's proposeRuleChanges MCP surface — only the
/// preferences UI writes them (docs/overlord.md §10 field tiers).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlordGuards {
    /// Agent states the target tab may be in ("idle" | "active" | "permission"); default idle or
    /// active (`DEFAULT_AGENT_STATES` in src/lib/overlord/format.ts — a busy agent takes a typed
    /// message the way it takes the human's own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_state: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_quiet_ms: Option<u64>,
    /// Hard precondition: a live agent REPL in the tab — an absent agent means the
    /// directive lands in a bash shell.
    pub require_live_repl: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_per_hour: Option<u32>,
    /// Serialize directives per tab (also what keeps ack matching unambiguous).
    pub only_if_no_outstanding: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "until", rename_all = "snake_case")]
pub enum OverlordGate {
    TurnEnd,
    Ack,
    ContextBelow { pct: u64 },
    IdleMs { ms: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlordStep {
    /// "process" (free-text directive) | "slash" (slash command).
    pub kind: String,
    pub text: String,
    /// Slash steps only: runtimes this step is valid for ("claude" | "codex" | "gemini");
    /// omitted = all. The engine skips + ledgers `skipped_runtime` on mismatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtimes: Option<Vec<String>>,
    /// Gate to await after injection; None = fire-and-forget.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "await")]
    pub await_gate: Option<OverlordGate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
    /// "abort" | "continue" | "notify_human" | "escalate_to_overlord".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_timeout: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlordRule {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub enabled: bool,
    /// Workspace ids this rule is scoped to; empty = global (v1 scope: global + workspace).
    #[serde(default)]
    pub workspaces: Vec<String>,
    /// Seconds, per tab.
    #[serde(default)]
    pub cooldown: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub user_modified: bool,
    /// "default" | "user" | "proposed".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    pub when: OverlordCondition,
    pub guards: OverlordGuards,
    #[serde(default)]
    pub sequence: Vec<OverlordStep>,
    /// Rule ids / default_ids this rule replaces where both are in scope. A scoped
    /// override can't share the parent's default_id (seeding assumes one rule per id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<Vec<String>>,
}

/// One managed agent account — see `docs/login.md`.
///
/// **Carries no credential material, ever** (§9.1). Tokens live in the OS keychain under
/// maiTerm's own service name; a `/login` credential is never ours to hold at all — it sits in
/// the account's config root, which Claude Code owns. This struct is metadata only, and it is
/// persisted to `aiterm-state.json`, which is plaintext and the file we tell people to inspect
/// when debugging.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ManagedAccount {
    pub id: String,
    /// Runtime slug — "claude", "codex", "gemini", "grok". Matches `accounts::Runtime::slug`.
    /// A string rather than an enum so an unknown runtime in persisted state loads instead of
    /// failing the whole file; the registry decides what is actually supported.
    pub runtime: String,
    /// User-facing name. Defaults to the email or org read back after login.
    pub label: String,
    /// Read back from the runtime after login. `email` + `org_id` are also the duplicate
    /// detection key (§5.1): the browser reuses its session, so "add a second account" can
    /// silently return the first, and an account list may never hold two rows for one account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_name: Option<String>,
    /// Plan as the runtime reports it ("max", "pro"…). Display only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// Unix seconds.
    #[serde(default)]
    pub created_at: u64,
    /// Last time an interactive browser sign-in completed for this account's root (unix seconds).
    /// Set on initial add and on "Sign in again". Claude interactive logins have a ~30-day
    /// absolute ceiling, so this drives an honest age hint without parsing Claude's Keychain blob.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_signed_in_at: Option<u64>,
    /// Last time this root was confirmed to still resolve to THIS identity (§6.1). Absence of
    /// a token falls through the precedence list to whatever login exists on the host, so
    /// identity is verified positively and `loggedIn` is never treated as confirmation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified_at: Option<u64>,
    /// SSH hosts this account's remote token may be sent to (§6).
    ///
    /// **This answers *whether* to propagate, never *which* account.** Only the ACTIVE account
    /// is ever consulted (`accounts::remote_account_for_host`), so an entry here on an inactive
    /// account reaches nothing — there is no precedence between accounts because there is never
    /// more than one in the question.
    ///
    /// A bare `nova` covers every user on that host; `ews@nova` covers only that pairing. Note
    /// the direction that does NOT hold: an `ews@nova` entry does not match a bare `nova`
    /// target, so an entry has to match the form tabs actually connect with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_hosts: Vec<String>,
    /// Send this account's token to every SSH host, while it is the active account.
    ///
    /// §6 originally said enablement is "per host, explicit, and never inferred", on the
    /// grounds that a standing one-year credential should not land somewhere maiTerm chose.
    /// That is still the right warning, but it made the common case — one person, one account,
    /// boxes they own — a typing exercise, so it is now a choice made once with the trade
    /// stated rather than a rule the app enforces.
    ///
    /// **Several accounts may hold this at once, and that is not a conflict.** An earlier
    /// version claimed at most one could, and had the pane enforce it; that was solving a
    /// problem created by resolving across all accounts. Since only the active account is
    /// consulted, two accounts each saying "cover everything when I am in use" cannot contend.
    ///
    /// Actual delivery is still tracked in `remote_seen_hosts`, so turning this on no longer
    /// leaves the user without an inventory of where the token went (§9.4).
    #[serde(default)]
    pub remote_all_hosts: bool,
    /// SSH hosts this account's current remote token has actually been staged onto (§9.4).
    ///
    /// Backend-owned: appended by `prepare_remote_account_token` whenever a push succeeds
    /// (`ready`), preserved across frontend `set_preferences` writes while `token_minted_at`
    /// matches, and cleared when the token is removed or re-minted. Derived from what happened
    /// rather than from configuration, so removing a host from `remote_hosts` or using
    /// `remote_all_hosts` still leaves an honest inventory of where the standing credential went.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_seen_hosts: Vec<String>,
    /// When the remote token was minted, unix seconds. Expiry is DERIVED from this
    /// (`minted_at` + 1 year), never parsed out of a credential blob (§7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_minted_at: Option<u64>,
    /// Opt-in: also inject this account's 1-year `setup-token` (`CLAUDE_CODE_OAUTH_TOKEN` +
    /// whitelisted `CLAUDE_CODE_SUBSCRIPTION_TYPE`) into LOCAL tabs spawned under this account,
    /// alongside `CLAUDE_CONFIG_DIR`. Avoids Claude's ~30-day interactive `/login` expiry when
    /// switching between accounts, with the documented §8 scope trade-off (no Remote Control or
    /// claude.ai web connectors locally; local MCP servers and hooks work normally). Off by
    /// default; cleared whenever the token is removed.
    #[serde(default)]
    pub use_token_locally: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum CursorStyle {
    #[default]
    Block,
    Underline,
    Bar,
}

/// What the Make this a Hive wizard starts from (docs/hive.md §3, Preferences → Hive). A draft
/// the human already typed still wins. Every kind is a String, never an enum: an older build
/// would load a new variant as EMPTY state. Empty strings and `None` mean the built-in default.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct HiveDefaults {
    /// Tool ids as `hive_detect_tools` reports them (`DetectedTool.id`). One not detected on
    /// this machine any more is dropped by the wizard, silently.
    pub tools: Vec<String>,
    /// Skill packs (`DetectedTool.pack`) every detected member of which was picked: the wizard
    /// picks the pack's CURRENT members too, so a skill the pack adds later comes with it.
    pub packs: Vec<String>,
    pub coordinator_model: String,
    pub coordinator_effort: String,
    pub worker_model: String,
    pub worker_effort: String,
    /// Workers at once; `None` is Create's own default.
    pub cap: Option<u32>,
    pub budget_dollars: Option<u32>,
    pub push_after_land: bool,
    /// "" (built-in: the queen only) | "coordinator" | "all" | "none".
    pub phone: String,
    /// Prefills "Rules for every agent".
    pub rules: String,
    /// Who approves the queen's access grants (hosts, sockets, tools) in a new Hive: "" (built-in:
    /// the queen) | "coordinator" | "ask". `hive::create::apply_approval_defaults`.
    pub access_approval: String,
    /// Who approves her other settings changes: "" (built-in: Ask me) | "coordinator" | "ask".
    pub settings_approval: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preferences {
    /// UI font size (non-terminal elements)
    #[serde(default = "default_font_size")]
    pub ui_font_size: u32,
    #[serde(default = "default_font_size")]
    pub font_size: u32,
    #[serde(default = "default_font_family")]
    pub font_family: String,
    #[serde(default = "default_cursor_style")]
    pub cursor_style: CursorStyle,
    #[serde(default = "default_cursor_blink")]
    pub cursor_blink: bool,
    #[serde(default = "default_auto_save_interval")]
    pub auto_save_interval: u32,
    #[serde(default = "default_scrollback_limit")]
    pub scrollback_limit: u32,
    /// One-time marker for the lowered scrollback default. Once set, the migration never
    /// runs again, so a user who deliberately sets 10,000 afterwards keeps it.
    #[serde(default)]
    pub scrollback_limit_default_migrated: bool,
    #[serde(default = "default_prompt_patterns")]
    pub prompt_patterns: Vec<String>,
    #[serde(default = "default_true")]
    pub clone_cwd: bool,
    #[serde(default = "default_true")]
    pub clone_scrollback: bool,
    #[serde(default = "default_true")]
    pub clone_ssh: bool,
    #[serde(default = "default_true")]
    pub clone_history: bool,
    #[serde(default = "default_true")]
    pub clone_notes: bool,
    #[serde(default = "default_true")]
    pub clone_auto_resume: bool,
    #[serde(default = "default_true")]
    pub clone_variables: bool,
    #[serde(default = "default_true")]
    pub number_duplicated_tabs: bool,
    /// Let a tab dragged onto a pane's edge zone create a new split. Off by default:
    /// the top edge zone sits directly under the tab bar, so a few pixels of downward
    /// drift while clicking a tab splits the pane instead of selecting the tab.
    /// Splitting stays available from the tab context menu and Cmd+D.
    #[serde(default)]
    pub drag_to_split: bool,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default)]
    pub shell_title_integration: bool,
    #[serde(default = "default_true")]
    pub shell_integration: bool,
    /// One-time marker for the "shell_integration default-on" migration. Once
    /// set, the migration never re-flips it, so a user who deliberately turns
    /// Command Completion off stays off across launches.
    #[serde(default)]
    pub shell_integration_default_migrated: bool,
    #[serde(default)]
    pub custom_themes: Vec<serde_json::Value>,
    #[serde(default = "default_true")]
    pub restore_session: bool,
    /// How much of the previous session to bring back live on launch:
    /// "all" (default) respawns + auto-resumes every workspace's active tab(s);
    /// "last_active" restores only the last-active workspace and leaves the rest
    /// suspended until visited. Only meaningful when `restore_session` is on.
    #[serde(default = "default_session_restore_mode")]
    pub session_restore_mode: String,
    /// One-time marker for the "restore_session default-on" migration. Once set,
    /// the migration never re-flips it, so a user who deliberately turns Restore
    /// on Relaunch off stays off across launches.
    #[serde(default)]
    pub restore_session_default_migrated: bool,
    /// One-time marker for the move off "Review: you" (docs/tasks-run-order.md §6.5,
    /// `Task::migrate_review_for_human`). ONE time, not every load: a Hive worker's report is
    /// Review with no reviewer, and a deleted Hive leaves its rows behind in an ordinary
    /// workspace, where an every-load pass would turn unlanded work into Done.
    #[serde(default)]
    pub review_for_human_migrated: bool,
    /// Legacy field kept for migration deserialization only.
    #[serde(default, skip_serializing)]
    #[allow(dead_code)]
    pub notify_on_completion: bool,
    #[serde(default = "default_notification_mode")]
    pub notification_mode: String,
    #[serde(default = "default_notify_min_duration")]
    pub notify_min_duration: u32,
    #[serde(default = "default_notes_font_size")]
    pub notes_font_size: u32,
    #[serde(default = "default_font_family")]
    pub notes_font_family: String,
    #[serde(default = "default_notes_width")]
    pub notes_width: u32,
    /// Width of the task side panel (docs/tasks.md §6).
    #[serde(default = "default_tasks_width")]
    pub tasks_width: u32,
    /// Height of the service console drawer (docs/stack.md §7).
    #[serde(default = "default_stack_console_height")]
    pub stack_console_height: u32,
    #[serde(default = "default_true")]
    pub notes_word_wrap: bool,
    #[serde(default = "default_toast_font_size")]
    pub toast_font_size: u32,
    #[serde(default = "default_toast_width")]
    pub toast_width: u32,
    #[serde(default = "default_toast_duration")]
    pub toast_duration: u32,
    #[serde(default = "default_notification_sound")]
    #[serde(deserialize_with = "deserialize_notification_sound")]
    pub notification_sound: String,
    #[serde(default = "default_notification_volume")]
    pub notification_volume: u32,
    #[serde(default = "default_true")]
    pub migrate_tab_notes: bool,
    #[serde(default)]
    pub notes_scope: Option<String>,
    #[serde(default)]
    pub workspace_sort_order: String,
    #[serde(default)]
    pub show_workspace_tab_count: bool,
    #[serde(default = "default_tab_button_style")]
    pub tab_button_style: String,
    /// Terminal renderer: "dom" (default) or "canvas".
    #[serde(default = "default_terminal_renderer")]
    pub terminal_renderer: String,
    #[serde(default)]
    pub triggers: Vec<Trigger>,
    /// Default trigger IDs the user has intentionally deleted (prevents re-seeding).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_default_triggers: Vec<String>,
    /// Whether the user has been prompted to enable Claude Code integrations.
    #[serde(default)]
    pub claude_triggers_prompted: bool,
    /// One-time flip of the pre-six-lane `backlog` rows to `todo`. MUST be a flag, not an
    /// unconditional remap: `backlog` used to be the default for every new task ("not
    /// started"), but is now a deliberate parking lot, so running the remap twice would
    /// drag every task a human or agent had parked back into the active board.
    #[serde(default)]
    pub tasks_backlog_vocabulary_migrated: bool,
    /// maiTerm task tracking (docs/tasks.md). On by default: task state should be
    /// consistent whether or not anyone is supervising. Gates BOTH the initSession
    /// priming and whether the task MCP tools are offered at all — an agent that is
    /// never told to use them shouldn't be carrying their schemas either.
    #[serde(default = "default_true")]
    pub tasks_enabled: bool,
    /// Workspace stack (docs/stack.md). On by default. Gates the stack MCP tools and the
    /// priming line, same contract as `tasks_enabled`: an agent never told about the stack
    /// shouldn't carry eleven tool schemas for it.
    #[serde(default = "default_true")]
    pub stack_enabled: bool,
    /// Managed agent accounts (docs/login.md). **Four states, not two** (§10): setup is a
    /// separate artifact from the toggle, because turning this on the first time has to teach
    /// and authenticate before it can mean anything. `accounts_setup_complete` false = "Set
    /// up…"; true + `accounts_enabled` false = configured but injecting nothing, reversible in
    /// one click; clearing setup revokes and drops back to false.
    #[serde(default)]
    pub accounts_setup_complete: bool,
    /// Off by default. maiTerm holding logins is opt-in, and is refused outright on a machine
    /// carrying managed settings (§3.4).
    #[serde(default)]
    pub accounts_enabled: bool,
    /// The accounts themselves — metadata only, never credential material (§9.1).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub managed_accounts: Vec<ManagedAccount>,
    /// Runtime slug -> account id. One active account *per runtime*, so a Claude account and a
    /// Codex account can be live at once. A map rather than an `active` flag on the account,
    /// which would invite two rows both claiming it.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub active_account_ids: std::collections::BTreeMap<String, String>,
    /// Overlord master switch (docs/overlord.md). Off by default — the per-window engine
    /// only ticks when enabled.
    #[serde(default)]
    pub overlord_enabled: bool,
    /// Propose-mode (docs/overlord.md §3): rules land on the board as proposed directives
    /// the human clicks to send, instead of firing autonomously. Default on for trust-building.
    #[serde(default = "default_true")]
    pub overlord_propose_mode: bool,
    /// The Overlord AGENT answers tabs' escalations (docs/overlord.md §9.1.2). Off by default:
    /// a tab then asks its human directly and is never told to escalate, and the agent never
    /// relays a tab's decision to the human — the board and Loom already carry it. On: tabs
    /// escalate and wait, and the agent answers them with `driveTab`, from the playbook.
    /// Not in `preference_meta`: an agent must not be able to hand itself this job.
    #[serde(default)]
    pub overlord_answers_escalations: bool,
    /// The human's standing answers for the Overlord agent (§9.1.2) — one entry per line of
    /// guidance, window-wide. The agent PROPOSES additions through `proposeRuleChanges`; only
    /// an approval writes here. Not in `preference_meta`, for the same reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlord_playbook: Vec<String>,
    /// Defaults for new Hives (docs/hive.md §3). Not in `preference_meta`: an agent must not
    /// be able to change what a new Hive may spend, or which tools it gets, by setPreference.
    #[serde(default)]
    pub hive_defaults: HiveDefaults,
    /// Follow-ups (docs/follow-ups.md §4): an agent schedules a prompt back into its own tab.
    /// A sub-feature of the Overlord — the toggle sits under "Enable Overlord" and does
    /// nothing while it is off. Default on, so turning the Overlord on brings follow-ups with
    /// it. Never read this alone: ask `follow_ups_live()`.
    #[serde(default = "default_true")]
    pub follow_ups_enabled: bool,
    /// A follow-up that comes due while its tab's agent has exited relaunches the agent (its
    /// runtime's own resume command) and is delivered once it is up (docs/follow-ups.md §6.2).
    /// A preference because it starts a session, and spends quota, without the human there.
    #[serde(default = "default_true")]
    pub follow_ups_resume_agent: bool,
    /// Agents working when maiTerm quits are told to carry on after it starts again
    /// (docs/follow-ups.md §6.4). Never read this alone: ask `restart_resume_live()`.
    #[serde(default = "default_true")]
    pub restart_resume_agents: bool,
    /// Quit from the menu asks first whether they should.
    #[serde(default)]
    pub restart_resume_ask: bool,
    /// Run agents' watch scripts (docs/follow-ups.md §5.1) without asking the human to approve
    /// each one. Off by default: a watch script runs later, unattended, outside the agent
    /// runtime's own permission check. NEVER in `preference_meta` — an agent that could set this
    /// over setPreference could approve its own scripts.
    #[serde(default)]
    pub follow_ups_scripts_unattended: bool,
    /// The Chrome extension link (docs/browser-link.md): installs the native-messaging host and
    /// lists the browser tools to agents. Not in `preference_meta` — the human turns it on.
    #[serde(default)]
    pub browser_link_enabled: bool,
    /// Apple Mail for agents (docs/apple-mail.md): lists the read-only mail tools. Off by default
    /// and NEVER in `preference_meta` — only the human opens their mail to agents.
    #[serde(default)]
    pub mail_enabled: bool,
    /// The Mail account ids (the UUID in a mailbox URL) agents may read. Empty = none: an account
    /// is readable only once the human ticks it. Not in `preference_meta` either.
    #[serde(default)]
    pub mail_accounts: Vec<String>,
    /// Files (docs/file-tree.md §16): the human's view settings for the project tree. None of
    /// them is in `preference_meta` — agents get purpose-built tools instead. Values are bools,
    /// numbers and Strings, never enums, so an older build reading them loses nothing.
    /// Master switch: the column, its shortcut and (later) its MCP tools.
    #[serde(default = "default_true")]
    pub file_tree_enabled: bool,
    /// Follow the active tab's folder (§4.2); off = stay where the human put it.
    #[serde(default = "default_true")]
    pub file_tree_follow: bool,
    /// Reveal the active editor tab's file when it is under the root.
    #[serde(default = "default_true")]
    pub file_tree_auto_reveal: bool,
    /// A single click opens a preview tab that the next click replaces (§10.5).
    #[serde(default = "default_true")]
    pub file_tree_preview_tabs: bool,
    /// Show dotfiles. A client-side filter: Rust always lists them, flagged.
    #[serde(default = "default_true")]
    pub file_tree_show_hidden: bool,
    /// Show gitignored entries (dimmed). Also client-side: Rust flags, never drops.
    #[serde(default = "default_true")]
    pub file_tree_show_ignored: bool,
    /// Extra names hidden from the tree, as gitignore lines (`node_modules`, `*.log`). Applied in
    /// Rust's listing on top of the built-ins (.git, .DS_Store, Thumbs.db), which always apply.
    #[serde(default)]
    pub file_tree_exclude: Vec<String>,
    /// Git decorations (§7): the hub's git worker runs only while this is on.
    #[serde(default = "default_true")]
    pub file_tree_git: bool,
    /// Agent activity in the tree (§9): the ledger's marks reach the open trees (rails, pulses,
    /// badges). Off, the ledger still records, for `getAgentFileActivity` and the guard that
    /// asks before moving a file an agent is writing.
    #[serde(default = "default_true")]
    pub file_tree_agent_activity: bool,
    /// Turn baselines (§14): an agent's first edit of a file in a turn reads the file first, in
    /// the PreToolUse hook (25 ms at most), for "Compare with Turn Start" and `showDiff` `@turn`.
    /// Off, nothing is read and what was kept is dropped.
    #[serde(default = "default_true")]
    pub file_tree_turn_baselines: bool,
    /// The Files MCP tools (revealInTree, getTreeSelection, getAgentFileActivity), listed only
    /// while this and `file_tree_enabled` are on (§9.6).
    #[serde(default = "default_true")]
    pub file_tree_agent_tools: bool,
    /// Sticky ancestor rows at the top of the tree; 0 turns them off.
    #[serde(default = "default_file_tree_sticky_max")]
    pub file_tree_sticky_max: u32,
    /// Row height: "compact" (20 px), "normal" (22), "comfortable" (24).
    #[serde(default = "default_file_tree_density")]
    pub file_tree_density: String,
    /// "color" or "mono" file icons.
    #[serde(default = "default_file_tree_icons")]
    pub file_tree_icons: String,
    /// Vim keys in the tree (§11.2). Off: bare letters are never commands.
    #[serde(default)]
    pub file_tree_vim_keys: bool,
    /// Overlord ruleset. Global across windows; workspace-scoped rules bind via rule.workspaces.
    #[serde(default)]
    pub overlord_rules: Vec<OverlordRule>,
    /// Default Overlord rule IDs the user has intentionally deleted (prevents re-seeding).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_default_overlord_rules: Vec<String>,
    /// Enable the Claude Code IDE/MCP integration server.
    /// `claude_code_ide` alias migrates state from before the per-runtime key rename.
    #[serde(default = "default_true", alias = "claude_code_ide")]
    pub claude_ide: bool,
    /// Enable MCP bridge over SSH (reverse tunnel to expose local MCP tools to remote Claude Code).
    #[serde(default = "default_true", alias = "claude_code_ide_ssh")]
    pub claude_ide_ssh: bool,
    /// Enable Claude Code hooks integration (registers lifecycle hooks in ~/.claude/settings.json).
    #[serde(default = "default_true", alias = "claude_code_hooks")]
    pub claude_hooks: bool,
    /// Enable hooks-based auto-resume (initSession sets session ID, auto-configures resume).
    #[serde(default = "default_true", alias = "claude_code_auto_resume")]
    pub claude_auto_resume: bool,
    /// Enable the Codex IDE/MCP integration (writes ~/.codex/config.toml). Default on.
    #[serde(default = "default_true")]
    pub codex_ide: bool,
    /// Enable the Codex MCP bridge over SSH. Default on (mirrors claude_ide_ssh).
    #[serde(default = "default_true")]
    pub codex_ide_ssh: bool,
    /// Enable Codex lifecycle hooks (command hooks in ~/.codex/hooks.json). Default on.
    #[serde(default = "default_true")]
    pub codex_hooks: bool,
    /// Enable Codex hooks-based auto-resume. Default on.
    #[serde(default = "default_true")]
    pub codex_auto_resume: bool,
    /// Suppress the one-time Codex hook-trust prompt friction (advanced; default OFF —
    /// the trust prompt is a one-time interactive approval we deliberately keep).
    #[serde(default)]
    pub codex_hooks_bypass_trust: bool,
    /// Enable Antigravity (`agy`) IDE/MCP integration (installs plugin in ~/.gemini/config/plugins/maiterm). Default on.
    #[serde(default = "default_true")]
    pub gemini_ide: bool,
    /// Enable the Antigravity (`agy`) MCP bridge over SSH. Default on.
    #[serde(default = "default_true")]
    pub gemini_ide_ssh: bool,
    /// Enable Antigravity (`agy`) lifecycle hooks in the maiTerm plugin. Default on.
    #[serde(default = "default_true")]
    pub gemini_hooks: bool,
    /// Enable Antigravity (`agy`) hooks-based auto-resume (`agy --conversation`). Default on.
    #[serde(default = "default_true")]
    pub gemini_auto_resume: bool,
    /// Default open state for the composer dock on tabs that haven't been explicitly toggled.
    #[serde(default = "default_true")]
    pub composer_default_open: bool,
    /// Windows shell preference: "auto" (default), "powershell", "pwsh", "cmd", "gitbash", "wsl"
    #[serde(default = "default_windows_shell")]
    pub windows_shell: String,
    /// The Windows Claude setup wizard has opened by itself once: it does so only on the first
    /// launch that finds something missing; Preferences opens it any time.
    #[serde(default)]
    pub claude_setup_prompted: bool,
    /// File link click behavior: "click", "modifier_click", "alt_click", "disabled"
    #[serde(default = "default_file_link_action")]
    pub file_link_action: String,
    /// Backup directory path (None = scheduled backups disabled)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_directory: Option<String>,
    /// Scheduled backup interval: "off", "hourly", "daily", "weekly", "monthly"
    #[serde(default)]
    pub backup_interval: String,
    /// Deprecated: exports are always compressed now. Kept for deserialization compat.
    #[serde(default = "default_true", skip_serializing)]
    #[allow(dead_code)]
    pub backup_compress: bool,
    /// Exclude terminal scrollback from backups
    #[serde(default = "default_backup_exclude_scrollback")]
    pub backup_exclude_scrollback: bool,
    /// Auto-delete old backups
    #[serde(default)]
    pub backup_trim_enabled: bool,
    /// Max age for auto-trim: "1h", "1d", "1w", "1m", "1y"
    #[serde(default = "default_backup_trim_age")]
    pub backup_trim_age: String,
    /// Auto-suspend inactive workspaces after N minutes (0 = disabled)
    #[serde(default)]
    pub auto_suspend_minutes: u32,
    /// Group active (non-suspended) tabs before suspended ones
    #[serde(default)]
    pub group_active_tabs: bool,
    /// Automatically check for updates on app launch
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,

    /// Quick Open: show hidden/dotfiles by default
    #[serde(default)]
    pub quick_open_show_hidden: bool,

    /// Quick Open: show gitignored files by default
    #[serde(default)]
    pub quick_open_show_ignored: bool,

    /// Mesh Workspace soft per-topic turn cap (N): delivery pauses at this many turns on a
    /// topic, surfacing a resume/complete prompt in the cockpit (docs/mesh-workspace.md §10).
    #[serde(default = "default_mesh_soft_cap")]
    pub mesh_soft_cap: u32,
    /// Mesh Workspace hard per-topic turn ceiling (M ≫ N): an absolute backstop — at M turns
    /// the topic force-pauses and cannot be resumed (only completed) so an unwatched runaway
    /// can't run unbounded.
    #[serde(default = "default_mesh_hard_cap")]
    pub mesh_hard_cap: u32,
    /// Mesh Workspace per-topic TTL in minutes (0 = disabled): a topic open longer than this
    /// (since creation or last resume) force-pauses — the away-from-keyboard time backstop.
    #[serde(default = "default_mesh_topic_ttl_minutes")]
    pub mesh_topic_ttl_minutes: u32,
    /// maiLink: master switch for the mobile-companion LAN bridge. When false (default),
    /// the maiLink listener is not started and no device can connect. See
    /// docs/mailink-protocol.md.
    #[serde(default)]
    pub mailink_enabled: bool,
    /// maiLink exposure default: when true (default), every *agent* tab is available to
    /// paired phones as a chat, minus per-tab opt-outs (`Tab.mailink_excluded`). When
    /// false, only tabs the user explicitly designates (`Tab.mailink_native` or
    /// `Workspace.mailink_native`) are available. See docs/mailink-protocol.md.
    #[serde(default = "default_true")]
    pub mailink_expose_all: bool,
    /// maiLink: paired mobile devices (each holds a revocable bearer token). See
    /// docs/mailink-protocol.md §2.3/§3.
    #[serde(default)]
    pub mailink_devices: Vec<MailinkDevice>,
    /// maiLink doorbell: OPTIONAL override for the shared push relay (self-hosters only). Empty ⇒
    /// use the built-in default (the Flexmark-operated worker). The doorbell is multi-tenant and
    /// needs NO per-user secret — each phone mints its own capability. See docs/mailink-protocol.md §6.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mailink_relay_url: Option<String>,
    /// Comms integration provider ("mattermost"; Slack may follow).
    #[serde(default = "default_comms_provider")]
    pub comms_provider: String,
    /// Comms server base URL, e.g. "https://chat.example.com". None/empty = not configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comms_server_url: Option<String>,
    /// Comms bot bearer token. NEVER list in preference_meta() — it must not be readable
    /// via the getPreferences/setPreference MCP tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comms_bot_token: Option<String>,
    /// Comms usernames whose thread @mentions carry FULL operator authority (everyone else
    /// is scoped: investigate + reply only, destructive actions need operator confirmation).
    /// Matched case-insensitively against the post author's username. Deliberately NOT in
    /// preference_meta() — no chat message may edit who is trusted, only the human via the UI.
    #[serde(default)]
    pub comms_authorized_users: Vec<String>,
    /// Operator's free-text guidance for how the agent should communicate on chat threads
    /// (tone, formatting, what to include/avoid). Delivered to the agent via bindCommsThread /
    /// readCommsThread as `operator_instructions`. Deliberately NOT in preference_meta() — it's
    /// operator harness; no chat message may rewrite how the agent is told to behave.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comms_instructions: Option<String>,
    /// Comms usernames allowed to SUMMON the bot (start a thread pickup via @mention in a
    /// monitored channel), without carrying full authority — their messages stay support-tier
    /// during the work. Authorized users can always summon. Same preference_meta exclusion.
    #[serde(default)]
    pub comms_pickup_users: Vec<String>,
}

fn default_comms_provider() -> String {
    "mattermost".to_string()
}

/// Chat monitoring config for a tab: the channels it listens to for @bot summons.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommsMonitor {
    pub channels: Vec<CommsMonitorChannel>,
}

/// One monitored channel + the watcher's per-channel cursor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommsMonitorChannel {
    pub id: String,
    /// Display name at selection time (UI/injection labels only).
    pub name: String,
    /// Team url-name the channel belongs to — used to build thread permalinks.
    pub team_name: String,
    /// Newest create_at (ms) already scanned. Starts at "now" when monitoring is
    /// enabled (no history replay). Held (not advanced) past an undelivered summon
    /// so it is naturally re-tried when the tab becomes free/live.
    #[serde(default)]
    pub last_seen_create_at: i64,
}

/// What a tab remembers about a thread it has already worked and released.
///
/// Releasing a finished thread is the normal ending (the agent must not camp on one of
/// its slots waiting for a human), and an `@mention` summons it straight back. Without a
/// receipt every one of those returns looks like first contact, so the pickup re-sends the
/// entire transcript AND re-downloads every attachment in it — for a thread the agent read
/// twenty minutes ago and may still have in context.
///
/// The receipt is what lets a re-summon deliver only what is NEW. It is per-tab on
/// purpose: if another tab is summoned to the same thread, that tab has never seen it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommsThreadReceipt {
    pub root_id: String,
    pub channel_id: String,
    /// Newest post actually injected into the session — `CommsBinding::last_delivered_
    /// create_at` at the moment of release. NOT the scan cursor: that one runs ahead, past
    /// ambient posts the agent was never shown, and trimming against it would drop them
    /// silently while telling the agent they had been delivered.
    pub delivered_through: i64,
    /// The agent session that did the work. A DIFFERENT session (restart, resume, a fresh
    /// agent in the same tab) never saw any of it, so the receipt does not apply and the
    /// full transcript is sent. This is what makes trimming safe rather than a gamble —
    /// though it cannot see a compaction or a /clear, which keep the same session id, so
    /// the trimmed payload always tells the agent how to pull the thread back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub released_at: i64,
}

/// A tab's binding to an external chat thread (/maiterm resolve). The comms watcher
/// polls the thread and injects new human replies into the tab's agent session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommsBinding {
    /// Provider this binding belongs to ("mattermost").
    pub provider: String,
    /// Server base URL snapshot at bind time.
    pub server_url: String,
    pub channel_id: String,
    /// Thread root post id — replies are posted with this as root.
    pub root_id: String,
    /// Original permalink, for display.
    pub permalink: String,
    /// Newest provider create_at (ms) already delivered to the session; the watcher
    /// only forwards posts newer than this.
    pub last_seen_create_at: i64,
    /// Newest post actually INJECTED into the agent's session. Lags `last_seen_create_at`,
    /// which is a scan cursor and jumps past ambient posts the watcher deliberately does
    /// not deliver. This is the one a thread receipt records: it is the only honest answer
    /// to "what has this session actually been shown?".
    #[serde(default)]
    pub last_delivered_create_at: i64,
    pub bound_at: i64,
    /// Deliver EVERY human reply on this thread, not just @mentions of the bot. Set on
    /// threads the agent itself opened (startCommsThread): it asked the question, so the
    /// answers are for it — humans shouldn't have to @mention a bot they didn't summon.
    /// Summoned/resolve-bound threads stay mention-gated (they're humans' threads; the
    /// bot is a participant, not the owner).
    #[serde(default)]
    pub deliver_all_replies: bool,
    /// The agent bound this thread itself (bindCommsThread), so nobody has yet agreed to its
    /// posting there: its next postCommsReply files a `comms_post` request, and the human's
    /// approval clears this. A summoned thread (a person @mentioned the bot) and a thread the
    /// human approved never set it. Default false keeps bindings saved before 2026-11-09 posting.
    #[serde(default)]
    pub outbound_needs_approval: bool,
}

/// A paired maiLink mobile device. The bearer token is stored hashed (never raw); deleting
/// the record instantly revokes the device.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailinkDevice {
    pub id: String,
    pub name: String,
    /// SHA-256 hex of the device's bearer token (never store the raw token).
    pub token_hash: String,
    /// Device's push token (APNs or FCM), set via /push-register after pairing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_token: Option<String>,
    /// Which push sender the relay uses for this device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_platform: Option<String>,
    /// APNs environment / FCM project hint ("sandbox" | "production").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_env: Option<String>,
    /// Per-device doorbell capability the phone minted from the shared relay
    /// (HMAC of the relay's CAP_SECRET over platform:push_token). The desktop presents this on
    /// every /push so the multi-tenant relay accepts the wake without a per-user shared key.
    /// See docs/mailink-protocol.md §6.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_cap: Option<String>,
    /// Doorbell kinds this device asked NOT to be pushed (docs/mailink-protocol.md §6.2). Kept
    /// verbatim, unknown kinds included, so a newer phone and an older desktop never fight over
    /// a word one of them doesn't know. Pushes only: the WS `attention` frame is unaffected.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub push_mute: Vec<String>,
    /// The name this device shows for THIS desktop in a push (docs/mailink-protocol.md §6.3),
    /// chosen by the phone and sent on /push-register only while it holds several pairings. The
    /// relay puts it in the alert's subtitle. Replaced on every register; absent clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alert_name: Option<String>,
    /// The device's hardware model as the phone reports it ("iPhone17,1"), on `/pair` and every
    /// `/push-register` that carries it (v0.38). Shown in Preferences so two phones that iOS
    /// names alike can be told apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_model: Option<String>,
    /// The device's OS as the phone reports it ("iOS 27.2"), like `device_model`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_version: Option<String>,
    /// The human renamed this device in Preferences: `name` is theirs from then on, and a
    /// `/push-register` carrying the phone's own `device_name` no longer replaces it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub name_set_on_desktop: bool,
    pub created_at: i64,
    #[serde(default)]
    pub last_seen_at: i64,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            ui_font_size: default_font_size(),
            font_size: default_font_size(),
            font_family: default_font_family(),
            cursor_style: default_cursor_style(),
            cursor_blink: default_cursor_blink(),
            auto_save_interval: default_auto_save_interval(),
            scrollback_limit: default_scrollback_limit(),
            scrollback_limit_default_migrated: true,
            prompt_patterns: default_prompt_patterns(),
            clone_cwd: true,
            clone_scrollback: true,
            clone_ssh: true,
            clone_history: true,
            clone_notes: true,
            clone_auto_resume: true,
            clone_variables: true,
            number_duplicated_tabs: true,
            drag_to_split: false,
            theme: default_theme(),
            shell_title_integration: false,
            shell_integration: true,
            shell_integration_default_migrated: true,
            custom_themes: Vec::new(),
            restore_session: true,
            session_restore_mode: default_session_restore_mode(),
            restore_session_default_migrated: true,
            review_for_human_migrated: true,
            notify_on_completion: false,
            notification_mode: default_notification_mode(),
            notify_min_duration: default_notify_min_duration(),
            notes_font_size: default_notes_font_size(),
            notes_font_family: default_font_family(),
            notes_width: default_notes_width(),
            tasks_width: default_tasks_width(),
            stack_console_height: default_stack_console_height(),
            notes_word_wrap: true,
            toast_font_size: default_toast_font_size(),
            toast_width: default_toast_width(),
            toast_duration: default_toast_duration(),
            notification_sound: default_notification_sound(),
            notification_volume: default_notification_volume(),
            migrate_tab_notes: true,
            notes_scope: None,
            workspace_sort_order: String::new(),
            show_workspace_tab_count: false,
            tab_button_style: default_tab_button_style(),
            terminal_renderer: default_terminal_renderer(),
            triggers: Vec::new(),
            hidden_default_triggers: Vec::new(),
            claude_triggers_prompted: false,
            tasks_backlog_vocabulary_migrated: false,
            tasks_enabled: true,
            stack_enabled: true,
            accounts_setup_complete: false,
            accounts_enabled: false,
            managed_accounts: Vec::new(),
            active_account_ids: std::collections::BTreeMap::new(),
            overlord_enabled: false,
            overlord_propose_mode: true,
            overlord_answers_escalations: false,
            overlord_playbook: Vec::new(),
            hive_defaults: HiveDefaults::default(),
            follow_ups_enabled: true,
            follow_ups_resume_agent: true,
            restart_resume_agents: true,
            restart_resume_ask: false,
            follow_ups_scripts_unattended: false,
            browser_link_enabled: false,
            mail_enabled: false,
            mail_accounts: Vec::new(),
            file_tree_enabled: true,
            file_tree_follow: true,
            file_tree_auto_reveal: true,
            file_tree_preview_tabs: true,
            file_tree_show_hidden: true,
            file_tree_show_ignored: true,
            file_tree_exclude: Vec::new(),
            file_tree_git: true,
            file_tree_agent_activity: true,
            file_tree_turn_baselines: true,
            file_tree_agent_tools: true,
            file_tree_sticky_max: default_file_tree_sticky_max(),
            file_tree_density: default_file_tree_density(),
            file_tree_icons: default_file_tree_icons(),
            file_tree_vim_keys: false,
            overlord_rules: Vec::new(),
            hidden_default_overlord_rules: Vec::new(),
            claude_ide: true,
            claude_ide_ssh: true,
            claude_hooks: true,
            claude_auto_resume: true,
            codex_ide: true,
            codex_ide_ssh: true,
            codex_hooks: true,
            codex_auto_resume: true,
            codex_hooks_bypass_trust: false,
            gemini_ide: true,
            gemini_ide_ssh: true,
            gemini_hooks: true,
            gemini_auto_resume: true,
            composer_default_open: true,
            windows_shell: default_windows_shell(),
            claude_setup_prompted: false,
            file_link_action: default_file_link_action(),
            backup_directory: None,
            backup_interval: String::new(),
            backup_compress: true,
            backup_exclude_scrollback: true,
            backup_trim_enabled: false,
            backup_trim_age: default_backup_trim_age(),
            auto_suspend_minutes: 0,
            group_active_tabs: false,
            auto_check_updates: true,
            quick_open_show_hidden: false,
            quick_open_show_ignored: false,
            mesh_soft_cap: default_mesh_soft_cap(),
            mesh_hard_cap: default_mesh_hard_cap(),
            mesh_topic_ttl_minutes: default_mesh_topic_ttl_minutes(),
            mailink_enabled: false,
            mailink_expose_all: true,
            mailink_devices: Vec::new(),
            mailink_relay_url: None,
            comms_provider: default_comms_provider(),
            comms_server_url: None,
            comms_bot_token: None,
            comms_authorized_users: Vec::new(),
            comms_instructions: None,
            comms_pickup_users: Vec::new(),
        }
    }
}

impl Preferences {
    /// Whether follow-ups are on at all (docs/follow-ups.md §4). THE one place this is
    /// decided: the tool list, the priming line and the handler all ask here, so none of them
    /// can disagree about whether an agent was told the feature exists. The frontend mirrors
    /// it as `preferencesStore.followUpsLive`.
    pub fn follow_ups_live(&self) -> bool {
        self.overlord_enabled && self.follow_ups_enabled
    }

    /// Whether working agents carry on after a restart (docs/follow-ups.md §6.4).
    pub fn restart_resume_live(&self) -> bool {
        self.follow_ups_live() && self.restart_resume_agents
    }

    /// Whether the Overlord agent answers escalations (docs/overlord.md §9.1.2). Decides what
    /// supervised agents are TOLD — the priming line and `replyToOverlord`'s description — so
    /// it is one predicate, mirrored as `preferencesStore.escalationsToOverlord`.
    pub fn escalations_to_overlord(&self) -> bool {
        self.overlord_enabled && self.overlord_answers_escalations
    }
}

impl Tab {
    /// Not in the tab strip, so never `pane.active_tab_id`: a stack service or a Hive tab
    /// (docs/hive.md §5). Twin of the frontend's `isStripHidden`.
    pub fn is_strip_hidden(&self) -> bool {
        self.service_id.is_some() || self.hive_role.is_some()
    }

    /// Runs a stack service, so it is not an agent. A Hive tab is hidden but IS an agent,
    /// which is why "is this an agent" asks this and not `is_strip_hidden`. Twin of the
    /// frontend's `isServiceTab`.
    pub fn is_service_tab(&self) -> bool {
        self.service_id.is_some()
    }

    /// Terminal tab parked on disk (`suspend_tab`, `suspend_workspace`, `mark_tabs_suspended`,
    /// or boot reconcile) rather than live. Non-terminal tabs are never suspended.
    pub fn is_suspended(&self) -> bool {
        matches!(self.tab_type, TabType::Terminal) && self.suspended_at.is_some()
    }

    /// Drop the stack binding and the copy it named: a tab leaving its workspace takes the
    /// process with it but not the binding (docs/stack.md §5).
    pub fn unbind_service(&mut self) {
        self.service_id = None;
        self.service_target = None;
    }

    pub fn new(name: String) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            pty_id: None,
            scrollback: None,
            custom_name: false,
            pinned: false,
            restore_cwd: None,
            restore_ssh_command: None,
            restore_remote_cwd: None,
            auto_resume_cwd: None,
            auto_resume_ssh_command: None,
            auto_resume_remote_cwd: None,
            auto_resume_command: None,
            auto_resume_remembered_command: None,
            auto_resume_pinned: false,
            auto_resume_enabled: true,
            notes: None,
            notes_mode: None,
            notes_open: false,
            tasks_open: false,
            overlord_exempt: false,
            muted: false,
            composer_open: None,
            composer_draft: None,
            mesh_purpose: None,
            trigger_variables: HashMap::new(),
            archived_name: None,
            archived_at: None,
            suspended_at: None,
            archived_tasks: Vec::new(),
            wake_on_resume: false,
            tab_type: TabType::default(),
            editor_file: None,
            last_cwd: None,
            diff_context: None,
            import_highlight: false,
            agent_bridge: None,
            runtime: None,
            mailink_native: false,
            mailink_excluded: false,
            comms_binding: None,
            comms_bindings: Vec::new(),
            comms_monitor: None,
            comms_thread_receipts: Vec::new(),
            service_id: None,
            service_target: None,
            hive_role: None,
            follow_ups: Vec::new(),
            auto_continue: false,
            stop_after: None,
            last_review: None,
        }
    }

    pub fn new_editor(name: String, file_info: EditorFileInfo) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            pty_id: None,
            scrollback: None,
            custom_name: true,
            pinned: false,
            restore_cwd: None,
            restore_ssh_command: None,
            restore_remote_cwd: None,
            auto_resume_cwd: None,
            auto_resume_ssh_command: None,
            auto_resume_remote_cwd: None,
            auto_resume_command: None,
            auto_resume_remembered_command: None,
            auto_resume_pinned: false,
            auto_resume_enabled: true,
            notes: None,
            notes_mode: None,
            notes_open: false,
            tasks_open: false,
            overlord_exempt: false,
            muted: false,
            composer_open: None,
            composer_draft: None,
            mesh_purpose: None,
            trigger_variables: HashMap::new(),
            archived_name: None,
            archived_at: None,
            suspended_at: None,
            archived_tasks: Vec::new(),
            wake_on_resume: false,
            tab_type: TabType::Editor,
            editor_file: Some(file_info),
            last_cwd: None,
            diff_context: None,
            import_highlight: false,
            agent_bridge: None,
            runtime: None,
            mailink_native: false,
            mailink_excluded: false,
            comms_binding: None,
            comms_bindings: Vec::new(),
            comms_monitor: None,
            comms_thread_receipts: Vec::new(),
            service_id: None,
            service_target: None,
            hive_role: None,
            follow_ups: Vec::new(),
            auto_continue: false,
            stop_after: None,
            last_review: None,
        }
    }

    pub fn new_diff(name: String, diff_context: DiffContext) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            pty_id: None,
            scrollback: None,
            custom_name: true,
            pinned: false,
            restore_cwd: None,
            restore_ssh_command: None,
            restore_remote_cwd: None,
            auto_resume_cwd: None,
            auto_resume_ssh_command: None,
            auto_resume_remote_cwd: None,
            auto_resume_command: None,
            auto_resume_remembered_command: None,
            auto_resume_pinned: false,
            auto_resume_enabled: true,
            notes: None,
            notes_mode: None,
            notes_open: false,
            tasks_open: false,
            overlord_exempt: false,
            muted: false,
            composer_open: None,
            composer_draft: None,
            mesh_purpose: None,
            trigger_variables: HashMap::new(),
            archived_name: None,
            archived_at: None,
            suspended_at: None,
            archived_tasks: Vec::new(),
            wake_on_resume: false,
            tab_type: TabType::Diff,
            editor_file: None,
            last_cwd: None,
            diff_context: Some(diff_context),
            import_highlight: false,
            agent_bridge: None,
            runtime: None,
            mailink_native: false,
            mailink_excluded: false,
            comms_binding: None,
            comms_bindings: Vec::new(),
            comms_monitor: None,
            comms_thread_receipts: Vec::new(),
            service_id: None,
            service_target: None,
            hive_role: None,
            follow_ups: Vec::new(),
            auto_continue: false,
            stop_after: None,
            last_review: None,
        }
    }
}

impl Pane {
    pub fn new(name: String) -> Self {
        let tab = Tab::new("Terminal".to_string());
        let tab_id = tab.id.clone();
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            tabs: vec![tab],
            active_tab_id: Some(tab_id),
        }
    }
}

impl Workspace {
    pub fn new(name: String) -> Self {
        let pane = Pane::new("Terminal".to_string());
        let pane_id = pane.id.clone();
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            panes: vec![pane],
            active_pane_id: Some(pane_id.clone()),
            split_root: Some(SplitNode::Leaf { pane_id }),
            workspace_notes: Vec::new(),
            bridge_all: false,
            mailink_native: false,
            mesh_topics: Vec::new(),
            mesh_group: None,
            mesh_links: Vec::new(),
            tasks: Vec::new(),
            workstreams: Vec::new(),
            task_rev: 0,
            stack: Vec::new(),
            overlord: false,
            overlord_exempt: false,
            muted: false,
            file_tree_pin: None,
            hive: None,
            parent_id: None,
            archived_tabs: Vec::new(),
            import_highlight: false,
            suspended: false,
            pane_sizes: None,
        }
    }

    /// Whether two workspaces in the same window are directly linked as mesh peers.
    /// Non-transitive and symmetric: both must be meshes (`bridge_all`) and mutually list
    /// each other in `mesh_links`.
    pub fn is_mesh_linked_with(&self, other: &Workspace) -> bool {
        self.id != other.id
            && self.bridge_all
            && other.bridge_all
            && self.mesh_links.iter().any(|id| id == &other.id)
            && other.mesh_links.iter().any(|id| id == &self.id)
    }
}

#[cfg(test)]
mod hive_defaults_tests {
    use super::*;

    #[test]
    fn hive_defaults_load_from_absent_partial_and_full_records() {
        // A state file from before the field: empty defaults, nothing else disturbed.
        let p: Preferences = serde_json::from_str("{}").unwrap();
        assert_eq!(p.hive_defaults, HiveDefaults::default());

        // A partial record (an older or newer build's): what's missing is the default.
        let p: Preferences = serde_json::from_str(r#"{"hive_defaults":{"tools":["cli:ffmpeg"],"cap":6}}"#).unwrap();
        assert_eq!(p.hive_defaults.tools, vec!["cli:ffmpeg".to_string()]);
        assert_eq!(p.hive_defaults.cap, Some(6));
        assert_eq!(p.hive_defaults.budget_dollars, None);
        assert_eq!(p.hive_defaults.phone, "");

        // A phone value this build doesn't know is kept as written, never an error.
        let p: Preferences = serde_json::from_str(r#"{"hive_defaults":{"phone":"someday"}}"#).unwrap();
        assert_eq!(p.hive_defaults.phone, "someday");

        // Round trip.
        let mut p = Preferences::default();
        p.hive_defaults = HiveDefaults {
            tools: vec!["mcp:figma".into()],
            packs: vec!["gstack".into()],
            coordinator_model: "opus".into(),
            coordinator_effort: "high".into(),
            worker_model: "sonnet".into(),
            worker_effort: "medium".into(),
            cap: Some(8),
            budget_dollars: Some(25),
            push_after_land: true,
            phone: "all".into(),
            rules: "use pnpm".into(),
            access_approval: "ask".into(),
            settings_approval: "coordinator".into(),
        };
        let back: Preferences = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back.hive_defaults, p.hive_defaults);
    }
}

#[cfg(test)]
mod mute_tests {
    use super::*;

    #[test]
    fn a_tab_is_muted_by_its_own_flag_or_its_workspace() {
        let tab = |id: &str, muted: bool| {
            let mut t = Tab::new(id.to_string());
            t.id = id.to_string();
            t.muted = muted;
            t
        };
        let mut loud = Workspace::new("loud".to_string());
        loud.panes[0].tabs = vec![tab("plain", false), tab("own", true)];
        let mut quiet = Workspace::new("quiet".to_string());
        quiet.muted = true;
        quiet.panes[0].tabs = vec![tab("inside", false)];
        let mut win = WindowData::new("main".to_string());
        win.workspaces = vec![loud, quiet];
        let d = AppData { windows: vec![win], ..AppData::default() };

        assert!(!d.tab_muted("plain"));
        assert!(d.tab_muted("own"));
        assert!(d.tab_muted("inside"), "a muted workspace covers its tabs");
        assert!(!d.tab_muted("nowhere"), "an unknown tab is not muted");
    }
}

#[cfg(test)]
mod run_order_schema_tests {
    use super::*;

    #[test]
    fn records_written_before_run_order_still_load() {
        // docs/tasks-run-order.md §6.1: a state file from before these fields must load with
        // them at their defaults, or an upgrade would lose every task and tab.
        let task: Task = serde_json::from_value(serde_json::json!({
            "id": "t1", "title": "old", "status": "review", "origin": "agent",
            "created_at": "2026-11-01T00:00:00Z", "updated_at": "2026-11-01T00:00:00Z",
        }))
        .expect("an old task loads");
        assert_eq!(task.reviewer, "", "an old Review row loads with no reviewer (the one-time migration makes it a check)");
        assert_eq!(task.review_rounds, 0);

        let mut tab = serde_json::to_value(Tab::new("t".to_string())).unwrap();
        let obj = tab.as_object_mut().unwrap();
        obj.remove("auto_continue");
        obj.remove("stop_after");
        let tab: Tab = serde_json::from_value(tab).expect("an old tab loads");
        assert!(!tab.auto_continue && tab.stop_after.is_none());
    }

    #[test]
    fn review_for_the_human_migrates_to_a_flagged_done() {
        let mut t: Task = serde_json::from_value(serde_json::json!({
            "id": "t", "title": "x", "status": "review", "origin": "agent",
            "created_at": "2026-11-01T00:00:00Z", "updated_at": "2026-11-01T00:00:00Z",
        }))
        .unwrap();
        t.migrate_review_for_human();
        assert_eq!((t.status.as_str(), t.awaiting_check), ("done", true), "an old Review row with no reviewer");
        t.status = "review".into();
        t.reviewer = "human".into();
        t.awaiting_check = false;
        t.migrate_review_for_human();
        assert_eq!((t.status.as_str(), t.reviewer.as_str(), t.awaiting_check), ("done", "", true));
        t.status = "review".into();
        t.reviewer = "agent".into();
        t.awaiting_check = false;
        t.migrate_review_for_human();
        assert_eq!(t.status, "review", "the agent's review stays");
        t.status = "todo".into();
        t.awaiting_check = true;
        t.settle_check();
        assert!(!t.awaiting_check, "the flag lives only on a Done row");
    }

    #[test]
    fn reviewer_and_rounds_round_trip() {
        let mut task: Task = serde_json::from_value(serde_json::json!({
            "id": "t1", "title": "x", "status": "review", "origin": "agent",
            "created_at": "", "updated_at": "",
        }))
        .unwrap();
        task.reviewer = "agent".to_string();
        task.review_rounds = 1;
        let back: Task = serde_json::from_value(serde_json::to_value(&task).unwrap()).unwrap();
        assert_eq!(back.reviewer, "agent");
        assert_eq!(back.review_rounds, 1);
    }
}

#[cfg(test)]
mod follow_up_import_tests {
    use super::*;

    fn follow_up(id: &str) -> FollowUp {
        FollowUp {
            id: id.to_string(),
            text: format!("do {id}"),
            due: FollowUpDue {
                kind: "at".to_string(),
                at: Some("2026-10-01T09:00:00Z".to_string()),
                ..Default::default()
            },
            author: "agent".to_string(),
            created_at: "2026-09-30T09:00:00Z".to_string(),
            expires_at: None,
        }
    }

    fn tab(id: &str, follow_ups: &[&str]) -> Tab {
        let mut t = Tab::new(id.to_string());
        t.id = id.to_string();
        t.follow_ups = follow_ups.iter().map(|f| follow_up(f)).collect();
        t
    }

    /// One window, one workspace, one pane holding `tabs`.
    fn data(tabs: Vec<Tab>) -> AppData {
        let mut ws = Workspace::new("proj".to_string());
        ws.panes[0].tabs = tabs;
        let mut win = WindowData::new("main".to_string());
        win.workspaces.push(ws);
        AppData { windows: vec![win], ..AppData::default() }
    }

    fn follow_ups_of(d: &AppData, tab_id: &str) -> Vec<String> {
        d.windows[0].workspaces[0].panes[0].tabs.iter().find(|t| t.id == tab_id).unwrap()
            .follow_ups.iter().map(|f| f.id.clone()).collect()
    }

    #[test]
    fn a_restored_original_does_not_duplicate_what_its_reload_moved() {
        // Live: A′ holds F (moved there by a reload). The backup had A holding F, and the
        // import has just pushed A back beside it.
        let mut d = data(vec![tab("a-prime", &["F"])]);
        let pre = d.follow_up_snapshot();
        d.windows[0].workspaces[0].panes[0].tabs.push(tab("a", &["F"]));

        d.settle_follow_ups_after_import(&pre);

        assert_eq!(follow_ups_of(&d, "a-prime"), vec!["F"], "the live holder keeps it");
        assert!(follow_ups_of(&d, "a").is_empty(), "the restored original must not deliver it again");
    }

    #[test]
    fn a_restored_tab_keeps_follow_ups_nobody_else_has() {
        // Genuinely lost with its tab, and restored with it: that is what a restore is for.
        let mut d = data(vec![tab("a-prime", &["F"])]);
        let pre = d.follow_up_snapshot();
        d.windows[0].workspaces[0].panes[0].tabs.push(tab("b", &["G", "F"]));

        d.settle_follow_ups_after_import(&pre);

        assert_eq!(follow_ups_of(&d, "b"), vec!["G"], "G is only here; F is already held");
    }

    #[test]
    fn a_copy_restored_into_the_pane_its_tab_was_moved_out_of_is_deduplicated() {
        // A moved from pane P to pane Q keeps its id. A merge import then finds no A in P and
        // pushes the backup's A back there — same id as the live one, so only POSITION can tell
        // the two apart. Keyed by id, both counted as "already there" and F survived twice.
        let mut d = data(vec![]);
        let mut q = Pane::new("Q".to_string());
        q.tabs = vec![tab("a", &["F"])];
        d.windows[0].workspaces[0].panes.push(q);
        let pre = d.follow_up_snapshot();
        d.windows[0].workspaces[0].panes[0].tabs.push(tab("a", &["F"])); // restored into P

        d.settle_follow_ups_after_import(&pre);

        let ws = &d.windows[0].workspaces[0];
        assert!(ws.panes[0].tabs.iter().find(|t| t.id == "a").unwrap().follow_ups.is_empty(), "the restored copy in P");
        assert_eq!(ws.panes[1].tabs[0].follow_ups.len(), 1, "the live tab in Q keeps F");
    }

    #[test]
    fn a_workspace_from_another_window_imported_into_the_first_is_deduplicated() {
        // W lives in window 2. The import writes only into window 1, finds no W there, and
        // pushes the backup's W in whole — same workspace, pane and tab ids. Without the window
        // in the position both copies look pre-existing and both keep F.
        let mut d = data(vec![]);
        let mut w2 = WindowData::new("window-2".to_string());
        let mut ws = Workspace::new("W".to_string());
        ws.panes[0].tabs = vec![tab("t", &["F"])];
        w2.workspaces.push(ws.clone());
        d.windows.push(w2);
        let pre = d.follow_up_snapshot();
        d.windows[0].workspaces.push(ws); // the imported copy, ids intact

        d.settle_follow_ups_after_import(&pre);

        let fus = |w: usize| d.windows[w].workspaces.last().unwrap().panes[0].tabs[0].follow_ups.len();
        assert_eq!(fus(1), 1, "the live copy in window 2 keeps F");
        assert_eq!(fus(0), 0, "the imported copy in window 1 does not");
    }

    #[test]
    fn two_new_copies_of_one_follow_up_keep_exactly_one() {
        // No live holder at all — the invariant still holds: exactly one tab ends up with it.
        let mut d = data(vec![]);
        let pre = d.follow_up_snapshot();
        d.windows[0].workspaces[0].panes[0].tabs = vec![tab("a", &["F"]), tab("b", &["F"])];

        d.settle_follow_ups_after_import(&pre);

        assert_eq!(follow_ups_of(&d, "a"), vec!["F"]);
        assert!(follow_ups_of(&d, "b").is_empty());
    }

    #[test]
    fn tabs_that_were_already_there_are_never_touched() {
        // A pre-existing tab the merge only restored notes into must keep its own follow-ups
        // even though they're "held" — by itself.
        let mut d = data(vec![tab("a", &["F"]), tab("b", &["G"])]);
        let pre = d.follow_up_snapshot();

        d.settle_follow_ups_after_import(&pre);

        assert_eq!(follow_ups_of(&d, "a"), vec!["F"]);
        assert_eq!(follow_ups_of(&d, "b"), vec!["G"]);
    }
}

#[cfg(test)]
mod task_tests {
    use super::Task;

    #[test]
    fn normalize_title_collapses_cosmetic_drift() {
        for input in [
            "Add auth guard",
            "add auth guard",
            "  Add   auth  guard  ",
            "Add auth guard.",
            "ADD AUTH GUARD:",
        ] {
            assert_eq!(Task::normalize_title(input), "add auth guard", "input: {input:?}");
        }
    }

    /// The TS twin in src/lib/tasks/model.test.ts asserts these same strings. Both
    /// languages' whitespace defaults disagree here (U+0085 is whitespace to Rust only,
    /// U+FEFF to JS only), and a mismatch silently re-duplicates a pasted title on every
    /// restart, so the parity is pinned on both sides.
    #[test]
    fn normalize_title_matches_the_ts_normalizer_on_contested_whitespace() {
        assert_eq!(Task::normalize_title("a\u{85}b"), "a b");
        assert_eq!(Task::normalize_title("a\u{feff}b"), "a b");
        assert_eq!(Task::normalize_title("\u{feff}Add auth guard"), "add auth guard");
        assert_eq!(Task::normalize_title("ab\u{85}"), "ab");
        assert_eq!(Task::normalize_title("ab\u{feff}"), "ab");
        assert_eq!(Task::normalize_title("Add auth guard ."), "add auth guard");
    }

    #[test]
    fn normalize_title_keeps_distinct_titles_distinct() {
        assert_ne!(
            Task::normalize_title("Add auth guard"),
            Task::normalize_title("Add auth guards")
        );
        // Interior punctuation is meaningful — only trailing separators are trimmed.
        assert_eq!(Task::normalize_title("Fix v1.2 parser"), "fix v1.2 parser");
    }

    fn blocked(kind: &str, question: &str, options: usize) -> Task {
        Task {
            id: "t".into(),
            title: "t".into(),
            normalized_title: "t".into(),
            detail: None,
            status: "blocked".into(),
            tab_id: None,
            blocked_by: Vec::new(),
            origin: "agent".into(),
            created_at: "2026-09-27T00:00:00Z".into(),
            updated_at: "2026-09-27T00:00:00Z".into(),
            workstream_id: None,
            notes: Vec::new(),
            blocker: Some(super::TaskBlocker {
                kind: kind.into(),
                question: question.into(),
                context: None,
                options: (0..options)
                    .map(|i| super::BlockerOption { label: format!("o{i}"), detail: None, recommended: false, file: None })
                    .collect(),
                command: None,
                pick: None,
                run_in: None,
                asked_at: "2026-09-27T00:00:00Z".into(),
                asked_by: "agent".into(),
            }),
            reviewer: String::new(),
            review_rounds: 0,
            awaiting_check: false,
        }
    }

    #[test]
    fn a_blocker_lives_only_in_the_blocked_lane() {
        let mut t = blocked("decision", "Deploy now?", 2);
        t.settle_blocker();
        assert!(t.blocker.is_some());
        for lane in ["active", "todo", "review", "done", "dropped", "backlog"] {
            let mut t = blocked("decision", "Deploy now?", 2);
            t.status = lane.into();
            t.settle_blocker();
            assert!(t.blocker.is_none(), "lane {lane}");
        }
    }

    #[test]
    fn an_invalid_blocker_is_dropped_and_options_are_capped() {
        let mut bad_kind = blocked("dependency", "x", 0);
        bad_kind.settle_blocker();
        assert!(bad_kind.blocker.is_none(), "dependency is derived, never stored");
        let mut empty = blocked("decision", "  ", 0);
        empty.settle_blocker();
        assert!(empty.blocker.is_none());
        let mut many = blocked("decision", "Pick", 9);
        many.settle_blocker();
        assert_eq!(many.blocker.unwrap().options.len(), super::BLOCKER_OPTION_CAP);
    }

    #[test]
    fn a_task_without_a_blocker_round_trips_without_the_field() {
        let mut t = blocked("decision", "x", 0);
        t.blocker = None;
        let json = serde_json::to_string(&t).unwrap();
        assert!(!json.contains("blocker"));
        let with = serde_json::to_value(blocked("action", "Run sudo", 0)).unwrap();
        assert!(with["blocker"].get("options").is_none(), "empty options are omitted");
        let back: Task = serde_json::from_value(with).unwrap();
        assert_eq!(back.blocker.unwrap().kind, "action");
    }
}

#[cfg(test)]
mod mesh_topic_tests {
    use super::{MeshTopic, MeshTopicState, Workspace};

    #[test]
    fn normalize_label_dedups_case_spacing_and_separators() {
        for input in [
            "auth-refactor",
            "Auth Refactor",
            "auth_refactor",
            "  AUTH   refactor ",
            "auth--refactor",
            "Auth_Refactor",
        ] {
            assert_eq!(MeshTopic::normalize_label(input), "auth-refactor", "input: {input:?}");
        }
    }

    #[test]
    fn topic_new_owns_and_round_trips() {
        let t = MeshTopic::new(
            "t1".into(),
            "Auth Refactor".into(),
            "tabA".into(),
            "2026-01-01T00:00:00Z".into(),
        );
        assert_eq!(t.normalized_label, "auth-refactor");
        assert_eq!(t.state, MeshTopicState::Open);
        assert_eq!(t.participants, vec!["tabA".to_string()]); // owner is first participant
        assert_eq!(t.turn, 0);

        let json = serde_json::to_string(&t).unwrap();
        let back: MeshTopic = serde_json::from_str(&json).unwrap();
        assert_eq!(t, back);
    }

    #[test]
    fn topic_state_defaults_open_and_serializes_lowercase() {
        // state/participants/turn absent in older data → defaults.
        let legacy = serde_json::json!({
            "id":"t2","label":"x","normalized_label":"x","owner_tab_id":"a",
            "created_at":"t","updated_at":"t"
        });
        let parsed: MeshTopic = serde_json::from_value(legacy).unwrap();
        assert_eq!(parsed.state, MeshTopicState::Open);
        assert!(parsed.participants.is_empty());
        assert_eq!(parsed.turn, 0);

        assert_eq!(serde_json::to_string(&MeshTopicState::Complete).unwrap(), "\"complete\"");
        assert_eq!(serde_json::to_string(&MeshTopicState::Open).unwrap(), "\"open\"");
    }

    #[test]
    fn pre_mesh_workspace_deserializes_with_defaults() {
        // A workspace JSON written before the mesh fields existed.
        let json = serde_json::json!({
            "id":"w1","name":"WS","panes":[],"active_pane_id":null
        });
        let ws: Workspace = serde_json::from_value(json).unwrap();
        assert!(!ws.bridge_all, "bridge_all defaults false");
        assert!(ws.mesh_topics.is_empty(), "mesh_topics defaults empty");
    }
}

#[cfg(test)]
mod pref_migration_tests {
    use super::Preferences;

    /// The per-runtime key rename (claude_code_ide -> claude_ide, etc.) must migrate
    /// an existing state file via #[serde(alias)] WITHOUT resetting a user's explicit
    /// choice to the default. This is the cross-language regression the rename guards.
    #[test]
    fn old_claude_code_keys_migrate_and_preserve_disabled() {
        // A user who DISABLED the IDE + hooks under the old key names.
        let old = serde_json::json!({ "claude_code_ide": false, "claude_code_hooks": false });
        let prefs: Preferences = serde_json::from_value(old).unwrap();
        assert!(!prefs.claude_ide, "claude_code_ide:false must map to claude_ide:false, not default-true");
        assert!(!prefs.claude_hooks, "claude_code_hooks:false must map to claude_hooks:false");
        // Keys absent from the old file still take their defaults.
        assert!(prefs.claude_ide_ssh, "absent claude_ide_ssh defaults to true");

        // Re-serialize: emits the NEW key, never the legacy one (alias is read-only).
        let out = serde_json::to_value(&prefs).unwrap();
        assert!(out.get("claude_ide").is_some(), "serializes under the new key");
        assert!(out.get("claude_code_ide").is_none(), "does not emit the legacy key");
    }

    /// Mirrors the setPreference MCP path (to_value -> insert(meta_key) -> from_value):
    /// because the meta key now matches the field's serialize name, the insert OVERWRITES
    /// rather than adding a second aliased key, so from_value sees no duplicate field.
    #[test]
    fn set_preference_roundtrip_has_no_duplicate_field() {
        let prefs = Preferences::default();
        let mut json = serde_json::to_value(&prefs).unwrap();
        json.as_object_mut().unwrap().insert("claude_ide".to_string(), serde_json::json!(false));
        let updated: Preferences = serde_json::from_value(json).expect("no duplicate-field error");
        assert!(!updated.claude_ide);
    }

    /// Codex integration is on by default (parity with Claude) — EXCEPT the one-time
    /// hook-trust bypass, which stays off so the trust prompt is preserved. Both the
    /// Default impl and absent-key deserialize (empty `{}`, i.e. upgrading users) must
    /// agree on this policy.
    #[test]
    fn codex_keys_default_on_except_trust_bypass() {
        let p = Preferences::default();
        assert!(p.codex_ide && p.codex_hooks && p.codex_ide_ssh && p.codex_auto_resume);
        assert!(!p.codex_hooks_bypass_trust, "hook-trust bypass stays off");

        // Deserializing an empty object (no codex_* keys present) yields the same policy.
        let empty: Preferences = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(empty.codex_ide && empty.codex_hooks && empty.codex_ide_ssh && empty.codex_auto_resume);
        assert!(!empty.codex_hooks_bypass_trust);
        assert!(p.gemini_ide && p.gemini_hooks && p.gemini_ide_ssh && p.gemini_auto_resume);
        assert!(empty.gemini_ide && empty.gemini_hooks && empty.gemini_ide_ssh && empty.gemini_auto_resume);
    }
}

#[cfg(test)]
mod service_tests {
    use super::Service;

    #[test]
    fn agent_edited_is_absent_from_old_state_and_from_new_state_while_false() {
        let old = r#"{"id":"s","name":"web","command":"npm run dev","cwd":"/a","origin":"human","created_at":"","updated_at":""}"#;
        let s: Service = serde_json::from_str(old).unwrap();
        assert!(!s.agent_edited);
        // A legacy row round-trips to the same keys: nothing new on disk until an agent writes.
        assert!(!serde_json::to_string(&s).unwrap().contains("agent_edited"));
        let edited = Service { agent_edited: true, ..s };
        let back: Service = serde_json::from_str(&serde_json::to_string(&edited).unwrap()).unwrap();
        assert!(back.agent_edited);
    }

    #[test]
    fn copies_load_from_old_state_and_write_nothing_until_used() {
        let old = r#"{"id":"s","name":"web","command":"npm run dev","cwd":"/a","origin":"human","created_at":"","updated_at":""}"#;
        let s: Service = serde_json::from_str(old).unwrap();
        assert!(s.running_targets.is_empty() && s.shared_from.is_none());
        assert!(s.kind == super::SERVICE_KIND && !s.is_job());
        let json = serde_json::to_string(&s).unwrap();
        assert!(!json.contains("running_targets") && !json.contains("shared_from") && !json.contains("kind"), "{json}");
        let job = Service { kind: super::JOB_KIND.into(), ..s.clone() };
        let back: Service = serde_json::from_str(&serde_json::to_string(&job).unwrap()).unwrap();
        assert!(back.is_job());
        let later: Service = serde_json::from_str(&old.replace("\"origin\"", "\"kind\":\"vm\",\"origin\"")).unwrap();
        assert_eq!(later.kind, "vm", "a kind this build doesn't know still loads");

        // A kind this build doesn't know still loads: refused when used, never a lost state file.
        let newer = r#"{"id":"s","name":"web","command":"x","cwd":"/a","origin":"human","created_at":"","updated_at":"",
            "running_targets":["branch:a","vm:alpine"],"shared_from":{"workspace_id":"w","future":1}}"#;
        let s: Service = serde_json::from_str(newer).unwrap();
        assert_eq!(s.running_targets, vec!["branch:a", "vm:alpine"]);
        assert_eq!(s.shared_from.as_ref().map(|r| (r.workspace_id.as_str(), r.service_id.as_str())), Some(("w", "")));

        let tab: super::Tab = serde_json::from_str(r#"{"id":"t","name":"web","service_id":"s","service_target":"branch:a"}"#).unwrap();
        assert_eq!(tab.service_target.as_deref(), Some("branch:a"));
        let mut moved = tab.clone();
        moved.unbind_service();
        assert!(moved.service_id.is_none() && moved.service_target.is_none(), "a move drops both");
        assert!(super::Tab::new("t".into()).service_target.is_none(), "a duplicate never gets one");
    }
}
