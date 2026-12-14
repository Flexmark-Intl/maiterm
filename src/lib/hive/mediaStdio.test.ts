import { describe, expect, it, vi } from 'vitest';
import type { McpServerView } from '$lib/tauri/commands';

vi.mock('@tauri-apps/plugin-shell', () => ({ open: vi.fn() }));
vi.mock('$lib/tauri/commands', () => ({ mcpServerSignIn: vi.fn() }));

const { StdioSetup, keyHint, keySendable, stdioPlan, defaultRoute, MIN_KEY_LEN } = await import('./mediaStdio');
type Deps = import('./mediaStdio').StdioDeps;
type State = import('./mediaStdio').StdioState;

const KEY = 'msy_0123456789abcdefSECRET';

function view(id: string, over: Partial<McpServerView> = {}): McpServerView {
  return {
    id, url: `stdio:${id}`, auth: 'key', enabled: true, workspaces: [], status: { state: 'connected', detail: '' } as McpServerView['status'],
    tools: [], fetched_at: null, added_at: 1, added_by: 'human', entry_name: id, collisions: [], duplicates: [], transport: 'stdio', route: id, ...over,
  };
}

/** Records every call in order, and every state the sheet would mirror. */
function rig(over: Partial<Deps> = {}) {
  const calls: string[] = [];
  const states: State[] = [];
  const deps: Deps = {
    keyStore: vi.fn(async (id: string, key: string) => void calls.push(`store ${id} ${key.length}`)),
    setRoute: vi.fn(async (id: string, route: string) => (calls.push(`route ${id} ${route}`), view(id, { route }))),
    serverAdd: vi.fn(async (id: string, route: string, ws: string[]) => (calls.push(`add ${id} ${route} [${ws.join(',')}]`), view(id))),
    setWorkspaces: vi.fn(async (id: string, ws: string[]) => void calls.push(`scope ${id} [${ws.join(',')}]`)),
    keyDelete: vi.fn(async (id: string) => void calls.push(`delete ${id}`)),
    verify: vi.fn(async () => void calls.push('verify')),
    landed: vi.fn((s: McpServerView) => void calls.push(`landed ${s.id}`)),
    ...over,
  };
  const setup = new StdioSetup(deps, (s) => states.push(s));
  return { setup, deps, calls, states };
}

const target = (over = {}) => ({ id: 'meshy', routeId: 'meshy', reuse: null, scope: ['ws-hive'], reuseScope: null, ...over });

describe('the stdio setup: store, add, verify', () => {
  it('stores the key, then adds the server from its route scoped to the Hive, then verifies', async () => {
    const { setup, calls } = rig();
    await setup.submit(KEY, target());
    expect(calls).toEqual([`store meshy ${KEY.length}`, 'add meshy meshy [ws-hive]', 'landed meshy', 'verify']);
    expect(setup.state.stage).toBe('added');
    expect(setup.state.server?.id).toBe('meshy');
  });

  it('never holds the key after sending it: not in any state, nor the object', async () => {
    const { setup, states } = rig({ serverAdd: vi.fn(async () => Promise.reject(new Error('maiTerm could not set up meshy: its server exited'))) });
    await setup.submit(KEY, target());
    await setup.retry();
    await setup.removeKey();
    expect(states.length).toBeGreaterThan(3);
    for (const s of states) expect(JSON.stringify(s)).not.toContain('SECRET');
    expect(JSON.stringify(setup)).not.toContain('SECRET');
    expect(JSON.stringify(setup.state)).not.toContain('SECRET');
  });

  it('adds nothing when the key store is refused, and asks for the key again', async () => {
    const { setup, calls, deps } = rig({ keyStore: vi.fn(async () => Promise.reject(new Error("keychain store failed: that doesn't look like a whole key"))) });
    await setup.submit('short', target());
    expect(deps.serverAdd).not.toHaveBeenCalled();
    expect(deps.verify).not.toHaveBeenCalled();
    expect(calls).toEqual([]);
    expect(setup.state).toMatchObject({ stage: 'key', keyFor: null, error: "keychain store failed: that doesn't look like a whole key" });
  });

  it('never retries an orphaned login key and only deletes it on explicit request', async () => {
    const keyStore = vi.fn().mockRejectedValueOnce('unconfigured_legacy_key').mockResolvedValue(undefined);
    const keyDelete = vi.fn().mockRejectedValueOnce('denied').mockResolvedValue(undefined);
    const { setup, calls } = rig({ keyStore, keyDelete });
    await setup.submit(KEY, target());
    expect(setup.state).toMatchObject({ stage: 'orphan', keyFor: 'meshy' });
    await setup.retry();
    expect(calls).toEqual([]);
    expect(keyDelete).not.toHaveBeenCalled();
    await setup.removeKey();
    expect(setup.state).toMatchObject({ stage: 'orphan', error: 'denied' });
    await setup.removeKey();
    expect(keyDelete).toHaveBeenCalledWith('meshy');
    expect(setup.state).toMatchObject({ stage: 'key', keyFor: null });
    await setup.submit(KEY, target());
    expect(setup.state.stage).toBe('added');
  });

  it('never offers removal on a configured server', async () => {
    const { setup, calls } = rig({ keyStore: vi.fn().mockRejectedValue('unconfigured_legacy_key') });
    await setup.submit(KEY, target({ reuse: view('meshy') }));
    await setup.removeKey();
    expect(setup.state.stage).toBe('key');
    expect(calls).toEqual([]);
  });

  it('a failed first start keeps the key: Try again adds without a second paste', async () => {
    let fail = true;
    const { setup, calls } = rig({
      serverAdd: vi.fn(async (id: string, route: string) => {
        calls.push(`add ${id} ${route}`);
        if (fail) throw new Error('maiTerm could not set up meshy: it took longer than 180 s');
        return view(id);
      }),
    });
    await setup.submit(KEY, target());
    expect(setup.state).toMatchObject({ stage: 'failed', keyFor: 'meshy', error: 'maiTerm could not set up meshy: it took longer than 180 s' });
    fail = false;
    await setup.retry();
    expect(calls).toEqual([`store meshy ${KEY.length}`, 'add meshy meshy', 'add meshy meshy', 'landed meshy', 'verify']);
    expect(setup.state.stage).toBe('added');
  });

  it('Remove the stored key forgets it and goes back to the paste', async () => {
    const { setup, calls } = rig({ serverAdd: vi.fn(async () => Promise.reject(new Error('npx not found'))) });
    await setup.submit(KEY, target());
    await setup.removeKey();
    expect(calls).toEqual([`store meshy ${KEY.length}`, 'delete meshy']);
    expect(setup.state).toMatchObject({ stage: 'key', keyFor: null, error: null, note: 'The stored key is removed.' });
    // Nothing left to retry or remove.
    await setup.retry();
    await setup.removeKey();
    expect(calls).toEqual([`store meshy ${KEY.length}`, 'delete meshy']);
  });

  it('a refused removal stays failed with its words', async () => {
    const { setup } = rig({ serverAdd: vi.fn(async () => Promise.reject(new Error('x'))), keyDelete: vi.fn(async () => Promise.reject(new Error('keychain: denied'))) });
    await setup.submit(KEY, target());
    await setup.removeKey();
    expect(setup.state).toMatchObject({ stage: 'failed', keyFor: 'meshy', error: 'keychain: denied' });
  });

  it('a server maiTerm already runs from the route gets the new key, this Hive, and Verify: nothing is added', async () => {
    const reuse = view('meshy', { workspaces: ['ws-other'] });
    const { setup, calls, deps } = rig();
    await setup.submit(KEY, target({ reuse, reuseScope: ['ws-other', 'ws-hive'] }));
    expect(calls).toEqual([`store meshy ${KEY.length}`, 'scope meshy [ws-other,ws-hive]', 'landed meshy', 'verify']);
    expect(deps.serverAdd).not.toHaveBeenCalled();
    // Its key is the server's: never removed from here.
    expect(setup.state.stage).toBe('added');
  });

  it('runs one step at a time: a second Save while one runs is ignored', async () => {
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    const { setup, deps } = rig({ keyStore: vi.fn(async () => gate) });
    const first = setup.submit(KEY, target());
    expect(setup.busy).toBe(true);
    await setup.submit(KEY, target());
    expect(deps.keyStore).toHaveBeenCalledTimes(1);
    release();
    await first;
    expect(deps.serverAdd).toHaveBeenCalledTimes(1);
  });

  it('reports nothing once the sheet is gone, though the write still lands', async () => {
    const { setup, states, deps } = rig();
    setup.alive = false;
    await setup.submit(KEY, target());
    expect(states).toEqual([]);
    expect(deps.landed).toHaveBeenCalledTimes(1);
  });
});

describe('a key for the other region', () => {
  it('moves the provider\'s one server to the chosen account, with the new key, then verifies', async () => {
    // The global server was added with a mainland key: Verify refused it. The human picks
    // Mainland China and pastes again: the same server is moved, never a second one added.
    const global = view('minimax', { route: 'minimax', workspaces: ['ws-hive'] });
    const { setup, calls, deps } = rig();
    await setup.submit(KEY, target({ id: 'minimax', routeId: 'minimax-mainland', reuse: global, reuseScope: null }));
    expect(calls).toEqual([`store minimax ${KEY.length}`, 'route minimax minimax-mainland', 'landed minimax', 'verify']);
    expect(deps.serverAdd).not.toHaveBeenCalled();
    expect(setup.state.server?.route).toBe('minimax-mainland');
    expect(setup.state.stage).toBe('added');
  });

  it('can paste again after a Verify that said the key was refused', async () => {
    let attempt = 0;
    const global = view('minimax', { route: 'minimax' });
    const { setup, calls } = rig({ verify: vi.fn(async () => void calls.push(`verify ${++attempt}`)) });
    await setup.submit(KEY, target({ id: 'minimax', routeId: 'minimax', reuse: global }));
    expect(setup.state.stage).toBe('added');
    // Not busy at 'added': a second submit runs (the sheet shows the field again when Verify isn't Ready).
    await setup.submit(KEY, target({ id: 'minimax', routeId: 'minimax-mainland', reuse: global }));
    expect(calls).toEqual([
      `store minimax ${KEY.length}`, 'landed minimax', 'verify 1',
      `store minimax ${KEY.length}`, 'route minimax minimax-mainland', 'landed minimax', 'verify 2',
    ]);
  });

  it('a refused move keeps the key and offers Try again', async () => {
    let fail = true;
    const global = view('minimax', { route: 'minimax' });
    const { setup, calls } = rig({
      setRoute: vi.fn(async (id: string, route: string) => {
        calls.push(`route ${id} ${route}`);
        if (fail) throw new Error('minimax can only move to another route of its own provider');
        return view(id, { route });
      }),
    });
    await setup.submit(KEY, target({ id: 'minimax', routeId: 'minimax-mainland', reuse: global }));
    expect(setup.state).toMatchObject({ stage: 'failed', keyFor: 'minimax' });
    fail = false;
    await setup.retry();
    expect(calls.filter((c) => c.startsWith('route'))).toHaveLength(2);
    expect(setup.state.stage).toBe('added');
  });
});

describe('the key field and the plan', () => {
  it('hints at a key too short to be whole, and only then', () => {
    expect(MIN_KEY_LEN).toBe(16);
    expect(keyHint('')).toBeNull();
    expect(keyHint('   ')).toBeNull();
    expect(keyHint('msy_123')).toContain('too short');
    expect(keyHint('x'.repeat(16))).toBeNull();
    expect(keySendable('x'.repeat(15))).toBe(false);
    expect(keySendable(` ${'x'.repeat(16)} `)).toBe(true);
  });

  it('reuses the server set up from the same route, else names a new one after the provider', () => {
    const servers = [view('fal', { transport: 'http', route: null, url: 'https://mcp.fal.ai/mcp-relay' }), view('minimax', { route: 'minimax' })];
    const both = ['minimax', 'minimax-mainland'];
    expect(stdioPlan(servers, 'minimax', 'minimax', [], false, both)).toEqual({ reuse: servers[1] });
    // One server per provider: the mainland route reuses the global one (it is moved, not doubled).
    expect(stdioPlan(servers, 'minimax-mainland', 'minimax', [], false, both)).toEqual({ reuse: servers[1] });
    // The chosen route's own server wins over another of the provider's.
    const two = [...servers, view('minimax-2', { route: 'minimax-mainland' })];
    expect(stdioPlan(two, 'minimax-mainland', 'minimax', [], false, both)).toEqual({ reuse: two[2] });
    // Another provider's server is never reused.
    expect(stdioPlan(servers, 'meshy', 'meshy', [], false, ['meshy'])).toEqual({ add: 'meshy' });
    expect(stdioPlan(servers, 'meshy', 'meshy', [], false)).toEqual({ add: 'meshy' });
    // A native entry holding the name as agents would see it.
    expect(stdioPlan([], 'meshy', 'meshy', ['meshy-dev'], true)).toEqual({ add: 'meshy-2' });
    expect(defaultRoute([])).toBeNull();
  });
});
