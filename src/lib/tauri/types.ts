import type { AgentRuntime } from '$lib/agents/types';

export type TabType = 'terminal' | 'editor' | 'diff' | 'board';

export interface EditorFileInfo {
  file_path: string;
  is_remote: boolean;
  remote_ssh_command: string | null;
  remote_path: string | null;
  language: string | null;
}

export interface DiffContext {
  request_id: string;
  file_path: string;
  old_content: string;
  new_content: string;
  tab_name: string;
}

export interface AgentBridge {
  partner_tab_id: string;
  partner_label: string;
  partner_session_id?: string | null;
  /** "caller" | "fork" | "peer" */
  role: string;
  turn: number;
}

/** The other end of a bridge, as a window that may not hold that tab shows it. */
export interface BridgePartner {
  tab_id: string;
  name: string;
  workspace_name: string;
  window_label: string;
  window_name: string;
}

/** What happened to one tab's bridge, for the window that holds the tab
 *  (src-tauri/src/agent_bridge.rs). */
export type BridgeChange =
  | { kind: 'connected'; tab_id: string; bridge: AgentBridge; partner: BridgePartner; fresh: boolean; replaced: string | null }
  | { kind: 'closed'; tab_id: string; partner_tab_id: string }
  | { kind: 'partner_moved'; tab_id: string; old_partner_tab_id: string; partner: BridgePartner }
  | { kind: 'stale'; tab_id: string };

/** An agent tab as Rust knows it, for a window that doesn't hold it. */
export interface BridgeCandidate {
  tab: BridgePartner;
  runtime: AgentRuntime;
  cwd: string | null;
  /** null: no agent is running in it. */
  state: 'active' | 'idle' | 'permission' | null;
  session_id: string | null;
  idle_ms: number | null;
  /** A service, a Hive's agent or not a terminal: never bridged across windows. */
  excluded: boolean;
  bridged_with: BridgePartner | null;
}

/** A message from a partner in another window. */
export interface BridgeMail {
  recipient_tab_id: string;
  bridge: AgentBridge;
  sender: BridgePartner;
  sender_cwd: string | null;
  message: string;
  turn: number;
}

export interface BridgeConnectRequest {
  caller_tab_id: string;
  target_tab_id: string;
  /** Each side's live partner as the human was shown it; anything else refuses the connect. */
  expected_caller_partner: string | null;
  expected_target_partner: string | null;
  caller_label: string;
  target_label: string;
  caller_session_id: string | null;
  target_session_id: string | null;
  fork: boolean;
}

/** When a follow-up comes due (docs/follow-ups.md §3). A string `kind` in Rust too — never an
 *  enum, which an older build would fail to parse and wipe state over. */
export interface FollowUpDue {
  kind: 'at' | 'service_ready' | 'service_stopped' | 'task_done' | 'script' | (string & {});
  /** kind "at": RFC 3339, wall clock. */
  at?: string | null;
  /** The workspace the condition was set in — the tab may have moved since. */
  workspace_id?: string | null;
  service_id?: string | null;
  task_id?: string | null;
  /** The service's name or the task's title, as it was when the condition was set. */
  label?: string | null;
  /** An event condition that has happened (RFC 3339) — due from then on. Set once, in Rust. */
  met_at?: string | null;
  /** What happened, for the agent: "it came up", "it was dropped", "the service was removed". */
  outcome?: string | null;
  /** kind "script" (§5.1): the watch script, inline; the folder it runs in; its schedule. */
  script?: string | null;
  cwd?: string | null;
  /** kind "remote_script" only (an ssh tab's): the tunnel key of the host it runs on, `cwd` being
   *  a folder there. Its own kind so an older build, which ignores this field, never runs it here. */
  host?: string | null;
  every_secs?: number | null;
  timeout_secs?: number | null;
  /** kind "script": approved to run. Set only in Rust — whatever is sent here is ignored. */
  approved?: boolean;
  /** kind "script": what the met run printed. */
  report?: string | null;
}

/** What the watch-script runner knows about one script's runs since this launch. */
export interface WatchStatus {
  last_run_at: string | null;
  /** "met" | "not_yet" | "broken" | "unreachable" (a remote script's host couldn't be reached) */
  last_result: string | null;
  detail: string | null;
  broken_runs: number;
  running: boolean;
  last_duration_ms: number | null;
  runs_last_hour: number;
  /** The mean gap between the last hour's run starts; null under two runs. */
  mean_interval_secs: number | null;
  /** 5-second passes it was due but every run slot was taken, since this launch. */
  slot_waits: number;
  /** When its host stopped answering, while it still doesn't. */
  unreachable_since: string | null;
}

/** A prompt to deliver back into its tab's agent later (docs/follow-ups.md). */
export interface FollowUp {
  id: string;
  text: string;
  due: FollowUpDue;
  /** "agent" | "human" | "maiterm" */
  author: string;
  created_at: string;
  expires_at?: string | null;
}

export interface Tab {
  id: string;
  name: string;
  pty_id: string | null;
  scrollback: string | null;
  custom_name: boolean;
  /** Pinned tabs cluster at the front of the bar and are exempt from active/suspended regrouping. */
  pinned?: boolean;
  restore_cwd: string | null;
  restore_ssh_command: string | null;
  restore_remote_cwd: string | null;
  auto_resume_cwd: string | null;
  auto_resume_ssh_command: string | null;
  auto_resume_remote_cwd: string | null;
  auto_resume_command: string | null;
  auto_resume_remembered_command: string | null;
  auto_resume_pinned: boolean;
  auto_resume_enabled: boolean;
  notes: string | null;
  notes_mode: string | null;
  notes_open: boolean;
  /** Whether this tab's task panel is open (docs/tasks.md §6). */
  tasks_open?: boolean;
  /** The stack service this tab runs (docs/stack.md §3–§5); absent for an ordinary tab.
   *  The binding lives here and nowhere else. */
  service_id?: string | null;
  /** Which checkout this tab runs its service on (docs/hive.md §6.9): absent for the service's
   *  own folder, else `"checkout:<abs>"` | `"branch:<name>"`. A string in Rust; one tab per
   *  `(service_id, service_target)`. Rides with `service_id`: carried on reload, never on a
   *  duplicate, cleared by a move. */
  service_target?: string | null;
  /** This tab's part in its workspace's Hive (docs/hive.md §5): "coordinator" | "worker",
   *  absent for an ordinary tab. A string in Rust, never an enum. Out of the strip like a
   *  service, but an agent: ask `isStripHidden`/`isServiceTab`, never this field directly.
   *  A reload carries it; a duplicate never does. */
  hive_role?: string | null;
  /** Prompts scheduled back into this tab's agent (docs/follow-ups.md). Omitted by Rust when
   *  empty, so read it as `tab.follow_ups ?? []`. A reload moves them; a duplicate starts
   *  without them. */
  follow_ups?: FollowUp[];
  /** Auto-continue (docs/tasks-run-order.md §6.3): hand the agent its next task each time a
   *  turn ends with nothing Active. Omitted when off. A reload moves it; a duplicate starts off. */
  auto_continue?: boolean;
  /** The task id auto-continue stops after (the human's stop line); travels with
   *  `auto_continue`. */
  stop_after?: string | null;
  /** Exempt from Overlord (docs/overlord.md §11): no rules, probes, proposals, cards or
   *  agent tools touch this tab. `Workspace.overlord_exempt` covers a whole workspace. */
  overlord_exempt?: boolean;
  /** Muted (docs/mute.md): nothing from this tab notifies — toast, OS, sound, phone push.
   *  `Workspace.muted` covers a whole workspace; read `isTabMuted`, not this alone. */
  muted?: boolean;
  /** Composer dock open state: null/absent = inherit composer_default_open pref. */
  composer_open?: boolean | null;
  /** Persisted in-progress composer draft text. */
  composer_draft?: string | null;
  /** Mesh Workspace one-line purpose for this agent (persisted across restarts). */
  mesh_purpose?: string | null;
  trigger_variables: Record<string, string>;
  last_cwd: string | null;
  archived_name: string | null;
  archived_at: string | null;
  /** ISO 8601 timestamp of when the tab was last suspended; null/absent while live. */
  suspended_at?: string | null;
  /** Task rows parked on this tab while it is ARCHIVED — moved out of `Workspace.tasks` by
   *  archive and moved back by restore. Always absent on a live tab. */
  archived_tasks?: Task[];
  /** True when this tab was live at the moment its workspace was suspended —
   *  resuming the workspace respawns exactly these tabs. */
  wake_on_resume?: boolean;
  tab_type: TabType;
  editor_file: EditorFileInfo | null;
  diff_context: DiffContext | null;
  import_highlight?: boolean;
  agent_bridge?: AgentBridge | null;
  /** Which AI agent runtime this tab is running; detected at initSession. */
  runtime?: AgentRuntime | null;
  /** maiLink: when true, this tab is exposed to the maiLink mobile companion as a chat. */
  mailink_native?: boolean;
  /** maiLink exception: when true, hold this tab back from maiLink even while the
   *  "make all tabs available" preference is on (ignored in designate-only mode). */
  mailink_excluded?: boolean;
  /** Comms thread bindings (/maiterm resolve + chat-monitor pickups): the watcher
   *  forwards each bound thread's @bot replies into this tab's agent session. */
  comms_bindings?: CommsBinding[];
  /** Chat monitoring: this tab picks up @bot summons from the listed channels. */
  comms_monitor?: CommsMonitor | null;
}

/** A tab's binding to an external chat thread (Mattermost) — see /maiterm resolve. */
export interface CommsBinding {
  provider: string;
  server_url: string;
  channel_id: string;
  root_id: string;
  permalink: string;
  last_seen_create_at: number;
  bound_at: number;
  /** True on threads the agent opened itself: every reply is delivered, not just @mentions. */
  deliver_all_replies?: boolean;
}

/** Chat-monitoring config for a tab (operator-designated pickup target). */
export interface CommsMonitor {
  channels: CommsMonitorChannel[];
}

export interface CommsMonitorChannel {
  id: string;
  name: string;
  team_name: string;
  last_seen_create_at: number;
}

/** A channel the bot is a member of (comms_list_bot_channels). */
export interface BotChannel {
  id: string;
  display_name: string;
  team_name: string;
  team_display_name: string;
}

export interface Pane {
  id: string;
  name: string;
  tabs: Tab[];
  active_tab_id: string | null;
}

export type SplitDirection = 'horizontal' | 'vertical';

export interface SplitLeaf {
  type: 'leaf';
  pane_id: string;
}

export interface SplitBranch {
  type: 'split';
  id: string;
  direction: SplitDirection;
  ratio: number;
  children: [SplitNode, SplitNode];
}

export type SplitNode = SplitLeaf | SplitBranch;

export interface WorkspaceNote {
  id: string;
  content: string;
  mode: string | null;
  created_at: string;
  updated_at: string;
}

export type MeshTopicState = 'open' | 'complete';

/** A first-class conversation thread in a Mesh Workspace (docs/mesh-workspace.md).
 *  Mirrors the Rust MeshTopic; persisted as a Vec on the workspace. */
export interface MeshTopic {
  id: string;
  label: string;
  /** Case/separator-normalized label used for dedup. */
  normalized_label: string;
  /** Tab id of the agent that started the topic (the completion authority). */
  owner_tab_id: string;
  state: MeshTopicState;
  participants: string[];
  /** Per-topic turn counter (soft cap + mesh-map edge weight). */
  turn: number;
  created_at: string;
  updated_at: string;
}

/** The six board lanes, in board order — `backlog` is LEFTMOST even though new tasks
 *  start in `todo`, because parking a task is a move BACKWARDS out of the active flow.
 *
 *  `backlog` is a parking lot, not a to-do list: next month, future ideas, low-priority.
 *  It is deliberately exempt from staleness signals — a parked item is *supposed* to sit
 *  untouched, and nagging about it would make the backlog a source of interruptions
 *  instead of the thing that protects focus. `todo` is the not-started-yet lane. */
export type TaskStatus = 'backlog' | 'todo' | 'active' | 'blocked' | 'review' | 'done' | 'dropped';

export type TaskOrigin = 'human' | 'agent' | 'overlord' | 'imported';

/** A unit of work owned by a workspace (docs/tasks.md). maiTerm is the source of truth
 *  for every writer — the side panel, agents over MCP, Overlord, and the Claude
 *  task-store importer. Mirrors the Rust `Task`. */
/** A named job inside a workspace (docs/tasks.md §4) — one agent tab is routinely asked
 *  to do two unrelated things, and this is how they stay apart. Mirrors the Rust
 *  `Workstream`. */
export interface Workstream {
  id: string;
  name: string;
  /** Case/whitespace-normalized name — the dedup key within a workspace. Recomputed by
   *  Rust on persist. */
  normalized_name: string;
  created_at: string;
  updated_at: string;
}

/** Restart policy for a stack service. `on_change` needs a file watcher — v3. */
export type ServiceRestart = 'never' | 'on_crash';

/** Who declared a service. */
export type ServiceOrigin = 'human' | 'agent' | 'suggested';

/** Agent runtimes maiTerm can hold accounts for. Only `claude` is implemented — the Rust
 *  registry refuses the rest rather than half-wiring them (docs/login.md §5.4). */
export type AccountRuntime = 'claude' | 'codex' | 'gemini' | 'grok';

/** One managed agent account (docs/login.md).
 *
 *  **Carries no credential material.** Tokens live in the OS keychain under maiTerm's own
 *  service name; a `/login` credential is never ours to hold — it sits in the account's config
 *  root, which the runtime owns. This is metadata, and it is persisted to `aiterm-state.json`,
 *  which is plaintext.
 *
 *  Optional fields are `skip_serializing_if` in Rust, so they arrive as `undefined` rather than
 *  `null` — compare field-by-field with `?? null`, never `JSON.stringify`. */
export interface ManagedAccount {
  id: string;
  /** Widened to `string` because persisted state may name a runtime this build doesn't know;
   *  the Rust registry decides what is actually supported. */
  runtime: AccountRuntime | string;
  /** User-facing name. Defaults to the email or org read back after login. */
  label: string;
  /** `email` + `org_id` are the duplicate-detection key (§5.1): the browser reuses its
   *  claude.ai session, so "add a second account" can silently return the first. */
  email?: string;
  org_id?: string;
  org_name?: string;
  /** Plan as the runtime reports it ("max", "pro"). Display only. */
  plan?: string;
  /** Unix seconds. */
  created_at: number;
  /** Last time an interactive browser sign-in completed for this account's root (unix seconds).
   *  Set on initial add and on "Sign in again". Claude interactive logins have a ~30-day absolute
   *  ceiling, so this drives an honest age hint without parsing Claude's Keychain blob. */
  last_signed_in_at?: number;
  /** Last time this root was confirmed to still resolve to THIS identity (§6.1) — a missing
   *  token falls through to whatever login exists on the host, so `loggedIn` is never
   *  treated as confirmation. */
  last_verified_at?: number;
  /** Hosts the remote token is enabled for (§6). Explicit, never inferred. */
  remote_hosts?: string[];
  /** Use this account on every SSH host no other account claims by name (§6).
   *
   *  At most one account per runtime holds this — two accounts each claiming every host is a
   *  question with no answer, and per §6.1 the wrong answer is invisible. Named hosts win over
   *  it, which is how one box is split off from the catch-all. */
  remote_all_hosts?: boolean;
  /** SSH hosts this account's current remote token has actually been staged onto (§9.4).
   *  Backend-owned (appended by `prepare_remote_account_token`); cleared on token remove/re-mint. */
  remote_seen_hosts?: string[];
  /** Unix seconds. Expiry is DERIVED from this + 1 year, never parsed from a credential. */
  token_minted_at?: number;
  /** Opt-in: also inject this account's 1-year `setup-token` into LOCAL tabs spawned under this
   *  account, alongside `CLAUDE_CONFIG_DIR`. Avoids Claude's ~30-day interactive `/login` expiry
   *  when switching accounts, with §8's scope trade-off (no Remote Control or claude.ai web
   *  connectors locally; local MCP servers and hooks work normally). Off by default. */
  use_token_locally?: boolean;
}

/** One service in a workspace's stack (docs/stack.md §3). Mirrors the Rust `Service`.
 *
 *  No `tab_id`: which tab runs it is derived from `Tab.service_id`. No status: that is
 *  runtime state in the stack store, never persisted. */
export interface Service {
  id: string;
  /** The handle agents use — "web", "api". */
  name: string;
  /** Case/whitespace-normalized name — the dedup key within a workspace. Recomputed by
   *  Rust on persist. */
  normalized_name: string;
  /** Typed into the tab's shell verbatim. */
  command: string;
  /** Absolute path. */
  cwd: string;
  /** Exported before the command. */
  env?: [string, string][];
  /** Mirrors `Tab.auto_resume_ssh_command`; always null in v1. */
  ssh_command?: string | null;
  auto_start?: boolean;
  /** Set by a start, cleared by a stop; a relaunch/resume starts the services that have it. */
  was_running?: boolean;
  restart?: ServiceRestart;
  /** Regex over stripped output; first match → ready. Optional named group `port`. */
  ready_pattern?: string | null;
  /** Last known endpoint — observed by the ready trigger or reported by an agent. Stale
   *  until the service is next ready (docs/stack.md §9). */
  port?: number | null;
  url?: string | null;
  origin: ServiceOrigin;
  /** An agent wrote this definition. Human-defined = `origin !== 'agent' && !agent_edited`:
   *  agents may report its endpoint, never edit it (`stack/model.ts` `refusedAgentEdits`). */
  agent_edited?: boolean;
  /** Running intent per copy on another checkout, by target (docs/hive.md §6.9); the own
   *  folder's copy keeps `was_running`. Cleared on duplicate, never shared. */
  running_targets?: string[];
  /** Another workspace's service, used here: never started, stopped or retargeted from here. */
  shared_from?: ServiceRef | null;
  /** "service" (absent) | "job": a run-queue job's ephemeral row (docs/hive.md §6.8), Rust's
   *  while its job runs. Never restarted, never `was_running`, never in the rollup. */
  kind?: string;
  created_at: string;
  updated_at: string;
}

/** Where a `shared_from` service really lives. */
export interface ServiceRef {
  workspace_id: string;
  service_id: string;
}

/** Which job, if any, leases a stack copy (docs/hive.md §6.8): a stop or retarget waits for it. */
export interface StackLeaseState {
  copy_key: string;
  job: { id: string; entry: string; worker_slug: string; state: string } | null;
  holders: number;
}

/** A stop or retarget waiting in Rust for a copy's lease (Run when free); `stack-lease-freed`
 *  carries it back to the window when the copy is free. */
export interface StackHeldAction {
  id: string;
  copy_key: string;
  workspace_id: string;
  window: string;
  /** "stop" | "restart" | "retarget". */
  action: string;
  to?: string | null;
  /** "human" | "agent". */
  by: string;
  /** The job it waited behind. */
  job: string;
}

/** One line in a task's progress log. Mirrors the Rust `TaskNote`.
 *
 *  `detail` says what the task IS; this says what happened to it. They are separate
 *  because `detail` is a whole-field replace — recording why something is blocked by
 *  rewriting the spec destroys the spec. */
export interface TaskNote {
  at: string;
  text: string;
  /** Same vocabulary as `TaskOrigin`, minus 'imported' — a note is always written by
   *  someone present, never mirrored in. */
  by: 'human' | 'agent' | 'overlord';
}

export interface Task {
  id: string;
  title: string;
  /** Case/whitespace-normalized title — the dedup key within a tab. Recomputed by Rust
   *  on persist, so never hand-set it expecting it to survive. */
  normalized_title: string;
  /** Markdown body: acceptance criteria, links, what "done" means. The SPEC — the log
   *  lives in `notes`. */
  detail?: string | null;
  status: TaskStatus;
  /** Assignee tab; null = workspace backlog, unassigned. */
  tab_id?: string | null;
  /** Task ids that must finish first. */
  blocked_by?: string[];
  origin: TaskOrigin;
  created_at: string;
  updated_at: string;
  /** The named job this task belongs to; null = a loose task on the workspace. */
  workstream_id?: string | null;
  /** Append-only progress log, oldest first. Capped at `TASK_NOTE_CAP` on append and
   *  again by Rust before disk. */
  notes?: TaskNote[];
  /** What a Blocked task is waiting for when it isn't another task. Lives only while
   *  `status` is 'blocked' (`settleBlocker`); dependencies are derived from `blocked_by`. */
  blocker?: TaskBlocker | null;
  /** Who judges it in Review (docs/tasks-run-order.md §6.1): 'agent' | 'human' | ''. Omitted
   *  by Rust when empty — read `task.reviewer ?? ''`. Only an 'agent' row stays in Review: one
   *  for the human becomes Done + `awaiting_check` (`settleReviewer`, §6.5). */
  reviewer?: string;
  /** How many agent reviews sent it back to To-do; omitted when 0. */
  review_rounds?: number;
  /** "Check it" (§6.5): Done, and the human was asked to look. Only on a Done row; omitted
   *  when false. Done counts as done everywhere — this is a flag, never a hold. */
  awaiting_check?: boolean;
}

/** 'decision': the human chooses. 'action': only the human can do it (a sudo, a login).
 *  'external': waiting on something outside maiTerm (a review, CI, a person). */
export type BlockerKind = 'decision' | 'action' | 'external';

export interface BlockerOption {
  label: string;
  detail?: string | null;
  recommended?: boolean;
  /** state/workspace.rs `OptionFile`: the file the human compares this choice by (maiLink 0.37). */
  file?: OptionFile | null;
}

/** The file behind a decision option. `asset_id` is set only by Rust's staging
 *  (mailink/decision_files.rs), absent for a tab kept out of maiLink. */
export interface OptionFile {
  path: string;
  asset_id?: string | null;
  start_at?: number | null;
}

/** mailink/decision_serve.rs `DecisionFileInfo`: a staged option file's facts, for the compare view. */
export interface DecisionFileInfo {
  asset_id: string;
  mime: string;
  bytes: number;
  available: boolean;
}

export interface TaskBlocker {
  kind: BlockerKind;
  /** One line: the question, the action, or what is being waited on. */
  question: string;
  context?: string | null;
  /** Choices for a decision; empty means the answer is free text. */
  options?: BlockerOption[];
  /** For an action: the exact command the human has to run. */
  command?: string | null;
  /** 'many': the human ticks any of `options` and one Send answers them all. Absent: pick one. */
  pick?: 'many' | null;
  /** For an action: the tab the command is FOR when it isn't the asker's own — one of its mesh
   *  peers or its bridge partner, resolved by maiTerm (docs/tasks.md §3.1.3). Run runs it there. */
  run_in?: string | null;
  asked_at: string;
  asked_by: TaskNote['by'];
}

export interface Workspace {
  id: string;
  name: string;
  panes: Pane[];
  active_pane_id: string | null;
  split_root: SplitNode | null;
  workspace_notes: WorkspaceNote[];
  /** Mesh Workspace flag — every agent tab here is bridged N:M. */
  bridge_all?: boolean;
  /** maiLink flag — every agent tab in this workspace is exposed to maiLink as a chat. */
  mailink_native?: boolean;
  /** Topic threads (empty for normal workspaces). On a linked mesh each topic lives on its
   *  owner's workspace. */
  mesh_topics?: MeshTopic[];
  /** Explicitly linked mesh workspaces (docs/mesh-workspace.md §17): workspace IDs in this
   *  window whose agents can message this workspace's agents directly (non-transitive, symmetric). */
  mesh_links?: string[];
  /** This workspace's task list (docs/tasks.md). Order is the array order. */
  tasks?: Task[];
  /** Named task groups — one per distinct job in this workspace. */
  workstreams?: Workstream[];
  /** The services this project runs (docs/stack.md). Definitions only. */
  stack?: Service[];
  /** Overlord workspace flag — hosts the board + agent tab; at most one per window. */
  overlord?: boolean;
  /** Every tab in this workspace is exempt from Overlord (docs/overlord.md §11). */
  overlord_exempt?: boolean;
  /** Every tab in this workspace is muted (docs/mute.md). */
  muted?: boolean;
  /** The Files root frozen for this workspace (docs/file-tree.md §4.2), in `watch::place` form:
   *  "/abs" locally, "user@host:/abs" on an ssh host. Absent/null = follow the active tab.
   *  Changed only through `setWorkspaceFileTreePin`. */
  file_tree_pin?: string | null;
  /** This workspace is a Hive (docs/hive.md §3.2); absent for an ordinary one. Never copied:
   *  duplicate and move-to-window are refused, a window duplicate skips it, share leaves it out. */
  hive?: Hive | null;
  /** The workspace this one is shown under in the sidebar (one level; a dangling id = top level). */
  parent_id?: string | null;
  archived_tabs: Tab[];
  import_highlight?: boolean;
  suspended?: boolean;
}

/** `Workspace.hive` (docs/hive.md §3.2). Every kind field is a string in Rust, never an enum.
 *  Fields a later build adds round-trip through Rust untouched. */
export interface Hive {
  /** Its own uuid, never the workspace id: names `<app data>/hive/<id>/`. */
  id: string;
  goal: string;
  /** Rules for every agent in the Hive, workers included (the field keeps its first name). */
  instructions: string;
  /** The project brief: the queen's alone, never a worker's. Absent when empty. */
  brief?: string;
  /** Files attached to it, copied into the queen's home under `brief/`: their names there. */
  brief_files?: string[];
  /** Whether the human confirms the completion criteria before the first worker starts:
   *  absent (a Hive from before it) | "needed" | "asked" | "confirmed". */
  criteria_confirm?: string;
  folders: HiveFolder[];
  /** Workers at once, enforced in Rust. */
  cap: number;
  /** "base" | "integration"; fixed at creation. */
  landing_mode: string;
  models: HiveModels;
  tools: string[];
  /** checkpoint → "coordinator" | "ask". */
  checkpoints: Record<string, string>;
  budget_cents: number;
  push_after_land: boolean;
  settings: HiveSettings;
  criteria: string[];
  /** "active" | "paused" | "done". */
  status: string;
  done_at?: number | null;
  /** While done: the land (`L-…/<folder>`) the report relied on that was undone since. Absent
   *  when none; ignored unless done. */
  done_stale?: string;
  /** While paused: "usage_limit" | "account" | "human" (hive/fuses.rs `PAUSED_BY_*`). Absent
   *  otherwise, and on a pause from before it was recorded (a usage limit). */
  paused_by?: string;
  /** Names the `hive/<slug>` branches; stable across workspace renames. */
  slug: string;
  created_at: string;
  /** Earlier goals, oldest first, each archived by New goal under `chapters/<n>/` (n = index + 1).
   *  Absent on a Hive that never had a new goal. */
  chapters?: HiveChapter[];
  /** The queen's progress estimate (`hiveSetProgress`); absent until she sets one, and after New goal. */
  progress?: HiveProgress;
}

/** hive/record.rs `HiveProgress`: the queen's estimate, never a measure (docs/hive.md §4.1.1). */
export interface HiveProgress {
  /** 0 to 100. */
  percent: number;
  /** One line: what's done and what's next. */
  note: string;
  /** When she set it, epoch milliseconds. */
  at: number;
}

/** hive/new_goal.rs `HiveChapter`: one finished goal, as New goal archived it. */
export interface HiveChapter {
  goal: string;
  /** When this goal started: the Hive's `created_at`, or the previous New goal's time. */
  started_at: string;
  /** When New goal replaced it (RFC 3339). */
  ended_at: string;
  /** Its Done time, if it reached Done (ms, as `Hive.done_at`). */
  done_at?: number | null;
  /** The first lines of its Done report; empty if it never finished. */
  report_summary: string;
  spent_cents: number;
}

/** A worker's branch of the CURRENT goal with commits not on its land target yet. */
export interface HivePendingBranch {
  /** "Worker 3 · Fix the login form", as the board names it. */
  worker: string;
  badge: number;
  folder: string;
  branch: string;
  target?: string | null;
  ahead: number;
}

/** hive/new_goal.rs `NewGoalPreview`: what the New goal sheet and the pending-commits overlay show. */
export interface HiveNewGoalPreview {
  /** False while anything in `reasons` holds. */
  allowed: boolean;
  /** Why New goal can't start now, one plain sentence each (e.g. "The Hive is still working on its
   *  goal: pause it or wait for Done."). Pending commits are NOT repeated here: see `unlanded`. */
  reasons: string[];
  /** Commits not landed yet; New goal is refused while any are listed. */
  unlanded: HivePendingBranch[];
  /** Workers whose agent runs now: they stop. */
  live_workers: string[];
  /** The current goal, brief, brief files (absolute paths) and rules, to prefill the sheet. */
  goal: string;
  brief: string;
  brief_files: string[];
  instructions: string;
  /** The number the current goal gets as a chapter. */
  next_chapter: number;
  /** The memory folder (kept by default), null when there is none. */
  memory?: { path: string; files: number } | null;
}

/** What the human submits on the New goal sheet. */
export interface HiveNewGoalSpec {
  goal: string;
  brief: string;
  /** Absolute paths: the current ones (from the preview) to keep, plus any newly attached. */
  brief_files: string[];
  instructions: string;
  /** False archives the memory folder into the old chapter and starts the new goal with none. */
  keep_memory: boolean;
}

/** Hive settings: the sections built so far, the rest round-tripped as they are. */
export interface HiveSettings {
  run_queue?: RunQueueSettings;
  land?: LandSettings;
  autonomy?: AutonomySettings;
  gallery?: GallerySettings;
  /** Chosen at Create: every Hive tab is made `mailink_excluded`. */
  keep_off_phone?: boolean;
  /** Workers are chats on the phone too; by default only the coordinator is. */
  workers_on_phone?: boolean;
  /** Hosts every builder's sandbox may reach beyond the package registries (docs/hive.md §3.4). */
  worker_hosts?: string[];
  /** Local database sockets every builder's shell and jobs may connect to; the human's alone (§6.7). */
  worker_sockets?: string[];
  /** The workers' and reviewers' advisor: "" follows the human's Claude settings, "off" is none, else a model. */
  worker_advisor?: string;
  [section: string]: unknown;
}

/** hive/record.rs `GallerySettings` (docs/hive.md §10.3). */
export interface GallerySettings {
  /** Canonical folders a tool writes only to its own place: `galleryAdd` takes a path in one. */
  output_folders: string[];
  /** Hosts a worker's sandbox may reach for paid generation. */
  generator_hosts: string[];
}

/** hive/gallery/model.rs `MadeBy`: from the filer's identity, never a tool's arguments. */
export interface GalleryMadeBy {
  /** "worker" | "coordinator" | "human", or a kind a newer build writes. */
  kind: string;
  tab_id: string;
  role: string;
  worker_title: string;
  /** The worker's board number; 0 for anyone else. */
  badge: number;
}

/** hive/gallery/model.rs `Recipe` (docs/hive.md §10.2). */
export interface GalleryRecipe {
  tool: string;
  model?: string;
  prompt?: string;
  negative?: string;
  seed?: number;
  params?: unknown;
  source_url?: string;
  cost_usd?: number;
}

/** hive/gallery/model.rs `AssetRow`: the light row the gallery view lists. */
export interface GalleryAssetRow {
  id: string;
  /** "image" | "video" | "audio" | "document" | "model3d" | "other", or a newer one. */
  kind: string;
  file: string;
  mime: string;
  bytes: number;
  width?: number | null;
  height?: number | null;
  duration_ms?: number | null;
  title: string;
  made_by: GalleryMadeBy;
  task_id?: string | null;
  prompt_head?: string | null;
  model?: string | null;
  cost_micros: number;
  parents: string[];
  /** Children out of the trash: the "⧉ n variants" count. */
  children: number;
  /** "" | "picked" | "final" | "rejected". */
  status: string;
  /** "deliverable" | "proof" (docs/hive.md §10.2); "" from an older build reads as a deliverable. */
  purpose?: string;
  starred: boolean;
  tags: string[];
  collections: string[];
  /** "pending" | "ready" | "none" | "failed". */
  thumb: string;
  /** `poster`, `strip`, `wave`: which pictures the thumbnailer made. */
  extras: Record<string, unknown>;
  created_at: string;
  created_ms: number;
  deleted_at?: string | null;
}

/** hive/gallery/view.rs `AssetDetail`: one asset whole, its stored path and its lineage. */
export interface GalleryAssetDetail extends Omit<GalleryAssetRow, 'prompt_head' | 'model' | 'cost_micros'> {
  sha256: string;
  caption?: string | null;
  source_path: string;
  recipe?: GalleryRecipe | null;
  purged: boolean;
  path: string;
  parent_chips: GalleryChip[];
  child_chips: GalleryChip[];
}

/** hive/gallery/view.rs `AssetChip`: an asset drawn elsewhere (a card, a chat). */
export interface GalleryChip {
  id: string;
  kind: string;
  title: string;
  /** The `gallery://` part to draw ("thumb" or "wave"); none means the kind's icon. */
  picture?: 'thumb' | 'wave' | null;
}

export interface GalleryCollection {
  id: string;
  name: string;
  asset_ids: string[];
  cover?: string | null;
  created_at: string;
}

/** hive/gallery/model.rs `ListFilter`: every field narrows; absent narrows nothing. */
export interface GalleryListFilter {
  kind?: string | null;
  /** "worker" | "coordinator" | "human", or a tab id. */
  made_by?: string | null;
  task_id?: string | null;
  collection?: string | null;
  status?: string | null;
  /** "deliverable" (an older build's "" included) | "proof". */
  purpose?: string | null;
  tag?: string | null;
  starred?: boolean | null;
  query?: string | null;
  include_trash?: boolean;
  limit?: number | null;
}

/** hive/gallery/view.rs `AddResult`: the human's drop. */
export interface GalleryAddResult {
  assets: GalleryAssetDetail[];
  refused: { path: string; error: string }[];
}

/** hive/gallery/model.rs `TagChange`: tags added and removed, never replaced; status and star set. */
export interface GalleryTagChange {
  tags?: string[];
  untag?: string[];
  /** "" | "picked" | "final" | "rejected". */
  status?: string | null;
  starred?: boolean | null;
  /** "deliverable" | "proof". */
  purpose?: string | null;
}

/** hive/gallery/model.rs `CollectChange`: one collection built, by id or name. */
export interface GalleryCollectChange {
  collection: string;
  /** Made by name when no collection has it. */
  create?: boolean;
  add?: string[];
  remove?: string[];
  /** Every member out of the trash, once each, in the new order. */
  order?: string[] | null;
  /** A member; "" clears it. */
  cover?: string | null;
}

/** hive/gallery/commands.rs `Exported`: what an Export… wrote. */
export interface GalleryExported {
  folder: string;
  names: string[];
  /** A collection's members in the trash, not written. */
  skipped: number;
}

/** `hive-gallery-changed`, sent to the Hive's window only. */
export interface GalleryChangedEvent {
  workspace_id: string;
  hive_id: string;
  ids: string[];
}

/** hive/record.rs `AutonomySettings` (docs/hive.md §4.7, §7.6). */
export interface AutonomySettings {
  /** A coordinator-owned prompt unanswered this long notifies the human (60–3600, default 300). */
  prompt_timeout_secs: number;
  /** A daily summary of what the coordinator decided alone, in its chat. */
  daily_digest: boolean;
  /** How often the queen is shown workers that may be stalled (hive/health.rs); 0 is off. Absent
   *  on a record an older build saved: Rust reads it as 15. */
  health_check_minutes?: number;
}

/** hive/prompts.rs `RouteView`: who holds one of a worker's open prompts (docs/hive.md §7.4). */
export interface HivePromptRoute {
  tab_id: string;
  task_id: string;
  /** The prompt id (`p_…`, `q_…`) or the blocker's key (`b_<task>_<asked_at>`). */
  key: string;
  /** "permission" | "question" | "trust" | "blocker". */
  kind: string;
  checkpoint: string;
  /** "coordinator" | "human". */
  owner: string;
  /** Why the human holds it: "ask", "timeout", "take_over", or the allowlist's reason. */
  why: string;
  opened_ms: number;
  /** When the coordinator's time runs out; 0 when the human holds it. */
  due_ms: number;
  taken_over: boolean;
  timed_out: boolean;
}

/** hive/prompts.rs `HumanNotice`, sent as `hive-prompt-notify`: a worker's prompt needs the
 *  human after all (outside the allowlist, the coordinator's time ran out, a checkpoint now Ask me). */
export interface HivePromptNotice {
  workspace_id: string;
  tab_id: string;
  /** "permission" | "question" | "trust" | "blocker". */
  kind: string;
  /** `Hive · #2 Session store`. */
  title: string;
  /** "timeout", "ask", "take_over", or the reason it is the human's. */
  why: string;
}

/** hive/decisions.rs `BlockerAnswerArg`: what the human chose on a blocker card. */
export interface HiveBlockerAnswerArg {
  /** The option's label, or null for words only. */
  option: string | null;
  text: string;
}

/** hive/record.rs `LandSettings` (docs/hive.md §8.1, §6.8). */
export interface LandSettings {
  /** Paths the human adds to the config rule: a land touching one goes to the human. */
  config_paths: string[];
  /** Lands passed to `hiveLand` in one repo share one land check. */
  batch: boolean;
}

/** Which commands a worker runs only through the queue, and the Hive's resource limits (§6.8). */
export interface RunQueueSettings {
  commands: QueuedCommand[];
  /** resource → capacity: lowers this Hive's share of a machine-wide pool, or sets its own. */
  resources: Record<string, number>;
}

export interface QueuedCommand {
  /** The Hive folder's name. */
  folder: string;
  /** The leading words `hiveRun`'s command must start with (`cargo test`). */
  prefix: string;
  /** Resources it holds; `{worker}` expands (`migrate:{worker}`). */
  needs: string[];
  /** Stack services it leases while it runs, by name. */
  services: string[];
  env: [string, string][];
  /** Paths beyond the worker's own its sandbox may write; placeholders and `~` expand. */
  extra_write: string[];
}

export interface HiveFolder {
  /** One path component: how briefs and worktree paths name it. */
  name: string;
  /** Canonical, symlinks resolved. */
  path: string;
  /** "git" | "plain". */
  kind: string;
  base?: string | null;
  setup?: string | null;
  land_check?: string | null;
  primary: boolean;
  /** Local-path remotes, read when added; on every agent's denyWrite (§7.3). */
  local_remotes: string[];
}

export interface HiveModels {
  coordinator: HiveModel;
  worker: HiveModel;
}

export interface HiveModel {
  runtime: string;
  model: string;
  effort: string;
}

/** What the Create sheet sends to `hive_create` (docs/hive.md §3). Rust re-detects every
 *  folder, so `local_remotes` and the canonical path are never taken from here. */
export interface HiveSpec {
  name: string;
  goal: string;
  /** Rules for every agent (`Hive.instructions`). */
  instructions: string;
  /** The project brief, the queen's alone. */
  brief: string;
  /** Full paths of files attached to it; Rust copies them at creation. */
  brief_files: string[];
  folders: HiveFolder[];
  cap: number;
  landing_mode: string;
  models: HiveModels;
  tools: string[];
  budget_cents: number;
  push_after_land: boolean;
  /** The Stack step (docs/hive.md §3 step 3): definitions to import, and `shared_from`
   *  references to infrastructure another workspace runs. Rust re-checks every row. */
  stack: Service[];
  /** "Keep this Hive's agents off the phone": every Hive tab is made `mailink_excluded`. */
  keep_off_phone: boolean;
  /** Workers are chats on the phone as well as the coordinator. */
  workers_on_phone: boolean;
  /** Host names every worker's sandbox may reach (`HiveSettings.worker_hosts`), from an agent's
   *  proposal, shown before Create. Rust checks each as Hive settings does (`check_worker_grants`). */
  worker_hosts: string[];
  /** Full paths of local database sockets workers may connect to (`HiveSettings.worker_sockets`). */
  worker_sockets: string[];
}

/** hive/tool_change.rs `ToolsPreview`: what a Hive settings → Tools change would do. */
export interface HiveToolsPreview {
  /** The tools as they would be saved. */
  tools: string[];
  added: string[];
  removed: string[];
  /** Generator hosts the added tools need that the gallery doesn't have: offered ticked. */
  hosts_offered: string[];
  /** Output folders the added tools write into (a local MCP server maiTerm runs itself) that the
   *  gallery doesn't list: offered ticked, so galleryAdd takes their files. */
  folders_offered: string[];
}

/** hive/tool_change.rs `HiveToolsChange`: a tools change saved. */
export interface HiveToolsChange {
  hive: Hive;
  added: string[];
  removed: string[];
  hosts_added: string[];
  /** The ticked output folders, now in the gallery's output folders. */
  folders_added: string[];
  /** The coordinator's notice was delivered. */
  coordinator_told: boolean;
}

/** hive/change.rs `SettingsChange` (docs/hive.md §3.4): only what changes is named. */
export interface HiveSettingsChange {
  cap?: number;
  coordinator_model?: string;
  coordinator_effort?: string;
  worker_model?: string;
  worker_effort?: string;
  /** One of `ADVISORS` (hive/change.ts): follow, off, or a model. */
  worker_advisor?: string;
  add_hosts?: string[];
  remove_hosts?: string[];
  push_after_land?: boolean;
  workers_on_phone?: boolean;
  add_sockets?: string[];
  remove_sockets?: string[];
  /** A git folder's setup or land check by name; "" clears one (docs/hive.md §3.6). */
  folders?: { name: string; setup?: string; land_check?: string }[];
}

export interface HiveReplaceable {
  pane_id: string;
  tab_id: string;
}

/** `hive_preflight`: what the Create sheet needs before it opens. */
/** A tab's folder as its terminal last reported it (OSC 7), for the default Primary. */
export interface HiveLiveCwd {
  tab_id: string;
  cwd: string | null;
  /** The OSC 7 URL's host: another machine's folder is never the Primary. */
  host: string | null;
}

export interface HivePreflight {
  eligible: boolean;
  reason: string | null;
  /** The fresh shell the Hive replaces, closed after Create. */
  replaceable_tab: HiveReplaceable | null;
  /** The folder of the tab the human was last looking at, when it's a folder on this disk. */
  default_primary: string | null;
  default_cap: number;
  platform_ok: boolean;
  claude_ok: boolean;
  claude_detail: string | null;
  /** Claude reports no login for the account the agents would run under: a warning, never a
   *  refusal. Null when logged in or when it can't tell. */
  login_warning?: string | null;
  /** The managed account whose root the agents read trust from; null for Claude's default. */
  trust_account?: string | null;
  /** With no managed account, the user's own CLAUDE_CONFIG_DIR the agents read trust from. */
  trust_root_dir?: string | null;
  /** The one used tab in the way, offered for closing: Rust sets it only when that tab's shell is
   *  idle at its prompt, so nothing running is ever offered. */
  closable_tab?: string | null;
}

/** `hive_detect_folder`: what the sheet shows for a picked folder (docs/hive.md §6.1, §6.6). */
export interface HiveFolderInfo {
  /** Canonical, symlinks resolved. */
  path: string;
  /** "git" (a repo's top folder) | "plain". */
  kind: string;
  /** Inside a repo but not its top: the repo the sheet offers instead. */
  repo_top: string | null;
  /** The checked-out branch, the default Base. */
  base: string | null;
  /** Claude would skip the trust dialog here. False is a warning, never a refusal. */
  trusted: boolean;
  local_remotes: string[];
  /** The install its lockfiles name (`pnpm install --frozen-lockfile`…): the sheet's setup. */
  setup: string | null;
  /** Nothing in it but `.git`: a new project, made a repo and trusted at Create (docs/hive.md §3.6). */
  empty: boolean;
  /** A repo with no commit yet: `base` is the branch HEAD names, and Create makes a first commit. */
  unborn: boolean;
}

/** A tool the Hive can make things with (docs/hive.md §3 Tools). `id` is what `Hive.tools` holds. */
export interface HiveDetectedTool {
  id: string;
  /** "mcp" | "cli" | "skill" | "comfyui". */
  kind: string;
  label: string;
  host: string | null;
  /** The skill pack it came with ("gstack"), set only when two or more detected skills share it.
   *  Pickers show a pack as one row; what's stored is still each member's id. */
  pack?: string;
  /** Set on a server maiTerm's MCP proxy serves: its registry id, and the upstream it really
   *  dials (absent when the registry no longer has it). Recognised by that, never by its name. */
  proxy?: { id: string; upstream?: string };
}

/** One tool that covers a media capability (hive/media/status.rs `Cover`, docs/hive-media.md §5).
 *  `tool_id` is what `Hive.tools` stores (`mcp:<entry name>`, `cli:ffmpeg`, `plugin:<id>`,
 *  `comfyui`); `provider` is a catalogue provider id. */
export interface HiveMediaCover {
  tool_id: string;
  provider: string;
  /** "ready" | "needs_sign_in" | "move_required" | "unreachable" | "installed". A String on the wire: an unknown
   *  one is present but unconfirmed (`stateLabel` in lib/hive/media.ts says "Found"). */
  state: string;
}

/** One row of `hive_media_status`: what covers a capability, and what to set up when nothing is
 *  ready. `recommended` and `alternatives` are catalogue provider ids; both are empty when
 *  something covering the capability is "ready". */
export interface HiveMediaRow {
  /** A catalogue capability id ("video", "image", "voice", "music", "finish", ...). */
  capability: string;
  covered_by: HiveMediaCover[];
  recommended: string | null;
  alternatives: string[];
}

/** A media capability as the panel names it (`hive_media_catalogue`), in display order. */
export interface HiveMediaCapability {
  /** The catalogue id `HiveMediaRow.capability` uses ("video", "image", ...). */
  id: string;
  /** "Video", "Images", "Finishing". */
  label: string;
  means: string;
  /** One of the common five the first page shows; the rest sit under "More". */
  common: boolean;
}

/** A media provider's display facts (`hive_media_catalogue`). Every kind is a String on the wire:
 *  treat an unknown one as "nothing to say", never an error. The credits line is maiTerm's words
 *  (`creditsLine` in lib/hive/media.ts), built from `credits` and `quote_tool`. */
export interface HiveMediaProvider {
  /** A `HiveMediaRow.recommended` / `alternatives` / `HiveMediaCover.provider` id. */
  id: string;
  name: string;
  capabilities: string[];
  models_note: string;
  /** A models line per capability id, for a provider whose models differ by capability: a card
   *  under capability C shows `capability_models[C]` when present, else `models_note`. */
  capability_models: Record<string, string>;
  /** What a job spends: "api" | "plan" | "free" | "plan_or_wallet" | "comfy_credits", or "". */
  credits: string;
  /** The main route: "remote_mcp" | "brew" | "plugin" | "local_app" | "manual", or "". */
  route_kind: string;
  /** "oauth" | "token" | "none", or "". */
  auth: string;
  /** The main route's URL for the setup sheet: a `remote_mcp` endpoint (what the MCP add path
   *  takes) or a `local_app` download page; "" for any other kind. */
  route_url: string;
  /** maiTerm can run its install (`hiveMediaInstall`): a brew route, or a plugin route with a
   *  confirmed marketplace. False for Remotion today: its sheet shows the guide. */
  installable: boolean;
  /** A tool that prices a job before it runs; "" when there is none. */
  quote_tool: string;
  /** How long a result URL lives; "" when unknown. */
  retention: string;
  signup_url: string;
  billing_url: string;
  /** The steps only the human can do. */
  guide: string[];
  /** Shown first to someone who already pays for it. */
  subscriber: boolean;
  /** When its facts were last checked, "YYYY-MM-DD". */
  checked: string;
  /** Something about it is not confirmed from a real job (a host, its route, a model claim). */
  unverified: boolean;
  /** The capabilities whose claim for this provider is unverified. */
  unverified_capabilities: string[];
  /** Its local MCP server routes (`stdio_mcp`, docs/hive-media.md §12.1); empty for any other
   *  provider. The sheet sends back a route id only: Rust makes the command from the catalogue. */
  stdio_routes: HiveMediaStdioRoute[];
}

/** hive/media/view.rs `StdioRouteView`: a local MCP server route as the setup sheet offers it. */
export interface HiveMediaStdioRoute {
  id: string;
  /** How the human tells routes apart ("Global account (minimax.io)"); "" with only one. */
  label: string;
  /** The page where the human makes the key, https only; "" when none. */
  key_url: string;
  /** What maiTerm runs: `uvx minimax-mcp==0.0.19`. No secret. */
  command_shown: string;
  /** It takes a pasted key. */
  takes_key: boolean;
}

/** `proposeHive`'s `media` list as the catalogue judged it (`hive_media_check_requested`). */
export interface HiveRequestedMedia {
  /** Known capability ids, each once. */
  capabilities: string[];
  /** Ids that aren't capabilities, shortened. */
  dropped: string[];
}

/** The media catalogue as the panel draws it (`hive_media_catalogue`). */
export interface HiveMediaCatalogue {
  /** In display order. */
  capabilities: HiveMediaCapability[];
  providers: HiveMediaProvider[];
}

/** What `hiveMediaInstall` answers (docs/hive-media.md §6, hive/media/install.rs `InstallStarted`). */
export interface HiveMediaInstallStarted {
  /** The visible terminal tab the install line was typed into (`navigateToTab` shows it). */
  tab_id: string;
  /** The line exactly as typed: the catalogue's command, with Homebrew's installer first when
   *  there was no Homebrew. Holds no secret. */
  command_shown: string;
  /** `hive-media-install-finished` will come for it. False when the tab's shell has no OSC 133
   *  integration: its exit can't be read, so the sheet offers its own Re-detect. */
  watches_exit: boolean;
}

/** `hive-media-install-finished`, to the window that started the install, when its line exits or
 *  its tab's shell ends first. Re-detect (`hiveMediaStatus`) on it: `ok` only says when, the
 *  status is the truth. */
export interface HiveMediaInstallFinished {
  provider_id: string;
  tab_id: string;
  /** The line exited 0. */
  ok: boolean;
  /** The shell's exit code; null when the tab's shell went away first. */
  exit_code: number | null;
  /** "exited" | "closed". A String on the wire. */
  ended: string;
  /** maiTerm now downloads whisper.cpp's model: `hive-media-model-progress` events follow. */
  model_download: boolean;
}

/** whisper.cpp's default model (`ggml-base.en`) as maiTerm holds it (hive/media/whisper.rs
 *  `ModelStatus`): what `hiveMediaWhisperModelDownload` answers and every
 *  `hive-media-model-progress` event (to every window) carries. */
export interface HiveMediaModelStatus {
  /** "ggml-base.en". */
  model: string;
  /** "ready" | "downloading" | "missing" | "failed". A String on the wire. */
  state: string;
  /** Set when ready: `<app data>/models/whisper/ggml-base.en.bin`. */
  path: string | null;
  /** Bytes so far, and the published size when huggingface.co gave one. */
  done: number;
  total: number | null;
  /** Why the last download failed, in plain words. */
  error: string | null;
}

/** What `hive_media_verify` found for one provider (docs/hive-media.md §6, "Verify"). `state` is a
 *  String: "ready" | "needs_sign_in" | "needs_credit" | "unreachable" | "error", or "installed" for
 *  something present that maiTerm can't check (a plugin switched off, an app not running, the
 *  human's own MCP entry). `message` is the sentence to show, already in maiTerm's words. */
export interface HiveMediaVerifyResult {
  state: string;
  message: string;
  /** Where to fix it, for a button (the provider's billing page on "needs_credit"). Only ever
   *  http(s); open it with the app's external-link opener. */
  link: string | null;
  /** How many tools the proxied server listed, when its list was read. */
  tool_count: number | null;
}

/** What the Make this a Hive wizard starts from (state/workspace.rs `HiveDefaults`). Empty
 *  strings and null mean the built-in default; `lib/hive/defaults.ts` resolves them. */
export interface HiveDefaults {
  /** `HiveDetectedTool.id`s. */
  tools: string[];
  /** Packs every detected member of which was picked: the wizard also picks members added since. */
  packs: string[];
  coordinator_model: string;
  coordinator_effort: string;
  worker_model: string;
  worker_effort: string;
  cap: number | null;
  budget_dollars: number | null;
  push_after_land: boolean;
  /** "" | "coordinator" | "all" | "none". */
  phone: string;
  rules: string;
  /** Who approves the queen's access grants in a new Hive: "" (built-in: the queen) | "coordinator" | "ask".
   *  Optional: an older build's preferences lack it. */
  access_approval?: string;
  /** Who approves her other settings changes: "" (built-in: Ask me) | "coordinator" | "ask". */
  settings_approval?: string;
}

export interface HiveCreated {
  workspace: Workspace;
  coordinator_tab_id: string;
  replace_tab: HiveReplaceable | null;
}

/** A worker's last verified `hiveReport` (hive/worker.rs `WorkerReport`). */
export interface HiveWorkerReport {
  /** "done" | "blocked" | "failed". */
  status: string;
  summary: string;
  receipts: { commits: string[]; files: string[]; assets: string[] };
  notes?: string | null;
  at: string;
}

export interface HiveCardFolder {
  name: string;
  /** "git" | "plain". */
  kind: string;
  branch?: string | null;
  target?: string | null;
  /** Commits its landing target doesn't have; null on the board, which runs no git. */
  ahead?: number | null;
}

/** One worker on the Hive board (hive/tools.rs `WorkerCard`, docs/hive.md §4.3). The task's lane,
 *  blocker and notes and the agent's state are read live from their stores, not from here. */
export interface HiveWorkerCard {
  badge: number;
  /** Its slug. */
  worker: string;
  title: string;
  task_id: string;
  tab_id?: string | null;
  role: string;
  /** "waiting" | "launching" | "running" | "blocked" | "reported" | "failed" | "stopped" |
   *  "landing" | "landed" | "retired", or a phase a newer build wrote. */
  phase: string;
  wait_reason?: string | null;
  /** Task ids it waits on. */
  depends_on: string[];
  /** The same, as `#badge slug`. */
  depends_on_labels: string[];
  folders: HiveCardFolder[];
  model: string;
  effort: string;
  last_report?: HiveWorkerReport | null;
  created_at: string;
  launched_at?: string | null;
  /** How it left, once it has (docs/hive.md §8.4): its column reads its recorded sessions. */
  retired?: HiveRetired | null;
  /** A land of its was undone (§8.6). */
  undone?: boolean;
  /** A land of its is suspect: its target failed its land check alone after it (§8.6). */
  suspect?: boolean;
  /** A reviewer's builder, as `#badge slug` (docs/hive.md §7.7). */
  reviews?: string | null;
  /** A builder's reviews so far. */
  review?: HiveReviewView | null;
  /** Its land while one runs or holds (docs/hive.md §8.1), and once landed. */
  land?: HiveLandView | null;
  /** Its task's newest assets out of the trash: shown across the card's top in place of the diff (§4.3). */
  assets?: GalleryChip[];
  /** Its queued runs not yet ended: an idle card reads "Waiting on its run" (activity.ts). */
  open_runs?: number;
}

/** hive/land/mod.rs `LandView`: a land as its card shows it. */
export interface HiveLandView {
  id: string;
  /** "locking" | "checking" | "advancing" | "held" | "awaiting_human" | "queued_batch", or a newer one. */
  state: string;
  /** "Landed web; holding api: …" while held. */
  held_reason?: string | null;
  /** Whose land lock it waits on. */
  waiting_for?: string | null;
  /** The agent request it waits on while "awaiting_human": the worker's column shows that card. */
  request?: string | null;
  /** The batch (`Q-…`) it lands in (docs/hive.md §6.8). */
  batch?: string | null;
  /** Per repo: "pending" | "checking" | "tested" | "advancing" | "held" | "landed", and once it
   *  landed its push: "ok" | "held: <why>" | "off". */
  repos: { folder: string; status: string; pushed?: string | null }[];
}

/** hive/review.rs `ReviewView`: a builder's reviews as its card shows them. */
export interface HiveReviewView {
  /** Failed verdicts since its brief was last revised. */
  attempts: number;
  max_attempts: number;
  verdicts: number;
  /** "pass" | "fail" | "inconclusive": the latest verdict. */
  last?: string | null;
  escalated: boolean;
  /** "reassign" | "decompose" | "revise" | "accept" | "defer". */
  resolution?: string | null;
}

/** hive/worker.rs `Retired`. */
export interface HiveRetired {
  reason: string;
  at: string;
  /** What stayed on disk, one line each, with why. */
  kept: string[];
  /** The commit its land left the target at. */
  landed?: string | null;
}

/** hive/delete.rs `HiveDeletePreview`: what the delete sheet lists before anything is touched. */
export interface HiveDeletePreview {
  unlanded: { worker: string; folder: string; branch: string; target?: string | null; ahead: number }[];
  /** Worktrees that would stay, each with why. */
  dirty: string[];
  scratch: { worker: string; path: string; files: number; reported: number }[];
  gallery_files: number;
  gallery_bytes: number;
  /** The gallery's folder: kept unless ticked. */
  gallery_path?: string;
  /** Agents running now, which stop: only those in front of their terminals. */
  live_agents: string[];
  /** While any worker is landing, delete is refused. */
  lands_in_flight: string[];
  /** Every branch the Hive made: all kept. */
  branches: string[];
  /** The shared memory folder: kept unless ticked. Null when there's none. */
  memory?: { path: string; files: number; bytes: number } | null;
  /** What goes with the Hive, one line each with its path. */
  removed?: string[];
}

/** hive/delete.rs `HiveDeleteResult`. */
export interface HiveDeleteResult {
  worktrees_removed: number;
  kept: string[];
  branches: string[];
  gallery_kept: boolean;
  /** Where the memory folder stayed, when it did. */
  memory_kept?: string | null;
  trust_removed: number;
  /** Workers' Claude transcripts removed; the queen's chat stays. */
  transcripts_removed: number;
  /** Workers' chats that couldn't be removed, whole or in part: path and error. In Claude's projects folder, not the Hive's. */
  transcripts_failed: string[];
  requests_failed: number;
  folder_left?: string | null;
  dropped_tabs: string[];
  active_tabs: { pane_id: string; tab_id?: string | null }[];
}

export interface HiveHeadroom {
  cap: number;
  live: number;
  starting: number;
  spawns_left_this_hour: number;
  spawns_left_today: number;
  /** Claude's reset minute ("HH:MM") while the usage-limit breaker holds. */
  usage_limit_until?: string | null;
  usage_limit_reason?: string | null;
  /** "memory pressure" while no worker or queued run may start (§6.8). */
  throttled?: string | null;
  /** Critical pressure: the heavy runs go one at a time too. */
  throttle_critical?: boolean;
}

export interface HiveBoard {
  workers: HiveWorkerCard[];
  headroom: HiveHeadroom;
  hive_status: string;
  starts_workers: boolean;
  /** Epoch ms when the headroom changes with no event (the breaker ends, a spawn ages out of
   *  the hour or day): the board refetches then. */
  refresh_at?: number | null;
  /** Folders whose target fails its land check alone: lands there need fix_forward (§8.6). */
  suspect_repos?: string[];
  /** Paid generation against the budget (§10.3), and every Hive's total (§7.8). */
  spend?: HiveSpend;
  /** Each Hive tab's failed turn (not a usage limit), by tab id, until one of its turns ends
   *  well: the card's and the column's notice, the coordinator's included. */
  turn_failures?: Record<string, HiveTurnFailure>;
}

/** hive/turn_failure.rs `TurnFailure`: Claude's StopFailure kind, its words, maiTerm's advice. */
export interface HiveTurnFailure {
  kind: string;
  text: string;
  advice: string;
  at: string;
}

/** hive/gallery/budget.rs `SpendView`: integer micro-dollars, the ledger's own unit. */
export interface HiveSpend {
  spent_micros: number;
  budget_micros: number;
  all_hives_micros: number;
  over: boolean;
}

/** What the gallery settings sheet saves (`hive_set_gallery_settings`). */
export interface GallerySettingsChange {
  budget_cents: number;
  output_folders: string[];
  generator_hosts: string[];
}

/** hive/land/log.rs `LandLogEntry` folded (`FoldedEntry`): one line of the land log (§8.6). */
export interface HiveLandLogEntry {
  /** `L-…/<folder>`, `U-…/<folder>` for an undo, `B-…/<folder>` for a post-land check. */
  id: string;
  land: string;
  /** "land" | "batch_member" | "integration" | "undo" | "base_check", or a newer one. */
  kind: string;
  task_id: string;
  worker: string;
  title: string;
  folder: string;
  target: string;
  reviewed_sha: string;
  tested_sha: string;
  merge_commit?: string | null;
  base_before: string;
  base_after: string;
  summary: string;
  /** "coordinator" | "human". */
  by: string;
  request?: string | null;
  /** The coordinator's decision (`D-…`) that landed it: what the human's Undo overrides. */
  decision?: string | null;
  /** "pass" | "accepted" | "none". */
  review: string;
  undoes?: string | null;
  /** "ok" | "held: <why>" | "off". */
  pushed: string;
  /** "passed" | "failed" (a post-land check), "passed" on a land whose check passed, else "". */
  check: string;
  at: string;
  /** The undo line that reverted it. */
  undone_by?: string | null;
  suspect: boolean;
}

/** hive/land/log.rs `RepoStanding`. */
export interface HiveRepoStanding {
  folder: string;
  target: string;
  suspect: boolean;
  failed_check?: string | null;
  failed_at?: string | null;
  suspects: string[];
}

/** hive/finish.rs `FinishRecord`: what an accepted `hiveFinish` left (docs/hive.md §11.4). The
 *  coordinator's words are `summary`, each criterion's `how` and each abandon's `reason`; the rest
 *  is maiTerm's. */
export interface HiveFinishRecord {
  v: number;
  kind: string;
  id: string;
  at: string;
  at_ms: number;
  summary: string;
  criteria: HiveFinishCriterion[];
  landed: HiveFinishLanded[];
  abandoned: HiveFinishAbandoned[];
  assets_final: HiveFinalAsset[];
  /** The spend ledger's total, integer micro-dollars. */
  spent_micros: number;
  decided_alone: string[];
  by: string;
}

export interface HiveFinishCriterion {
  n: number;
  text: string;
  how: string;
  /** maiTerm's description of each receipt it verified. */
  receipts: string[];
}

export interface HiveFinishLanded {
  land: string;
  worker: string;
  title: string;
  folder: string;
  target: string;
  base_after: string;
  undone: boolean;
  suspect: boolean;
}

export interface HiveFinishAbandoned {
  worker: string;
  branches: string[];
  reason: string;
}

export interface HiveFinalAsset {
  id: string;
  title: string;
  kind: string;
}

/** hive/land/undo.rs `LandLogView`: what the land log view shows. */
export interface HiveLandLog {
  /** Oldest first. */
  entries: HiveLandLogEntry[];
  repos: HiveRepoStanding[];
  /** Undos that run, wait on the human or hold. */
  undos: { id: string; undoes: string; state: string; by: string; held_reason?: string | null; request?: string | null }[];
  /** Undo is the human's alone: an integration Hive whose lands the human approves (Landing = Ask me). */
  integration: boolean;
}

/** hive/memory `MemoryFileView`: one file in the Hive's memory folder (docs/hive.md §9). */
export interface HiveMemoryFile {
  /** Relative to `memory/`, `/`-separated in a subfolder. */
  name: string;
  title: string;
  description: string;
  type: string;
  modified_ms: number;
  size: number;
  /** Rust's provenance: `coordinator`, `#2 Session store`, `human`, `unknown`, `maiTerm`. */
  by: string;
  /** `coordinator` | `worker` | `human` | `unknown` | `maiterm`. */
  by_kind: string;
  created_by: string;
  indexed: boolean;
  /** Folded into an `archive-*.md` line to keep MEMORY.md inside what Claude reads. */
  folded: boolean;
  /** Linked from the kept block, so not listed again in the index. */
  pinned: boolean;
  /** Listed, never indexed (plan D6). */
  in_subfolder: boolean;
  /** maiTerm's own archive fold: read-only. */
  archive: boolean;
}

export interface HiveMemoryBudget {
  lines: number;
  bytes: number;
  kept_lines: number;
  kept_bytes: number;
  max_lines: number;
  max_bytes: number;
  kept_max_lines: number;
  kept_max_bytes: number;
}

/** hive/memory `MemoryView`: what the Memory view shows. */
export interface HiveMemoryView {
  files: HiveMemoryFile[];
  /** The kept block as it is on disk. */
  kept: string[];
  /** `unfiled.md`'s lines not yet kept there by the human. */
  unfiled: string[];
  status: string | null;
  kept_changed: boolean;
  budget: HiveMemoryBudget;
}

export interface HiveMemoryFileText {
  text: string;
  sha256: string;
}

/** hive/decisions `DecisionOption`. */
export interface HiveDecisionOption {
  label: string;
  recommended: boolean;
}

/** hive/decisions `PrecedentRef`: the precedent a decision cited; `rule` null once it's deleted. */
export interface HivePrecedentRef {
  id: string;
  rule: string | null;
  status: string | null;
}

/** hive/decisions `DecisionView`: one decision in Memory → Decisions (docs/hive.md §7.6). */
export interface HiveDecisionView {
  id: string;
  at: string;
  /** Rust's: a checkpoint, `never`, `config`, `integration`, `other`, `offer`, `digest`. */
  category: string;
  /** `prompt` | `question` | `blocker` | `land` | `resolve` | `plan` | `offer` | `digest`. */
  source: string;
  task_id: string | null;
  worker: string | null;
  question: string;
  context: string | null;
  options: HiveDecisionOption[];
  /** The coordinator's recommendation, when it gave one. */
  recommended: string | null;
  answer: string | null;
  reason: string | null;
  /** `open` | `recommended` | `answered` | `lapsed`, or `digest` for a daily digest (no decision). */
  status: string;
  /** `coordinator` | `human` | `maiterm`, once answered. */
  by: string;
  by_label: string;
  after_timeout: boolean;
  precedent: HivePrecedentRef | null;
  outcome: string | null;
  overridden: boolean;
  override_note: string | null;
  can_override: boolean;
}

/** hive/precedents `Precedent` (docs/hive.md §7.5). */
export interface HivePrecedent {
  v: number;
  id: string;
  hive_id: string;
  hive_name: string;
  decision_id: string;
  blocker_key: string | null;
  asked_at: string;
  answered_at: string;
  category: string;
  label: string | null;
  question: string;
  context: string | null;
  options: HiveDecisionOption[];
  recommended: string | null;
  answer: string;
  reason: string | null;
  rule: string;
  /** `coordinator` | `human`: whose wording the rule is. */
  rule_by: string;
  /** `hive` | `global`. */
  scope: string;
  /** `active` | `retired`. */
  status: string;
  cited: number;
  overridden: number;
  promoted_to: string | null;
  created_at: string;
}

/** hive/precedents `PrecedentsView`: this Hive's and the global ones, retired included. */
export interface HivePrecedentsView {
  hive: HivePrecedent[];
  global: HivePrecedent[];
}

/** hive/land/undo.rs `UndoPreview`: what the human's Undo would do, before anything is written. */
export interface HiveUndoPreview {
  id: string;
  land: string;
  folder: string;
  target: string;
  title: string;
  worker: string;
  /** "fast-forward": one commit holding the inverse; "merge": a revert of its merge commit. */
  method: string;
  commits: { sha: string; subject: string }[];
  commits_total: number;
  tip: string;
  config_files: string[];
  config_fp?: string | null;
  has_check: boolean;
  /** Why it can't be undone now, in words. */
  refusal?: string | null;
}

/** `git diff --shortstat`, parsed. */
export interface HiveShortstat {
  files: number;
  insertions: number;
  deletions: number;
}

/** A worker's changes against its landing target, summed over its worktrees (docs/hive.md §4.4).
 *  `hive_diff_stats` at mount, then `hive-diff-stat` ({@link HiveDiffStatEvent}) when it moves. */
export interface HiveDiffStat {
  task_id: string;
  /** Tracked files, committed and not, against the merge base. */
  total: HiveShortstat;
  /** Untracked, unignored files: `total` can't see them. */
  untracked: number;
  /** Commits only: what a land would take. */
  committed: HiveShortstat;
  /** Epoch ms. */
  computed_at: number;
  /** A worktree that couldn't be measured, by folder name; the sums leave it out. */
  error?: string | null;
}

export interface HiveDiffStatEvent {
  workspace_id: string;
  stat: HiveDiffStat;
}

export type CursorStyle = 'block' | 'underline' | 'bar';

export type TriggerActionType = 'notify' | 'send_command' | 'set_tab_state' | 'enable_auto_resume' | 'replay_auto_resume';

export type MatchMode = 'regex' | 'plain_text' | 'variable';

export type TabStateName = 'alert' | 'question';

export interface TriggerActionEntry {
  action_type: TriggerActionType;
  command: string | null;
  title: string | null;
  message: string | null;
  tab_state: TabStateName | null;
}

export interface VariableMapping {
  name: string;
  group: number;
  template?: string;
}

export interface Trigger {
  id: string;
  name: string;
  description?: string | null;
  pattern: string;
  actions: TriggerActionEntry[];
  enabled: boolean;
  workspaces: string[];
  tabs: string[];
  cooldown: number;
  variables: VariableMapping[];
  plain_text: boolean;
  match_mode?: MatchMode | null;
  default_id?: string | null;
  user_modified?: boolean;
}

// ─── Overlord (docs/overlord.md) — Rust mirror in state/workspace.rs ─────────────────

export type OverlordCondition =
  | { event: 'context_pct'; at_or_above: number; min_tokens?: number }
  | { event: 'turn_end' }
  | { event: 'commit' }
  | { event: 'tab_idle'; minutes: number }
  | { event: 'task_stale'; days: number }
  | { event: 'agent_unready' }
  | { event: 'no_todo_list' }
  | { event: 'permission_pending'; minutes: number }
  | { event: 'directive_unacked'; minutes: number };

export type OverlordAgentStateName = 'idle' | 'active' | 'permission';

/** The mechanical floor that makes envelope-free injection safe (docs/overlord.md §3).
 *  NOT proposable via Overlord's MCP surface — only the preferences UI writes these. */
export interface OverlordGuards {
  /** Agent states the target tab may be in; default ['idle']. */
  agent_state?: OverlordAgentStateName[];
  /** PTY output quiet for this long before injecting; default 3000. */
  min_quiet_ms?: number;
  /** Hard precondition: live agent REPL, else the directive lands in a bash shell. */
  require_live_repl: boolean;
  max_per_hour?: number;
  /** Serialize directives per tab (also keeps ack matching unambiguous). */
  only_if_no_outstanding: boolean;
}

export type OverlordGate =
  | { until: 'turn_end' }
  | { until: 'ack' }
  | { until: 'context_below'; pct: number }
  | { until: 'idle_ms'; ms: number };

export type OverlordStepTimeout = 'abort' | 'continue' | 'notify_human' | 'escalate_to_overlord';

export interface OverlordStep {
  kind: 'process' | 'slash';
  /** THE tunable field — the directive text. */
  text: string;
  /** Slash steps only: runtimes this step is valid for; omit = all. Engine skips + ledgers on mismatch. */
  runtimes?: ('claude' | 'codex' | 'gemini')[];
  /** Gate to await after injection; null/omitted = fire-and-forget. */
  await?: OverlordGate | null;
  timeout_seconds?: number;
  on_timeout?: OverlordStepTimeout;
}

export interface OverlordRule {
  id: string;
  name: string;
  description?: string | null;
  enabled: boolean;
  /** Workspace ids; [] = global. v1 scope is global + workspace only. */
  workspaces: string[];
  /** Seconds, per tab. */
  cooldown: number;
  default_id?: string | null;
  user_modified?: boolean;
  origin?: 'default' | 'user' | 'proposed';
  when: OverlordCondition;
  guards: OverlordGuards;
  /** 1+ steps; multi-step = ritual (gated sequence state machine). */
  sequence: OverlordStep[];
  /** Rule ids / default_ids this rule replaces in-scope (can't reuse the parent's default_id). */
  supersedes?: string[];
}

export type OverlordLedgerOutcome =
  | 'sent' | 'blocked_no_repl' | 'blocked_guard' | 'acked' | 'timed_out'
  | 'aborted' | 'skipped_runtime' | 'proposed';

/** Verbatim injection record (docs/overlord.md §3) — the only way to reconstruct
 *  "who told that tab to do what", since injections are indistinguishable from typing. */
export interface OverlordLedgerEntry {
  id: string;
  ts: string;
  tab_id: string;
  workspace_id: string;
  rule_id: string | null;
  origin: 'rule' | 'human' | 'overlord_judgment';
  step_index: number;
  /** VERBATIM injected bytes. */
  text: string;
  kind: 'process' | 'slash';
  outcome: OverlordLedgerOutcome;
}

export interface Preferences {
  ui_font_size: number;
  font_size: number;
  font_family: string;
  cursor_style: CursorStyle;
  cursor_blink: boolean;
  auto_save_interval: number;
  scrollback_limit: number;
  prompt_patterns: string[];
  clone_cwd: boolean;
  clone_scrollback: boolean;
  clone_ssh: boolean;
  clone_history: boolean;
  clone_notes: boolean;
  clone_auto_resume: boolean;
  clone_variables: boolean;
  number_duplicated_tabs: boolean;
  drag_to_split: boolean;
  theme: string;
  shell_title_integration: boolean;
  shell_integration: boolean;
  custom_themes: import('$lib/themes').Theme[];
  restore_session: boolean;
  session_restore_mode: string;
  notify_on_completion: boolean;
  notification_mode: string;
  notify_min_duration: number;
  notes_font_size: number;
  notes_font_family: string;
  notes_width: number;
  /** Width of the task side panel (docs/tasks.md §6). */
  tasks_width: number;
  stack_console_height: number;
  notes_word_wrap: boolean;
  toast_font_size: number;
  toast_width: number;
  toast_duration: number;
  notification_sound: string;
  notification_volume: number;
  migrate_tab_notes: boolean;
  notes_scope: string | null;
  workspace_sort_order: string;
  show_workspace_tab_count: boolean;
  tab_button_style: string;
  terminal_renderer: string;
  triggers: Trigger[];
  hidden_default_triggers: string[];
  claude_triggers_prompted: boolean;
  /** Overlord master switch (per-window engine only ticks when enabled). */
  /** maiTerm task tracking (docs/tasks.md) — gates the MCP tools and the priming. */
  tasks_enabled: boolean;
  /** Workspace stack (docs/stack.md) — gates the stack MCP tools and the priming line. */
  stack_enabled: boolean;
  tasks_backlog_vocabulary_migrated: boolean;
  /** Managed agent accounts (docs/login.md). Four states, not two (§10): setup is separate
   *  from the toggle. `accounts_setup_complete` false → the pane shows "Set up…";
   *  true with `accounts_enabled` false → configured but injecting nothing, one click to
   *  re-enable; clearing setup revokes and returns to false. */
  accounts_setup_complete: boolean;
  accounts_enabled: boolean;
  /** Metadata only — never credential material (§9.1). Omitted by Rust when empty. */
  managed_accounts?: ManagedAccount[];
  /** Runtime slug → account id. One active account per runtime, so Claude and Codex can be
   *  live at the same time. Omitted by Rust when empty. */
  active_account_ids?: Record<string, string>;
  overlord_enabled: boolean;
  /** Rules land as proposed directives the human clicks to send (docs/overlord.md §3). */
  overlord_propose_mode: boolean;
  /** The Overlord AGENT answers tabs' escalations (docs/overlord.md §9.1.2). Off by default;
   *  never settable over MCP. Read `preferencesStore.escalationsToOverlord`, not this alone. */
  overlord_answers_escalations: boolean;
  /** The human's standing answers for the Overlord agent, one entry each. Omitted by Rust
   *  when empty. Written only by the human or an approved proposal. */
  overlord_playbook?: string[];
  /** Defaults for new Hives (docs/hive.md §3). Never settable over MCP. */
  hive_defaults?: HiveDefaults;
  /** Follow-ups (docs/follow-ups.md §4) — a sub-feature of the Overlord. Never read alone:
   *  `preferencesStore.followUpsLive` is the combined answer. */
  follow_ups_enabled: boolean;
  /** A due follow-up on a tab whose agent has exited relaunches it, then delivers (§6.2). */
  follow_ups_resume_agent: boolean;
  /** Agents working when maiTerm quits carry on after it starts again (§6.4). Never read alone:
   *  `preferencesStore.restartResumeLive`. */
  restart_resume_agents: boolean;
  /** Quit from the menu asks first whether they should. */
  restart_resume_ask: boolean;
  /** Run agents' watch scripts without asking (§5.1). Off by default; never settable over MCP. */
  follow_ups_scripts_unattended: boolean;
  /** The Chrome extension link (docs/browser-link.md): host manifests + the browser MCP tools. */
  browser_link_enabled: boolean;
  /** Apple Mail for agents (docs/apple-mail.md): the read-only mail tools. Human-only. */
  mail_enabled: boolean;
  /** Mail account ids agents may read; empty = none. Human-only. */
  mail_accounts: string[];
  // Files (docs/file-tree.md §16). Required: `set_preferences` REPLACES the whole object, so
  // the store must round-trip every one of these or a save resets it to its default.
  /** Master switch: the column, Cmd/Ctrl+Shift+B and (later) the tree's MCP tools. Default true. */
  file_tree_enabled: boolean;
  /** Follow the active tab's folder (§4.2). Default true. */
  file_tree_follow: boolean;
  /** Reveal the active editor's file when it is under the root. Default true. */
  file_tree_auto_reveal: boolean;
  /** Single click opens a preview tab (§10.5). Default true. */
  file_tree_preview_tabs: boolean;
  /** Show dotfiles (client filter on `Entry.f & 2`). Default true. */
  file_tree_show_hidden: boolean;
  /** Show gitignored entries, dimmed (client filter on `Entry.f & 1`). Default true. */
  file_tree_show_ignored: boolean;
  /** Extra names hidden by Rust's listing, as gitignore lines. Default []. */
  file_tree_exclude: string[];
  /** Git decorations, the branch row and the Changed lens (§7). Default true. */
  file_tree_git: boolean;
  /** Agent activity in the tree (§9): marks reach the trees. Off, the ledger still records
   *  (getAgentFileActivity, the agent-in-flight guard). Default true. */
  file_tree_agent_activity: boolean;
  /** Turn baselines (§14): an agent's first edit of a file in a turn reads it first, for
   *  Compare with Turn/Session Start and showDiff '@turn'. Default true. */
  file_tree_turn_baselines: boolean;
  /** The Files MCP tools, listed only while this and `file_tree_enabled` are on. Default true. */
  file_tree_agent_tools: boolean;
  /** Sticky ancestor rows; 0 = off. Default 5. */
  file_tree_sticky_max: number;
  /** 'compact' | 'normal' | 'comfortable' (row height 20/22/24). Default 'normal'. */
  file_tree_density: string;
  /** 'color' | 'mono'. Default 'color'. */
  file_tree_icons: string;
  /** Vim keys in the tree (§11.2). Default false. */
  file_tree_vim_keys: boolean;
  overlord_rules: OverlordRule[];
  hidden_default_overlord_rules: string[];
  claude_ide: boolean;
  claude_ide_ssh: boolean;
  claude_hooks: boolean;
  claude_auto_resume: boolean;
  codex_ide: boolean;
  codex_ide_ssh: boolean;
  codex_hooks: boolean;
  codex_auto_resume: boolean;
  codex_hooks_bypass_trust: boolean;
  gemini_ide: boolean;
  gemini_ide_ssh: boolean;
  gemini_hooks: boolean;
  gemini_auto_resume: boolean;
  composer_default_open: boolean;
  windows_shell: string;
  claude_setup_prompted?: boolean;
  file_link_action: string;
  backup_directory: string | null;
  backup_interval: string;
  backup_exclude_scrollback: boolean;
  backup_trim_enabled: boolean;
  backup_trim_age: string;
  auto_suspend_minutes: number;
  group_active_tabs: boolean;
  auto_check_updates: boolean;
  quick_open_show_hidden: boolean;
  quick_open_show_ignored: boolean;
  /** Mesh Workspace soft per-topic turn cap (N) — delivery pauses here, awaiting resume. */
  mesh_soft_cap: number;
  /** Mesh Workspace hard per-topic turn ceiling (M ≫ N) — absolute backstop, complete-only. */
  mesh_hard_cap: number;
  /** Mesh Workspace per-topic TTL in minutes (0 = disabled) — time backstop. */
  mesh_topic_ttl_minutes: number;
  /** maiLink: master switch for the mobile-companion LAN bridge (off by default). */
  mailink_enabled?: boolean;
  /** maiLink: when true (default), every agent tab is available to paired phones minus
   *  per-tab opt-outs; when false, only tabs the user designates are available. */
  mailink_expose_all?: boolean;
  /** maiLink doorbell: OPTIONAL override for the shared push relay (self-hosters). Empty ⇒ built-in default. */
  mailink_relay_url?: string | null;
  /** Comms integration provider ("mattermost"; Slack may follow). */
  comms_provider?: string;
  /** Comms server base URL (e.g. https://chat.example.com). Empty/null = not configured. */
  comms_server_url?: string | null;
  /** Comms bot bearer token. Stored raw in state (no keychain layer); never exposed to MCP tools. */
  comms_bot_token?: string | null;
  /** Comms usernames whose thread @mentions carry full operator authority (others are scoped). */
  comms_authorized_users?: string[];
  /** Operator's free-text guidance for how the agent communicates on chat threads. */
  comms_instructions?: string | null;
  /** Comms usernames allowed to summon the bot from monitored channels (support-tier authority). */
  comms_pickup_users?: string[];
}

/** QR payload a phone scans to pair (docs/mailink-protocol.md §3.2). The phone dials
 *  `https://host:port` pinning `fp`, then POSTs `code` to `/mailink/v1/pair`. */
export interface MailinkPairingPayload {
  v: number;
  host: string;
  port: number;
  fp: string;
  code: string;
  name: string;
}

/** A paired maiLink device, sanitized for the Preferences list (no token hash / capability). */
export interface MailinkDevice {
  id: string;
  name: string;
  /** Push sender the relay uses: "apns" | "fcm" (absent until the phone registers for push). */
  push_platform?: string | null;
  /** APNs environment / FCM hint: "sandbox" | "production". */
  push_env?: string | null;
  /** True once the device registered both a push token and a relay capability (doorbell-ready). */
  has_push: boolean;
  /** The phone's hardware model ("iPhone17,1") and OS ("iOS 27.2"), when it sent them (maiLink 0.38). */
  device_model?: string | null;
  os_version?: string | null;
  created_at: number;
  last_seen_at: number;
}

/** A window a workspace or tab can be moved to (`list_move_targets`). */
export interface MoveTargetWindow {
  /** The persistent window id (what `listWindows` gives agents). */
  id: string;
  label: string;
  name: string | null;
  /** What an unnamed window's titlebar shows. */
  active_workspace_name: string | null;
  is_current: boolean;
  /** Never the Overlord workspace. */
  /** `hive`: it is a Hive's workspace (the media setup sheet's "Hive workspaces only" scope). */
  workspaces: { id: string; name: string; bridge_all: boolean; mesh_links: string[]; hive: boolean }[];
}

/** An agent's request only the human can approve (src-tauri/src/agent_requests.rs). */
export interface AgentRequest {
  id: string;
  /** The tab whose agent asked. */
  tab_id: string;
  /** The window that filed it and carries it out. */
  window_label: string;
  kind: 'mesh_enable' | 'mesh_disable' | 'mesh_link' | 'mesh_unlink' | 'tab_move' | 'workspace_move' | 'tab_create' | 'restart'
    | 'tab_reload' | 'window_reload' | 'bridge_connect' | 'bridge_fork' | 'mcp_add'
    // A Hive's land or undo (docs/hive.md §8.1, §8.3), its coordinator's settings change (§3.4)
    // and media ask (docs/hive-media.md §8): filed and carried out by Rust, never a window.
    | 'hive_land' | 'hive_undo' | 'hive_settings' | 'tool_setup'
    // An ordinary agent's offer of a Hive or a Done Hive's new goal (`proposeHive`, §3.7):
    // filed and carried out by its window (lib/hive/proposalRequest.ts).
    | 'hive_propose'
    | 'comms_post'
    // Files into a web page through a linked Chrome tab (docs/browser-link.md §4.1): Rust uploads
    // the copies it made at filing (`browser_upload_carry_out`).
    | 'browser_upload'
    // Tabs an agent found among its human's open Chrome tabs, or a new tab, to link to it
    // (docs/browser-link.md §4.2): the extension links them (`browser_link_carry_out`).
    | 'browser_link'
    // Chrome tabs to close that the agent didn't open itself (docs/browser-link.md §4.4).
    | 'browser_close';
  /** Exactly what runs on approval, built by maiTerm. */
  args: Record<string, unknown>;
  /** What the card says will happen, written by maiTerm. */
  summary: string;
  effects: string[];
  /** The agent's own words. */
  reason: string | null;
  /** The asking tab's name and workspace when it asked. */
  asker_title: string;
  asker_workspace: string;
  requested_at: number;
  status: 'pending' | 'approved' | 'done' | 'failed' | 'denied';
  decided_at: number | null;
  decided_by: 'desktop' | 'phone' | null;
  outcome: string | null;
}

export interface WindowData {
  id: string;
  label: string;
  /** Human-given window name (absent when unnamed — serde skip). */
  name?: string | null;
  workspaces: Workspace[];
  active_workspace_id: string | null;
  sidebar_width: number;
  sidebar_collapsed: boolean;
  /** The Files column is open in this window (docs/file-tree.md §3.1). Only the human's toggle
   *  changes it (`setFileTreeOpen`). */
  file_tree_open: boolean;
  /** Files column width in px, 200–560, default 280 (`setFileTreeWidth`, once per gesture). */
  file_tree_width: number;
  /** Overlord board rows for this window (absent when empty — serde skip). */
}

export interface DuplicateWorkspaceResult {
  workspace: Workspace;
  tab_id_map: Record<string, string>;
}

export interface AppData {
  windows: WindowData[];
  preferences: Preferences;
}

export interface ShellInfo {
  id: string;
  name: string;
  path: string;
}

/** What the Windows Claude setup wizard found (src-tauri/src/windows_setup.rs). Off Windows
 *  `windows` is false and everything else is empty. */
export interface ClaudeSetupReport {
  windows: boolean;
  /** Git for Windows' bin\bash.exe; null = Git for Windows isn't installed. */
  git_bash: string | null;
  claude: string | null;
  claude_version: string | null;
  /** `claude` works in a new terminal outside maiTerm; maiTerm's tabs find it either way. */
  claude_on_path: boolean;
  /** An older Claude Desktop's Claude.exe that comes first on PATH. */
  claude_shadowed_by: string | null;
  /** Default WSL distro's version (1 or 2); null when WSL has no distro. */
  wsl_version: number | null;
  winget: boolean;
  shell_pref: string;
  /** The shell new tabs actually get. */
  shell: string;
}

// Terminal backend types (alacritty_terminal)
export interface TerminalFrame {
  ansi: number[];
  cursor_x: number;
  cursor_y: number;
  cursor_visible: boolean;
  display_offset: number;
  total_lines: number;
  alternate_screen: boolean;
  has_selection: boolean;
}

/** What a viewport/selection command reports back. The pixels arrive on the
 *  term-frame event like every other frame; this is just the state the UI
 *  (scrollbar, selection affordances) needs from the response. */
export interface FrameMeta {
  display_offset: number;
  total_lines: number;
  alternate_screen: boolean;
  has_selection: boolean;
}

export interface ScrollInfo {
  display_offset: number;
  total_lines: number;
  viewport_rows: number;
  viewport_cols: number;
}

export interface SearchMatch {
  line: number;
  start_col: number;
  end_col: number;
  text: string;
}

export interface SearchResult {
  matches: SearchMatch[];
  total_count: number;
}

// OSC events from Rust
export interface OscCwdEvent { cwd: string; host: string | null; }
export interface OscShellEvent { cmd: string; exit_code: number | null; }

export interface ClaudeCodeToolRequest {
  request_id: string;
  tool: string;
  arguments: Record<string, unknown>;
}

// Live SCP upload progress, emitted as `scp-progress-{upload_id}`
export interface ScpProgress {
  upload_id: string;
  bytes_sent: number;
  total_bytes: number;
  percent: number;
  rate_bps: number;
  files_total: number;
  done: boolean;
  indeterminate: boolean;
}

// Move project (docs/relocate.md) — mirrors src-tauri/src/relocate + commands/relocate.rs
export interface MissingRoot {
  root: string;
  subpaths: string[];
  tab_ids: string[];
  service_ids: string[];
  candidates: string[];
}

export interface AgentPlan {
  claude_sessions: number;
  claude_memory: boolean;
  claude_trust: boolean;
  codex_sessions: number;
  codex_trust: boolean;
  gemini_projects: number;
  agy_sessions: number;
  agy_trust: boolean;
}

export interface RelocatePreview {
  old: string;
  new: string;
  tabs: number;
  services: number;
  agents: AgentPlan;
  /** The volume folds case, so paths match case-insensitively. */
  fold: boolean;
}

export interface RelocateOutcome {
  moved: boolean;
  state: { tabs: [string, string][]; services: number; pins: [string, string][]; approvals_carried: number; backup_directory: boolean };
  agents: { done: string[]; warnings: string[] };
  unconfirmed_windows: string[];
}

// ── Files (docs/file-tree.md §4–§5) ────────────────────────────────────────────────────────
// Every path between Rust and the tree is ROOT-RELATIVE POSIX (`src/lib/x.ts`, '' for the
// root), keyed by the subscription. Native paths appear only in `TreePlace.root`,
// `OpenAck.root_native` and the absolute paths handed to `ftLocate`.

/** What terminalsStore knows about a tab that Rust doesn't keep. */
export interface PlaceHints {
  /** terminalsStore `osc.cwd` (OSC 7). */
  osc_cwd?: string | null;
  /** terminalsStore `osc.cwdHost`. */
  osc_host?: string | null;
  /** terminalsStore `osc.promptCwd`. Accepted, but only used once remote roots exist (phase 6). */
  prompt_cwd?: string | null;
  /** Bypass the 800 ms process-table cache: pass true on ssh start/exit edges. */
  fresh?: boolean;
  /** Only looking (the root switcher): an ssh tab's host is asked only when its Files helper
   *  is already up, so nothing starts a helper or waits on a host that is down. */
  passive?: boolean;
}

/** Which folder a tab's tree shows (`ftResolvePlace`). */
export interface TreePlace {
  /** The hub key in `watch::place` form: canonical "/abs" locally, "user@host:/abs" remote.
   *  Pass it to `ftOpen` and use it as the view-state LRU key. */
  place: string;
  /** 'local' | 'remote'. Phase 1 opens local places only: `ftOpen` refuses a remote one. */
  kind: string;
  /** Remote: the ssh destination (connect args only, never a full command line). */
  host_key: string | null;
  /** Remote: the host for a human, for the header chip (`ews@nova`). */
  host_label: string | null;
  /** Native absolute path locally; POSIX absolute (or `~/…`) remotely. */
  root: string;
  /** The tab's folder relative to the root: the you-are-here tick. Null when it IS the root,
   *  or isn't under it (a pinned root elsewhere). Reveal it; never select it. */
  cwd_rel: string | null;
  /** 'pty' | 'osc7' | 'agent' | 'last_cwd' | 'auto_resume' | 'restore' | 'prompt' | 'pin' |
   *  'hive' (a Hive agent's worktree or read copy, docs/hive.md §4.1). */
  source: string;
  /** 'local' | 'network' | 'unknown'. */
  fs_class: string;
  /** Home, '/', a drive or volume root: only opened folders are watched (§6.5). */
  shallow: boolean;
  /** The root is the top level of the repository the tab's folder is in, not just that
   *  folder: following re-roots to it even from a root containing it, such as home (§4.2).
   *  False for a pin, a missing folder and an ssh folder the host didn't check. */
  project: boolean;
  /** A saved folder that no longer exists. Show "Folder missing: …" with a Move project link;
   *  never fall back to home. `ftOpen` on it fails. */
  missing: string | null;
}

/** A folder to open, with the generation the client already holds (null = none). */
export interface DirReq {
  rel: string;
  known_gen?: number | null;
}

export interface RepoInfo {
  /** The repo's top level relative to the root: '' when the root is the top level, '..' steps
   *  when the root is a folder inside a larger repo. */
  toplevel_rel: string;
  /** Absolute native paths. */
  git_dir: string;
  common_dir: string;
}

export interface Caps {
  /** 'live' | 'partial' (some folders polled: watch limit) | 'poll' (network mount) | 'none'. */
  watch: string;
  /** Git decorations: the root is in a repository and `file_tree_git` is on. */
  git: boolean;
  /** Move to Trash is offered. A trash that fails anyway answers `needs.code === 'no_trash'`. */
  trash: boolean;
  remote: boolean;
  /** File operations (`ftOp`) are allowed. */
  writable: boolean;
}

/** One file operation (`ftOp`, docs/file-tree.md §10.2). Every path is a rel checked in Rust,
 *  except an `import`'s sources: native absolute paths from an OS drop. */
export interface FileOp {
  kind: 'create_file' | 'create_dir' | 'rename' | 'move' | 'copy' | 'duplicate' | 'trash' | 'delete' | 'import' | 'restore';
  src?: string[];
  /** The destination folder (create, move, copy, import); '' or null = the root. */
  dest?: string | null;
  /** create: the new name ('a/b/c.ts' makes the folders on the way); rename: one component. */
  name?: string | null;
  /** move: an exact destination rel per `src` (what `OpResult.undo` uses to put each item back
   *  under the name it had). When set, `dest` is ignored. */
  to?: string[];
  /** 'fail' (default) | 'keep_both' (a platform-style "a copy.ts") | 'skip'. */
  conflict?: 'fail' | 'keep_both' | 'skip';
  /** delete: the ticket from `ftPrepareDelete`. */
  token?: string | null;
  /** The human confirmed a second time over an agent's in-flight work. */
  ack_agents?: boolean;
  /** restore: when the items were trashed (unix seconds); `undo` fills it in. */
  trashed_at?: number | null;
}

/** One item done. create: `from` = the new rel, `to` null. move/rename/copy/duplicate/import:
 *  `from` = the source (native for import), `to` = the new rel. trash/delete/restore: `from`
 *  = the rel, `to` null. */
export interface OpItem {
  from: string;
  to: string | null;
}

export interface OpFail {
  rel: string;
  code: 'exists' | 'gone' | 'inside_itself' | 'no_trash' | 'not_in_trash' | 'unsupported' | 'io';
  msg: string;
}

/** Something the human decides before the op can run (the ConfirmStrip). */
export interface OpNeeds {
  /** 'no_trash': offer Delete Permanently (`ftPrepareDelete`, then `delete`). 'agent_active':
   *  ask again, then resend with `ack_agents: true` (never answered until phase 4's ledger).
   *  'live_cwd': refused; show `detail` with a Move project… action. */
  code: 'no_trash' | 'agent_active' | 'live_cwd';
  detail: string;
  /** The tabs concerned. */
  tabs: string[];
}

/** `ftOp`'s answer. A rejected promise means nothing changed (a path outside the root, the
 *  root itself, a bad ticket). */
export interface OpResult {
  done: OpItem[];
  failed: OpFail[];
  /** Left alone by `conflict: 'skip'`, or already where asked. */
  skipped: string[];
  /** The op that reverses this one, for the undo stack; null when nothing can (a permanent
   *  delete, a trash on macOS: "Show in Trash" instead). */
  undo: FileOp | null;
  needs: OpNeeds | null;
}

/** `ftPrepareDelete`'s answer: a single-use ticket for exactly those rels, good for 60 s. */
export interface DeleteTicket {
  token: string;
  files: number;
  dirs: number;
}

/** `ftOpen`'s answer. Events may reach the Channel BEFORE this resolves: queue them. */
export interface OpenAck {
  sub_id: number;
  /** The canonical root on this computer: `relToAbs(ack, rel)` joins onto this with `sep`. */
  root_native: string;
  /** '/' or '\\'. */
  sep: string;
  /** The volume folds case: compare names case-insensitively (validation, dedupe). */
  case_insensitive: boolean;
  /** NFC and NFD spell one name here (macOS): git keys are NFC, a row's name is as stored,
   *  so a row is looked up in the git map by its NFC spelling. */
  nfc_names: boolean;
  repo: RepoInfo | null;
  caps: Caps;
  /** A remote root: the host's own name as its Files helper reported it, for the wrong-host
   *  warning when the tab's OSC 7 names another machine. null locally and until the helper
   *  has said. On a remote root `root_native` is the POSIX path there and `sep` is '/'. */
  remote_hostname: string | null;
}

/** Hover-only details (`ftStat`). */
export interface StatInfo {
  size: number;
  mtime_ms: number;
  exec: boolean;
  /** A symlink's target as written in the link. */
  link_target: string | null;
  /** `git diff --numstat HEAD` for a changed file: [added, deleted] lines. Null for a clean,
   *  untracked or binary file, or outside a repository. */
  numstat: [number, number] | null;
}

/** The branch row, from the `# branch.*` headers of a status run. */
export interface BranchInfo {
  /** The branch name, or '(detached)'. */
  head: string;
  /** The commit, or '(initial)' before the first one. */
  oid: string;
  upstream: string | null;
  ahead: number;
  behind: number;
}

/** A git letter: M modified, A added, D deleted, R renamed, C conflict, ? untracked, T type
 *  change. Folders carry rolled-up severity (C > D > M > A > ?). */
export type GitLetter = 'M' | 'A' | 'D' | 'R' | 'C' | '?' | 'T';

/** `git` on the Channel (§7.3). `full`: replace everything held. Otherwise drop `del` from both
 *  maps, then set `files` and `dirs`. An untracked folder is in `files` with '?' (everything in
 *  it is untracked too). `truncated`: past 20k changed files only `dirs` and `count` arrive. */
export interface GitUpdate {
  gen: number;
  full: boolean;
  files: [string, GitLetter][];
  dirs: [string, GitLetter][];
  del: string[];
  branch: BranchInfo | null;
  truncated: boolean;
  /** Changed entries in all (the branch row's "7 changed"). */
  count: number;
}

/** `ftSearch`'s answer (Rust's `filetree::types::SearchResult`; named apart from the terminal
 *  search's). Drop it when `seq` is older than the newest query sent. */
export interface TreeSearchResult {
  seq: number;
  /** The index is being built: `search_ready` arrives on the Channel when it is done. */
  indexing: boolean;
  items: TreeSearchHit[];
  /** No index: a home or volume folder, indexed only when the human asks (`indexShallow`). */
  unavailable: string | null;
}

export interface TreeSearchHit {
  rel: string;
  score: number;
  /** Matched CHARACTER positions in `rel` (not UTF-16 units), ascending. */
  idx: number[];
}

/** One row of a listing. Sorted by Rust (folders first, natural, case-insensitive): never
 *  re-sort in JS. */
export interface TreeEntry {
  /** The name as the disk spells it: the row key is `parentRel + '/' + n`. */
  n: string;
  /** 'f' file | 'd' folder | 'l' link to a file (or broken) | 'L' link to a folder | 'o' other. */
  k: 'f' | 'd' | 'l' | 'L' | 'o';
  /** Bit flags: TREE_FLAG_*. */
  f: number;
}

/** Gitignored: hidden unless `file_tree_show_ignored`, dimmed when shown. */
export const TREE_FLAG_IGNORED = 1;
/** Dotfile (or Windows hidden attribute): hidden unless `file_tree_show_hidden`. */
export const TREE_FLAG_HIDDEN = 2;
/** A link back to itself or an ancestor: show it, never expand it. */
export const TREE_FLAG_LOOP = 4;
/** Couldn't be read. */
export const TREE_FLAG_UNREADABLE = 8;

/**
 * Events on a subscription's Channel, in order, generation-checked (§5.3):
 * - `dir` arrives in 512-entry chunks; chunk 0 REPLACES whatever is held for `rel`; apply the
 *   folder when `last` arrives. A chunk > 0 whose `gen` doesn't match the one being built, or
 *   that arrives without chunk 0: drop it and `ftRefresh(rel)`. `truncated`: show
 *   "50,000 of {total} shown · search to find more".
 * - `not_modified`: the `known_gen` sent is current. If you don't hold that gen, `ftRefresh`.
 * - `delta`: apply only when holding `gen == from` (then hold `gen`); otherwise `ftRefresh(rel)`.
 *   `at[i]` is where entry i of `add` then `chg` sits AFTER the delta: drop `del` and the `chg`
 *   names, then insert in ascending `at` (`chg` may change an entry's kind, and so its place).
 * - `dir_error`: 'denied' | 'gone' (drop the folder and `ftCollapse` it) | 'timeout' (a network
 *   folder not answering: show "not responding…"; its listing still arrives when it does).
 * - `health`: show `note` in the footer when set; absent note = healthy, no footer.
 * - `root_gone`: "This folder no longer exists · Follow the tab / pick another". Never re-root
 *   to home by yourself.
 * - `git`: decorations (see `GitUpdate`). `health.git` is 'off' | 'live' | 'slow' | 'error'.
 * - `search_ready`: the find index finished building; re-ask a query answered `indexing`.
 * - `agent`: agents touched rows (§9), at most one event per 100 ms; draw each row's latest
 *   mark per tab and agent. Also sent on subscribe and on resume with the marks that still
 *   stand under the root.
 */
export type TreeEvent =
  | { t: 'dir'; rel: string; gen: number; chunk: number; last: boolean; total: number; truncated: boolean; entries: TreeEntry[] }
  | { t: 'not_modified'; rel: string; gen: number }
  | { t: 'delta'; rel: string; from: number; gen: number; add: TreeEntry[]; del: string[]; chg: TreeEntry[]; at: number[] }
  | { t: 'dir_error'; rel: string; code: 'denied' | 'gone' | 'timeout'; msg: string }
  | { t: 'health'; watch: string; git: string; note: string | null }
  | ({ t: 'git' } & GitUpdate)
  | { t: 'search_ready' }
  | { t: 'agent'; marks: AgentMark[] }
  | { t: 'root_gone' }
  /** The root's repository changed (`git init` there, its `.git` removed): open the same
   *  place again, keeping the view. The hub was built for the old repository. */
  | { t: 'reopen' };

/** What an agent did to one row (docs/file-tree.md §9.1). Evidence is always named: say
 *  "changed while claude's Bash ran" for `fs_during_tool`, never "claude edited". */
export interface AgentMark {
  rel: string;
  /** 'read' | 'search' | 'edit' | 'write' | 'create' | 'delete' | 'changed' | 'commit' */
  op: string;
  /** 'pending' (the call is running: editing now) | 'ok' | 'failed' */
  phase: string;
  tab_id: string;
  /** '' for the main agent, otherwise the subagent's id. */
  agent: string;
  turn: number;
  /** 'tool' | 'fs_during_tool' | 'commit' */
  evidence: string;
  at_ms: number;
}

/** `AgentMark` with an absolute path, before a tree placed it (`agentFilesMarks`). */
export interface AgentMarkAbs extends Omit<AgentMark, 'rel'> {
  path: string;
}

/** A tab's current turn as the agent ledger counts it (`agentFilesTurns`). */
export interface TabTurn {
  tab_id: string;
  turn: number;
  open: boolean;
  /** When it began (its prompt, or its first call when the prompt was not seen), ms epoch. */
  start_ms: number;
  /** When it ended; null while open, or when its end was never seen. */
  end_ms: number | null;
}

/** What a file held before a tab's agent first edited it this turn or session (§14,
 *  `agentFilesBaseline`). `content` null with no `unavailable` is a new file (diff against
 *  empty). */
export interface Baseline {
  content: string | null;
  /** 'timeout' | 'binary' | 'too_large' | 'unreadable' | 'evicted' (memory budget) |
   *  'too_many_sessions' (dropped with its session's, other sessions ran) | 'not_captured' | 'pending' */
  unavailable: string | null;
  /** The turn it was captured in. */
  turn: number;
  /** 'maiterm' */
  source: string;
  /** The tab's agent runtime ('claude', 'codex', …); '' when unknown. */
  runtime: string;
}

/** Lines added and removed since a baseline (`agentFilesBaselineStat`). */
export interface BaselineStat {
  added: number;
  removed: number;
  /** As `Baseline.unavailable`, or 'current_unreadable' (the file on disk isn't text now). */
  unavailable: string | null;
  turn: number;
}

/** One entry of a tab's agent ledger (`agentFilesActivity`). `path` is absolute, or
 *  `user@host:/abs` for an ssh tab's. */
export interface LedgerEntry {
  path: string;
  op: string;
  tool: string;
  tool_use_id: string | null;
  agent: string;
  /** 'pending' | 'ok' | 'failed' */
  status: string;
  /** 'tool' | 'fs_during_tool' | 'commit' */
  evidence: string;
  turn: number;
  t_pre_ms: number;
  t_post_ms: number | null;
}

/** Every Channel message: `seq` increases by one per message. Ack from inside `onmessage`:
 *  `ftAck(sub, seq)` on every 32nd message, or when ≥100 ms passed since the last ack (checked
 *  on arrival, never on a timer). Past 256 unacked messages or 8 MB Rust stops sending until
 *  the next ack, then resends each folder that changed meanwhile as a whole `dir`. */
export type TreeEnvelope = { seq: number } & TreeEvent;
