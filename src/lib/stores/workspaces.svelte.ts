import type { SplitDirection, SplitNode, Tab, Pane, Task, Workspace, WorkspaceNote, EditorFileInfo, DiffContext, CommsMonitorChannel, CommsBinding, Service, Hive } from '$lib/tauri/types';
import type { AgentRuntime } from '$lib/agents/types';
import { getDescriptor, launchCommand } from '$lib/agents/descriptor';
import { getAdapter } from '$lib/agents/adapter';
import * as commands from '$lib/tauri/commands';
import { savedCwd } from '$lib/stores/relocateFallback';
import { terminalsStore, type SplitContext } from '$lib/stores/terminals.svelte';
import { preferencesStore } from '$lib/stores/preferences.svelte';
import { activityStore } from '$lib/stores/activity.svelte';
import { getCompiledPatterns } from '$lib/utils/promptPattern';
import { error as logError, info as logInfo, warn as logWarn } from '@tauri-apps/plugin-log';
import { pendingResumePanes } from '$lib/stores/resumeGate.svelte';
import { restoreQueue } from '$lib/stores/restoreQueue.svelte';
// Static, not dynamic: archive/restore must patch the task mirror in the same synchronous
// step the command returns in. tasks.svelte does not import this module, so no cycle.
import { tasksStore } from '$lib/stores/tasks.svelte';
import { getVariables } from '$lib/stores/triggers.svelte';
import { MESH_IDENTITY_VARS } from '$lib/stores/meshRouting';
import { CLAUDE_RESUME_COMMAND } from '$lib/triggers/defaults';
import { disableBridge } from '$lib/stores/sshMcpBridge.svelte';
import { isServiceTab, isStripHidden } from '$lib/workspace/hiddenTabs';
import { pickNextActiveTab as pickNextActiveTabPure, pickNextActiveTabWithHistory } from '$lib/workspace/nextActiveTab';
import { tabInsertIndex } from '$lib/utils/tabInsertIndex';
import { adoptInstalled, dispatchHiveOpenColumn, HIVE_NO_NEW_TABS, openTargetFor } from '$lib/hive/model';
import { doneNotice } from '$lib/hive/finish';

/** Sidebar width bounds + default. The minimum reserves room for the footer's
 *  three agent-status indicators (working / waiting / finished) alongside the
 *  corner buttons while keeping workspace names readable — see WorkspaceSidebar's
 *  footer layout. 215 also has to hold the titlebar row: the wordmark plus the DEV
 *  and version badges and the collapse chevron, in a 183px content box. That caps
 *  .sidebar-logo at 13px tall (70px wide, 180px total) — going back up to 16px
 *  overflows and .sidebar-wrapper's overflow:hidden clips the chevron. Keep in sync
 *  with `default_sidebar_width()` in Rust. */
const SIDEBAR_MIN_WIDTH = 215;
const SIDEBAR_MAX_WIDTH = 400;
const SIDEBAR_DEFAULT_WIDTH = 215;
// The Files column (docs/file-tree.md §3.1). Rust clamps the same range on save.
export const FILE_TREE_MIN_WIDTH = 200;
export const FILE_TREE_MAX_WIDTH = 560;
const FILE_TREE_DEFAULT_WIDTH = 280;

/**
 * Extract the remote cwd from the terminal prompt using user-configured patterns.
 * Patterns are defined in preferences and compiled to regexes at runtime.
 */
// Scan the last few lines for a prompt pattern. Reads Rust's grid, not xterm's
// buffer: a hidden tab's xterm receives no frames and is frozen at whatever
// was on screen when it was hidden.
export async function extractRemoteCwd(ptyId: string): Promise<string | null> {
  const patterns = getCompiledPatterns(preferencesStore.promptPatterns);
  if (patterns.length === 0) return null;

  let lines: string[];
  try {
    lines = (await commands.getTerminalRecentText(ptyId, 6)).split('\n');
  } catch {
    return null; // PTY gone
  }
  for (let i = lines.length - 1; i >= 0; i--) {
    const text = lines[i].trim();
    if (!text) continue;

    for (const re of patterns) {
      const match = text.match(re);
      if (match?.[1]) return match[1];
    }
  }

  return null;
}

function updateRatioInTree(node: SplitNode, splitId: string, ratio: number): SplitNode {
  if (node.type === 'leaf') return node;
  if (node.id === splitId) return { ...node, ratio };
  return {
    ...node,
    children: [
      updateRatioInTree(node.children[0], splitId, ratio),
      updateRatioInTree(node.children[1], splitId, ratio),
    ],
  };
}

/**
 * Compute a deduplicated name for a duplicated custom-named tab.
 * Strips leading "N " to get the base, finds the highest existing index
 * among all tab names in the workspace, and returns "N+1 base".
 */
function nextDuplicateName(sourceName: string, existingNames: string[]): string {
  const baseMatch = sourceName.match(/^(\d+)\s+(.+)$/);
  const baseName = baseMatch ? baseMatch[2] : sourceName;

  let maxIndex = 0;
  for (const name of existingNames) {
    if (name === baseName) {
      maxIndex = Math.max(maxIndex, 1);
    } else {
      const m = name.match(/^(\d+)\s+(.+)$/);
      if (m && m[2] === baseName) {
        maxIndex = Math.max(maxIndex, parseInt(m[1], 10));
      }
    }
  }

  if (maxIndex === 0) return sourceName;
  return `${maxIndex + 1} ${baseName}`;
}

/** Collect all tab names across all panes in a workspace. */
function allTabNames(ws: Workspace): string[] {
  return ws.panes.flatMap(p => p.tabs.map(t => t.name));
}

/** Whether a tab is currently a suspended terminal (no live, spawning, reattachable, or
 *  restore-queued PTY). Non-terminal tabs (editor, diff, board) are never suspended. */
function isTabSuspendedTerminal(tab: Tab): boolean {
  const isTerminal = tab.tab_type === 'terminal' || !tab.tab_type;
  if (!isTerminal) return false;
  if (terminalsStore.get(tab.id) || terminalsStore.isSpawning(tab.id) || restoreQueue.isQueued(tab.id)) {
    return false;
  }
  if (tab.pty_id && terminalsStore.canReattach(tab.pty_id)) {
    return false;
  }
  return true;
}

/** Pick the next active tab after closing, archiving, or moving a tab out of a pane,
 *  preferring non-suspended visible tabs over suspended ones. */
function pickNextActiveTab(allTabs: Tab[], closedIndex: number): string | null {
  return pickNextActiveTabPure(allTabs, closedIndex, isTabSuspendedTerminal);
}

/** If a pane's newly selected active tab is a suspended terminal, gate the pane behind the
 *  resume overlay so closing/archiving/moving a sibling never reactivates a parked tab. */
function gatePaneIfTabSuspended(paneId: string, tabs: readonly Tab[], tabId: string | null) {
  if (!tabId) {
    pendingResumePanes.delete(paneId);
    return;
  }
  const tab = tabs.find(t => t.id === tabId);
  if (tab && isTabSuspendedTerminal(tab)) {
    pendingResumePanes.add(paneId);
  }
}

/** Pick and apply the next active tab after the active tab was removed (closed/archived). */
function selectActiveTabAfterRemoval(
  workspaceId: string,
  pane: Pane,
  removedTabId: string,
  oldIndex: number,
  navHistoryStore: {
    peekBackForClose: (tabId: string, isValid?: (entry: { tabId: string }) => boolean) => { tabId: string } | null;
    removeTab: (tabId: string, anchorTabId?: string) => void;
    push: (entry: { workspaceId: string; paneId: string; tabId: string }) => void;
  },
) {
  const { tabId: newActiveId, fromHistory } = pickNextActiveTabWithHistory(
    pane.tabs,
    oldIndex,
    isTabSuspendedTerminal,
    (isValidTabId) => navHistoryStore.peekBackForClose(removedTabId, e => isValidTabId(e.tabId))?.tabId ?? null,
  );
  gatePaneIfTabSuspended(pane.id, pane.tabs, newActiveId);
  pane.active_tab_id = newActiveId;
  if (newActiveId) {
    // Keep Rust's active_tab_id aligned when nav history (or live-tab preference for
    // un-restored tabs) picked a different tab than Rust's positional pick.
    commands.setActiveTab(workspaceId, pane.id, newActiveId).catch(() => {});
  }
  if (fromHistory && newActiveId) {
    // newActiveId is in nav history — pin walkIndex there so Cmd+[/]
    // continues from this position instead of resetting to MRU front.
    navHistoryStore.removeTab(removedTabId, newActiveId);
  } else {
    navHistoryStore.removeTab(removedTabId);
    if (newActiveId) {
      const nextTab = pane.tabs.find(t => t.id === newActiveId);
      if (nextTab && !isTabSuspendedTerminal(nextTab)) {
        // Fallback active tab was never visited — record it at MRU front.
        navHistoryStore.push({ workspaceId, paneId: pane.id, tabId: newActiveId });
      }
    }
  }
}

/** Record follow-ups lost with a tab that is going away for good (docs/follow-ups.md §3). */
function logDroppedFollowUps(tab: Tab | undefined, how: string) {
  const pending = tab?.follow_ups ?? [];
  if (pending.length === 0) return;
  const list = pending.map(f => `"${f.text.slice(0, 60)}"`).join(', ');
  logWarn(`follow-ups: tab ${tab!.id.slice(0, 8)} ${how} with ${pending.length} pending, dropped: ${list}`);
}

/** Where a terminal tab lives: its local folder, and its ssh command and remote folder when it is
 *  on a host. What a tab opened from it starts in (`createTab` inheriting from the active tab, a
 *  blocker card's Run opening a tab beside its agent). Live PTY state first, persisted fields
 *  after. */
async function placeOfTerminalTab(tab: Tab): Promise<{ cwd: string | null; sshCommand: string | null; remoteCwd: string | null }> {
  // Query live PTY info for the tab — persisted fields
  // (restore_ssh_command etc.) may not reflect the current state yet
  // if auto-save hasn't fired.
  let liveSsh: string | null = null;
  let liveCwd: string | null = null;
  const instance = terminalsStore.instances.get(tab.id);
  if (instance) {
    try {
      const info = await commands.getPtyInfo(instance.ptyId);
      liveSsh = info.foreground_command;
      liveCwd = info.cwd;
    } catch { /* ignore */ }
  }

  if (tab.auto_resume_enabled && tab.auto_resume_ssh_command) {
    // Pinned auto-resume is the source of truth — live PTY state can
    // be misleading (e.g. ssh → sudo -i changes foreground_command to
    // something that won't reconnect correctly).
    return {
      cwd: liveCwd ?? tab.last_cwd ?? null,
      sshCommand: tab.auto_resume_ssh_command,
      remoteCwd: tab.auto_resume_remote_cwd ?? null,
    };
  } else if (liveSsh) {
    // Get remote cwd from OSC state (promptCwd) since live PTY only gives local cwd
    const oscState = terminalsStore.getOsc(tab.id);
    return {
      cwd: liveCwd,
      sshCommand: liveSsh,
      remoteCwd: oscState?.promptCwd ?? tab.auto_resume_remote_cwd ?? tab.restore_remote_cwd ?? null,
    };
  } else {
    const ssh = tab.auto_resume_ssh_command || tab.restore_ssh_command || null;
    // For live SSH tabs the real remote cwd lives in OSC promptCwd
    // (the PTY only reports the local cwd); fall back to persisted.
    const oscState = ssh ? terminalsStore.getOsc(tab.id) : null;
    return {
      cwd: tab.last_cwd ?? liveCwd ?? null,
      sshCommand: ssh,
      remoteCwd: ssh
        ? (oscState?.promptCwd ?? tab.auto_resume_remote_cwd ?? tab.restore_remote_cwd ?? null)
        : null,
    };
  }
}

function createWorkspacesStore() {
  let windowId = $state<string>('');
  let windowLabel = $state<string>('');
  // Human-given name for this window. null = unnamed, and every surface that shows it falls
  // back to something derived (the titlebar to the active workspace name).
  let windowName = $state<string | null>(null);
  let workspaces = $state<Workspace[]>([]);
  let activeWorkspaceId = $state<string | null>(null);
  let sidebarWidth = $state(SIDEBAR_DEFAULT_WIDTH);
  let sidebarCollapsed = $state(false);
  // Read with the rest of the window at load, before the first render, so the terminals
  // spawn at their final width: a column that appeared a frame later would resize every
  // terminal at once, and a width change at a streaming agent duplicates its scrollback.
  let fileTreeOpen = $state(false);
  let fileTreeWidth = $state(FILE_TREE_DEFAULT_WIDTH);
  let lastSwitchedAt = $state<Map<string, number>>(new Map());
  // Frontend-only: set of tab IDs with notes panel visible
  let notesVisible = $state<Set<string>>(new Set());
  let tasksVisible = $state<Set<string>>(new Set());
  // Workspace IDs currently being suspended — guards pty-close from deleting tabs
  const suspendingWorkspaceIds = new Set<string>();
  // Tab IDs currently being suspended — guards pty-close from deleting the tab
  const suspendingTabIds = new Set<string>();
  // Tabs to respawn during launch session restore: previously-live tabs of
  // workspaces un-suspended by load() (full-restore mode). Their pty_id was
  // cleared at suspend time, so buildRestoreList in +page needs this hint.
  const pendingWakeTabIds = new Set<string>();
  // Lightweight non-blocking barrier for async task callers (`claudeCode`, `autoContinue`,
  // `overlord`, `taskCheck`) and tab lifecycle task updates (`releaseTab`, `remapTab`):
  // waits for an in-flight tab move IPC + synchronous post-move store update to settle, without
  // blocking or dropping any `tasksStore` writes (Rust's `task_rev` guards stale persists).
  let pendingTabMoves = 0;
  let tabMovesSettled: Promise<void> | null = null;
  let resolveTabMovesSettled: (() => void) | null = null;

  /** Run `fn` synchronously when no tab move IPC is in flight; otherwise defer until every
   *  in-flight move settles so `releaseTab`/`remapTab` persist against the post-move `task_rev`. */
  function afterTabMovesSettled(fn: () => void) {
    if (pendingTabMoves > 0 && tabMovesSettled) {
      void (async () => {
        while (tabMovesSettled) await tabMovesSettled;
        fn();
      })();
    } else {
      fn();
    }
  }

  /** Find a tab by workspace/pane/tab IDs (helper for direct mutations). */
  function findTab(workspaceId: string, paneId: string, tabId: string) {
    const ws = workspaces.find(w => w.id === workspaceId);
    const pane = ws?.panes.find(p => p.id === paneId);
    const tab = pane?.tabs.find(t => t.id === tabId);
    return { ws, pane, tab };
  }

  const activeWorkspace = $derived(
    workspaces.find(w => w.id === activeWorkspaceId && !w.suspended) ?? null
  );

  const activePane = $derived.by(() => {
    if (!activeWorkspace) return null;
    return activeWorkspace.panes.find(p => p.id === activeWorkspace.active_pane_id) ?? null;
  });

  const activeTab = $derived.by(() => {
    if (!activePane) return null;
    return activePane.tabs.find(t => t.id === activePane.active_tab_id) ?? null;
  });

  return {
    get windowId() { return windowId; },
    get windowLabel() { return windowLabel; },
    get windowName() { return windowName; },
    get workspaces() { return workspaces; },

    /** Ids of task rows PARKED on archived tabs — off `Workspace.tasks`, but not deleted.
     *
     *  `hasUnmetDeps` treats an unresolvable `blocked_by` id as met, which is right for a
     *  deleted prerequisite and wrong for an archived one: without this, archiving the tab
     *  that owned "migrate schema" silently moved everything waiting on it into To-do and
     *  advertised it to agents as ready work. Lives here because this store owns
     *  `archived_tabs`; the task store must not import it (this module imports that one). */
    get parkedTaskIds(): ReadonlySet<string> {
      const out = new Set<string>();
      for (const ws of workspaces) {
        for (const tab of ws.archived_tabs ?? []) {
          for (const t of tab.archived_tasks ?? []) out.add(t.id);
        }
      }
      return out;
    },

    /** The same rows, with enough to NAME one and reach it.
     *
     *  `parkedTaskIds` answers "does this id still block", which is all the lane logic needs.
     *  It is not enough for anything that has to explain itself: a dependent renders as
     *  blocked by an id its own list does not contain, and an agent reading that has no way
     *  to learn what the work is or that it can be recovered. `restoreArchivedTab` is an MCP
     *  tool, so carrying the holding tab makes the prerequisite actionable rather than just
     *  legible. */
    get parkedTasks(): ReadonlyMap<string, { task: Task; tabId: string; tabName: string }> {
      const out = new Map<string, { task: Task; tabId: string; tabName: string }>();
      for (const ws of workspaces) {
        for (const tab of ws.archived_tabs ?? []) {
          for (const t of tab.archived_tasks ?? []) {
            out.set(t.id, { task: t, tabId: tab.id, tabName: tab.name });
          }
        }
      }
      return out;
    },
    get activeWorkspaceId() { return activeWorkspaceId; },
    get activeWorkspace() { return activeWorkspace; },
    get activePane() { return activePane; },
    get activeTab() { return activeTab; },
    get sidebarWidth() { return sidebarWidth; },
    get sidebarCollapsed() { return sidebarCollapsed; },
    get fileTreeOpen() { return fileTreeOpen; },
    get fileTreeWidth() { return fileTreeWidth; },
    get pendingWakeTabIds() { return pendingWakeTabIds; },
    get lastSwitchedAt() { return lastSwitchedAt; },

    /** Detected agent runtime for a tab, defaulting to 'claude' when none is set. */
    getTabRuntime(tabId: string): AgentRuntime {
      for (const ws of workspaces) for (const pane of ws.panes) {
        const t = pane.tabs.find(x => x.id === tabId);
        if (t) return t.runtime ?? 'claude';
      }
      return 'claude';
    },

    /**
     * Update a tab's detected runtime in local state (the backend already
     * persists it on initSession). Mutates in place for Svelte reactivity so
     * getTabRuntime reflects the change live, without a reload.
     */
    setTabRuntimeLocal(tabId: string, runtime: AgentRuntime) {
      for (const ws of workspaces) for (const pane of ws.panes) {
        const t = pane.tabs.find(x => x.id === tabId);
        if (t) {
          if (t.runtime !== runtime) t.runtime = runtime;
          return;
        }
      }
    },

    /** True while a workspace is being suspended (PTYs being killed). */
    isWorkspaceSuspending(workspaceId: string) { return suspendingWorkspaceIds.has(workspaceId); },

    /** True while a tab is being suspended (PTY being killed intentionally). */
    isTabSuspending(tabId: string) { return suspendingTabIds.has(tabId); },

    reset() {
      workspaces = [];
      activeWorkspaceId = null;
    },

    async load() {
      const data = await commands.getWindowData();
      windowId = data.id;
      windowLabel = data.label;
      windowName = data.name ?? null;
      // A run-queue job's row is Rust's while its job runs (docs/hive.md §6.8): never a
      // definition here, where the stack store's whole-list writes would carry it back.
      for (const ws of data.workspaces) {
        if (ws.stack?.some((s) => s.kind === 'job')) ws.stack = ws.stack.filter((s) => s.kind !== 'job');
      }
      workspaces = data.workspaces;
      activeWorkspaceId = data.active_workspace_id;
      sidebarWidth = Math.min(SIDEBAR_MAX_WIDTH, Math.max(SIDEBAR_MIN_WIDTH, data.sidebar_width || SIDEBAR_DEFAULT_WIDTH));
      sidebarCollapsed = data.sidebar_collapsed ?? false;
      fileTreeOpen = data.file_tree_open ?? false;
      fileTreeWidth = Math.min(FILE_TREE_MAX_WIDTH, Math.max(FILE_TREE_MIN_WIDTH, data.file_tree_width || FILE_TREE_DEFAULT_WIDTH));

      // Seed notesVisible / tasksVisible from the persisted per-tab open flags
      const seeded = new Set<string>();
      const seededTasks = new Set<string>();
      for (const ws of data.workspaces) {
        for (const pane of ws.panes) {
          for (const tab of pane.tabs) {
            if (tab.notes_open) seeded.add(tab.id);
            if (tab.tasks_open) seededTasks.add(tab.id);
          }
        }
      }
      notesVisible = seeded;
      tasksVisible = seededTasks;

      // Self-heal: a pane whose active tab is strip-hidden (a service or Hive tab). Only state
      // written before service tabs left the strip can look like this (docs/stack.md §7), but
      // the result is a pane with nothing selected and an `activeTab` the human cannot see, so
      // move to the first non-suspended tab that IS in the strip (matching Rust's
      // `heal_pane_active_tab`).
      const isPersistedSuspended = (t: Tab) =>
        (t.tab_type === 'terminal' || !t.tab_type) && !!t.suspended_at;
      for (const ws of workspaces) {
        for (const pane of ws.panes) {
          const active = pane.tabs.find(t => t.id === pane.active_tab_id);
          if (!active || !isStripHidden(active)) continue;
          const replacement =
            pane.tabs.find(t => !isStripHidden(t) && !isPersistedSuspended(t)) ??
            pane.tabs.find(t => !isStripHidden(t));
          pane.active_tab_id = replacement?.id ?? null;
          // Through Rust either way: when there is no replacement, writing only the mirror
          // would leave the service tab persisted as active and the heal would run, and
          // fail the same way, on every launch.
          commands.healPaneActiveTab(ws.id, pane.id).catch(() => {});
        }
      }

      // Migration: update old auto-resume commands and backfill missing context
      const OLD_RESUME_COMMANDS = [
        'if [ -n "%claudeSessionId" ]; then claude --resume %claudeSessionId; elif [ -n "%claudeResumeCommand" ]; then %claudeResumeCommand; else claude --continue; fi',
        "if [ -n '%claudeSessionId' ]; then claude --resume %claudeSessionId; elif [ -n '%claudeResumeCommand' ]; then eval %claudeResumeCommand; else claude --continue; fi",
        'claude --resume %claudeSessionId "/aiterm init"',
      ];
      // Skeletons of old templates that may have had %variables interpolated
      // to literal values before being saved (older versions had this bug).
      const OLD_RESUME_REGEXES = [
        /^if \[ -n ['"].*['"] \]; then claude --resume .*; elif \[ -n ['"].*['"] \]; then (eval )?.*; else claude --continue; fi$/,
        /^claude --resume \S+ "\/aiterm init"$/,
      ];
      for (const ws of workspaces) {
        for (const pane of ws.panes) {
          for (const tab of pane.tabs) {
            // A Hive agent launches only through its builder (docs/hive.md §11.1): nothing here
            // may give it a generic resume command.
            if (tab.hive_role) continue;
            let migrated = false;

            // Update old auto-resume command templates (including legacy
            // interpolated forms) to the current version.
            const cmd = tab.auto_resume_command;
            if (cmd && cmd !== CLAUDE_RESUME_COMMAND
              && (OLD_RESUME_COMMANDS.includes(cmd) || OLD_RESUME_REGEXES.some(re => re.test(cmd)))) {
              tab.auto_resume_command = CLAUDE_RESUME_COMMAND;
              tab.auto_resume_remembered_command = CLAUDE_RESUME_COMMAND;
              migrated = true;
            }

            // Backfill missing SSH/CWD context from restore fields — older
            // versions stored the command but not the connection context.
            if (tab.auto_resume_command && !tab.auto_resume_ssh_command && !tab.auto_resume_cwd) {
              if (tab.restore_ssh_command || tab.restore_cwd) {
                tab.auto_resume_ssh_command = tab.restore_ssh_command;
                tab.auto_resume_cwd = tab.restore_cwd;
                tab.auto_resume_remote_cwd = tab.restore_remote_cwd;
                migrated = true;
              }
            }

            // Rust's `migrate_app_data` already shrinks grown ssh commands in the saved state on
            // load/import (covering active, suspended, never-opened, and archived tabs without
            // touching `auto_resume_enabled`). Keep the mirror pass as defense-in-depth.
            if (tab.auto_resume_ssh_command) tab.auto_resume_ssh_command = commands.cleanSshCommand(tab.auto_resume_ssh_command);
            if (tab.restore_ssh_command) tab.restore_ssh_command = commands.cleanSshCommand(tab.restore_ssh_command);

            if (migrated) {
              // Pass `preserveEnabled: true` so legacy migrations never re-arm a tab the human disabled.
              await commands.setTabAutoResumeContext(
                ws.id, pane.id, tab.id,
                tab.auto_resume_cwd, tab.auto_resume_ssh_command,
                tab.auto_resume_remote_cwd, tab.auto_resume_command,
                undefined, true,
              );
            }
          }
        }
      }

      // Distinguish a window reload (Rust process still running, PTYs alive in
      // the registry → reattach) from a full app restart (fresh process, no live
      // PTYs → respawn). Seed the reattach set so live tabs reconnect instead of
      // killing + respawning their shells/agents.
      const livePtyIds = await commands.listLivePtys().catch(() => [] as string[]);
      const livePtySet = new Set(livePtyIds);
      terminalsStore.seedReattachPtyIds(livePtyIds);

      const hasLivePty = (ws: Workspace) => ws.panes.some(p => p.tabs.some(t =>
        (t.tab_type === 'terminal' || !t.tab_type) && t.pty_id && livePtySet.has(t.pty_id)));

      // The active workspace can come back persisted suspended: you suspend the
      // workspace you're looking at, and the active id only moves in memory (a
      // quit that skips the final flush, or the all-suspended branch of
      // suspendWorkspace, leaves the suspended workspace as the persisted active
      // one). Point at a workspace that is actually live instead — never
      // un-suspend, which would throw away an explicit suspend and respawn every
      // tab that was running when it was suspended. If there's nothing live to
      // point at, leave the pointer alone: `activeWorkspace` is null while its
      // workspace is suspended, and +page renders the "All workspaces suspended"
      // resume list, so the window is never actually stranded empty.
      // Runs BEFORE the pass below, which rewrites suspension states in
      // last_active mode and would otherwise leave no candidate to find.
      const staleActiveWs = workspaces.find(w => w.id === activeWorkspaceId);
      if (staleActiveWs?.suspended) {
        const live = workspaces.find(w => w.id !== staleActiveWs.id && (!w.suspended || hasLivePty(w)));
        if (live) {
          activeWorkspaceId = live.id;
          await commands.setActiveWorkspace(live.id).catch(() => {});
          // Picked on live-PTY strength alone: the pass below skips whatever is
          // active, so its stale suspended flag would never be cleared and the
          // window would render the suspended empty state over running terminals.
          // Un-suspend it here, the same way that pass does for a live workspace.
          if (live.suspended) {
            live.suspended = false;
            const wakeIds = await commands.resumeWorkspace(live.id).catch(() => [] as string[]);
            for (const tabId of wakeIds) pendingWakeTabIds.add(tabId);
          }
        }
      }

      // Decide which non-active workspaces to suspend on load. With "Restore on
      // Relaunch" off we keep the old conservative behavior; with it on, the
      // session_restore_mode preference picks the scope.
      const restoreMode = preferencesStore.restoreSession ? preferencesStore.sessionRestoreMode : 'last_active';
      for (const ws of workspaces) {
        if (ws.id === activeWorkspaceId) continue;
        // Window reload: this workspace still has a live PTY — its tab will
        // reattach. Never leave a workspace that's actually running dimmed.
        if (hasLivePty(ws)) {
          // Still-running reload: never leave a workspace that's actually
          // running dimmed — its tabs reattach via the activation pass in +page.
          if (ws.suspended) {
            ws.suspended = false;
            // Resume hands back the tabs that were live at suspend time; stash
            // them so the launch session restore respawns them too (their
            // pty_id was cleared at suspend, so the pty_id marker can't).
            const wakeIds = await commands.resumeWorkspace(ws.id).catch(() => [] as string[]);
            for (const tabId of wakeIds) pendingWakeTabIds.add(tabId);
          }
          continue;
        }
        if (restoreMode === 'all') {
          // Full restore respawns the pty_id-set tabs of non-suspended
          // workspaces (buildRestoreList), but a persisted suspension is user
          // intent — a workspace suspended before quit/update stays suspended
          // across the restart (resume-on-click brings it back).
          continue;
        }
        // last_active mode, app restart, no live PTY → suspend (dimmed, resume on click).
        if (!ws.suspended) {
          ws.suspended = true;
          commands.suspendWorkspace(ws.id).catch(() => {});
        }
      }

      // Create default workspace if none exist
      if (workspaces.length === 0) {
        await this.createWorkspace('Default');
      }

      // Keep local tab.last_cwd in sync with live OSC state and persist to backend
      terminalsStore.onOscChange((tabId, osc) => {
        const resolvedCwd = osc.cwd ?? osc.promptCwd;
        if (!resolvedCwd) return;
        for (const ws of workspaces) {
          for (const p of ws.panes) {
            const tab = p.tabs.find(t => t.id === tabId);
            if (tab && tab.last_cwd !== resolvedCwd) {
              tab.last_cwd = resolvedCwd;
              commands.setTabLastCwd(ws.id, p.id, tabId, resolvedCwd).catch(() => {});
              return;
            }
          }
        }
      });
    },

    setSidebarWidth(width: number) {
      sidebarWidth = Math.max(SIDEBAR_MIN_WIDTH, Math.min(SIDEBAR_MAX_WIDTH, width));
    },

    async saveSidebarWidth() {
      await commands.setSidebarWidth(sidebarWidth);
    },

    async toggleSidebar() {
      sidebarCollapsed = !sidebarCollapsed;
      await commands.setSidebarCollapsed(sidebarCollapsed);
    },

    /** Open or close this window's Files column. Only ever from the human's own action
     *  (docs/file-tree.md §3.1): nothing opens it on their behalf. */
    async setFileTreeOpen(open: boolean) {
      if (fileTreeOpen === open) return;
      fileTreeOpen = open;
      await commands.setFileTreeOpen(open);
    },

    /** Commit a new column width: once per resize gesture, on pointerup. */
    async setFileTreeWidth(width: number) {
      const w = Math.round(Math.min(FILE_TREE_MAX_WIDTH, Math.max(FILE_TREE_MIN_WIDTH, width)));
      if (w === fileTreeWidth) return;
      fileTreeWidth = w;
      await commands.setFileTreeWidth(w);
    },

    /** Pin (a `watch::place`) or unpin (null) the workspace's Files root (§4.2). */
    async setWorkspaceFileTreePin(workspaceId: string, place: string | null) {
      await commands.setWorkspaceFileTreePin(workspaceId, place);
      const ws = workspaces.find(w => w.id === workspaceId);
      if (ws) ws.file_tree_pin = place;
    },

    /** Name this window, or clear the name with `null`/blank so the titlebar goes back to
     *  showing the active workspace. The name is what maiTerm shows to maiLink and to agents
     *  (`listWindows`), which otherwise have only the label — "main" or "window-<uuid>". */
    async setWindowName(name: string | null) {
      const next = name?.trim() ? name.trim() : null;
      windowName = next;
      await commands.setWindowName(next);
    },

    /** Switch to this window's Overlord workspace, creating it on first use
     *  (docs/overlord.md §11). Appended to the end of the list — it's excluded from
     *  ordinary ordering, Recent, and the normal sidebar list anyway. */
    async ensureOverlordWorkspace() {
      let ws = workspaces.find(w => w.overlord);
      // A closed Board tab is put back by the backend: it holds the deck and the Loom, and
      // nothing else creates one.
      const hasBoard = !!ws?.panes.some(p => p.tabs.some(t => t.tab_type === 'board'));
      if (!ws || !hasBoard) {
        const fresh = await commands.createOverlordWorkspace();
        const at = workspaces.findIndex(w => w.id === fresh.id);
        if (at === -1) workspaces.push(fresh);
        else workspaces[at] = fresh;
        ws = fresh;
      }
      await this.setActiveWorkspace(ws.id);
      return ws;
    },

    async createWorkspace(name: string) {
      const workspace = await commands.createWorkspace(name);
      // Insert after the currently active workspace, or append if none active
      const activeIdx = workspaces.findIndex(w => w.id === activeWorkspaceId);
      workspaces.splice(activeIdx + 1, 0, workspace);
      activeWorkspaceId = workspace.id;
      await commands.reorderWorkspaces(workspaces.map(w => w.id));
      return workspace;
    },

    async deleteWorkspace(workspaceId: string) {
      // Captured before, logged after: every live and archived tab goes with the workspace.
      const doomed = workspaces.find(w => w.id === workspaceId);
      const updatedTasks = await commands.deleteWorkspace(workspaceId);
      tasksStore.forgetWorkspace(workspaceId);
      for (const u of updatedTasks) {
        tasksStore.applyFromBackend(u.workspace_id, u.tasks, u.workstreams, u.rev);
      }
      for (const t of [...(doomed?.panes.flatMap(p => p.tabs) ?? []), ...(doomed?.archived_tabs ?? [])]) {
        terminalsStore.clearPreserveOrderOnWake(t.id);
        logDroppedFollowUps(t, 'removed with its workspace');
      }
      // Looked up AFTER the await: a workspace created meanwhile (inserted after the active
      // one) shifts the list, and an index saved before would drop the wrong row.
      const oldIndex = workspaces.findIndex(w => w.id === workspaceId);
      if (oldIndex >= 0) workspaces.splice(oldIndex, 1);
      if (lastSwitchedAt.has(workspaceId)) {
        const updated = new Map(lastSwitchedAt);
        updated.delete(workspaceId);
        lastSwitchedAt = updated;
      }
      if (activeWorkspaceId === workspaceId) {
        // Activate adjacent: prefer previous, fall back to next
        const adjacentIndex = Math.min(oldIndex, workspaces.length - 1);
        activeWorkspaceId = workspaces[adjacentIndex]?.id ?? null;
      }
      import('$lib/stores/navHistory.svelte').then(m => m.navHistoryStore.removeWorkspace(workspaceId));
    },

    /** Overlord: exempt every tab in a workspace, or return them (docs/overlord.md §11). */
    async setWorkspaceOverlordExempt(workspaceId: string, exempt: boolean) {
      const ws = workspaces.find(w => w.id === workspaceId);
      if (!ws || (ws.overlord_exempt ?? false) === exempt) return;
      ws.overlord_exempt = exempt;
      await commands.setWorkspaceOverlordExempt(workspaceId, exempt);
    },

    /** Show a workspace under another in the sidebar, or back at the top level. Rust refuses
     *  a cycle or a second level; the mirror changes only once it has agreed. */
    async setWorkspaceParent(workspaceId: string, parentId: string | null) {
      const ws = workspaces.find(w => w.id === workspaceId);
      if (!ws || (ws.parent_id ?? null) === parentId) return;
      await commands.setWorkspaceParent(workspaceId, parentId);
      ws.parent_id = parentId;
    },

    /** Mute every tab in a workspace, or unmute it (docs/mute.md). */
    async setWorkspaceMuted(workspaceId: string, muted: boolean) {
      const ws = workspaces.find(w => w.id === workspaceId);
      if (!ws || (ws.muted ?? false) === muted) return;
      ws.muted = muted;
      await commands.setWorkspaceMuted(workspaceId, muted);
    },

    /** Rust alone writes `Workspace.hive` (a pause on a usage limit, a resume): the mirror
     *  follows its `hive-changed` event, never the other way round. */
    applyHiveRecord(workspaceId: string, hive: Hive) {
      const ws = workspaces.find(w => w.id === workspaceId);
      if (!ws?.hive || ws.hive.id !== hive.id) return;
      const notice = doneNotice(ws.hive.status, hive.status, ws.name);
      ws.hive = hive;
      if (notice) {
        // A click opens the Hive view on its coordinator (`navigateToTab`). Loaded late: the
        // dispatcher reads this store.
        const tabId = ws.panes.flatMap(p => p.tabs).find(t => t.hive_role === 'coordinator')?.id;
        void import('$lib/stores/notificationDispatch')
          .then(m => m.dispatch(notice.title, notice.body, 'success', tabId ? { tabId } : undefined))
          .catch(e => logWarn(`hive: done notice not shown: ${e}`));
      }
    },

    /** A deleted Hive (docs/hive.md §11.2), as Rust saved it: the workspace is an ordinary one, and
     *  each pane's active tab is the one Rust healed to. Its tabs already left with `hive.delete`. */
    applyHiveDeleted(workspaceId: string, activeTabs: { pane_id: string; tab_id?: string | null }[]) {
      const ws = workspaces.find(w => w.id === workspaceId);
      if (!ws) return;
      ws.hive = null;
      for (const a of activeTabs) {
        const pane = ws.panes.find(p => p.id === a.pane_id);
        if (pane) {
          const nextId = a.tab_id ?? null;
          gatePaneIfTabSuspended(pane.id, pane.tabs, nextId);
          pane.active_tab_id = nextId;
        }
      }
    },

    async suspendWorkspace(workspaceId: string) {
      const ws = workspaces.find(w => w.id === workspaceId);
      if (!ws || ws.suspended) return;

      // Mark as suspending so pty-close handlers don't delete tabs
      suspendingWorkspaceIds.add(workspaceId);

      // Tabs still waiting their turn in a restore: they don't start now, and are owed back at the
      // next resume.
      const wsTabIds = ws.panes.flatMap(p => p.tabs.map(t => t.id));
      const owedTabIds = restoreQueue.drop(wsTabIds);
      // One whose shell is starting right now: wait for it, or it would come up in the suspended
      // workspace with nothing left to kill it.
      const starting = restoreQueue.startingTabId;
      if (starting) owedTabIds.push(starting); // counts only if it is one of this workspace's
      await restoreQueue.startingSettled(wsTabIds);

      // A Hive's runs are released before step 2 kills their job tabs: each worker hears one
      // release notice on resume, not "its tab went away" per job, and nothing starts meanwhile.
      if (ws.hive) {
        try {
          await commands.hiveSuspendRuns(workspaceId);
        } catch (e) {
          logWarn(`suspendWorkspace: Hive runs not released before the PTYs: ${e}`);
        }
      }

      // 1. Save scrollback and snapshot restore context for all terminal tabs
      for (const pane of ws.panes) {
        for (const tab of pane.tabs) {
          if (tab.tab_type !== 'terminal') continue;
          const instance = terminalsStore.get(tab.id);
          if (!instance) continue;

          // Save scrollback directly in Rust (no WebView round-trip)
          try {
            await commands.saveTerminalScrollback(instance.ptyId, tab.id);
          } catch {
            // Alternate screen active or terminal gone — skip
          }

          // Snapshot CWD/SSH for restore
          if (tab.pty_id) {
            try {
              const info = await commands.getPtyInfo(tab.pty_id);
              await commands.setTabRestoreContext(
                ws.id, pane.id, tab.id,
                info.cwd ?? null,
                info.foreground_command ?? null,
                null, // remote_cwd — extracted on resume from prompt patterns
              );
              tab.restore_ssh_command = info.foreground_command ?? null;
            } catch {
              // PTY may already be dead
            }
          }
        }
      }

      // 2. Kill all PTYs in this workspace
      for (const pane of ws.panes) {
        for (const tab of pane.tabs) {
          if (tab.tab_type !== 'terminal') continue;
          const instance = terminalsStore.get(tab.id);
          if (instance) {
            try { await commands.killTerminal(instance.ptyId); } catch { /* already dead */ }
            terminalsStore.unregister(tab.id);
          }
        }
      }

      // 3. Set suspended flag (persisted to backend)
      await commands.suspendWorkspace(workspaceId, owedTabIds);
      suspendingWorkspaceIds.delete(workspaceId);
      const wsToSuspend = workspaces.find(w => w.id === workspaceId);
      if (wsToSuspend) wsToSuspend.suspended = true;
      const { navHistoryStore } = await import('$lib/stores/navHistory.svelte');
      navHistoryStore.removeWorkspace(workspaceId);

      // 4. If this was the active workspace, prefer back-history; fall back to first non-suspended
      if (activeWorkspaceId === workspaceId) {
        const backEntry = navHistoryStore.peekMostRecent(e => {
          const w = workspaces.find(ww => ww.id === e.workspaceId);
          return !!w && !w.suspended;
        });
        if (backEntry) {
          await this.setActiveWorkspace(backEntry.workspaceId);
          await this.setActivePane(backEntry.workspaceId, backEntry.paneId);
          await this.setActiveTab(backEntry.workspaceId, backEntry.paneId, backEntry.tabId);
          terminalsStore.focusTerminal(backEntry.tabId);
        } else {
          const next = workspaces.find(w => !w.suspended && w.id !== workspaceId);
          if (next) {
            await this.setActiveWorkspace(next.id);
          } else {
            activeWorkspaceId = null;
          }
        }
      }
    },

    async resumeWorkspace(workspaceId: string) {
      const ws = workspaces.find(w => w.id === workspaceId);
      if (!ws || !ws.suspended) return;

      // Clear suspended flag; Rust hands back the tabs that were live when the
      // workspace was suspended (each keeps its wake_on_resume flag until its shell is up).
      const wakeTabIds = await commands.resumeWorkspace(workspaceId).catch(() => [] as string[]);
      ws.suspended = false;

      // Build the wake list — the previously-live tabs, each pane's active tab
      // first so the view the user lands on comes back fastest.
      const wakeSet = new Set(wakeTabIds);
      const items: Tab[] = [];
      for (const pane of ws.panes) {
        for (const tab of pane.tabs) {
          if (!wakeSet.has(tab.id)) continue;
          if (tab.id === pane.active_tab_id) items.unshift(tab);
          else items.push(tab);
        }
      }

      // Queued *before* the switch, so the activation effects see these tabs as waiting their
      // turn rather than suspended.
      const hidden = new Set(items.filter(isStripHidden).map(t => t.id));
      restoreQueue.enqueue(items.map(t => t.id), 'wake', id => !hidden.has(id));

      // Switch to this workspace — lazy init handles PTY spawning
      await this.setActiveWorkspace(workspaceId);
    },

    /**
     * Tear down all terminal tabs in the active workspace except the currently
     * active tab.  Saves scrollback, snapshots CWD/SSH, kills PTYs.
     * Returns the tab IDs that were torn down so the caller can remove them
     * from activatedTabIds.
     */
    async suspendOtherTabs(): Promise<string[]> {
      const ws = workspaces.find(w => w.id === activeWorkspaceId);
      if (!ws) return [];

      // Guard pty-close handlers from deleting tabs while we kill PTYs
      suspendingWorkspaceIds.add(ws.id);

      const activeTabId = ws.panes.find(p => p.id === ws.active_pane_id)?.active_tab_id;
      const tornDown: string[] = [];

      // The tabs still waiting their turn in a restore stay down, and the one whose shell is
      // starting right now is waited for, so it is suspended with the rest.
      const waiting = new Set(restoreQueue.drop(
        ws.panes.flatMap(p => p.tabs).filter(t => t.id !== activeTabId && !isStripHidden(t)).map(t => t.id),
      ));
      await restoreQueue.startingSettled();

      for (const pane of ws.panes) {
        for (const tab of pane.tabs) {
          if (tab.tab_type !== 'terminal') continue;
          if (tab.id === activeTabId) continue;
          // "Suspend other tabs" means the tabs the human can see. A service or Hive tab is
          // not one of them, and suspending a service kills it (docs/stack.md §7) — the
          // stack has its own Stop for that.
          if (isStripHidden(tab)) continue;

          const instance = terminalsStore.get(tab.id);
          if (!instance) {
            // Was waiting its turn in a restore: nothing to save or kill.
            if (waiting.has(tab.id)) tornDown.push(tab.id);
            continue;
          }

          // Save scrollback directly in Rust (no WebView round-trip)
          try {
            await commands.saveTerminalScrollback(instance.ptyId, tab.id);
          } catch {
            // Alternate screen active or terminal gone — skip
          }

          // Snapshot CWD/SSH
          if (tab.pty_id) {
            try {
              const info = await commands.getPtyInfo(tab.pty_id);
              await commands.setTabRestoreContext(
                ws.id, pane.id, tab.id,
                info.cwd ?? null,
                info.foreground_command ?? null,
                null,
              );
              tab.restore_ssh_command = info.foreground_command ?? null;
            } catch { /* PTY may already be dead */ }
          }

          // Kill PTY
          try { await commands.killTerminal(instance.ptyId); } catch { /* already dead */ }
          terminalsStore.unregister(tab.id);
          tornDown.push(tab.id);
        }
      }

      suspendingWorkspaceIds.delete(ws.id);
      if (tornDown.length > 0) {
        // Mark the torn-down tabs properly suspended — without this they keep a
        // stale pty_id and would read as "live" on the next restart (the old
        // high-watermark leak).
        const now = new Date().toISOString();
        const marks = tornDown.map(tabId => ({ tabId, suspendedAt: now }));
        this.markTabsSuspendedLocal(marks);
        commands.markTabsSuspended(marks.map(m => ({ tab_id: m.tabId, suspended_at: m.suspendedAt }))).catch(() => {});
        import('$lib/stores/navHistory.svelte').then(m => {
          for (const tabId of tornDown) {
            m.navHistoryStore.removeTab(tabId);
          }
        });
      }
      return tornDown;
    },

    async suspendAllOtherWorkspaces() {
      const others = workspaces.filter(w => w.id !== activeWorkspaceId && !w.suspended);
      for (const ws of others) {
        await this.suspendWorkspace(ws.id);
      }
    },

    async renameWorkspace(workspaceId: string, name: string) {
      await commands.renameWorkspace(workspaceId, name);
      const ws = workspaces.find(w => w.id === workspaceId);
      if (ws) ws.name = name;
    },

    async setActiveWorkspace(workspaceId: string) {
      // Record the workspace we're leaving as recently active
      if (activeWorkspaceId && activeWorkspaceId !== workspaceId) {
        const updated = new Map(lastSwitchedAt);
        updated.set(activeWorkspaceId, Date.now());
        lastSwitchedAt = updated;
      }
      await commands.setActiveWorkspace(workspaceId);
      activeWorkspaceId = workspaceId;
      // Clear import highlight on activation
      const ws = workspaces.find(w => w.id === workspaceId);
      if (ws?.import_highlight) {
        ws.import_highlight = false;
      }
      // Record the now-visible active tab. push() dedups by tabId, so the
      // sidebar's manual push that runs after this call is a safe no-op.
      const activePane = ws?.active_pane_id ? ws.panes.find(p => p.id === ws.active_pane_id) : undefined;
      if (activePane?.active_tab_id) {
        const { navHistoryStore } = await import('$lib/stores/navHistory.svelte');
        navHistoryStore.push({ workspaceId, paneId: activePane.id, tabId: activePane.active_tab_id });
      }
    },

    /** Take this window's workspace list and active workspace from Rust after another
     *  window changed them (a workspace or tab moved in or out — `windowMove.ts`). Not
     *  `load()`: that re-seeds the reattach set and every per-window store. */
    applyWindowData(data: { workspaces: Workspace[]; active_workspace_id: string | null }) {
      if (activeWorkspaceId && data.active_workspace_id !== activeWorkspaceId) {
        const updated = new Map(lastSwitchedAt);
        updated.set(activeWorkspaceId, Date.now());
        lastSwitchedAt = updated;
      }
      workspaces = data.workspaces;
      activeWorkspaceId = data.active_workspace_id;
    },

    async splitPane(workspaceId: string, targetPaneId: string, direction: SplitDirection) {
      const pane = await commands.splitPane(workspaceId, targetPaneId, direction);
      // Reload workspace to get updated split_root from backend
      const data = await commands.getWindowData();
      const freshWs = data.workspaces.find(w => w.id === workspaceId);
      if (freshWs) {
        const idx = workspaces.findIndex(w => w.id === workspaceId);
        if (idx >= 0) workspaces[idx] = freshWs;
      }
      return pane;
    },

    /**
     * Split a pane and boot a *forked* agent session into the new tab — the core spawn for
     * Agent Bridge. The new tab runs the runtime's one-shot fork command via `splitCtx.launchCommand`
     * in the target's cwd (and SSH context if remote), giving an isolated peer with the target
     * session's full context without disturbing the original. Returns { newPaneId, newTabId } so the
     * caller can register the bridge, or null if this runtime cannot fork.
     *
     * The command MUST come from the runtime's adapter. It was hardcoded to Claude's
     * `--fork-session` form, which was invisible while Codex could not be picked as a fork
     * target and became a broken spawn the moment it could (review C6).
     *
     * Ordering matters: the split context, auto-resume cwd/SSH context, and runtime must be set
     * on the backend BEFORE the reactive `workspaces` array updates (which mounts the new
     * TerminalPane and consumes the context). So we use the low-level
     * `commands.splitPane` and refresh the store last — mirroring
     * `splitPaneWithScrollback`.
     */
    async forkSessionIntoSplit(
      workspaceId: string,
      sourcePaneId: string,
      target: { sessionId: string; runtime: AgentRuntime; cwd: string | null; sshCommand: string | null; remoteCwd: string | null },
      tabName: string,
      direction: SplitDirection = 'horizontal',
    ): Promise<{ newPaneId: string; newTabId: string } | null> {
      // Refuse before splitting: a runtime with no fork would otherwise get a pane that
      // boots someone else's command.
      const forkCommand = getAdapter(target.runtime).buildForkCommand(target.sessionId, {
        bypassHookTrust: preferencesStore.codexHooks && preferencesStore.codexHooksBypassTrust,
      });
      if (!forkCommand) {
        logError(`forkSessionIntoSplit: ${target.runtime} cannot fork a session`);
        return null;
      }

      const newPane = await commands.splitPane(workspaceId, sourcePaneId, direction);
      const newTabId = newPane.tabs[0]?.id;
      if (!newTabId) return null;

      await commands.renameTab(workspaceId, newPane.id, newTabId, tabName, true);
      // Persist cwd / ssh / remoteCwd context so `handleEnableAutoResume` preserves them once the
      // forked agent reports its own session id (before remote OSC 7 may arrive), WITHOUT writing
      // the one-shot `forkCommand` into `auto_resume_command` or leaving `auto_resume_enabled`
      // armed (`Tab::new` defaults it to `true`). Otherwise a hooks-off or `codex_auto_resume =
      // false` fork would either re-fork on reload or show a false auto-resume badge.
      await commands.setTabAutoResumeContext(
        workspaceId, newPane.id, newTabId,
        target.cwd, target.sshCommand, target.remoteCwd,
        null, false, true,
      );
      await commands.setTabAutoResumeEnabled(workspaceId, newPane.id, newTabId, false);
      // Claim the forked tab's runtime durably before refreshing the store so Rust-side lookups
      // and any concurrent getWindowData() refresh see target.runtime immediately (matching
      // newConversationFrom / openAgentTab).
      await commands.setTabRuntime(workspaceId, newPane.id, newTabId, target.runtime);

      // Run the one-shot fork command on mount via splitCtx.launchCommand (works for both local
      // and SSH tabs after bridge setup). `agentState` sets `auto_resume_command` once the fork's
      // own session id arrives and auto-resume is enabled for this runtime.
      terminalsStore.setSplitContext(newTabId, {
        cwd: target.cwd,
        sshCommand: target.sshCommand,
        remoteCwd: target.remoteCwd,
        launchCommand: forkCommand,
      });

      // Refresh store LAST → mounts the new pane with context + runtime already in place.
      const data = await commands.getWindowData();
      const freshWs = data.workspaces.find(w => w.id === workspaceId);
      if (freshWs) {
        const idx = workspaces.findIndex(w => w.id === workspaceId);
        if (idx >= 0) workspaces[idx] = freshWs;
      }
      return { newPaneId: newPane.id, newTabId };
    },

    /** Split a pane and open a file in the new one (Files "Open to the Side" when the
     *  workspace has a single pane). Returns the new editor tab's id. */
    async openEditorInNewSplit(workspaceId: string, sourcePaneId: string, fileInfo: EditorFileInfo, direction: SplitDirection = 'horizontal') {
      const newPane = await commands.splitPane(workspaceId, sourcePaneId, direction, null, fileInfo);
      const data = await commands.getWindowData();
      const freshWs = data.workspaces.find(w => w.id === workspaceId);
      if (freshWs) {
        const idx = workspaces.findIndex(w => w.id === workspaceId);
        if (idx >= 0) workspaces[idx] = freshWs;
      }
      return newPane.tabs[0]?.id ?? null;
    },

    async splitPaneWithContext(workspaceId: string, sourcePaneId: string, sourceTabId: string, direction: SplitDirection) {
      // Look up source tab to determine its type
      const ws_current = workspaces.find(w => w.id === workspaceId);
      const sourcePane = ws_current?.panes.find(p => p.id === sourcePaneId);
      const sourceTab = sourcePane?.tabs.find(t => t.id === sourceTabId);

      // Editor tab: create a duplicate editor pane (no terminal context needed)
      if (sourceTab?.tab_type === 'editor' && sourceTab.editor_file) {
        const newPane = await commands.splitPane(workspaceId, sourcePaneId, direction, null, sourceTab.editor_file);

        // Copy notes
        const newTabId = newPane.tabs[0]?.id;
        if (newTabId) {
          if (preferencesStore.cloneNotes && sourceTab.notes) {
            await commands.setTabNotes(workspaceId, newPane.id, newTabId, sourceTab.notes);
          }
          if (preferencesStore.cloneNotes && sourceTab.notes_mode) {
            await commands.setTabNotesMode(workspaceId, newPane.id, newTabId, sourceTab.notes_mode);
          }
        }

        // Reload workspace to get updated split_root
        const data = await commands.getWindowData();
        const freshWsEditor = data.workspaces.find(w => w.id === workspaceId);
        if (freshWsEditor) {
          const idx = workspaces.findIndex(w => w.id === workspaceId);
          if (idx >= 0) workspaces[idx] = freshWsEditor;
        }
        return newPane;
      }

      // Terminal tab: gather context from the source terminal
      const instance = terminalsStore.get(sourceTabId);
      let scrollback: string | null = null;
      let cwd: string | null = null;
      let sshCommand: string | null = null;

      if (instance) {
        // Serialize current scrollback
        if (preferencesStore.cloneScrollback) {
          try {
            const bytes = await commands.serializeTerminal(instance.ptyId);
            scrollback = new TextDecoder().decode(new Uint8Array(bytes));
          } catch (e) {
            logError(`Failed to serialize scrollback for split: ${e}`);
          }
        }

        // Get PTY info (cwd + SSH detection)
        if (preferencesStore.cloneCwd || preferencesStore.cloneSsh) {
          try {
            const info = await commands.getPtyInfo(instance.ptyId);
            cwd = preferencesStore.cloneCwd ? info.cwd : null;
            sshCommand = preferencesStore.cloneSsh ? info.foreground_command : null;
          } catch (e) {
            // PTY may already be gone — fall through with null
          }
        }
      }

      // 2. Create split (with scrollback pre-populated on new tab)
      const newPane = await commands.splitPane(workspaceId, sourcePaneId, direction, scrollback);

      // 2b. Name the new pane and tab properly
      const paneCount = (ws_current?.panes.length ?? 0) + 1; // +1 for the newly created pane
      await commands.renamePane(workspaceId, newPane.id, `Pane ${paneCount}`);

      const newTabId = newPane.tabs[0]?.id;
      if (sourceTab && newTabId) {
        const tabName = sourceTab.custom_name && ws_current && preferencesStore.numberDuplicatedTabs
          ? nextDuplicateName(sourceTab.name, allTabNames(ws_current))
          : sourceTab.name;
        await commands.renameTab(workspaceId, newPane.id, newTabId, tabName, sourceTab.custom_name);

        // Overlord exemption is a property of the work, so the split keeps it. This is the
        // Cmd+D path, a second field-by-field copy list beside duplicateTab's — a clone that
        // came back supervised is the exemption silently failing on the most common fork.
        if (sourceTab.overlord_exempt) {
          await commands.setTabOverlordExempt(workspaceId, newPane.id, newTabId, true);
        }
        // So is a mute: a split of a muted agent that started notifying would be the mute
        // failing on the most common fork.
        if (sourceTab.muted) {
          await commands.setTabMuted(workspaceId, newPane.id, newTabId, true);
        }

        // Copy notes
        if (preferencesStore.cloneNotes && sourceTab.notes) {
          await commands.setTabNotes(workspaceId, newPane.id, newTabId, sourceTab.notes);
        }
        if (preferencesStore.cloneNotes && sourceTab.notes_mode) {
          await commands.setTabNotesMode(workspaceId, newPane.id, newTabId, sourceTab.notes_mode);
        }

        // Copy trigger variables
        if (preferencesStore.cloneVariables) {
          const srcVars = getVariables(sourceTabId);
          if (srcVars && srcVars.size > 0) {
            const plain: Record<string, string> = {};
            for (const [k, v] of srcVars) plain[k] = v;
            await commands.setTabTriggerVariables(workspaceId, newPane.id, newTabId, plain).catch(e =>
              logError(`Failed to copy trigger variables: ${e}`)
            );
          }
        }

        // Copy auto-resume settings
        if (preferencesStore.cloneAutoResume && (sourceTab.auto_resume_cwd || sourceTab.auto_resume_ssh_command || sourceTab.auto_resume_command)) {
          await this.setTabAutoResumeContext(
            workspaceId, newPane.id, newTabId,
            sourceTab.auto_resume_cwd,
            sourceTab.auto_resume_ssh_command,
            sourceTab.auto_resume_remote_cwd,
            sourceTab.auto_resume_command,
            sourceTab.auto_resume_pinned,
          );
        }
      }
      if (newTabId) {
        if (preferencesStore.cloneHistory) {
          try {
            await commands.copyTabHistory(sourceTabId, newTabId);
          } catch (e) {
            logError(`Failed to copy tab history: ${e}`);
          }
        }

        // 4. Store split context for the new TerminalPane to consume on mount
        if (preferencesStore.cloneCwd || preferencesStore.cloneSsh) {
          // OSC 7 gives the most accurate cwd (works for both local and remote shells)
          const oscState = terminalsStore.getOsc(sourceTabId);
          const osc7Cwd = oscState?.cwd ?? null;
          const promptCwd = oscState?.promptCwd ?? null;

          let remoteCwd: string | null = null;
          if (sshCommand) {
            // SSH active: OSC 7 may be stale (from the local shell before SSH started)
            // or updated by the remote shell. Compare with the lsof-reported local cwd:
            // if they match, OSC 7 is stale → fall back to promptCwd then buffer scan.
            const isOsc7Stale = osc7Cwd === cwd;
            const osc7RemoteCwd = (osc7Cwd && !isOsc7Stale) ? osc7Cwd : null;
            remoteCwd = osc7RemoteCwd ?? promptCwd ?? (instance ? await extractRemoteCwd(instance.ptyId) : null);
          } else if (preferencesStore.cloneCwd) {
            // No SSH: OSC 7 reports local cwd, can supplement lsof
            cwd = cwd ?? osc7Cwd;
          }

          if (cwd || sshCommand) {
            terminalsStore.setSplitContext(newTabId, { cwd, sshCommand, remoteCwd });
          }
        }
      }

      // 5. Reload workspace to get updated split_root
      const data = await commands.getWindowData();
      const freshWsSplit = data.workspaces.find(w => w.id === workspaceId);
      if (freshWsSplit) {
        const idx = workspaces.findIndex(w => w.id === workspaceId);
        if (idx >= 0) workspaces[idx] = freshWsSplit;
      }
      return newPane;
    },

    async deletePane(workspaceId: string, paneId: string) {
      // Rust refuses this while the app is shutting down (commands/workspace.rs
      // `begin_shutdown`); see deleteTab for why the frontend refuses too.
      if (terminalsStore.shuttingDown) {
        logWarn(`deletePane: refused pane ${paneId} — the app is shutting down`);
        return;
      }
      // The pane's tabs go without passing through deleteTab — including the common case, the
      // last tab of a split pane closed with Cmd+W (closeTabOrPane) or by its shell exiting.
      const doomed = workspaces.find(w => w.id === workspaceId)?.panes.find(p => p.id === paneId)?.tabs ?? [];
      await commands.deletePane(workspaceId, paneId);
      for (const t of doomed) logDroppedFollowUps(t, 'closed with its pane');
      // Reload workspace to get updated split_root from backend
      const data = await commands.getWindowData();
      const freshWsPane = data.workspaces.find(w => w.id === workspaceId);
      if (freshWsPane) {
        const idx = workspaces.findIndex(w => w.id === workspaceId);
        if (idx >= 0) workspaces[idx] = freshWsPane;
      }
      // Clear after the pane is removed from `workspaces` so a restore-queue
      // step cannot re-mark a doomed tab during the getWindowData() round-trip.
      for (const t of doomed) terminalsStore.clearPreserveOrderOnWake(t.id);
    },

    async renamePane(workspaceId: string, paneId: string, name: string) {
      await commands.renamePane(workspaceId, paneId, name);
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes.find(p => p.id === paneId);
      if (pane) pane.name = name;
    },

    async setActivePane(workspaceId: string, paneId: string) {
      await commands.setActivePane(workspaceId, paneId);
      const ws = workspaces.find(w => w.id === workspaceId);
      if (ws) ws.active_pane_id = paneId;
      // The visible active tab changes when the pane changes — record it
      // so Cmd+[/] can step back through pane switches.
      const pane = ws?.panes.find(p => p.id === paneId);
      if (pane?.active_tab_id) {
        const { navHistoryStore } = await import('$lib/stores/navHistory.svelte');
        navHistoryStore.push({ workspaceId, paneId, tabId: pane.active_tab_id });
      }
    },

    /** `service`: the tab is born bound to that stack row (a service copy or a run-queue job),
     *  hidden and never active — the one kind of new tab a Hive's workspace takes. */
    async createTab(workspaceId: string, paneId: string, name: string, options?: { append?: boolean; background?: boolean; context?: SplitContext; service?: { id: string; target?: string | null } }) {
      // Rust refuses it too (hive::refuse_tab_create): it would be a live shell behind the Hive view.
      if (workspaces.find(w => w.id === workspaceId)?.hive && !options?.service) throw new Error(HIVE_NO_NEW_TABS);
      const previousActiveTabId = workspaces.flatMap(w => w.panes).find(p => p.id === paneId)?.active_tab_id ?? undefined;
      const afterTabId = options?.append ? undefined : previousActiveTabId;
      const tab = await commands.createTab(workspaceId, paneId, name, afterTabId, undefined, options?.service?.id, options?.service?.target || undefined);
      // `background`: the tab exists but the pane keeps showing what it showed (a stack
      // service starting behind the user's work — docs/stack.md §4). Rust's create_tab
      // made the new tab active, so put the previous one back before the mirror sees it.
      // A pane holding only service tabs has no active tab to put back — a legal state since
      // they left the strip (docs/stack.md §7). Rust's `create_tab` has made the new tab
      // active; nothing can correct that here, because the new tab is still an ordinary one.
      // `setTabServiceId` re-applies the invariant at the moment it stops being one. A tab
      // born bound was never made active.
      if (options?.background && previousActiveTabId && !options?.service) {
        await commands.setActiveTab(workspaceId, paneId, previousActiveTabId).catch(() => {});
      }

      // Open the new tab at the host/cwd of the previous (active) tab — the
      // tab the user was on when they opened the new one. We no longer survey
      // the whole workspace for a "most common" setup; inheriting from the
      // immediate sibling matches the user's mental model and avoids pinning
      // every new tab to whichever directory happens to be the majority.
      const ws = workspaces.find(w => w.id === workspaceId);
      // A caller that knows where the tab belongs (the share wizard's clone tabs) says so;
      // inheriting from the previous tab would be a guess about something already known.
      if (options?.context) {
        terminalsStore.setSplitContext(tab.id, options.context);
      } else if (ws) {
        const activePane = ws.panes.find(p => p.id === paneId);
        const activeTabId = activePane?.active_tab_id;
        const activeTab = activePane?.tabs.find(t => t.id === activeTabId);

        let best: { cwd: string | null; sshCommand: string | null; remoteCwd: string | null } | null = null;

        if (activeTab?.tab_type === 'terminal') best = await placeOfTerminalTab(activeTab);

        // Fallback: if there's no usable previous tab (the active tab is not a
        // terminal, the pane is empty, or it's a fresh terminal that hasn't
        // reported a cwd/host yet), inherit the most common host/cwd among the
        // workspace's SUSPENDED terminal tabs, read from their persisted
        // restore_*/auto_resume_* fields. Live siblings are intentionally not
        // counted — among live tabs only the active one is considered.
        if (!best || (!best.cwd && !best.sshCommand)) {
          const setupCounts = new Map<string, { count: number; cwd: string | null; sshCommand: string | null; remoteCwd: string | null }>();
          for (const p of ws.panes) {
            for (const t of p.tabs) {
              if (t.tab_type !== 'terminal') continue;
              // Suspended = no live PTY registered in the terminals store.
              if (terminalsStore.get(t.id)) continue;
              const ssh = t.auto_resume_ssh_command || t.restore_ssh_command || null;
              const remoteCwd = ssh ? (t.auto_resume_remote_cwd ?? t.restore_remote_cwd ?? null) : null;
              const localCwd = t.auto_resume_cwd ?? t.restore_cwd ?? t.last_cwd ?? null;
              if (!ssh && !localCwd) continue;
              const key = ssh ? `ssh\0${ssh}\0${remoteCwd ?? ''}` : `local\0${localCwd}`;
              const existing = setupCounts.get(key);
              if (existing) {
                existing.count++;
              } else {
                setupCounts.set(key, { count: 1, cwd: localCwd, sshCommand: ssh, remoteCwd });
              }
            }
          }
          // Most common wins; ties resolve to the first-seen (insertion order).
          let bestCount = 0;
          for (const entry of setupCounts.values()) {
            if (entry.count > bestCount) { best = entry; bestCount = entry.count; }
          }
        }

        if (best && (best.cwd || best.sshCommand)) {
          terminalsStore.setSplitContext(tab.id, { cwd: best.cwd, sshCommand: best.sshCommand, remoteCwd: best.remoteCwd });
        }
      }

      const wsForTab = workspaces.find(w => w.id === workspaceId);
      const paneForTab = wsForTab?.panes.find(p => p.id === paneId);
      if (paneForTab) {
        const insertIdx = tabInsertIndex(paneForTab.tabs, afterTabId);
        paneForTab.tabs.splice(insertIdx, 0, tab);
        terminalsStore.markSpawning(tab.id);
        if (!options?.background && !options?.service) {
          const { navHistoryStore } = await import('$lib/stores/navHistory.svelte');
          paneForTab.active_tab_id = tab.id;
          navHistoryStore.push({ workspaceId, paneId, tabId: tab.id });
        }
      }
      return tab;
    },

    /** Where a terminal tab lives (`placeOfTerminalTab`), for opening another tab there. */
    async placeOfTab(tabId: string) {
      const tab = workspaces.flatMap(w => w.panes).flatMap(p => p.tabs).find(t => t.id === tabId);
      return tab?.tab_type === 'terminal' ? placeOfTerminalTab(tab) : null;
    },

    async createEditorTab(workspaceId: string, paneId: string, name: string, fileInfo: EditorFileInfo, insertAfterTabId?: string) {
      // Insert after specified tab, or after the currently active tab
      const pane = workspaces.flatMap(w => w.panes).find(p => p.id === paneId);
      const afterTabId = insertAfterTabId ?? pane?.active_tab_id ?? undefined;
      const tab = await commands.createEditorTab(workspaceId, paneId, name, fileInfo, afterTabId);
      const wsForEditor = workspaces.find(w => w.id === workspaceId);
      const paneForEditor = wsForEditor?.panes.find(p => p.id === paneId);
      if (paneForEditor) {
        const insertIdx = tabInsertIndex(paneForEditor.tabs, afterTabId);
        paneForEditor.tabs.splice(insertIdx, 0, tab);
        const { navHistoryStore } = await import('$lib/stores/navHistory.svelte');
        paneForEditor.active_tab_id = tab.id;
        navHistoryStore.push({ workspaceId, paneId, tabId: tab.id });
      }
      return tab;
    },

    async createDiffTab(workspaceId: string, paneId: string, name: string, diffContext: DiffContext, afterTabId?: string | null) {
      const pane = workspaces.flatMap(w => w.panes).find(p => p.id === paneId);
      const resolvedAfter = afterTabId ?? pane?.active_tab_id ?? null;
      const tab = await commands.createDiffTab(workspaceId, paneId, name, diffContext, resolvedAfter);
      const wsForDiffTab = workspaces.find(w => w.id === workspaceId);
      const paneForDiffTab = wsForDiffTab?.panes.find(p => p.id === paneId);
      if (paneForDiffTab) {
        const insertIdx = tabInsertIndex(paneForDiffTab.tabs, resolvedAfter);
        paneForDiffTab.tabs.splice(insertIdx, 0, tab);
        const { navHistoryStore: navHistory } = await import('$lib/stores/navHistory.svelte');
        paneForDiffTab.active_tab_id = tab.id;
        navHistory.push({ workspaceId, paneId, tabId: tab.id });
      }
      return tab;
    },

    async deleteTab(workspaceId: string, paneId: string, tabId: string) {
      // Rust refuses the delete while the app is shutting down (commands/workspace.rs
      // `begin_shutdown`), so refuse here BEFORE the side effects below: releasing the tasks,
      // tearing down bridge/mesh and migrating notes would all persist, and the tab would come
      // back on the next launch stripped of them. Only reachable while still running if a
      // Windows install failed after the flush; the updater has told the human to quit.
      if (terminalsStore.shuttingDown) {
        logWarn(`deleteTab: refused tab ${tabId} — the app is shutting down`);
        return;
      }
      // Tear down any agent bridge on this tab BEFORE it's removed from state, so the
      // surviving partner isn't left "bridged to a ghost" (a dangling bridge to a
      // closed tab would hide the survivor from the Agent Bridge picker).
      //
      // PERMANENT-REMOVAL ONLY: deleteTab is the genuine-close path — Cmd+W, the ×
      // button, or the shell itself exiting (pty-close → deleteTab). It is NOT reached
      // when a tab merely goes inactive, so the bridge correctly survives all of:
      //   • suspend        — suspendTab keeps the tab; pty-close is gated by isTabSuspending
      //   • app quit       — pty-close returns early on terminalsStore.shuttingDown
      //   • restart/resume — tabs reload from persisted state; rehydrate() rebuilds the
      //                      bridge, and a dormant partner just queues until it resumes
      //   • reload / move  — go through commands.deleteTab / atomic move, not this path
      // A session ENDING (Claude exits to its shell) is not a tab delete either — that
      // only suspends delivery; the bridge re-binds when the agent re-inits. We clear
      // the durable pairing here precisely because the tab is gone for good.
      //
      // Dynamic import avoids a static cycle (agentBridge imports this store).
      import('$lib/stores/agentBridge.svelte').then(m => m.agentBridgeStore.handleTabClosed(tabId)).catch(() => {});
      import('$lib/stores/agentMesh.svelte').then(m => m.agentMeshStore.handleTabClosed(tabId)).catch(() => {});
      // Release this tab's unfinished tasks back to the project backlog (docs/tasks.md).
      // Same permanent-removal reasoning as the bridge teardown above: a reload is
      // duplicate-then-close, so the replacement tab has a NEW id and would otherwise fail
      // to recognize its own list and create a second copy of every item. Unassigned rows
      // are reclaimable by title, so the resumed agent picks its work back up.
      afterTabMovesSettled(() => tasksStore.releaseTab(tabId));
      // Its follow-ups go with it — there is nothing left to deliver them to. Say so: an
      // agent that scheduled one and never heard back has to be distinguishable from one that
      // never scheduled it (docs/follow-ups.md §3, §6.3). Logged HERE, not in Rust delete_tab,
      // because reload removes its original through that command too and would log a false
      // drop every time — and a reload has already moved them to the replacement.
      logDroppedFollowUps(
        workspaces.find(w => w.id === workspaceId)?.panes.find(p => p.id === paneId)?.tabs.find(t => t.id === tabId),
        'closed',
      );

      // If closing a diff tab with a pending Claude request, respond with rejection
      // so Claude Code doesn't hang waiting for accept/reject.
      const wsForDiff = workspaces.find(w => w.id === workspaceId);
      const paneForDiff = wsForDiff?.panes.find(p => p.id === paneId);
      const diffTab = paneForDiff?.tabs.find(t => t.id === tabId);
      if (diffTab?.tab_type === 'diff' && diffTab.diff_context?.request_id) {
        commands.claudeCodeRespond(diffTab.diff_context.request_id, { result: 'DIFF_REJECTED' }).catch(() => {});
      }

      // Migrate tab notes to workspace if enabled
      if (preferencesStore.migrateTabNotes) {
        const ws = workspaces.find(w => w.id === workspaceId);
        const pane = ws?.panes.find(p => p.id === paneId);
        const tab = pane?.tabs.find(t => t.id === tabId);
        if (tab?.notes?.trim()) {
          try {
            const note = await commands.addWorkspaceNote(workspaceId, tab.notes, tab.notes_mode ?? null);
            if (ws) {
              ws.workspace_notes = [...ws.workspace_notes, note];
            }
          } catch (e) {
            logError(`Failed to migrate tab notes: ${e}`);
          }
        }
      }
      await commands.deleteTab(workspaceId, paneId, tabId);
      const { navHistoryStore } = await import('$lib/stores/navHistory.svelte');
      terminalsStore.clearPreserveOrderOnWake(tabId);
      const wsForDelete = workspaces.find(w => w.id === workspaceId);
      const paneForDelete = wsForDelete?.panes.find(p => p.id === paneId);
      if (paneForDelete) {
        const oldIndex = paneForDelete.tabs.findIndex(t => t.id === tabId);
        if (oldIndex >= 0) paneForDelete.tabs.splice(oldIndex, 1);
        if (paneForDelete.active_tab_id === tabId) {
          selectActiveTabAfterRemoval(workspaceId, paneForDelete, tabId, oldIndex >= 0 ? oldIndex : 0, navHistoryStore);
          return;
        }
      }
      navHistoryStore.removeTab(tabId);
    },

    /** Close a tab, and take its pane with it when nothing is left to show. The three
     *  entry points that close a tab (the × button, Cmd+W, and a shell that exited) all
     *  need this same arithmetic, and it stopped being `pane.tabs.length > 1` when stack
     *  service tabs became invisible (docs/stack.md §7): they inflate the count while
     *  showing nothing, and handing their pane to `deletePane` would kill their PTYs with
     *  no stack teardown. A pane that still runs services therefore stays, showing its
     *  empty state, until the human stops them. */
    async closeTabOrPane(workspaceId: string, paneId: string, tabId: string) {
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes.find(p => p.id === paneId);
      if (!ws || !pane) return;
      // The pane goes only when NOTHING is left in it — a remaining service tab counts,
      // even though the strip will look empty.
      const remaining = pane.tabs.filter(t => t.id !== tabId);
      if (remaining.length > 0 || ws.panes.length <= 1) {
        await this.deleteTab(workspaceId, paneId, tabId);
        return;
      }
      await this.deletePane(workspaceId, paneId);
    },

    async suspendTab(workspaceId: string, paneId: string, tabId: string) {
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes.find(p => p.id === paneId);
      const tab = pane?.tabs.find(t => t.id === tabId);
      if (!tab) return;

      // Opened before its turn in a restore, it still has an entry there that would start it again.
      restoreQueue.drop([tabId]);
      const instance = terminalsStore.get(tabId);
      if (!instance) return; // Already suspended

      // Gather context before killing
      let cwd: string | null = null;
      let sshCommand: string | null = null;
      let remoteCwd: string | null = null;

      try {
        const info = await commands.getPtyInfo(instance.ptyId);
        cwd = info.cwd;
        sshCommand = info.foreground_command;
      } catch { /* PTY may already be gone */ }

      if (sshCommand) {
        const oscState = terminalsStore.getOsc(tabId);
        const osc7Cwd = oscState?.cwd ?? null;
        const promptCwd = oscState?.promptCwd ?? null;
        const isOsc7Stale = osc7Cwd === cwd;
        const osc7RemoteCwd = (osc7Cwd && !isOsc7Stale) ? osc7Cwd : null;
        remoteCwd = osc7RemoteCwd ?? promptCwd ?? null;
      }

      // Save scrollback, then kill PTY
      try {
        await commands.saveTerminalScrollback(instance.ptyId, tabId);
      } catch { /* best effort */ }

      // Detach SSH MCP bridge — refcounted on the Rust side, so other tabs
      // sharing the tunnel keep it alive; suspended tab is removed from tab_ids.
      await disableBridge(tabId).catch(() => {});

      // Guard the pty-close listener from deleting this tab
      suspendingTabIds.add(tabId);
      try {
        await commands.killTerminal(instance.ptyId).catch(() => {});
      } finally {
        // Clear after a short delay to let the pty-close event fire and be ignored
        setTimeout(() => suspendingTabIds.delete(tabId), 2000);
      }
      terminalsStore.unregister(tabId);

      // Clear pty_id and save restore context on backend
      await commands.suspendTab(workspaceId, paneId, tabId, cwd, sshCommand, remoteCwd);

      // Update local state
      tab.pty_id = null;
      tab.restore_cwd = savedCwd(tabId, cwd); // as the command saved it (relocateFallback.ts)
      tab.restore_ssh_command = sshCommand;
      tab.restore_remote_cwd = remoteCwd;
      tab.suspended_at = new Date().toISOString();

      // Show resume prompt in the pane if this tab is active, and destroy the
      // TerminalPane component so it re-mounts (and re-spawns the PTY) when resumed.
      if (pane?.active_tab_id === tabId) {
        pendingResumePanes.add(paneId);
      }
      window.dispatchEvent(new CustomEvent<string[]>('deactivate-tabs', { detail: [tabId] }));
    },

    /**
     * Reflect a `mark_tabs_suspended` backend call in local state: clear the
     * stale pty_id and stamp suspended_at so the tab bar shows these tabs dimmed
     * with an idle age. Used by session restore to give tabs that weren't live
     * at the last shutdown their proper suspended status. (Backend persists; this
     * only updates the in-memory reactive copy.)
     */
    markTabsSuspendedLocal(marks: { tabId: string; suspendedAt: string }[]) {
      const byId = new Map(marks.map(m => [m.tabId, m.suspendedAt]));
      for (const ws of workspaces) {
        for (const pane of ws.panes) {
          for (const tab of pane.tabs) {
            const ts = byId.get(tab.id);
            if (ts && (tab.tab_type === 'terminal' || !tab.tab_type)) {
              tab.pty_id = null;
              tab.suspended_at = ts;
            }
          }
        }
      }
    },

    async archiveTab(workspaceId: string, paneId: string, tabId: string, displayName: string) {
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes.find(p => p.id === paneId);
      const tab = pane?.tabs.find(t => t.id === tabId);
      if (!tab) return;
      // Archiving lifts a tab out of the pane tree, which would kill a running service and
      // strand its binding — `restoreArchivedTab` does not re-bind (docs/stack.md §7).
      if (isServiceTab(tab)) return;

      // Gather context (terminal-specific for terminal tabs, null for editor/diff)
      let scrollback: string | null = null;
      let cwd: string | null = null;
      let sshCommand: string | null = null;
      let remoteCwd: string | null = null;

      if (tab.tab_type === 'terminal') {
        const ctx = await this._gatherTabContext(tabId);
        scrollback = ctx.scrollback;
        cwd = ctx.cwd;
        sshCommand = ctx.sshCommand;

        // Detect remote cwd
        if (sshCommand) {
          const oscState = terminalsStore.getOsc(tabId);
          const osc7Cwd = oscState?.cwd ?? null;
          const promptCwd = oscState?.promptCwd ?? null;
          const isOsc7Stale = osc7Cwd === cwd;
          const osc7RemoteCwd = (osc7Cwd && !isOsc7Stale) ? osc7Cwd : null;
          remoteCwd = osc7RemoteCwd ?? promptCwd ?? null;
        }

        // Nothing to read from a tab whose terminal is already gone — `_gatherTabContext`
        // returns nulls for all three — and archive_tab assigns them unconditionally, so
        // archiving a SUSPENDED tab used to overwrite the cwd and ssh command that suspending
        // it had just saved. Restoring it then gave you a local shell in the default
        // directory, which is precisely what the restore context exists to prevent.
        if (!terminalsStore.get(tabId)) {
          cwd = tab.restore_cwd ?? null;
          sshCommand = tab.restore_ssh_command ?? null;
          remoteCwd = tab.restore_remote_cwd ?? null;
        }
      }

      // Skip note migration — archived tabs preserve their notes and restore them intact

      // Patch the mirror BEFORE the invoke, with nothing awaited in between. This store
      // persists whole lists, and Tauri runs these sync commands in the order the webview
      // sent them — so a `commit()` issued after this point carries the post-move list and
      // lands after archive_tab, which is correct. Patching AFTER the await left the mirror
      // stale for the whole flight of archive_tab: a commit sent in that window wrote the
      // pre-move list straight back, leaving the rows in `Workspace.tasks` AND on the
      // archived record, which restore then turns into two rows with one id.
      const movedTasks = tasksStore.applyTabArchive(workspaceId, tabId);
      try {
        await commands.archiveTab(workspaceId, paneId, tabId, displayName, scrollback, cwd, sshCommand, remoteCwd);
      } catch (e) {
        // The mirror now says something Rust never did. Take the backend's word for it.
        await tasksStore.rehydrate();
        throw e;
      }
      const { navHistoryStore } = await import('$lib/stores/navHistory.svelte');

      // Build the archived tab object for local state
      const archivedTab: Tab = {
        ...tab,
        archived_name: displayName,
        pty_id: null,
        scrollback,
        restore_cwd: savedCwd(tabId, cwd),
        restore_ssh_command: sshCommand,
        restore_remote_cwd: remoteCwd,
        archived_at: new Date().toISOString(),
        // The rows Rust just parked on this record. Spreading the LIVE tab gave the local
        // copy no `archived_tasks` — a live tab never has any — so `parkedTaskIds` stayed
        // empty and every dependency on a row archived this session read as met until the
        // next app start re-read the archive from disk. The fix that was inert.
        archived_tasks: movedTasks,
      };

      // Update local state
      terminalsStore.clearPreserveOrderOnWake(tabId);
      if (!ws) {
        navHistoryStore.removeTab(tabId);
        return;
      }
      ws.archived_tabs.push(archivedTab);
      const archivePane = ws.panes.find(p => p.id === paneId);
      if (archivePane) {
        const oldIndex = archivePane.tabs.findIndex(t => t.id === tabId);
        if (oldIndex >= 0) archivePane.tabs.splice(oldIndex, 1);
        if (archivePane.active_tab_id === tabId) {
          selectActiveTabAfterRemoval(workspaceId, archivePane, tabId, oldIndex >= 0 ? oldIndex : 0, navHistoryStore);
          return;
        }
      }
      navHistoryStore.removeTab(tabId);
    },

    async restoreArchivedTab(workspaceId: string, tabId: string) {
      const ws = workspaces.find(w => w.id === workspaceId);
      if (!ws) return;
      if (ws.hive) throw new Error("A tab can't be restored into a Hive.");

      // Find active pane
      const pane = ws.panes.find(p => p.id === ws.active_pane_id) ?? ws.panes[0];
      if (!pane) return;

      const tab = await commands.restoreArchivedTab(workspaceId, pane.id, tabId);
      // Its rows came back with it, carried on the returned tab so this can be synchronous
      // for the same reason as the archive side.
      tasksStore.applyTabRestore(workspaceId, tab.archived_tasks ?? []);
      tab.archived_tasks = undefined; // transport only; a live tab never carries these

      // Migrate old auto-resume command if needed (archived tabs skip the startup migration)
      const OLD_PATTERNS = [
        'if [ -n "%claudeSessionId" ]; then claude --resume %claudeSessionId; elif [ -n "%claudeResumeCommand" ]; then %claudeResumeCommand; else claude --continue; fi',
        "if [ -n '%claudeSessionId' ]; then claude --resume %claudeSessionId; elif [ -n '%claudeResumeCommand' ]; then eval %claudeResumeCommand; else claude --continue; fi",
        'claude --resume %claudeSessionId "/aiterm init"',
      ];
      const OLD_PATTERN_REGEXES = [
        /^if \[ -n ['"].*['"] \]; then claude --resume .*; elif \[ -n ['"].*['"] \]; then (eval )?.*; else claude --continue; fi$/,
        /^claude --resume \S+ "\/aiterm init"$/,
      ];
      const arCmd = tab.auto_resume_command;
      if (arCmd && arCmd !== CLAUDE_RESUME_COMMAND && (
        OLD_PATTERNS.includes(arCmd) || OLD_PATTERN_REGEXES.some(re => re.test(arCmd))
      )) {
        tab.auto_resume_command = CLAUDE_RESUME_COMMAND;
        tab.auto_resume_remembered_command = CLAUDE_RESUME_COMMAND;
        // Preserve `auto_resume_enabled`: rewriting an old template must not re-arm a disabled tab.
        await commands.setTabAutoResumeContext(
          workspaceId, pane.id, tab.id,
          tab.auto_resume_cwd, tab.auto_resume_ssh_command,
          tab.auto_resume_remote_cwd, tab.auto_resume_command,
          tab.auto_resume_pinned, true,
        );
      }

      // Update local state
      const archIdx = ws.archived_tabs.findIndex(t => t.id === tabId);
      if (archIdx >= 0) ws.archived_tabs.splice(archIdx, 1);
      const activeIdx = pane.active_tab_id
        ? pane.tabs.findIndex(t => t.id === pane.active_tab_id)
        : -1;
      const insertIdx = activeIdx >= 0 ? activeIdx + 1 : 0;
      pane.tabs.splice(insertIdx, 0, tab);
      terminalsStore.markSpawning(tab.id);
      pane.active_tab_id = tab.id;
      import('$lib/stores/agentBridge.svelte').then(m => m.agentBridgeStore.handleTabRestored(tab.id)).catch(() => {});
      // Restore picks this tab's placement (next to the active tab) on purpose;
      // mark it so the active-group promotion effect leaves it there instead of
      // treating it like a resumed-from-suspend tab and moving it to the end.
      terminalsStore.markRestoredFromArchive(tab.id);
      import('$lib/stores/navHistory.svelte').then(m => {
        m.navHistoryStore.push({ workspaceId, paneId: pane.id, tabId });
      });
    },

    // Locate a live tab's (workspace, pane) by id alone — for maiLink phone actions that address a
    // tab without knowing its container. Returns null if it isn't a live tab in this window.
    _locateTab(tabId: string): { workspaceId: string; paneId: string; tab: Tab } | null {
      for (const ws of workspaces) {
        for (const pane of ws.panes) {
          const tab = pane.tabs.find(t => t.id === tabId);
          if (tab) return { workspaceId: ws.id, paneId: pane.id, tab };
        }
      }
      return null;
    },

    /** The periodic restore snapshot (`setTabRestoreContext`) wrote this ssh command for the tab
     *  in Rust, which emits nothing: the mirror follows, so what reads it synchronously (Files'
     *  drag targets and agent strip, `revealInTree`) doesn't keep counting a tab as on a host
     *  long after its ssh ended. Not persisted here: Rust already holds it. */
    noteRestoreSsh(tabId: string, sshCommand: string | null) {
      const tab = this._locateTab(tabId)?.tab;
      if (tab && (tab.restore_ssh_command ?? null) !== sshCommand) tab.restore_ssh_command = sshCommand;
    },

    // maiLink "Archive" — archive a live tab by id (recoverable). Resolves the container and the
    // display label (approximating the tab strip's displayName: an OSC title stands in for a
    // non-custom name), then delegates to the full archiveTab path.
    async archiveTabById(tabId: string) {
      const loc = this._locateTab(tabId);
      if (!loc) return;
      const osc = terminalsStore.getOsc(tabId);
      const name = loc.tab.custom_name ? loc.tab.name : (osc?.title || loc.tab.name);
      await this.archiveTab(loc.workspaceId, loc.paneId, tabId, name);
    },

    // maiLink "Close" — permanently end a live tab by id (destructive; deleteTab kills the PTY,
    // tears down bridges, and removes it with no archive entry).
    async closeTabById(tabId: string) {
      const loc = this._locateTab(tabId);
      if (!loc) return;
      await this.deleteTab(loc.workspaceId, loc.paneId, tabId);
    },

    async deleteArchivedTab(workspaceId: string, tabId: string) {
      // An archived tab holds its follow-ups for delivery on restore; deleting it ends that.
      logDroppedFollowUps(workspaces.find(w => w.id === workspaceId)?.archived_tabs.find(t => t.id === tabId), 'deleted from the archive');
      await commands.deleteArchivedTab(workspaceId, tabId);
      const ws = workspaces.find(w => w.id === workspaceId);
      if (ws) {
        const idx = ws.archived_tabs.findIndex(t => t.id === tabId);
        if (idx >= 0) ws.archived_tabs.splice(idx, 1);
      }
      // A tab archived TODAY carries its rows on its own record, so they died with it above.
      // This covers the ones archived before that changed, whose rows are still sitting in
      // `Workspace.tasks` bound to a tab id that no longer exists anywhere: the panel offers
      // `mine` (this tab) and `unclaimed` (no tab), so they would show in neither, and the
      // claim control that is their only route back is offered only for unclaimed rows —
      // unreadable and undeletable from every surface, visible only in an `elsewhere` count.
      // Here rather than at the call site so the tab strip's delete button is covered too.
      afterTabMovesSettled(() => tasksStore.releaseTab(tabId));
    },

    async reorderTabs(workspaceId: string, paneId: string, tabIds: string[]) {
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes.find(p => p.id === paneId);
      if (pane) {
        const reordered = tabIds
          .map(id => pane.tabs.find(t => t.id === id))
          .filter((t): t is Tab => t !== undefined);
        // As Rust's `reorder_tabs` does: a tab the list leaves out is kept at the end, not dropped.
        const unlisted = pane.tabs.filter(t => !tabIds.includes(t.id));
        pane.tabs.splice(0, pane.tabs.length, ...reordered, ...unlisted);
      }
      await commands.reorderTabs(workspaceId, paneId, tabIds);
    },

    /**
     * Pin/unpin a tab. Pinned tabs cluster at the front of the bar and are exempt
     * from the active/suspended regrouping `group_active_tabs` performs — they hold
     * their (drag-orderable) position regardless of liveness. Display ordering is
     * derived in TerminalTabs; this just persists the flag and updates it locally.
     */
    async setTabPinned(workspaceId: string, paneId: string, tabId: string, pinned: boolean) {
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes.find(p => p.id === paneId);
      const tab = pane?.tabs.find(t => t.id === tabId);
      if (!tab || (tab.pinned ?? false) === pinned) return;
      tab.pinned = pinned;
      await commands.setTabPinned(workspaceId, paneId, tabId, pinned);
    },

    /** maiLink: toggle whether this tab is exposed to the mobile companion as a chat. */
    async setTabMailinkNative(workspaceId: string, paneId: string, tabId: string, mailinkNative: boolean) {
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes.find(p => p.id === paneId);
      const tab = pane?.tabs.find(t => t.id === tabId);
      if (!tab || (tab.mailink_native ?? false) === mailinkNative) return;
      tab.mailink_native = mailinkNative;
      await commands.setTabMailinkNative(workspaceId, paneId, tabId, mailinkNative);
    },

    /** maiLink: hold a tab back from (or restore it to) maiLink while the "make all tabs
     *  available" preference is on. No-op in designate-only mode (uses mailink_native). */
    async setTabMailinkExcluded(workspaceId: string, paneId: string, tabId: string, excluded: boolean) {
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes.find(p => p.id === paneId);
      const tab = pane?.tabs.find(t => t.id === tabId);
      if (!tab || (tab.mailink_excluded ?? false) === excluded) return;
      tab.mailink_excluded = excluded;
      await commands.setTabMailinkExcluded(workspaceId, paneId, tabId, excluded);
    },

    /** Overlord: exempt one tab from supervision, or return it (docs/overlord.md §11). */
    async setTabOverlordExempt(workspaceId: string, paneId: string, tabId: string, exempt: boolean) {
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes.find(p => p.id === paneId);
      const tab = pane?.tabs.find(t => t.id === tabId);
      if (!tab || (tab.overlord_exempt ?? false) === exempt) return;
      tab.overlord_exempt = exempt;
      await commands.setTabOverlordExempt(workspaceId, paneId, tabId, exempt);
    },

    /** Mute one tab, or unmute it (docs/mute.md). */
    async setTabMuted(workspaceId: string, paneId: string, tabId: string, muted: boolean) {
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes.find(p => p.id === paneId);
      const tab = pane?.tabs.find(t => t.id === tabId);
      if (!tab || (tab.muted ?? false) === muted) return;
      tab.muted = muted;
      await commands.setTabMuted(workspaceId, paneId, tabId, muted);
    },

    /** Whether nothing from this tab may notify the human: it is muted, or its workspace is
     *  (docs/mute.md). Mirrors `AppData::tab_muted`. */
    isTabMuted(tabId: string): boolean {
      for (const ws of workspaces) {
        for (const pane of ws.panes) {
          const tab = pane.tabs.find(t => t.id === tabId);
          if (tab) return !!(ws.muted || tab.muted);
        }
      }
      return false;
    },

    /** Bind a tab to a copy of a stack service, or clear it (docs/stack.md §3, §14). One tab
     *  per copy, `(service, target)`: Rust clears the same copy from any other tab in the
     *  workspace in the same write, and the mirror does the same here so the sidebar never
     *  shows two. No target is the service's own folder. */
    async setTabServiceId(workspaceId: string, paneId: string, tabId: string, serviceId: string | null, serviceTarget: string | null = null) {
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes.find(p => p.id === paneId);
      const tab = pane?.tabs.find(t => t.id === tabId);
      const target = serviceId ? (serviceTarget || null) : null;
      if (!ws || !tab || ((tab.service_id ?? null) === serviceId && (tab.service_target ?? null) === target)) return;
      if (serviceId) {
        for (const p of ws.panes) {
          for (const t of p.tabs) {
            if (t.id !== tabId && t.service_id === serviceId && (t.service_target ?? null) === target) {
              t.service_id = null;
              t.service_target = null;
            }
          }
        }
      }
      tab.service_id = serviceId;
      tab.service_target = target;
      await commands.setTabServiceId(workspaceId, paneId, tabId, serviceId, target);
      // Binding is the moment a tab leaves the strip, so it is the moment the invariant can
      // break: `create_tab` made this tab active on the way in, and it was an ordinary tab
      // then — every earlier check passed it (docs/stack.md §7). Re-apply the rule here,
      // where "is it a service tab" is finally true, and take Rust's answer for the mirror
      // because a pane of only services legitimately has no active tab.
      //
      // Unconditional on purpose: the mirror cannot be the test. `createTab({background})`
      // deliberately leaves the mirror's `active_tab_id` alone while Rust makes the new tab
      // active, so the disagreement this repairs is invisible from here. The command is a
      // no-op when the pane's active tab is already an ordinary one, and its answer
      // re-syncs the mirror either way.
      //
      // Both directions: binding takes a tab out of the strip (so the pane must stop
      // pointing at it), and unbinding puts one back (so a pane left with nothing selected
      // can select it).
      const healed = await commands.healPaneActiveTab(workspaceId, paneId).catch(() => undefined);
      if (healed !== undefined && pane) pane.active_tab_id = healed;
    },

    /** Replace a workspace's stack definitions (docs/stack.md §3). The stack store owns
     *  the list; this keeps the mirror and disk in step. */
    async setWorkspaceStack(workspaceId: string, stack: Service[]) {
      const ws = workspaces.find(w => w.id === workspaceId);
      if (!ws) return;
      ws.stack = stack;
      // Rust normalizes on write (names, `~` in cwd); the mirror must carry THAT, because
      // the stack store types `cd '<cwd>'` from the mirror and `'~/x'` is a literal.
      // Merge the two normalized fields onto whatever the mirror holds NOW, by id — never
      // assign the returned list: a write issued while this one was in flight has already
      // advanced the mirror, and replacing it would roll that write back (and the next
      // writer would persist the rollback).
      const stored = await commands.setWorkspaceStack(workspaceId, $state.snapshot(stack) as Service[]);
      const again = workspaces.find(w => w.id === workspaceId);
      if (!again?.stack) return;
      const byId = new Map(stored.map(s => [s.id, s]));
      for (const row of again.stack) {
        const norm = byId.get(row.id);
        if (!norm) continue;
        if (row.cwd !== norm.cwd) row.cwd = norm.cwd;
        if (row.normalized_name !== norm.normalized_name) row.normalized_name = norm.normalized_name;
      }
    },

    /** Operator kill switch: end a tab's comms thread binding(s). Omit rootId = all. */
    async clearTabCommsBinding(workspaceId: string, paneId: string, tabId: string, rootId?: string) {
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes.find(p => p.id === paneId);
      const tab = pane?.tabs.find(t => t.id === tabId);
      if (!tab || !(tab.comms_bindings?.length)) return;
      tab.comms_bindings = rootId
        ? tab.comms_bindings.filter(b => b.root_id !== rootId)
        : [];
      await commands.clearTabCommsBinding(workspaceId, paneId, tabId, rootId);
    },

    /**
     * Backend told us a tab's comms bindings changed (summon pickup, startCommsThread,
     * bindCommsThread, resolve/unbind). The store loads workspaces once at startup and
     * owns its copy, so without this the `@` badge and its count stay frozen at the
     * startup snapshot — the operator sees 2 threads while the tab sits at the 3-thread
     * cap refusing new summons. No command call: the backend already persisted it.
     * Silently ignores tabs in other windows (the event is broadcast to all of them).
     */
    applyCommsBindings(tabId: string, bindings: CommsBinding[]) {
      for (const ws of workspaces) {
        for (const pane of ws.panes) {
          const tab = pane.tabs.find(t => t.id === tabId);
          if (tab) {
            tab.comms_bindings = bindings;
            return;
          }
        }
      }
    },

    /** Enable/update (channels) or disable (null) chat monitoring on a tab. */
    async setTabCommsMonitor(workspaceId: string, paneId: string, tabId: string, channels: CommsMonitorChannel[] | null) {
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes.find(p => p.id === paneId);
      const tab = pane?.tabs.find(t => t.id === tabId);
      if (!tab) return;
      tab.comms_monitor = channels ? { channels } : null;
      await commands.setTabCommsMonitor(workspaceId, paneId, tabId, channels);
    },

    /** maiLink: toggle whether ALL agent tabs in a workspace are exposed as chats. */
    async setWorkspaceMailinkNative(workspaceId: string, enabled: boolean) {
      const ws = workspaces.find(w => w.id === workspaceId);
      if (!ws || (ws.mailink_native ?? false) === enabled) return;
      ws.mailink_native = enabled;
      await commands.setWorkspaceMailinkNative(workspaceId, enabled);
    },

    /**
     * When group-active-tabs is enabled, a just-resumed tab visually jumps into
     * the active group (which renders ahead of suspended tabs) but keeps its old
     * storage position. Move it in storage too, so the visible order is the real
     * order. Placement: when the resume was a click and the tab the user came
     * from (`anchorTabId`) is still in the active group, land right after that
     * anchor — the resumed tab appears next to where the user just was. Otherwise
     * (auto-resume, no live anchor) fall back to the end of the active group,
     * i.e. just before the first still-suspended terminal tab. (Programmatic
     * suspend→wake flows that preserve existing slots — Move project and
     * workspace resume — bypass promotion via `preserveOrderOnWake`.)
     * That makes drag-reordering within the active group meaningful and lets the
     * most-recently-used tabs settle at the front, so once everything is
     * suspended they stay where they were (front/left).
     * No-op when grouping is off (storage order already equals display order).
     */
    promoteResumedTab(workspaceId: string, paneId: string, tabId: string, anchorTabId: string | null = null) {
      if (!preferencesStore.groupActiveTabs) return;
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes.find(p => p.id === paneId);
      if (!pane) return;
      const tab = pane.tabs.find(t => t.id === tabId);
      const isTerminal = (t: Tab) => t.tab_type === 'terminal' || !t.tab_type;
      // Pinned tabs are display-pinned to the front; never promote them in storage.
      if (!tab || !isTerminal(tab) || tab.pinned) return;

      // First still-suspended terminal tab marks the active/suspended boundary.
      // (The resumed tab itself is excluded — it has just left the suspended group.)
      const isSuspendedTerminal = (t: Tab) =>
        isTerminal(t) && t.id !== tabId &&
        !terminalsStore.get(t.id) && !terminalsStore.isSpawning(t.id);

      const without = pane.tabs.filter(t => t.id !== tabId);
      let insertAt = -1;
      if (anchorTabId && anchorTabId !== tabId) {
        const anchorIdx = without.findIndex(t => t.id === anchorTabId);
        if (anchorIdx !== -1 && !isSuspendedTerminal(without[anchorIdx])) {
          insertAt = tabInsertIndex(without, anchorTabId);
        }
      }
      if (insertAt === -1) {
        insertAt = without.findIndex(isSuspendedTerminal);
        if (insertAt === -1) insertAt = without.length;
      }
      const reordered = [...without.slice(0, insertAt), tab, ...without.slice(insertAt)];

      const curIds = pane.tabs.map(t => t.id);
      const newIds = reordered.map(t => t.id);
      if (newIds.every((id, i) => id === curIds[i])) return; // already in place
      this.reorderTabs(workspaceId, paneId, newIds);
    },

    async renameTab(workspaceId: string, paneId: string, tabId: string, name: string, customName?: boolean) {
      await commands.renameTab(workspaceId, paneId, tabId, name, customName);
      const { tab } = findTab(workspaceId, paneId, tabId);
      if (tab) this._applyTabRename(tab, name, customName);
    },

    /**
     * Apply a rename that originated in the backend (e.g. a maiLink phone rename). The backend
     * already mutated app_data and persisted, so this only syncs the in-memory store so the live
     * tab strip reflects the new title without a reload. No command call — that would double-write.
     */
    applyExternalRename(tabId: string, name: string) {
      const loc = this._locateTab(tabId);
      if (loc) this._applyTabRename(loc.tab, name, true);
    },

    /**
     * The ONE place the in-memory mirror takes a new tab name (user rename, OSC title, phone
     * rename, mesh setup). Anything that has told an agent its name — the mesh — hears about
     * the change from here, so a rename can never update the tab strip and leave the mesh
     * believing the old name.
     */
    _applyTabRename(tab: Tab, name: string, customName?: boolean) {
      const prev = { name: tab.name, custom_name: !!tab.custom_name };
      tab.name = name;
      if (customName !== undefined) tab.custom_name = customName;
      if (prev.name === tab.name && prev.custom_name === !!tab.custom_name) return;
      import('$lib/stores/agentMesh.svelte').then(m => m.agentMeshStore.handleTabRenamed(tab.id, prev)).catch(() => {});
    },

    async updateEditorTabFile(tabId: string, name: string, fileInfo: EditorFileInfo) {
      await commands.updateEditorTabFile(tabId, name, fileInfo);
      for (const ws of workspaces) {
        for (const pane of ws.panes) {
          const tab = pane.tabs.find(t => t.id === tabId);
          if (tab) {
            tab.name = name;
            tab.editor_file = fileInfo;
            return;
          }
        }
      }
    },

    async setActiveTab(workspaceId: string, paneId: string, tabId: string) {
      // The invariant the whole hidden-service-tab design rests on (docs/stack.md §7): a
      // service tab (or Hive tab, docs/hive.md §5) is never a pane's active tab, so `activeTab`
      // and its many consumers (notes, tasks, composer, Cmd+D, the agent tools) can never be
      // handed one. Callers that mean "show me this service" open the console drawer instead.
      const target = findTab(workspaceId, paneId, tabId).tab;
      if (target && isStripHidden(target)) return;
      await commands.setActiveTab(workspaceId, paneId, tabId);
      const { pane, tab } = findTab(workspaceId, paneId, tabId);
      if (pane) pane.active_tab_id = tabId;
      if (tab?.import_highlight) tab.import_highlight = false;
      // Record in nav history. The store's `navigating` flag no-ops this
      // during a Cmd+[ / Cmd+] walk, so walkIndex stays anchored.
      const { navHistoryStore } = await import('$lib/stores/navHistory.svelte');
      navHistoryStore.push({ workspaceId, paneId, tabId });
    },

    async setTabPtyId(workspaceId: string, paneId: string, tabId: string, ptyId: string) {
      await commands.setTabPtyId(workspaceId, paneId, tabId, ptyId);
      const { tab } = findTab(workspaceId, paneId, tabId);
      if (tab) {
        tab.pty_id = ptyId;
        tab.suspended_at = null; // live again — clear suspended-age
      }
    },

    async setTabAutoResumeContext(workspaceId: string, paneId: string, tabId: string, cwd: string | null, sshCommand: string | null, remoteCwd: string | null, command: string | null = null, pinned?: boolean, preserveEnabled?: boolean) {
      await commands.setTabAutoResumeContext(workspaceId, paneId, tabId, cwd, sshCommand, remoteCwd, command, pinned, preserveEnabled);
      const { tab } = findTab(workspaceId, paneId, tabId);
      if (tab) {
        tab.auto_resume_cwd = cwd;
        tab.auto_resume_ssh_command = sshCommand;
        tab.auto_resume_remote_cwd = remoteCwd;
        tab.auto_resume_command = command;
        if (!preserveEnabled) tab.auto_resume_enabled = true;
        if (command != null) tab.auto_resume_remembered_command = command;
        if (pinned != null) tab.auto_resume_pinned = pinned;
      }
    },

    async disableAutoResume(workspaceId: string, paneId: string, tabId: string) {
      await commands.setTabAutoResumeEnabled(workspaceId, paneId, tabId, false);
      const { tab } = findTab(workspaceId, paneId, tabId);
      if (tab) tab.auto_resume_enabled = false;
    },

    setSplitRatioLocal(workspaceId: string, splitId: string, ratio: number) {
      const ws = workspaces.find(w => w.id === workspaceId);
      if (ws?.split_root) ws.split_root = updateRatioInTree(ws.split_root, splitId, ratio);
    },

    async persistSplitRatio(workspaceId: string, splitId: string, ratio: number) {
      await commands.setSplitRatio(workspaceId, splitId, ratio);
    },

    /**
     * Gather terminal context (scrollback, cwd, SSH, history) for a source tab.
     * Shared by splitPaneWithContext, moveTabToWorkspace, and copyTabToWorkspace.
     */
    async _gatherTabContext(sourceTabId: string) {
      const instance = terminalsStore.get(sourceTabId);
      let scrollback: string | null = null;
      let cwd: string | null = null;
      let sshCommand: string | null = null;

      if (instance) {
        if (preferencesStore.cloneScrollback) {
          try {
            const bytes = await commands.serializeTerminal(instance.ptyId);
            scrollback = new TextDecoder().decode(new Uint8Array(bytes));
          } catch (e) {
            logError(`Failed to serialize scrollback: ${e}`);
          }
        }

        if (preferencesStore.cloneCwd || preferencesStore.cloneSsh) {
          try {
            const info = await commands.getPtyInfo(instance.ptyId);
            cwd = preferencesStore.cloneCwd ? info.cwd : null;
            sshCommand = preferencesStore.cloneSsh ? info.foreground_command : null;
          } catch (e) {
            // PTY may already be gone
          }
        }
      }

      return { instance, scrollback, cwd, sshCommand };
    },

    /**
     * Store split context (cwd/SSH) for a newly created tab so TerminalPane
     * consumes it on mount.
     */
    async _storeSplitContext(sourceTabId: string, newTabId: string, cwd: string | null, sshCommand: string | null, instance: { ptyId: string } | undefined): Promise<void> {
      if (!preferencesStore.cloneCwd && !preferencesStore.cloneSsh) return;

      const oscState = terminalsStore.getOsc(sourceTabId);
      const osc7Cwd = oscState?.cwd ?? null;
      const promptCwd = oscState?.promptCwd ?? null;

      let remoteCwd: string | null = null;
      if (sshCommand) {
        const isOsc7Stale = osc7Cwd === cwd;
        const osc7RemoteCwd = (osc7Cwd && !isOsc7Stale) ? osc7Cwd : null;
        remoteCwd = osc7RemoteCwd ?? promptCwd ?? (instance ? await extractRemoteCwd(instance.ptyId) : null);
      } else if (preferencesStore.cloneCwd) {
        cwd = cwd ?? osc7Cwd;
      }

      if (cwd || sshCommand) {
        terminalsStore.setSplitContext(newTabId, { cwd, sshCommand, remoteCwd });
      }
    },

    /**
     * Copy a tab to another workspace (clone with context, keep source).
     */
    async copyTabToWorkspace(sourceWsId: string, sourcePaneId: string, sourceTabId: string, targetWsId: string) {
      const sourceWs = workspaces.find(w => w.id === sourceWsId);
      const sourcePane = sourceWs?.panes.find(p => p.id === sourcePaneId);
      const sourceTab = sourcePane?.tabs.find(t => t.id === sourceTabId);
      if (!sourceTab) return;

      // Gather context from source
      const { instance, scrollback, cwd, sshCommand } = await this._gatherTabContext(sourceTabId);

      // Create tab in target workspace's first pane, preserving original active tab
      const targetWs = workspaces.find(w => w.id === targetWsId);
      if (!targetWs || targetWs.panes.length === 0) return;
      const targetPane = targetWs.panes[0];
      const previousActiveTabId = targetPane.active_tab_id;

      const tabName = sourceTab.custom_name && preferencesStore.numberDuplicatedTabs
        ? nextDuplicateName(sourceTab.name, allTabNames(targetWs))
        : sourceTab.name;
      const newTab = await commands.createTab(targetWsId, targetPane.id, tabName);

      // Restore the previously active tab (createTab sets the new one as active)
      if (previousActiveTabId) {
        await commands.setActiveTab(targetWsId, targetPane.id, previousActiveTabId);
      }

      // Set scrollback on the new tab
      if (scrollback) {
        await commands.setTabScrollback(newTab.id, scrollback);
      }

      // Copy custom name
      if (sourceTab.custom_name) {
        await commands.renameTab(targetWsId, targetPane.id, newTab.id, tabName, true);
      }

      // Copy history
      if (preferencesStore.cloneHistory) {
        try {
          await commands.copyTabHistory(sourceTabId, newTab.id);
        } catch (e) {
          logError(`Failed to copy tab history: ${e}`);
        }
      }

      // Copy notes
      if (preferencesStore.cloneNotes && sourceTab.notes) {
        await commands.setTabNotes(targetWsId, targetPane.id, newTab.id, sourceTab.notes);
      }
      if (preferencesStore.cloneNotes && sourceTab.notes_mode) {
        await commands.setTabNotesMode(targetWsId, targetPane.id, newTab.id, sourceTab.notes_mode);
      }

      // Copy trigger variables
      if (preferencesStore.cloneVariables) {
        const srcVars = getVariables(sourceTabId);
        if (srcVars && srcVars.size > 0) {
          const plain: Record<string, string> = {};
          for (const [k, v] of srcVars) plain[k] = v;
          await commands.setTabTriggerVariables(targetWsId, targetPane.id, newTab.id, plain).catch(e =>
            logError(`Failed to copy trigger variables: ${e}`)
          );
        }
      }

      // Copy auto-resume settings
      if (preferencesStore.cloneAutoResume && (sourceTab.auto_resume_cwd || sourceTab.auto_resume_ssh_command || sourceTab.auto_resume_command)) {
        await this.setTabAutoResumeContext(
          targetWsId, targetPane.id, newTab.id,
          sourceTab.auto_resume_cwd,
          sourceTab.auto_resume_ssh_command,
          sourceTab.auto_resume_remote_cwd,
          sourceTab.auto_resume_command,
          sourceTab.auto_resume_pinned,
        );
      }

      // Store split context for the new terminal
      await this._storeSplitContext(sourceTabId, newTab.id, cwd, sshCommand, instance);

      // Mark as unreviewed activity so the tab shows the activity dot
      activityStore.markActive(newTab.id);

      // Reload all workspaces
      const data = await commands.getWindowData();
      workspaces = data.workspaces;
    },

    /** Mark a tab move in flight; call the returned idempotent callback in `finally` right
     *  after Rust succeeds and both stores have updated synchronously. */
    beginTabMove(): () => void {
      if (pendingTabMoves === 0) {
        tabMovesSettled = new Promise<void>((r) => { resolveTabMovesSettled = r; });
      }
      pendingTabMoves += 1;
      let done = false;
      return () => {
        if (done) return;
        done = true;
        pendingTabMoves = Math.max(0, pendingTabMoves - 1);
        if (pendingTabMoves === 0) {
          const resolve = resolveTabMovesSettled;
          tabMovesSettled = null;
          resolveTabMovesSettled = null;
          resolve?.();
        }
      };
    },

    /** Wait until any in-flight tab move IPC + synchronous post-move update has settled. */
    async whenTabMovesSettled(): Promise<void> {
      while (tabMovesSettled) {
        await tabMovesSettled;
      }
    },

    /**
     * Move a tab to another workspace (delete source, create in target).
     */
    async moveTabToWorkspace(sourceWsId: string, sourcePaneId: string, sourceTabId: string, targetWsId: string) {
      // A shell that is just starting can only be carried across once it is up.
      await restoreQueue.startingSettled([sourceTabId]);
      const sourceWs = workspaces.find(w => w.id === sourceWsId);
      const sourcePane = sourceWs?.panes.find(p => p.id === sourcePaneId);
      const sourceTab = sourcePane?.tabs.find(t => t.id === sourceTabId);
      if (!sourceWs || !sourcePane || !sourceTab) return;

      // Pre-validate predictable Rust refusals (`hive::refuse_tab_move`, missing target/panes)
      // before invoking Rust.
      const targetWs = workspaces.find(w => w.id === targetWsId);
      if (!targetWs) throw new Error('Target workspace not found');
      if (targetWs.panes.length === 0) throw new Error('Target workspace has no panes');
      if (sourceTab.hive_role) {
        throw new Error("A Hive's agent can't be moved: it belongs to its Hive");
      }
      if (sourceWsId !== targetWsId && targetWs.hive) {
        throw new Error("A tab can't be moved into a Hive");
      }

      // Snapshot pre-move state so we can re-run the active-tab fallback with runtime
      // liveness awareness (Rust only sees `suspended_at`, not un-restored tabs).
      const movedTabWasActive = sourcePane.active_tab_id === sourceTabId;
      const movedTabIndex = sourcePane.tabs.findIndex(t => t.id === sourceTabId);

      // Zero pre-invoke mutations: Rust moves the tab + tasks atomically, bumps `task_rev` on
      // both workspaces (preventing any stale `set_workspace_tasks` from clobbering disk), and
      // returns the authoritative post-move lists. `try/finally` guarantees `endMove()` runs.
      const endMove = this.beginTabMove();
      try {
        const taskSync = await commands.moveTabToWorkspaceCmd(sourceWsId, sourcePaneId, sourceTabId, targetWsId);

        const termInstance = terminalsStore.get(sourceTabId);
        if (termInstance) {
          terminalsStore.preservePty(termInstance.ptyId);
        }
        if (taskSync) {
          for (const u of taskSync.updated) {
            tasksStore.applyFromBackend(u.workspace_id, u.tasks, u.workstreams, u.rev);
          }
        }

        const liveSourceWs = workspaces.find(w => w.id === sourceWsId);
        const liveSourcePane = liveSourceWs?.panes.find(p => p.id === sourcePaneId);
        const liveTargetWs = workspaces.find(w => w.id === targetWsId);
        const liveTargetPane = liveTargetWs?.panes[0];
        if (liveSourcePane && liveTargetPane) {
          const idx = liveSourcePane.tabs.findIndex(t => t.id === sourceTabId);
          if (idx >= 0) {
            const [movedTab] = liveSourcePane.tabs.splice(idx, 1);
            movedTab.service_id = null;
            if (liveSourcePane.active_tab_id === sourceTabId) {
              const nextId = pickNextActiveTab(liveSourcePane.tabs, idx);
              gatePaneIfTabSuspended(liveSourcePane.id, liveSourcePane.tabs, nextId);
              liveSourcePane.active_tab_id = nextId;
            }
            liveTargetPane.tabs.push(movedTab);
            liveTargetPane.active_tab_id = movedTab.id;
            terminalsStore.updateTabLocation(sourceTabId, targetWsId, liveTargetPane.id);
          }
        }
        this._syncMovedTaskSideEffects(sourceWsId, targetWsId, taskSync?.moved_ids ?? [], false);
      } finally {
        endMove();
      }

      await this.settleSourceAfterTabLeft(sourceWsId, sourcePaneId, movedTabWasActive, movedTabIndex);

      // Re-verify the terminal store's workspace/pane references after Rust refresh
      const finalTargetWs = workspaces.find(w => w.id === targetWsId);
      const finalTargetPane = finalTargetWs?.panes.find(p => p.tabs.some(t => t.id === sourceTabId));
      if (finalTargetPane) {
        terminalsStore.updateTabLocation(sourceTabId, targetWsId, finalTargetPane.id);
      }
    },

    /** Synchronously remove a tab that Rust just moved to another window, along with its
     *  moved-task side effects (follow-up retargeting, and archived `blocked_by` pruning on
     *  cross-window moves), in the exact same turn as applying Rust's task sync. */
    applyLocalTabDeparture(
      sourceWsId: string,
      sourcePaneId: string,
      tabId: string,
      movedTaskIds: string[],
      targetWsId: string,
      pruneArchivedDeps = true,
    ) {
      const sourceWs = workspaces.find(w => w.id === sourceWsId);
      const sourcePane = sourceWs?.panes.find(p => p.id === sourcePaneId);
      if (sourcePane) {
        const idx = sourcePane.tabs.findIndex(t => t.id === tabId);
        if (idx >= 0) {
          sourcePane.tabs.splice(idx, 1);
          if (sourcePane.active_tab_id === tabId) {
            const nextId = pickNextActiveTab(sourcePane.tabs, idx);
            gatePaneIfTabSuspended(sourcePane.id, sourcePane.tabs, nextId);
            sourcePane.active_tab_id = nextId;
          }
        }
      }
      this._syncMovedTaskSideEffects(sourceWsId, targetWsId, movedTaskIds, pruneArchivedDeps);
    },

    /** Mirror Rust's `retarget_task_follow_ups` (and cross-window archived `blocked_by`
     *  pruning) locally so `followUpsStore` and `parkedTaskIds` agree immediately before
     *  `getWindowData`. Same-window moves keep `blocked_by` intact across workspaces. */
    _syncMovedTaskSideEffects(
      sourceWsId: string,
      targetWsId: string,
      movedTaskIds: string[],
      pruneArchivedDeps: boolean,
    ) {
      if (movedTaskIds.length === 0 || sourceWsId === targetWsId) return;
      const movedSet = new Set(movedTaskIds);
      if (pruneArchivedDeps) {
        for (const ws of workspaces) {
          for (const arch of ws.archived_tabs) {
            for (const t of arch.archived_tasks ?? []) {
              if (t.blocked_by?.some(dep => movedSet.has(dep))) {
                t.blocked_by = t.blocked_by.filter(dep => !movedSet.has(dep));
              }
            }
          }
        }
      }
      const retarget = (tab: Tab) => {
        for (const f of tab.follow_ups ?? []) {
          if (
            f.due.kind === 'task_done' &&
            !f.due.met_at &&
            f.due.workspace_id === sourceWsId &&
            f.due.task_id &&
            movedSet.has(f.due.task_id)
          ) {
            f.due.workspace_id = targetWsId;
          }
        }
      };
      for (const ws of workspaces) {
        for (const pane of ws.panes) {
          for (const tab of pane.tabs) retarget(tab);
        }
        for (const tab of ws.archived_tabs) retarget(tab);
      }
    },

    /** A tab has left `sourcePaneId` in Rust — to another workspace, or another window.
     *  Refresh from Rust and fix what the backend's pick leaves wrong: runtime-liveness-aware
     *  active tab (and resume gating), and an emptied pane (removed, or given a fresh tab if it
     *  was the last). */
    async settleSourceAfterTabLeft(sourceWsId: string, sourcePaneId: string, movedTabWasActive: boolean, movedTabIndex: number) {
      const data = await commands.getWindowData();

      // Ensure source pane's active_tab_id points to an existing tab
      // (backend handles this, but guard against stale binary during dev)
      const updatedSourceWs = data.workspaces.find(w => w.id === sourceWsId);
      const updatedSourcePane = updatedSourceWs?.panes.find(p => p.id === sourcePaneId);
      if (updatedSourcePane && updatedSourcePane.active_tab_id && !updatedSourcePane.tabs.some(t => t.id === updatedSourcePane.active_tab_id)) {
        const fallback = updatedSourcePane.tabs[updatedSourcePane.tabs.length - 1]?.id ?? null;
        updatedSourcePane.active_tab_id = fallback;
        if (fallback) {
          await commands.setActiveTab(sourceWsId, sourcePaneId, fallback);
        }
      }

      // If we moved the active tab, redo the active-tab pick with runtime liveness
      // awareness (Rust only sees `suspended_at`, not un-restored tabs) and gate the
      // source pane if every remaining visible tab is suspended.
      if (movedTabWasActive && updatedSourcePane && updatedSourcePane.tabs.length > 0 && movedTabIndex >= 0) {
        const preferred = pickNextActiveTab(updatedSourcePane.tabs, movedTabIndex);
        if (preferred && preferred !== updatedSourcePane.active_tab_id) {
          updatedSourcePane.active_tab_id = preferred;
          await commands.setActiveTab(sourceWsId, sourcePaneId, preferred);
        }
        gatePaneIfTabSuspended(updatedSourcePane.id, updatedSourcePane.tabs, updatedSourcePane.active_tab_id);
      }

      // If the source pane is now empty, handle cleanup
      if (updatedSourcePane && updatedSourcePane.tabs.length === 0) {
        if (updatedSourceWs!.panes.length > 1) {
          await commands.deletePane(sourceWsId, sourcePaneId);
        } else {
          await commands.createTab(sourceWsId, sourcePaneId, 'Terminal 1');
        }
        // Re-fetch after cleanup
        const data2 = await commands.getWindowData();
        workspaces = data2.workspaces;
      } else {
        workspaces = data.workspaces;
      }
    },

    /**
     * Move a tab to another pane in the same workspace, PTY intact (no clone,
     * no respawn). The backend removes the source pane if this empties it.
     * `insertBeforeTabId` positions the tab within the target pane (appended
     * when omitted).
     */
    async moveTabToPane(workspaceId: string, sourcePaneId: string, tabId: string, targetPaneId: string, insertBeforeTabId?: string | null) {
      if (sourcePaneId === targetPaneId) return;
      await restoreQueue.startingSettled([tabId]); // as in moveTabToWorkspace
      const ws = workspaces.find(w => w.id === workspaceId);
      const sourcePane = ws?.panes.find(p => p.id === sourcePaneId);
      if (!ws || !sourcePane) return;

      const movedTabWasActive = sourcePane.active_tab_id === tabId;
      const movedTabIndex = sourcePane.tabs.findIndex(t => t.id === tabId);

      // The tab's component moves between per-pane keyed each blocks in
      // +page.svelte, so Svelte destroys and recreates it — preserve the PTY
      // across the gap, same as moveTabToWorkspace.
      const termInstance = terminalsStore.get(tabId);
      if (termInstance) {
        terminalsStore.preservePty(termInstance.ptyId);
      }

      await commands.moveTabToPaneCmd(workspaceId, sourcePaneId, tabId, targetPaneId, insertBeforeTabId);

      const data = await commands.getWindowData();

      // Redo the source pane's active-tab pick with runtime liveness awareness and
      // gate it if only suspended tabs remain.
      const updatedWs = data.workspaces.find(w => w.id === workspaceId);
      const updatedSourcePane = updatedWs?.panes.find(p => p.id === sourcePaneId);
      if (movedTabWasActive && updatedSourcePane && updatedSourcePane.tabs.length > 0 && movedTabIndex >= 0) {
        const preferred = pickNextActiveTab(updatedSourcePane.tabs, movedTabIndex);
        if (preferred && preferred !== updatedSourcePane.active_tab_id) {
          updatedSourcePane.active_tab_id = preferred;
          await commands.setActiveTab(workspaceId, sourcePaneId, preferred);
        }
        gatePaneIfTabSuspended(updatedSourcePane.id, updatedSourcePane.tabs, updatedSourcePane.active_tab_id);
      }

      workspaces = data.workspaces;
      terminalsStore.updateTabLocation(tabId, workspaceId, targetPaneId);
    },

    /**
     * Move a tab into a brand-new split pane — unlike splitPaneWithContext
     * this moves the existing tab (PTY intact) instead of cloning it. The
     * split is created on `targetPaneId` (which may differ from the source
     * pane, e.g. dropping on another pane's edge); `before` puts the new pane
     * on the left/top side.
     */
    async moveTabToSplit(workspaceId: string, sourcePaneId: string, tabId: string, targetPaneId: string, direction: SplitDirection, before = false) {
      await restoreQueue.startingSettled([tabId]); // as in moveTabToWorkspace
      const ws = workspaces.find(w => w.id === workspaceId);
      const sourcePane = ws?.panes.find(p => p.id === sourcePaneId);
      if (!ws || !sourcePane) return;
      // Splitting a pane off with its only tab just churns pane IDs
      if (sourcePaneId === targetPaneId && sourcePane.tabs.length === 1) return;

      const movedTabWasActive = sourcePane.active_tab_id === tabId;
      const movedTabIndex = sourcePane.tabs.findIndex(t => t.id === tabId);

      const termInstance = terminalsStore.get(tabId);
      if (termInstance) {
        terminalsStore.preservePty(termInstance.ptyId);
      }

      const newPane = await commands.moveTabToSplitCmd(workspaceId, sourcePaneId, tabId, targetPaneId, direction, before);

      const data = await commands.getWindowData();

      const updatedWs = data.workspaces.find(w => w.id === workspaceId);
      const updatedSourcePane = updatedWs?.panes.find(p => p.id === sourcePaneId);
      if (movedTabWasActive && updatedSourcePane && updatedSourcePane.tabs.length > 0 && movedTabIndex >= 0) {
        const preferred = pickNextActiveTab(updatedSourcePane.tabs, movedTabIndex);
        if (preferred && preferred !== updatedSourcePane.active_tab_id) {
          updatedSourcePane.active_tab_id = preferred;
          await commands.setActiveTab(workspaceId, sourcePaneId, preferred);
        }
        gatePaneIfTabSuspended(updatedSourcePane.id, updatedSourcePane.tabs, updatedSourcePane.active_tab_id);
      }

      workspaces = data.workspaces;
      terminalsStore.updateTabLocation(tabId, workspaceId, newPane.id);
    },

    async reorderWorkspaces(workspaceIds: string[]) {
      const reordered = workspaceIds
        .map(id => workspaces.find(w => w.id === id))
        .filter((w): w is Workspace => w !== undefined);
      workspaces = reordered;
      await commands.reorderWorkspaces(workspaceIds);
    },

    async duplicateWorkspace(sourceWorkspaceId: string, insertIndex: number) {
      const ws = workspaces.find(w => w.id === sourceWorkspaceId);
      if (!ws) return;

      // 1. Gather context for all tabs in source workspace
      const tabContexts: commands.TabContext[] = [];
      for (const pane of ws.panes) {
        for (const tab of pane.tabs) {
          const ctx = await this._gatherTabContext(tab.id);

          let remoteCwd: string | null = null;
          if (ctx.sshCommand && ctx.instance) {
            const oscState = terminalsStore.getOsc(tab.id);
            const osc7Cwd = oscState?.cwd ?? null;
            const promptCwd = oscState?.promptCwd ?? null;
            const isOsc7Stale = osc7Cwd === ctx.cwd;
            const osc7RemoteCwd = (osc7Cwd && !isOsc7Stale) ? osc7Cwd : null;
            remoteCwd = osc7RemoteCwd ?? promptCwd ?? (await extractRemoteCwd(ctx.instance.ptyId));
          }

          tabContexts.push({
            tab_id: tab.id,
            scrollback: ctx.scrollback,
            cwd: ctx.cwd,
            ssh_command: ctx.sshCommand,
            remote_cwd: remoteCwd,
          });
        }
      }

      // 2. Duplicate on backend (deep-clones with new IDs, applies scrollback)
      const result = await commands.duplicateWorkspaceCmd(sourceWorkspaceId, insertIndex, tabContexts);

      // 3. Copy shell history for each tab pair
      if (preferencesStore.cloneHistory) {
        for (const [oldTabId, newTabId] of Object.entries(result.tab_id_map)) {
          try {
            await commands.copyTabHistory(oldTabId, newTabId);
          } catch (e) {
            // ignore — history may not exist
          }
        }
      }

      // 4. Rename duplicate workspace
      const dupName = nextDuplicateName(ws.name, workspaces.map(w => w.name));
      await commands.renameWorkspace(result.workspace.id, dupName);

      // 5. Reload all workspaces to get consistent state
      const data = await commands.getWindowData();
      workspaces = data.workspaces;

      // The backend copied this workspace's tasks onto the duplicate (with fresh ids),
      // but the tasks store has no entry for a workspace id it has never seen — and
      // `forWorkspace` returns [] for an unknown key, which the next write would persist
      // over the copies. Re-read so the duplicate's list is present before anything can
      // mutate it. (Duplication is the only path that creates a workspace already
      // carrying tasks; backup import reloads the whole window.)
      const { tasksStore } = await import('$lib/stores/tasks.svelte');
      await tasksStore.rehydrate();
    },

    /** A workspace the backend just built and inserted (Workspace Share import): mirror it and
     *  switch to it. Callers set any launch contexts BEFORE this — the refresh is what mounts
     *  the new tabs, and a context set after the mount is never consumed. */
    async adoptImportedWorkspace(workspaceId: string) {
      const data = await commands.getWindowData();
      workspaces = data.workspaces;
      // Same reason as duplicateWorkspace: the tasks store has never seen this workspace id.
      await tasksStore.rehydrate();
      await this.setActiveWorkspace(workspaceId);
    },

    /** Mirror a Hive `hive_create` just installed (docs/hive.md §3): the record, the name, the
     *  imported stack, the coordinator's hidden tab and the fresh shell Rust took out in the same write, patched into
     *  the workspace in place so the panes and tabs still there are left alone. Dropping the shell
     *  unmounts its terminal, which kills its PTY. The pane's active tab is Rust's: never the
     *  coordinator, and no longer the shell. */
    adoptHive(created: Workspace, coordinatorTabId: string, replacedTabId: string | null) {
      const ws = workspaces.find(w => w.id === created.id);
      if (!ws) return;
      adoptInstalled(ws, created, coordinatorTabId, replacedTabId);
      if (replacedTabId) import('$lib/stores/navHistory.svelte').then(m => m.navHistoryStore.removeTab(replacedTabId)).catch(() => {});
    },

    /** A Hive worker's hidden tab, which Rust has already put in its state (docs/hive.md §7.2):
     *  mirrored into the first pane, never made active (§5: a Hive's pane has none). */
    adoptHiveTab(workspaceId: string, tab: Tab) {
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes[0];
      if (!ws?.hive || !pane) throw new Error('This window holds no such Hive.');
      if (tab.hive_role !== 'worker') throw new Error('Only a worker tab is adopted this way.');
      if (!pane.tabs.some(t => t.id === tab.id)) pane.tabs.push(tab);
    },

    /** A spawn Rust rolled back: its tab leaves the mirror, which unmounts its terminal and kills
     *  the PTY. Rust has already taken it out of its state. */
    dropHiveTab(workspaceId: string, tabId: string) {
      const ws = workspaces.find(w => w.id === workspaceId);
      if (!ws) return;
      for (const pane of ws.panes) {
        if (!pane.tabs.some(t => t.id === tabId && t.hive_role)) continue;
        pane.tabs = pane.tabs.filter(t => t.id !== tabId);
        if (pane.active_tab_id === tabId) pane.active_tab_id = null;
      }
      import('$lib/stores/navHistory.svelte').then(m => m.navHistoryStore.removeTab(tabId)).catch(() => {});
    },

    /** A deleted Hive's run-queue job tab leaves the mirror, killing its PTY; Rust has already
     *  taken it out of its state. Only a tab bound to a job id goes. Answers that job id. */
    dropJobTab(workspaceId: string, tabId: string): string | null {
      const ws = workspaces.find(w => w.id === workspaceId);
      let jobId: string | null = null;
      for (const pane of ws?.panes ?? []) {
        const tab = pane.tabs.find(t => t.id === tabId && /^j-[0-9a-f]{8}$/.test(t.service_id ?? ''));
        if (!tab) continue;
        jobId = tab.service_id ?? null;
        pane.tabs = pane.tabs.filter(t => t.id !== tabId);
        if (pane.active_tab_id === tabId) pane.active_tab_id = null;
      }
      return jobId;
    },

    async duplicateTab(workspaceId: string, paneId: string, tabId: string, opts?: { shallow?: boolean; reload?: boolean }) {
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes.find(p => p.id === paneId);
      const sourceTab = pane?.tabs.find(t => t.id === tabId);
      if (!sourceTab) return;
      // Two agents on one worktree and one task (docs/hive.md §11.2). A reload replaces it, which
      // is the one copy allowed.
      if (sourceTab.hive_role && !opts?.reload) {
        logInfo(`duplicateTab: refused for Hive tab ${tabId.slice(0, 8)}`);
        return;
      }
      const isReload = !!opts?.reload;
      // A reload's copy of a Hive tab becomes hidden only once `reloadTab` carries the record
      // over, so until then it is neither selected nor shown here: shown first, it would mount
      // as an ordinary terminal and start no Hive launch.
      const hiddenReload = isReload && !!sourceTab.hive_role;

      const shallow = opts?.shallow ?? false;

      // 1. Gather context from source terminal
      const { instance, scrollback, cwd, sshCommand } = await this._gatherTabContext(tabId);

      // 2. Compute duplicate name with incrementing index for custom names (never on reload —
      //    a reload replaces the tab in place with its own name).
      const dupName = !isReload && sourceTab.custom_name && preferencesStore.numberDuplicatedTabs
        ? nextDuplicateName(sourceTab.name, allTabNames(ws!))
        : sourceTab.name;

      // 3. Create new tab (appended at end). On a reload, pass `activate: false` so
      //    `pane.active_tab_id` stays untouched while state is carried over; `delete_tab`
      //    then hands focus atomically to `newTab.id` only if `tabId` is still active.
      const newTab = await commands.createTab(
        workspaceId,
        paneId,
        dupName,
        undefined,
        hiddenReload ? tabId : undefined,
        undefined,
        undefined,
        isReload ? false : undefined,
      );

      // 4. Copy custom name if source had one
      if (sourceTab.custom_name) {
        await commands.renameTab(workspaceId, paneId, newTab.id, dupName, true);
      }

      // 4b. Overlord exemption is a property of the work, so the copy keeps it. A reload
      //     carries the whole record; this path copies fields one by one, and a clone that
      //     came back supervised would be the exemption silently failing on Cmd+D.
      if (sourceTab.overlord_exempt) {
        newTab.overlord_exempt = true;
        await commands.setTabOverlordExempt(workspaceId, paneId, newTab.id, true);
      }
      // And the mute, for the same reason.
      if (sourceTab.muted) {
        newTab.muted = true;
        await commands.setTabMuted(workspaceId, paneId, newTab.id, true);
      }

      // 5. Set scrollback (skip in shallow mode)
      if (!shallow && scrollback) {
        await commands.setTabScrollback(newTab.id, scrollback);
      }

      // 6. Copy history
      if (preferencesStore.cloneHistory) {
        try {
          await commands.copyTabHistory(tabId, newTab.id);
        } catch (e) {
          logError(`Failed to copy tab history: ${e}`);
        }
      }

      // 7. Copy notes (skip in shallow mode)
      if (!shallow && preferencesStore.cloneNotes && sourceTab.notes) {
        await commands.setTabNotes(workspaceId, paneId, newTab.id, sourceTab.notes);
      }
      if (!shallow && preferencesStore.cloneNotes && sourceTab.notes_mode) {
        await commands.setTabNotesMode(workspaceId, paneId, newTab.id, sourceTab.notes_mode);
      }

      // 7c. Copy trigger variables (pref-gated, skip in shallow mode — variables are session-specific).
      // The mesh's identity markers describe ONE agent's history and are never cloned: the copy is
      // a new member that needs its own opener, and inheriting a former name would make that name
      // ambiguous between the two. (A reload still carries them — carry_tab_state_on_reload.)
      if (!shallow && preferencesStore.cloneVariables) {
        const srcVars = getVariables(tabId);
        if (srcVars && srcVars.size > 0) {
          const plain: Record<string, string> = {};
          for (const [k, v] of srcVars) if (!MESH_IDENTITY_VARS.includes(k)) plain[k] = v;
          await commands.setTabTriggerVariables(workspaceId, paneId, newTab.id, plain).catch(e =>
            logError(`Failed to copy trigger variables: ${e}`)
          );
        }
      }

      // 7d. Copy auto-resume settings (skip in shallow mode)
      if (!shallow && preferencesStore.cloneAutoResume && (sourceTab.auto_resume_cwd || sourceTab.auto_resume_ssh_command || sourceTab.auto_resume_command)) {
        await this.setTabAutoResumeContext(
          workspaceId, paneId, newTab.id,
          sourceTab.auto_resume_cwd,
          sourceTab.auto_resume_ssh_command,
          sourceTab.auto_resume_remote_cwd,
          sourceTab.auto_resume_command,
          sourceTab.auto_resume_pinned,
        );
      }

      // 8. Store split context for the new TerminalPane to consume on mount
      terminalsStore.markSpawning(newTab.id);
      await this._storeSplitContext(tabId, newTab.id, cwd, sshCommand, instance);

      // On a reload, stop before reordering, activating, or publishing `workspaces[idx]`:
      // `reloadTab` has not yet carried `pinned` / `fireAutoResume` / tab state or removed
      // the old tab. Publishing the half-baked unpinned duplicate made `TerminalTabs` place
      // it after the pinned cluster, scroll the tab bar off to it, and latch `prevActiveTabId`
      // so the bar never scrolled back once `carryTabStateOnReload` re-pinned it into place.
      if (isReload) return newTab.id;

      // 9. Reorder to place new tab right after source
      const currentIds = pane!.tabs.map(t => t.id);
      const sourceIndex = currentIds.indexOf(tabId);
      // newTab.id was appended at end by createTab; move it after source
      const reordered = currentIds.filter(id => id !== newTab.id);
      reordered.splice(sourceIndex + 1, 0, newTab.id);
      await commands.reorderTabs(workspaceId, paneId, reordered);

      // 10. Switch to the new tab
      await commands.setActiveTab(workspaceId, paneId, newTab.id);
      const { navHistoryStore: navHistorySplit } = await import('$lib/stores/navHistory.svelte');
      navHistorySplit.push({ workspaceId, paneId, tabId: newTab.id });

      // 11. Reload workspace state
      const data = await commands.getWindowData();
      const updatedWs = data.workspaces.find(w => w.id === workspaceId);
      if (updatedWs) {
        const idx = workspaces.findIndex(w => w.id === workspaceId);
        if (idx >= 0) workspaces[idx] = updatedWs;
      }
      return newTab.id;
    },

    /**
     * Start a NEW conversation from an existing tab: a light clone that carries only WHERE to
     * run — SSH host + cwd — and launches a FRESH agent session there.
     *
     * Deliberately not `duplicateTab`, even shallow: duplication copies the session-id trigger
     * variable (intended, for reload and `/branch` forks), which would make the new tab re-render
     * the SAME conversation instead of starting one. Same primitive, opposite requirement.
     *
     * The runtime launch rides the existing auto-resume replay: the spawn path already sends
     * `auto_resume_command` after a local shell settles, or after the SSH bridge connects — so a
     * bare `claude` there yields a tab that comes up connected, in the right directory, with a
     * live agent. `/maiterm init` needs no help; the SessionStart hook injects it.
     *
     * Returns the new tab id, or null if the source tab is gone.
     */
    async newConversationFrom(tabId: string): Promise<string | null> {
      const loc = this._locateTab(tabId);
      if (!loc) return null;
      const { workspaceId, paneId, tab: sourceTab } = loc;
      if (sourceTab.tab_type !== 'terminal') return null;
      // The duplicate refusal again (docs/hive.md §11.2): a plain `claude` in a Hive agent's
      // folder is a second agent on its worktree, launched outside the builder and its sandbox.
      if (sourceTab.hive_role) {
        logInfo(`newConversationFrom: refused for Hive tab ${tabId.slice(0, 8)}`);
        return null;
      }

      const { instance, cwd, sshCommand } = await this._gatherTabContext(tabId);
      const newTab = await commands.createTab(workspaceId, paneId, sourceTab.name);

      // Where to run — the ONLY thing inherited. Nothing else: no scrollback, notes, history,
      // trigger variables (so no session id) or the source's own auto-resume command.
      terminalsStore.markSpawning(newTab.id);
      await this._storeSplitContext(tabId, newTab.id, cwd, sshCommand, instance);
      // _storeSplitContext is pref-gated (clone_cwd/clone_ssh) and skips writing a context when
      // both are off; re-read it so the auto-resume fields agree with what will actually be used.
      const ctx = terminalsStore.peekSplitContext(newTab.id);
      if (ctx) {
        terminalsStore.setSplitContext(newTab.id, { ...ctx, fireAutoResume: true });
      }

      const runtime = sourceTab.runtime ?? 'claude';
      await this.setTabAutoResumeContext(
        workspaceId, paneId, newTab.id,
        ctx?.sshCommand ? null : (ctx?.cwd ?? null),
        ctx?.sshCommand ?? null,
        ctx?.remoteCwd ?? null,
        launchCommand(runtime),
        false,
      );
      // Claim the runtime now rather than waiting for the new agent's initSession to write it.
      // maiLink designates tabs by `runtime`, so without this the id we hand the phone isn't
      // addressable yet — and if the launch never lands it never becomes addressable at all.
      await commands.setTabRuntime(workspaceId, paneId, newTab.id, runtime);

      const data = await commands.getWindowData();
      const updatedWs = data.workspaces.find(w => w.id === workspaceId);
      if (updatedWs) {
        const idx = workspaces.findIndex(w => w.id === workspaceId);
        if (idx >= 0) workspaces[idx] = updatedWs;
      }
      // A tab only spawns its PTY when its TerminalPane mounts, and that only happens for a
      // pane's ACTIVE tab. This one is created in the background — deliberately, so a remote
      // action doesn't yank the desktop's view out from under whoever is using it — so nothing
      // would ever mount it: the record would sit there with no terminal attached, forever.
      // Activate it explicitly (mounts + spawns, stays invisible) rather than stealing focus.
      window.dispatchEvent(new CustomEvent('activate-tab', { detail: newTab.id }));
      return newTab.id;
    },

    /**
     * A new agent tab in a LOCAL folder, in a workspace's active pane: an approved `createTab`
     * request (docs/agent-requests.md). The same launch as `newConversationFrom` (the agent rides
     * the auto-resume replay, the runtime is claimed now, the tab mounts in the background), with
     * the folder given rather than inherited. A `name` is a custom name, which is what makes an
     * agent tab a mesh member (agentMesh `isAgentMember`).
     *
     * Returns the new tab id, or null when the workspace is gone.
     */
    async openAgentTab(workspaceId: string, cwd: string, runtime: AgentRuntime, name: string | null, sshCommand: string | null = null): Promise<string | null> {
      const ws = workspaces.find(w => w.id === workspaceId);
      const paneId = ws?.active_pane_id ?? ws?.panes[0]?.id;
      if (!ws || !paneId) return null;
      const newTab = await commands.createTab(workspaceId, paneId, name ?? getDescriptor(runtime).displayName);
      if (name) await commands.renameTab(workspaceId, paneId, newTab.id, name, true);
      terminalsStore.markSpawning(newTab.id);
      // Over ssh, `cwd` is the folder on the host: the tab's own shell starts in home, types the
      // ssh hop (which cds there), and the launch follows once the bridge is up — the same path
      // an ssh tab's auto-resume takes.
      const local = sshCommand ? null : cwd;
      const remote = sshCommand ? cwd : null;
      terminalsStore.setSplitContext(newTab.id, { cwd: local, sshCommand, remoteCwd: remote, fireAutoResume: true });
      await this.setTabAutoResumeContext(workspaceId, paneId, newTab.id, local, sshCommand, remote, launchCommand(runtime), false);
      await commands.setTabRuntime(workspaceId, paneId, newTab.id, runtime);
      const data = await commands.getWindowData();
      const updatedWs = data.workspaces.find(w => w.id === workspaceId);
      if (updatedWs) {
        const idx = workspaces.findIndex(w => w.id === workspaceId);
        if (idx >= 0) workspaces[idx] = updatedWs;
      }
      window.dispatchEvent(new CustomEvent('activate-tab', { detail: newTab.id }));
      return newTab.id;
    },

    /** The replacement's id, or null when nothing was replaced (not found, or not a terminal). */
    async reloadTab(workspaceId: string, paneId: string, tabId: string): Promise<string | null> {
      const ws = workspaces.find(w => w.id === workspaceId);
      const pane = ws?.panes.find(p => p.id === paneId);
      const sourceTab = pane?.tabs.find(t => t.id === tabId);
      if (!ws || !pane || !sourceTab) return null;

      // Editor tabs: re-read file from disk
      if (sourceTab.tab_type === 'editor') {
        window.dispatchEvent(new CustomEvent('editor-reload', { detail: { tabId } }));
        return null;
      }

      // Diff tabs: nothing to reload (content is ephemeral from Claude)
      if (sourceTab.tab_type === 'diff') return null;

      // Board tabs: same — the Overlord board renders live from the store, it has no PTY
      // and nothing to restart. It reached the duplicate path only because the early
      // returns above listed two of the three non-terminal types; the result was a board
      // tab silently turning into a blank terminal. Now that `tab_type` is carried, it
      // would instead land on a tab whose TerminalPane has already begun mounting and
      // destroy it mid-init — leaking the PTY that init goes on to spawn.
      if (sourceTab.tab_type === 'board') return null;

      // Terminal tabs: duplicate + delete for full PTY restart.
      // Remember the position before duplication; the name (and the rest of the record)
      // comes back via carry_tab_state_on_reload below.
      const sourceIndex = pane.tabs.findIndex(t => t.id === tabId);
      // A live tab must come back live. In a workspace nobody is looking at, nothing mounts the
      // replacement until it is viewed, so its shell and auto-resume wait for that: an agent
      // reloaded there (an account switch, an agent's reloadTab) sat dead until someone looked.
      const wasLive = !!terminalsStore.get(tabId) || restoreQueue.isQueued(tabId);

      // Deep duplicate: clones scrollback, CWD, SSH, notes, history, auto-resume, variables
      const dupId = await this.duplicateTab(workspaceId, paneId, tabId, { reload: true });

      // Reload state to get the new tab
      const freshData = await commands.getWindowData();
      const freshWs = freshData.workspaces.find(w => w.id === workspaceId);
      const freshPane = freshWs?.panes.find(p => p.id === paneId);
      if (!freshWs || !freshPane) return null;

      // By id, never by position: a tab created in this pane meanwhile (an agent's createTab
      // approved at the same moment) sat at `sourceIndex + 1` and was taken for the replacement —
      // given this tab's state, and the original deleted (found live, 2026-10-16).
      const newTab = freshPane.tabs.find(t => t.id === dupId);
      if (!newTab) return null;

      // Mark split context so auto-resume command fires on mount (reload = full restore).
      // Reload destination follows the auto_resume_pinned lever:
      //   - Pinned: the saved SSH command + remote CWD are explicit user intent and win
      //     over the live-captured split context (e.g. they pointed auto-resume at a
      //     renamed remote folder — editing the Remote CWD field auto-pins).
      //   - Unpinned: track the live session (reconnect to wherever it currently is);
      //     the saved SSH command is only a fallback when the live SSH has died.
      const splitCtx = terminalsStore.consumeSplitContext(newTab.id);
      if (splitCtx) {
        const ctx = { ...splitCtx, fireAutoResume: true };
        if (sourceTab.auto_resume_ssh_command && (sourceTab.auto_resume_pinned || !ctx.sshCommand)) {
          ctx.sshCommand = sourceTab.auto_resume_ssh_command;
          ctx.remoteCwd = sourceTab.auto_resume_remote_cwd ?? ctx.remoteCwd;
        }
        terminalsStore.setSplitContext(newTab.id, ctx);
      }

      // Hand the replacement everything the original was responsible for: name, pin state,
      // notes, auto-resume, trigger variables (the session id lives here), runtime, maiLink
      // designation, mesh purpose, bound comms threads and chat monitoring — the whole
      // persisted record bar the replacement's own id, PTY and freshly-captured scrollback.
      //
      // This used to be a hand-maintained ALLOWLIST right here, extended once per production
      // incident, so every field added to `Tab` was dropped by a reload until someone noticed.
      // Inverting it is the fix: `carry_tab_state_on_reload` copies by default and names its
      // exceptions, and it does the whole hand-over under ONE write lock — which is also what
      // makes it safe to move the outward-facing claims (bound threads, monitored channels)
      // rather than copy them, so the comms watcher can never catch both tabs holding one.
      //
      // Note this deliberately overrides duplicateTab's preference-gated copying: `clone_notes`
      // / `clone_variables` govern a genuine DUPLICATE, but a reload is a REPLACEMENT and must
      // come back as what it was regardless of how the user likes duplicates to behave.
      await commands.carryTabStateOnReload(workspaceId, paneId, tabId, newTab.id);

      // Move new tab into the old tab's current slot before deleting the old one
      const currentIds = freshPane.tabs.map(t => t.id);
      const reordered = currentIds.filter(id => id !== newTab.id);
      const insertAt = reordered.indexOf(tabId);
      reordered.splice(insertAt >= 0 ? insertAt : Math.min(sourceIndex, reordered.length), 0, newTab.id);
      const oldIdx = reordered.indexOf(tabId);
      if (oldIdx >= 0) reordered.splice(oldIdx, 1);
      await commands.reorderTabs(workspaceId, paneId, reordered);

      // A reloaded strip-hidden tab (service or Hive) must never become the pane's active tab
      // (docs/stack.md §7). Because `duplicateTab(..., { reload: true })` created `newTab`
      // with `activate: false`, `pane.active_tab_id` was never disturbed; `deleteTab` now
      // hands active focus atomically from `tabId` to `newTab.id` under the write lock ONLY
      // if `tabId` is still the active tab and `newTab` is not strip-hidden — leaving
      // background reloads and mid-reload user tab switches completely untouched.
      // Passing `newTab.id` as `replacedBy` also lets the delete through if shutdown began.
      const reloadingSource = freshPane.tabs.find(t => t.id === tabId);
      const reloadingHidden = !!reloadingSource && isStripHidden(reloadingSource);
      await commands.deleteTab(workspaceId, paneId, tabId, newTab.id);
      if (reloadingHidden) {
        await commands.healPaneActiveTab(workspaceId, paneId).catch(() => {});
      }

      // Final state reload
      const data = await commands.getWindowData();
      const updatedWs = data.workspaces.find(w => w.id === workspaceId);
      if (updatedWs) {
        const idx = workspaces.findIndex(w => w.id === workspaceId);
        if (idx >= 0) workspaces[idx] = updatedWs;
      }

      // Reload mints a new tab id for the same resumed session — carry any agent bridge
      // across so the partner isn't orphaned (pointing at the now-deleted old tab). Done
      // after the state reload so the new tab resolves for persistence. NB: reload uses
      // commands.deleteTab directly (above), bypassing the store deleteTab + its bridge
      // teardown, so the transfer must be done explicitly here.
      import('$lib/stores/agentBridge.svelte').then(m => m.agentBridgeStore.remapTab(tabId, newTab.id)).catch(() => {});
      import('$lib/stores/agentMesh.svelte').then(m => m.agentMeshStore.remapTab(tabId, newTab.id)).catch(() => {});
      // Same reason, and the reason release-and-reclaim is not enough here: this path
      // never reaches store deleteTab, so nothing releases the old tab's tasks. Left
      // alone they stay tagged with a dead id — invisible under "this tab", never
      // closeable by the importer (its completion paths are tab-scoped), and not matched
      // by the dedup, so the resumed session would mirror its whole list a second time
      // on the very next tick, and again on every subsequent reload.
      afterTabMovesSettled(() => tasksStore.remapTab(tabId, newTab.id));
      // The Files agent ledger (docs/file-tree.md §9.1) is keyed by tab id too: the resumed
      // session's turn and its marks carry on under the new one.
      commands.agentFilesRemapTab(tabId, newTab.id).catch(() => {});
      // ...and so is what this window's Files column keeps per agent tab (its marks, turn,
      // colour, chosen chip, follow-agent).
      import('$lib/stores/fileTree.svelte').then(m => m.fileTreeStore.remapAgentTab(tabId, newTab.id)).catch(() => {});
      // Carry Cmd+[/] navigation history across the tab id swap in place.
      import('$lib/stores/navHistory.svelte').then(m => m.navHistoryStore.remapTab(tabId, newTab.id)).catch(() => {});
      // Mounts it without focusing it (+page.svelte `handleActivateTab`).
      if (wasLive) window.dispatchEvent(new CustomEvent('activate-tab', { detail: newTab.id }));
      return newTab.id;
    },

    async duplicateWindow() {
      // Gather context for ALL terminals in current window
      const tabContexts: commands.TabContext[] = [];

      for (const ws of workspaces) {
        for (const pane of ws.panes) {
          for (const tab of pane.tabs) {
            const ctx = await this._gatherTabContext(tab.id);

            // Also detect remote cwd
            let remoteCwd: string | null = null;
            if (ctx.sshCommand && ctx.instance) {
              const oscState = terminalsStore.getOsc(tab.id);
              const osc7Cwd = oscState?.cwd ?? null;
              const promptCwd = oscState?.promptCwd ?? null;
              const isOsc7Stale = osc7Cwd === ctx.cwd;
              const osc7RemoteCwd = (osc7Cwd && !isOsc7Stale) ? osc7Cwd : null;
              remoteCwd = osc7RemoteCwd ?? promptCwd ?? (await extractRemoteCwd(ctx.instance.ptyId));
            }

            tabContexts.push({
              tab_id: tab.id,
              scrollback: ctx.scrollback,
              cwd: ctx.cwd,
              ssh_command: ctx.sshCommand,
              remote_cwd: remoteCwd,
            });
          }
        }
      }

      await commands.duplicateWindow(tabContexts);
    },

    toggleNotes(tabId: string) {
      const updated = new Set(notesVisible);
      const isOpen = !updated.has(tabId);
      if (isOpen) {
        updated.add(tabId);
      } else {
        updated.delete(tabId);
      }
      notesVisible = updated;

      // Persist notes_open to backend
      for (const ws of workspaces) {
        for (const pane of ws.panes) {
          const tab = pane.tabs.find(t => t.id === tabId);
          if (tab) {
            tab.notes_open = isOpen;
            commands.setTabNotesOpen(ws.id, pane.id, tabId, isOpen);
            return;
          }
        }
      }
    },

    isNotesVisible(tabId: string) {
      return notesVisible.has(tabId);
    },

    /** Task panel visibility — same lifecycle as notes (docs/tasks.md §5). */
    toggleTasks(tabId: string) {
      const updated = new Set(tasksVisible);
      const isOpen = !updated.has(tabId);
      if (isOpen) {
        updated.add(tabId);
      } else {
        updated.delete(tabId);
      }
      tasksVisible = updated;

      for (const ws of workspaces) {
        for (const pane of ws.panes) {
          const tab = pane.tabs.find(t => t.id === tabId);
          if (tab) {
            tab.tasks_open = isOpen;
            commands.setTabTasksOpen(ws.id, pane.id, tabId, isOpen);
            return;
          }
        }
      }
    },

    isTasksVisible(tabId: string) {
      return tasksVisible.has(tabId);
    },

    /** Auto-continue switch + stop line (docs/tasks-run-order.md §6.3), stored as given — the
     *  engine's own stop clears the line by passing null. Mirror first, then persist, like the
     *  panel toggles beside it. */
    async setAutoContinue(tabId: string, on: boolean, stopAfter: string | null) {
      const line = stopAfter || null;
      for (const ws of workspaces) {
        for (const pane of ws.panes) {
          const tab = pane.tabs.find(t => t.id === tabId);
          if (tab) {
            tab.auto_continue = on;
            tab.stop_after = line;
            await commands.setTabAutoContinue(tabId, on, line);
            return;
          }
        }
      }
    },

    /** A tab's auto-continue setting; off with no line for an unknown tab. */
    autoContinueOf(tabId: string): { on: boolean; stopAfter: string | null } {
      for (const ws of workspaces) {
        for (const pane of ws.panes) {
          const tab = pane.tabs.find(t => t.id === tabId);
          if (tab) return { on: !!tab.auto_continue, stopAfter: tab.stop_after ?? null };
        }
      }
      return { on: false, stopAfter: null };
    },

    /** Effective composer open state: explicit per-tab value, else the default-open preference. */
    isComposerOpen(tabId: string): boolean {
      for (const ws of workspaces) {
        for (const pane of ws.panes) {
          const tab = pane.tabs.find(t => t.id === tabId);
          if (tab) return tab.composer_open ?? preferencesStore.composerDefaultOpen;
        }
      }
      return false;
    },

    toggleComposer(tabId: string) {
      for (const ws of workspaces) {
        for (const pane of ws.panes) {
          const tab = pane.tabs.find(t => t.id === tabId);
          if (tab) {
            const isOpen = !(tab.composer_open ?? preferencesStore.composerDefaultOpen);
            tab.composer_open = isOpen;
            commands.setTabComposerOpen(ws.id, pane.id, tabId, isOpen);
            return;
          }
        }
      }
    },

    setComposerDraft(tabId: string, draft: string | null) {
      for (const ws of workspaces) {
        for (const pane of ws.panes) {
          const tab = pane.tabs.find(t => t.id === tabId);
          if (tab) {
            tab.composer_draft = draft;
            commands.setTabComposerDraft(ws.id, pane.id, tabId, draft);
            return;
          }
        }
      }
    },


    async setTabNotes(workspaceId: string, paneId: string, tabId: string, notes: string | null) {
      await commands.setTabNotes(workspaceId, paneId, tabId, notes);
      const { tab } = findTab(workspaceId, paneId, tabId);
      if (tab) tab.notes = notes;
    },

    async addWorkspaceNote(workspaceId: string, content: string, mode: string | null): Promise<WorkspaceNote | null> {
      try {
        const note = await commands.addWorkspaceNote(workspaceId, content, mode);
        const ws = workspaces.find(w => w.id === workspaceId);
        if (ws) ws.workspace_notes.push(note);
        return note;
      } catch (e) {
        logError(`Failed to add workspace note: ${e}`);
        return null;
      }
    },

    async updateWorkspaceNote(workspaceId: string, noteId: string, content: string, mode: string | null) {
      await commands.updateWorkspaceNote(workspaceId, noteId, content, mode);
      const ws = workspaces.find(w => w.id === workspaceId);
      const note = ws?.workspace_notes.find(n => n.id === noteId);
      if (note) {
        note.content = content;
        note.mode = mode;
        note.updated_at = new Date().toISOString();
      }
    },

    async deleteWorkspaceNote(workspaceId: string, noteId: string) {
      await commands.deleteWorkspaceNote(workspaceId, noteId);
      const ws = workspaces.find(w => w.id === workspaceId);
      if (ws) {
        const idx = ws.workspace_notes.findIndex(n => n.id === noteId);
        if (idx >= 0) ws.workspace_notes.splice(idx, 1);
      }
    },

    async setTabNotesMode(workspaceId: string, paneId: string, tabId: string, notesMode: string | null) {
      await commands.setTabNotesMode(workspaceId, paneId, tabId, notesMode);
      const { tab } = findTab(workspaceId, paneId, tabId);
      if (tab) tab.notes_mode = notesMode;
    },
  };
}

export const workspacesStore = createWorkspacesStore();

/**
 * The name to show for a tab id, falling back to a short id when the tab is gone.
 *
 * Task rows, ledger entries and escalations all outlive the tab they name — an id that no
 * longer resolves is normal, not an error, so this never returns empty.
 */
export function tabDisplayName(tabId: string): string {
  for (const ws of workspacesStore.workspaces) {
    for (const pane of ws.panes) {
      const tab = pane.tabs.find(t => t.id === tabId);
      if (tab) return tab.name;
    }
  }
  // Archived too: a finished session keeps its done tasks, and a board chip reading
  // "a3f19c2b" instead of the session's name loses exactly the attribution archiving
  // was meant to preserve.
  for (const ws of workspacesStore.workspaces) {
    const archived = ws.archived_tabs.find(t => t.id === tabId);
    if (archived) return archived.archived_name || archived.name;
  }
  return tabId.slice(0, 8);
}

/**
 * Navigate to a specific tab by finding its workspace and pane.
 * Used by toast clicks and OS notification deep-links.
 */
export async function navigateToTab(tabId: string): Promise<void> {
  for (const ws of workspacesStore.workspaces) {
    for (const pane of ws.panes) {
      const tab = pane.tabs.find(t => t.id === tabId);
      if (tab) {
        if (ws.id !== workspacesStore.activeWorkspaceId) {
          await workspacesStore.setActiveWorkspace(ws.id);
        }
        const target = openTargetFor(tab, ws);
        // A Hive agent opens as its column in the Hive view (docs/hive.md §5), never as a tab.
        if (target.kind === 'hive') {
          dispatchHiveOpenColumn({ workspaceId: target.workspaceId, tabId: target.tabId });
          return;
        }
        // "Go to this tab" for a service tab means showing its console: there is no tab to
        // switch to (docs/stack.md §7), and `setActiveTab` would refuse, leaving a toast
        // click or an Overlord chip doing nothing at all.
        if (target.kind === 'service') {
          const { stackStore } = await import('$lib/stores/stack.svelte');
          const { copyKey } = await import('$lib/stack/model');
          stackStore.viewConsole(ws.id, copyKey(target.serviceId, tab.service_target ?? ''));
          return;
        }
        if (pane.active_tab_id !== tabId) {
          await workspacesStore.setActiveTab(ws.id, pane.id, tabId);
        } else {
          const { navHistoryStore } = await import('$lib/stores/navHistory.svelte');
          navHistoryStore.push({ workspaceId: ws.id, paneId: pane.id, tabId });
        }
        return;
      }
    }
  }
}
