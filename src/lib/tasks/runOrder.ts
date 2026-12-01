/** The run order of a tab's tasks (docs/tasks-run-order.md).
 *
 *  The panel's list IS the order the agent works in: workstreams in their stored order (the
 *  loose group last), and inside each one the tasks in the workspace list's own order. There is
 *  no rank field — the vectors are the order, so every move here rewrites a vector.
 *
 *  Pure, so the panel, the auto-continue engine and the tests all ask the same functions and
 *  cannot disagree about which task is next. */
import type { Task, Workstream } from '$lib/tauri/types';
import { effectiveStatus } from './model';

/** Workstream keys in run order: stored order, loose (`null`) last. */
export function streamOrder(streams: Workstream[]): (string | null)[] {
  return [...streams.map((w) => w.id), null];
}

/** A tab's tasks in run order. Every status is kept, done and parked included: a finished row
 *  keeps its place, which is what lets a stop line under it still mean "here". */
export function runOrder(tabTasks: Task[], streams: Workstream[]): Task[] {
  const known = new Set(streams.map((w) => w.id));
  const out: Task[] = [];
  for (const key of streamOrder(streams)) {
    for (const t of tabTasks) {
      // A row naming a workstream that no longer exists runs with the loose ones rather than
      // vanishing from the order.
      const k = t.workstream_id && known.has(t.workstream_id) ? t.workstream_id : null;
      if (k === key) out.push(t);
    }
  }
  return out;
}

/** May the queue start this task now? Only a To-do with nothing holding it. */
export function isRunnable(t: Task, all: Task[], parked?: ReadonlySet<string>): boolean {
  return effectiveStatus(t, all, parked) === 'todo';
}

/** Why the queue walks past an in-flight row, or null when it would start it (or the row is
 *  not in flight at all). Words for the panel, so they say what the human would do about it. */
export function skipReason(t: Task, all: Task[], parked?: ReadonlySet<string>): string | null {
  const eff = effectiveStatus(t, all, parked);
  if (eff === 'review') {
    return 'Waiting for the agent’s review pass';
  }
  if (eff === 'blocked') return t.status === 'blocked' ? 'Blocked' : 'Waiting on a prerequisite';
  return null;
}

/** The next task to start, walking from the top. `stopAfter` is the task the stop line sits
 *  under: that task may still run, nothing below it may. A line whose task is not in the
 *  order (deleted, handed to another tab) is no line. */
export function nextRunnable(
  order: Task[],
  stopAfter: string | null,
  all: Task[],
  parked?: ReadonlySet<string>,
): Task | null {
  for (const t of order) {
    if (isRunnable(t, all, parked)) return t;
    if (stopAfter && t.id === stopAfter) return null;
  }
  return null;
}

/** How many tasks the queue would still start before the line (or the end). */
export function runnableBeforeStop(
  order: Task[],
  stopAfter: string | null,
  all: Task[],
  parked?: ReadonlySet<string>,
): number {
  let n = 0;
  for (const t of order) {
    if (isRunnable(t, all, parked)) n++;
    if (stopAfter && t.id === stopAfter) break;
  }
  return n;
}

/** True when the stop line sits under `taskId` or anywhere above it in the order. */
export function isAtOrPastStop(order: Task[], stopAfter: string | null, taskId: string): boolean {
  if (!stopAfter) return false;
  for (const t of order) {
    if (t.id === stopAfter) return true;
    if (t.id === taskId) return false;
  }
  return false;
}

/** A workstream has nothing left for the queue: no row in it is Active or could be started. */
export function workstreamFinished(
  order: Task[],
  wsId: string | null,
  all: Task[],
  parked?: ReadonlySet<string>,
): boolean {
  return !order.some(
    (t) => (t.workstream_id ?? null) === wsId && (t.status === 'active' || isRunnable(t, all, parked)),
  );
}

/** Move `ids`, in the order GIVEN (callers pass run order, which can differ from the vector's
 *  when the rows come from different workstreams), into workstream `toWs`, placed before
 *  `beforeId` in the WHOLE workspace list.
 *
 *  The panel shows one tab's rows, but the list it rewrites holds every tab's: only the moved
 *  rows change place. With no `beforeId` (or one that is itself being moved) the rows go after
 *  the last row this tab has in `toWs`, else after this tab's last row, else at the end. */
export function moveTasks(
  list: Task[],
  ids: string[],
  toWs: string | null,
  beforeId: string | null,
  tabId: string,
): Task[] {
  const moving = new Set(ids);
  const moved = [...moving]
    .map((id) => list.find((t) => t.id === id))
    .filter((t): t is Task => !!t)
    .map((t) => ({ ...t, workstream_id: toWs }));
  if (!moved.length) return list;
  const rest = list.filter((t) => !moving.has(t.id));
  let at = beforeId && !moving.has(beforeId) ? rest.findIndex((t) => t.id === beforeId) : -1;
  if (at < 0) {
    const lastIn = findLastIndex(rest, (t) => t.tab_id === tabId && (t.workstream_id ?? null) === toWs);
    const lastMine = findLastIndex(rest, (t) => t.tab_id === tabId);
    at = (lastIn >= 0 ? lastIn : lastMine >= 0 ? lastMine : rest.length - 1) + 1;
  }
  return [...rest.slice(0, at), ...moved, ...rest.slice(at)];
}

/** Move workstream `id` to sit before `beforeId` (null: last of the named ones). */
export function moveStream(streams: Workstream[], id: string, beforeId: string | null): Workstream[] {
  const w = streams.find((s) => s.id === id);
  if (!w || id === beforeId) return streams;
  const rest = streams.filter((s) => s.id !== id);
  const at = beforeId ? rest.findIndex((s) => s.id === beforeId) : -1;
  return at < 0 ? [...rest, w] : [...rest.slice(0, at), w, ...rest.slice(at)];
}

function findLastIndex<T>(xs: T[], pred: (x: T) => boolean): number {
  for (let i = xs.length - 1; i >= 0; i--) if (pred(xs[i])) return i;
  return -1;
}

/** Where an agent asked a task to go in its tab's run order (`updateTasks` `position`). */
export type TaskPlace = 'top' | 'bottom' | { before: string };

/** The agent's Move to top / bottom / drag: `top` is the head of the task's own workstream on
 *  its tab, under the Active row (which keeps its place, as the panel's Move to top does);
 *  `bottom` its end; `before` sits right above that task and joins its workstream, as a drop
 *  on a row does. A row on no tab has no run order and stays put. */
export function placeTask(list: Task[], id: string, place: TaskPlace): Task[] {
  const row = list.find((t) => t.id === id);
  if (!row?.tab_id) return list;
  const tab = row.tab_id;
  if (typeof place === 'object') {
    const target = list.find((t) => t.id === place.before);
    if (!target || target.id === id) return list;
    return moveTasks(list, [id], target.workstream_id ?? null, target.id, tab);
  }
  const ws = row.workstream_id ?? null;
  const head =
    place === 'top'
      ? list.find((t) => t.tab_id === tab && (t.workstream_id ?? null) === ws && t.id !== id && t.status !== 'active')
      : undefined;
  return moveTasks(list, [id], ws, head?.id ?? null, tab);
}

/** The run a stop line covers, recorded when the human draws it (docs/tasks-run-order.md §6.6):
 *  the ids at or above `stopAfter` in this tab's run order. */
export function scopeAt(order: Task[], stopAfter: string): string[] {
  const cut = order.findIndex((t) => t.id === stopAfter);
  return cut < 0 ? [] : order.slice(0, cut + 1).map((t) => t.id);
}

/** The tasks this run may start, in run order. With a recorded scope, exactly those wherever
 *  they now sit: nothing an agent adds or moves afterwards joins. A line from before scopes were
 *  recorded bounds by position, and one whose task is gone is no line. */
export function runScope(order: Task[], stopAfter: string | null, stopScope: string[]): Task[] {
  if (stopAfter && stopScope.length) {
    const ids = new Set(stopScope);
    return order.filter((t) => ids.has(t.id));
  }
  const cut = stopAfter ? order.findIndex((t) => t.id === stopAfter) : -1;
  return cut >= 0 ? order.slice(0, cut + 1) : order;
}

/** Where the stop line is drawn in `order`: under its own task, or, when that task is gone,
 *  under the last task of the run it recorded. -1: no line. */
export function lineIndex(order: Task[], stopAfter: string | null, stopScope: string[]): number {
  if (!stopAfter) return -1;
  const i = order.findIndex((t) => t.id === stopAfter);
  if (i >= 0 || !stopScope.length) return i;
  const scope = new Set(stopScope);
  return order.findLastIndex((t) => scope.has(t.id));
}

/** The recorded run after the HUMAN placed `ids` (moved, added, sent back): each of those
 *  joins the run if it now sits at or above the drawn line, and leaves it if below. Nothing
 *  else changes, so whatever an agent moved meanwhile stays out (§6.6). */
export function placeInScope(order: Task[], stopAfter: string | null, stopScope: string[], ids: string[]): string[] {
  const at = lineIndex(order, stopAfter, stopScope);
  if (at < 0 || !stopScope.length) return stopScope;
  const scope = new Set(stopScope);
  for (const id of ids) {
    const i = order.findIndex((t) => t.id === id);
    if (i < 0) continue;
    if (i <= at) scope.add(id);
    else scope.delete(id);
  }
  return order.filter((t) => scope.has(t.id)).map((t) => t.id).concat(stopScope.filter((id) => !order.some((t) => t.id === id)));
}
