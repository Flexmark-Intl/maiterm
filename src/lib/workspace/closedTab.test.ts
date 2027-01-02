import { readFileSync } from 'node:fs';
import { describe, expect, it, vi } from 'vitest';
import type { Tab } from '$lib/tauri/types';
import { settleClosedTab, type ClosedTabSteps } from './closedTab';

const tab = (over: Partial<Tab> = {}) => ({ id: 't1', tab_type: 'terminal', notes: null, notes_mode: null, ...over }) as Tab;

function steps() {
  return {
    leaveAgents: vi.fn(),
    releaseTasks: vi.fn(),
    logFollowUps: vi.fn(),
    rejectDiff: vi.fn(),
    keepNotes: vi.fn(async () => {}),
  } satisfies ClosedTabSteps;
}

describe('settleClosedTab', () => {
  it('keeps the notes, in their mode', async () => {
    const s = steps();
    await settleClosedTab(tab({ notes: 'remember', notes_mode: 'preview' }), s);
    expect(s.keepNotes).toHaveBeenCalledExactlyOnceWith('remember', 'preview');
  });

  it('makes no workspace note out of blank notes, or when the human switched it off', async () => {
    const s = steps();
    await settleClosedTab(tab({ notes: '  \n' }), s);
    expect(s.keepNotes).not.toHaveBeenCalled();
    await expect(settleClosedTab(tab({ notes: 'gone' }), { ...s, keepNotes: null })).resolves.toBeUndefined();
  });

  it('leaves its agents and gives back its tasks', async () => {
    const s = steps();
    await settleClosedTab(tab(), s);
    expect(s.leaveAgents).toHaveBeenCalledWith('t1');
    expect(s.releaseTasks).toHaveBeenCalledWith('t1');
    expect(s.logFollowUps).toHaveBeenCalledOnce();
    expect(s.rejectDiff).not.toHaveBeenCalled();
  });

  it('answers a diff that was still waiting', async () => {
    const s = steps();
    await settleClosedTab(tab({ tab_type: 'diff', diff_context: { request_id: 'r1' } as Tab['diff_context'] }), s);
    expect(s.rejectDiff).toHaveBeenCalledWith('r1');
  });

  // The store can't be loaded here, so hold its two closing paths to this by their source.
  it('is what closing a tab and closing a pane both run', () => {
    const src = readFileSync('src/lib/stores/workspaces.svelte.ts', 'utf8');
    const body = (name: string) => {
      const from = src.indexOf(`    async ${name}(`);
      return src.slice(from, src.indexOf('\n    },\n', from));
    };
    for (const name of ['deleteTab', 'deletePane']) {
      // And only once Rust has agreed to close it.
      expect(body(name), name).toMatch(/await commands\.delete(Tab|Pane)\([\s\S]*settleClosed\(/);
    }
  });
});
