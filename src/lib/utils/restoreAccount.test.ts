import { beforeEach, describe, expect, it, vi } from 'vitest';
import { pendingRestoreMove, restoreDecision, restoreSshCommand, waitForRestoreMoves } from './restoreAccount';
import { acknowledgeDeferredMove, clearMoveNotice, remoteAccountExport } from './remoteAccountToken';
import { listKeychainMoves, moveKeychainItem, prepareRemoteAccountToken, type RemoteTokenPrep } from '$lib/tauri/commands';
import { canNotifyTab, dispatch } from '$lib/stores/notificationDispatch';

vi.mock('@tauri-apps/plugin-log', () => ({ error: vi.fn(), info: vi.fn() }));
vi.mock('$lib/tauri/commands', () => ({
  cleanSshCommand: (cmd: string) => cmd.replace(/^ssh /, ''),
  listKeychainMoves: vi.fn(),
  moveKeychainItem: vi.fn(),
  prepareRemoteAccountToken: vi.fn(),
}));
vi.mock('$lib/stores/notificationDispatch', () => ({ canNotifyTab: vi.fn(), dispatch: vi.fn() }));

function pending(id: string): RemoteTokenPrep {
  return {
    status: 'move_required', move_id: id, account_label: 'Work', host: 'test',
    export: null, handle: null, detail: 'Move the setup token',
  };
}

describe('SSH account recovery on upgrade', () => {
  beforeEach(() => {
    vi.resetAllMocks();
    vi.mocked(canNotifyTab).mockReturnValue(true);
  });

  it('a late move response cannot resolve the next account after a broadcast', async () => {
    const item = { kind: 'setup', id: 'first', label: 'Work' } as const;
    let finish!: () => void;
    vi.mocked(moveKeychainItem).mockReturnValueOnce(new Promise<void>(resolve => { finish = resolve; }));
    const next = vi.fn();
    let decision = restoreDecision(item, vi.fn());
    const response = decision.move();
    decision.resume();
    decision = restoreDecision({ ...item, id: 'second' }, next);
    finish();
    await response;
    expect(next).not.toHaveBeenCalled();
    vi.mocked(moveKeychainItem).mockRejectedValueOnce(new Error('denied'));
    await expect(decision.move()).rejects.toThrow('denied');
    expect(next).not.toHaveBeenCalled();
    decision.resume();
    expect(next).toHaveBeenCalledOnce();
  });

  it('checks the new account after a switch and honors only resolved accounts', async () => {
    const first = { kind: 'setup', id: 'one', label: 'One' } as const;
    const second = { ...first, id: 'two', label: 'Two' };
    vi.mocked(listKeychainMoves).mockResolvedValueOnce([first]).mockResolvedValue([second]);
    const ask = vi.fn(async () => {});
    await waitForRestoreMoves(() => ['test'], new Set(), ask);
    expect(ask.mock.calls).toEqual([[first], [second]]);
    ask.mockClear();
    await waitForRestoreMoves(() => ['test'], new Set(['two']), ask);
    expect(ask).not.toHaveBeenCalled();
  });

  it('checks only distinct launch targets and skips local restores', async () => {
    const tab = { auto_resume_enabled: true, auto_resume_cwd: null,
      auto_resume_ssh_command: 'new', restore_ssh_command: 'ssh old' };
    expect(restoreSshCommand(tab)).toBe('new');
    expect(restoreSshCommand({ ...tab, auto_resume_enabled: false })).toBe('old');
    expect(restoreSshCommand({ ...tab, auto_resume_cwd: '/tmp', auto_resume_ssh_command: null })).toBeNull();
    expect(restoreSshCommand({ ...tab, hive_role: 'worker' })).toBeNull();
    expect(await pendingRestoreMove([null, undefined])).toBeNull();
    expect(listKeychainMoves).not.toHaveBeenCalled();
    const item = { kind: 'setup', id: 'pending', label: 'Work' } as const;
    vi.mocked(listKeychainMoves).mockResolvedValue([item]);
    expect(await pendingRestoreMove(['a', 'a', 'b'])).toEqual(item);
    expect(listKeychainMoves).toHaveBeenCalledWith(true, ['a', 'b']);
  });

  it('reports one notice per account across concurrent and later handoffs, even with identical labels', async () => {
    vi.mocked(prepareRemoteAccountToken).mockResolvedValue(pending('one'));
    vi.mocked(canNotifyTab).mockReturnValueOnce(false);
    expect(await remoteAccountExport('muted', 'test')).toBeNull();
    expect(dispatch).not.toHaveBeenCalled();
    const results = await Promise.all(Array.from({ length: 116 }, (_, n) => remoteAccountExport(String(n), 'test')));
    expect(results.every(result => result === null)).toBe(true);
    await remoteAccountExport('later', 'other');
    expect(prepareRemoteAccountToken).toHaveBeenCalledTimes(118);
    expect(dispatch).toHaveBeenCalledTimes(1);
    expect(vi.mocked(dispatch).mock.calls[0][1]).toContain('Preferences → Accounts');
    vi.mocked(prepareRemoteAccountToken).mockResolvedValue(pending('two'));
    await remoteAccountExport('another', 'test');
    expect(dispatch).toHaveBeenCalledTimes(2);
  });

  it('an explicit deferral covers the restore but never suppresses real failures or a later handoff', async () => {
    acknowledgeDeferredMove('deferred');
    const prep = vi.mocked(prepareRemoteAccountToken);
    prep.mockResolvedValue(pending('deferred'));
    expect(await remoteAccountExport('tab', 'test')).toBeNull();
    expect(dispatch).not.toHaveBeenCalled();
    prep.mockResolvedValue({ ...pending('deferred'), status: 'failed', detail: 'locked' });
    await remoteAccountExport('tab', 'test');
    expect(vi.mocked(dispatch).mock.calls[0][1]).toContain('locked');
    clearMoveNotice('deferred');
    prep.mockResolvedValue({ ...pending('deferred'), status: 'ready', export: 'fragment', handle: 'handle' });
    expect(await remoteAccountExport('tab', 'test')).toBe('fragment');
    expect(dispatch).toHaveBeenCalledTimes(1);
    // A downgrade can recreate the login item for the same account.
    prep.mockResolvedValue(pending('deferred'));
    await remoteAccountExport('next', 'test');
    expect(dispatch).toHaveBeenCalledTimes(2);
  });

  it('a mass reconnect that misses the account the same way is announced once until it works', async () => {
    const prep = vi.mocked(prepareRemoteAccountToken);
    const failed = { ...pending('x'), status: 'failed', detail: 'keychain read failed' } as const;
    prep.mockResolvedValue({ ...failed, host: 'a' });
    await remoteAccountExport('t1', 'a');
    prep.mockResolvedValue({ ...failed, host: 'b' });
    await remoteAccountExport('t2', 'b');
    await remoteAccountExport('t3', 'b');
    expect(dispatch).toHaveBeenCalledOnce();
    // Another reason, or another account, is still news.
    prep.mockResolvedValue({ ...failed, detail: 'no token minted' });
    await remoteAccountExport('t4', 'a');
    prep.mockResolvedValue({ ...failed, account_label: 'Home' });
    await remoteAccountExport('t5', 'a');
    expect(dispatch).toHaveBeenCalledTimes(3);
    // Once a handoff for the account works, the next miss is announced again.
    prep.mockResolvedValue({ ...failed, status: 'ready', export: 'fragment', handle: 'h' });
    await remoteAccountExport('t6', 'a');
    prep.mockResolvedValue(failed);
    await remoteAccountExport('t7', 'a');
    expect(dispatch).toHaveBeenCalledTimes(4);
  });
});
