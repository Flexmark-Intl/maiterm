import { describe, expect, it } from 'vitest';
import type { Tab, Workspace } from '$lib/tauri/types';
import { overlordVisibility, visibleScan } from './visibility';

const tab = (id: string) => ({ id, tab_type: 'terminal', pty_id: id } as Tab);
const project = (id: string, ...tabs: Tab[]) =>
  ({ id, panes: [{ tabs }], archived_tabs: [] } as unknown as Workspace);

describe('Overlord visibility', () => {
  it('removes a tab, its stale signals and assigned tasks without losing its neighbours or unassigned work', () => {
    const a = tab('a'), b = tab('b');
    const ws = project('project', a, b);
    const tasks = [null, 'a', 'b', 'gone'];
    const view = () => overlordVisibility([ws], () => true);
    const board = () => tasks.filter((id) => view().includes(id, ws.id));
    expect(board()).toEqual([null, 'a', 'b']);
    a.suspended_at = '2026-12-12';
    expect(board()).toEqual([null, 'b']);
    expect(view().workspaces[0].panes[0].tabs).toEqual([b]);
    expect(ws.panes[0].tabs).toEqual([a, b]);
    a.suspended_at = null;
    expect(board()).toEqual([null, 'a', 'b']);
    a.archived_at = '2026-12-12';
    expect(board()).toEqual([null, 'b']);
    ws.archived_tabs.push(ws.panes[0].tabs.shift()!);
    expect(board()).toEqual([null, 'b']);
    a.archived_at = null;
    ws.panes[0].tabs.push(ws.archived_tabs.pop()!);
    expect(board()).toEqual([null, 'a', 'b']);
  });

  it('excludes the whole suspended or removed workspace even with mounted children, including after reload', () => {
    const ws = project('one', tab('running'));
    const other = project('two', tab('other'));
    const projects = [ws, other];
    const reload = () => overlordVisibility(JSON.parse(JSON.stringify(projects)), () => true);
    ws.suspended = true;
    expect(reload().includes('running')).toBe(false);
    expect(reload().includes('', 'one')).toBe(false);
    expect(reload().includes('', '')).toBe(true);
    expect(reload().includes('other')).toBe(true);
    ws.suspended = false;
    expect(reload().includes('running')).toBe(true);
    projects.shift();
    expect(reload().includes('running')).toBe(false);
    projects.push(ws);
    expect(reload().includes('running')).toBe(true);
  });

  it('handles cancelled restore, individually parked projects and stopped agents', () => {
    const a = tab('a');
    const ws = project('project', a, { ...tab('service'), service_id: 'server' }, { ...tab('editor'), tab_type: 'editor' });
    expect(overlordVisibility([ws], () => false).workspaces).toEqual([]);
    expect(overlordVisibility([ws], () => true).includes('a')).toBe(true);
    a.pty_id = null;
    a.suspended_at = '2026-12-12';
    expect(overlordVisibility([structuredClone(ws)], () => false).workspaces).toEqual([]);
    a.suspended_at = null;
    expect(overlordVisibility([ws], () => false).includes('a')).toBe(true);
  });

  it('uses the current workspace for moved alerts and keeps closed rule requests decidable', () => {
    const moved = tab('moved');
    const ws = project('new', moved);
    const view = () => overlordVisibility([ws], () => true);
    expect(view().includes('moved', 'old')).toBe(true);
    expect(view().owner('moved')?.id).toBe('new');
    ws.suspended = true;
    expect(view().canShowBatch('moved')).toBe(false);
    ws.archived_tabs.push(ws.panes[0].tabs.pop()!);
    expect(view().canShowBatch('moved')).toBe(false);
    ws.archived_tabs.pop();
    expect(view().canShowBatch('moved')).toBe(true);
  });

  it('keeps an unasked tab eligible when a different tab was asked during suspension', () => {
    const scan = { at: 10, rows: [
      { tabId: 'a', silent: true },
      { tabId: 'b', silent: true, request: 'sent' as const },
    ] };
    expect(visibleScan(scan, (id) => id === 'b')).toMatchObject({ silent: [], asked: 1 });
    expect(visibleScan(scan, (id) => id === 'a')).toMatchObject({ silent: ['a'], asked: undefined });
    expect(visibleScan(scan, () => true)).toMatchObject({ silent: ['a'], asked: 1 });
  });

  it('recomputes every scan counter and the ask list from visible contributors', () => {
    const ws = project('project', tab('a'), tab('b'));
    const scan = { at: 10, rows: [
      { tabId: 'a', tracked: 'mirrored' as const, fromStore: true },
      { tabId: 'b', adopted: true, silent: true },
      { tabId: 'missing', tracked: 'finished' as const },
    ] };
    const view = () => overlordVisibility([ws], () => true);
    const summary = () => visibleScan(scan, view().includes);
    const both = summary();
    expect(both).toMatchObject({ tabsSeen: 2, mirrored: 1, finished: 0, fromStore: 1, adopted: 1, silent: ['b'] });
    ws.panes[0].tabs[1].suspended_at = '2026-12-12';
    expect(summary()).toMatchObject({ tabsSeen: 1, adopted: 0, silent: [] });
    expect(summary().asked).toBeUndefined();
    ws.suspended = true;
    expect(summary()).toMatchObject({ tabsSeen: 0, mirrored: 0, finished: 0, fromStore: 0, adopted: 0, silent: [] });
    ws.suspended = false;
    ws.panes[0].tabs[1].suspended_at = null;
    expect(summary()).toEqual(both);
  });
});
