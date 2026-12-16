<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import { workspacesStore } from '$lib/stores/workspaces.svelte';
  import { agentBridgeStore } from '$lib/stores/agentBridge.svelte';
  import { agentMeshStore } from '$lib/stores/agentMesh.svelte';
  import { terminalsStore } from '$lib/stores/terminals.svelte';
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import WorkspaceSidebar from '$lib/components/workspace/WorkspaceSidebar.svelte';
  import SplitContainer from '$lib/components/pane/SplitContainer.svelte';
  import MeshStageView from '$lib/components/MeshStageView.svelte';
  import HiveView from '$lib/components/hive/HiveView.svelte';
  import { hiveView } from '$lib/stores/hiveView.svelte';
  import ServiceConsole from '$lib/components/stack/ServiceConsole.svelte';
  import { stackStore } from '$lib/stores/stack.svelte';
  import TerminalPane from '$lib/components/terminal/TerminalPane.svelte';
  import EditorPane from '$lib/components/editor/EditorPane.svelte';
  import DiffPane from '$lib/components/editor/DiffPane.svelte';
  import OverlordBoard from '$lib/components/overlord/OverlordBoard.svelte';
  import ChangelogModal from '$lib/components/ChangelogModal.svelte';
  import SessionRestoreModal from '$lib/components/SessionRestoreModal.svelte';
  import RestoreKeychainMove from '$lib/components/RestoreKeychainMove.svelte';
  import { pendingRestoreMove, restoreSshCommand } from '$lib/utils/restoreAccount';
  import { clearMoveNotice } from '$lib/utils/remoteAccountToken';
  import { listen } from '@tauri-apps/api/event';
  import { navHistoryStore } from '$lib/stores/navHistory.svelte';
  import { pendingResumePanes, resumePane } from '$lib/stores/resumeGate.svelte';
  import Resizer from '$lib/components/Resizer.svelte';
  import Tooltip from '$lib/components/Tooltip.svelte';
  import IconButton from '$lib/components/ui/IconButton.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import FilesColumn from '$lib/components/filetree/FilesColumn.svelte';
  import { fileTreeStore } from '$lib/stores/fileTree.svelte';
  import { FILE_TREE_MAX_WIDTH, FILE_TREE_MIN_WIDTH } from '$lib/stores/workspaces.svelte';
  import { getVersion } from '@tauri-apps/api/app';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import { isMac, modLabel, modSymbol, altLabel } from '$lib/utils/platform';
  import * as commands from '$lib/tauri/commands';

  let loading = $state(true);
  let restoreMove = $state<{ item: commands.KeychainMove; resume: () => void } | null>(null);
  let showChangelog = $state(false);
  let appVersion = $state('');
  getVersion().then(v => { appVersion = v; });

  // Track which workspaces have been visited so we lazily mount terminals
  // on first activation but keep them alive across workspace switches.
  const activatedWorkspaceIds = new SvelteSet<string>();

  // Track which terminal tabs have been activated (became the active tab
  // while their workspace was visible). PTYs only spawn on first activation,
  // preventing idle tabs from accumulating bash processes and reader threads.
  const activatedTabIds = new SvelteSet<string>();

  let lastActiveWorkspaceId: string | null = null;
  // Skip resume gate on the very first workspace activation (app startup/restore).
  let initialActivationDone = false;

  // Sequential session-restore progress (drives SessionRestoreModal). On launch we
  // bring every tab that was live at last shutdown back one at a time — mounting
  // them all in a single reaction pinwheels the main thread (each xterm mount is a
  // layout + reflow). Restoring serially keeps the window responsive and lets the
  // user cancel.
  let restoreActive = $state(false);
  let restoreTotal = $state(0);
  let restoreDone = $state(0);
  let restoreCurrentLabel = $state('');
  let restoreCancelling = $state(false);
  // >0 while a restore/wake drive is pending or running. Starts at 1 (held for
  // the launch session restore) so startup work that must see the *settled* tab
  // set — e.g. the mesh auto-recheck — defers until respawns complete instead of
  // firing mid-restore against half-spawned members. A workspace resume raises
  // the gate again while its previously-live tabs are respawning.
  let restoreGate = $state(1);
  const restoreInProgress = $derived(restoreGate > 0);
  // Non-reactive guard read inside the async loop (no need to trigger effects).
  let restoreCancelled = false;
  // Only surface the modal for a meaningful restore — a 1-2 tab restore happens
  // silently (still serial) so normal launches don't flash a dialog.
  const RESTORE_MODAL_THRESHOLD = 3;

  $effect.pre(() => {
    const id = workspacesStore.activeWorkspaceId;

    // Read workspace structure outside untrack() so the effect re-runs when
    // panes, tabs, or active_tab_id change via fine-grained Svelte 5 reactivity.
    // Only SvelteSet mutations (activatedTabIds, activatedWorkspaceIds, pendingResumePanes)
    // stay inside untrack() to avoid effect_update_depth_exceeded.
    const ws = workspacesStore.workspaces.find(w => w.id === id);
    const paneSnapshots = ws?.panes.map(p => ({
      id: p.id,
      active_tab_id: p.active_tab_id,
      tabs: p.tabs,
    })) ?? [];

    // Snapshot suspended workspaces for cleanup
    const suspendedSnapshots: { id: string; panes: { id: string; tabIds: string[] }[] }[] = [];
    for (const w of workspacesStore.workspaces) {
      if (w.suspended) {
        suspendedSnapshots.push({
          id: w.id,
          panes: w.panes.map(p => ({ id: p.id, tabIds: p.tabs.map(t => t.id) })),
        });
      }
    }

    untrack(() => {
      const workspaceSwitched = id !== lastActiveWorkspaceId;
      if (id) {
        activatedWorkspaceIds.add(id);
        lastActiveWorkspaceId = id;
      }

      // Activate the current active tab in each pane of the active workspace.
      // Uses $effect.pre so activatedTabIds is updated before DOM render,
      // avoiding a frame where the tab slot is empty.
      // Full-session restore auto-resumes on visit instead of showing a manual
      // resume prompt on workspace switch.
      const fullRestore = preferencesStore.restoreSession && preferencesStore.sessionRestoreMode === 'all';
      // On workspace switch (not initial load), suspended tabs show a resume prompt.
      for (const paneSnap of paneSnapshots) {
        const tabId = paneSnap.active_tab_id;
        if (!tabId) continue;
        const tab = paneSnap.tabs.find(t => t.id === tabId);
        const isTerminal = tab && (tab.tab_type === 'terminal' || !tab.tab_type);
        // Only treat as suspended if the tab previously had a PTY (pty_id set but no live instance).
        // Brand-new tabs have pty_id === null and should activate immediately.
        // A PTY still alive in Rust with no pane here yet (a tab that just arrived from another
        // window) is not suspended: resuming it would spawn a second shell beside the live one.
        const isSuspended = isTerminal && !!tab?.pty_id && !terminalsStore.get(tabId) && !activatedTabIds.has(tabId)
          && !terminalsStore.canReattach(tab.pty_id);

        if (initialActivationDone && workspaceSwitched && isSuspended && !fullRestore) {
          // Workspace switch landed on a suspended tab — show resume prompt
          pendingResumePanes.add(paneSnap.id);
        } else if (pendingResumePanes.has(paneSnap.id) && isSuspended) {
          // Pane is pending resume and new active tab is also suspended — keep waiting
        } else if (pendingResumePanes.has(paneSnap.id)) {
          // User clicked a non-suspended tab within a pending-resume pane — activate it
          activatedTabIds.add(tabId);
          pendingResumePanes.delete(paneSnap.id);
        } else {
          activatedTabIds.add(tabId);
        }
      }
      if (workspaceSwitched) initialActivationDone = true;

      // Clean up suspended workspaces — remove from activated sets so their
      // TerminalPane/EditorPane/DiffPane components get destroyed, freeing resources.
      for (const snap of suspendedSnapshots) {
        if (activatedWorkspaceIds.has(snap.id)) {
          activatedWorkspaceIds.delete(snap.id);
          if (snap.id === lastActiveWorkspaceId) lastActiveWorkspaceId = null;
          for (const pane of snap.panes) {
            for (const tabId of pane.tabIds) {
              activatedTabIds.delete(tabId);
            }
            pendingResumePanes.delete(pane.id);
          }
        }
      }
    });
  });

  // When a pending-resume pane is resolved (user clicked resume or a tab),
  // listen for resumePane clearing the set and activate the current tab.
  $effect.pre(() => {
    const id = workspacesStore.activeWorkspaceId;
    // Re-run when pendingResumePanes changes size
    void pendingResumePanes.size;

    // Read pane data outside untrack() for fine-grained reactivity
    const ws = workspacesStore.workspaces.find(w => w.id === id);
    const paneData = ws?.panes.map(p => ({ id: p.id, active_tab_id: p.active_tab_id })) ?? [];

    untrack(() => {
      for (const p of paneData) {
        if (p.active_tab_id && !pendingResumePanes.has(p.id)) {
          activatedTabIds.add(p.active_tab_id);
        }
      }
    });
  });

  // When a mesh workspace becomes active (incl. on startup after an app restart), offer an
  // auto re-check if any of its agents dropped — agentMesh waits out auto-resume first.
  // Hold off while session restore is still respawning tabs: maybeAutoRecheck latches
  // (runs once per workspace) and its readiness probe would see the not-yet-restored
  // members as "dropped" and pop the mesh setup modal. Reading restoreInProgress here
  // makes the effect re-run when restore completes, firing the recheck against the
  // settled roster.
  $effect(() => {
    const id = workspacesStore.activeWorkspaceId;
    if (restoreInProgress) return;
    if (id) agentMeshStore.maybeAutoRecheck(id);
  });

  // Auto-suspend: periodically check for inactive workspaces
  $effect(() => {
    const minutes = preferencesStore.autoSuspendMinutes;
    if (!minutes) return;

    const interval = setInterval(() => {
      const cutoff = Date.now() - minutes * 60 * 1000;
      for (const ws of workspacesStore.workspaces) {
        if (ws.suspended) continue;
        if (ws.id === workspacesStore.activeWorkspaceId) continue;
        const lastActive = workspacesStore.lastSwitchedAt.get(ws.id);
        if (lastActive && lastActive < cutoff) {
          workspacesStore.suspendWorkspace(ws.id);
        }
      }
    }, 60_000); // check every minute

    return () => clearInterval(interval);
  });

  interface RestoreItem {
    ssh?: string | null;
    workspaceId: string;
    paneId: string;
    tabId: string;
    label: string;
    /** Programmatic wake of tabs whose strip order must stay put (Move project, workspace resume). */
    preserveOrder?: boolean;
  }

  // The ordered list of terminal tabs to bring back live. After the one-time boot
  // reconcile (Rust `reconcile_tab_liveness`), `pty_id` is authoritative — set ⟺
  // the tab had a live PTY at the last shutdown — and the suspend/close paths keep
  // it that way, so restore just respawns the pty_id-set tabs. Also covers a
  // still-running PTY on a window *reload* (reattach) and the visible workspace's
  // active tab (the activation effect mounts it regardless). Active workspace
  // first so the view the user is looking at comes back fastest; suspended
  // workspaces stay dormant.
  function buildRestoreList(inspectSsh = false): RestoreItem[] {
    const respawnLive = preferencesStore.restoreSession;
    const wss = workspacesStore.workspaces;
    const activeWsId = workspacesStore.activeWorkspaceId;
    const activeWs = wss.find(w => w.id === activeWsId);
    const orderedWs = activeWs
      ? [activeWs, ...wss.filter(w => w.id !== activeWsId)]
      : [...wss];

    const list: RestoreItem[] = [];
    for (const ws of orderedWs) {
      if (ws.suspended) continue;
      for (const pane of ws.panes) {
        const activeTab = pane.tabs.find(t => t.id === pane.active_tab_id);
        const orderedTabs = activeTab
          ? [activeTab, ...pane.tabs.filter(t => t.id !== pane.active_tab_id)]
          : [...pane.tabs];
        for (const tab of orderedTabs) {
          const isTerminal = tab.tab_type === 'terminal' || !tab.tab_type;
          if (!isTerminal) continue;
          const needsReattach = terminalsStore.shouldReattach(tab.pty_id);
          // pty_id set and not explicitly suspended ⟹ was live at last shutdown.
          const wasLive = respawnLive && !!tab.pty_id && !tab.suspended_at;
          // Live-at-suspend tab of a workspace load() just un-suspended (full
          // restore) — its pty_id was cleared at suspend, so the hint set is
          // the only marker.
          const pendingWake = workspacesStore.pendingWakeTabIds.has(tab.id);
          const isActiveVisible = ws.id === activeWsId && tab.id === pane.active_tab_id;
          if (!needsReattach && !wasLive && !pendingWake && !isActiveVisible) continue;
          list.push({
            ssh: inspectSsh && !terminalsStore.canReattach(tab.pty_id) ? restoreSshCommand(tab) : null,
            workspaceId: ws.id,
            paneId: pane.id,
            tabId: tab.id,
            label: `${ws.name} › ${tab.name || 'Terminal'}`,
          });
        }
      }
    }
    return list;
  }

  // Resolve once the tab's TerminalPane has registered (PTY spawned/reattached),
  // or after a timeout so one wedged tab can't stall the queue. Event-driven, not
  // polled — see terminalsStore.waitForRegister for why (occluded-window timer
  // throttling). The trailing breather lets that mount's layout/reflow finish
  // before the next one starts.
  async function waitForTabSettled(tabId: string, timeoutMs = 5000): Promise<void> {
    await terminalsStore.waitForRegister(tabId, timeoutMs);
    await new Promise((resolve) => setTimeout(resolve, 120));
  }

  // Drive a restore list serially, updating the progress modal as it goes.
  // Auto-resume commands fire inside each TerminalPane mount (we don't await
  // them — the queue only waits for the PTY to come up), so agents relaunch in
  // the background while the next tab restores. Shared by the launch session
  // restore and workspace resume (wake the tabs that were live at suspend).
  async function driveRestore(list: RestoreItem[]) {
    if (list.length === 0) return;

    restoreCancelled = false;
    restoreCancelling = false;
    restoreDone = 0;
    restoreTotal = list.length;
    restoreCurrentLabel = list[0].label;
    restoreActive = list.length >= RESTORE_MODAL_THRESHOLD;

    let nextIndex = 0;
    try {
      for (; nextIndex < list.length; nextIndex++) {
        if (restoreCancelled) break;
        const item = list[nextIndex];
        restoreCurrentLabel = item.label;
        try {
          const ws = workspacesStore.workspaces.find(w => w.id === item.workspaceId);
          const canWake = !!ws && !ws.suspended
            && ws.panes.some(p => p.id === item.paneId && p.tabs.some(t => t.id === item.tabId));
          if (!canWake) {
            if (item.preserveOrder) terminalsStore.clearPreserveOrderOnWake(item.tabId);
            restoreDone += 1;
            continue;
          }
          if (item.preserveOrder && !terminalsStore.get(item.tabId) && !terminalsStore.isSpawning(item.tabId)) {
            terminalsStore.markPreserveOrderOnWake(item.tabId);
          }
          // A woken tab shouldn't sit behind its pane's resume-on-click gate.
          pendingResumePanes.delete(item.paneId);
          activatedWorkspaceIds.add(item.workspaceId);
          activatedTabIds.add(item.tabId);
          await waitForTabSettled(item.tabId);
        } catch {
          // Never let one bad tab abort the whole restore.
        }
        restoreDone += 1;
      }
    } finally {
      // If cancelled mid-drain, un-started tabs remain suspended — drop their
      // preserve-order markers unless something else already started waking them.
      for (let i = nextIndex; i < list.length; i++) {
        const item = list[i];
        if (
          item.preserveOrder &&
          !terminalsStore.get(item.tabId) &&
          !terminalsStore.isSpawning(item.tabId) &&
          !activatedTabIds.has(item.tabId)
        ) {
          terminalsStore.clearPreserveOrderOnWake(item.tabId);
        }
      }
      restoreActive = false;
      restoreCancelling = false;
      restoreCurrentLabel = '';
    }
  }

  // Serialize drives — a workspace resume can land while the launch restore is
  // still draining; chaining keeps the mounts one-at-a-time globally.
  let restoreChain: Promise<void> = Promise.resolve();
  function queueRestore(list: RestoreItem[]): Promise<void> {
    restoreChain = restoreChain.then(() => driveRestore(list));
    return restoreChain;
  }

  async function runSessionRestore() {
    try {
      const list = buildRestoreList();
      workspacesStore.pendingWakeTabIds.clear();
      await queueRestore(list);
      // Saved folders that are gone — a project moved while maiTerm was closed. Asked after the
      // restore so the dialog doesn't sit on top of its progress; tabs that spawned meanwhile
      // held their resume (docs/relocate.md §4).
      void import('$lib/stores/relocate.svelte').then((m) => m.relocateStore.promptMissing());
    } finally {
      // Restore is done (or there was nothing to do, or it was cancelled mid-drain).
      // Release the gate so deferred startup work — the mesh auto-recheck — runs now
      // that the tab set has settled.
      restoreGate -= 1;
    }
  }

  // Stop the restore. Dismiss the modal immediately for a snappy feel; the loop
  // drains its in-flight tab then breaks. Tabs already brought up stay live; the
  // rest keep their pty_id and fall back to the normal resume-on-click gate.
  function cancelSessionRestore() {
    restoreCancelled = true;
    restoreCancelling = true;
    restoreActive = false;
  }

  onMount(() => {
    // Subscribe before inspection so a move in Preferences or a sibling
    // window can release this window too, even while its list is in flight.
    const movedDuringLoad = new Set<string>();
    const offMoved = isMac() ? listen<string>('setup-token-moved', ({ payload: id }) => {
      clearMoveNotice(id);
      if (loading) movedDuringLoad.add(id);
      if (restoreMove?.item.id === id) restoreMove.resume();
    }).catch(() => null) : null;
    workspacesStore.load().then(async () => {
      // Task tools may be called while this window waits for a Keychain decision.
      import('$lib/stores/tasks.svelte').then(m => m.tasksStore.rehydrate()).catch(() => {});
      // Hold even the visible tab until the operator has chosen. A reload
      // reattaches to existing PTYs without reading or moving credentials.
      if (isMac()) {
        await offMoved;
        const item = await pendingRestoreMove(buildRestoreList(true).map(row => row.ssh))
          .catch(() => null); // The per-tab handoff still reports genuine read errors.
        if (item && !movedDuringLoad.has(item.id)) {
          await new Promise<void>(resume => { restoreMove = { item, resume }; });
          restoreMove = null;
        }
        movedDuringLoad.clear();
      }
      loading = false;

      // Session restore: respawn the tabs that were live at last shutdown — by
      // then `pty_id` is the authoritative marker (the one-time boot reconcile
      // cleared the old high-watermark) — one at a time, with a progress modal.
      // The visible workspace's active tab is already activated by the $effect
      // above; runSessionRestore covers the rest and serializes the mounts so the
      // main thread stays responsive. The existingPtyId prop decides reattach
      // (live PTY, reload) vs respawn (restart) per tab at render time.
      // Fire-and-forget — nav history + bridge/mesh rehydrate below run now.
      runSessionRestore();

      // Stack services that were running when the app quit come back, in every workspace
      // of this window — a stopped one stays stopped (docs/stack.md §5).
      void stackStore.onLoaded();

      // Seed navigation history with the initial active tab
      const ws = workspacesStore.activeWorkspace;
      const pane = ws?.panes.find(p => p.id === ws.active_pane_id);
      if (ws && pane?.active_tab_id) {
        navHistoryStore.push({ workspaceId: ws.id, paneId: pane.id, tabId: pane.active_tab_id });
      }
      // Rebuild Agent Bridges from persisted state (after workspaces are loaded).
      agentBridgeStore.rehydrate();
      // Rebuild Mesh routers + topic registries from persisted state.
      import('$lib/stores/agentMesh.svelte').then(m => m.agentMeshStore.rehydrate()).catch(() => {});
      // Start the Overlord engine for this window (no-ops each tick unless enabled).
      import('$lib/stores/overlord.svelte').then(m => m.overlordStore.rehydrate()).catch(() => {});
    });

    // Listen for tab deactivation requests (e.g. "Suspend Other Tabs")
    function handleDeactivateTabs(e: Event) {
      const tabIds = (e as CustomEvent<string[]>).detail;
      for (const id of tabIds) activatedTabIds.delete(id);
    }
    window.addEventListener('deactivate-tabs', handleDeactivateTabs);

    // Mount a tab that isn't its pane's active tab, so its TerminalPane spawns a PTY and its
    // auto-resume fires — without switching what the desktop is showing. Callers: mesh setup's
    // "Wake all", a maiLink-created new conversation and an approved `createTab` (both land in the
    // background by design). Also clears any pending-resume gate on its pane so it doesn't sit
    // waiting, and activates its WORKSPACE: terminals render only for activated workspaces, and
    // `createTab` can target one not visited since launch, whose agent would otherwise wait for
    // the human to open it (review of 869d6aed). Only this tab mounts, since every terminal is
    // also gated on `activatedTabIds`. A suspended workspace is not activated here.
    function handleActivateTab(e: Event) {
      const tabId = (e as CustomEvent<string>).detail;
      if (!tabId) return;
      for (const ws of workspacesStore.workspaces) {
        const pane = ws.panes.find(p => p.tabs.some(t => t.id === tabId));
        if (!pane) continue;
        pendingResumePanes.delete(pane.id);
        if (!ws.suspended) activatedWorkspaceIds.add(ws.id);
        break;
      }
      activatedTabIds.add(tabId);
    }
    window.addEventListener('activate-tab', handleActivateTab);

    // Workspace resume: bring back the tabs that were live when it was suspended,
    // serially like session restore. The gate is raised synchronously — the store
    // dispatches this before setActiveWorkspace — so the mesh auto-recheck effect
    // fired by the imminent workspace switch waits for the settled roster.
    function handleWorkspaceResumeTabs(e: Event) {
      const items = (e as CustomEvent<RestoreItem[]>).detail;
      if (!items?.length) return;
      for (const item of items) {
        if (item.preserveOrder && !terminalsStore.get(item.tabId) && !terminalsStore.isSpawning(item.tabId)) {
          terminalsStore.markPreserveOrderOnWake(item.tabId);
        }
      }
      restoreGate += 1;
      queueRestore(items).finally(() => { restoreGate -= 1; });
    }
    window.addEventListener('workspace-resume-tabs', handleWorkspaceResumeTabs);

    return () => {
      void offMoved?.then(off => off?.());
      window.removeEventListener('deactivate-tabs', handleDeactivateTabs);
      window.removeEventListener('activate-tab', handleActivateTab);
      window.removeEventListener('workspace-resume-tabs', handleWorkspaceResumeTabs);
    };
  });

  function handleSidebarResize(delta: number) {
    workspacesStore.setSidebarWidth(workspacesStore.sidebarWidth + delta);
  }

  function handleSidebarResizeEnd() {
    workspacesStore.saveSidebarWidth();
  }

  // ── Files column (docs/file-tree.md §3.1) ───────────────────────────────────────────────
  const filesOpen = $derived(preferencesStore.fileTreeEnabled && workspacesStore.fileTreeOpen);

  // A preview tab that gets edited, or closed, stops being a preview (§10.5). Here rather
  // than in the column so it holds while the column is closed.
  $effect(() => {
    void workspacesStore.workspaces;
    fileTreeStore.settlePreviews();
  });

  // Ghost resize: while dragging only a 2 px guide moves; the column and every terminal stay
  // put, and the width is committed (and saved) once, on pointerup. A width change at a
  // streaming agent duplicates its scrollback, so one gesture must be one resize, not sixty.
  let filesColEl = $state<HTMLDivElement | null>(null);
  let ghostX = $state<number | null>(null);

  function startFilesResize(e: PointerEvent) {
    if (e.button !== 0 || !filesColEl) return;
    e.preventDefault();
    const handle = e.currentTarget as HTMLElement;
    const left = filesColEl.getBoundingClientRect().left;
    const clampX = (x: number) => Math.min(left + FILE_TREE_MAX_WIDTH, Math.max(left + FILE_TREE_MIN_WIDTH, x));
    handle.setPointerCapture(e.pointerId);
    ghostX = clampX(e.clientX);
    const move = (m: PointerEvent) => { ghostX = clampX(m.clientX); };
    const end = (commit: boolean) => {
      handle.removeEventListener('pointermove', move);
      handle.removeEventListener('pointerup', up);
      handle.removeEventListener('pointercancel', cancel);
      window.removeEventListener('keydown', esc, true);
      if (handle.hasPointerCapture(e.pointerId)) handle.releasePointerCapture(e.pointerId);
      const x = ghostX;
      ghostX = null;
      if (commit && x !== null) void workspacesStore.setFileTreeWidth(x - left);
    };
    const up = () => end(true);
    const cancel = () => end(false);
    const esc = (k: KeyboardEvent) => {
      if (k.key !== 'Escape') return;
      k.preventDefault();
      k.stopPropagation();
      end(false);
    };
    handle.addEventListener('pointermove', move);
    handle.addEventListener('pointerup', up);
    handle.addEventListener('pointercancel', cancel);
    window.addEventListener('keydown', esc, true);
  }

  function handleTitlebarMouseDown(e: MouseEvent) {
    if (e.button === 0) getCurrentWindow().startDragging();
  }

  // ── Window name ───────────────────────────────────────────────────────────
  // The titlebar shows the window's own name when it has one, and falls back to the active
  // workspace otherwise. The name is also what maiLink and `listWindows` show — without it
  // they have only the label ("main", or "window-<uuid>") to call a window by.
  let editingWindowName = $state(false);
  let windowNameDraft = $state('');
  let windowNameInput = $state<HTMLInputElement | null>(null);

  const titlebarText = $derived(
    workspacesStore.windowName ?? workspacesStore.activeWorkspace?.name ?? ''
  );

  async function startWindowNameEdit() {
    windowNameDraft = workspacesStore.windowName ?? '';
    editingWindowName = true;
    // Explicit focus, not `autofocus` — see the autofocus pitfall in CLAUDE.md. On `tick`
    // rather than `requestAnimationFrame`: an occluded webview pauses rAF, and the input
    // would then sit there taking no typing.
    await tick();
    windowNameInput?.focus();
    windowNameInput?.select();
  }

  function commitWindowName() {
    if (!editingWindowName) return;
    editingWindowName = false;
    // Blank clears the name, so the titlebar goes back to the active workspace.
    workspacesStore.setWindowName(windowNameDraft);
    endWindowNameEdit();
  }

  /** Hand the keyboard back to the terminal, as every other transient input here does.
   *  Removing the focused input does NOT fire blur in WebKit, so without this the next
   *  keystroke goes to <body> and the terminal silently stops taking typing. */
  function endWindowNameEdit() {
    const tab = workspacesStore.activeTab;
    if (tab?.tab_type === 'terminal') terminalsStore.focusTerminal(tab.id);
  }

  function handleWindowNameKeydown(e: KeyboardEvent) {
    if (e.key === 'Enter') {
      e.preventDefault();
      e.stopPropagation();
      commitWindowName();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      editingWindowName = false; // discard; the blur that follows finds nothing to commit
      endWindowNameEdit();
    }
  }

  /** Dragging the window by its name.
   *
   *  The name can't just be part of the parent's drag region: `startDragging()` on the first
   *  mousedown of a double-click hands the gesture to the OS, which swallows the `dblclick`
   *  that opens the editor. So this region waits for actual movement before it starts the
   *  drag — a stationary press stays in the webview and becomes a double-click. */
  function handleWindowNameMouseDown(e: MouseEvent) {
    if (e.button !== 0) return;
    e.stopPropagation(); // the parent would start dragging immediately
    const from = { x: e.screenX, y: e.screenY };
    const onMove = (m: MouseEvent) => {
      if (Math.hypot(m.screenX - from.x, m.screenY - from.y) < 4) return;
      cleanup();
      getCurrentWindow().startDragging();
    };
    const cleanup = () => {
      window.removeEventListener('mousemove', onMove);
      window.removeEventListener('mouseup', cleanup);
    };
    window.addEventListener('mousemove', onMove);
    window.addEventListener('mouseup', cleanup);
  }
</script>

<div class="app">
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="titlebar" onmousedown={handleTitlebarMouseDown}>
    {#if editingWindowName}
      <input
        class="titlebar-input"
        type="text"
        placeholder="Window name"
        bind:value={windowNameDraft}
        bind:this={windowNameInput}
        onmousedown={(e) => e.stopPropagation()}
        onblur={commitWindowName}
        onkeydown={handleWindowNameKeydown}
      />
    {:else}
      <Tooltip text="Double-click to name this window">
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <span
          class="titlebar-text"
          onmousedown={handleWindowNameMouseDown}
          ondblclick={startWindowNameEdit}
        >{titlebarText}</span>
      </Tooltip>
    {/if}
    {#if !loading && preferencesStore.fileTreeEnabled && workspacesStore.sidebarCollapsed}
      <!-- The sidebar's top strip carries this toggle; it is here only while that is hidden. -->
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="titlebar-actions" onmousedown={(e) => e.stopPropagation()}>
        <IconButton
          tooltip={`${workspacesStore.fileTreeOpen ? 'Hide' : 'Show'} Files (${modSymbol}⇧B)`}
          size={24}
          active={workspacesStore.fileTreeOpen}
          aria-pressed={workspacesStore.fileTreeOpen}
          onclick={() => fileTreeStore.toggleColumn()}
        >
          <Icon name="folder" size={14} />
        </IconButton>
        {#if fileTreeStore.pointerWaiting}
          <!-- An agent pointed at a file while Files was closed (revealInTree never opens it). -->
          <span class="files-pointed" aria-hidden="true"></span>
        {/if}
      </div>
    {/if}
  </div>
  <div class="app-body">
    {#if loading}
      <div class="loading">
        {#if restoreMove}
          <RestoreKeychainMove item={restoreMove.item} oncontinue={restoreMove.resume} />
        {:else}
          <div class="loading-logo" role="img" aria-label="maiTerm"></div>
        {/if}
      </div>
    {:else}
      <div
        class="sidebar-wrapper"
        class:collapsed={workspacesStore.sidebarCollapsed}
        style="width: {workspacesStore.sidebarCollapsed ? 0 : workspacesStore.sidebarWidth + 4}px"
      >
        <WorkspaceSidebar width={workspacesStore.sidebarWidth} onversionclick={() => showChangelog = true} onhelp={() => commands.openHelpWindow(workspacesStore.activeTab?.tab_type === 'editor' ? 'editor' : undefined)} />
        <Resizer direction="horizontal" onresize={handleSidebarResize} onresizeend={handleSidebarResizeEnd} />
      </div>
      {#if workspacesStore.sidebarCollapsed}
        <button class="sidebar-expand" onclick={() => workspacesStore.toggleSidebar()} title="Expand sidebar ({modSymbol}B)">
          <span class="expand-icon">&#x203A;</span>
        </button>
      {/if}

      {#if filesOpen}
        <!-- No width transition, and opening/closing is instant (§3.1). -->
        <div class="files-wrapper" bind:this={filesColEl} style="width: {workspacesStore.fileTreeWidth}px">
          <FilesColumn />
          <!-- svelte-ignore a11y_no_static_element_interactions -->
          <div class="files-resizer" class:dragging={ghostX !== null} onpointerdown={startFilesResize}></div>
        </div>
        {#if ghostX !== null}
          <div class="files-ghost" style="left: {ghostX - 1}px"></div>
        {/if}
      {/if}

      <main class="main-content">
        {#if workspacesStore.activeWorkspace}
          {@const workspace = workspacesStore.activeWorkspace}
          {#if workspace.hive}
            <!-- A Hive's columns are the whole main area (docs/hive.md §4.1): its tabs are hidden,
                 and its terminals never show here. -->
            {#key workspace.id}
              <HiveView workspaceId={workspace.id} />
            {/key}
          {:else if workspace.bridge_all && agentMeshStore.isStageView(workspace.id)}
            <!-- Mesh stage/filmstrip layout replaces the split tree for this workspace.
                 Terminals portal into its stage/filmstrip slots (data-terminal-slot). -->
            {#key workspace.id}
              <MeshStageView workspaceId={workspace.id} />
            {/key}
          {:else if workspace.split_root}
            {#key workspace.id}
              <SplitContainer
                node={workspace.split_root}
                workspaceId={workspace.id}
                panes={workspace.panes}
              />
            {/key}
          {/if}
          <!-- Floats over the split tree; renders nothing unless a service is being shown. -->
          <ServiceConsole workspaceId={workspace.id} />
        {:else}
          {@const suspendedWorkspaces = workspacesStore.workspaces.filter(w => w.suspended)}
          {@const activeWorkspaces = workspacesStore.workspaces.filter(w => !w.suspended)}
          <div class="empty-state">
            {#if suspendedWorkspaces.length > 0}
              {#if activeWorkspaces.length > 0}
                <p>This workspace is suspended</p>
                <p class="hint">Switch to an active workspace</p>
                <div class="suspended-list">
                  {#each activeWorkspaces as ws (ws.id)}
                    <button class="resume-btn" onclick={() => workspacesStore.setActiveWorkspace(ws.id)}>
                      {ws.name}
                    </button>
                  {/each}
                </div>
                <p class="hint" style="margin-top: 16px">Or resume a suspended workspace</p>
                <div class="suspended-list">
                  {#each suspendedWorkspaces as ws (ws.id)}
                    <button class="resume-btn suspended" onclick={() => workspacesStore.resumeWorkspace(ws.id)}>
                      {ws.name}
                    </button>
                  {/each}
                </div>
              {:else}
                <p>All workspaces suspended</p>
                <div class="suspended-list">
                  {#each suspendedWorkspaces as ws (ws.id)}
                    <button class="resume-btn" onclick={() => workspacesStore.resumeWorkspace(ws.id)}>
                      {ws.name}
                    </button>
                  {/each}
                </div>
              {/if}
              <p class="hint">Click to resume, or press <kbd>{modLabel}+N</kbd> to create a new workspace</p>
            {:else}
              <p>No workspace selected</p>
              <p>Press <kbd>{modLabel}+N</kbd> to create a new workspace</p>
            {/if}
          </div>
        {/if}

        <!-- Portal layer: terminals rendered flat across visited workspaces so they
             survive both split tree changes and workspace switches.
             Lazy: only mounts terminals once a workspace is first activated. -->
        <div class="terminal-host">
          {#each workspacesStore.workspaces.filter(w => activatedWorkspaceIds.has(w.id)) as ws (ws.id)}
            {@const meshStage = ws.id === workspacesStore.activeWorkspaceId && ws.bridge_all && agentMeshStore.isStageView(ws.id)}
            {#each ws.panes as pane (pane.id)}
              {#each pane.tabs as tab (tab.id)}
                {#if tab.tab_type === 'diff' && tab.diff_context}
                  <DiffPane
                    workspaceId={ws.id}
                    paneId={pane.id}
                    tabId={tab.id}
                    visible={!meshStage && tab.id === pane.active_tab_id && ws.id === workspacesStore.activeWorkspaceId}
                    diffContext={tab.diff_context}
                  />
                {:else if tab.tab_type === 'board'}
                  <OverlordBoard
                    workspaceId={ws.id}
                    paneId={pane.id}
                    tabId={tab.id}
                    visible={!meshStage && tab.id === pane.active_tab_id && ws.id === workspacesStore.activeWorkspaceId}
                  />
                {:else if tab.tab_type === 'editor' && tab.editor_file}
                  <EditorPane
                    workspaceId={ws.id}
                    paneId={pane.id}
                    tabId={tab.id}
                    visible={!meshStage && tab.id === pane.active_tab_id && ws.id === workspacesStore.activeWorkspaceId}
                    editorFile={tab.editor_file}
                  />
                {:else if tab.tab_type === 'terminal' && (activatedTabIds.has(tab.id) || (meshStage && agentMeshStore.isMeshMemberTab(tab.id)))}
                  {@const inConsole = !!tab.service_id && ws.id === workspacesStore.activeWorkspaceId && stackStore.consoleTabId(ws.id) === tab.id}
                  <TerminalPane
                    workspaceId={ws.id}
                    paneId={pane.id}
                    tabId={tab.id}
                    existingPtyId={(terminalsStore.get(tab.id) || terminalsStore.canReattach(tab.pty_id)) ? tab.pty_id : null}
                    visible={tab.hive_role
                      ? ws.id === workspacesStore.activeWorkspaceId && hiveView.terminalVisible(ws.id, tab.id)
                      : (inConsole || (meshStage ? agentMeshStore.isMeshMemberTab(tab.id) : (tab.id === pane.active_tab_id && ws.id === workspacesStore.activeWorkspaceId)))}
                    fixedSize={!!tab.hive_role}
                    restoreCwd={tab.restore_cwd}
                    restoreSshCommand={tab.restore_ssh_command}
                    restoreRemoteCwd={tab.restore_remote_cwd}
                    autoResumeCwd={tab.auto_resume_cwd}
                    autoResumeSshCommand={tab.auto_resume_ssh_command}
                    autoResumeRemoteCwd={tab.auto_resume_remote_cwd}
                    autoResumeCommand={tab.auto_resume_command}
                    autoResumeRememberedCommand={tab.auto_resume_remembered_command}
                    autoResumePinned={tab.auto_resume_pinned}
                    autoResumeEnabled={tab.auto_resume_enabled}
                    triggerVariables={tab.trigger_variables}
                    hiveRole={tab.hive_role}
                  />
                {/if}
              {/each}
            {/each}
          {/each}
        </div>
      </main>
    {/if}
  </div>
</div>

<ChangelogModal open={showChangelog} onclose={() => showChangelog = false} version={appVersion} />

{#if restoreActive}
  <SessionRestoreModal
    total={restoreTotal}
    done={restoreDone}
    currentLabel={restoreCurrentLabel}
    cancelling={restoreCancelling}
    oncancel={cancelSessionRestore}
  />
{/if}

<style>
  .app {
    height: 100vh;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }

  .titlebar {
    position: relative;
    height: 36px;
    flex-shrink: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    background: var(--bg-medium);
    border-bottom: 1px solid var(--bg-light);
  }

  .titlebar-text {
    font-size: 0.923rem;
    color: var(--fg);
    cursor: default;
    max-width: 60vw;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .titlebar-input {
    font-family: inherit;
    font-size: 0.923rem;
    color: var(--fg);
    background: var(--bg-dark);
    border: 1px solid var(--accent);
    border-radius: 3px;
    padding: 1px 6px;
    width: min(320px, 50vw);
    text-align: center;
    outline: none;
  }

  .app-body {
    flex: 1;
    display: flex;
    overflow: hidden;
  }

  .loading {
    flex: 1;
    display: flex;
    align-items: center;
    justify-content: center;
  }

  .loading-logo {
    height: 48px;
    aspect-ratio: 1661 / 320;
    opacity: 0.5;
    background: var(--logo-url, url(/logo-light.png)) center / contain no-repeat;
  }

  .sidebar-wrapper {
    flex-shrink: 0;
    display: flex;
    overflow: hidden;
    transition: width 0.2s ease;
  }

  .sidebar-wrapper.collapsed {
    width: 0 !important;
  }

  .titlebar-actions {
    position: absolute;
    right: 8px;
    top: 0;
    bottom: 0;
    display: flex;
    align-items: center;
  }

  .files-pointed {
    position: absolute;
    top: 9px;
    right: 1px;
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--accent);
    pointer-events: none;
  }

  .files-wrapper {
    flex-shrink: 0;
    display: flex;
    position: relative;
    border-right: 1px solid var(--bg-light);
    overflow: hidden;
  }

  .files-resizer {
    position: absolute;
    top: 0;
    right: 0;
    bottom: 0;
    width: 5px;
    cursor: col-resize;
    z-index: 3;
  }

  .files-resizer:hover,
  .files-resizer.dragging {
    background: color-mix(in srgb, var(--accent) 35%, transparent);
  }

  .files-ghost {
    position: fixed;
    top: 0;
    bottom: 0;
    width: 2px;
    background: var(--accent);
    pointer-events: none;
    z-index: 9000;
  }

  .main-content {
    flex: 1;
    display: flex;
    min-width: 0;
    background: var(--bg-dark);
    /* The service console drawer anchors to this box, so it covers the terminal area and
       leaves the sidebar clickable (docs/stack.md §7). */
    position: relative;
  }

  .empty-state {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 8px;
    color: var(--fg-dim);
  }

  .empty-state kbd {
    padding: 2px 6px;
    background: var(--bg-medium);
    border-radius: 4px;
    font-family: inherit;
  }

  .empty-state .hint {
    font-size: 0.85em;
    margin-top: 8px;
  }

  .suspended-list {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin-top: 8px;
    max-height: 300px;
    overflow-y: auto;
  }

  .resume-btn {
    padding: 8px 20px;
    background: var(--bg-medium);
    color: var(--fg);
    border: 1px solid var(--bg-light);
    border-radius: 6px;
    cursor: pointer;
    font-family: inherit;
    font-size: 0.9em;
    transition: background 0.15s, border-color 0.15s;
  }

  .resume-btn:hover {
    background: var(--bg-light);
    border-color: var(--accent);
  }

  .resume-btn.suspended {
    opacity: 0.7;
  }

  .terminal-host {
    position: absolute;
    width: 0;
    height: 0;
    overflow: hidden;
    pointer-events: none;
  }

  .sidebar-expand {
    flex-shrink: 0;
    width: 20px;
    background: var(--bg-medium);
    border: none;
    border-right: 1px solid var(--bg-light);
    cursor: pointer;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 0;
    transition: background 0.1s;
  }

  .sidebar-expand:hover {
    background: var(--bg-light);
  }

  .expand-icon {
    color: var(--fg-dim);
    font-size: 1.231rem;
    line-height: 1;
  }

  .sidebar-expand:hover .expand-icon {
    color: var(--fg);
  }
</style>
