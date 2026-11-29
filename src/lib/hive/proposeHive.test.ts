import { beforeEach, describe, expect, it, vi } from 'vitest';

const check = vi.hoisted(() => vi.fn());
const filed = vi.hoisted(() => vi.fn());
const detect = vi.hoisted(() => vi.fn());
const grants = vi.hoisted(() => vi.fn(async (_f: string[], h: string[], s: string[]) => [h.map((x) => x.toLowerCase()), s]));
const wsList = vi.hoisted(() => [] as Array<{ id: string; name: string; overlord?: boolean; parent_id?: string | null; panes: { tabs: { id: string }[] }[]; hive?: unknown }>);
const createWorkspace = vi.hoisted(() => vi.fn(async (name: string) => ({ id: 'ws-new', name })));
const setWorkspaceParent = vi.hoisted(() => vi.fn(async () => undefined));
const seedDraft = vi.hoisted(() => vi.fn());

vi.mock('$lib/tauri/commands', () => ({
  followUpRemoteHome: vi.fn(async () => ({ host: null })),
  hiveCheckBriefFiles: vi.fn(async () => undefined),
  hiveCheckWorkerGrants: grants,
  hiveMediaCheckRequested: check,
  hiveDetectTools: detect,
}));
vi.mock('$lib/stores/workspaces.svelte', () => ({
  workspacesStore: {
    get workspaces() { return wsList; },
    createWorkspace,
    setWorkspaceParent,
  },
}));
vi.mock('$lib/stores/terminals.svelte', () => ({ terminalsStore: { getOsc: () => ({ cwd: '/Users/me/app' }) } }));
vi.mock('$lib/stores/agentRequests.svelte', () => ({ agentRequestsStore: { fileHiveProposal: filed } }));
vi.mock('./createDraft', () => ({ createDrafts: { seed: seedDraft }, newGoalProposals: { seed: vi.fn() } }));
vi.mock('$lib/utils/platform', () => ({ isWindows: () => false }));
vi.mock('@tauri-apps/plugin-log', () => ({ info: vi.fn(), warn: vi.fn() }));

import { proposeHive, reviewAsNewHive } from './proposeHive';
import type { HiveProposal } from './proposal';
import type { Tab } from '$lib/tauri/types';

const tab = { id: 't1', name: 'planner' } as unknown as Tab;

beforeEach(() => {
  check.mockReset();
  detect.mockReset();
  filed.mockReset();
  wsList.length = 0;
  createWorkspace.mockClear();
  setWorkspaceParent.mockReset();
  setWorkspaceParent.mockResolvedValue(undefined);
  seedDraft.mockReset();
  filed.mockImplementation(async () => ({ requestId: 'r1' }));
});

describe('proposeHive worker grants', () => {
  it('refuses the agent a grant Create would refuse, so no card is filed that can never succeed', async () => {
    grants.mockRejectedValueOnce(new Error('api.github.com reaches github.com, where this Hive’s repos push'));
    const res = await proposeHive(tab, { goal: 'Ship it', worker_hosts: ['api.github.com'] });
    expect(String(res.error)).toContain('github.com');
    expect(filed).not.toHaveBeenCalled();
  });

  it('files the kept forms, which the card names', async () => {
    const res = await proposeHive(tab, { goal: 'Ship it', worker_hosts: ['API.Example.com'], worker_sockets: ['/tmp/.s.PGSQL.5432'] });
    expect(grants).toHaveBeenCalledWith(['/Users/me/app'], ['API.Example.com'], ['/tmp/.s.PGSQL.5432']);
    expect(filed.mock.calls[0][1].workerHosts).toEqual(['api.example.com']);
    expect(res.worker_hosts).toEqual(['api.example.com']);
  });

  it('asks nothing when the proposal grants nothing', async () => {
    grants.mockClear();
    await proposeHive(tab, { goal: 'Ship it' });
    expect(grants).not.toHaveBeenCalled();
  });
});

describe('proposeHive media', () => {
  it('files the checked ids with the proposal and answers with them', async () => {
    check.mockResolvedValue({ capabilities: ['video', 'music'], dropped: [] });
    const res = await proposeHive(tab, { goal: 'Make a promo', media: ['video', 'music'] });
    expect(check).toHaveBeenCalledWith(['video', 'music']);
    expect(filed.mock.calls[0][1].media).toEqual(['video', 'music']);
    expect(res.media).toEqual(['video', 'music']);
    expect(res).not.toHaveProperty('media_dropped');
    expect(res).not.toHaveProperty('media_note');
  });

  it('names the ids the catalogue dropped, and files only the known ones', async () => {
    check.mockResolvedValue({ capabilities: ['music'], dropped: ['hologram'] });
    const res = await proposeHive(tab, { goal: 'Make a promo', media: ['music', 'hologram'] });
    expect(filed.mock.calls[0][1].media).toEqual(['music']);
    expect(res.media_dropped).toEqual(['hologram']);
    expect(res.media_note).toBe('Not media capabilities, so left out: hologram.');
  });

  it('does not ask the catalogue, or add fields, when no media is passed', async () => {
    const res = await proposeHive(tab, { goal: 'Fix the parser' });
    expect(check).not.toHaveBeenCalled();
    expect(filed.mock.calls[0][1].media).toEqual([]);
    expect(res).not.toHaveProperty('media');
    expect(res).not.toHaveProperty('media_dropped');
    expect(res).not.toHaveProperty('media_note');
  });

  it('still files the proposal when the check fails, applies none, and echoes none of the ids', async () => {
    check.mockRejectedValue(new Error('catalogue gone'));
    const long = 'x'.repeat(500);
    const res = await proposeHive(tab, { goal: 'Make a promo', media: [long, 'video'] });
    expect(filed).toHaveBeenCalledTimes(1);
    expect(filed.mock.calls[0][1].media).toEqual([]);
    expect(res).not.toHaveProperty('media');
    expect(res).not.toHaveProperty('media_dropped');
    expect(String(res.media_note)).toMatch(/couldn't be checked.*not applied/);
    expect(JSON.stringify(res)).not.toContain(long);
  });
});

describe('proposeHive tools', () => {
  it('files the detected tool ids and names the dropped ones', async () => {
    detect.mockResolvedValue([{ id: 'mcp:figma' }, { id: 'cli:brew' }]);
    const res = await proposeHive(tab, { goal: 'Ship', tools: ['mcp:figma', 'mcp:gone', 'cli:brew'] });
    expect(filed.mock.calls[0][1].tools).toEqual(['mcp:figma']);
    expect(res.tools).toEqual(['mcp:figma']);
    expect(res.tools_dropped).toEqual(['mcp:gone', 'cli:brew']);
    expect(res.tools_note).toBe('Not detected on this Mac, so left out: mcp:gone, cli:brew.');
  });

  it('still files the proposal when detection fails, with no tools and a note', async () => {
    detect.mockRejectedValue(new Error('no'));
    const res = await proposeHive(tab, { goal: 'Ship', tools: ['mcp:figma'] });
    expect(filed).toHaveBeenCalledTimes(1);
    expect(filed.mock.calls[0][1].tools).toEqual([]);
    expect(res).not.toHaveProperty('tools');
    expect(String(res.tools_note)).toMatch(/couldn't be detected.*not applied/);
  });

  it('files the hosts and sockets as given and echoes them', async () => {
    const res = await proposeHive(tab, { goal: 'Ship', worker_hosts: ['api.example.com'], worker_sockets: ['/tmp/.s.PGSQL.5432'] });
    expect(filed.mock.calls[0][1]).toMatchObject({ workerHosts: ['api.example.com'], workerSockets: ['/tmp/.s.PGSQL.5432'] });
    expect(res).toMatchObject({ worker_hosts: ['api.example.com'], worker_sockets: ['/tmp/.s.PGSQL.5432'] });
  });
});

describe('proposeHive sidebar nesting & short naming', () => {
  it('records the proposing workspace as parent and strips its prefix from the Hive name', async () => {
    wsList.push({ id: 'ws-xyz', name: 'XYZ', panes: [{ tabs: [{ id: 't1' }] }] });
    const res = await proposeHive(tab, { name: 'XYZ BUILD', goal: 'Build XYZ' });
    expect(filed.mock.calls[0][1]).toMatchObject({ name: 'BUILD', parentWorkspaceId: 'ws-xyz', parentWorkspaceName: 'XYZ' });
    expect(res).toMatchObject({ name: 'BUILD', parent_workspace: 'XYZ' });
  });

  it('walks up to the top-level parent when proposed from a nested workspace', async () => {
    wsList.push(
      { id: 'ws-xyz', name: 'XYZ', panes: [{ tabs: [] }] },
      { id: 'ws-sub', name: 'SUB', parent_id: 'ws-xyz', panes: [{ tabs: [{ id: 't1' }] }] },
    );
    const res = await proposeHive(tab, { name: 'XYZ — Release', goal: 'Cut release' });
    expect(filed.mock.calls[0][1]).toMatchObject({ name: 'Release', parentWorkspaceId: 'ws-xyz', parentWorkspaceName: 'XYZ' });
    expect(res).toMatchObject({ name: 'Release', parent_workspace: 'XYZ' });
  });

  it('leaves proposals from the Overlord workspace top-level without stripping', async () => {
    wsList.push({ id: 'ws-ol', name: 'Overlord', overlord: true, panes: [{ tabs: [{ id: 't1' }] }] });
    const res = await proposeHive(tab, { name: 'Overlord Audit', goal: 'Audit' });
    expect(filed.mock.calls[0][1]).toMatchObject({ name: 'Overlord Audit', parentWorkspaceId: null });
    expect(res).not.toHaveProperty('parent_workspace');
  });

  it('nests the workspace created by reviewAsNewHive under the resolved top-level parent', async () => {
    const dispatchSpy = vi.fn();
    vi.stubGlobal('window', { dispatchEvent: dispatchSpy });
    vi.stubGlobal('CustomEvent', class { constructor(public type: string, public init?: { detail?: unknown }) {} });
    try {
      wsList.push(
        { id: 'ws-top', name: 'TOP', panes: [{ tabs: [] }] },
        { id: 'ws-xyz', name: 'XYZ', parent_id: 'ws-top', panes: [{ tabs: [{ id: 't1' }] }] },
      );
      const p: HiveProposal = {
        fromTabId: 't1', fromLabel: 'planner', name: 'BUILD', goal: 'Build', brief: '', briefFiles: [],
        folders: ['/Users/me/app'], cap: null, workerModel: null, workerEffort: null,
        target: { kind: 'new' }, parentWorkspaceId: 'ws-xyz', parentWorkspaceName: 'XYZ',
      };
      const outcome = await reviewAsNewHive(p);
      expect(createWorkspace).toHaveBeenCalledWith('BUILD');
      // ws-xyz was nested under ws-top since filing → reviewAsNewHive walks up to ws-top.
      expect(setWorkspaceParent).toHaveBeenCalledWith('ws-new', 'ws-top');
      expect(outcome).toEqual({ kind: 'new', parentWorkspaceName: 'TOP' });
      expect(seedDraft).toHaveBeenCalledWith('ws-new', expect.objectContaining({ name: 'BUILD' }));

      // If setWorkspaceParent fails, reviewAsNewHive reports top-level (null) rather than stale parent.
      setWorkspaceParent.mockRejectedValueOnce(new Error('rejected'));
      const fallbackOutcome = await reviewAsNewHive(p);
      expect(fallbackOutcome).toEqual({ kind: 'new', parentWorkspaceName: null });
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
