import { describe, expect, it } from 'vitest';
import { checkProposedTools, nameFromGoal, parseProposal, proposalTarget, proposedToolPicks, resolveParentWorkspace, resolveProposalParent, shortNameForParent } from './proposal';

const from = { tabId: 't1', label: 'planner', ownFolder: '/Users/me/app' };

describe('parseProposal', () => {
  it('needs a goal', () => {
    expect(parseProposal({}, from)).toMatch(/goal is required/);
    expect(parseProposal({ goal: '   ' }, from)).toMatch(/goal is required/);
  });

  it("defaults the folders to the agent's own and the name to the goal", () => {
    const p = parseProposal({ goal: 'Ship the billing page. Then polish.' }, from);
    expect(p).toMatchObject({ name: 'Ship the billing page', folders: ['/Users/me/app'], briefFiles: [], cap: null, workerModel: null });
  });

  it('refuses relative paths and asks for folders when its own is unknown', () => {
    expect(parseProposal({ goal: 'x', brief_files: ['plan.md'] }, from)).toMatch(/absolute/);
    expect(parseProposal({ goal: 'x', folders: ['src'] }, from)).toMatch(/absolute/);
    expect(parseProposal({ goal: 'x' }, { ...from, ownFolder: null })).toMatch(/pass folders/);
  });

  it('keeps the given order, dropping duplicates and blanks', () => {
    const p = parseProposal({ goal: 'x', folders: ['/b', '/a', '/b', ' '], brief_files: ['/p/plan.md', '/p/plan.md'] }, from);
    expect(p).toMatchObject({ folders: ['/b', '/a'], briefFiles: ['/p/plan.md'] });
  });

  it('takes an optional media list of strings, and refuses any other shape', () => {
    expect(parseProposal({ goal: 'x' }, from)).toMatchObject({ media: [] });
    expect(parseProposal({ goal: 'x', media: [' video ', 'music', 'video', ''] }, from)).toMatchObject({ media: ['video', 'music'] });
    expect(parseProposal({ goal: 'x', media: 'video' }, from)).toMatch(/media must be a list of capability ids/);
    expect(parseProposal({ goal: 'x', media: [3] }, from)).toMatch(/media must be a list of capability ids/);
  });

  it('checks the cap, model and effort', () => {
    expect(parseProposal({ goal: 'x', cap: 0 }, from)).toMatch(/cap/);
    expect(parseProposal({ goal: 'x', cap: 2.5 }, from)).toMatch(/cap/);
    expect(parseProposal({ goal: 'x', worker_model: 'gpt' }, from)).toMatch(/worker_model/);
    expect(parseProposal({ goal: 'x', worker_effort: 'huge' }, from)).toMatch(/worker_effort/);
    expect(parseProposal({ goal: 'x', cap: 4, worker_model: 'haiku', worker_effort: 'low' }, from)).toMatchObject({ cap: 4, workerModel: 'haiku', workerEffort: 'low' });
  });

  it('takes the coordinator model and effort, tools, worker hosts and sockets', () => {
    const p = parseProposal({
      goal: 'x', coordinator_model: 'sonnet', coordinator_effort: 'max',
      tools: [' mcp:figma ', 'skill:review', 'mcp:figma'], worker_hosts: ['api.example.com', '*.example.org'],
      worker_sockets: ['/tmp/.s.PGSQL.5432'],
    }, from);
    expect(p).toMatchObject({
      coordinatorModel: 'sonnet', coordinatorEffort: 'max', tools: ['mcp:figma', 'skill:review'],
      workerHosts: ['api.example.com', '*.example.org'], workerSockets: ['/tmp/.s.PGSQL.5432'],
    });
    expect(parseProposal({ goal: 'x' }, from)).toMatchObject({ coordinatorModel: null, coordinatorEffort: null, tools: [], workerHosts: [], workerSockets: [] });
  });

  it('refuses a bad shape for each new field', () => {
    expect(parseProposal({ goal: 'x', coordinator_model: 'gpt' }, from)).toMatch(/coordinator_model/);
    expect(parseProposal({ goal: 'x', coordinator_effort: 'huge' }, from)).toMatch(/coordinator_effort/);
    expect(parseProposal({ goal: 'x', tools: 'mcp:figma' }, from)).toMatch(/tools must be a list of tool ids/);
    expect(parseProposal({ goal: 'x', worker_hosts: [3] }, from)).toMatch(/worker_hosts must be a list of host names/);
    expect(parseProposal({ goal: 'x', worker_hosts: ['api example.com'] }, from)).toMatch(/bare host names/);
    expect(parseProposal({ goal: 'x', worker_sockets: 'x' }, from)).toMatch(/worker_sockets must be a list of socket paths/);
    expect(parseProposal({ goal: 'x', worker_sockets: ['mysql.sock'] }, from)).toMatch(/full paths/);
  });

  it('refuses too many files and a brief over the limit', () => {
    const files = Array.from({ length: 11 }, (_, i) => `/f/${i}.md`);
    expect(parseProposal({ goal: 'x', brief_files: files }, from)).toMatch(/At most 10/);
    expect(parseProposal({ goal: 'x', brief: 'a'.repeat(32_001) }, from)).toMatch(/limit/);
  });
});

describe('proposed tools', () => {
  const detected = [{ id: 'mcp:figma' }, { id: 'cli:ffmpeg' }, { id: 'skill:review' }, { id: 'cli:brew' }];

  it('keeps detected ids and names the rest, setup plumbing included', () => {
    expect(checkProposedTools(['mcp:figma', 'mcp:nope', 'cli:brew', 'skill:review'], detected)).toEqual({ kept: ['mcp:figma', 'skill:review'], dropped: ['mcp:nope', 'cli:brew'] });
  });

  it('adds to the defaults, never replacing them, and says which it added', () => {
    expect(proposedToolPicks(['cli:ffmpeg'], ['mcp:figma', 'cli:ffmpeg', 'mcp:gone'], detected)).toEqual({ tools: ['cli:ffmpeg', 'mcp:figma'], added: ['mcp:figma'] });
    expect(proposedToolPicks(['cli:ffmpeg'], [], detected)).toEqual({ tools: ['cli:ffmpeg'], added: [] });
  });
});

describe('nameFromGoal', () => {
  it('cuts a long first sentence at a word', () => {
    const n = nameFromGoal('Rebuild the onboarding flow so that new users reach their first project in under a minute');
    expect(n.length).toBeLessThanOrEqual(60);
    expect(n.endsWith(' ')).toBe(false);
  });
});

describe('proposalTarget', () => {
  const hive = (id: string, status: string, paths: string[]) => ({ workspaceId: `w-${id}`, name: `Hive ${id}`, hive: { id, status, folders: paths.map((path) => ({ path })) } });

  it('offers a new goal to a done or paused Hive working in the primary folder', () => {
    expect(proposalTarget(['/r/app/'], [hive('a', 'done', ['/r/app'])])).toEqual({ kind: 'new_goal', workspaceId: 'w-a', hiveId: 'a', hiveName: 'Hive a' });
    expect(proposalTarget(['/r/app'], [hive('b', 'paused', ['/r/lib', '/r/app'])])).toMatchObject({ kind: 'new_goal', hiveId: 'b' });
  });

  it('leaves an active Hive alone, and matches the primary folder only', () => {
    expect(proposalTarget(['/r/app'], [hive('a', 'active', ['/r/app'])])).toEqual({ kind: 'new' });
    expect(proposalTarget(['/r/web', '/r/app'], [hive('a', 'done', ['/r/app'])])).toEqual({ kind: 'new' });
    expect(proposalTarget([], [hive('a', 'done', ['/r/app'])])).toEqual({ kind: 'new' });
  });
});

describe('shortNameForParent', () => {
  it('strips a redundant leading parent-workspace prefix across common separators', () => {
    expect(shortNameForParent('XYZ BUILD', 'XYZ')).toBe('BUILD');
    expect(shortNameForParent('xyz build', 'XYZ')).toBe('build');
    expect(shortNameForParent('XYZ - Build', 'XYZ')).toBe('Build');
    expect(shortNameForParent('XYZ — Build', 'XYZ')).toBe('Build');
    expect(shortNameForParent('XYZ: Build', 'XYZ')).toBe('Build');
    expect(shortNameForParent('XYZ / Build', 'XYZ')).toBe('Build');
    expect(shortNameForParent('XYZ · Build', 'XYZ')).toBe('Build');
    expect(shortNameForParent('XYZ-BUILD', 'XYZ')).toBe('BUILD');
    expect(shortNameForParent('My App — Auth Rewrite', 'My App')).toBe('Auth Rewrite');
  });

  it('preserves names when there is no separator boundary, no parent, or nothing slugifiable left', () => {
    expect(shortNameForParent('XYZ', 'XYZ')).toBe('XYZ');
    expect(shortNameForParent('XYZ - ', 'XYZ')).toBe('XYZ -');
    expect(shortNameForParent('XYZ — 日本語', 'XYZ')).toBe('XYZ — 日本語');
    expect(shortNameForParent('XYZPro Build', 'XYZ')).toBe('XYZPro Build');
    expect(shortNameForParent("XYZ's Docs", 'XYZ')).toBe("XYZ's Docs");
    expect(shortNameForParent('Build XYZ', 'XYZ')).toBe('Build XYZ');
    expect(shortNameForParent('XYZ BUILD', null)).toBe('XYZ BUILD');
  });

  it('strips the parent prefix from a long goal before applying the 60-character limit, and keeps a valid slug on overflow', () => {
    const p = parseProposal(
      { goal: 'My Long Project Name: rebuild the onboarding flow so users reach their first project fast' },
      { ...from, parentWorkspace: { id: 'w-1', name: 'My Long Project Name' } },
    );
    expect(p).toMatchObject({ name: 'rebuild the onboarding flow so users reach their first' });
    const nonAsciiOverflow = parseProposal(
      { name: `XYZ ${'日'.repeat(60)} build`, goal: 'Translate' },
      { ...from, parentWorkspace: { id: 'w-2', name: 'XYZ' } },
    );
    expect(typeof nonAsciiOverflow === 'object' && nonAsciiOverflow.name.startsWith('XYZ ')).toBe(true);
  });
});

describe('resolveParentWorkspace & resolveProposalParent', () => {
  const workspaces = [
    { id: 'w-xyz', name: 'XYZ', panes: [{ tabs: [{ id: 't-top' }] }] },
    { id: 'w-sub', name: 'SUB', parent_id: 'w-xyz', panes: [{ tabs: [{ id: 't-child' }] }] },
    { id: 'w-overlord', name: 'Overlord', overlord: true, panes: [{ tabs: [{ id: 't-ol' }] }] },
    { id: 'w-dangling', name: 'Dangling', parent_id: 'w-gone', panes: [{ tabs: [{ id: 't-dang' }] }] },
    { id: 'w-deep', name: 'Deep', parent_id: 'w-sub', panes: [{ tabs: [{ id: 't-deep' }] }] },
  ];

  it('returns the proposing top-level workspace or walks up one level from a nested child', () => {
    expect(resolveProposalParent(workspaces, 't-top')).toEqual({ id: 'w-xyz', name: 'XYZ' });
    expect(resolveProposalParent(workspaces, 't-child')).toEqual({ id: 'w-xyz', name: 'XYZ' });
    expect(resolveProposalParent(workspaces, 't-dang')).toEqual({ id: 'w-dangling', name: 'Dangling' });
  });

  it('returns null for Overlord, unknown tabs, and deeper chains', () => {
    expect(resolveProposalParent(workspaces, 't-ol')).toBeNull();
    expect(resolveProposalParent(workspaces, 't-missing')).toBeNull();
    expect(resolveProposalParent(workspaces, 't-deep')).toBeNull();
    expect(resolveParentWorkspace(workspaces, 'w-overlord')).toBeNull();
  });

  it('strips the parent prefix and records parent metadata in parseProposal', () => {
    const p = parseProposal(
      { name: 'XYZ BUILD', goal: 'Ship the build' },
      { ...from, parentWorkspace: { id: 'w-xyz', name: 'XYZ' } },
    );
    expect(p).toMatchObject({ name: 'BUILD', parentWorkspaceId: 'w-xyz', parentWorkspaceName: 'XYZ' });
  });
});
