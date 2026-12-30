import { beforeEach, describe, expect, it, vi } from 'vitest';

const { deliver, retire, rust, connect, tabs, remote, heard, takeQueue } = vi.hoisted(() => {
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
      out.push({ kind: 'connected', tab_id: id, bridge: { partner_tab_id: partner, partner_label: label, role, turn: 0 }, partner: { tab_id: partner, window_label: 'main' }, fresh, replaced });
    }
    return out;
  });
  vi.stubGlobal('$state', (value: unknown) => value); // tests compile no runes
  return {
    deliver: vi.fn(async (_tab: string, _text: string) => 'delivered'),
    retire: vi.fn((_tab: string, _owner: string, _lastWord: string) => {}),
    rust,
    connect,
    // What Rust answers about other windows, per test.
    remote: { send: 'delivered', partners: {} as Record<string, unknown>, mail: null as unknown, answered: [] as unknown[] },
    heard: new Map<string, (e: { payload: unknown }) => unknown>(),
    takeQueue: vi.fn((_tab: string) => ['waiting']),
    tabs: ['a', 'b', 'c', 'd'].map((id) => ({ id, name: `Agent ${id.toUpperCase()}`, tab_type: 'terminal' })),
  };
});

vi.mock('$lib/tauri/commands', () => ({
  bridgeConnect: connect,
  bridgeDisconnect: vi.fn(async (a: string) => {
    for (const [tab, partner] of [...rust]) if (tab === a || partner === a) rust.delete(tab);
  }),
  bridgeNote: vi.fn(async () => {}),
  bridgeSend: vi.fn(async () => ({ status: remote.send })),
  bridgeState: vi.fn(async (ids: string[]) => {
    const all: Record<string, unknown> = { ...remote.partners };
    for (const id of [...ids, ...ids.map((i) => rust.get(i))]) {
      const partner = id && rust.get(id);
      if (partner) all[id] = { bridge: { partner_tab_id: partner, partner_label: partner, role: 'peer', turn: 0 }, partner: { tab_id: partner, name: partner, window_label: partner === 'elsewhere' ? 'other' : 'main' } };
    }
    return all;
  }),
  bridgeClaim: vi.fn(async () => { const m = remote.mail; remote.mail = null; return m; }),
  claudeCodeRespond: vi.fn(async (_id: string, answer: unknown) => { remote.answered.push(answer); }),
}));
vi.mock('$lib/utils/listenCounter', () => ({
  countedListen: vi.fn(async (event: string, fn: (e: { payload: unknown }) => unknown) => { heard.set(event, fn); return () => {}; }),
}));
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: () => ({ label: 'main' }) }));
vi.mock('$lib/stores/workspaces.svelte', () => ({
  workspacesStore: { workspaces: [{ id: 'w', name: 'Work', panes: [{ id: 'p', tabs }] }], getTabRuntime: () => 'claude' },
}));
vi.mock('$lib/stores/terminals.svelte', () => ({ terminalsStore: { getOsc: () => null, get: () => null } }));
vi.mock('$lib/stores/agentState.svelte', () => ({
  claudeStateStore: { onSessionLive: () => () => {}, onSessionEnded: () => () => {}, getState: (id: string) => ({ sessionId: `s-${id}`, state: 'idle' }) },
}));
vi.mock('$lib/stores/agentMesh.svelte', () => ({ agentMeshStore: { isMeshTab: () => false, rosterForTab: () => [] } }));
vi.mock('$lib/stores/preferences.svelte', () => ({ preferencesStore: {} }));
vi.mock('$lib/agents/adapter', () => ({ getAdapter: () => ({ supportsFork: true }) }));
vi.mock('$lib/stores/agentDeliveryLive', () => ({
  agentDelivery: { deliver, release: vi.fn(), retire, takeQueue, claim: vi.fn(), remap: vi.fn(), markReadyOrCreate: vi.fn() },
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
    rust.delete('d');
    const res = await bridge.bridgeExistingTab('a', 'c', undefined, true);
    expect(res).toMatchObject({ ok: false, error: expect.stringContaining('The bridges changed meanwhile') });
    // It takes in how things are now, so asking again isn't refused for the same reason.
    expect(partners()).toEqual(['b', 'a', 'elsewhere', null]);
    expect(deliver).not.toHaveBeenCalled();
    expect((await bridge.bridgeExistingTab('a', 'c', undefined, true)).ok).toBe(true);
  });

  it('lands a disconnect nobody waited for before the connect that follows it', async () => {
    bridge.disconnect('c');
    expect((await bridge.bridgeExistingTab('a', 'c')).ok).toBe(true);
    expect(Object.fromEntries(rust)).toEqual({ a: 'c', c: 'a' });
  });
});

describe('a partner in another window', () => {
  // `x` is in no workspace of this window; `a` is ours.
  const x = { tab_id: 'x', name: 'Agent X', workspace_name: 'Elsewhere', window_label: 'other', window_name: 'Client' };
  const record = { partner_tab_id: 'x', partner_label: 'Agent X · Elsewhere', role: 'peer', turn: 0 };
  const changed = (payload: unknown) => heard.get('agent-bridge-changed')!({ payload });
  const post = (args: unknown) => heard.get('agent-bridge-request')!({ payload: { request_id: 'r', verb: 'deliver', args } });

  beforeEach(async () => {
    await bridge.init();
    bridge.disconnect('a');
    remote.answered.length = 0;
    changed({ kind: 'connected', tab_id: 'a', bridge: record, partner: x, fresh: true, replaced: null });
    deliver.mockClear();
  });

  it('counts as live, names its window, and is not one this window can act on', () => {
    expect(bridge.isBridgedToLivePartner('a')).toBe(true);
    expect(bridge.getPartnerWindow('a')).toBe('Client');
    expect(bridge.isBridgedInWindow('a')).toBe(false);
  });

  it('is written to through Rust, never through a slot here', async () => {
    remote.send = 'delivered';
    expect(await bridge.sendFromTab('a', 'hi')).toMatchObject({ ok: true, delivered: true });
    expect(deliver).not.toHaveBeenCalled();
  });

  it('says plainly when nobody took the message, and keeps the bridge', async () => {
    remote.send = 'unclaimed';
    expect(await bridge.sendFromTab('a', 'hi')).toMatchObject({ ok: false, error: expect.stringContaining('NOT delivered') });
    expect(bridge.isBridged('a')).toBe(true);
    remote.send = 'gone';
    expect(await bridge.sendFromTab('a', 'hi')).toMatchObject({ ok: false, error: expect.stringContaining('Bridge closed') });
    expect(bridge.isBridged('a')).toBe(false);
  });

  it('has its message typed here once, framed with the sender as its own window describes it', async () => {
    remote.mail = { recipient_tab_id: 'a', sender: x, sender_cwd: '/x', message: 'hello', turn: 4 };
    await post({ message_id: 'm', tab_id: 'a' });
    expect(deliver).toHaveBeenCalledTimes(1);
    expect(deliver.mock.calls[0][1]).toMatch(/Message from "Agent X", working in \/x[\s\S]*turn 4[\s\S]*hello/);
    await post({ message_id: 'm', tab_id: 'a' }); // withdrawn, or taken already
    await post({ message_id: 'm', tab_id: 'not-here' });
    expect(deliver).toHaveBeenCalledTimes(1);
    expect(remote.answered).toEqual([{ status: 'delivered' }, { status: 'unclaimed' }, { status: 'unclaimed' }]);
  });

  it('is followed when it reloads, and its closing is told to the agent here', () => {
    changed({ kind: 'partner_moved', tab_id: 'a', old_partner_tab_id: 'x', partner: { ...x, tab_id: 'x2' } });
    expect(bridge.getPartnerTabId('a')).toBe('x2');
    changed({ kind: 'closed', tab_id: 'a', partner_tab_id: 'x' }); // about a pair that is no more
    expect(bridge.isBridged('a')).toBe(true);
    retire.mockClear();
    changed({ kind: 'closed', tab_id: 'a', partner_tab_id: 'x2' });
    expect(bridge.isBridged('a')).toBe(false);
    expect(retire).toHaveBeenCalledTimes(1);
  });

  it('survives a load, unless Rust knows of no such partner', async () => {
    const tab = tabs[0] as { agent_bridge?: unknown };
    tab.agent_bridge = record;
    for (const [partners, kept] of [[{ a: { bridge: record, partner: x } }, true], [{}, false]] as const) {
      changed({ kind: 'closed', tab_id: 'a', partner_tab_id: 'x' });
      remote.partners = partners;
      bridge.rehydrate();
      expect(bridge.isBridgedToLivePartner('a')).toBe(true); // meanwhile a message isn't turned away
      await vi.waitFor(() => expect([bridge.isBridged('a'), bridge.getPartnerWindow('a')]).toEqual(kept ? [true, 'Client'] : [false, null]));
    }
    delete tab.agent_bridge;
  });

  it('keeps the bridge, and what was queued, when a tab leaves for another window', () => {
    expect(bridge.releaseMovedTab('a', false)).toEqual(['waiting']);
    expect(bridge.isBridged('a')).toBe(false); // here; the saved pairing is untouched
    expect(retire).not.toHaveBeenCalledWith('x', expect.anything(), expect.anything());
  });

  it('is known to be elsewhere though its tab is still listed here, on its way out', async () => {
    changed({ kind: 'closed', tab_id: 'a', partner_tab_id: 'x' });
    await bridge.bridgeExistingTab('a', 'b');
    changed({ kind: 'partner_moved', tab_id: 'a', old_partner_tab_id: 'b', partner: { ...x, tab_id: 'b' } });
    bridge.releaseMovedTab('b', false);
    const [left] = tabs.splice(1, 1);
    try {
      expect(bridge.isBridgedToLivePartner('a')).toBe(true);
      expect(bridge.getPartnerWindow('a')).toBe('Client');
    } finally {
      tabs.splice(1, 0, left);
    }
  });

  it('counts as live while its tab is on its way into this window', () => {
    changed({ kind: 'partner_moved', tab_id: 'a', old_partner_tab_id: 'x', partner: { ...x, window_label: 'main' } });
    expect(bridge.isBridgedToLivePartner('a')).toBe(true);
    expect(bridge.isBridgedInWindow('a')).toBe(false); // not until it is listed
    tabs.push({ id: 'x', name: 'Agent X', tab_type: 'terminal' });
    try {
      expect(bridge.isBridgedInWindow('a')).toBe(true);
    } finally {
      tabs.pop();
    }
  });

  it('has no message typed here from a bridge that is not the saved one', async () => {
    const mail = { recipient_tab_id: 'a', sender: x, sender_cwd: null, message: 'late', turn: 4 };
    // Closed while the claim was on its way back.
    changed({ kind: 'closed', tab_id: 'a', partner_tab_id: 'x' });
    deliver.mockClear();
    remote.mail = mail;
    await post({ message_id: 'm', tab_id: 'a' });
    expect(deliver).not.toHaveBeenCalled();
    expect(bridge.isBridged('a')).toBe(false);
    // Paired, and this window missed it.
    remote.partners = { a: { bridge: record, partner: x } };
    remote.mail = mail;
    await post({ message_id: 'm', tab_id: 'a' });
    expect(deliver).toHaveBeenCalledTimes(1);
    expect(bridge.getPartnerTabId('a')).toBe('x');
    expect(remote.answered).toEqual([{ status: 'unclaimed' }, { status: 'delivered' }]);
    remote.partners = {};
  });

  it('is called by its current name once re-read', async () => {
    remote.partners = { a: { bridge: record, partner: { ...x, name: 'Renamed' } } };
    await bridge.refreshPartner('a');
    expect(bridge.remoteName('x')).toBe('Renamed');
    expect(bridge.getPartnerLabel('a')).toBe('Renamed · Elsewhere');
    expect(bridge.matchesPartner('a', 'renamed')).toBe(true);
    remote.partners = {};
  });
});
