import { describe, expect, it } from 'vitest';
import type { MoveTargetWindow } from '$lib/tauri/types';
import {
  groupWorkspacesByWindow,
  selectedWorkspaceChips,
  summarizeScope,
  toggleWorkspaceGroup,
  toggleWorkspaceId,
  windowDisplayName,
} from './workspaceScope';

function win(
  id: string,
  name: string | null,
  workspaces: { id: string; name: string; hive?: boolean }[],
  activeWorkspaceName: string | null = null,
): MoveTargetWindow {
  return {
    id,
    label: id,
    name,
    active_workspace_name: activeWorkspaceName,
    is_current: false,
    workspaces: workspaces.map((w) => ({
      id: w.id,
      name: w.name,
      bridge_all: false,
      mesh_links: [],
      hive: w.hive ?? false,
    })),
  };
}

describe('mcp/workspaceScope', () => {
  const sampleWindows: MoveTargetWindow[] = [
    win('w1', 'Main', [
      { id: 'ws-a', name: 'maiTerm' },
      { id: 'ws-b', name: 'Default' },
      { id: 'ws-c', name: 'Gallery Hive', hive: true },
    ]),
    win('w2', null, [
      { id: 'ws-d', name: 'Default' },
      { id: 'ws-e', name: 'Docs' },
    ], 'Docs'),
  ];

  it('derives window display names from explicit name, active workspace with ordinal, or fallback', () => {
    expect(windowDisplayName(win('1', 'Work', []), 0)).toBe('Work');
    expect(windowDisplayName(win('2', '   ', [], 'maiBlog'), 1)).toBe('Window 2 — maiBlog');
    expect(windowDisplayName(win('3', null, [], null), 2)).toBe('Window 3');
  });

  it('groups by window and filters by workspace name (plus explicit window name only when multi-window)', () => {
    const all = groupWorkspacesByWindow(sampleWindows, '');
    expect(all.map((g) => g.windowLabel)).toEqual(['Main', 'Window 2 — Docs']);
    expect(all[0].workspaces.map((w) => w.id)).toEqual(['ws-a', 'ws-b', 'ws-c']);

    const byWs = groupWorkspacesByWindow(sampleWindows, 'hive');
    expect(byWs).toHaveLength(1);
    expect(byWs[0].workspaces.map((w) => w.id)).toEqual(['ws-c']);

    // Multi-window: matching an explicit window name keeps all of that window's workspaces visible.
    const byWin = groupWorkspacesByWindow(sampleWindows, 'main');
    expect(byWin).toHaveLength(1);
    expect(byWin[0].workspaces.map((w) => w.id)).toEqual(['ws-a', 'ws-b', 'ws-c']);

    // Multi-window unnamed window: searching its active workspace does NOT leak siblings.
    const byActiveWs = groupWorkspacesByWindow(sampleWindows, 'docs');
    expect(byActiveWs).toHaveLength(1);
    expect(byActiveWs[0].workspaces.map((w) => w.id)).toEqual(['ws-e']);

    // Single-window: searching the hidden window name or active workspace still filters strictly by workspace name.
    const singleNamed = [win('w1', 'maiTerm', [
      { id: 'ws-a', name: 'maiTerm' },
      { id: 'ws-b', name: 'Other' },
    ], 'maiTerm')];
    const singleFiltered = groupWorkspacesByWindow(singleNamed, 'maiterm');
    expect(singleFiltered).toHaveLength(1);
    expect(singleFiltered[0].workspaces.map((w) => w.id)).toEqual(['ws-a']);

    expect(groupWorkspacesByWindow(sampleWindows, 'nonexistent')).toEqual([]);
  });

  it('builds selected chips, disambiguating duplicate names even across two unnamed windows on the same active workspace', () => {
    const chips = selectedWorkspaceChips(['ws-a', 'ws-b', 'ws-d', 'ws-gone', 'ws-a'], sampleWindows);
    expect(chips).toEqual([
      { id: 'ws-a', label: 'maiTerm', missing: false, hive: false },
      { id: 'ws-b', label: 'Default (Main)', missing: false, hive: false },
      { id: 'ws-d', label: 'Default (Window 2 — Docs)', missing: false, hive: false },
      { id: 'ws-gone', label: 'Removed workspace', missing: true, hive: false },
    ]);

    const twoUnnamed = [
      win('u1', null, [{ id: 'a', name: 'Default' }], 'Default'),
      win('u2', null, [{ id: 'b', name: 'Default' }], 'Default'),
    ];
    expect(selectedWorkspaceChips(['a', 'b'], twoUnnamed).map((c) => c.label)).toEqual([
      'Default (Window 1 — Default)',
      'Default (Window 2 — Default)',
    ]);
  });

  it('summarizes scope cleanly for empty, short, and long selections', () => {
    expect(summarizeScope([], sampleWindows)).toEqual({
      short: 'Every workspace',
      full: 'Every workspace',
    });

    expect(summarizeScope(['ws-a', 'ws-e'], sampleWindows)).toEqual({
      short: 'maiTerm, Docs',
      full: 'maiTerm, Docs',
    });

    expect(summarizeScope(['ws-a', 'ws-b', 'ws-c', 'ws-e', 'ws-gone'], sampleWindows, 3)).toEqual({
      short: 'maiTerm, Default (Main), Gallery Hive +2 more',
      full: 'maiTerm, Default (Main), Gallery Hive, Docs, a removed workspace',
    });
  });

  it('toggles single workspaces and whole window groups without clobbering other selections', () => {
    expect(toggleWorkspaceId(['ws-a'], 'ws-b')).toEqual(['ws-a', 'ws-b']);
    expect(toggleWorkspaceId(['ws-a', 'ws-b'], 'ws-a')).toEqual(['ws-b']);

    // Partial selection in group -> selects the remaining items in that group.
    expect(toggleWorkspaceGroup(['ws-e', 'ws-a'], ['ws-a', 'ws-b', 'ws-c'])).toEqual([
      'ws-e',
      'ws-a',
      'ws-b',
      'ws-c',
    ]);

    // All items in group selected -> clears only that group, keeping outside selections.
    expect(toggleWorkspaceGroup(['ws-e', 'ws-a', 'ws-b', 'ws-c'], ['ws-a', 'ws-b', 'ws-c'])).toEqual([
      'ws-e',
    ]);
  });
});
