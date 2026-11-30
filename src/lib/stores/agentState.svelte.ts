import { untrack } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';
import { countedListen as listen } from '$lib/utils/listenCounter';
import { info as logInfo, warn as logWarn } from '@tauri-apps/plugin-log';
import { setVariable, handleEnableAutoResume } from './triggers.svelte';
import { terminalsStore } from './terminals.svelte';
import { workspacesStore } from './workspaces.svelte';
import { hiveView } from './hiveView.svelte';
import { activityStore } from './activity.svelte';
import { dispatch } from './notificationDispatch';
import { preferencesStore } from './preferences.svelte';
import { getResumeCommand, sessionIdVar } from '$lib/agents/resume';
import { getDescriptor } from '$lib/agents/descriptor';
import * as commands from '$lib/tauri/commands';
import type { AgentRuntime, AgentState, WorkspaceAgentState } from '$lib/agents/types';

/** Per-runtime auto-resume preference. Gates whether agent init auto-configures auto-resume. */
function autoResumeEnabledFor(runtime: AgentRuntime): boolean {
  if (runtime === 'codex') return preferencesStore.codexAutoResume;
  if (runtime === 'gemini') return preferencesStore.geminiAutoResume;
  return preferencesStore.claudeCodeAutoResume;
}

/**
 * The launch command for a runtime with the user's preferences applied. Every maiTerm-built
 * agent launch goes through here so `codex_hooks_bypass_trust` reaches an actual command line —
 * it used to be persisted and read by nothing (docs/codex-integration-review.md C3). Bypassing
 * hook trust is meaningless with hooks off, so it is gated on both.
 */
export function resumeCommandFor(runtime: AgentRuntime): string {
  return getResumeCommand(runtime, {
    bypassHookTrust: preferencesStore.codexHooks && preferencesStore.codexHooksBypassTrust,
  });
}

/**
 * Claude Code session state per tab, driven by hook events.
 *
 * State machine:
 *   SessionStart → active (thinking)
 *   UserPromptSubmit → active (thinking)
 *   PreToolUse → active (tool_name set)
 *   PostToolUse → active (tool_name cleared)
 *   Stop → idle (waiting for user input); StopFailure arrives as Stop, with `error`
 *     (the turn is over, idle, with `failure` noted)
 *   Notification(idle_prompt) → idle
 *   Notification(permission_prompt) → permission
 *   SessionEnd → (removed)
 */

export interface AgentTabSession {
  /** Which agent runtime owns this session. */
  runtime: AgentRuntime;
  sessionId: string;
  state: AgentState;
  /** Current tool being executed (set by PreToolUse, cleared by PostToolUse/Stop) */
  toolName?: string;
  /** Human-readable summary of what the tool is doing */
  toolDetail?: string;
  /** The tool the stale timer cleared, kept until the next real state change. No hook fires
   *  mid-tool, so a 2-minute `cargo test` looks the same as a finished tool once the timer
   *  clears `toolName`; the Hive's activity line still names it from here (docs/hive.md §4.4). */
  staleTool?: string;
  staleToolDetail?: string;
  /** Only meaningful while idle: false once Claude finishes (unread), true after
   *  the user has viewed the tab. Reset on each fresh transition into idle. */
  read?: boolean;
  /** Wall-clock ms of the last state change that was ACTIVITY — drives recency sorting (the
   *  Agent Bridge picker, the Loom's Focus list). A session merely starting is not activity:
   *  auto-resume starts every agent at launch, and stamping those used to date weeks-idle chats
   *  "since yesterday". 0 = no activity seen this run; pair it with `getTabsLastActivity` (the
   *  phone's rule) for the time before that. */
  updatedAt: number;
  /** Only while idle: when THIS stretch of idle began — stamped on every entry into idle,
   *  session start included, which `updatedAt` deliberately is not (a session merely starting
   *  isn't activity). Follow-ups compare human keystrokes against it (docs/follow-ups.md §6.1):
   *  typed after it means a draft may be sitting in the input box. Against `updatedAt`, the
   *  keystrokes that relaunched an agent by hand counted as a draft, and its follow-ups waited
   *  for a turn nobody was going to start. */
  idleSince?: number;
  /** The folder the session started in, from its SessionStart hook. On an ssh tab it is a
   *  path ON THAT HOST. Kept so Files can tell which agent tabs work inside a root without an
   *  IPC call per tab (docs/file-tree.md §4.3). Absent when the start event carried none (the
   *  initSession re-emit) and no earlier start of the same session did. */
  cwd?: string;
  /** True when `cwd` came from an authoritative agent hook (`SessionStart` / `UserPromptSubmit`),
   *  false/absent when seeded provisionally from persisted tab metadata (`source: 'mcp_init'` or
   *  reload backfill). Lets `forkTarget` prefer real hook cwd over stale OSC `"~"` without
   *  letting a stale `restore_cwd` override live OSC cwd or leak into SSH `remoteCwd`. */
  cwdFromHook?: boolean;
  /** Only while idle: the turn that ended was a StopFailure, of this kind (`authentication_failed`,
   *  `overloaded`, …). The next state change drops it. */
  failure?: string;
}

/** §6.1: persistent error shown on an SSH tab when a managed remote account failed delivery or
 *  did not win env precedence at remote `SessionStart` (`CLAUDE_CODE_OAUTH_TOKEN` missing or
 *  shadowed by `ANTHROPIC_API_KEY` / Bedrock / Vertex / Foundry / `ANTHROPIC_AUTH_TOKEN`). */
export interface RemoteAccountError {
  accountLabel: string | null;
  reason: string;
}

/** Validate a hook payload's runtime field, defaulting to Claude. */
function runtimeOf(payload: { runtime?: string }): AgentRuntime {
  const r = payload.runtime;
  return r === 'codex' || r === 'gemini' ? r : 'claude';
}

/** Build a human-readable action string from tool name + input, using the
 *  runtime's tool summarizer for the detail portion. */
function buildActionString(runtime: AgentRuntime, toolName: string, toolInput: Record<string, unknown> | null): string {
  const detail = getDescriptor(runtime).summarizeTool(toolName, toolInput);
  const displayName = toolName.startsWith('mcp__')
    ? toolName.split('__').slice(2).join('__')
    : toolName.includes('/')
      ? toolName.split('/').pop() || toolName
      : toolName;
  return detail ? `${displayName}: ${detail}` : displayName;
}

/** Is this tab the one currently on-screen (active tab of the active pane in the active
 *  workspace, or a Hive tab whose column is open: docs/hive.md §4.7)? Used to gate "needs you"
 *  toasts to tabs the human isn't already looking at. */
function isTabVisible(tabId: string): boolean {
  const ws = workspacesStore.activeWorkspace;
  if (!ws) return false;
  const pane = ws.panes.find((p) => p.active_tab_id === tabId);
  return (!!pane && pane.id === ws.active_pane_id) || hiveView.tabColumnOpen(tabId);
}

/**
 * tabId → session, reactive PER TAB: a reader of one tab (`getState(tabId)`, the tab dot, a
 * workspace's rollup) re-runs only when that tab's entry changes. It used to be a plain Map
 * replaced wholesale on every change, which re-ran every reader of every tab's state on every
 * hook event — two per tool call — and in a window of ~360 tabs that was most of the main
 * thread while a few agents worked (2026-11-05).
 *
 * A bare SvelteMap only gets that for tabs that HAVE a session. Looking up a tab with none
 * subscribes to the map's version, which moves whenever any tab gains or loses a session (and,
 * in Svelte's SvelteMap, on most updates too), so every shell tab's reader re-ran whenever any
 * agent started, resumed or ended. So every tab of this window holds a key — `null` until it
 * has a session, and `null` again after — and a lookup always lands on its own key. `seed`
 * keeps the keys in step with the window's tabs; a tab not (yet) seeded still reads correctly,
 * through the version. Everything outside this class sees an ordinary map of live sessions.
 */
class SessionTable {
  #map = new SvelteMap<string, AgentTabSession | null>();

  get(tabId: string): AgentTabSession | undefined {
    return this.#map.get(tabId) ?? undefined;
  }

  has(tabId: string): boolean {
    return this.#map.get(tabId) != null;
  }

  set(tabId: string, session: AgentTabSession) {
    this.#map.set(tabId, session);
  }

  /** Ends a tab's session but keeps its key, so its readers stay subscribed to it alone. */
  delete(tabId: string) {
    if (this.#map.get(tabId) != null) this.#map.set(tabId, null);
  }

  get size(): number {
    let n = 0;
    for (const v of this.#map.values()) if (v) n++;
    return n;
  }

  *[Symbol.iterator](): IterableIterator<[string, AgentTabSession]> {
    for (const [k, v] of this.#map) if (v) yield [k, v];
  }

  /** Hold a key for each of `tabIds`, and drop the empty keys of tabs no longer listed. A
   *  live session is never dropped here: hook events reach every window, so the table also
   *  carries other windows' agents, which removeSession ends. Call untracked. */
  seed(tabIds: ReadonlySet<string>) {
    for (const id of tabIds) if (!this.#map.has(id)) this.#map.set(id, null);
    const gone = [...this.#map].filter(([id, v]) => v === null && !tabIds.has(id)).map(([id]) => id);
    for (const id of gone) this.#map.delete(id);
  }
}

function createAgentStateStore() {
  const sessions = new SessionTable();
  // Seeded per tab alongside `sessions` so reading `getRemoteAccountError(tabId)` in
  // TerminalTabs subscribes only to its own key, never the whole map.
  const remoteAccountErrors = new SvelteMap<string, RemoteAccountError | null>();
  let stopSeeding: (() => void) | null = null;
  const unlisteners: (() => void)[] = [];
  // tabId → timeout handle for stale tool detection
  /** How long a compaction may run with no event before the tab is presumed back at its
   *  prompt. Observed compactions take ~60s; this is the failed/cancelled case, not a budget. */
  const COMPACT_STALE_MS = 5 * 60_000;
  const staleTimers = new Map<string, ReturnType<typeof setTimeout>>();
  // Plain (non-reactive) facts for the Overlord's takeover check (docs/overlord.md §7):
  // is a keystroke ANSWERING a permission dialog, or the human taking the tab over?
  // The hook-derived `state` marks neither end of a Claude dialog — it turns 'permission'
  // 6s after the dialog opens (the Notification), and a denial fires no hook to clear it.
  // `asks`: tab → the agents whose PermissionRequests opened dialogs, one entry per ask —
  //   dialogs STACK (claude_code/gate.rs), so answering the top one can reveal another.
  //   An entry leaves only when its OWN agent's call ends: another agent's PostToolUse in
  //   the first 6s carries `gate_held: false` like any other.
  // `answers`: answer keys pressed against those asks. Dialogs still on screen =
  //   asks − answers. A call that ends consumes one answer (it was probably the one
  //   answered); a denial ends no call, so its answer stays counted until the turn ends.
  // `answered`: every dialog has been answered from the keyboard. Keys after it are the
  //   human's again even while `state` still reads 'permission' — the approved tool is
  //   still running, or a denial left the state stale.
  const asks = new Map<string, string[]>();
  const answers = new Map<string, number>();
  const answered = new Set<string>();
  // Whether the MAIN agent's turn is open: a prompt submitted and no Stop since. `state` can't
  // say — a background subagent's tool calls (a review it launched) set the tab 'active' after
  // the parent's turn has ended. Absent: never seen a prompt or a Stop this run.
  const mainTurnOpen = new Map<string, boolean>();
  // When the main turn last closed (Stop, or a manual compaction finishing): a turn queued behind
  // it starts a few ms later, and its UserPromptSubmit reaches us later still.
  const mainTurnClosedAt = new Map<string, number>();
  // A compaction holds the turn open while it runs; this is whether a turn was open before it
  // (mid-turn auto-compaction stays open; manual `/compact` and idle auto-compaction send no
  // Stop after SessionStart(compact), so they return to idle). `readBeforeCompact` preserves an
  // unread idle dot across an idle compaction so a completed turn isn't silently marked read.
  const openBeforeCompact = new Map<string, boolean>();
  const readBeforeCompact = new Map<string, boolean>();
  function closeMainTurn(tabId: string) {
    mainTurnOpen.set(tabId, false);
    mainTurnClosedAt.set(tabId, Date.now());
  }

  function pendingAsks(tabId: string): number {
    return (asks.get(tabId)?.length ?? 0) - (answers.get(tabId) ?? 0);
  }

  function clearAsks(tabId: string) {
    asks.delete(tabId);
    answers.delete(tabId);
  }

  /** Mark a tab's idle result as read. Shared by the public markRead() and the
   *  session-start handler, which must not leave a fresh start looking like an unseen result. */
  function markReadInternal(tabId: string) {
    const s = sessions.get(tabId);
    if (!s || s.state !== 'idle' || s.read) return;
    sessions.set(tabId, { ...s, read: true });
  }

  // Lifecycle subscribers notified synchronously AFTER `sessions` (and runtime/cwd) are updated.
  // Used by agentMesh and agentBridge so `delivery.ready` stays in lockstep with live sessions
  // across `mcp_init` (resumed agy/codex that never fire `SessionStart` hooks), reload `backfill`,
  // and stale-filtered `removeSession` (a stale `SessionEnd` never marks a newer session dormant).
  const sessionLiveListeners = new Set<(tabId: string) => void>();
  const sessionEndedListeners = new Set<(tabId: string) => void>();
  function notifySessionLive(tabId: string) {
    for (const fn of sessionLiveListeners) {
      try { fn(tabId); } catch (e) { logWarn(`Agent state: onSessionLive listener error: ${e}`); }
    }
  }
  function notifySessionEnded(tabId: string) {
    for (const fn of sessionEndedListeners) {
      try { fn(tabId); } catch (e) { logWarn(`Agent state: onSessionEnded listener error: ${e}`); }
    }
  }

  function setState(tabId: string, sessionId: string, state: AgentState, toolName?: string, toolDetail?: string, runtime: AgentRuntime = 'claude', activity = true, freshStart = false, notify = true) {
    noteEvent(tabId);
    const current = sessions.get(tabId);
    const wasLive = !!current;
    // `freshStart` (a SessionStart) never short-circuits: a relaunch that resumes the SAME
    // session id over a stale idle entry (its SessionEnd never arrived) is still a new start.
    // A stale-cleared tool never short-circuits: the real PostToolUse that follows reads the same
    // and must still drop `staleTool`.
    if (!freshStart && !current?.staleTool && current?.sessionId === sessionId && current?.state === state && current?.toolName === toolName) return;
    // Entering idle fresh = unread; staying idle preserves whatever read flag we had.
    const read = state === 'idle' ? (current?.state === 'idle' ? current.read : false) : undefined;
    const updatedAt = activity ? Date.now() : (current?.updatedAt ?? 0);
    // A new session (start, /clear) is a fresh stretch of idle even when the old one was idle.
    const sameIdleStretch = !freshStart && state === 'idle' && current?.state === 'idle' && current.sessionId === sessionId;
    const idleSince = state !== 'idle' ? undefined : sameIdleStretch ? current?.idleSince : Date.now();
    // Only SessionStart / UserPromptSubmit report the folder; every later state change of the same session keeps it.
    const cwd = current?.sessionId === sessionId ? current.cwd : undefined;
    const cwdFromHook = current?.sessionId === sessionId ? current.cwdFromHook : undefined;
    sessions.set(tabId, { runtime, sessionId, state, toolName, toolDetail, read, updatedAt, idleSince, cwd, cwdFromHook });

    // Propagate permission state to activityStore tab state so workspace sidebar shows alert.
    // Clear alert when leaving permission state (but only if we set it).
    if (state === 'permission') {
      // A dialog newly on screen — Codex's, or a Claude one whose PermissionRequest we missed.
      if (current?.state !== 'permission') answered.delete(tabId);
      activityStore.setTabState(tabId, 'alert');
    } else if (current?.state === 'permission') {
      activityStore.clearTabState(tabId);
    }

    // Manage stale tool timer
    clearStaleTimer(tabId);
    if (toolName) {
      staleTimers.set(tabId, setTimeout(() => {
        const s = sessions.get(tabId);
        if (s?.toolName === toolName) {
          setState(tabId, sessionId, state, undefined, undefined, s.runtime);
          // setState writes a fresh record, so any later event drops this again.
          const after = sessions.get(tabId);
          if (after) {
            sessions.set(tabId, { ...after, staleTool: toolName, staleToolDetail: toolDetail });
          }
          setVariable(tabId, 'claudeAction', '');
        }
      }, getDescriptor(runtime).toolStaleTimeoutMs));
    }

    if (notify && (!wasLive || freshStart)) {
      notifySessionLive(tabId);
    }
  }

  function clearStaleTimer(tabId: string) {
    const timer = staleTimers.get(tabId);
    if (timer) {
      clearTimeout(timer);
      staleTimers.delete(tabId);
    }
  }

  // Reload backfill. The page learns about agents only from hook events, so after it reloads (a
  // WebKit crash, a window reload) every agent sitting idle at its prompt read as offline: the
  // mesh drew it grey and opened its readiness dialog over agents that were all still running.
  // So each tab is asked of Rust once — the sessions it still tracks — and seeded from that.
  // Any event the tab's agent sends after the request went out wins, a SessionEnd included:
  // `tabEventAt` records the event sequence number each tab last heard.
  let listening = false;
  const backfillAsked = new Set<string>();
  let eventSeq = 0;
  const tabEventAt = new Map<string, number>();
  function noteEvent(tabId: string) {
    tabEventAt.set(tabId, ++eventSeq);
  }
  function backfill(ids: ReadonlySet<string>) {
    if (!listening) return;
    const ask = [...ids].filter((id) => !backfillAsked.has(id) && !sessions.get(id));
    if (!ask.length) return;
    for (const id of ask) backfillAsked.add(id);
    const askedAt = eventSeq;
    commands.getLiveAgentSessions(ask).then((live) => {
      let seeded = 0;
      for (const s of live) {
        if ((tabEventAt.get(s.tab_id) ?? 0) > askedAt || sessions.get(s.tab_id)) continue;
        seeded++;
        // A working agent is active now; an idle one did nothing new (as at SessionStart).
        setState(s.tab_id, s.session_id, s.state, s.tool_name ?? undefined, s.tool_detail ?? undefined, s.runtime, s.state !== 'idle', false, false);
        const cur = sessions.get(s.tab_id);
        if (cur && s.cwd && !cur.cwd) sessions.set(s.tab_id, { ...cur, cwd: s.cwd });
        // Coming back after a reload is not a result the human missed (as at SessionStart).
        if (s.state === 'idle') markReadInternal(s.tab_id);
        workspacesStore.setTabRuntimeLocal(s.tab_id, s.runtime);
        notifySessionLive(s.tab_id);
      }
      logInfo(`Agent state: reload backfill — Rust tracks ${live.length} of ${ask.length} asked tab(s), seeded ${seeded}`);
    }).catch((e) => {
      // Ask again on the next tab change rather than never.
      for (const id of ask) backfillAsked.delete(id);
      logWarn(`Agent state: reload backfill failed: ${e}`);
    });
  }

  function removeSession(tabId: string, expectedSessionId?: string): boolean {
    noteEvent(tabId);
    const was = sessions.get(tabId);
    if (!was) return false;
    // A synthetic/stale SessionEnd may name a session already superseded in this
    // tab (e.g. Codex exited and auto-resume started a NEW session before the
    // dormancy reaper's end for the OLD one landed). Only clear when the end
    // refers to the session we're currently showing.
    if (expectedSessionId && was.sessionId !== expectedSessionId) return false;
    clearStaleTimer(tabId);
    clearAsks(tabId);
    answered.delete(tabId);
    mainTurnOpen.delete(tabId);
    mainTurnClosedAt.delete(tabId);
    openBeforeCompact.delete(tabId);
    readBeforeCompact.delete(tabId);
    sessions.delete(tabId);
    // Clean up tab state if session ended while in permission state
    if (was.state === 'permission') {
      activityStore.clearTabState(tabId);
    }
    notifySessionEnded(tabId);
    return true;
  }

  /** Bucket every in-scope Claude session by state. Idle is split into
   *  unread/read. Shared by the dominant-state rollup and the per-category
   *  footer breakdown so the priority/bucketing logic lives in one place. */
  function computeBreakdown(scope?: ReadonlySet<string>): { permission: string[]; active: string[]; idleUnread: string[]; idleRead: string[] } {
    const permission: string[] = [], active: string[] = [];
    const idleUnread: string[] = [], idleRead: string[] = [];
    for (const [tabId, s] of sessions) {
      if (scope && !scope.has(tabId)) continue;
      if (s.state === 'permission') permission.push(tabId);
      else if (s.state === 'active') active.push(tabId);
      else if (s.state === 'idle') (s.read ? idleRead : idleUnread).push(tabId);
    }
    return { permission, active, idleUnread, idleRead };
  }

  return {
    /** Diagnostic snapshot for getDiagnostics. */
    getInternalSizes() {
      return {
        sessions: sessions.size,
        stale_timers: staleTimers.size,
        unlisteners: unlisteners.length,
      };
    },

    /** Get Claude state for a tab, if a Claude session is active there. */
    getState(tabId: string): AgentTabSession | undefined {
      return sessions.get(tabId);
    },

    /** §6.1: remote account error for this tab, if delivery failed or remote SessionStart saw
     *  the injected token missing/shadowed. */
    getRemoteAccountError(tabId: string): RemoteAccountError | undefined {
      return remoteAccountErrors.get(tabId) ?? undefined;
    },

    /** Clear any remote account error badge on `tabId` (e.g. when SSH exits to local shell). */
    clearRemoteAccountError(tabId: string) {
      if (remoteAccountErrors.get(tabId) != null) remoteAccountErrors.set(tabId, null);
    },

    /** The tab reads 'active' only because of a background subagent: the main agent's own turn
     *  has ended (Stop since its last prompt). False when unknown. */
    onlySubagentsActive(tabId: string): boolean {
      return sessions.get(tabId)?.state === 'active' && mainTurnOpen.get(tabId) === false;
    },

    /** ms epoch the main agent's turn last closed, if seen and still closed. */
    mainTurnClosedAt(tabId: string): number | undefined {
      return mainTurnOpen.get(tabId) === false ? mainTurnClosedAt.get(tabId) : undefined;
    },

    /** Is this keystroke answering a permission dialog (rather than the human taking the
     *  conversation over)? Called for every human keystroke.
     *
     *  Navigating the dialog (arrows and other escape sequences, Tab) leaves it open. A bare
     *  Esc denies — §7 treats a denial as the human redirecting, so it is NOT answering.
     *  Every other key answers the dialog on top: Enter, Claude's digits, Codex's y/a/n.
     *  Runtime-agnostic on purpose; the price is that feedback typed into the dialog
     *  (Tab, then text) counts as takeover from its second character. */
    classifyKeystroke(tabId: string, data: string): boolean {
      const byAsk = pendingAsks(tabId) > 0;
      const byState = sessions.get(tabId)?.state === 'permission' && !answered.has(tabId);
      if (!byAsk && !byState) return false;
      if (data === '\t' || (data.length > 1 && data.startsWith('\x1b'))) return true;
      if (byAsk) answers.set(tabId, (answers.get(tabId) ?? 0) + 1);
      if (pendingAsks(tabId) <= 0) answered.add(tabId);
      return data !== '\x1b';
    },

    /** Check if any tab in the list has a Claude session needing attention. */
    hasAttention(tabIds: string[]): boolean {
      for (const id of tabIds) {
        const s = sessions.get(id);
        if (s?.state === 'permission') return true;
      }
      return false;
    },

    /** Clear Claude session for a tab (e.g. when shell prompt is detected). */
    clearSession(tabId: string) {
      removeSession(tabId);
      setVariable(tabId, 'claudeAction', '');
    },

    /** Check if any tab in the list has an active Claude session. */
    hasActive(tabIds: string[]): boolean {
      for (const id of tabIds) {
        if (sessions.has(id)) return true;
      }
      return false;
    },

    /** Highest-priority Claude state across the given tabs, or null.
     *  Priority: permission > active > idle. Lets the workspace sidebar
     *  mirror the per-tab indicators (blue = working, green = done). Idle is
     *  split into unread/read: an unread "done" outranks a read one, so the
     *  workspace dot stays filled until every finished agent has been seen. */
    getWorkspaceClaudeState(tabIds: string[]): WorkspaceAgentState | null {
      let hasActiveTab = false;
      let hasIdleUnread = false;
      let hasIdleRead = false;
      for (const id of tabIds) {
        const s = sessions.get(id);
        if (!s) continue;
        if (s.state === 'permission') return 'permission';
        if (s.state === 'active') hasActiveTab = true;
        else if (s.state === 'idle') {
          if (s.read) hasIdleRead = true;
          else hasIdleUnread = true;
        }
      }
      if (hasActiveTab) return 'active';
      if (hasIdleUnread) return 'idle-unread';
      if (hasIdleRead) return 'idle-read';
      return null;
    },

    /** Highest-priority rollup across Claude sessions, optionally scoped to a set
     *  of tab IDs. Returns the dominant state, the ordered list of every tab in
     *  that state (so the footer dot can cycle through them on repeated clicks),
     *  and how many agents are in that state. `tabId` is the first/representative
     *  tab. Priority: permission > active > idle-unread > idle-read. Returns null
     *  when no matching Claude sessions exist. Powers the always-visible "global
     *  agent" dot in the sidebar footer.
     *
     *  Hook events broadcast to every window (`app_handle.emit`), so each window's
     *  session map holds agents from ALL windows. Pass `scope` — the current
     *  window's tab IDs — to keep the footer dot window-scoped and independent;
     *  without it the dot would count foreign-window agents and clicks couldn't
     *  navigate to them (`navigateToTab` only searches this window's workspaces). */
    getGlobalClaudeState(scope?: ReadonlySet<string>): { state: WorkspaceAgentState; tabId: string; tabIds: string[]; count: number } | null {
      const { permission, active, idleUnread, idleRead } = computeBreakdown(scope);
      if (permission.length) return { state: 'permission', tabId: permission[0], tabIds: permission, count: permission.length };
      if (active.length) return { state: 'active', tabId: active[0], tabIds: active, count: active.length };
      if (idleUnread.length) return { state: 'idle-unread', tabId: idleUnread[0], tabIds: idleUnread, count: idleUnread.length };
      if (idleRead.length) return { state: 'idle-read', tabId: idleRead[0], tabIds: idleRead, count: idleRead.length };
      return null;
    },

    /** Per-state breakdown of Claude sessions in scope — every category at once,
     *  unlike getGlobalClaudeState which collapses to the single dominant state.
     *  Lets the sidebar footer show independent working / waiting / finished dots.
     *  Each bucket is the ordered list of tab IDs in that state. See
     *  getGlobalClaudeState for why `scope` matters (cross-window broadcast). */
    getClaudeStateBreakdown(scope?: ReadonlySet<string>): { permission: string[]; active: string[]; idleUnread: string[]; idleRead: string[] } {
      return computeBreakdown(scope);
    },

    /** Subscribe to a tab becoming live in this store (SessionStart / mcp_init / reload backfill /
     *  first hook). Fires synchronously AFTER `sessions` and `tab.runtime` are updated. */
    onSessionLive(fn: (tabId: string) => void): () => void {
      sessionLiveListeners.add(fn);
      return () => { sessionLiveListeners.delete(fn); };
    },

    /** Subscribe to a tab's active session actually ending (after stale session_id filtering). */
    onSessionEnded(fn: (tabId: string) => void): () => void {
      sessionEndedListeners.add(fn);
      return () => { sessionEndedListeners.delete(fn); };
    },

    /** Mark a finished (idle) Claude result as read — called when the user
     *  views the tab. No-op unless the tab is currently idle and still unread. */
    markRead(tabId: string) {
      markReadInternal(tabId);
    },

    async init() {
      // One key per tab of this window (see SessionTable). Reads only the tab ids, so it
      // re-runs when tabs are added, removed or moved — never on an agent's own events.
      stopSeeding ??= $effect.root(() => {
        $effect(() => {
          const ids = new Set<string>();
          for (const ws of workspacesStore.workspaces)
            for (const pane of ws.panes)
              for (const tab of pane.tabs) ids.add(tab.id);
          untrack(() => {
            sessions.seed(ids);
            for (const id of ids) if (!remoteAccountErrors.has(id)) remoteAccountErrors.set(id, null);
            const goneErr = [...remoteAccountErrors.keys()].filter((id) => !ids.has(id));
            for (const id of goneErr) remoteAccountErrors.delete(id);
            backfill(ids);
          });
        });
      });

      const u1 = await listen<{ session_id: string; tab_id: string; source?: string; runtime?: string; cwd?: unknown; active?: boolean }>('agent-hook-session-start', (e) => {
        const { session_id, tab_id, source, cwd, active } = e.payload;
        if (!tab_id) return;
        const runtime = runtimeOf(e.payload);
        const wasLive = !!sessions.get(tab_id);
        // A session that has just STARTED is up and waiting for input — idle, not active.
        // Compaction (`source === 'compact'`) fires either mid-turn (auto-compaction while active)
        // or at an idle prompt (manual `/compact`, Overlord checkpoint, or Claude's idle
        // auto-compaction). Only a mid-turn compaction continues working afterwards; an idle
        // compaction sends no Stop hook, so setting 'active' there stranded the tab dot and
        // Overlord in busy until the next prompt. Mirrors `session_start_state` in server.rs.
        let started: AgentState;
        let preserveUnread = false;
        if (source === 'compact') {
          const cur = sessions.get(tab_id);
          const was = openBeforeCompact.get(tab_id);
          const wasRead = readBeforeCompact.get(tab_id);
          openBeforeCompact.delete(tab_id);
          readBeforeCompact.delete(tab_id);
          // Always drop PreCompact's COMPACT_STALE_MS timer even if `setState` short-circuits
          // (e.g. staying 'active' after a mid-turn compaction).
          clearStaleTimer(tab_id);
          const stillOpen = was !== undefined ? was : (active === true);
          started = stillOpen ? 'active' : 'idle';
          // Preserve unread when PreCompact recorded it, or when PreCompact was missed / a
          // duplicate SessionStart(compact) arrives while the tab is already idle+unread.
          const priorUnread = wasRead !== undefined
            ? wasRead === false
            : (cur?.state === 'idle' && cur.read === false);
          preserveUnread = !stillOpen && priorUnread;
          if (stillOpen) mainTurnOpen.set(tab_id, true);
          else closeMainTurn(tab_id);
        } else {
          openBeforeCompact.delete(tab_id);
          readBeforeCompact.delete(tab_id);
          // Auto-registration on `Stop`/`StopFailure` passes `source === 'resume'` + `active === true`
          // so the immediately following `agent-hook-stop` transitions active → idle (unread).
          started = source === 'resume' && active === true ? 'active' : 'idle';
          mainTurnOpen.set(tab_id, started === 'active');
        }
        // Only a mid-turn compaction is activity; a start, resume, or idle compaction is not
        // (see `updatedAt`). `freshStart` is false on idle compaction so an already-idle tab keeps
        // its stretch, while an active→idle return clears the temporary compaction state.
        setState(tab_id, session_id, started, undefined, undefined, runtime, started === 'active', started === 'idle' && source !== 'compact', false);
        // Keep the folder the hook reported (the field is the runtime's, so check its type).
        if (typeof cwd === 'string' && cwd) {
          const s = sessions.get(tab_id);
          const fromHook = source !== 'mcp_init';
          if (s && (s.cwd !== cwd || s.cwdFromHook !== fromHook)) {
            sessions.set(tab_id, { ...s, cwd, cwdFromHook: fromHook });
          }
        }
        // ...and mark that idle READ: "idle + unread" is the finished-something-you-have-not-
        // seen signal that fills the tab dot and drives the workspace all-done indicator.
        // Coming up at startup (or finishing an idle compaction on an already-read tab) is not a
        // new result the human missed; preserve unread if an idle tab already held one.
        if (started === 'idle' && !preserveUnread) markReadInternal(tab_id);
        // Tag the tab's runtime live so getTabRuntime (bridge adapter, resume) is right
        // even when the agent never calls initSession (e.g. Codex via the hook path).
        workspacesStore.setTabRuntimeLocal(tab_id, runtime);
        if (!wasLive || started === 'idle') {
          notifySessionLive(tab_id);
        }
        logInfo(`Claude state: session ${session_id.slice(0, 8)} started (${source ?? 'unknown'}) → tab ${tab_id.slice(0, 8)} = ${started}`);
      });
      unlisteners.push(u1);

      const u2 = await listen<{ session_id: string; tab_id: string | null }>('agent-hook-session-end', (e) => {
        const { session_id, tab_id } = e.payload;
        if (!tab_id) return;
        if (!removeSession(tab_id, session_id)) return;
        setVariable(tab_id, 'claudeAction', '');
        logInfo(`Claude state: session ended → tab ${tab_id.slice(0, 8)} removed`);
      });
      unlisteners.push(u2);

      const u3 = await listen<{ session_id: string; tab_id: string | null; runtime?: string; gate_held?: boolean; error?: string | null }>('agent-hook-stop', (e) => {
        const { session_id, tab_id, gate_held, error: failure } = e.payload;
        if (!tab_id) return;
        openBeforeCompact.delete(tab_id);
        readBeforeCompact.delete(tab_id);
        closeMainTurn(tab_id);
        // A background subagent's permission prompt outlives the parent's turn ending
        // (claude_code/gate.rs). Rust keeps the tab in permission; so does this mirror.
        if (!gate_held) {
          clearAsks(tab_id);
          setState(tab_id, session_id, 'idle', undefined, undefined, runtimeOf(e.payload));
          // setState writes a fresh record, so the next state change drops it again.
          const after = sessions.get(tab_id);
          if (after && (after.failure ?? null) !== (failure ?? null)) {
            sessions.set(tab_id, { ...after, failure: failure ?? undefined });
          }
        }
        setVariable(tab_id, 'claudeAction', '');
      });
      unlisteners.push(u3);

      const u4 = await listen<{ session_id: string; tab_id: string | null; runtime?: string; cwd?: unknown }>('agent-hook-user-prompt', (e) => {
        const { session_id, tab_id, cwd } = e.payload;
        if (!tab_id) return;
        openBeforeCompact.delete(tab_id);
        readBeforeCompact.delete(tab_id);
        mainTurnOpen.set(tab_id, true);
        clearAsks(tab_id);
        // Clear tool state — new prompt means previous operation ended (possibly interrupted)
        setState(tab_id, session_id, 'active', undefined, undefined, runtimeOf(e.payload));
        if (typeof cwd === 'string' && cwd) {
          const s = sessions.get(tab_id);
          if (s && (s.cwd !== cwd || !s.cwdFromHook)) {
            sessions.set(tab_id, { ...s, cwd, cwdFromHook: true });
          }
        }
        setVariable(tab_id, 'claudeAction', '');
      });
      unlisteners.push(u4);

      const u5 = await listen<{ session_id: string; tab_id: string | null; notification_type: string; runtime?: string }>('agent-hook-notification', (e) => {
        const { session_id, tab_id, notification_type } = e.payload;
        if (!tab_id) return;
        const runtime = runtimeOf(e.payload);
        if (notification_type === 'permission_prompt') {
          setState(tab_id, session_id, 'permission', undefined, undefined, runtime);
          dispatch(getDescriptor(runtime).displayName, 'Needs permission approval', 'info', { tabId: tab_id, kind: 'permission' });
        } else if (notification_type === 'idle_prompt') {
          openBeforeCompact.delete(tab_id);
          readBeforeCompact.delete(tab_id);
          closeMainTurn(tab_id);
          setState(tab_id, session_id, 'idle', undefined, undefined, runtime);
          // Notification disabled — the Stop hook already notifies when Claude finishes,
          // and this fires at awkward moments (e.g. between tool calls). Re-enable if we
          // find a case where idle_prompt provides value beyond what Stop covers.
          // dispatch(getDescriptor(runtime).displayName, 'Waiting for input', 'info', { tabId: tab_id });
        }
      });
      unlisteners.push(u5);

      // initSession sets the runtime's session-id variable and configures auto-resume.
      const u6 = await listen<{ tab_id: string; session_id: string; runtime?: string }>('agent-init-session', (e) => {
        const { tab_id, session_id } = e.payload;
        if (!tab_id) return;
        const runtime = runtimeOf(e.payload);
        // Update the tab's runtime live (backend already persists it) so getResumeCommand
        // and getTabRuntime resolve correctly even when `session_id` is empty (e.g. Codex
        // with hooks disabled).
        if (e.payload.runtime) {
          workspacesStore.setTabRuntimeLocal(tab_id, runtime);
        }
        if (!session_id) return;
        // Set the runtime's own session-id variable (claudeSessionId / codexSessionId /
        // geminiSessionId) so its resume command (e.g. `codex resume %codexSessionId`)
        // interpolates. The backend supplies this id from the SessionStart hook for
        // runtimes (Codex) that don't pass sessionId to initSession.
        setVariable(tab_id, sessionIdVar(runtime), session_id);

        // Respect the per-runtime auto-resume preference (Claude on by default, Codex
        // opt-in). The session-id variable above is still set regardless — useful for
        // triggers and manual resume.
        if (!autoResumeEnabledFor(runtime)) {
          logInfo(`Agent init: ${runtime} auto-resume off by pref for tab ${tab_id.slice(0, 8)}`);
          return;
        }

        // Skip auto-resume setup if the tab has a pinned auto-resume — don't overwrite user's config
        const instance = terminalsStore.get(tab_id);
        if (instance) {
          const ws = workspacesStore.workspaces.find(w => w.id === instance.workspaceId);
          const pane = ws?.panes.find(p => p.id === instance.paneId);
          const tab = pane?.tabs.find(t => t.id === tab_id);
          if (tab?.auto_resume_pinned) {
            logInfo(`Agent init: tab ${tab_id.slice(0, 8)} has pinned auto-resume, skipping`);
            return;
          }
        }

        handleEnableAutoResume(tab_id, resumeCommandFor(runtime));
        logInfo(`Agent init: set ${sessionIdVar(runtime)} for tab ${tab_id.slice(0, 8)} = ${session_id.slice(0, 8)}`);
      });
      unlisteners.push(u6);

      // PreToolUse: track which tool Claude is about to use + set %claudeAction variable
      const u7 = await listen<{ session_id: string; tab_id: string | null; tool_name: string; tool_input: Record<string, unknown> | null; runtime?: string; approvals_open?: number; gate_held?: boolean }>('agent-hook-pre-tool-use', (e) => {
        const { session_id, tab_id, tool_name, tool_input, approvals_open, gate_held } = e.payload;
        if (!tab_id) return;
        const runtime = runtimeOf(e.payload);
        const action = buildActionString(runtime, tool_name, tool_input);
        const detail = getDescriptor(runtime).summarizeTool(tool_name, tool_input);
        // A tool STARTING does not unblock a session whose other tool is still gated: Codex
        // runs tools in parallel, so this can land between a PermissionRequest and its
        // PostToolUse. Going 'active' here cleared the sidebar alert and dropped the workspace
        // rollup out of 'permission' while the TUI was still blocking and maiLink still showed
        // the card. Rust makes the same call; this mirror has to agree
        // (docs/codex-integration-review.md C7).
        const held = approvals_open ? sessions.get(tab_id)?.state : undefined;
        // Claude: a prompt held by some OTHER agent's call. Neither the state nor the tool it
        // names may move — the tool fields are what the approval describes (claude_code/gate.rs).
        if (!gate_held) {
          setState(tab_id, session_id, held ?? 'active', tool_name, detail, runtime);
          setVariable(tab_id, 'claudeAction', action);
        }
        // AskUserQuestion is the agent's native "ask the human" tool — the single canonical
        // "needs you" signal (alongside permission prompts). When it fires on a tab you're not
        // looking at (e.g. a background mesh agent), surface a toast + deep-link so it isn't
        // missed. Agents must NOT also print the question or write a note (no double-messaging).
        if ((tool_name === 'AskUserQuestion' || tool_name === 'ask_question') && !isTabVisible(tab_id)) {
          dispatch(getDescriptor(runtime).displayName, 'Needs your input', 'info', { tabId: tab_id, kind: 'question' });
        }
      });
      unlisteners.push(u7);

      // PostToolUse: tool finished, clear tool info (still active/thinking)
      const u8 = await listen<{ session_id: string; tab_id: string | null; tool_name: string; runtime?: string; agent?: string; approvals_open?: number; gate_held?: boolean }>('agent-hook-post-tool-use', (e) => {
        const { session_id, tab_id, approvals_open, gate_held } = e.payload;
        if (!tab_id) return;
        // Only the asking agent's own call ending closes its dialog (see `asks`).
        const pending = asks.get(tab_id);
        const i = pending?.lastIndexOf(e.payload.agent ?? '') ?? -1;
        if (pending && i >= 0) {
          pending.splice(i, 1);
          const n = answers.get(tab_id) ?? 0;
          if (n > 0) answers.set(tab_id, n - 1);
        }
        // Claude: this call ended but the prompt is held by another. Leave it exactly as it is.
        if (gate_held) return;
        // A tool finishing does NOT mean the tab is unblocked: Codex runs tools in parallel, so
        // another call can still be waiting on an approval. Rust keeps the session in
        // WaitingPermission until nothing is outstanding, and this mirror has to agree — it used
        // to go active regardless, which is how the desktop and the phone could disagree about
        // whether a tab was gated (docs/codex-integration-review.md C7). The tool fields are
        // cleared either way, exactly as Rust clears them.
        const held = approvals_open ? sessions.get(tab_id)?.state : undefined;
        setState(tab_id, session_id, held ?? 'active', undefined, undefined, runtimeOf(e.payload));
        setVariable(tab_id, 'claudeAction', '');
      });
      unlisteners.push(u8);

      // Interrupt (Codex): the human pressed Esc. The turn is cancelled, so the tool gate, the
      // tool in flight and any open ask are all gone. Not a Stop — nothing completed, and the
      // human is by definition looking at this tab, so it must not become an unread result.
      const u10 = await listen<{ session_id: string; tab_id: string | null; runtime?: string }>('agent-hook-interrupt', (e) => {
        const { session_id, tab_id } = e.payload;
        if (!tab_id) return;
        openBeforeCompact.delete(tab_id);
        readBeforeCompact.delete(tab_id);
        closeMainTurn(tab_id);
        clearAsks(tab_id);
        setState(tab_id, session_id, 'idle', undefined, undefined, runtimeOf(e.payload));
        markReadInternal(tab_id);
        setVariable(tab_id, 'claudeAction', '');
      });
      unlisteners.push(u10);

      // Claude's PermissionRequest: a dialog is opening. Deliberately NOT a state change —
      // see `asks`.
      const u11 = await listen<{ session_id: string; tab_id: string | null; agent?: string }>('agent-hook-permission-asked', (e) => {
        const { tab_id } = e.payload;
        if (!tab_id) return;
        // An agent's newest ask supersedes its earlier one (gate.rs `call_asked`), so it
        // holds one entry at most. A blocked agent can't ask again, so the earlier dialog
        // was answered — a denial, which ended no call — and takes its answer with it.
        const agent = e.payload.agent ?? '';
        const prev = asks.get(tab_id) ?? [];
        const list = prev.filter((a) => a !== agent);
        const n = answers.get(tab_id) ?? 0;
        if (list.length < prev.length && n > 0) answers.set(tab_id, n - 1);
        list.push(agent);
        asks.set(tab_id, list);
        answered.delete(tab_id);
      });
      unlisteners.push(u11);

      // PreCompact: context compaction starting. The agent is working from here — a manual
      // `/compact` fires no UserPromptSubmit, so without this the tab read `idle` for the whole
      // compaction (~60s observed) and anything gated on idle typed into it: Overlord's
      // driveTab, once a slash send stopped holding the tab's outstanding slot. When compaction
      // ends, SessionStart(compact) (Claude) or PostCompact (Codex) restores the pre-compaction
      // state (`active` if mid-turn, `idle` if it started from an idle prompt).
      const u9 = await listen<{ session_id: string; tab_id: string | null; trigger: string; runtime?: string; event?: string }>('agent-hook-pre-compact', (e) => {
        const { session_id, tab_id, trigger, event } = e.payload;
        if (!tab_id) return;
        const runtime = runtimeOf(e.payload);
        if (event === 'PreCompact') {
          // The compaction is the agent's turn as far as anything typed is concerned.
          // Manual `/compact` always starts from an idle prompt; auto-compaction may be mid-turn
          // or idle. Preserve whether an idle tab already had an unread result.
          const cur = sessions.get(tab_id);
          const wasOpen = trigger === 'manual'
            ? false
            : cur?.state === 'idle'
              ? false
              : (mainTurnOpen.get(tab_id) ?? (cur?.state === 'active'));
          openBeforeCompact.set(tab_id, wasOpen);
          readBeforeCompact.set(tab_id, cur?.state === 'idle' ? (cur.read ?? true) : true);
          mainTurnOpen.set(tab_id, true);
          setState(tab_id, session_id, 'active', undefined, undefined, runtime, wasOpen);
          // A compaction that fails or is cancelled with Esc sends nothing after it — no
          // SessionStart(compact), and Claude has no Interrupt hook — so without an expiry the
          // tab read busy until its next prompt, and Overlord refused it (`agent_busy`) and
          // skipped every idle-guarded rule on it. Parked in the stale-timer slot on purpose:
          // ANY later state change clears that slot, so this fires only if nothing followed.
          staleTimers.set(tab_id, setTimeout(() => {
            staleTimers.delete(tab_id);
            const s = sessions.get(tab_id);
            if (s?.sessionId === session_id && s.state === 'active' && !s.toolName) {
              const wasRead = readBeforeCompact.get(tab_id);
              openBeforeCompact.delete(tab_id);
              readBeforeCompact.delete(tab_id);
              closeMainTurn(tab_id);
              setState(tab_id, session_id, 'idle', undefined, undefined, runtime, false);
              if (wasRead !== false) markReadInternal(tab_id);
            }
          }, COMPACT_STALE_MS));
        } else if (event === 'PostCompact') {
          // Codex ends compaction with PostCompact (no SessionStart(compact)). Clear the
          // temporary compaction busy state immediately when compaction started from idle.
          const was = openBeforeCompact.get(tab_id);
          const wasRead = readBeforeCompact.get(tab_id);
          openBeforeCompact.delete(tab_id);
          readBeforeCompact.delete(tab_id);
          clearStaleTimer(tab_id);
          if (was === false) {
            closeMainTurn(tab_id);
            setState(tab_id, session_id, 'idle', undefined, undefined, runtime, false, false);
            if (wasRead !== false) markReadInternal(tab_id);
          }
        }
      });
      unlisteners.push(u9);

      const u12 = await listen<{
        tab_id: string;
        status: 'not_applied' | 'ok';
        account_label?: string | null;
        reason?: string | null;
        source?: string;
      }>('remote-account-status', (e) => {
        const { tab_id, status, account_label, reason, source } = e.payload;
        if (!tab_id) return;
        // Broadcast reaches every window; only track badges for tabs owned by THIS window so
        // foreign-window tabs never leak entries into `remoteAccountErrors`.
        const ownedHere = workspacesStore.workspaces.some((ws) =>
          ws.panes.some((p) => p.tabs.some((t) => t.id === tab_id)),
        );
        if (!ownedHere) return;
        if (status === 'not_applied' && reason) {
          const prev = remoteAccountErrors.get(tab_id);
          remoteAccountErrors.set(tab_id, { accountLabel: account_label ?? null, reason });
          // `source === 'prepare'` / `'discard'` already announced via `remoteAccountToken.ts`
          // (`announceMiss`); `source === 'hook'` comes from remote SessionStart verification (§6.1).
          if (source === 'hook' && prev?.reason !== reason) {
            const who = account_label ?? 'the active account';
            void dispatch(
              'Agent account not applied',
              `This remote tab is not running as ${who}: ${reason}.`,
              'error',
              { tabId: tab_id },
            );
          }
        } else if (status === 'ok') {
          if (remoteAccountErrors.get(tab_id) != null) {
            remoteAccountErrors.set(tab_id, null);
          }
        }
      });
      unlisteners.push(u12);

      // When Rust detects an SSH drop (OSC 133 exit 255, including on unmounted tabs), the local
      // shell holds the tty again — clear any stale remote account error badge. Non-OSC-133 drops
      // (`ssh-tunnel-down` / stderr fallback) clear in TerminalPane's `handleSshDrop`.
      const u13 = await listen<{ tab_id?: string }>('ssh-dropped', (e) => {
        const tid = e.payload?.tab_id;
        if (tid && remoteAccountErrors.get(tid) != null) {
          remoteAccountErrors.set(tid, null);
        }
      });
      unlisteners.push(u13);

      // Every listener is attached: from here a hook can't be missed between Rust's answer and
      // the page applying it, so the backfill may run.
      listening = true;
      const ids = new Set<string>();
      for (const ws of workspacesStore.workspaces)
        for (const pane of ws.panes)
          for (const tab of pane.tabs) ids.add(tab.id);
      backfill(ids);
    },

    destroy() {
      stopSeeding?.();
      stopSeeding = null;
      listening = false;
      backfillAsked.clear();
      for (const u of unlisteners) u();
      unlisteners.length = 0;
      for (const timer of staleTimers.values()) clearTimeout(timer);
      staleTimers.clear();
    },
  };
}

export const agentStateStore = createAgentStateStore();

// Backward-compat aliases — existing consumers still import the old names; these
// resolve to the renamed runtime-neutral store/types until they're migrated.
export const claudeStateStore = agentStateStore;
export type ClaudeState = AgentState;
export type ClaudeTabSession = AgentTabSession;
export type WorkspaceClaudeState = WorkspaceAgentState;
