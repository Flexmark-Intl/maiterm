import { describe, it, expect } from 'vitest';
import {
  isSuspendedForActivationGate,
  pickNextActiveTab,
  pickNextActiveTabWithHistory,
  type ActivationGateState,
} from './nextActiveTab';

interface FakeTab {
  id: string;
  tab_type?: 'terminal' | 'editor' | 'diff' | 'board';
  pty_id?: string | null;
  suspended_at?: string | null;
  service_id?: string | null;
  hive_role?: string | null;
  suspended?: boolean;
}

const idleState: ActivationGateState = {
  hasInstance: false,
  isSpawning: false,
  isActivated: false,
  canReattach: false,
  isQueued: false,
};

const mk = (id: string, opts: Partial<FakeTab> = {}): FakeTab => ({
  id,
  tab_type: 'terminal',
  pty_id: null,
  suspended_at: null,
  service_id: null,
  hive_role: null,
  suspended: false,
  ...opts,
});

const isSusp = (t: FakeTab) => !!t.suspended;

describe('isSuspendedForActivationGate', () => {
  it('treats an explicitly suspended tab (pty_id=null, suspended_at set) as suspended', () => {
    const tab = mk('s', { pty_id: null, suspended_at: '2026-12-26T16:40:00Z' });
    expect(isSuspendedForActivationGate(tab, idleState)).toBe(true);
  });

  it('treats a prior-run un-restored tab (stale pty_id, no live instance) as suspended', () => {
    const tab = mk('s', { pty_id: 'old-pty-1', suspended_at: null });
    expect(isSuspendedForActivationGate(tab, idleState)).toBe(true);
  });

  it('does not treat a brand-new tab (pty_id=null, suspended_at=null) as suspended', () => {
    const tab = mk('fresh', { pty_id: null, suspended_at: null });
    expect(isSuspendedForActivationGate(tab, idleState)).toBe(false);
  });

  it('does not treat a spawning, live, activated, reattachable, or queued tab as suspended', () => {
    const tab = mk('s', { pty_id: 'pty-1', suspended_at: '2026-12-26T16:40:00Z' });
    expect(isSuspendedForActivationGate(tab, { ...idleState, hasInstance: true })).toBe(false);
    expect(isSuspendedForActivationGate(tab, { ...idleState, isSpawning: true })).toBe(false);
    expect(isSuspendedForActivationGate(tab, { ...idleState, isActivated: true })).toBe(false);
    expect(isSuspendedForActivationGate(tab, { ...idleState, canReattach: true })).toBe(false);
    expect(isSuspendedForActivationGate(tab, { ...idleState, isQueued: true })).toBe(false);
  });

  it('never treats non-terminal tabs as suspended', () => {
    expect(
      isSuspendedForActivationGate(
        mk('ed', { tab_type: 'editor', suspended_at: '2026-12-26T16:40:00Z' }),
        idleState,
      ),
    ).toBe(false);
    expect(isSuspendedForActivationGate(undefined, idleState)).toBe(false);
  });
});

describe('pickNextActiveTab', () => {
  it('skips suspended neighbours and picks nearest live tab to the left, then right', () => {
    // [L1, S1, <closed at 2>, L2] -> remaining [L1, S1, L2], closedIndex=2 -> picks L1
    expect(
      pickNextActiveTab([mk('L1'), mk('S1', { suspended: true }), mk('L2')], 2, isSusp),
    ).toBe('L1');

    // [S1, <closed at 1>, L2] -> remaining [S1, L2], closedIndex=1 -> skips S1, picks L2
    expect(
      pickNextActiveTab([mk('S1', { suspended: true }), mk('L2')], 1, isSusp),
    ).toBe('L2');
  });

  it('falls back to adjacent suspended tab only when no live visible tab remains', () => {
    expect(
      pickNextActiveTab(
        [mk('S1', { suspended: true }), mk('S2', { suspended: true })],
        2,
        isSusp,
      ),
    ).toBe('S2');
  });

  it('never picks strip-hidden service or Hive tabs, even when they are live', () => {
    expect(
      pickNextActiveTab(
        [mk('svc', { service_id: 'dev' }), mk('S1', { suspended: true })],
        1,
        isSusp,
      ),
    ).toBe('S1');
    expect(
      pickNextActiveTab([mk('hive', { hive_role: 'worker' })], 0, isSusp),
    ).toBeNull();
  });
});

describe('pickNextActiveTabWithHistory', () => {
  const mkPeek = (historyIds: string[]) => (isValid: (id: string) => boolean) =>
    historyIds.find(isValid) ?? null;

  it('skips a recently-suspended tab in nav history and lands on an earlier live tab', () => {
    // User suspended S, went to P, closed P; nav history after P is [S, L1].
    const tabs = [mk('L1'), mk('S', { suspended: true })];
    expect(pickNextActiveTabWithHistory(tabs, 1, isSusp, mkPeek(['S', 'L1']))).toEqual({
      tabId: 'L1',
      fromHistory: true,
    });
  });

  it('prefers an unvisited live tab in the pane over a suspended tab in nav history', () => {
    const tabs = [mk('L1'), mk('S', { suspended: true })];
    expect(pickNextActiveTabWithHistory(tabs, 1, isSusp, mkPeek(['S']))).toEqual({
      tabId: 'L1',
      fromHistory: false,
    });
  });

  it('falls back to a suspended tab in nav history when no live visible tabs remain', () => {
    const tabs = [mk('S1', { suspended: true }), mk('S2', { suspended: true })];
    expect(pickNextActiveTabWithHistory(tabs, 2, isSusp, mkPeek(['S1']))).toEqual({
      tabId: 'S1',
      fromHistory: true,
    });
  });

  it('ignores strip-hidden tabs in nav history', () => {
    const tabs = [mk('svc', { service_id: 'dev' }), mk('S1', { suspended: true })];
    expect(pickNextActiveTabWithHistory(tabs, 1, isSusp, mkPeek(['svc']))).toEqual({
      tabId: 'S1',
      fromHistory: false,
    });
  });
});
