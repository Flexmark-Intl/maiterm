import { expect, it, vi } from 'vitest';

const { listeners, start, notify, detach, foreground } = vi.hoisted(() => ({
  listeners: new Map<string, () => void>(),
  start: vi.fn().mockRejectedValue(new Error('offline')),
  notify: vi.fn(),
  detach: vi.fn(),
  foreground: vi.fn(),
}));

vi.mock('$lib/utils/listenCounter', () => ({
  countedListen: async (name: string, callback: () => void) => {
    listeners.set(name, callback);
    return () => listeners.delete(name);
  },
}));
vi.mock('$lib/stores/preferences.svelte', () => ({
  preferencesStore: { codexIde: true, codexIdeSsh: true },
}));
vi.mock('$lib/stores/notificationDispatch', () => ({ dispatch: notify }));
vi.mock('@tauri-apps/plugin-log', () => ({ info: vi.fn(), error: vi.fn() }));
vi.mock('$lib/stores/triggers.svelte', () => ({ setVariable: vi.fn() }));
vi.mock('$lib/stores/agentState.svelte', () => ({ agentStateStore: {} }));
vi.mock('$lib/utils/remoteAccountToken', () => ({}));
vi.mock('$lib/tauri/commands', () => ({
  sshArgsOf: (args: string) => args,
  getSshBridgeRefusal: async () => null,
  getMcpPort: async () => 12345,
  getMcpAuth: async () => 'fixture',
  startSshTunnel: start,
  getPtyForeground: foreground,
  detachSshTunnel: detach,
  getSshTunnel: async () => null,
}));

it('one failed login per round leaves every spelling failed and eligible for wake recovery', async () => {
  vi.useFakeTimers();
  // Exercise the scheduler without mounting a Svelte window.
  vi.stubGlobal('$state', (value: unknown) => value);
  try {
    const bridge = await import('./sshMcpBridge.svelte');
    for (const [tab, hostKey] of [['one', 'user@fixture'], ['two', '-x -C user@fixture']]) {
      bridge.adoptBridgeHandoff(tab, { state: { status: 'connected', hostKey, remotePort: 28711 } });
    }
    await Promise.resolve();
    listeners.get('ssh-tunnel-down-one')!();
    listeners.get('ssh-tunnel-down-two')!();
    await vi.runAllTimersAsync();
    expect(start).toHaveBeenCalledTimes(6);
    expect(notify).toHaveBeenCalledTimes(1);
    expect(bridge.getBridgeStatus('one')).toBe('failed');
    expect(bridge.getBridgeStatus('two')).toBe('failed');
    bridge.retryDownBridgesNow('wake');
    await vi.advanceTimersByTimeAsync(1500);
    expect(start).toHaveBeenCalledTimes(7);
    expect(bridge.getBridgeStatus('two')).toBe('reconnecting');
  } finally {
    vi.resetModules();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  }
});

it('releases inherited tabs with no shell and ignores a stale foreground result', async () => {
  vi.useFakeTimers();
  vi.stubGlobal('$state', (value: unknown) => value);
  try {
    const bridge = await import('./sshMcpBridge.svelte');
    const state = { status: 'connected' as const, hostKey: 'user@fixture', remotePort: 28711, ptyId: 'pty' };
    const drop = async () => {
      bridge.adoptBridgeHandoff('moving', { state });
      await Promise.resolve();
      listeners.get('ssh-tunnel-down-moving')!();
    };
    foreground.mockResolvedValueOnce(null);
    await drop();
    await vi.runAllTimersAsync();
    expect(detach).toHaveBeenCalledWith('user@fixture', 'moving');
    expect(bridge.hasBridge('moving')).toBe(false);

    foreground.mockImplementationOnce(async () => {
      bridge.adoptBridgeHandoff('moving', { state: { ...state, remotePort: 28712 } });
      return null;
    });
    await drop();
    await vi.runAllTimersAsync();
    expect(detach).toHaveBeenCalledTimes(1);
    expect(bridge.getBridgeInfo('moving')?.remotePort).toBe(28712);
  } finally {
    vi.resetModules();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  }
});
