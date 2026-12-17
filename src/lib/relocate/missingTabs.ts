import type { Workspace } from '$lib/tauri/types';

export interface MissingTabInfo {
  tabId: string;
  workspaceId: string;
  workspaceName: string;
  paneId: string | null;
  tabName: string;
  archived: boolean;
}

/**
 * Resolve `MissingRoot.tab_ids` against the current window's workspaces, covering both live tabs
 * in panes and archived tabs (matching Rust's `relocate::detect::find_missing_for_window`).
 * Preserves `tabIds` order, deduplicates, and drops ids that no longer exist.
 */
export function resolveMissingTabs(tabIds: readonly string[], workspaces: readonly Workspace[]): MissingTabInfo[] {
  if (tabIds.length === 0) return [];
  const byId = new Map<string, MissingTabInfo>();
  for (const ws of workspaces) {
    const workspaceName = ws.name?.trim() || 'Workspace';
    for (const pane of ws.panes) {
      for (const tab of pane.tabs) {
        if (!byId.has(tab.id)) {
          byId.set(tab.id, {
            tabId: tab.id,
            workspaceId: ws.id,
            workspaceName,
            paneId: pane.id,
            tabName: tab.name?.trim() || 'Terminal',
            archived: false,
          });
        }
      }
    }
    for (const tab of ws.archived_tabs ?? []) {
      if (!byId.has(tab.id)) {
        byId.set(tab.id, {
          tabId: tab.id,
          workspaceId: ws.id,
          workspaceName,
          paneId: null,
          tabName: tab.name?.trim() || 'Terminal',
          archived: true,
        });
      }
    }
  }
  const seen = new Set<string>();
  const out: MissingTabInfo[] = [];
  for (const id of tabIds) {
    if (seen.has(id)) continue;
    seen.add(id);
    const hit = byId.get(id);
    if (hit) out.push(hit);
  }
  return out;
}

/** Human-readable count for the Locate moved project lead sentence ("1 tab", "2 tabs and 1 service", "1 service"). */
export function formatMissingAffected(tabCount: number, serviceCount: number): string | null {
  const parts: string[] = [];
  if (tabCount > 0) parts.push(`${tabCount} tab${tabCount === 1 ? '' : 's'}`);
  if (serviceCount > 0) parts.push(`${serviceCount} service${serviceCount === 1 ? '' : 's'}`);
  return parts.length > 0 ? parts.join(' and ') : null;
}

/** Footer button label for closing/deleting all affected tabs in one click. */
export function closeAllTabsLabel(tabs: readonly MissingTabInfo[]): string {
  if (tabs.length === 1) {
    return tabs[0].archived ? 'Delete archived tab' : 'Close tab';
  }
  const allArchived = tabs.every((t) => t.archived);
  return allArchived ? `Delete all ${tabs.length} archived tabs` : `Close all ${tabs.length} tabs`;
}
