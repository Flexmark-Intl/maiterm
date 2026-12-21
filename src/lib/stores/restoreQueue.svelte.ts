/**
 * Bringing tabs back in the background: the launch session restore, a workspace resume, and the
 * wake after Move project. One queue per window, one tab at a time — each terminal mount is a
 * layout + reflow, and mounting hundreds in one reaction freezes the window. The app stays usable
 * throughout; the sidebar shows the progress (`RestoreProgress.svelte`).
 *
 * A queued tab has no terminal yet, which everywhere else means SUSPENDED. Code that treats a
 * tab without a terminal as suspended by the human must ask `isQueued` too.
 */
import { SvelteSet } from 'svelte/reactivity';
import { terminalsStore } from '$lib/stores/terminals.svelte';
import { enqueueItems, pickNext, splitQueue, type RestoreItem, type RestoreOrigin } from '$lib/workspace/restoreQueue';

/** What only +page.svelte can do. */
interface RestoreHost {
  /** Mount the tab's terminal. False when it can't come back (closed, moved away, suspended). */
  mount(tabId: string): boolean;
  /** The tabs of the workspace on screen. */
  onScreen(): ReadonlySet<string>;
}

/** So one wedged tab can't stall the queue. */
const SETTLE_TIMEOUT_MS = 5000;
/** Lets one mount's layout finish before the next starts. */
const BREATHER_MS = 120;

function createRestoreQueue() {
  let queue: RestoreItem[] = [];
  let host: RestoreHost | null = null;
  let running = false;
  let inFlight: { item: RestoreItem; settled: Promise<void> } | null = null;

  // Membership per tab, so a strip re-renders for its own tabs only.
  const queuedIds = new SvelteSet<string>();
  let total = $state(0);
  let done = $state(0);
  let stoppable = $state(false);

  const isLive = (tabId: string) => !!terminalsStore.get(tabId) || terminalsStore.isSpawning(tabId);

  function setQueue(next: RestoreItem[]) {
    queue = next;
    stoppable = next.some((it) => it.origin === 'launch');
  }

  function armPreserveOrder(item: RestoreItem) {
    if (item.preserveOrder && !isLive(item.tabId)) terminalsStore.markPreserveOrderOnWake(item.tabId);
  }

  function dropWhere(pred: (item: RestoreItem) => boolean): RestoreItem[] {
    const { kept, dropped } = splitQueue(queue, pred);
    if (dropped.length === 0) return [];
    setQueue(kept);
    total -= dropped.length;
    for (const { tabId, preserveOrder } of dropped) {
      queuedIds.delete(tabId);
      if (preserveOrder && !isLive(tabId)) terminalsStore.clearPreserveOrderOnWake(tabId);
    }
    return dropped;
  }

  function add(items: RestoreItem[]) {
    const before = queue.length;
    setQueue(enqueueItems(queue, items));
    total += queue.length - before;
    for (const item of items) {
      queuedIds.add(item.tabId);
      armPreserveOrder(item);
    }
    if (host && queue.length > 0) void run(host);
  }

  async function run(h: RestoreHost) {
    if (running) return;
    running = true;
    try {
      for (let item = pickNext(queue, h.onScreen()); item; item = pickNext(queue, h.onScreen())) {
        const { tabId, preserveOrder } = item;
        setQueue(queue.filter((it) => it.tabId !== tabId));
        // Opened by the human before its turn: nothing to wait for.
        if (!terminalsStore.get(tabId)) {
          armPreserveOrder(item);
          let mounted = false;
          try { mounted = h.mount(tabId); } catch { /* one bad tab never ends the restore */ }
          if (mounted) {
            const settled = terminalsStore.waitForRegister(tabId, SETTLE_TIMEOUT_MS);
            inFlight = { item, settled };
            await settled;
            inFlight = null;
            await new Promise((resolve) => setTimeout(resolve, BREATHER_MS));
          } else if (preserveOrder) {
            terminalsStore.clearPreserveOrderOnWake(tabId);
          }
        }
        // Woken again while it was in flight: still queued.
        if (!queue.some((it) => it.tabId === tabId)) queuedIds.delete(tabId);
        done += 1;
      }
    } finally {
      running = false;
      inFlight = null;
      total = 0;
      done = 0;
    }
  }

  return {
    get total() { return total; },
    get done() { return done; },
    /** Launch tabs are still waiting, so Stop has something to stop. */
    get stoppable() { return stoppable; },
    /** Waiting its turn: not up yet, and not suspended either. */
    isQueued(tabId: string): boolean {
      return queuedIds.size > 0 && queuedIds.has(tabId) && !terminalsStore.get(tabId);
    },

    attach(h: RestoreHost) {
      host = h;
      if (queue.length > 0) void run(h);
      return () => { if (host === h) host = null; };
    },

    enqueue(tabIds: string[], origin: RestoreOrigin, preserveOrder: (tabId: string) => boolean = () => false) {
      add(tabIds.map((tabId) => ({ tabId, origin, preserveOrder: preserveOrder(tabId) })));
    },

    /** The human's Stop: launch tabs not started yet stay down until clicked. */
    stop() { dropWhere((it) => it.origin === 'launch'); },

    /** Take these out of the queue; returns the ones that were waiting. */
    drop(tabIds: Iterable<string>): string[] {
      const ids = new Set(tabIds);
      return dropWhere((it) => ids.has(it.tabId)).map((it) => it.tabId);
    },

    /** `drop` for tabs leaving this window: the entries themselves, for `adopt` in the other one.
     *  Includes a tab whose shell hasn't come up yet: its pane goes with it, so it starts there. */
    release(tabIds: Iterable<string>): RestoreItem[] {
      const ids = new Set(tabIds);
      const starting = inFlight && ids.has(inFlight.item.tabId) && !terminalsStore.get(inFlight.item.tabId)
        ? [inFlight.item] : [];
      return [...starting, ...dropWhere((it) => ids.has(it.tabId))];
    },

    adopt(items: RestoreItem[]) { add(items); },

    /** The tab whose shell the queue is starting right now. */
    get startingTabId() { return inFlight?.item.tabId ?? null; },
    /** Resolves once that shell is up, or has taken too long. `among`: only if it is one of these. */
    async startingSettled(among?: Iterable<string>): Promise<void> {
      if (!inFlight || (among && !new Set(among).has(inFlight.item.tabId))) return;
      await inFlight.settled;
    },
  };
}

export const restoreQueue = createRestoreQueue();
