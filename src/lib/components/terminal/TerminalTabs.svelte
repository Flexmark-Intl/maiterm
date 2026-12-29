<script lang="ts">
  import { tick, onDestroy, untrack } from 'svelte';
  import type { Tab, Pane } from '$lib/tauri/types';
  import { workspacesStore } from '$lib/stores/workspaces.svelte';
  import { activityStore } from '$lib/stores/activity.svelte';
  import { terminalsStore } from '$lib/stores/terminals.svelte';
  import { restoreQueue } from '$lib/stores/restoreQueue.svelte';
  import { pendingResumePanes, resumePane } from '$lib/stores/resumeGate.svelte';
  import type { OscState } from '$lib/stores/terminals.svelte';
  import { modLabel, isModKey } from '$lib/utils/platform';
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { getCompiledTitlePatterns, extractDirFromTitle } from '$lib/utils/promptPattern';
  import { onVariablesChange, interpolateVariables } from '$lib/stores/triggers.svelte';
  import { isEditorDirty } from '$lib/stores/editorRegistry.svelte';
  import { getBridgeStatus } from '$lib/stores/sshMcpBridge.svelte';
  import { claudeStateStore } from '$lib/stores/agentState.svelte';
  import { programStatusStore } from '$lib/stores/programStatus.svelte';
  import { programStatusTooltip } from '$lib/programStatus/model';
  import { agentBridgeStore } from '$lib/stores/agentBridge.svelte';
  import { browserLinkStore } from '$lib/stores/browserLink.svelte';
  import { sshDisconnectStore, replaySsh } from '$lib/stores/sshDisconnect.svelte';
  import { isImageFile, isPdfFile } from '$lib/utils/languageDetect';
  import Icon from '$lib/components/Icon.svelte';
  import StatusDot from '$lib/components/ui/StatusDot.svelte';
  import IconButton from '$lib/components/ui/IconButton.svelte';
  import Tooltip from '$lib/components/Tooltip.svelte';
  import TabListMenu from './TabListMenu.svelte';
  import ContextMenu, { type MenuItem } from '$lib/components/ContextMenu.svelte';
  import { tabMoveItem } from '$lib/stores/windowMove';
  import { badgeSummary } from '$lib/followUps/model';
  import { waitingStore, waitingTone } from '$lib/stores/waiting.svelte';
  import type { MoveTargetWindow } from '$lib/tauri/types';
  import { writeText as clipboardWriteText } from '@tauri-apps/plugin-clipboard-manager';
  import { toastStore } from '$lib/stores/toasts.svelte';
  import * as commands from '$lib/tauri/commands';
  import { stageRemoteFileTemp } from '$lib/tauri/commands';
  import { error as logError } from '@tauri-apps/plugin-log';
  import { fileTreeStore } from '$lib/stores/fileTree.svelte';
  import { stripScrollDelta } from '$lib/utils/horizontalWheel';
  import { observeResizeNextFrame } from '$lib/utils/frameResize';
  import { collectTabsToPromote, type PromotionState } from '$lib/utils/tabPromotion';
  import { isServiceTab, isStripHidden } from '$lib/workspace/hiddenTabs';
  import { getMeshReadiness, meshReadinessTooltip, MESH_UNREADY_GRACE_MS } from '$lib/stores/meshReadiness';

  interface Props {
    workspaceId: string;
    pane: Pane;
  }

  let { workspaceId, pane }: Props = $props();

  let archiveDropdownOpen = $state(false);
  let archiveDropdownEl = $state<HTMLElement | null>(null);
  let archiveDropdownPos = $state<{ top: number; left?: number; right?: number }>({ top: 0, left: 0 });
  const archivedTabs = $derived(
    [...(workspacesStore.workspaces.find(w => w.id === workspaceId)?.archived_tabs ?? [])]
      .sort((a, b) => {
        const aTime = a.archived_at ? new Date(a.archived_at).getTime() : 0;
        const bTime = b.archived_at ? new Date(b.archived_at).getTime() : 0;
        return bTime - aTime; // most recent first
      })
  );
  const archiveItems = $derived(
    archivedTabs.map(t => ({
      tab: t,
      label: t.archived_name ?? t.name,
      meta: t.archived_at ? relativeTime(t.archived_at) : null,
    }))
  );

  // Overflow menu: tabs scrolled out of view in the bar (not fully visible).
  let overflowDropdownOpen = $state(false);
  let overflowDropdownEl = $state<HTMLElement | null>(null);
  let overflowDropdownPos = $state<{ top: number; left?: number; right?: number }>({ top: 0 });
  let overflowTabIds = $state<Set<string>>(new Set());

  let editingId = $state<string | null>(null);
  let editingName = $state('');
  let editingOriginalName = '';
  let editInput = $state<HTMLInputElement | null>(null);

  // Track OSC titles for tabs in this pane.
  // Seed from existing terminal state so titles survive component recreation
  // (e.g., workspace switch destroys and recreates SplitPane → TerminalTabs).
  let oscTitles = $state<Map<string, string>>(new Map());
  // svelte-ignore state_referenced_locally -- intentional one-time seed from existing terminal state; live updates come from onOscChange subscription below
  for (const tab of pane.tabs) {
    const osc = terminalsStore.getOsc(tab.id);
    // svelte-ignore state_referenced_locally
    if (osc?.title) oscTitles.set(tab.id, osc.title);
  }

  const unsubOsc = terminalsStore.onOscChange((tabId: string, osc: OscState) => {
    if (osc.title && pane.tabs.some(t => t.id === tabId)) {
      oscTitles = new Map(oscTitles);
      oscTitles.set(tabId, osc.title);
    }
  });
  onDestroy(unsubOsc);

  // Follow-up badges read relative times ("next in 12m") and flip to "due" as time passes;
  // nothing else re-renders a quiet tab, so tick while this pane has any to show.
  let followUpNow = $state(Date.now());
  /** What each tab's agent is waiting on the human for. The badge is for tabs not on screen:
   *  the one showing has its corner card (WaitingCorner). */
  const waiting = $derived(waitingStore.byTab());
  const paneHasFollowUps = $derived(pane.tabs.some(t => (t.follow_ups?.length ?? 0) > 0));
  $effect(() => {
    if (!paneHasFollowUps) return;
    followUpNow = Date.now();
    const t = setInterval(() => { followUpNow = Date.now(); }, 30_000);
    return () => clearInterval(t);
  });

  // Mesh readiness grace-window expiry (docs/mesh-workspace.md §6). Deliberately does NOT
  // read `claudeStateStore` here so per-tab `SessionTable` isolation stays intact — each tab
  // computes its own readiness inside the `{#each}` using its already-read `claudeState`.
  // Here we only track the earliest absolute grace deadline across freshly spawned agent tabs
  // so one timer fires when it expires (zero polling once settled, zero churn on tool hooks).
  const isMeshWorkspace = $derived(
    !!workspacesStore.workspaces.find((w) => w.id === workspaceId)?.bridge_all,
  );
  let meshReadinessNow = $state(Date.now());
  const meshGraceDeadline = $derived.by(() => {
    if (!isMeshWorkspace) return null;
    let earliest: number | null = null;
    for (const tab of pane.tabs) {
      if ((tab.tab_type ?? 'terminal') !== 'terminal' || isServiceTab(tab) || tab.hive_role || tab.suspended_at || !tab.runtime) continue;
      const inst = terminalsStore.get(tab.id);
      if (!inst || inst.registeredAt <= 0) continue;
      const deadline = inst.registeredAt + MESH_UNREADY_GRACE_MS;
      if (deadline > meshReadinessNow && (earliest === null || deadline < earliest)) {
        earliest = deadline;
      }
    }
    return earliest;
  });
  $effect(() => {
    const deadline = meshGraceDeadline;
    if (deadline === null) return;
    const delay = Math.max(50, deadline - Date.now() + 50);
    const t = setTimeout(() => { meshReadinessNow = Date.now(); }, delay);
    return () => clearTimeout(t);
  });

  // Track modifier key for "modifier" tab button style.
  // Only register listeners when the preference is active.
  let modHeld = $state(false);
  $effect(() => {
    if (preferencesStore.tabButtonStyle !== 'modifier') {
      modHeld = false;
      return;
    }
    function onKeyDown(e: KeyboardEvent) { if (isModKey(e)) modHeld = true; }
    function onKeyUp(e: KeyboardEvent) { if (!e.metaKey && !e.ctrlKey) modHeld = false; }
    function onBlur() { modHeld = false; }
    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('keyup', onKeyUp);
    window.addEventListener('blur', onBlur);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('keyup', onKeyUp);
      window.removeEventListener('blur', onBlur);
    };
  });

  // Display-order tabs: pinned tabs always cluster at the front (in their
  // drag-orderable storage order), then — when groupActiveTabs is on — active
  // (non-suspended) tabs, then suspended tabs, each preserving relative order.
  // Pinned tabs are exempt from the active/suspended split: they hold their slot
  // regardless of liveness.
  //
  /** The tabs this strip shows. A stack service's tab is NOT one of them (docs/stack.md §7):
   *  it has no close button to kill the service with, takes no slot in Cmd+1-9, and is
   *  watched in the console drawer instead. Nor is a Hive tab (docs/hive.md §5), seen in the
   *  Hive view. Everything below derives from this, never from `pane.tabs` — a raw count
   *  here reads "3 tabs" to the user's "1". */
  const visibleTabs = $derived(pane.tabs.filter(t => !isStripHidden(t)));
  const groupedTabs = $derived.by(() => {
    const pinned = visibleTabs.filter(t => t.pinned);
    const rest = visibleTabs.filter(t => !t.pinned);
    if (!preferencesStore.groupActiveTabs) {
      // No active-grouping — but pinned still cluster at the front.
      if (pinned.length === 0) return { tabs: visibleTabs, activeCount: 0, pinnedCount: 0 };
      return { tabs: [...pinned, ...rest], activeCount: 0, pinnedCount: pinned.length };
    }
    // Read instanceVersion to re-derive when terminals register/unregister
    void terminalsStore.instanceVersion;
    const active: Tab[] = [];
    const suspended: Tab[] = [];
    for (const tab of rest) {
      const isTerminal = tab.tab_type === 'terminal' || !tab.tab_type;
      // A tab waiting its turn in a restore already sits where it will be once it is up.
      if (isTerminal && !terminalsStore.get(tab.id) && !terminalsStore.isSpawning(tab.id) && !restoreQueue.isQueued(tab.id)) {
        suspended.push(tab);
      } else {
        active.push(tab);
      }
    }
    return {
      tabs: [...pinned, ...active, ...suspended],
      // Divider sits before the first suspended (unpinned) tab — after the pinned
      // cluster and the unpinned-active group.
      activeCount: suspended.length > 0 ? pinned.length + active.length : 0,
      pinnedCount: pinned.length,
    };
  });
  const displayTabs = $derived(groupedTabs.tabs);
  const activeGroupCount = $derived(groupedTabs.activeCount);
  const pinnedCount = $derived(groupedTabs.pinnedCount);

  // Tabs scrolled out of view (not fully visible) in the bar, in display order.
  const overflowTabs = $derived(displayTabs.filter(t => overflowTabIds.has(t.id)));
  const overflowItems = $derived(overflowTabs.map(t => {
    // Only suspended terminals carry an "age" — how long since they were
    // suspended. Live (active) tabs and viewers have none.
    const isTerm = t.tab_type === 'terminal' || !t.tab_type;
    const isLive = !!(terminalsStore.get(t.id) || terminalsStore.isSpawning(t.id));
    const meta = isTerm && !isLive && t.suspended_at ? relativeTime(t.suspended_at) : null;
    return { tab: t, label: displayName(t), meta };
  }));

  // When grouping first turns on, auto-switch away from a suspended tab to the first active one.
  // Only fires on the groupActiveTabs toggle, not on every active tab change.
  let prevGrouping = preferencesStore.groupActiveTabs;
  $effect(() => {
    const grouping = preferencesStore.groupActiveTabs;
    const wasOff = !prevGrouping;
    prevGrouping = grouping;
    if (!grouping || !wasOff) return;
    const activeTabId = pane.active_tab_id;
    if (!activeTabId) return;
    const activeTab = pane.tabs.find(t => t.id === activeTabId);
    if (!activeTab) return;
    const isTerminal = activeTab.tab_type === 'terminal' || !activeTab.tab_type;
    if (isTerminal && !terminalsStore.get(activeTabId) && !restoreQueue.isQueued(activeTabId)) {
      // Current tab is suspended — switch to first active (non-suspended) tab if one exists
      const firstActive = groupedTabs.tabs.find(t => {
        const isTerm = t.tab_type === 'terminal' || !t.tab_type;
        return !isTerm || terminalsStore.get(t.id);
      });
      if (firstActive && firstActive.id !== activeTabId) {
        workspacesStore.setActiveTab(workspaceId, pane.id, firstActive.id);
      }
    }
  });

  // When group-active-tabs is on, persist a tab's visual jump into the active
  // group: the moment a previously-suspended tab goes live again, move it in
  // storage to the end of the active group (just before the first suspended
  // tab) — where it already shows. This keeps drag order meaningful and lets
  // recently-used tabs settle at the front, so a later suspend-all leaves them
  // where they were. Keyed on instanceVersion (bumps on register/unregister).
  //
  // `everLive` distinguishes a real resume (was live, suspended, now live) from
  // the initial lazy-spawn on app load and from brand-new tabs (createTab keeps
  // its own placement next to the active tab) — neither should be promoted.
  const promotionState: PromotionState = {
    everLive: new Set<string>(),
    prevLive: new Set<string>(),
    liveSeeded: false,
    // Tabs the user explicitly unsuspended by clicking. The `everLive` gate skips
    // a tab's first live transition (so the passive lazy-spawn on app load isn't
    // reordered), but a deliberate click IS a resume and must promote even the
    // first time — otherwise re-suspending it drops it back to its old slot.
    userResumedIds: new Set<string>(),
    // For click-driven unsuspends, the tab the user was on at click time. The
    // promotion below places the resumed tab right after this anchor (when the
    // anchor is still in the active group) instead of at the end of the group.
    resumeAnchorIds: new Map<string, string>(),
  };
  // A suspended tab activated under active-grouping gets reordered into the
  // active group once its PTY registers (below). The pre-promotion scroll is
  // deferred until then via this guard so we scroll to the final slot, not the
  // tab's old suspended-group position. Set in handleTabClick, consumed here.
  let pendingPromoteScrollId: string | null = null;
  $effect(() => {
    void terminalsStore.instanceVersion;
    const grouping = preferencesStore.groupActiveTabs;
    untrack(() => {
      const isTerminal = (t: Tab) => t.tab_type === 'terminal' || !t.tab_type;
      // Service tabs are excluded: promotion reorders the strip, and they are not in it.
      const liveNow = new Set(
        visibleTabs
          .filter(t => isTerminal(t) && (terminalsStore.get(t.id) || terminalsStore.isSpawning(t.id)))
          .map(t => t.id)
      );
      const resumed = collectTabsToPromote({
        visibleTabs,
        liveNow,
        grouping,
        state: promotionState,
        consumeRestoredFromArchive: (id) => terminalsStore.consumeRestoredFromArchive(id),
        consumePreserveOrderOnWake: (id) => terminalsStore.consumePreserveOrderOnWake(id),
      });
      for (const { id, anchor } of resumed) workspacesStore.promoteResumedTab(workspaceId, pane.id, id, anchor);
      // Once the just-activated tab is live (and any promotion reorder above has
      // landed), scroll it into view — handleTabClick deferred this scroll. Skip
      // if the user has since switched away (their new tab already scrolled).
      if (pendingPromoteScrollId && liveNow.has(pendingPromoteScrollId)) {
        if (pendingPromoteScrollId === pane.active_tab_id) scrollTabIntoView(pendingPromoteScrollId);
        pendingPromoteScrollId = null;
      }
    });
  });

  // Track trigger variable changes for reactive tab title updates
  let varVersion = $state(0);
  const unsubVars = onVariablesChange((tabId: string) => {
    if (pane.tabs.some(t => t.id === tabId)) {
      varVersion++;
    }
  });
  onDestroy(unsubVars);

  function displayName(tab: Tab): string {
    // Read varVersion to subscribe this derived value to variable changes
    void varVersion;
    if (tab.custom_name) {
      let result = tab.name;
      if (result.includes('%title') || result.includes('%dir')) {
        const oscTitle = oscTitles.get(tab.id);
        if (!oscTitle && !result.includes('%')) return result;
        if (oscTitle) {
          if (result.includes('%title')) result = result.replace('%title', oscTitle);
          if (result.includes('%dir')) {
            const patterns = getCompiledTitlePatterns(preferencesStore.promptPatterns);
            result = result.replace('%dir', extractDirFromTitle(oscTitle, patterns));
          }
        }
      }
      // Interpolate %varName from trigger variables
      if (result.includes('%')) {
        result = interpolateVariables(tab.id, result, true);
      }
      return result;
    }
    return oscTitles.get(tab.id) ?? tab.name;
  }

  async function startEditing(tab: Tab, e: MouseEvent) {
    e.stopPropagation();
    if (editingId === tab.id) return; // Already editing — let browser handle word selection
    editingId = tab.id;
    editingName = tab.custom_name ? tab.name : displayName(tab);
    editingOriginalName = editingName;
    await tick();
    editInput?.select();
  }

  async function finishEditing() {
    if (editingId) {
      const trimmed = editingName.trim();
      if (trimmed) {
        // Skip rename if nothing changed — preserves original custom_name state
        if (trimmed !== editingOriginalName) {
          await workspacesStore.renameTab(workspaceId, pane.id, editingId, trimmed, true);
        }
      } else {
        // Clearing the name resets to default (auto-naming from OSC title)
        const oscTitle = terminalsStore.getOsc(editingId)?.title;
        const defaultName = oscTitle ?? 'Terminal';
        await workspacesStore.renameTab(workspaceId, pane.id, editingId, defaultName, false);
        // Populate oscTitles so displayName picks it up immediately
        if (oscTitle) {
          oscTitles = new Map(oscTitles);
          oscTitles.set(editingId, oscTitle);
        }
      }
    }
    editingId = null;
    editingName = '';
  }

  function handleKeydown(e: KeyboardEvent) {
    if (e.key === 'Enter') {
      e.preventDefault();
      // Blur first so focus moves off the input before it's removed from DOM.
      // This prevents the browser from scrolling the tabs bar when the focused
      // element disappears. The blur triggers finishEditing via onblur.
      editInput?.blur();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      editInput?.blur();
      editingId = null;
      editingName = '';
    }
  }

  function relativeTime(iso: string | null): string {
    if (!iso) return '';
    const diff = Date.now() - new Date(iso).getTime();
    const mins = Math.floor(diff / 60000);
    if (mins < 1) return 'just now';
    if (mins < 60) return `${mins}m ago`;
    const hours = Math.floor(mins / 60);
    if (hours < 24) return `${hours}h ago`;
    const days = Math.floor(hours / 24);
    if (days === 1) return 'yesterday';
    if (days < 30) return `${days}d ago`;
    return new Date(iso).toLocaleDateString();
  }

  async function handleNewTab() {
    const count = visibleTabs.length + 1;
    await workspacesStore.createTab(workspaceId, pane.id, `Terminal ${count}`, { append: true });
  }

  function handleReconnect(tabId: string, e: MouseEvent) {
    e.stopPropagation();
    handleTabClick(tabId);
    // A mounted pane takes it. A badged tab need not have one (the store badges every dropped
    // tab, and a pane mounts only once its tab has been opened): then the store types it.
    const detail: { tabId: string; taken?: Promise<boolean> } = { tabId };
    window.dispatchEvent(new CustomEvent('ssh-reconnect', { detail }));
    if (!detail.taken) void replaySsh(tabId, { unattended: false, resume: true });
  }

  async function handleArchiveTab(tabId: string, e: MouseEvent) {
    e.stopPropagation();
    const tab = pane.tabs.find(t => t.id === tabId);
    if (!tab) return;
    const name = displayName(tab);
    const ws = workspacesStore.activeWorkspace;

    if (visibleTabs.length > 1 || pane.tabs.length > visibleTabs.length) {
      // More to show, or hidden service tabs keeping this pane alive (docs/stack.md §7).
      await workspacesStore.archiveTab(workspaceId, pane.id, tabId, name);
    } else if (ws && ws.panes.length > 1) {
      // Last tab in pane — archive then delete pane
      await workspacesStore.archiveTab(workspaceId, pane.id, tabId, name);
      await workspacesStore.deletePane(workspaceId, pane.id);
    } else {
      // Last tab in last pane — archive then create fresh tab
      await workspacesStore.archiveTab(workspaceId, pane.id, tabId, name);
      await workspacesStore.createTab(workspaceId, pane.id, 'Terminal 1');
    }
  }

  async function handleRestoreArchivedTab(tabId: string) {
    await workspacesStore.restoreArchivedTab(workspaceId, tabId);
    archiveDropdownOpen = false;
  }

  async function handleDeleteArchivedTab(tabId: string, e: MouseEvent) {
    e.stopPropagation();
    await workspacesStore.deleteArchivedTab(workspaceId, tabId);
  }

  function handleArchiveDropdownClickOutside(e: MouseEvent) {
    if (archiveDropdownEl && !archiveDropdownEl.contains(e.target as Node)) {
      archiveDropdownOpen = false;
    }
  }

  function handleArchiveDropdownKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') archiveDropdownOpen = false;
  }

  $effect(() => {
    if (archiveDropdownOpen) {
      document.addEventListener('click', handleArchiveDropdownClickOutside, true);
      document.addEventListener('keydown', handleArchiveDropdownKeydown);
      return () => {
        document.removeEventListener('click', handleArchiveDropdownClickOutside, true);
        document.removeEventListener('keydown', handleArchiveDropdownKeydown);
      };
    }
  });

  // Recompute which tabs are scrolled out of view. Cheap geometry check against
  // the scroll viewport; a tab counts as overflowed when either edge is clipped.
  function computeOverflow() {
    if (!tabsBarEl || tabsBarEl.clientWidth === 0) {
      if (overflowTabIds.size) overflowTabIds = new Set();
      return;
    }
    const barRect = tabsBarEl.getBoundingClientRect();
    const next = new Set<string>();
    for (const el of tabsBarEl.querySelectorAll<HTMLElement>('.tab[data-tab-id]')) {
      const r = el.getBoundingClientRect();
      if (r.left < barRect.left - 1 || r.right > barRect.right + 1) {
        const id = el.dataset.tabId;
        if (id) next.add(id);
      }
    }
    if (next.size !== overflowTabIds.size || [...next].some(id => !overflowTabIds.has(id))) {
      overflowTabIds = next;
    }
  }

  // A mouse wheel scrolls the bar sideways; a sideways swipe is left to the browser.
  function handleBarWheel(e: WheelEvent) {
    if (!tabsBarEl) return;
    const delta = stripScrollDelta(e, tabsBarEl.clientWidth);
    if (delta === null) return;
    e.preventDefault();
    tabsBarEl.scrollLeft += delta;
  }

  async function handleOverflowActivate(tabId: string) {
    await handleTabClick(tabId);
    overflowDropdownOpen = false;
  }

  function handleOverflowDropdownClickOutside(e: MouseEvent) {
    if (overflowDropdownEl && !overflowDropdownEl.contains(e.target as Node)) {
      overflowDropdownOpen = false;
    }
  }

  function handleOverflowDropdownKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') overflowDropdownOpen = false;
  }

  $effect(() => {
    if (overflowDropdownOpen) {
      document.addEventListener('click', handleOverflowDropdownClickOutside, true);
      document.addEventListener('keydown', handleOverflowDropdownKeydown);
      return () => {
        document.removeEventListener('click', handleOverflowDropdownClickOutside, true);
        document.removeEventListener('keydown', handleOverflowDropdownKeydown);
      };
    }
  });

  // Close the overflow menu once nothing is left hidden (e.g. after archiving
  // or closing the last overflowed tab from within the menu).
  $effect(() => {
    if (overflowDropdownOpen && overflowTabs.length === 0) overflowDropdownOpen = false;
  });

  async function handleDuplicateTab(tabId: string, e: MouseEvent) {
    e.stopPropagation();
    await workspacesStore.duplicateTab(workspaceId, pane.id, tabId, { shallow: e.altKey });
  }

  async function handleSuspendTab(tabId: string, e: MouseEvent) {
    e.stopPropagation();
    await workspacesStore.suspendTab(workspaceId, pane.id, tabId);
  }

  async function togglePin(tabId: string) {
    const tab = pane.tabs.find(t => t.id === tabId);
    if (!tab) return;
    await workspacesStore.setTabPinned(workspaceId, pane.id, tabId, !(tab.pinned ?? false));
    if (tabId === pane.active_tab_id) scrollTabIntoView(tabId);
  }

  async function handleTogglePin(tabId: string, e: MouseEvent) {
    e.stopPropagation();
    await togglePin(tabId);
  }

  async function handleCloseTab(tabId: string, e: MouseEvent) {
    e.stopPropagation();
    await workspacesStore.closeTabOrPane(workspaceId, pane.id, tabId);
  }

  async function handleTabClick(tabId: string) {
    // The tab the user is leaving — anchor for placing a resumed suspended tab.
    const prevActive = pane.active_tab_id;
    // Clicking a tab also focuses its pane, so pane-targeted actions (Cmd+T,
    // Cmd+D split, etc.) operate on the pane the user just interacted with.
    if (workspacesStore.activeWorkspace?.active_pane_id !== pane.id) {
      await workspacesStore.setActivePane(workspaceId, pane.id);
    }
    await workspacesStore.setActiveTab(workspaceId, pane.id, tabId);
    // An explicit click on a tab fulfills the resume overlay's "or click any tab to
    // resume it" prompt. Release the gate AFTER `active_tab_id` points at `tabId` so
    // only the clicked tab activates, never a previously gated tab.
    if (pane.active_tab_id === tabId && pendingResumePanes.has(pane.id)) {
      resumePane(pane.id);
    }
    // A suspended terminal under active-grouping will be reordered into the
    // active group once its PTY registers; defer the scroll to the promotion
    // effect so it lands on the final slot rather than the suspended-group spot.
    const tab = pane.tabs.find(t => t.id === tabId);
    const isTerm = !!tab && (tab.tab_type === 'terminal' || !tab.tab_type);
    const isLive = !!(terminalsStore.get(tabId) || terminalsStore.isSpawning(tabId));
    // One waiting its turn in a restore was never suspended, so opening it moves nothing.
    if (isTerm && !isLive && !restoreQueue.isQueued(tabId) && preferencesStore.groupActiveTabs) {
      pendingPromoteScrollId = tabId;
      promotionState.userResumedIds.add(tabId); // a deliberate unsuspend must promote even on its first live
      // Remember where the user came from so the resumed tab lands right next
      // to it (promoteResumedTab validates the anchor is still active-group).
      if (prevActive && prevActive !== tabId) promotionState.resumeAnchorIds.set(tabId, prevActive);
      else promotionState.resumeAnchorIds.delete(tabId);
    } else {
      scrollTabIntoView(tabId);
    }
  }

  function scrollTabIntoView(tabId: string) {
    requestAnimationFrame(() => {
      const el = tabsBarEl?.querySelector<HTMLElement>(`[data-tab-id="${tabId}"]`);
      if (!el || !tabsBarEl || tabsBarEl.clientWidth === 0) return;
      const barRect = tabsBarEl.getBoundingClientRect();
      const tabRect = el.getBoundingClientRect();
      // If tab is fully visible (with 1px subpixel tolerance), do nothing
      if (tabRect.left >= barRect.left - 1 && tabRect.right <= barRect.right + 1) return;
      // el.offsetLeft is relative to the nearest positioned ancestor (BODY here, not the bar),
      // so derive the tab's position within the bar's scrollable content from the rects.
      const tabContentLeft = tabRect.left - barRect.left + tabsBarEl.scrollLeft;
      const target = tabContentLeft + tabRect.width / 2 - tabsBarEl.clientWidth / 2;
      const maxScroll = Math.max(0, tabsBarEl.scrollWidth - tabsBarEl.clientWidth);
      tabsBarEl.scrollTo({ left: Math.max(0, Math.min(target, maxScroll)), behavior: 'smooth' });
    });
  }

  // Pointer-based drag reordering (HTML5 drag-and-drop is unreliable in Tauri WKWebView)
  let dragTabId = $state<string | null>(null);
  let dropTargetIndex = $state<number | null>(null);
  let dropSide = $state<'before' | 'after'>('before');
  let dropWorkspaceId: string | null = null;
  // Drop target: another pane's tab bar (move tab into that pane).
  // beforeTabId null = append at end.
  let dropPane: { paneId: string; beforeTabId: string | null } | null = null;
  let foreignDropEl: HTMLElement | null = null;    // foreign tab carrying drop-before/after
  let foreignDropBarEl: HTMLElement | null = null; // foreign bar carrying drop-target-bar
  // Drop target: a pane's body — edges create a new split, center moves into the pane.
  type DropEdge = 'left' | 'right' | 'top' | 'bottom' | 'center';
  let dropSplit: { paneId: string; edge: DropEdge } | null = null;
  let splitOverlay: HTMLElement | null = null;
  // Tab right-click menu (move to split / other panes)
  let tabContextMenu = $state<{ x: number; y: number; tabId: string } | null>(null);
  /** The browser mark's menu: which linked Chrome tab to bring to the front, when there are several. */
  let chromeMenu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);

  async function revealChromeTab(tabId: string, handle: string) {
    try {
      await commands.browserLinkReveal(tabId, handle);
    } catch (e) {
      toastStore.addToast('Could not show that Chrome tab', String(e), 'error');
    }
  }

  function handleChromeMark(tabId: string, e: MouseEvent) {
    e.stopPropagation();
    const links = browserLinkStore.linksFor(tabId);
    if (links.length === 1) return void revealChromeTab(tabId, links[0].handle);
    chromeMenu = {
      x: e.clientX,
      y: e.clientY,
      items: links.map((l) => ({ label: `${l.handle}${l.scope === 'tab' ? '' : ' · shared with ' + l.scope}: ${l.purpose || l.title || l.url}`, action: () => void revealChromeTab(tabId, l.handle) })),
    };
  }
  /** Windows/workspaces the menu's "Move to" can send to, fetched as the menu opens. */
  let moveTargets = $state<MoveTargetWindow[] | null>(null);

  const DRAG_THRESHOLD = 5;
  let dragStartX = 0;
  let dragStartY = 0;
  let lastPointerX = 0;
  let lastPointerY = 0;
  let pendingDragTabId: string | null = null;
  let justDragged = false;
  let ghost: HTMLElement | null = null;
  let cursorBadge: HTMLElement | null = null;
  let tabsBarEl: HTMLElement;

  // Scroll active tab into view when it changes (e.g. Cmd+1-9 shortcuts).
  // Track previous ID so renames (which replace pane objects) don't re-trigger.
  let prevActiveTabId: string | null = null;
  $effect(() => {
    const activeId = pane.active_tab_id;
    // Skip the tab whose scroll is deferred to the promotion effect (a resumed
    // suspended tab) — scrolling now would target its pre-promotion position.
    if (activeId && activeId !== prevActiveTabId && activeId !== pendingPromoteScrollId) {
      scrollTabIntoView(activeId);
    }
    prevActiveTabId = activeId ?? null;
  });

  // Keep overflow state fresh when the bar resizes (window/sidebar/notes/Files changes). On
  // the next frame, not in the observer's callback: the hidden-tab count is drawn in the
  // button beside the bar, so a new count resizes the bar it was measured from, and doing that
  // inside the observation loop logged "ResizeObserver loop completed with undelivered
  // notifications" each time the Files column opened or closed over overflowing tabs.
  $effect(() => {
    if (!tabsBarEl) return;
    return observeResizeNextFrame(tabsBarEl, computeOverflow);
  });

  // Recompute overflow whenever the tab set, grouping, or active tab changes.
  // rAF lets the DOM settle (widths/positions) before measuring.
  $effect(() => {
    void displayTabs;
    void activeGroupCount;
    void pane.active_tab_id;
    const raf = requestAnimationFrame(computeOverflow);
    return () => cancelAnimationFrame(raf);
  });

  function handlePointerDown(e: PointerEvent, tabId: string) {
    // Only primary button, skip if editing or clicking close button
    if (e.button !== 0 || editingId === tabId) return;
    // Nor on a control inside the tab (the follow-ups badge, unpin, ssh reconnect): the pointer
    // capture below retargets the click to the TAB, so the control's own click never fires.
    if ((e.target as HTMLElement).closest('.tab-actions, button')) return;
    // Alt+click tab → shallow duplicate (name, cwd, history, variables only)
    if (e.altKey) {
      e.preventDefault();
      workspacesStore.duplicateTab(workspaceId, pane.id, tabId, { shallow: true });
      return;
    }
    pendingDragTabId = tabId;
    dragStartX = e.clientX;
    dragStartY = e.clientY;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }

  function handlePointerMove(e: PointerEvent) {
    if (!pendingDragTabId && !dragTabId) return;

    // Check threshold before starting drag
    if (pendingDragTabId && !dragTabId) {
      const dx = e.clientX - dragStartX;
      const dy = e.clientY - dragStartY;
      if (Math.abs(dx) < DRAG_THRESHOLD && Math.abs(dy) < DRAG_THRESHOLD) return;
      dragTabId = pendingDragTabId;
      pendingDragTabId = null;
      createGhost(e);
    }

    if (!dragTabId || !ghost) return;

    // Move ghost
    ghost.style.left = `${e.clientX}px`;
    ghost.style.top = `${e.clientY}px`;

    // Hit-test tab elements to find drop target
    const tabEls = tabsBarEl.querySelectorAll<HTMLElement>('.tab');
    let foundTabTarget = false;
    for (let i = 0; i < tabEls.length; i++) {
      const rect = tabEls[i].getBoundingClientRect();
      if (e.clientX >= rect.left && e.clientX <= rect.right &&
          e.clientY >= rect.top && e.clientY <= rect.bottom) {
        const midX = rect.left + rect.width / 2;
        dropSide = e.clientX < midX ? 'before' : 'after';
        dropTargetIndex = i;
        foundTabTarget = true;
        break;
      }
    }
    if (!foundTabTarget) {
      dropTargetIndex = null;
    }

    // Hit-test workspace sidebar elements
    const wsEls = document.querySelectorAll<HTMLElement>('[data-workspace-id]');
    let foundWsId: string | null = null;
    for (const wsEl of wsEls) {
      const rect = wsEl.getBoundingClientRect();
      if (e.clientX >= rect.left && e.clientX <= rect.right &&
          e.clientY >= rect.top && e.clientY <= rect.bottom) {
        const wsId = wsEl.getAttribute('data-workspace-id');
        if (wsId && wsId !== workspaceId && !workspacesStore.workspaces.find((w) => w.id === wsId)?.hive) {
          foundWsId = wsId;
        }
        break;
      }
    }

    // Update drop-target class on workspace elements
    if (foundWsId !== dropWorkspaceId) {
      // Remove old highlight
      if (dropWorkspaceId) {
        const oldEl = document.querySelector(`[data-workspace-id="${dropWorkspaceId}"]`);
        oldEl?.classList.remove('drop-target');
      }
      // Add new highlight
      if (foundWsId) {
        const newEl = document.querySelector(`[data-workspace-id="${foundWsId}"]`);
        newEl?.classList.add('drop-target');
        // Clear tab drop target when over a workspace
        dropTargetIndex = null;
      }
      dropWorkspaceId = foundWsId;
    }

    // Hit-test other panes' tab bars and pane bodies (same-workspace moves)
    updatePaneDropTargets(e, foundTabTarget, !!foundWsId);

    lastPointerX = e.clientX;
    lastPointerY = e.clientY;
    updateCursorBadge(e.altKey);
  }

  function updatePaneDropTargets(e: PointerEvent, overOwnTab: boolean, overSidebar: boolean) {
    let nextPane: { paneId: string; beforeTabId: string | null } | null = null;
    let nextForeignEl: HTMLElement | null = null;
    let nextForeignSide: 'before' | 'after' = 'before';
    let nextForeignBarEl: HTMLElement | null = null;
    let nextSplit: { paneId: string; edge: DropEdge } | null = null;

    if (!overOwnTab && !overSidebar) {
      // Foreign tab bars — move the tab into that pane at the hovered position
      let overAnyBar = false;
      for (const barEl of document.querySelectorAll<HTMLElement>('.tabs-bar[data-pane-id]')) {
        const rect = barEl.getBoundingClientRect();
        if (rect.width === 0 || e.clientX < rect.left || e.clientX > rect.right ||
            e.clientY < rect.top || e.clientY > rect.bottom) continue;
        overAnyBar = true;
        const barPaneId = barEl.getAttribute('data-pane-id');
        if (!barPaneId || barPaneId === pane.id) break; // own bar: reorder logic owns it
        const tabEls = Array.from(barEl.querySelectorAll<HTMLElement>('.tab[data-tab-id]'));
        let beforeTabId: string | null = null;
        for (let i = 0; i < tabEls.length; i++) {
          const r = tabEls[i].getBoundingClientRect();
          if (e.clientX >= r.left && e.clientX <= r.right) {
            const after = e.clientX >= r.left + r.width / 2;
            nextForeignEl = tabEls[i];
            nextForeignSide = after ? 'after' : 'before';
            beforeTabId = after
              ? tabEls[i + 1]?.getAttribute('data-tab-id') ?? null
              : tabEls[i].getAttribute('data-tab-id');
            break;
          }
        }
        if (!nextForeignEl) nextForeignBarEl = barEl; // empty bar area → append
        nextPane = { paneId: barPaneId, beforeTabId };
        break;
      }

      // Pane bodies — edge zones create a new split, center moves into the pane
      if (!overAnyBar && !nextPane) {
        for (const paneEl of document.querySelectorAll<HTMLElement>('.split-pane[data-pane-id]')) {
          const rect = paneEl.getBoundingClientRect();
          if (rect.width === 0 || e.clientX < rect.left || e.clientX > rect.right ||
              e.clientY < rect.top || e.clientY > rect.bottom) continue;
          const paneId = paneEl.getAttribute('data-pane-id');
          if (!paneId) break;
          // Edge zones are opt-in (preferences → Tabs → Drag to Split). The top
          // zone sits right under the tab bar, so with them on a few pixels of
          // downward drift while clicking a tab splits the pane. With them off
          // the whole body reads as 'center' — a plain move into the pane.
          let edge: DropEdge = 'center';
          if (preferencesStore.dragToSplit) {
            const rx = (e.clientX - rect.left) / rect.width;
            const ry = (e.clientY - rect.top) / rect.height;
            const edges: Array<[DropEdge, number]> = [['left', rx], ['right', 1 - rx], ['top', ry], ['bottom', 1 - ry]];
            edges.sort((a, b) => a[1] - b[1]);
            if (edges[0][1] < 0.3) edge = edges[0][0];
          }
          const isOwnPane = paneId === pane.id;
          // Dropping a tab in its own pane's center is a no-op; splitting a
          // pane off with its only tab just churns pane IDs.
          if (isOwnPane && (edge === 'center' || visibleTabs.length === 1)) break;
          nextSplit = { paneId, edge };
          break;
        }
      }
    }

    if (foreignDropEl && foreignDropEl !== nextForeignEl) {
      foreignDropEl.classList.remove('drop-before', 'drop-after');
    }
    foreignDropEl = nextForeignEl;
    if (foreignDropEl) {
      foreignDropEl.classList.toggle('drop-before', nextForeignSide === 'before');
      foreignDropEl.classList.toggle('drop-after', nextForeignSide === 'after');
    }

    if (foreignDropBarEl && foreignDropBarEl !== nextForeignBarEl) {
      foreignDropBarEl.classList.remove('drop-target-bar');
    }
    foreignDropBarEl = nextForeignBarEl;
    foreignDropBarEl?.classList.add('drop-target-bar');

    dropPane = nextPane;
    dropSplit = nextSplit;
    updateSplitOverlay();
  }

  function updateSplitOverlay() {
    if (!dropSplit) {
      splitOverlay?.remove();
      splitOverlay = null;
      return;
    }
    const paneEl = document.querySelector<HTMLElement>(`.split-pane[data-pane-id="${dropSplit.paneId}"]`);
    if (!paneEl) return;
    const r = paneEl.getBoundingClientRect();
    let left = r.left, top = r.top, width = r.width, height = r.height;
    if (dropSplit.edge === 'left') width = r.width / 2;
    else if (dropSplit.edge === 'right') { left += r.width / 2; width = r.width / 2; }
    else if (dropSplit.edge === 'top') height = r.height / 2;
    else if (dropSplit.edge === 'bottom') { top += r.height / 2; height = r.height / 2; }
    if (!splitOverlay) {
      splitOverlay = document.createElement('div');
      splitOverlay.className = 'split-drop-overlay';
      document.body.appendChild(splitOverlay);
    }
    splitOverlay.style.left = `${left}px`;
    splitOverlay.style.top = `${top}px`;
    splitOverlay.style.width = `${width}px`;
    splitOverlay.style.height = `${height}px`;
  }

  function updateCursorBadge(altKey: boolean) {
    if (!cursorBadge) return;
    cursorBadge.style.left = `${lastPointerX + 16}px`;
    cursorBadge.style.top = `${lastPointerY + 16}px`;
    if (dropWorkspaceId && altKey) {
      cursorBadge.style.display = 'flex';
    } else {
      cursorBadge.style.display = 'none';
    }
  }

  function handleDragKeyDown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      clearDragState();
      return;
    }
    if (e.key === 'Alt') updateCursorBadge(true);
  }

  function handleDragKeyUp(e: KeyboardEvent) {
    if (e.key === 'Alt') updateCursorBadge(false);
  }

  function handlePointerUp(e: PointerEvent) {
    (e.currentTarget as HTMLElement).releasePointerCapture(e.pointerId);

    const wasDragging = !!dragTabId;
    const draggedTabId = dragTabId;
    // Whether the drag resolved to an actual move/reorder. A drag that resolved
    // to nothing still suppresses the click that follows (justDragged), so
    // without this the tab the user grabbed would silently stay unselected.
    let dropped = false;

    if (dragTabId && dropWorkspaceId) {
      // Drop onto a workspace — copy (Alt/Option) or move
      const tabId = dragTabId;
      const targetWsId = dropWorkspaceId;
      const isCopy = e.altKey;
      clearDragState();
      if (isCopy) {
        workspacesStore.copyTabToWorkspace(workspaceId, pane.id, tabId, targetWsId).catch((err) =>
          logError(`Failed to copy tab to workspace: ${err}`),
        );
      } else {
        workspacesStore.moveTabToWorkspace(workspaceId, pane.id, tabId, targetWsId).catch((err) =>
          logError(`Failed to move tab to workspace: ${err}`),
        );
      }
      return;
    }

    if (dragTabId && dropPane) {
      // Drop onto another pane's tab bar — move the tab there, PTY intact
      const tabId = dragTabId;
      const { paneId: targetPaneId, beforeTabId } = dropPane;
      clearDragState();
      workspacesStore.moveTabToPane(workspaceId, pane.id, tabId, targetPaneId, beforeTabId);
      return;
    }

    if (dragTabId && dropSplit) {
      // Drop onto a pane body — edge creates a new split, center moves into it
      const tabId = dragTabId;
      const { paneId: targetPaneId, edge } = dropSplit;
      clearDragState();
      if (edge === 'center') {
        workspacesStore.moveTabToPane(workspaceId, pane.id, tabId, targetPaneId);
      } else {
        const direction = edge === 'left' || edge === 'right' ? 'horizontal' : 'vertical';
        const before = edge === 'left' || edge === 'top';
        workspacesStore.moveTabToSplit(workspaceId, pane.id, tabId, targetPaneId, direction, before);
      }
      return;
    }

    if (dragTabId && dropTargetIndex !== null) {
      // Use displayTabs for index mapping since that's what the DOM reflects
      const displayed = displayTabs;
      const fromIndex = displayed.findIndex(t => t.id === dragTabId);
      if (fromIndex !== -1) {
        let toIndex = dropSide === 'after' ? dropTargetIndex + 1 : dropTargetIndex;
        // Keep the pin boundary intact: a pinned tab can only land within the
        // pinned cluster (display indices [0, pinnedCount)), and an unpinned tab
        // can't slip into it. Without this, a cross-boundary drop would just snap
        // back on the next derive.
        if (displayed[fromIndex]?.pinned) toIndex = Math.min(toIndex, pinnedCount);
        else toIndex = Math.max(toIndex, pinnedCount);
        if (fromIndex < toIndex) toIndex--;
        if (fromIndex !== toIndex) {
          const ids = displayed.map(t => t.id);
          const [moved] = ids.splice(fromIndex, 1);
          ids.splice(toIndex, 0, moved);
          // `reorderTabs` persists the WHOLE pane; the strip only knows its visible tabs,
          // so the hidden service and Hive tabs have to ride along or this drag deletes them
          // (docs/stack.md §7).
          const hidden = pane.tabs.filter(t => isStripHidden(t)).map(t => t.id);
          workspacesStore.reorderTabs(workspaceId, pane.id, [...ids, ...hidden]);
          dropped = true;
        }
      }
    }

    clearDragState();

    // A drag that landed nowhere — most often a few pixels of drift while
    // clicking a tab — should still do what the click would have done. The
    // click event that follows is suppressed by justDragged below, so select
    // the tab here instead of leaving the press with no effect at all.
    if (wasDragging && !dropped && draggedTabId) {
      handleTabClick(draggedTabId);
    }

    // After any drag, re-focus the active terminal. During the drag the pointer
    // capture moves focus away from the xterm canvas, and the DOM reorder of
    // slot elements can corrupt xterm.js rendering. Wait for Svelte to settle
    // the DOM, then refresh + focus.
    if (wasDragging && pane.active_tab_id) {
      justDragged = true;
      // Clear flag after the click event that follows pointerup
      requestAnimationFrame(() => { justDragged = false; });
      tick().then(() => {
        const instance = terminalsStore.get(pane.active_tab_id!);
        if (instance) {
          instance.terminal.refresh(0, instance.terminal.rows - 1);
          instance.terminal.focus();
        }
      });
    }
  }

  function createGhost(e: PointerEvent) {
    const sourceTab = tabsBarEl.querySelector<HTMLElement>(`.tab[data-tab-id="${dragTabId}"]`);
    if (!sourceTab) return;
    ghost = sourceTab.cloneNode(true) as HTMLElement;
    ghost.classList.add('drag-ghost');
    ghost.style.left = `${e.clientX}px`;
    ghost.style.top = `${e.clientY}px`;
    document.body.appendChild(ghost);
    // Cursor badge (macOS-style "+" near pointer)
    cursorBadge = document.createElement('div');
    cursorBadge.className = 'drag-cursor-badge';
    cursorBadge.textContent = '+';
    cursorBadge.style.display = 'none';
    document.body.appendChild(cursorBadge);
    // Key listeners for Escape cancel and Option badge
    document.addEventListener('keydown', handleDragKeyDown);
    document.addEventListener('keyup', handleDragKeyUp);
  }

  function clearDragState() {
    document.removeEventListener('keydown', handleDragKeyDown);
    document.removeEventListener('keyup', handleDragKeyUp);
    dragTabId = null;
    dropTargetIndex = null;
    pendingDragTabId = null;
    if (dropWorkspaceId) {
      const el = document.querySelector(`[data-workspace-id="${dropWorkspaceId}"]`);
      el?.classList.remove('drop-target');
      dropWorkspaceId = null;
    }
    dropPane = null;
    dropSplit = null;
    if (foreignDropEl) {
      foreignDropEl.classList.remove('drop-before', 'drop-after');
      foreignDropEl = null;
    }
    if (foreignDropBarEl) {
      foreignDropBarEl.classList.remove('drop-target-bar');
      foreignDropBarEl = null;
    }
    if (splitOverlay) {
      splitOverlay.remove();
      splitOverlay = null;
    }
    if (ghost) {
      ghost.remove();
      ghost = null;
    }
    if (cursorBadge) {
      cursorBadge.remove();
      cursorBadge = null;
    }
  }

  async function copyTextToClipboard(text: string, successTitle: string) {
    try {
      await clipboardWriteText(text);
      toastStore.addToast(successTitle, text, 'success');
    } catch (e) {
      logError(`[TerminalTabs] copy path failed: ${e}`);
      toastStore.addToast('Copy failed', String(e), 'error');
    }
  }

  // SSH files are read into the editor and their transfer temp is deleted at
  // once, so there is no local file to point at. Re-stage the current remote
  // file on demand and copy that local path.
  async function copyLocalTempPath(sshCommand: string, remotePath: string) {
    try {
      toastStore.addToast('Staging…', remotePath, 'info');
      const local = await stageRemoteFileTemp(sshCommand, remotePath);
      await clipboardWriteText(local);
      toastStore.addToast('Local copy path copied', local, 'success');
    } catch (e) {
      logError(`[TerminalTabs] stage local copy failed: ${e}`);
      toastStore.addToast('Copy failed', String(e), 'error');
    }
  }

  function tabMenuItems(tabId: string) {
    const onlyTab = visibleTabs.length === 1;
    const ws = workspacesStore.workspaces.find(w => w.id === workspaceId);
    const otherPanes = (ws?.panes ?? []).filter(p => p.id !== pane.id);
    const tabObj = pane.tabs.find(t => t.id === tabId);
    const isPinned = !!tabObj?.pinned;
    const isTerminalTab = (tabObj?.tab_type ?? 'terminal') === 'terminal';
    const isAgentTab = !!tabObj?.runtime;
    const exposeAll = preferencesStore.mailinkExposeAll;
    const isExcluded = !!tabObj?.mailink_excluded;
    const isNative = !!tabObj?.mailink_native;
    // maiLink availability item (docs/mailink-protocol.md). Two modes:
    //  · expose-all (default): agent tabs are available automatically — offer to hold one back.
    //    (A downed agent keeps its runtime, so it stays available for auto-resume from the phone.)
    //  · designate-only: user hand-picks tabs — offer to add/remove (works for plain shells too).
    let mailinkItem: MenuItem | null = null;
    if (isTerminalTab) {
      if (exposeAll) {
        if (isAgentTab) {
          mailinkItem = {
            label: isExcluded ? 'Make available in maiLink' : 'Make unavailable in maiLink',
            action: () => workspacesStore.setTabMailinkExcluded(workspaceId, pane.id, tabId, !isExcluded),
          };
        }
      } else {
        mailinkItem = {
          label: isNative ? 'Make unavailable in maiLink' : 'Make available in maiLink',
          action: () => workspacesStore.setTabMailinkNative(workspaceId, pane.id, tabId, !isNative),
        };
      }
    }
    // Overlord exemption (docs/overlord.md §11). Only meaningful for a tab the engine would
    // otherwise supervise: an agent tab, outside the Overlord workspace, with Overlord on.
    // A workspace-wide exemption is set from the sidebar and overrides this per-tab item.
    const isWsExempt = !!ws?.overlord_exempt;
    const isTabExempt = !!tabObj?.overlord_exempt;
    const overlordItem: MenuItem | null =
      preferencesStore.overlordEnabled && isTerminalTab && isAgentTab && !ws?.overlord
        ? isWsExempt
          ? { label: 'Exempt from Overlord (whole workspace)', action: () => {}, disabled: true }
          : {
              label: isTabExempt ? 'Supervise with Overlord' : 'Exempt from Overlord',
              action: () => workspacesStore.setTabOverlordExempt(workspaceId, pane.id, tabId, !isTabExempt),
            }
        : null;
    const boundCount = tabObj?.comms_bindings?.length ?? 0;
    const commsItem: MenuItem | null = boundCount > 0
      ? {
          label: boundCount > 1 ? `End thread bindings (${boundCount})` : 'End thread binding',
          action: () => workspacesStore.clearTabCommsBinding(workspaceId, pane.id, tabId),
        }
      : null;
    const commsMonitorItem: MenuItem | null = isTerminalTab
      ? {
          label: tabObj?.comms_monitor ? 'Chat monitoring…' : 'Enable chat monitoring…',
          action: () => window.dispatchEvent(new CustomEvent('open-comms-monitor', {
            detail: { workspaceId, paneId: pane.id, tabId },
          })),
        }
      : null;
    // Agent Bridge — this is its only home (the terminal-body menu no longer carries it):
    // it acts on a tab, and from here it works without focusing that tab first. Shown on
    // any terminal tab that has an agent runtime or a live agent session, plus any bridged
    // tab (so the disconnect entry survives even if the runtime was never recorded).
    const isBridgedTab = agentBridgeStore.isBridged(tabId);
    const hasAgentSession = !!claudeStateStore.getState(tabId);
    const bridgeItem: MenuItem | null = isTerminalTab && (isAgentTab || hasAgentSession || isBridgedTab)
      ? isBridgedTab
        ? {
            label: 'Disconnect Agent Bridge',
            action: () => agentBridgeStore.disconnect(tabId),
          }
        : {
            label: 'Create Agent Bridge…',
            action: () => window.dispatchEvent(new CustomEvent('open-agent-bridge-picker', { detail: { tabId } })),
          }
      : null;
    // Follow-ups (docs/follow-ups.md §8): for any agent tab while the feature is live, and for
    // any tab that already holds some — switched off means held, and held ones must stay
    // visible and cancellable.
    const followUpCount = tabObj?.follow_ups?.length ?? 0;
    const followUpsItem: MenuItem | null =
      (preferencesStore.followUpsLive && isTerminalTab && (isAgentTab || hasAgentSession)) || followUpCount > 0
        ? {
            label: followUpCount > 0 ? `Follow-ups (${followUpCount})…` : 'Follow-ups…',
            action: () => window.dispatchEvent(new CustomEvent('open-follow-ups', { detail: { tabId } })),
          }
        : null;
    // Copy-path items for editor tabs. For SSH files "Copy Full Path" gives the
    // remote real path; "Copy Local Copy Path" stages a local copy on demand.
    const editorFile = tabObj?.tab_type === 'editor' ? tabObj.editor_file : null;
    const editorPathItems: MenuItem[] = [];
    if (editorFile) {
      const fullPath = editorFile.is_remote
        ? (editorFile.remote_path ?? editorFile.file_path)
        : editorFile.file_path;
      editorPathItems.push({
        label: 'Copy Full Path',
        action: () => copyTextToClipboard(fullPath, 'Path copied'),
      });
      if (editorFile.is_remote && editorFile.remote_ssh_command && editorFile.remote_path) {
        const ssh = editorFile.remote_ssh_command;
        const remote = editorFile.remote_path;
        editorPathItems.push({
          label: 'Copy Local Copy Path',
          action: () => copyLocalTempPath(ssh, remote),
        });
      }
    }
    // Files (docs/file-tree.md §3.1): reveals, and opens the column only because the human
    // clicked. An editor's file is selected in the tree (a remote one in a root on its host);
    // a terminal tab is brought to the front so the tree follows it, and its folder is
    // selected. Not for a stack service.
    if (preferencesStore.fileTreeEnabled) {
      if (editorFile && !editorFile.is_remote) {
        const path = editorFile.file_path;
        editorPathItems.push({ label: 'Reveal in Files', action: () => { void fileTreeStore.revealPath(path); } });
      } else if (editorFile?.is_remote && editorFile.remote_ssh_command) {
        const path = editorFile.remote_path ?? editorFile.file_path;
        const host = editorFile.remote_ssh_command;
        editorPathItems.push({ label: 'Reveal in Files', action: () => { void fileTreeStore.revealPath(path, host); } });
      } else if (isTerminalTab && !(tabObj && isServiceTab(tabObj))) {
        editorPathItems.push({ label: 'Reveal in Files', action: () => { void fileTreeStore.revealTabFolder(workspaceId, pane.id, tabId); } });
      }
    }
    const items: Array<MenuItem> = [
      ...editorPathItems,
      ...(editorPathItems.length > 0 ? [{ label: '', separator: true, action: () => {} }] : []),
      {
        label: isPinned ? 'Unpin tab' : 'Pin tab',
        action: () => togglePin(tabId),
      },
      // Mute (docs/mute.md). A muted workspace covers its tabs and is undone from the sidebar.
      ws?.muted
        ? { label: 'Muted (whole workspace)', action: () => {}, disabled: true }
        : {
            label: tabObj?.muted ? 'Unmute notifications' : 'Mute notifications',
            action: () => workspacesStore.setTabMuted(workspaceId, pane.id, tabId, !tabObj?.muted),
          },
      ...(overlordItem ? [overlordItem] : []),
      ...(mailinkItem ? [mailinkItem] : []),
      ...(commsMonitorItem ? [commsMonitorItem] : []),
      ...(commsItem ? [commsItem] : []),
      ...(bridgeItem ? [bridgeItem] : []),
      ...(followUpsItem ? [followUpsItem] : []),
      { label: '', separator: true, action: () => {} },
      {
        label: 'Move to New Split Right',
        disabled: onlyTab,
        action: () => workspacesStore.moveTabToSplit(workspaceId, pane.id, tabId, pane.id, 'horizontal'),
      },
      {
        label: 'Move to New Split Down',
        disabled: onlyTab,
        action: () => workspacesStore.moveTabToSplit(workspaceId, pane.id, tabId, pane.id, 'vertical'),
      },
      ...(tabObj ? [tabMoveItem(moveTargets, tabObj, workspaceId, pane.id)] : []),
    ];
    if (otherPanes.length > 0) {
      items.push({ label: '', separator: true, action: () => {} });
      for (const p of otherPanes) {
        const activeTab = p.tabs.find(t => t.id === p.active_tab_id) ?? p.tabs[0];
        const hint = activeTab ? ` (${activeTab.name})` : '';
        items.push({
          label: `Move to ${p.name}${hint}`,
          action: () => workspacesStore.moveTabToPane(workspaceId, pane.id, tabId, p.id),
        });
      }
    }
    return items;
  }
</script>

<!-- Blue pin glyph shown in a pinned tab's leading indicator slot. Clicking it unpins. -->
{#snippet pinGlyph(t: Tab)}
  <Tooltip text="Unpin tab"><button class="indicator pin-indicator" onclick={(e) => handleTogglePin(t.id, e)} aria-label="Unpin tab"><Icon name="pin" size={11} /></button></Tooltip>
{/snippet}

<div class="tabs-bar" data-tauri-drag-region data-pane-id={pane.id}>
    <div class="tabbar-menu-wrapper" bind:this={archiveDropdownEl}>
      <Tooltip text={archivedTabs.length > 0 ? `Archived tabs (${archivedTabs.length})` : 'No archived tabs'}>
        <button
          class="tabbar-menu-btn"
          disabled={archivedTabs.length === 0}
          onclick={(e) => {
            e.stopPropagation();
            if (!archiveDropdownOpen) {
              const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
              archiveDropdownPos = { top: rect.bottom + 2, left: rect.left };
            }
            archiveDropdownOpen = !archiveDropdownOpen;
          }}
        >
          <Icon name="archive" size={12} />{#if archivedTabs.length > 0} {archivedTabs.length}{/if}
        </button>
      </Tooltip>
      {#if archiveDropdownOpen}
        <TabListMenu
          items={archiveItems}
          position={archiveDropdownPos}
          searchable
          onActivate={(t) => handleRestoreArchivedTab(t.id)}
        >
          {#snippet actions(t)}
            <IconButton tooltip="Restore" onclick={() => handleRestoreArchivedTab(t.id)}><Icon name="restore" size={12} /></IconButton>
            <IconButton tooltip="Delete permanently" danger onclick={(e) => handleDeleteArchivedTab(t.id, e)}><Icon name="close" size={12} /></IconButton>
          {/snippet}
        </TabListMenu>
      {/if}
    </div>

  <div class="tabs-scroll" bind:this={tabsBarEl}
    onwheel={handleBarWheel}
    onscroll={computeOverflow}
  >
  {#each displayTabs as tab, index (tab.id)}
    {#if activeGroupCount > 0 && index === activeGroupCount}
      <div class="group-divider"></div>
    {/if}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    {@const isEditor = tab.tab_type === 'editor'}
    {@const isDiff = tab.tab_type === 'diff'}
    {@const isSuspendedTab = activeGroupCount > 0 && index >= activeGroupCount}
    {@const isQueued = restoreQueue.isQueued(tab.id)}
    {@const shellState = !isEditor && tab.id !== pane.active_tab_id ? activityStore.getShellState(tab.id) : undefined}
    {@const hasActivity = !isEditor && tab.id !== pane.active_tab_id && activityStore.hasActivity(tab.id)}
    {@const tabState = !isEditor && tab.id !== pane.active_tab_id ? activityStore.getTabState(tab.id) : undefined}
    {@const claudeState = !isEditor ? claudeStateStore.getState(tab.id) : undefined}
    {@const programStatus = !isEditor && !isDiff ? programStatusStore.getEffective(tab.id) : undefined}
    {@const accountError = !isEditor ? claudeStateStore.getRemoteAccountError(tab.id) : undefined}
    {@const sshDropped = !isEditor ? sshDisconnectStore.isDisconnected(tab.id) : false}
    <div
      class="tab"
      class:tab-suspended={isSuspendedTab}
      class:tab-queued={isQueued}
      class:active={tab.id === pane.active_tab_id}
      class:unclamped={editingId === tab.id || tab.custom_name || oscTitles.has(tab.id)}
      class:activity={!shellState && !tabState && !claudeState && !programStatus && hasActivity}
      class:completed={!tabState && ((!programStatus && shellState?.state === 'completed' && shellState?.exitCode === 0) || (!claudeState && tab.id !== pane.active_tab_id && programStatus?.state === 'done' && !programStatus.read))}
      class:failed={!tabState && ((!programStatus && shellState?.state === 'completed' && shellState?.exitCode !== 0) || (!claudeState && tab.id !== pane.active_tab_id && programStatus?.state === 'error' && !programStatus.read))}
      class:tab-alert={tabState === 'alert' || (!tabState && !claudeState && tab.id !== pane.active_tab_id && programStatus?.state === 'blocked' && programStatus.kind !== 'question')}
      class:tab-question={tabState === 'question' || (!tabState && !claudeState && tab.id !== pane.active_tab_id && programStatus?.state === 'blocked' && programStatus.kind === 'question')}
      class:import-highlight={tab.import_highlight}
      class:dragging={dragTabId === tab.id}
      class:buttons-always={preferencesStore.tabButtonStyle === 'always'}
      class:buttons-never={preferencesStore.tabButtonStyle === 'never'}
      class:buttons-modifier={preferencesStore.tabButtonStyle === 'modifier'}
      class:mod-held={preferencesStore.tabButtonStyle === 'modifier' && modHeld}
      class:drop-before={dropTargetIndex === index && dropSide === 'before' && dragTabId !== tab.id}
      class:drop-after={dropTargetIndex === index && dropSide === 'after' && dragTabId !== tab.id}
      data-tab-id={tab.id}
      onclick={() => { if (!dragTabId && !justDragged) handleTabClick(tab.id); }}
      ondblclick={(e) => {
        // A double-click on a Files preview tab keeps it (§10.5) instead of renaming it.
        if (fileTreeStore.isPreviewTab(tab.id)) { e.preventDefault(); fileTreeStore.pinPreview(tab.id); return; }
        startEditing(tab, e);
      }}
      oncontextmenu={(e) => {
        if (editingId === tab.id) return; // native menu for the rename input
        e.preventDefault();
        e.stopPropagation();
        moveTargets = null;
        commands.listMoveTargets().then((t) => { moveTargets = t; }).catch((err) => logError(`listMoveTargets: ${err}`));
        tabContextMenu = { x: e.clientX, y: e.clientY, tabId: tab.id };
      }}
      onpointerdown={(e) => handlePointerDown(e, tab.id)}
      onpointermove={handlePointerMove}
      onpointerup={handlePointerUp}
      role="tab"
      tabindex="0"
      aria-selected={tab.id === pane.active_tab_id}
      onkeydown={(e) => e.key === 'Enter' && handleTabClick(tab.id)}
    >
      {#if editingId === tab.id}
        <div class="edit-wrapper">
          <span class="edit-sizer">{editingName || ' '}</span>
          <!-- svelte-ignore a11y_autofocus -->
          <input
            type="text"
            size="1"
            bind:value={editingName}
            bind:this={editInput}
            onblur={finishEditing}
            onkeydown={handleKeydown}
            class="edit-input"
            placeholder="%title, %dir, or %varName for dynamic name"
            autofocus
          />
        </div>
      {:else}
        <!-- Pin renders alongside the type/status indicator — pinned-ness must stay
             visible instead of competing with a transient state for the slot. -->
        {#if tab.pinned}{@render pinGlyph(tab)}{/if}
        {#if isDiff}
          <Tooltip text="Diff"><span class="editor-icon"><Icon name="diff" size={12} /></span></Tooltip>
        {:else if isEditor}
          {#if tab.editor_file && isPdfFile(tab.editor_file.file_path)}
            <Tooltip text="PDF"><span class="editor-icon"><Icon name="pdf" size={12} /></span></Tooltip>
          {:else if tab.editor_file && isImageFile(tab.editor_file.file_path)}
            <Tooltip text="Image"><span class="editor-icon"><Icon name="image" size={12} /></span></Tooltip>
          {:else}
            <Tooltip text={isEditorDirty(tab.id) ? 'Unsaved changes' : 'Editor'}><span class="editor-icon" class:editor-dirty={isEditorDirty(tab.id)}><Icon name="file" size={12} /></span></Tooltip>
          {/if}
        {:else if isQueued}
          <Tooltip text="Waiting to start. Click to start it now"><span class="indicator queued-indicator"><Icon name="clock" size={11} /></span></Tooltip>
        {:else if sshDropped}
          <Tooltip text={`SSH disconnected${sshDisconnectStore.getInfo(tab.id)?.host ? ' from ' + sshDisconnectStore.getInfo(tab.id)?.host : ''} — click to reconnect`}><button class="indicator ssh-disconnected" onclick={(e) => handleReconnect(tab.id, e)} aria-label="Reconnect SSH"><Icon name="restore" size={11} /></button></Tooltip>
        {:else if tabState === 'alert'}
          <span class="indicator alert-indicator"><Icon name="warning" size={11} /></span>
        {:else if tabState === 'question'}
          <span class="indicator question-indicator"><Icon name="help" size={11} /></span>
        {:else if claudeState?.state === 'permission'}
          <Tooltip text="Claude needs permission"><span class="indicator claude-permission"><Icon name="warning" size={11} /></span></Tooltip>
        {:else if claudeState?.state === 'active'}
          <Tooltip text={claudeState.toolName ? `Claude: ${claudeState.toolName}${claudeState.toolDetail ? ': ' + claudeState.toolDetail : ''}` : 'Claude is working'}><span class="indicator claude-active"><Icon name="circle" size={10} /></span></Tooltip>
        {:else if claudeState?.state === 'idle'}
          <Tooltip text={claudeState.read ? 'Claude finished (seen)' : 'Claude waiting for input'}><span class="indicator claude-idle"><Icon name={claudeState.read ? 'circle-outline' : 'circle'} size={10} /></span></Tooltip>
        {:else if programStatus?.state === 'blocked'}
          <Tooltip text={programStatusTooltip(programStatus)}><span class="indicator" class:claude-permission={programStatus.kind !== 'question'} class:question-indicator={programStatus.kind === 'question'}><Icon name={programStatus.kind === 'question' ? 'help' : 'warning'} size={11} /></span></Tooltip>
        {:else if programStatus?.state === 'error'}
          <Tooltip text={programStatusTooltip(programStatus)}><span class="indicator failed-indicator" class:program-read={programStatus.read}><Icon name="cross" size={11} /></span></Tooltip>
        {:else if programStatus?.state === 'working'}
          <Tooltip text={programStatusTooltip(programStatus)}><span class="indicator claude-active"><Icon name="circle" size={10} /></span></Tooltip>
        {:else if programStatus?.state === 'done'}
          <Tooltip text={programStatusTooltip(programStatus)}><span class="indicator completed-indicator" class:program-read={programStatus.read}><Icon name="check" size={11} /></span></Tooltip>
        {:else if programStatus?.state === 'idle'}
          <Tooltip text={programStatusTooltip(programStatus)}><span class="indicator claude-idle"><Icon name={programStatus.read ? 'circle-outline' : 'circle'} size={10} /></span></Tooltip>
        {:else if shellState?.state === 'completed'}
          <span class="indicator" class:completed-indicator={shellState.exitCode === 0} class:failed-indicator={shellState.exitCode !== 0}>{#if shellState.exitCode === 0}<Icon name="check" size={11} />{:else}<Icon name="cross" size={11} />{/if}</span>
        {:else if hasActivity}
          <span class="indicator"><StatusDot color="accent" /></span>
        {/if}
        {#if accountError}
          <Tooltip text={`Account not applied${accountError.accountLabel ? ` (${accountError.accountLabel})` : ''}: ${accountError.reason}`}><span class="account-error-indicator" aria-label="Agent account not applied"><Icon name="warning" size={12} /></span></Tooltip>
        {/if}
        {#if isMeshWorkspace && !isEditor}
          {@const meshInst = terminalsStore.get(tab.id)}
          {@const meshIssue = getMeshReadiness({
            isMeshWorkspace: true,
            isTerminal: (tab.tab_type ?? 'terminal') === 'terminal',
            isService: isServiceTab(tab),
            isHive: !!tab.hive_role,
            isSuspended: !!tab.suspended_at || !meshInst,
            hasLivePty: !!meshInst,
            hasRuntime: !!tab.runtime,
            hasLiveAgent: !!claudeState,
            hasCustomName: tab.custom_name === true,
            ptyRegisteredAt: meshInst?.registeredAt ?? null,
            now: Math.max(meshReadinessNow, Date.now()),
          }).issue}
          {#if meshIssue}
            <Tooltip text={meshReadinessTooltip(meshIssue)}><span class="mesh-unready-indicator" aria-label="Not ready for mesh"><Icon name="mesh" size={12} /></span></Tooltip>
          {/if}
        {/if}
        {#if !isEditor && preferencesStore.claudeCodeIde && preferencesStore.claudeCodeIdeSsh}
          {@const bridgeStatus = getBridgeStatus(tab.id)}
          {#if bridgeStatus}
            <Tooltip text={bridgeStatus === 'connected' ? 'MCP bridge active' : bridgeStatus === 'pending' ? 'MCP bridge connecting\u2026' : bridgeStatus === 'reconnecting' ? 'MCP bridge reconnecting\u2026' : 'MCP bridge failed'}><span
              class="bridge-indicator"
              class:bridge-connected={bridgeStatus === 'connected'}
              class:bridge-pending={bridgeStatus === 'pending' || bridgeStatus === 'reconnecting'}
              class:bridge-failed={bridgeStatus === 'failed'}
            ><Icon name="bolt" size={12} /></span></Tooltip>
          {/if}
        {/if}
        {#if !isEditor && tab.auto_resume_enabled && (tab.auto_resume_ssh_command || tab.auto_resume_cwd || tab.auto_resume_command)}
          <Tooltip text={
            tab.auto_resume_ssh_command
              ? `Auto-resume: ${tab.auto_resume_ssh_command}${tab.auto_resume_remote_cwd ? ` (${tab.auto_resume_remote_cwd})` : ''}`
              : `Auto-resume: ${tab.auto_resume_cwd ?? 'enabled'}`
          }><span class="auto-resume-indicator"><Icon name="resume" size={12} /></span></Tooltip>
        {/if}
        {#if !isEditor && agentBridgeStore.isBridged(tab.id)}
          <Tooltip text={`Bridged to ${agentBridgeStore.getPartnerLabel(tab.id) ?? 'an agent'}${agentBridgeStore.getPartnerWindow(tab.id) ? ` in the window “${agentBridgeStore.getPartnerWindow(tab.id)}”` : ''} — they can message this agent`}><span class="agent-bridge-indicator">⇄</span></Tooltip>
        {/if}
        {#if !isEditor && (tab.comms_bindings?.length ?? 0) > 0}
          <Tooltip text={`Bound to ${tab.comms_bindings!.length > 1 ? `${tab.comms_bindings!.length} chat threads` : 'a chat thread'} — @mention replies steer this agent. Right-click → End thread binding${tab.comms_bindings!.length > 1 ? 's' : ''} to stop.`}><span class="comms-indicator">@{#if tab.comms_bindings!.length > 1}{tab.comms_bindings!.length}{/if}</span></Tooltip>
        {:else if !isEditor && tab.comms_monitor}
          <Tooltip text={`Chat monitoring ${tab.comms_monitor.channels.length} channel${tab.comms_monitor.channels.length === 1 ? '' : 's'} — @bot summons land here. Right-click → Chat monitoring… to change.`}><span class="comms-indicator comms-monitoring">@</span></Tooltip>
        {/if}
        {#if !isEditor}
          {@const chromeLinks = browserLinkStore.linksFor(tab.id)}
          {#if chromeLinks.length > 0}
            <!-- Linked Chrome tabs (docs/browser-link.md): the link is made in Chrome, so this is
                 where maiTerm shows it. -->
            <Tooltip text={`Linked to Chrome — this agent can use ${chromeLinks.map((l) => `${l.handle}${l.scope === 'tab' ? '' : ' · shared with ' + l.scope}: ${l.purpose || l.title || l.url}`).join('; ')}. Click to show ${chromeLinks.length > 1 ? 'one' : 'it'} in Chrome. Unlink from the extension's icon in Chrome, or Preferences → Chrome extension.`}>
              <button class="browser-link-indicator" onclick={(e) => handleChromeMark(tab.id, e)} aria-label="Show the linked Chrome tab"><Icon name="browser" size={12} />{#if chromeLinks.length > 1}<span class="browser-link-count">{chromeLinks.length}</span>{/if}</button>
            </Tooltip>
          {/if}
        {/if}
        {#if !isEditor}
          {@const fu = badgeSummary(tab.follow_ups ?? [], followUpNow, preferencesStore.followUpsLive, preferencesStore.followUpsScriptsUnattended)}
          {#if fu}
            <Tooltip text={fu.tooltip}>
              <button
                class="follow-up-indicator"
                aria-label="Follow-ups"
                class:due={fu.due}
                class:approval={fu.approval}
                class:held={!preferencesStore.followUpsLive || fu.count === 0}
                onmouseenter={() => { followUpNow = Date.now(); }}
                onfocus={() => { followUpNow = Date.now(); }}
                onclick={(e) => {
                  // The list, and a watch script's approval card, one click from the tab — not
                  // a tab switch.
                  e.stopPropagation();
                  window.dispatchEvent(new CustomEvent('open-follow-ups', { detail: { tabId: tab.id } }));
                }}
              >
                <Icon name="clock" size={11} />{#if fu.count > 1}<span class="follow-up-count">{fu.count}</span>{/if}
              </button>
            </Tooltip>
          {/if}
        {/if}
        {#if tab.id !== pane.active_tab_id && waiting.get(tab.id)?.length}
          {@const items = waiting.get(tab.id)!}
          <Tooltip text={`${items.length === 1 ? 'Something is' : `${items.length} things are`} waiting on you here. Click to open ${items.length === 1 ? 'it' : 'them'}`}>
            <button
              class="waiting-badge"
              data-tone={waitingTone(items)}
              aria-label="Waiting on you"
              onclick={async (e) => {
                // Opens the card with the tab: the click is the human asking for it. The tab
                // first, because a terminal focuses itself when it becomes visible, and the
                // card has to take focus after that, not before.
                e.stopPropagation();
                await handleTabClick(tab.id);
                waitingStore.open(tab.id);
              }}
            >{items.length}</button>
          </Tooltip>
        {/if}
        {#if tab.muted}
          <!-- Only the tab's own mute: a muted workspace says so once, on its sidebar row. -->
          <Tooltip text="Muted: this tab sends no notifications. Right-click → Unmute notifications">
            <span class="muted-indicator"><Icon name="bell-off" size={11} /></span>
          </Tooltip>
        {/if}
        <span class="tab-name" class:preview={fileTreeStore.isPreviewTab(tab.id)}>{displayName(tab)}</span>
        {@const hasRunningPty = !isEditor && !isDiff && !!terminalsStore.get(tab.id)}
        <div class="tab-actions" class:always-visible={preferencesStore.tabButtonStyle === 'always'} class:modifier-only={preferencesStore.tabButtonStyle === 'modifier'} class:modifier-active={preferencesStore.tabButtonStyle === 'modifier' && modHeld} class:never-visible={preferencesStore.tabButtonStyle === 'never'} class:triple-action={isEditor || isDiff} class:quadruple-action={!isEditor && !isDiff && !hasRunningPty} class:quintuple-action={hasRunningPty}>
          <IconButton
            tooltip={tab.pinned ? 'Unpin tab' : 'Pin tab'}
            style="width:22px;height:18px;border-radius:3px"
            onclick={(e) => handleTogglePin(tab.id, e)}
          ><span class="pin-action" class:pinned={tab.pinned}><Icon name="pin" size={11} /></span></IconButton>
          <IconButton
            tooltip="Archive tab"
            style="width:22px;height:18px;border-radius:3px"
            onclick={(e) => handleArchiveTab(tab.id, e)}
          ><Icon name="archive" size={11} /></IconButton>
          {#if !isEditor && !isDiff}
            <IconButton
              tooltip="Duplicate tab ({modLabel}+Shift+T)"
              style="width:22px;height:18px;border-radius:3px"
              onclick={(e) => handleDuplicateTab(tab.id, e)}
            ><Icon name="duplicate" size={11} /></IconButton>
            {#if terminalsStore.get(tab.id)}
              <IconButton
                tooltip="Suspend tab"
                style="width:22px;height:18px;border-radius:3px"
                onclick={(e) => handleSuspendTab(tab.id, e)}
              ><Icon name="pause" size={11} /></IconButton>
            {/if}
          {/if}
          <IconButton
            tooltip="Close tab ({modLabel}+W)"
            style="width:22px;height:18px;border-radius:3px"
            onclick={(e) => handleCloseTab(tab.id, e)}
          >
            <Icon name="close" size={11} />
          </IconButton>
        </div>
      {/if}
    </div>
  {/each}
  </div>

  <Tooltip text="New tab ({modLabel}+T)"><button class="new-tab-btn" onclick={handleNewTab}>
    <Icon name="plus" size={14} />
  </button></Tooltip>

  <div class="tabbar-menu-wrapper" bind:this={overflowDropdownEl}>
    <Tooltip text={overflowTabs.length > 0 ? `Hidden tabs (${overflowTabs.length})` : 'No hidden tabs'}>
      <button
        class="tabbar-menu-btn"
        disabled={overflowTabs.length === 0}
        onclick={(e) => {
          e.stopPropagation();
          if (!overflowDropdownOpen) {
            computeOverflow();
            const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
            overflowDropdownPos = { top: rect.bottom + 2, right: window.innerWidth - rect.right };
          }
          overflowDropdownOpen = !overflowDropdownOpen;
        }}
      >
        <Icon name="list" size={14} />{#if overflowTabs.length > 0} {overflowTabs.length}{/if}
      </button>
    </Tooltip>
    {#if overflowDropdownOpen}
      <TabListMenu
        items={overflowItems}
        position={overflowDropdownPos}
        searchable
        onActivate={(t) => handleOverflowActivate(t.id)}
      >
        {#snippet actions(t)}
          <IconButton tooltip="Archive tab" onclick={(e) => handleArchiveTab(t.id, e)}><Icon name="archive" size={12} /></IconButton>
          <IconButton tooltip="Close tab" danger onclick={(e) => handleCloseTab(t.id, e)}><Icon name="close" size={12} /></IconButton>
        {/snippet}
      </TabListMenu>
    {/if}
  </div>

  {#if pane.active_tab_id}
    <IconButton
      tooltip="Toggle tasks ({modLabel}+Shift+E)"
      size={26}
      style="flex-shrink:0;-webkit-app-region:no-drag"
      onclick={() => workspacesStore.toggleTasks(pane.active_tab_id!)}
    >
      <Icon name="lanes" />
    </IconButton>
    <IconButton
      tooltip="Toggle notes ({modLabel}+E)"
      size={26}
      style="margin-right:4px;flex-shrink:0;-webkit-app-region:no-drag"
      onclick={() => workspacesStore.toggleNotes(pane.active_tab_id!)}
    >
      <Icon name="notes" />
    </IconButton>
  {/if}
</div>

{#if chromeMenu}
  <ContextMenu items={chromeMenu.items} x={chromeMenu.x} y={chromeMenu.y} onclose={() => (chromeMenu = null)} />
{/if}

{#if tabContextMenu}
  <ContextMenu
    items={tabMenuItems(tabContextMenu.tabId)}
    x={tabContextMenu.x}
    y={tabContextMenu.y}
    onclose={() => tabContextMenu = null}
  />
{/if}

<style>
  .tabs-bar {
    display: flex;
    align-items: center;
    height: var(--tab-height);
    background: var(--bg-medium);
    border-bottom: 1px solid var(--bg-light);
    padding: 0 4px;
    gap: 2px;
    -webkit-app-region: drag;
    overflow: hidden;
  }

  .tabs-scroll {
    display: flex;
    align-items: center;
    gap: 2px;
    overflow-x: auto;
    overflow-y: hidden;
    scrollbar-width: none;
    flex: 1 1 0;
    min-width: 0;
  }

  .tabs-scroll::-webkit-scrollbar {
    display: none;
  }

  .group-divider {
    flex-shrink: 0;
    width: 1px;
    height: 16px;
    background: var(--bg-light);
    margin: 0 4px;
    opacity: 0.6;
  }

  .tab.tab-queued:not(.active) {
    opacity: 0.7;
  }

  .queued-indicator {
    color: var(--fg-dim);
  }

  .tab.tab-suspended {
    opacity: 0.45;
  }

  .tab.tab-suspended:hover {
    opacity: 0.7;
  }

  .tab.tab-suspended.active {
    opacity: 1;
  }

  .tab {
    display: flex;
    align-items: center;
    gap: 0;
    padding: 5px 10px;
    border: 1px solid var(--tab-border);
    border-radius: 4px;
    cursor: pointer;
    max-width: 180px;
    transition: background 0.1s, padding-right 0.15s ease, border-color 0.1s;
    -webkit-app-region: no-drag;
    flex-shrink: 0;
  }

  .tab.buttons-always {
    padding-right: 2px;
    transition: background 0.1s, border-color 0.1s;
  }

  .tab.buttons-never {
    transition: background 0.1s, border-color 0.1s;
  }

  .tab.buttons-modifier {
    transition: background 0.1s, border-color 0.1s;
  }

  .tab.buttons-modifier.mod-held:hover {
    padding-right: 2px;
  }

  .tab.unclamped {
    max-width: 50%;
  }

  .tab:hover {
    background: var(--bg-light);
  }

  .tab:not(.buttons-always):not(.buttons-never):not(.buttons-modifier):hover {
    padding-right: 2px;
  }

  .tab.active {
    background: var(--bg-dark);
    border-color: var(--tab-border-active);
  }

  .tab.activity {
    box-shadow: inset 0 -2px 0 var(--tab-border-activity);
  }

  .tab.completed {
    box-shadow: inset 0 -2px 0 var(--green, #9ece6a);
  }

  .tab.failed {
    box-shadow: inset 0 -2px 0 var(--red, #f7768e);
  }

  .tab.tab-alert {
    box-shadow: inset 0 -2px 0 var(--red, #f7768e);
  }

  .tab.tab-question {
    box-shadow: inset 0 -2px 0 var(--yellow, #e0af68);
  }

  .tab.import-highlight {
    box-shadow: inset 0 -2px 0 var(--yellow, #e0af68);
  }

  .tab.dragging {
    opacity: 0.3;
  }

  .tab.drop-before {
    box-shadow: inset 2px 0 0 var(--accent);
  }

  .tab.drop-after {
    box-shadow: inset -2px 0 0 var(--accent);
  }

  /* Foreign tab bar highlighted as a drop target (append to that pane).
     The class is added via classList from the dragging instance, so the
     compiler can't see it — :global() keeps it from being pruned. */
  .tabs-bar:global(.drop-target-bar) {
    box-shadow: inset 0 0 0 2px var(--accent);
  }

  /* Pane-body drop preview (body-appended, like .drag-ghost) — covers the
     half that the new split would occupy, or the whole pane for a move */
  :global(.split-drop-overlay) {
    position: fixed;
    z-index: 999;
    pointer-events: none;
    background: color-mix(in srgb, var(--accent) 18%, transparent);
    border: 2px solid var(--accent);
    border-radius: 4px;
    transition: left 0.08s ease, top 0.08s ease, width 0.08s ease, height 0.08s ease;
  }

  :global(.drag-ghost) {
    position: fixed;
    pointer-events: none;
    z-index: 10000;
    opacity: 0.5;
    transform: translate(-50%, -50%);
    background: var(--bg-dark);
    border: 1px solid var(--accent);
    border-radius: 4px;
    padding: 5px 10px;
    display: flex;
    align-items: center;
    font-size: 0.923rem;
    color: var(--fg);
    white-space: nowrap;
    box-shadow: 0 4px 12px rgba(0, 0, 0, 0.4);
  }

  :global(.drag-cursor-badge) {
    position: fixed;
    pointer-events: none;
    z-index: 10001;
    width: 16px;
    height: 16px;
    border-radius: 50%;
    background: var(--green, #9ece6a);
    color: #1a1b26;
    font-size: 1rem;
    font-weight: 800;
    display: flex;
    align-items: center;
    justify-content: center;
    line-height: 1;
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.5);
    font-family: -apple-system, system-ui, sans-serif;
  }

  .auto-resume-indicator {
    flex-shrink: 0;
    margin-right: 3px;
    opacity: 0.6;
    line-height: 1;
    display: flex;
    align-items: center;
    transform: rotate(-45deg);
  }

  .agent-bridge-indicator {
    flex-shrink: 0;
    margin-right: 3px;
    line-height: 1;
    display: flex;
    align-items: center;
    font-size: 0.8rem;
    /* Warm/amber, not the blue accent — a bridge is a distinct, attention-worthy state. */
    color: var(--yellow);
    opacity: 0.95;
  }

  .mesh-unready-indicator {
    flex-shrink: 0;
    margin-right: 3px;
    line-height: 1;
    display: flex;
    align-items: center;
    color: var(--red, #f7768e);
    opacity: 0.95;
  }

  .comms-indicator {
    flex-shrink: 0;
    margin-right: 3px;
    line-height: 1;
    display: flex;
    align-items: center;
    font-size: 0.8rem;
    font-weight: 700;
    /* Green — a live external thread binding, distinct from the amber agent bridge. */
    color: var(--green, #9ece6a);
    opacity: 0.95;
  }

  /* Monitoring-but-idle: listening for summons, no thread bound yet. */
  .browser-link-indicator {
    align-items: center;
    background: none;
    border: none;
    cursor: pointer;
    padding: 0;
    /* Accent: an outside tool attached to this agent, beside the green chat and amber bridge. */
    color: var(--accent);
    display: flex;
    flex-shrink: 0;
    gap: 1px;
    line-height: 1;
    margin-right: 3px;
  }

  .browser-link-count {
    font-size: 0.7rem;
    font-weight: 700;
  }

  .comms-indicator.comms-monitoring {
    color: var(--fg-dim);
  }

  /* Follow-ups pending (docs/follow-ups.md §8). Dim while waiting, accent once one is past
     its time and waiting for the agent, faded when held (feature off) or only expired. */
  .follow-up-indicator {
    flex-shrink: 0;
    margin-right: 3px;
    display: flex;
    align-items: center;
    gap: 1px;
    line-height: 1;
    color: var(--fg-dim);
  }

  .follow-up-indicator.due {
    color: var(--accent);
  }

  .muted-indicator {
    flex-shrink: 0;
    margin-right: 4px;
    display: flex;
    align-items: center;
    color: var(--fg-dim);
  }

  /* Same colours as the corner card it opens (WaitingCorner). */
  .waiting-badge {
    --tone: var(--orange, #ff9e64);
    flex-shrink: 0;
    margin-right: 4px;
    min-width: 15px;
    height: 15px;
    padding: 0 4px;
    border: 0;
    border-radius: 8px;
    background: var(--tone);
    color: var(--bg-dark);
    font: inherit;
    font-size: 10px;
    font-weight: 700;
    line-height: 15px;
    cursor: pointer;
  }
  .waiting-badge[data-tone='action'] { --tone: var(--red, #f7768e); }
  .waiting-badge:hover,
  .waiting-badge:focus-visible { outline: 1px solid var(--fg); outline-offset: 1px; }

  /* A button (so the tab's drag skips it and a click reaches it), drawn as the indicator it was. */
  .follow-up-indicator {
    cursor: pointer;
    background: none;
    border: 0;
    padding: 0;
    font: inherit;
    border-radius: 3px;
  }

  .follow-up-indicator:hover,
  .follow-up-indicator:focus-visible {
    color: var(--fg);
    outline: 1px solid var(--bg-light);
    outline-offset: 1px;
  }

  .follow-up-indicator.approval {
    color: var(--yellow, #e0af68);
  }

  .follow-up-indicator.held {
    opacity: 0.5;
  }

  .follow-up-count {
    font-size: 0.7rem;
    font-weight: 600;
  }

  .bridge-indicator {
    flex-shrink: 0;
    margin-right: 3px;
    line-height: 1;
    display: flex;
    align-items: center;
  }
  .bridge-connected {
    color: var(--green, #9ece6a);
    opacity: 0.8;
  }
  .bridge-pending {
    color: var(--fg-dim);
    opacity: 0.6;
  }
  .bridge-failed {
    opacity: 0.6;
  }

  .account-error-indicator {
    flex-shrink: 0;
    margin-right: 3px;
    display: inline-flex;
    align-items: center;
    color: var(--red, #f7768e);
  }

  .editor-icon {
    flex-shrink: 0;
    margin-right: 4px;
    margin-top: -3px;
    margin-bottom: -3px;
    line-height: 0;
    opacity: 0.7;
  }

  .editor-icon :global(svg) {
    width: 14px;
    height: 14px;
  }

  .editor-icon.editor-dirty {
    color: var(--yellow, #e0af68);
    opacity: 1;
  }


  .indicator {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    margin-right: 4px;
    line-height: 0;
  }

  .completed-indicator {
    color: var(--green, #9ece6a);
  }

  .failed-indicator {
    color: var(--red, #f7768e);
  }

  .program-read {
    opacity: 0.55;
  }

  .claude-active {
    color: var(--accent);
    animation: claude-pulse 1.5s ease-in-out infinite;
  }

  .claude-idle {
    color: var(--green, #9ece6a);
  }

  .claude-permission {
    color: var(--yellow, #e0af68);
  }

  /* Pinned-state glyph in the leading indicator slot — a clickable unpin button. */
  button.indicator.pin-indicator {
    appearance: none;
    background: none;
    border: none;
    padding: 0;
    cursor: pointer;
    color: var(--accent);
  }

  button.indicator.pin-indicator:hover {
    opacity: 0.65;
  }

  /* Pin button in the hover-action cluster — accent-tinted while the tab is pinned. */
  .pin-action {
    display: flex;
    align-items: center;
  }

  .pin-action.pinned {
    color: var(--accent);
  }

  /* Reset button chrome — this indicator is a clickable reconnect affordance */
  button.indicator.ssh-disconnected {
    appearance: none;
    background: none;
    border: none;
    padding: 0;
    cursor: pointer;
    color: var(--red, #f7768e);
    animation: ssh-disconnected-pulse 1.8s ease-in-out infinite;
  }

  button.indicator.ssh-disconnected:hover {
    color: var(--yellow, #e0af68);
    animation: none;
  }

  @keyframes ssh-disconnected-pulse {
    0%, 100% { opacity: 1; }
    50% { opacity: 0.4; }
  }

  @keyframes claude-pulse {
    0%, 100% { opacity: 1; transform: scale(1); }
    50% { opacity: 0.3; transform: scale(0.7); }
  }

  .tab-name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 0.923rem;
  }

  /* A Files preview tab: the next preview replaces it until it's kept (docs/file-tree.md §10.5). */
  .tab-name.preview {
    font-style: italic;
  }

  .tab-actions {
    display: flex;
    align-items: center;
    align-self: stretch;
    margin-left: 0;
    opacity: 0;
    width: 0;
    overflow: hidden;
    /* The tab is capped (180px, or 50% when unclamped), so something has to give when
       the strip opens. It must be the NAME — it ellipsizes. Left shrinkable, the strip
       loses its share of the overflow proportionally (88px → ~60px on a clamped tab)
       and, since the buttons can't shrink below 22px, `overflow: hidden` simply cuts
       the rightmost one off: Close became invisible and unclickable, and the last
       hoverable button under the cursor was Duplicate. */
    flex-shrink: 0;
    transition: width 0.15s ease, opacity 0.15s ease, margin-left 0.15s ease;
  }

  .tab:hover .tab-actions {
    opacity: 1;
    width: 44px;
    margin-left: 6px;
  }

  .tab:hover .tab-actions.triple-action {
    width: 66px;
  }

  .tab:hover .tab-actions.quadruple-action {
    width: 88px;
  }

  .tab:hover .tab-actions.quintuple-action {
    width: 110px;
  }

  .tab-actions.always-visible {
    opacity: 1;
    width: 44px;
    margin-left: 6px;
    transition: none;
  }

  .tab-actions.always-visible.triple-action {
    width: 66px;
  }

  .tab-actions.always-visible.quadruple-action {
    width: 88px;
  }

  .tab-actions.always-visible.quintuple-action {
    width: 110px;
  }

  /* modifier mode: suppress normal hover reveal */
  .tab:hover .tab-actions.modifier-only {
    opacity: 0;
    width: 0;
    margin-left: 0;
  }

  /* modifier mode + key held: show on hover like normal */
  .tab:hover .tab-actions.modifier-active {
    opacity: 1;
    width: 44px;
    margin-left: 6px;
  }

  .tab:hover .tab-actions.modifier-active.triple-action {
    width: 66px;
  }

  .tab:hover .tab-actions.modifier-active.quadruple-action {
    width: 88px;
  }

  .tab:hover .tab-actions.modifier-active.quintuple-action {
    width: 110px;
  }

  .tab:hover .tab-actions.never-visible {
    opacity: 0;
    width: 0;
    margin-left: 0;
  }

  .edit-wrapper {
    display: grid;
    align-items: center;
    overflow: hidden;
  }

  .edit-wrapper > * {
    grid-area: 1 / 1;
    font-size: 0.923rem;
    padding: 0 4px;
    font-family: inherit;
  }

  .edit-sizer {
    visibility: hidden;
    white-space: pre;
    min-width: 1ch;
  }

  .edit-input {
    width: 100%;
    min-width: 0;
    padding: 0 4px;
    border: none;
    outline: none;
    background: none;
    color: inherit;
    -webkit-appearance: none;
    appearance: none;
    border-radius: 0;
  }

  .new-tab-btn {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 4px 10px;
    margin-left: 5px;
    border-radius: 4px;
    color: var(--fg-dim);
    -webkit-app-region: no-drag;
  }

  .new-tab-btn:hover {
    background: var(--bg-light);
    color: var(--fg);
  }

  /* Shared tab-bar menu trigger buttons (archived tabs, hidden/overflow tabs). */
  .tabbar-menu-wrapper {
    position: relative;
    flex-shrink: 0;
    -webkit-app-region: no-drag;
  }

  .tabbar-menu-btn {
    display: flex;
    align-items: center;
    gap: 3px;
    padding: 4px 8px;
    margin-left: 4px;
    border-radius: 4px;
    color: var(--fg-dim);
    font-size: 0.846rem;
    white-space: nowrap;
    -webkit-app-region: no-drag;
  }

  .tabbar-menu-btn:disabled {
    opacity: 0.4;
    cursor: default;
  }

  .tabbar-menu-btn:hover:not(:disabled) {
    background: var(--bg-light);
    color: var(--fg);
  }

</style>
