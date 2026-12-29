import { beforeEach, describe, expect, it, vi } from 'vitest';

const { deliver, retire, rust, connect, tabs } = vi.hoisted(() => {
  // Stands in for src-tauri/src/agent_bridge.rs (its own tests hold the rules): the saved pairing,
  // and what a connect answers this window with.
  const rust = new Map<string, string>();
  const connect = vi.fn(async (r: Record<string, string | null>) => {
    const [me, them] = [r.caller_tab_id!, r.target_tab_id!];
    const old = { [me]: rust.get(me) ?? null, [them]: rust.get(them) ?? null };
    if (old[me] !== r.expected_caller_partner || old[them] !== r.expected_target_partner) throw 'bridge_partners_changed';
    const fresh = old[me] !== them;
    const out: unknown[] = [];
    for (const end of [them, me]) {
      if (!fresh || !old[end]) continue;
      rust.delete(old[end]!);
      out.push({ kind: 'closed', tab_id: old[end], partner_tab_id: end });
    }
    for (const [id, partner, label, role] of [[them, me, r.caller_label, 'peer'], [me, them, r.target_label, 'caller']] as string[][]) {
      rust.set(id, partner);
      const replaced = fresh && old[id] ? `Agent ${old[id]!.toUpperCase()}` : null;
      out.push({ kind: 'connected', tab_id: id, bridge: { partner_tab_id: partner, partner_label: label, role, turn: 0 }, partner: { tab_id: partner }, fresh, replaced });
    }
    return out;
  });
  vi.stubGlobal('$state', (value: unknown) => value); // tests compile no runes
  return {
    deliver: vi.fn(async (_tab: string, _text: string) => 'delivered'),
    retire: vi.fn((_tab: string, _owner: string, _lastWord: string) => {}),
    rust,
    connect,
    tabs: ['a', 'b', 'c', 'd'].map((id) => ({ id, name: `Agent ${id.toUpperCase()}`, tab_type: 'terminal' })),
  };
});

vi.mock('$lib/tauri/commands', () => ({
  bridgeConnect: connect,
  bridgeDisconnect: vi.fn(async (a: string, b: string) => {
    if (rust.get(a) === b) rust.delete(a);
    if (rust.get(b) === a) rust.delete(b);
  }),
  bridgeNote: vi.fn(async () => {}),
}));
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
  agentDelivery: { deliver, release: vi.fn(), retire, claim: vi.fn(), remap: vi.fn(), markReadyOrCreate: vi.fn() },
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
  [deliver, retire].forEach((f) => f.mockClear());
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
    expect(Object.fromEntries(rust)).toEqual({ a: 'c', c: 'a' });
  });

  it('reconnects its own partner without introducing them again', async () => {
    expect((await bridge.bridgeExistingTab('a', 'b')).ok).toBe(true);
    expect(partners()).toEqual(['b', 'a', 'd', 'c']);
    expect(deliver).not.toHaveBeenCalled();
    expect(retire).not.toHaveBeenCalled();
  });

  it('changes nothing when the bridges moved on after the human was asked', async () => {
    rust.set('c', 'elsewhere'); // paired by another window meanwhile
    const res = await bridge.bridgeExistingTab('a', 'c', undefined, true);
    expect(res).toMatchObject({ ok: false, error: expect.stringContaining('The bridges changed meanwhile') });
    expect(partners()).toEqual(['b', 'a', 'd', 'c']);
    expect(deliver).not.toHaveBeenCalled();
    rust.set('c', 'd');
  });

  it('lands a disconnect nobody waited for before the connect that follows it', async () => {
    bridge.disconnect('c');
    expect((await bridge.bridgeExistingTab('a', 'c')).ok).toBe(true);
    expect(Object.fromEntries(rust)).toEqual({ a: 'c', c: 'a' });
  });
});
