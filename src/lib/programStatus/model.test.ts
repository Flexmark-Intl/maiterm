import { describe, expect, it } from 'vitest';
import {
  buildProgramNotification,
  combineWorkspaceTabState,
  combineWorkspaceWorkState,
  mergeFooterBreakdown,
  programStatusTooltip,
  type ProgramTabStatus,
} from './model';

function mk(overrides: Partial<ProgramTabStatus> = {}): ProgramTabStatus {
  return {
    ptyId: 'pty-1',
    state: 'working',
    activeCount: 1,
    updatedAt: 1_700_000_000_000,
    read: false,
    ...overrides,
  };
}

describe('programStatus model', () => {
  it('formats tooltips with app, progress, message, and concurrent job count', () => {
    expect(programStatusTooltip(mk({ state: 'working', app: 'cargo', progress: 42, msg: 'Compiling' })))
      .toBe('cargo: Working (42%) — Compiling');
    expect(programStatusTooltip(mk({ state: 'blocked', kind: 'permission', app: 'terraform', msg: 'Apply?', activeCount: 3 })))
      .toBe('terraform: Needs approval — Apply? (+2 more)');
    expect(programStatusTooltip(mk({ state: 'done', read: true })))
      .toBe('Program: Finished (seen)');
  });

  it('builds notifications for blocked, error, and done, and stays silent for working/idle', () => {
    expect(buildProgramNotification(mk({ state: 'working' }), 'dev')).toBeNull();
    expect(buildProgramNotification(mk({ state: 'idle' }), 'dev')).toBeNull();

    const blocked = buildProgramNotification(
      mk({ state: 'blocked', kind: 'auth', app: 'gh', msg: 'Paste device code' }),
      'shell',
    );
    expect(blocked).toEqual({
      title: 'gh needs sign-in',
      body: 'Paste device code',
      type: 'info',
      onlyWhenHidden: true,
    });

    const failed = buildProgramNotification(mk({ state: 'error', app: 'pytest' }), 'tests');
    expect(failed?.title).toBe('pytest failed');
    expect(failed?.type).toBe('error');

    const done = buildProgramNotification(mk({ state: 'done', app: 'deploy', title: 'v3.21' }), 'ops');
    expect(done?.title).toBe('deploy finished');
    expect(done?.body).toBe('v3.21');
    expect(done?.type).toBe('success');
  });

  it('rolls up workspace alert/question and working/finished states with proper precedence', () => {
    expect(combineWorkspaceTabState(null, [mk({ state: 'blocked', kind: 'question' })])).toBe('question');
    expect(combineWorkspaceTabState('question', [mk({ state: 'blocked', kind: 'permission' })])).toBe('alert');
    expect(combineWorkspaceTabState(null, [mk({ state: 'error', read: false })])).toBe('alert');
    expect(combineWorkspaceTabState(null, [mk({ state: 'error', read: true })])).toBeNull();

    expect(combineWorkspaceWorkState(null, [mk({ state: 'working' })])).toBe('active');
    expect(combineWorkspaceWorkState('idle-read', [mk({ state: 'done', read: false })])).toBe('idle-unread');
    expect(combineWorkspaceWorkState('active', [mk({ state: 'blocked' })])).toBe('permission');
    expect(combineWorkspaceWorkState(null, [mk({ state: 'done', read: true })])).toBe('idle-read');
  });

  it('merges footer breakdown without duplicating agent-owned tabs', () => {
    const merged = mergeFooterBreakdown(
      { permission: ['agent-1'], active: ['agent-2'], idleUnread: [], idleRead: [] },
      [
        { tabId: 'agent-2', status: mk({ state: 'blocked' }) }, // agent owns this tab; skipped
        { tabId: 'prog-1', status: mk({ state: 'blocked', kind: 'permission' }) },
        { tabId: 'prog-2', status: mk({ state: 'working' }) },
        { tabId: 'prog-3', status: mk({ state: 'done', read: false }) },
        { tabId: 'prog-4', status: mk({ state: 'error', read: true }) },
      ],
    );
    expect(merged.permission).toEqual(['agent-1', 'prog-1']);
    expect(merged.active).toEqual(['agent-2', 'prog-2']);
    expect(merged.idleUnread).toEqual(['prog-3']);
    expect(merged.idleRead).toEqual(['prog-4']);
    expect(merged.programWaitingCount).toBe(1);
    expect(merged.programWorkingCount).toBe(1);
    expect(merged.programFinishedCount).toBe(1);
    expect(merged.programIdleReadCount).toBe(1);
  });
});
