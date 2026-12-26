import type { Tab } from '$lib/tauri/types';
import { isStripHidden } from '$lib/workspace/hiddenTabs';

type GateTabFields = {
  tab_type?: Tab['tab_type'];
  pty_id?: string | null;
  suspended_at?: string | null;
};
type PickTabFields = {
  id: string;
  tab_type?: Tab['tab_type'];
  service_id?: string | null;
  hive_role?: string | null;
};

export interface ActivationGateState {
  hasInstance: boolean;
  isSpawning: boolean;
  isActivated: boolean;
  canReattach: boolean;
  isQueued: boolean;
}

/** Whether a pane's active tab is a suspended terminal that must stay behind the resume
 *  overlay instead of spawning a PTY automatically.
 *
 *  A tab is suspended when it previously ran — either carrying a stale `pty_id` from a prior
 *  run, or `suspended_at` stamped by `suspendTab` / `suspendWorkspace` / `markTabsSuspended` /
 *  boot reconcile (all of which clear `pty_id` to `null`) — and is not currently live,
 *  spawning, already activated, reattachable in Rust, or queued for restore. Brand-new tabs
 *  have both `pty_id` and `suspended_at` unset (and are marked spawning) so they activate
 *  immediately. */
export function isSuspendedForActivationGate(
  tab: GateTabFields | undefined,
  state: ActivationGateState,
): boolean {
  if (!tab) return false;
  const isTerminal = tab.tab_type === 'terminal' || !tab.tab_type;
  if (!isTerminal) return false;
  return (
    (!!tab.pty_id || !!tab.suspended_at) &&
    !state.hasInstance &&
    !state.isSpawning &&
    !state.isActivated &&
    !state.canReattach &&
    !state.isQueued
  );
}

/** Pick the next active tab after closing, archiving, or moving a tab out of a pane.
 *
 *  Mirrors Rust's `pick_active_after_close`: searches left from `closedIndex - 1`, then right,
 *  always skipping strip-hidden tabs (stack services and Hive tabs). Prefers non-suspended
 *  (live terminal or non-terminal) tabs first so closing/moving a tab never jumps onto a tab
 *  the human parked while live work remains; falls back to the nearest suspended visible tab
 *  only when every remaining visible tab is suspended. */
export function pickNextActiveTab<T extends PickTabFields>(
  tabs: readonly T[],
  closedIndex: number,
  isSuspended: (tab: T) => boolean,
): string | null {
  if (tabs.length === 0) return null;
  const start = Math.min(Math.max(closedIndex - 1, 0), tabs.length - 1);
  const find = (pred: (tab: T) => boolean): string | null => {
    for (let i = start; i >= 0; i--) {
      if (pred(tabs[i])) return tabs[i].id;
    }
    for (let i = start + 1; i < tabs.length; i++) {
      if (pred(tabs[i])) return tabs[i].id;
    }
    return null;
  };
  return (
    find((t) => !isStripHidden(t) && !isSuspended(t)) ??
    find((t) => !isStripHidden(t))
  );
}

/** Pick the next active tab on close/archive, preferring nav history among live visible tabs
 *  before positional live fallback, and only falling back to a suspended visible tab when no
 *  live visible tab remains in the pane. */
export function pickNextActiveTabWithHistory<T extends PickTabFields>(
  tabs: readonly T[],
  closedIndex: number,
  isSuspended: (tab: T) => boolean,
  peekHistory: (isValidTabId: (tabId: string) => boolean) => string | null,
): { tabId: string | null; fromHistory: boolean } {
  const byId = new Map<string, T>();
  for (const t of tabs) byId.set(t.id, t);

  const prevLive = peekHistory((id) => {
    const t = byId.get(id);
    return !!t && !isStripHidden(t) && !isSuspended(t);
  });
  if (prevLive) {
    return { tabId: prevLive, fromHistory: true };
  }

  const hasLive = tabs.some((t) => !isStripHidden(t) && !isSuspended(t));
  if (hasLive) {
    return { tabId: pickNextActiveTab(tabs, closedIndex, isSuspended), fromHistory: false };
  }

  const prevSuspended = peekHistory((id) => {
    const t = byId.get(id);
    return !!t && !isStripHidden(t);
  });
  if (prevSuspended) {
    return { tabId: prevSuspended, fromHistory: true };
  }

  return { tabId: pickNextActiveTab(tabs, closedIndex, isSuspended), fromHistory: false };
}
