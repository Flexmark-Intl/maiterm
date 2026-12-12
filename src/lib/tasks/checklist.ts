import type { OverlordTodoItem } from '$lib/tauri/commands';
import type { Task } from '$lib/tauri/types';
import { findImportedDuplicate, isInFlight, isRetired, makeTask, normalizeTitle, statusFromAgent } from './model';

/** Runtime checklists have no stable step IDs or workstreams. Match normalized
 * titles across groups and return null when the poll needs no board write. */
export function reconcileChecklist(
  list: Task[],
  tabId: string,
  todos: OverlordTodoItem[],
  stamp: string,
): Task[] | null {
  const next = [...list];
  const present = new Set<string>();
  let changed = false;
  for (const item of todos) {
    if (!item?.content) continue;
    const key = normalizeTitle(item.content);
    if (present.has(key)) continue;
    present.add(key);
    const status = statusFromAgent(item.status, item.blocked);
    const row = findImportedDuplicate(next, item.content, tabId);
    if (!row) {
      next.push(makeTask({ title: item.content, status, tab_id: tabId, origin: 'imported' }, stamp));
      changed = true;
      continue;
    }
    // A human or createTasks may have taken over. Never overwrite their work
    // or reopen a closed row on a stale snapshot.
    if (row.origin !== 'imported' || isRetired(row.status)) continue;
    // Reclaim unassigned imports after the old tab closed, keeping their IDs and groups.
    if (!row.tab_id || row.status !== status) {
      next[next.indexOf(row)] = { ...row, tab_id: tabId, status, updated_at: stamp };
      changed = true;
    }
  }
  // A removed step or explicit clear finishes only live imports from this tab.
  for (const [i, row] of next.entries()) {
    if (row.origin === 'imported' && row.tab_id === tabId && isInFlight(row)
      && !present.has(row.normalized_title || normalizeTitle(row.title))) {
      next[i] = { ...row, status: 'done', updated_at: stamp };
      changed = true;
    }
  }
  return changed ? next : null;
}
