import { beforeEach, describe, expect, it, vi } from 'vitest';

const { deliver, retire, release, persist, tabs } = vi.hoisted(() => ({
  deliver: vi.fn(async (_tab: string, _text: string) => 'delivered'),
  retire: vi.fn((_tab: string, _owner: string, _lastWord: string) => 0),
  release: vi.fn((_tab: string, _owner: string) => 0),
  persist: vi.fn(async (_ws: string, _pane: string, _tab: string, _bridge: unknown) => {}),
  // Tests compile no runes.
  state: vi.stubGlobal('$state', (value: unknown) => value),
  tabs: ['a', 'b', 'c', 'd'].map((id) => ({ id, name: `Agent ${id.toUpperCase()}`, tab_type: 'terminal' })),
}));

vi.mock('$lib/tauri/commands', () => ({ setTabAgentBridge: persist }));
vi.mock('$lib/utils/listenCounter', () => ({ countedListen: vi.fn() }));
vi.mock('$lib/stores/workspaces.svelte', () => ({
  workspacesStore: { workspaces: [{ id: 'w', name: 'Work', panes: [{ id: 'p', tabs }] }], getTabRuntime: () => 'claude' },
}));
vi.mock('$lib/stores/terminals.svelte', () => ({ terminalsStore: { getOsc: () => null, get: () => null } }));
vi.mock('$lib/stores/agentState.svelte', () => ({
  claudeStateStore: { getState: (id: string) => ({ sessionId: `s-${id}`, state: 'idle' }) },
}));
vi.mock('$lib/stores/agentMesh.svelte', () => ({ agentMeshStore: { isMeshTab: () => false, rosterForTab: () => [] } }));
vi.mock('$lib/stores/preferences.svelte', () => ({ preferencesStore: {} }));
vi.mock('$lib/agents/adapter', () => ({ getAdapter: () => ({ supportsFork: true }) }));
vi.mock('$lib/stores/agentDeliveryLive', () => ({
  agentDelivery: { deliver, release, retire, markReadyOrCreate: vi.fn() },
  injectPrompt: vi.fn(),
  DELIVERY_OWNER_BRIDGE: 'bridge',
  setDeliveryHandshakePending: vi.fn(),
  clearDeliveryHandshakes: vi.fn(),
}));
vi.mock('@tauri-apps/plugin-log', () => ({ error: vi.fn(), info: vi.fn() }));

import { agentBridgeStore as bridge } from './agentBridge.svelte';

const partners = () => tabs.map((t) => bridge.getPartnerTabId(t.id));

beforeEach(async () => {
  tabs.forEach((t) => bridge.disconnect(t.id));
  await bridge.bridgeExistingTab('a', 'b');
  await bridge.bridgeExistingTab('c', 'd');
  [deliver, retire, persist].forEach((f) => f.mockClear());
});

describe('bridging with a tab that is bridged already', () => {
  it('is refused, changing nothing, unless told to replace', async () => {
    expect((await bridge.bridgeExistingTab('a', 'c')).ok).toBe(false);
    expect(partners()).toEqual(['b', 'a', 'd', 'c']);
  });

  it('replaces both sides’ bridges and tells everyone affected', async () => {
    expect((await bridge.bridgeExistingTab('a', 'c', undefined, true)).ok).toBe(true);
    expect(partners()).toEqual(['c', null, 'a', null]);
    expect(retire.mock.calls.map(([tab]) => tab).sort()).toEqual(['b', 'd']);
    const told = deliver.mock.calls.find(([tab]) => tab === 'c')?.[1];
    expect(told).toContain('This replaces your bridge with "Agent D"');
    // What a restart rebuilds the bridges from: the last write for each tab.
    const saved = new Map(persist.mock.calls.map(([, , tab, b]) => [tab, (b as { partner_tab_id: string } | null)?.partner_tab_id ?? null]));
    expect(Object.fromEntries(saved)).toEqual({ a: 'c', b: null, c: 'a', d: null });
  });

  it('reconnects its own partner without introducing them again', async () => {
    expect((await bridge.bridgeExistingTab('a', 'b')).ok).toBe(true);
    expect(partners()).toEqual(['b', 'a', 'd', 'c']);
    expect(deliver).not.toHaveBeenCalled();
    expect(retire).not.toHaveBeenCalled();
  });

  it('tells each side about messages that never arrived', () => {
    release.mockReturnValueOnce(2); // waiting for the side that closes
    retire.mockReturnValueOnce(1); // waiting for a partner whose agent isn't running
    expect(bridge.disconnect('a')).toBe(1);
    expect(retire).toHaveBeenCalledWith('b', 'bridge', expect.stringContaining('2 messages still waiting for it were not delivered'));
  });
});
