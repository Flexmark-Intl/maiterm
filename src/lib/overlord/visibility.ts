import type { Tab, Workspace } from '$lib/tauri/types';

const userTerminal = (tab: Tab) => (tab.tab_type ?? 'terminal') === 'terminal' && !tab.service_id;

/** Display membership comes from the current window tree, never cached telemetry.
 * Archived tabs are outside panes and removed workspaces outside this tree.
 * A stopped agent with no PTY still belongs on the board until suspended. */
export function overlordVisibility(tree: Workspace[], mounted: (tabId: string) => boolean) {
  const owners = new Map<string, Workspace>();
  const workspaceIds = new Set<string>();
  const workspaces: Workspace[] = [];
  for (const ws of tree) {
    if (ws.suspended) continue;
    const panes = ws.panes.map((pane) => ({
      ...pane,
      // A cancelled restore or workspace suspension leaves stale PTY ids.
      // Match tabPtyState without looking up each tab in the tree again.
      tabs: pane.tabs.filter((tab) => !tab.suspended_at && !tab.archived_at &&
        ((tab.tab_type ?? 'terminal') !== 'terminal' || !tab.pty_id || mounted(tab.id))),
    }));
    // Parking tabs individually does not set the workspace flag.
    // An editor or background service does not keep a parked project awake.
    if (ws.panes.some((p) => p.tabs.some(userTerminal)) && !panes.some((p) => p.tabs.some(userTerminal))) continue;
    if (!panes.some((p) => p.tabs.length) && ws.archived_tabs?.length) continue;
    workspaceIds.add(ws.id);
    for (const pane of panes) for (const tab of pane.tabs) owners.set(tab.id, ws);
    workspaces.push({ ...ws, panes });
  }

  // A tab can move without changing id. Its current parent takes precedence
  // over the project recorded on a historical alert or ledger entry.
  function includes(tabId?: string | null, workspaceId?: string | null) {
    return tabId ? owners.has(tabId) : !workspaceId || workspaceIds.has(workspaceId);
  }
  // Rule changes belong to the window. When the proposer permanently closes,
  // keep the human's decision reachable in Loom. Parked sources can return.
  function canShowBatch(id: string) {
    return owners.has(id) || !tree.some((w) =>
      w.panes.some((p) => p.tabs.some((t) => t.id === id)) ||
      w.archived_tabs?.some((t) => t.id === id));
  }
  return { workspaces, includes, canShowBatch, owner: (id: string) => owners.get(id) };
}

/** Preserve per-tab contributions so the last scan can follow suspension and
 * resume without polling transcripts or adopting more tasks. */
export interface ScanRow {
  tabId: string;
  fromStore?: boolean;
  tracked?: 'finished' | 'mirrored';
  adopted?: boolean;
  silent?: boolean;
  request?: 'sent' | 'skipped';
}

export function visibleScan(scan: { at: number; rows: ScanRow[] }, includes: (id: string) => boolean) {
  const rows = scan.rows.filter((row) => includes(row.tabId));
  return {
    at: scan.at,
    tabsSeen: rows.length,
    mirrored: rows.filter((r) => r.tracked === 'mirrored').length,
    finished: rows.filter((r) => r.tracked === 'finished').length,
    fromStore: rows.filter((r) => r.fromStore).length,
    adopted: rows.filter((r) => r.adopted).length,
    silent: rows.filter((r) => r.silent && !r.request).map((r) => r.tabId),
    asked: rows.some((r) => r.request) ? rows.filter((r) => r.request === 'sent').length : undefined,
  };
}
