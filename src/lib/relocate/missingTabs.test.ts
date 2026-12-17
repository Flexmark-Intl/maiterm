import { describe, expect, it } from 'vitest';
import type { Tab, Workspace } from '$lib/tauri/types';
import { closeAllTabsLabel, formatMissingAffected, resolveMissingTabs } from './missingTabs';

function makeTab(id: string, name: string): Tab {
  return { id, name } as Tab;
}

function makeWorkspace(id: string, name: string, panes: { id: string; tabs: Tab[] }[], archived: Tab[] = []): Workspace {
  return {
    id,
    name,
    panes: panes.map((p) => ({ id: p.id, name: 'Pane', tabs: p.tabs, active_tab_id: p.tabs[0]?.id ?? null })),
    archived_tabs: archived,
  } as unknown as Workspace;
}

describe('resolveMissingTabs', () => {
  it('resolves live and archived tabs in tabIds order, deduping and skipping unknown ids', () => {
    const workspaces = [
      makeWorkspace('ws-1', 'maiProjects', [
        { id: 'p-1', tabs: [makeTab('t-1', 'scratchpad'), makeTab('t-2', '')] },
      ], [makeTab('t-arch', 'old run')]),
      makeWorkspace('ws-2', 'Other', [
        { id: 'p-2', tabs: [makeTab('t-3', 'worker')] },
      ]),
    ];

    expect(resolveMissingTabs(['t-arch', 'missing', 't-1', 't-1', 't-2', 't-3'], workspaces)).toEqual([
      { tabId: 't-arch', workspaceId: 'ws-1', workspaceName: 'maiProjects', paneId: null, tabName: 'old run', archived: true },
      { tabId: 't-1', workspaceId: 'ws-1', workspaceName: 'maiProjects', paneId: 'p-1', tabName: 'scratchpad', archived: false },
      { tabId: 't-2', workspaceId: 'ws-1', workspaceName: 'maiProjects', paneId: 'p-1', tabName: 'Terminal', archived: false },
      { tabId: 't-3', workspaceId: 'ws-2', workspaceName: 'Other', paneId: 'p-2', tabName: 'worker', archived: false },
    ]);
  });

  it('returns empty for empty tabIds', () => {
    expect(resolveMissingTabs([], [])).toEqual([]);
  });
});

describe('formatMissingAffected', () => {
  it('formats tabs only, services only, both, and neither cleanly', () => {
    expect(formatMissingAffected(1, 0)).toBe('1 tab');
    expect(formatMissingAffected(3, 0)).toBe('3 tabs');
    expect(formatMissingAffected(0, 1)).toBe('1 service');
    expect(formatMissingAffected(0, 2)).toBe('2 services');
    expect(formatMissingAffected(1, 1)).toBe('1 tab and 1 service');
    expect(formatMissingAffected(2, 3)).toBe('2 tabs and 3 services');
    expect(formatMissingAffected(0, 0)).toBeNull();
  });
});

describe('closeAllTabsLabel', () => {
  it('chooses singular/plural and live/archived wording', () => {
    const live = { tabId: '1', workspaceId: 'w', workspaceName: 'W', paneId: 'p', tabName: 'A', archived: false };
    const arch = { tabId: '2', workspaceId: 'w', workspaceName: 'W', paneId: null, tabName: 'B', archived: true };
    expect(closeAllTabsLabel([live])).toBe('Close tab');
    expect(closeAllTabsLabel([arch])).toBe('Delete archived tab');
    expect(closeAllTabsLabel([live, live])).toBe('Close all 2 tabs');
    expect(closeAllTabsLabel([live, arch])).toBe('Close all 2 tabs');
    expect(closeAllTabsLabel([arch, arch])).toBe('Delete all 2 archived tabs');
  });
});
