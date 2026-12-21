/** The order tabs come back in, and what a Stop may drop. Pure; the driver is
 *  `stores/restoreQueue.svelte.ts`. */

/** `launch`: the session restore, which the human can stop. `wake`: tabs maiTerm itself put to
 *  sleep and owes back (a workspace resume, Move project), which a Stop must not lose. */
export type RestoreOrigin = 'launch' | 'wake';

export interface RestoreItem {
  tabId: string;
  origin: RestoreOrigin;
  /** Keep the tab's strip slot when it goes live, instead of active-group promotion moving it. */
  preserveOrder?: boolean;
}

/** Append what isn't already queued. A queued launch tab that is woken becomes a `wake`. */
export function enqueueItems(queue: readonly RestoreItem[], items: readonly RestoreItem[]): RestoreItem[] {
  const next = [...queue];
  const at = new Map(next.map((it, i) => [it.tabId, i]));
  for (const item of items) {
    const i = at.get(item.tabId);
    if (i === undefined) {
      at.set(item.tabId, next.length);
      next.push(item);
    } else {
      next[i] = {
        tabId: item.tabId,
        origin: next[i].origin === 'wake' ? 'wake' : item.origin,
        preserveOrder: next[i].preserveOrder || item.preserveOrder,
      };
    }
  }
  return next;
}

/** The next tab to start: one of the workspace on screen if any waits, else the oldest. */
export function pickNext(queue: readonly RestoreItem[], onScreen: ReadonlySet<string>): RestoreItem | undefined {
  return queue.find((it) => onScreen.has(it.tabId)) ?? queue[0];
}

export function splitQueue(
  queue: readonly RestoreItem[],
  drop: (item: RestoreItem) => boolean,
): { kept: RestoreItem[]; dropped: RestoreItem[] } {
  const kept: RestoreItem[] = [];
  const dropped: RestoreItem[] = [];
  for (const it of queue) (drop(it) ? dropped : kept).push(it);
  return { kept, dropped };
}
