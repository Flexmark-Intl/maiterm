import { untrack } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { countedListen as listen } from '$lib/utils/listenCounter';
import { warn as logWarn } from '@tauri-apps/plugin-log';
import * as commands from '$lib/tauri/commands';
import type { ProgramStatusSnapshotWire } from '$lib/tauri/commands';
import { workspacesStore, tabDisplayName } from './workspaces.svelte';
import { claudeStateStore } from './agentState.svelte';
import { hiveView } from './hiveView.svelte';
import { dispatch } from './notificationDispatch';
import { isStripHidden } from '$lib/workspace/hiddenTabs';
import type { Tab } from '$lib/tauri/types';
import {
  buildProgramNotification,
  isTerminalProgramState,
  notificationKey,
  type ProgramTabStatus,
} from '$lib/programStatus/model';

interface ProgramStatusChangedPayload {
  tab_id: string;
  pty_id: string;
  status: ProgramStatusSnapshotWire | null;
  /** True when a new PTY spawned for this tab: clear any older PTY's lingering status. */
  reset?: boolean;
}

function fromWire(ptyId: string, wire: ProgramStatusSnapshotWire, read: boolean): ProgramTabStatus {
  return {
    ptyId,
    state: wire.state,
    kind: wire.kind,
    progress: wire.progress,
    app: wire.app,
    title: wire.title,
    msg: wire.msg,
    id: wire.id,
    activeCount: wire.active_count,
    updatedAt: wire.updated_at,
    read,
  };
}

function findTabInWindow(tabId: string): Tab | null {
  for (const ws of workspacesStore.workspaces) {
    for (const pane of ws.panes) {
      const tab = pane.tabs.find((t) => t.id === tabId);
      if (tab) return tab;
    }
  }
  return null;
}

function isTabVisible(tabId: string): boolean {
  const ws = workspacesStore.activeWorkspace;
  if (!ws) return false;
  if (hiveView.tabColumnOpen(tabId)) return true;
  const pane = ws.panes.find((p) => p.active_tab_id === tabId);
  return !!pane && pane.id === ws.active_pane_id;
}

/**
 * Per-tab reactive table of OSC 7501 Program Status reports, keyed for every tab in this
 * window (null until a program reports) so readers of one tab never re-run when another
 * tab updates — mirrors `SessionTable` in `agentState.svelte.ts`.
 */
class ProgramStatusTable {
  #map = new SvelteMap<string, ProgramTabStatus | null>();

  get(tabId: string): ProgramTabStatus | undefined {
    return this.#map.get(tabId) ?? undefined;
  }

  set(tabId: string, status: ProgramTabStatus) {
    this.#map.set(tabId, status);
  }

  delete(tabId: string) {
    if (this.#map.get(tabId) != null) this.#map.set(tabId, null);
  }

  get size(): number {
    let n = 0;
    for (const v of this.#map.values()) if (v) n++;
    return n;
  }

  *[Symbol.iterator](): IterableIterator<[string, ProgramTabStatus]> {
    for (const [k, v] of this.#map) if (v) yield [k, v];
  }

  seed(tabIds: ReadonlySet<string>) {
    for (const id of tabIds) if (!this.#map.has(id)) this.#map.set(id, null);
    const gone = [...this.#map]
      .filter(([id, v]) => v === null && !tabIds.has(id))
      .map(([id]) => id);
    for (const id of gone) this.#map.delete(id);
  }
}

function createProgramStatusStore() {
  const statuses = new ProgramStatusTable();
  let stopSeeding: (() => void) | null = null;
  let unlisten: (() => void) | null = null;
  let unsubSessionEnded: (() => void) | null = null;
  let listening = false;
  let initGen = 0;

  // Reload / window-move backfill tracking (mirrors agentState.svelte.ts).
  const backfillAsked = new Set<string>();
  let eventSeq = 0;
  const tabEventAt = new Map<string, number>();
  // Last notification fingerprint per tab so progress updates in the same blocked state don't re-spam.
  const lastNotifiedKey = new Map<string, string>();
  // Latest PTY id announced by `spawn_pty` (`reset: true`) per tab, guarding against
  // cross-thread IPC reordering where an older superseded PTY's final status arrives
  // after the replacement PTY's reset.
  const activePtyByTab = new Map<string, string>();

  function noteEvent(tabId: string) {
    tabEventAt.set(tabId, ++eventSeq);
  }

  function backfill(ids: ReadonlySet<string>) {
    if (!listening) return;
    const ask = [...ids].filter((id) => !backfillAsked.has(id) && !statuses.get(id));
    if (!ask.length) return;
    for (const id of ask) backfillAsked.add(id);
    const askedAt = eventSeq;
    commands
      .getLiveProgramStatuses(ask)
      .then((live) => {
        if (!listening) return;
        for (const item of live) {
          if (!findTabInWindow(item.tab_id)) continue;
          if ((tabEventAt.get(item.tab_id) ?? 0) > askedAt || statuses.get(item.tab_id)) continue;
          // Backfilled terminal states after a reload/window-move start read (not missed results).
          const read = isTerminalProgramState(item.status.state);
          statuses.set(item.tab_id, fromWire(item.pty_id, item.status, read));
        }
      })
      .catch((e) => {
        for (const id of ask) backfillAsked.delete(id);
        logWarn(`Program status: backfill failed: ${e}`);
      });
  }

  function handleUpdate(payload: ProgramStatusChangedPayload) {
    const { tab_id: tabId, pty_id: ptyId, status, reset } = payload;
    if (!tabId) return;
    // Ignore broadcasts for tabs owned by other windows so we never pollute this
    // window's SvelteMap, leak tabEventAt, or pre-populate unread state before a window move.
    const tab = findTabInWindow(tabId);
    if (!tab) return;
    noteEvent(tabId);

    const prev = statuses.get(tabId);
    if (!status) {
      if (reset) {
        // A new PTY spawned for this tab: record it as authoritative and drop any status
        // left behind by an older PTY, without dropping a status already emitted by this PTY.
        activePtyByTab.set(tabId, ptyId);
        if (prev && prev.ptyId === ptyId) return;
      } else {
        // Ignore a clear emitted by an old superseded PTY after a new PTY took over the tab.
        const activePty = activePtyByTab.get(tabId);
        if (activePty && activePty !== ptyId) return;
        if (prev && prev.ptyId !== ptyId) return;
      }
      statuses.delete(tabId);
      lastNotifiedKey.delete(tabId);
      return;
    }

    // Drop late non-null events from a PTY already superseded by a newer `reset: true`.
    const knownPty = activePtyByTab.get(tabId);
    if (knownPty && knownPty !== ptyId) return;

    const visibleNow = isTabVisible(tabId);
    // Preserve `read` only when it is the same winning record (e.g. a concurrent job's
    // `active_count` changed), never across a brand-new `done` or `error` report.
    const sameRecord =
      prev?.ptyId === ptyId &&
      prev.state === status.state &&
      prev.updatedAt === status.updated_at &&
      prev.id === status.id &&
      prev.app === status.app;
    const read = isTerminalProgramState(status.state)
      ? (visibleNow || (sameRecord && prev.read))
      : false;
    const next = fromWire(ptyId, status, read);
    statuses.set(tabId, next);

    // Notify only for non-strip-hidden tabs in THIS window that aren't owned by native agent hooks.
    if (isStripHidden(tab) || claudeStateStore.getState(tabId)) return;

    const notif = buildProgramNotification(next, tabDisplayName(tabId));
    if (!notif) {
      // Reset dedup on any silent state (`working` or `idle`) so a subsequent `done` /
      // `blocked` / `error` with the same message notifies again.
      lastNotifiedKey.delete(tabId);
      return;
    }

    const key = notificationKey(next);
    if (lastNotifiedKey.get(tabId) === key) return;

    if (notif.onlyWhenHidden && visibleNow) {
      // Tab is on screen, but if the maiTerm window itself is unfocused (user is in
      // another app), still deliver via dispatch so OS notifications fire.
      void getCurrentWindow()
        .isFocused()
        .then((focused) => {
          if (focused || !listening || statuses.get(tabId) !== next) return;
          if (lastNotifiedKey.get(tabId) === key) return;
          lastNotifiedKey.set(tabId, key);
          void dispatch(notif.title, notif.body, notif.type, { tabId });
        })
        .catch(() => {});
      return;
    }

    lastNotifiedKey.set(tabId, key);
    void dispatch(notif.title, notif.body, notif.type, { tabId });
  }

  return {
    /** Raw OSC 7501 status for `tabId`, regardless of native agent session. */
    get(tabId: string): ProgramTabStatus | undefined {
      return statuses.get(tabId);
    },

    /** Effective OSC 7501 status for UI/Loom/rollups: yields whenever native agent hooks own the tab. */
    getEffective(tabId: string): ProgramTabStatus | undefined {
      if (claudeStateStore.getState(tabId)) return undefined;
      return statuses.get(tabId);
    },

    /** Mark a finished (`done` / `error` / `idle`) program status as read when the human views the tab. */
    markRead(tabId: string) {
      const s = statuses.get(tabId);
      if (!s || s.read || !isTerminalProgramState(s.state)) return;
      statuses.set(tabId, { ...s, read: true });
    },

    /** Dismiss a program status (e.g. a stuck `blocked` card in Loom Decisions). */
    async dismiss(tabId: string): Promise<void> {
      noteEvent(tabId);
      statuses.delete(tabId);
      lastNotifiedKey.delete(tabId);
      try {
        await commands.clearProgramStatus(tabId);
      } catch (e) {
        logWarn(`Program status: clear failed for ${tabId}: ${e}`);
      }
    },

    /** All effective (non-agent-owned) statuses for `tabIds` in this window. */
    listEffective(tabIds: Iterable<string>): Array<{ tabId: string; status: ProgramTabStatus }> {
      const out: Array<{ tabId: string; status: ProgramTabStatus }> = [];
      for (const tabId of tabIds) {
        const status = claudeStateStore.getState(tabId) ? undefined : statuses.get(tabId);
        if (status) out.push({ tabId, status });
      }
      return out;
    },

    async init() {
      const gen = ++initGen;
      stopSeeding ??= $effect.root(() => {
        $effect(() => {
          const ids = new Set<string>();
          for (const ws of workspacesStore.workspaces) {
            for (const pane of ws.panes) {
              for (const tab of pane.tabs) ids.add(tab.id);
            }
          }
          untrack(() => {
            // Drop any stale entries for tabs removed from this window first so seed()
            // also reclaims their keys, and allow re-backfill if a tab returns later.
            for (const [id] of statuses) {
              if (!ids.has(id)) {
                statuses.delete(id);
                lastNotifiedKey.delete(id);
              }
            }
            for (const id of [...backfillAsked]) {
              if (!ids.has(id)) backfillAsked.delete(id);
            }
            for (const id of [...tabEventAt.keys()]) {
              if (!ids.has(id)) tabEventAt.delete(id);
            }
            for (const id of [...activePtyByTab.keys()]) {
              if (!ids.has(id)) activePtyByTab.delete(id);
            }
            statuses.seed(ids);
            backfill(ids);
          });
        });
      });

      // If an agent session (or a CLI invoked inside it) emitted OSC 7501 while native hooks
      // owned the tab, clear that shadowed record when the agent exits so it never resurfaces
      // as a zombie status.
      unsubSessionEnded ??= claudeStateStore.onSessionEnded((tabId) => {
        if (!findTabInWindow(tabId)) return;
        noteEvent(tabId);
        statuses.delete(tabId);
        lastNotifiedKey.delete(tabId);
        void commands.clearProgramStatus(tabId).catch(() => {});
      });

      if (unlisten) return;
      const fn = await listen<ProgramStatusChangedPayload>('program-status-changed', (e) => {
        handleUpdate(e.payload);
      });
      if (gen !== initGen) {
        fn();
        return;
      }
      unlisten = fn;
      listening = true;

      const currentIds = new Set<string>();
      for (const ws of workspacesStore.workspaces) {
        for (const pane of ws.panes) {
          for (const tab of pane.tabs) currentIds.add(tab.id);
        }
      }
      backfill(currentIds);
    },

    destroy() {
      initGen++;
      listening = false;
      stopSeeding?.();
      stopSeeding = null;
      unsubSessionEnded?.();
      unsubSessionEnded = null;
      unlisten?.();
      unlisten = null;
      backfillAsked.clear();
      tabEventAt.clear();
      lastNotifiedKey.clear();
      activePtyByTab.clear();
    },

    getInternalSizes() {
      return {
        statuses: statuses.size,
      };
    },
  };
}

export const programStatusStore = createProgramStatusStore();
