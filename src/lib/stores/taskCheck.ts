/** "Check it" (docs/tasks-run-order.md §6.5): what the human does with a Done row the agent
 *  asked them to look at. One implementation for the tasks panel and the phone
 *  (`POST /tasks/{id}/check`, maiLink 0.35). Both act with the human's authority, so neither
 *  is reachable over MCP. */
import { tasksStore } from './tasks.svelte';
import { workspacesStore } from './workspaces.svelte';
import { overlordStore } from './overlord.svelte';
import { agentStateStore } from './agentState.svelte';
import { autoContinueStore } from './autoContinue.svelte';
import { appendNote } from '$lib/tasks/model';
import { needsCheck } from '$lib/tasks/reviewer';
import { runOrder } from '$lib/tasks/runOrder';

export type CheckResult =
  | {
      ok: true;
      title: string;
      told?: 'delivered' | 'held' | 'queue' | 'nobody';
      /** Where Needs changes put it: first in the run order, or (a task in no workstream, and
       *  loose tasks always run last) first among the loose tasks. */
      place?: 'first' | 'first_loose';
    }
  | { ok: false; error: string };

function locate(id: string) {
  const hit = tasksStore.findAnywhere(id);
  if (!hit) return { error: 'That task no longer exists.' } as const;
  if (!needsCheck(hit.task)) return { error: 'That task is no longer waiting for your check.' } as const;
  return hit;
}

/** Looks good: the flag comes off. Nothing is typed anywhere. */
export function looksGood(id: string): CheckResult {
  const hit = locate(id);
  if ('error' in hit) return { ok: false, error: hit.error! };
  tasksStore.update(hit.workspaceId, id, { awaiting_check: false });
  return { ok: true, title: hit.task.title };
}

/** Mark several awaiting-check rows good in one commit per workspace. Nothing is typed anywhere. */
export function looksGoodMany(
  ids: readonly string[],
): { ok: true; count: number } | { ok: false; error: string } {
  const byWorkspace = new Map<string, Set<string>>();
  for (const id of ids) {
    const hit = tasksStore.findAnywhere(id);
    if (!hit || !needsCheck(hit.task)) continue;
    let set = byWorkspace.get(hit.workspaceId);
    if (!set) {
      set = new Set();
      byWorkspace.set(hit.workspaceId, set);
    }
    set.add(id);
  }
  if (byWorkspace.size === 0) {
    return { ok: false, error: 'Those tasks are no longer waiting for your check.' };
  }
  const now = new Date().toISOString();
  let count = 0;
  for (const [workspaceId, idSet] of byWorkspace) {
    tasksStore.mutate(workspaceId, (list) => {
      let changed = false;
      const next = list.map((t) => {
        if (!idSet.has(t.id) || !needsCheck(t)) return t;
        changed = true;
        count++;
        return { ...t, awaiting_check: false, updated_at: now };
      });
      return changed ? next : null;
    });
  }
  if (count === 0) {
    return { ok: false, error: 'Those tasks are no longer waiting for your check.' };
  }
  return { ok: true, count };
}

/** Needs changes: the row goes back to To-do with the human's words as a note, first in its
 *  tab's run order (first among the loose tasks for one in no workstream: those run last).
 *  With auto-continue on, the queue hands it over (at once when the agent is idle); otherwise
 *  the agent is told, the way Send to tab tells it. */
export async function sendBack(id: string, text: string): Promise<CheckResult> {
  const what = text.trim();
  if (!what) return { ok: false, error: 'Say what needs changing.' };
  await workspacesStore.whenTabMovesSettled();
  const hit = locate(id);
  if ('error' in hit) return { ok: false, error: hit.error! };
  const { workspaceId, task } = hit;
  tasksStore.update(workspaceId, id, {
    status: 'todo',
    awaiting_check: false,
    reviewer: '',
    notes: appendNote(task, `Needs changes: ${what}`, 'human'),
  });
  const tabId = task.tab_id;
  if (!tabId) return { ok: true, title: task.title, told: 'nobody' };
  // First in the run order: the top of its workstream, and that workstream first.
  const streams = tasksStore.workstreams(workspaceId);
  const order = runOrder(tasksStore.forWorkspace(workspaceId).filter((t) => t.tab_id === tabId), streams);
  const wsId = task.workstream_id && streams.some((w) => w.id === task.workstream_id) ? task.workstream_id : null;
  const place = wsId ? ('first' as const) : ('first_loose' as const);
  const where = place === 'first' ? 'at the top' : 'first among your tasks with no workstream';
  const head = order.find((t) => (t.workstream_id ?? null) === wsId && t.id !== id && t.status !== 'active');
  tasksStore.moveTasks(workspaceId, [id], wsId, head?.id ?? null, tabId);
  const firstStream = order.find((t) => t.workstream_id && streams.some((w) => w.id === t.workstream_id))?.workstream_id;
  if (wsId && firstStream && firstStream !== wsId) tasksStore.moveWorkstream(workspaceId, wsId, firstStream);

  const state = agentStateStore.getState(tabId);
  if (!state) return { ok: true, title: task.title, told: 'nobody', place };
  if (workspacesStore.autoContinueOf(tabId).on) {
    if (state.state === 'idle') await autoContinueStore.setOn(tabId, true, true);
    return { ok: true, title: task.title, told: 'queue', place };
  }
  const told = await overlordStore.tellTabOutcome(
    tabId,
    `Your human checked "${task.title}" (task id ${id}) and wants changes: ${what}\n` +
      `It's back on your maiTerm task list as To-do, ${where}. Finish what you're on first, then pick it up.`,
  );
  return { ok: true, title: task.title, told: told === 'refused' ? 'nobody' : told, place };
}
