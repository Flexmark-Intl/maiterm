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

  it('derives window display names from explicit name, active workspace, or fallback', () => {
    expect(windowDisplayName(win('1', 'Work', []))).toBe('Work');
    expect(windowDisplayName(win('2', '   ', [], 'maiBlog'))).toBe('maiBlog');
    expect(windowDisplayName(win('3', null, [], null))).toBe('Window');
  });

  it('groups by window and filters by workspace name or window name', () => {
    const all = groupWorkspacesByWindow(sampleWindows, '');
    expect(all.map((g) => g.windowLabel)).toEqual(['Main', 'Docs']);
    expect(all[0].workspaces.map((w) => w.id)).toEqual(['ws-a', 'ws-b', 'ws-c']);

    const byWs = groupWorkspacesByWindow(sampleWindows, 'hive');
    expect(byWs).toHaveLength(1);
    expect(byWs[0].workspaces.map((w) => w.id)).toEqual(['ws-c']);

    // Matching the window name keeps all of that window's workspaces visible.
    const byWin = groupWorkspacesByWindow(sampleWindows, 'main');
    expect(byWin).toHaveLength(1);
    expect(byWin[0].workspaces.map((w) => w.id)).toEqual(['ws-a', 'ws-b', 'ws-c']);

    expect(groupWorkspacesByWindow(sampleWindows, 'nonexistent')).toEqual([]);
  });

  it('builds selected chips, disambiguating duplicate names across windows and surfacing removed ids', () => {
    const chips = selectedWorkspaceChips(['ws-a', 'ws-b', 'ws-d', 'ws-gone', 'ws-a'], sampleWindows);
    expect(chips).toEqual([
      { id: 'ws-a', label: 'maiTerm', missing: false, hive: false },
      { id: 'ws-b', label: 'Default (Main)', missing: false, hive: false },
      { id: 'ws-d', label: 'Default (Docs)', missing: false, hive: false },
      { id: 'ws-gone', label: 'Removed workspace', missing: true, hive: false },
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
