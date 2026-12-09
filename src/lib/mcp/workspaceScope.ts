/** Pure helpers for Preferences → MCP servers → Workspaces picker.
 *
 *  Keeps window grouping, filtering, duplicate-name disambiguation, chip metadata, and
 *  set-toggle math separate from Svelte markup so it is easy to test directly. */

import type { MoveTargetWindow } from '$lib/tauri/types';

export interface WorkspaceOption {
  id: string;
  name: string;
  hive: boolean;
  windowId: string;
  windowLabel: string;
}

export interface WindowWorkspaceGroup {
  windowId: string;
  windowLabel: string;
  workspaces: WorkspaceOption[];
}

export interface SelectedWorkspaceChip {
  id: string;
  label: string;
  missing: boolean;
  hive: boolean;
}

/** What a window is called in headers and duplicate-name badges: its explicit name, else
 *  `Window N — <active>` (matching `windowMove.ts`) so two unnamed windows on same-named
 *  workspaces stay distinct. */
export function windowDisplayName(w: MoveTargetWindow, index = 0): string {
  const named = w.name?.trim();
  if (named) return named;
  const active = w.active_workspace_name?.trim();
  return active ? `Window ${index + 1} — ${active}` : `Window ${index + 1}`;
}

/** Count how many times each workspace name appears across all windows, so chips and summaries
 *  can disambiguate duplicate names (e.g. two windows each having a "Default" workspace). */
function workspaceNameCounts(windows: MoveTargetWindow[]): Map<string, number> {
  const counts = new Map<string, number>();
  for (const w of windows) {
    for (const ws of w.workspaces) {
      const key = ws.name.trim().toLowerCase();
      counts.set(key, (counts.get(key) ?? 0) + 1);
    }
  }
  return counts;
}

function indexWorkspaces(windows: MoveTargetWindow[]): Map<string, WorkspaceOption> {
  const map = new Map<string, WorkspaceOption>();
  for (let i = 0; i < windows.length; i++) {
    const w = windows[i];
    const windowLabel = windowDisplayName(w, i);
    for (const ws of w.workspaces) {
      map.set(ws.id, {
        id: ws.id,
        name: ws.name,
        hive: ws.hive,
        windowId: w.id,
        windowLabel,
      });
    }
  }
  return map;
}

function displayLabel(opt: WorkspaceOption, nameCounts: Map<string, number>, multiWindow: boolean): string {
  if (multiWindow && (nameCounts.get(opt.name.trim().toLowerCase()) ?? 0) > 1) {
    return `${opt.name} (${opt.windowLabel})`;
  }
  return opt.name;
}

/** Group workspaces by window and filter by `query`.
 *
 *  Matches workspace names always; when multiple windows are shown (`windows.length > 1`),
 *  also matches a window's explicit `name` (never its fallback `active_workspace_name`, so
 *  searching for the active workspace never leaks every sibling in an unnamed window). */
export function groupWorkspacesByWindow(windows: MoveTargetWindow[], query: string): WindowWorkspaceGroup[] {
  const q = query.trim().toLowerCase();
  const multiWindow = windows.length > 1;
  const groups: WindowWorkspaceGroup[] = [];
  for (let i = 0; i < windows.length; i++) {
    const w = windows[i];
    const windowLabel = windowDisplayName(w, i);
    const explicitWindowName = w.name?.trim().toLowerCase() ?? '';
    const windowMatches = multiWindow && q.length > 0 && explicitWindowName.length > 0 && explicitWindowName.includes(q);
    const items: WorkspaceOption[] = [];
    for (const ws of w.workspaces) {
      if (q.length === 0 || windowMatches || ws.name.toLowerCase().includes(q)) {
        items.push({
          id: ws.id,
          name: ws.name,
          hive: ws.hive,
          windowId: w.id,
          windowLabel,
        });
      }
    }
    if (items.length > 0) {
      groups.push({ windowId: w.id, windowLabel, workspaces: items });
    }
  }
  return groups;
}

/** Ordered chips for the currently selected workspace IDs, including removed/missing ones so the
 *  human can clear stale entries directly from the picker. */
export function selectedWorkspaceChips(selectedIds: string[], windows: MoveTargetWindow[]): SelectedWorkspaceChip[] {
  if (selectedIds.length === 0) return [];
  const byId = indexWorkspaces(windows);
  const nameCounts = workspaceNameCounts(windows);
  const multiWindow = windows.length > 1;
  const seen = new Set<string>();
  const chips: SelectedWorkspaceChip[] = [];
  for (const id of selectedIds) {
    if (seen.has(id)) continue;
    seen.add(id);
    const opt = byId.get(id);
    if (opt) {
      chips.push({ id, label: displayLabel(opt, nameCounts, multiWindow), missing: false, hive: opt.hive });
    } else {
      chips.push({ id, label: 'Removed workspace', missing: true, hive: false });
    }
  }
  return chips;
}

/** Compact summary for a collapsed server card (`short`) plus the complete comma-separated list
 *  (`full`) for hover tooltips. */
export function summarizeScope(
  selectedIds: string[],
  windows: MoveTargetWindow[],
  maxShown = 3,
): { short: string; full: string } {
  if (selectedIds.length === 0) {
    return { short: 'Every workspace', full: 'Every workspace' };
  }
  const chips = selectedWorkspaceChips(selectedIds, windows);
  const names = chips.map((c) => (c.missing ? 'a removed workspace' : c.label));
  const full = names.join(', ');
  if (names.length <= maxShown) {
    return { short: full, full };
  }
  return {
    short: `${names.slice(0, maxShown).join(', ')} +${names.length - maxShown} more`,
    full,
  };
}

/** Toggle one workspace ID in `selectedIds` without mutating the input array. */
export function toggleWorkspaceId(selectedIds: string[], wsId: string): string[] {
  return selectedIds.includes(wsId) ? selectedIds.filter((id) => id !== wsId) : [...selectedIds, wsId];
}

/** Select every ID in `groupWsIds` if any is unselected, or remove all of them if every one is
 *  already selected. Preserves selection of workspaces outside `groupWsIds`. */
export function toggleWorkspaceGroup(selectedIds: string[], groupWsIds: string[]): string[] {
  if (groupWsIds.length === 0) return selectedIds;
  const selected = new Set(selectedIds);
  const allSelected = groupWsIds.every((id) => selected.has(id));
  if (allSelected) {
    const drop = new Set(groupWsIds);
    return selectedIds.filter((id) => !drop.has(id));
  }
  const next = [...selectedIds];
  for (const id of groupWsIds) {
    if (!selected.has(id)) {
      selected.add(id);
      next.push(id);
    }
  }
  return next;
}
