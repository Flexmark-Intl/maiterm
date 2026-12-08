import { describe, expect, it } from 'vitest';
import {
  appendNote,
  blocking,
  coerceStatus,
  TASK_NOTE_CAP,
  effectiveStatus,
  explainBlocked,
  FLOW_STATUSES,
  isDropped,
  isInFlight,
  isParked,
  isDelegation,
  isRetired,
  resolveBlockers,
  resolveEdges,
  normalizeWorkstreamName,
  findDuplicate,
  findImportedDuplicate,
  hasUnmetDeps,
  makeTask,
  normalizeTitle,
  statusFromAgent,
  TASK_STATUSES,
  BLOCKER_OPTION_CAP,
  answerBlocker,
  dismissBlocker,
  DISMISSED_NOTE,
  parseBlocker,
  taskTextParts,
  transferTabTasks,
  settleBlocker,
  agentTaskWriteRefusal,
  agentTaskDeleteRefusal,
  isBudgetQuestion,
  isReservedTaskTitle,
  runPlace,
} from './model';
import type { Task } from '$lib/tauri/types';

describe('a blocker says what a Blocked task is waiting for', () => {
  const ok = (raw: Parameters<typeof parseBlocker>[0]) => {
    const r = parseBlocker(raw, 'agent', '2026-09-27T00:00:00Z');
    if (!r.ok) throw new Error(r.detail);
    return r.blocker;
  };
  const refused = (raw: Parameters<typeof parseBlocker>[0]) => {
    const r = parseBlocker(raw, 'agent');
    expect(r.ok).toBe(false);
    return r.ok ? '' : r.detail;
  };

  it('takes a decision with options and trims what it keeps', () => {
    const b = ok({ kind: 'decision', question: ' Deploy now? ', options: [{ label: 'Yes', recommended: true }, { label: ' No ', detail: '' }] });
    expect(b).toEqual({
      kind: 'decision', question: 'Deploy now?',
      options: [{ label: 'Yes', recommended: true }, { label: 'No' }],
      asked_at: '2026-09-27T00:00:00Z', asked_by: 'agent',
    });
  });

  it('takes run_in only on an action with a command, and leaves resolving it to the caller', () => {
    expect(refused({ kind: 'decision', question: 'Which?', run_in: 'Live OPS' })).toMatch(/run_in/);
    expect(refused({ kind: 'action', question: 'Do it', run_in: 'Live OPS' })).toMatch(/run_in/);
    // The name is the caller's to turn into a tab id: parseBlocker never stores it.
    expect(ok({ kind: 'action', question: 'Run it', command: '! make', run_in: 'Live OPS' }).run_in).toBeUndefined();
  });

  it('refuses a dependency with a pointer to block_on', () => {
    expect(refused({ kind: 'dependency', question: 'x' })).toMatch(/block_on/);
  });

  it('refuses what would put a question in the wrong place', () => {
    refused({ kind: 'urgent', question: 'x' });
    refused({ kind: 'decision', question: '  ' });
    refused({ kind: 'external', question: 'CI', options: [{ label: 'a' }] });
    refused({ kind: 'decision', question: 'x', command: 'sudo true' });
    refused({ kind: 'decision', question: 'x', options: [{ label: '' }] });
    refused({ kind: 'decision', question: 'x', options: Array.from({ length: BLOCKER_OPTION_CAP + 1 }, (_, i) => ({ label: `o${i}` })) });
  });

  it('shows a task an agent named by its id as that task', () => {
    const tasks = [{ id: 'c8197575-b4c8-471a-a79d-b49ca89d6d48', title: 'Retire action 9', status: 'todo' as const }];
    const show = (s: string) => taskTextParts(s, tasks).map((p) => ('task' in p ? `“${p.task.title}”` : p.text)).join('');
    expect(show('Board c8197575: retire?')).toBe('Board “Retire action 9”: retire?');
    expect(show('wait on C8197575-B4C8.')).toBe('wait on “Retire action 9”.');
    // Not a task, too short, or part of a longer word: left alone. Same cases as board.rs.
    expect(show('revert c88d0e3cf, c81975, xc8197575')).toBe('revert c88d0e3cf, “Retire action 9”, xc8197575');
    expect(show('c8197')).toBe('c8197');
    expect(taskTextParts('Board c8197575', [])).toEqual([{ text: 'Board c8197575' }]);
  });

  it('takes an action with its command', () => {
    expect(ok({ kind: 'action', question: 'Run it', command: 'sudo mdutil -i off /V' }).command).toBe('sudo mdutil -i off /V');
  });

  it('files a new task straight into Blocked and logs the question', () => {
    const t = makeTask({ title: 'Deploy', status: 'todo', blocker: ok({ kind: 'decision', question: 'Deploy now?' }) }, '2026-09-27T00:00:00Z');
    expect(t.status).toBe('blocked');
    expect(t.notes?.[0].text).toBe('Waiting on your decision: Deploy now?');
  });

  describe('answering', () => {
    const at = '2026-09-27T00:00:00Z';
    const withBlocker = (raw: Parameters<typeof parseBlocker>[0]) =>
      ({ ...task({ title: 'Relay', status: 'blocked' }), id: 't1', blocker: ok(raw) });
    const decision = withBlocker({ kind: 'decision', question: 'Deploy now?', options: [{ label: 'Deploy now' }, { label: 'Wait' }] });

    it('delivers the chosen option with the question it answers', () => {
      const r = answerBlocker(decision, { asked_at: at, option: 1, text: 'after the release' });
      expect(r).toMatchObject({ ok: true, note: 'Decided: Wait (after the release)' });
      if (r.ok) expect(r.message).toContain('Question: Deploy now?\nAnswer: Wait\nafter the release');
    });

    it('refuses an answer to a question the agent has since replaced', () => {
      expect(answerBlocker(decision, { asked_at: '2026-09-26T00:00:00Z', option: 0 })).toMatchObject({ ok: false, reason: 'stale' });
    });

    it('refuses an option that was not offered, and an empty decision', () => {
      expect(answerBlocker(decision, { asked_at: at, option: 5 })).toMatchObject({ ok: false, reason: 'bad_answer' });
      expect(answerBlocker(decision, { asked_at: at, text: '  ' })).toMatchObject({ ok: false, reason: 'bad_answer' });
    });

    it('dismisses the question on screen, and only that one', () => {
      expect(dismissBlocker(decision, at)).toEqual({ ok: true, note: DISMISSED_NOTE });
      expect(dismissBlocker(decision, '2026-09-26T00:00:00Z').ok).toBe(false);
      expect(dismissBlocker({ ...decision, status: 'active' }, at).ok).toBe(false);
    });

    it('takes free text for a decision without options', () => {
      const free = withBlocker({ kind: 'decision', question: 'Which port?' });
      expect(answerBlocker(free, { asked_at: at, text: '8443' })).toMatchObject({ ok: true, note: 'Decided: 8443' });
    });

    it('marks an action done with no answer needed', () => {
      const act = withBlocker({ kind: 'action', question: 'Run sudo mdutil', command: 'sudo mdutil -i off /V' });
      const r = answerBlocker(act, { asked_at: at });
      expect(r).toMatchObject({ ok: true, note: 'Done by the human' });
      if (r.ok) expect(r.message).toContain('The human has done what');
    });

    it('reads words given with an action as an answer, never as done', () => {
      const act = withBlocker({ kind: 'action', question: 'Set allowLocalBinding to true' });
      const r = answerBlocker(act, { asked_at: at, text: 'no, can’t' });
      expect(r).toMatchObject({ ok: true, note: 'Answered by the human: no, can’t' });
      if (r.ok) {
        expect(r.message).toContain('The human answered: no, can’t');
        expect(r.message).not.toContain('has done');
      }
    });

    it('refuses a task that has moved on', () => {
      expect(answerBlocker({ ...decision, status: 'active' }, { asked_at: at, option: 0 })).toMatchObject({ ok: false, reason: 'no_blocker' });
    });

    describe('a pick-several decision', () => {
      const several = withBlocker({
        kind: 'decision',
        question: 'Which of these landing-page changes should I make?',
        pick: 'many',
        options: [{ label: 'Reword the question', recommended: true }, { label: 'Lazy-load reviews', recommended: true }, { label: 'Edit the catalog' }],
      });

      it('names every option as done or not', () => {
        const r = answerBlocker(several, { asked_at: at, options: [0, 1], text: 'keep the old copy in git' });
        expect(r).toMatchObject({ ok: true, note: 'Decided: do Reword the question; Lazy-load reviews. Not: Edit the catalog (keep the old copy in git)' });
        if (r.ok) {
          expect(r.message).toContain('Do these:\n- Reword the question\n- Lazy-load reviews\nNot these:\n- Edit the catalog');
          expect(r.message).toContain('They added: keep the old copy in git');
        }
      });

      it('takes none of them as an answer', () => {
        const r = answerBlocker(several, { asked_at: at, options: [] });
        expect(r).toMatchObject({ ok: true });
        if (r.ok) expect(r.message).toContain('None of them.');
      });

      it('takes words alone (an older phone answers so)', () => {
        expect(answerBlocker(several, { asked_at: at, text: 'only the first' })).toMatchObject({ ok: true, note: 'Decided: only the first' });
      });

      it('refuses a single pick, a bad index, a repeat, and several picks on a pick-one question', () => {
        expect(answerBlocker(several, { asked_at: at, option: 0 })).toMatchObject({ ok: false, reason: 'bad_answer' });
        expect(answerBlocker(several, { asked_at: at, options: [3] })).toMatchObject({ ok: false, reason: 'bad_answer' });
        expect(answerBlocker(several, { asked_at: at, options: [0, 0] })).toMatchObject({ ok: false, reason: 'bad_answer' });
        expect(answerBlocker(decision, { asked_at: at, options: [0] })).toMatchObject({ ok: false, reason: 'bad_answer' });
      });
    });
  });

  describe('a question that does the other fields’ job is refused', () => {
    it('refuses a decision question that lists its own choices', () => {
      expect(refused({ kind: 'decision', question: 'Which? (a) reword it; (b) lazy-load the reviews' })).toContain('options');
      expect(refused({ kind: 'decision', question: 'Pick (1) Redis or (2) Postgres' })).toContain('options');
    });

    it('keeps a question that only calls functions', () => {
      expect(ok({ kind: 'decision', question: 'Should foo(a) call bar(b) first?' }).question).toContain('foo(a)');
      expect(ok({ kind: 'decision', question: 'Is `x(i)` the same as y (2)?' }).question).toContain('x(i)');
    });

    it('refuses a question over the length limit, and keeps ordinary ones', () => {
      expect(refused({ kind: 'external', question: 'x'.repeat(201) })).toContain('context');
      expect(ok({ kind: 'decision', question: 'Deploy the relay to production now? (it is Friday)' }).question).toContain('Friday');
    });

    it('takes pick: many only on a decision with two or more options', () => {
      expect(ok({ kind: 'decision', question: 'Which?', pick: 'many', options: [{ label: 'A' }, { label: 'B' }] }).pick).toBe('many');
      expect(ok({ kind: 'decision', question: 'Which?', pick: 'one', options: [{ label: 'A' }, { label: 'B' }] }).pick).toBeUndefined();
      expect(refused({ kind: 'decision', question: 'Which?', pick: 'many', options: [{ label: 'A' }] })).toContain('two options');
      expect(refused({ kind: 'decision', question: 'Which?', pick: 'some' })).toContain('"many"');
    });
  });

  it('lives only in the blocked lane', () => {
    const t = { ...task({ status: 'blocked' }), blocker: ok({ kind: 'external', question: 'Review' }) };
    expect(settleBlocker(t)).toBe(t);
    for (const status of TASK_STATUSES.filter((s) => s !== 'blocked')) {
      expect(settleBlocker({ ...t, status }).blocker).toBeNull();
    }
  });
});

/** Build a task the way the store does, so `normalized_title` matches `title` unless a
 *  test deliberately overrides it (the legacy-row case below). */
const task = (over: Partial<Task> = {}): Task => {
  const base = makeTask({ title: over.title ?? 'x', tab_id: over.tab_id, status: over.status });
  return { ...base, ...over, normalized_title: over.normalized_title ?? base.normalized_title };
};

describe('normalizeTitle', () => {
  it('collapses the cosmetic drift agents produce when restating a task', () => {
    for (const input of ['Add auth guard', 'add auth guard', '  Add   auth  guard ', 'Add auth guard.', 'ADD AUTH GUARD:']) {
      expect(normalizeTitle(input)).toBe('add auth guard');
    }
  });

  it('agrees with the Rust normalizer on the whitespace both languages get wrong', () => {
    // U+0085 NEL: whitespace to Rust, not to JS's \s. U+FEFF BOM: the reverse.
    // Both must collapse, or a pasted title re-duplicates on every restart.
    expect(normalizeTitle('a\u0085b')).toBe('a b');
    expect(normalizeTitle('a\uFEFFb')).toBe('a b');
    expect(normalizeTitle('\uFEFFAdd auth guard')).toBe('add auth guard');
    expect(normalizeTitle('ab\u0085')).toBe('ab');
    expect(normalizeTitle('ab\uFEFF')).toBe('ab');
  });

  it('strips a trailing separator left behind after collapsing', () => {
    expect(normalizeTitle('Add auth guard .')).toBe('add auth guard');
  });

  it('keeps genuinely different titles apart', () => {
    expect(normalizeTitle('Add auth guard')).not.toBe(normalizeTitle('Add auth guards'));
    // Only trailing separators are trimmed — interior punctuation carries meaning.
    expect(normalizeTitle('Fix v1.2 parser')).toBe('fix v1.2 parser');
  });
});

describe('findDuplicate', () => {
  it('matches on normalized title so a re-primed agent does not duplicate its list', () => {
    const list = [task({ title: 'Write the tests', tab_id: 'a' })];
    expect(findDuplicate(list, 'write the tests.', 'a')).toBeDefined();
  });

  it('is scoped per tab — two agents may each own the same-titled task', () => {
    const list = [task({ title: 'Write the tests', tab_id: 'a' })];
    expect(findDuplicate(list, 'Write the tests', 'b')).toBeUndefined();
  });

  it('treats undefined and null assignees as the same backlog lane', () => {
    const list = [task({ title: 'Ship it', tab_id: null })];
    expect(findDuplicate(list, 'Ship it', undefined)).toBeDefined();
  });

  it('falls back to hashing the title when normalized_title was never stored', () => {
    const list = [task({ title: 'Legacy row', tab_id: 'a', normalized_title: '' })];
    expect(findDuplicate(list, 'legacy row', 'a')).toBeDefined();
  });
});

describe('findDuplicate — reclaiming work after a tab id change', () => {
  it('reclaims an unassigned row so a reloaded tab does not duplicate its whole list', () => {
    // A reload is duplicate-then-close: the replacement tab has a new id, and the closing
    // tab released its tasks to the backlog.
    const released = task({ title: 'Wire the parser', tab_id: null, status: 'active' });
    expect(findDuplicate([released], 'Wire the parser', 'new-tab-id')?.id).toBe(released.id);
  });

  it('will not resurrect a finished backlog task for a new claimant', () => {
    const done = task({ title: 'Wire the parser', tab_id: null, status: 'done' });
    expect(findDuplicate([done], 'Wire the parser', 'new-tab-id')).toBeUndefined();
  });

  it('prefers the caller\'s own row over an unassigned one with the same title', () => {
    const backlog = task({ id: 'b', title: 'Ship it', tab_id: null, status: 'active' });
    const mine = task({ id: 'm', title: 'Ship it', tab_id: 'a', status: 'active' });
    expect(findDuplicate([backlog, mine], 'Ship it', 'a')?.id).toBe('m');
  });

  it('does not let an unassigned create claim another tab\'s row', () => {
    const theirs = task({ title: 'Ship it', tab_id: 'other', status: 'active' });
    expect(findDuplicate([theirs], 'Ship it', null)).toBeUndefined();
  });
});

describe('findDuplicate — what the unassigned fallback must NOT do', () => {
  it('never matches a row still tagged to a live tab', () => {
    // Reload remaps ids directly (tasksStore.remapTab); the backlog fallback exists only
    // for genuinely closed tabs, and must not let one tab adopt another's active work.
    const theirs = task({ title: 'Wire the parser', tab_id: 'T1', status: 'active' });
    expect(findDuplicate([theirs], 'Wire the parser', 'T2')).toBeUndefined();
  });

  it('matches by normalized title, so cosmetic drift still reclaims', () => {
    const released = task({ title: 'Wire the parser', tab_id: null, status: 'active' });
    expect(findDuplicate([released], 'wire  the parser.', 'T2')?.id).toBe(released.id);
  });
});

describe('the backlog is a parking lot, not a to-do list', () => {
  it('starts new work in todo, never in the parking lot', () => {
    // If new tasks defaulted to backlog it would be an inbox, and everything that exempts
    // backlog from staleness would silently hide live work.
    expect(makeTask({ title: 'x' }).status).toBe('todo');
    expect(coerceStatus(undefined)).toBe('todo');
    expect(coerceStatus('nonsense')).toBe('todo');
  });

  it("maps a runtime's not-started state to todo, not backlog", () => {
    expect(statusFromAgent('pending')).toBe('todo');
    // ...but an explicit backlog is honoured: the agent meant to shelve it.
    expect(statusFromAgent('backlog')).toBe('backlog');
  });

  it('treats parked work as neither finished nor in flight', () => {
    expect(isParked('backlog')).toBe(true);
    expect(isParked('todo')).toBe(false);
    expect(isInFlight(task({ status: 'backlog' }))).toBe(false);
    expect(isInFlight(task({ status: 'done' }))).toBe(false);
    expect(isInFlight(task({ status: 'todo' }))).toBe(true);
  });

  it('orders the flow with backlog leftmost, so parking is a move backwards', () => {
    expect(FLOW_STATUSES).toEqual(['backlog', 'todo', 'active', 'blocked', 'review', 'done']);
    // Every lane is the flow plus the retraction lane, in that order — the board renders
    // TASK_STATUSES, the steppers walk FLOW_STATUSES, and Dropped sits past Done.
    expect(TASK_STATUSES).toEqual([...FLOW_STATUSES, 'dropped']);
  });
});

describe('dropped is retracted work, not a seventh flavour of done', () => {
  it('does NOT satisfy a dependent — retracting a prerequisite is not doing it', () => {
    const blocker = task({ id: 'b', title: 'migrate schema', status: 'dropped' });
    const dependent = task({ id: 'd', title: 'backfill rows', blocked_by: ['b'] });
    const all = [blocker, dependent];
    expect(hasUnmetDeps(dependent, all)).toBe(true);
    expect(effectiveStatus(dependent, all)).toBe('blocked');
  });

  it('is the difference between retracting a blocker and closing it out', () => {
    const dependent = task({ id: 'd', title: 'backfill rows', blocked_by: ['b'] });
    const done = [task({ id: 'b', title: 'migrate schema', status: 'done' }), dependent];
    // The same edge, the same dependent — only the blocker's lane differs.
    expect(hasUnmetDeps(dependent, done)).toBe(false);
  });

  it('counts as retired but never as in flight or parked', () => {
    expect(isRetired('dropped')).toBe(true);
    expect(isRetired('done')).toBe(true);
    expect(isParked('dropped')).toBe(false);
    expect(isInFlight(task({ status: 'dropped' }))).toBe(false);
  });

  it('short-circuits effectiveStatus, so a retracted row never renders as blocked', () => {
    // Without the short-circuit a dropped task holding an unfinished prerequisite lands in
    // BLOCKED — the one lane that means the opposite of retired.
    const t = task({ id: 'd', status: 'dropped', blocked_by: ['missing'] });
    const all = [t, task({ id: 'missing', status: 'active' })];
    expect(effectiveStatus(all[0], all)).toBe('dropped');
  });

  it('is a lane but not a step in the flow', () => {
    expect(TASK_STATUSES).toContain('dropped');
    expect(FLOW_STATUSES).not.toContain('dropped');
    // One click past DONE must not mean "this should never have existed".
    expect(FLOW_STATUSES[FLOW_STATUSES.length - 1]).toBe('done');
  });

  it('maps the spellings runtimes actually use for a retraction', () => {
    for (const s of ['dropped', 'cancelled', 'canceled', 'abandoned']) {
      expect(statusFromAgent(s)).toBe('dropped');
      expect(coerceStatus(s)).toBe('dropped');
    }
  });

  it('will not be resurrected by a tab restating its title', () => {
    // Same guard `done` has, and it matters more here: reclaiming a dropped row puts back
    // exactly the work somebody decided against.
    const list = [task({ id: 'x', title: 'add auth guard', tab_id: null, status: 'dropped' })];
    expect(findDuplicate(list, 'add auth guard', 'tab-1')).toBeUndefined();
    expect(findImportedDuplicate(list, 'add auth guard', 'tab-1')).toBeUndefined();
  });

  it('is not swept up by the parked exemptions', () => {
    expect(isDropped('backlog')).toBe(false);
    expect(isDropped('dropped')).toBe(true);
  });
});

describe('blockers are legible, not raw ids', () => {
  it('names each blocker and says whether it is actually holding things up', () => {
    const all = [
      task({ id: 'a', title: 'migrate schema', status: 'done' }),
      task({ id: 'b', title: 'ship the API', status: 'active' }),
      task({ id: 'c', title: 'backfill', blocked_by: ['a', 'b'] }),
    ];
    expect(resolveBlockers(all[2], all)).toEqual([
      { id: 'a', title: 'migrate schema', status: 'done', state: 'met' },
      { id: 'b', title: 'ship the API', status: 'active', state: 'waiting' },
    ]);
  });

  it('names a parked prerequisite and the archived tab holding it', () => {
    // `Tab.archived_tasks` is off every list the tools read, so this arrived as a bare id
    // resolving to nothing — an agent told it was waiting on something invisible. The tab
    // id is what makes it actionable: restoreArchivedTab takes one.
    const t = task({ id: 'c', blocked_by: ['parked'] });
    const [b] = resolveBlockers(t, [t], new Set(['parked']), () => ({
      title: 'migrate schema',
      status: 'active',
      tab_id: 'tab-db',
      tab_name: 'db-work',
    }));
    expect(b).toEqual({
      id: 'parked',
      title: 'migrate schema',
      status: 'active',
      state: 'parked',
      parked_with: { tab_id: 'tab-db', tab_name: 'db-work' },
    });
  });

  it('tells a deleted prerequisite from one parked with an archived tab', () => {
    const t = task({ id: 'c', blocked_by: ['gone', 'parked'] });
    const resolved = resolveBlockers(t, [t], new Set(['parked']));
    expect(resolved.map((r) => r.state)).toEqual(['gone', 'parked']);
    // Same line hasUnmetDeps draws: gone does not block, parked does.
    expect(hasUnmetDeps(t, [t], new Set(['parked']))).toBe(true);
    expect(hasUnmetDeps(task({ id: 'c', blocked_by: ['gone'] }), [t])).toBe(false);
  });

  it('reports the reverse edge — who was waiting on this one', () => {
    const done = task({ id: 'a', title: 'migrate schema' });
    const all = [done, task({ id: 'b', blocked_by: ['a'] }), task({ id: 'c', blocked_by: ['a', 'b'] }), task({ id: 'd' })];
    expect(blocking(done, all).map((t) => t.id)).toEqual(['b', 'c']);
    expect(blocking(all[3], all)).toEqual([]);
  });

  it('never reports a task as blocking itself', () => {
    const self = task({ id: 'a', blocked_by: ['a'] });
    expect(blocking(self, [self])).toEqual([]);
  });
});

describe('a hand-off is the NET change of owner, not each write', () => {
  const ME = 'tab-me';

  it('is a delegation when the row ends on a different tab', () => {
    expect(isDelegation('tab-a', 'tab-b', ME)).toBe(true);
    expect(isDelegation(null, 'tab-b', ME)).toBe(true);
  });

  it('is not a delegation when the owner did not change', () => {
    // The batch `[{T→B}, {T→original}]` nets to this. Announcing it raised a card asking
    // the supervisor to consider driving a tab about work it already held — and made the
    // batch path disagree with the single update `{T→original}`, which announces nothing.
    expect(isDelegation('tab-a', 'tab-a', ME)).toBe(false);
  });

  it('is not a delegation when the row was released', () => {
    // `[{T→B}, {T→null}]`. The row is in the unclaimed pile; there is nobody to notify,
    // and a receipt naming B would say it "shows on its task panel" when it shows nowhere.
    expect(isDelegation('tab-a', null, ME)).toBe(false);
    expect(isDelegation(null, null, ME)).toBe(false);
  });

  it('is not a delegation when you claim it for yourself', () => {
    expect(isDelegation('tab-a', ME, ME)).toBe(false);
    expect(isDelegation(null, ME, ME)).toBe(false);
  });
});

describe('dependency edits refuse the edges that would lie', () => {
  const known = (ids: string[]) => (id: string) => ids.includes(id);

  it('applies blocked_by as the base with block_on/unblock_from on top', () => {
    const r = resolveEdges('t', ['a'], { blocked_by: ['a', 'b'], block_on: ['c'], unblock_from: ['a'] }, known(['a', 'b', 'c']));
    expect(r).toEqual({ ok: true, edges: ['b', 'c'] });
  });

  it('carries the current set when blocked_by is absent', () => {
    const r = resolveEdges('t', ['a'], { block_on: ['b'] }, known(['a', 'b']));
    expect(r.ok && r.edges).toEqual(['a', 'b']);
  });

  it('refuses a self-edge through blocked_by, not only block_on', () => {
    // The sibling field was the bypass: checking only block_on let `blocked_by: [self]`
    // record the exact edge the refusal exists to stop — and that one cannot be undone
    // from any human surface, since every control on a dependency-blocked row is disabled.
    expect(resolveEdges('t', [], { block_on: ['t'] }, known(['t']))).toMatchObject({ ok: false, reason: 'self_dependency' });
    expect(resolveEdges('t', [], { blocked_by: ['t'] }, known(['t']))).toMatchObject({ ok: false, reason: 'self_dependency' });
  });

  it('refuses an id that resolves to nothing, through either field', () => {
    // An unresolvable id counts as MET, so accepting it records a dependency that silently
    // does nothing while reading back as real.
    expect(resolveEdges('t', [], { block_on: ['ghost'] }, known([]))).toEqual({ ok: false, reason: 'unknown_blocker', bad: ['ghost'] });
    expect(resolveEdges('t', [], { blocked_by: ['ghost'] }, known([]))).toEqual({ ok: false, reason: 'unknown_blocker', bad: ['ghost'] });
  });

  it('does NOT re-validate an edge merely carried over, so unblock_from can repair a row', () => {
    // The escape hatch for a row that already holds a bad edge. Validating carried edges
    // would refuse the repair and wedge the row permanently.
    expect(resolveEdges('t', ['ghost'], { unblock_from: ['ghost'] }, known([]))).toEqual({ ok: true, edges: [] });
    expect(resolveEdges('t', ['t'], { unblock_from: ['t'] }, known([]))).toEqual({ ok: true, edges: [] });
  });

  it('accepts a parked prerequisite, which exists but is off the list', () => {
    expect(resolveEdges('t', [], { block_on: ['parked'] }, known(['parked']))).toEqual({ ok: true, edges: ['parked'] });
  });
});

describe('the progress log is append-only and bounded', () => {
  it('appends oldest-first without touching the spec', () => {
    const t = task({ title: 'migrate schema', detail: 'the spec' });
    const notes = appendNote(t, 'waiting on the staging dump', 'agent', '2026-09-10T10:00:00Z');
    expect(notes).toEqual([{ at: '2026-09-10T10:00:00Z', text: 'waiting on the staging dump', by: 'agent' }]);
    // The whole reason this is not a `detail` rewrite.
    expect(t.detail).toBe('the spec');
  });

  it('never mutates the row it appends to', () => {
    // Every writer here commits WHOLE lists; a vector mutated in place on a $state row
    // persists from one surface while another still holds the pre-append copy.
    const t = task({ notes: [{ at: 'a', text: 'one', by: 'human' }] });
    appendNote(t, 'two', 'agent');
    expect(t.notes).toHaveLength(1);
  });

  it('keeps the newest CAP entries, dropping from the front', () => {
    let t = task();
    for (let i = 0; i < TASK_NOTE_CAP + 5; i++) t = { ...t, notes: appendNote(t, `note ${i}`, 'agent') };
    expect(t.notes).toHaveLength(TASK_NOTE_CAP);
    expect(t.notes![0].text).toBe('note 5');
    expect(t.notes![TASK_NOTE_CAP - 1].text).toBe(`note ${TASK_NOTE_CAP + 4}`);
  });

  it('starts every task with an empty log rather than an absent one', () => {
    expect(makeTask({ title: 'x' }).notes).toEqual([]);
  });
});

describe('workstream names', () => {
  it('dedups the spellings one agent will produce for one job', () => {
    for (const name of ['Auth refactor', 'auth refactor', '  Auth   Refactor ', 'Auth refactor.']) {
      expect(normalizeWorkstreamName(name)).toBe('auth refactor');
    }
  });
});

describe('dedup survives an agent changing how it groups its work', () => {
  it('adopts a loose row when the same title is re-sent under a workstream', () => {
    // The priming asks agents to name their jobs, and initSession fires on every compact,
    // so a list recorded loose and re-sent grouped is the expected flip — not an edge case.
    const loose = task({ title: 'Wire the parser', tab_id: 'T1', workstream_id: null });
    expect(findDuplicate([loose], 'Wire the parser', 'T1', 'ws-auth')?.id).toBe(loose.id);
  });

  it('reuses a grouped row when the same title is re-sent loose', () => {
    const grouped = task({ title: 'Wire the parser', tab_id: 'T1', workstream_id: 'ws-auth' });
    expect(findDuplicate([grouped], 'Wire the parser', 'T1', null)?.id).toBe(grouped.id);
  });

  it('refuses to guess when the title exists in several jobs', () => {
    // Merging these would silently collapse two genuinely different pieces of work.
    const a = task({ title: 'Write the tests', tab_id: 'T1', workstream_id: 'ws-auth' });
    const b = task({ title: 'Write the tests', tab_id: 'T1', workstream_id: 'ws-db' });
    expect(findDuplicate([a, b], 'Write the tests', 'T1', null)).toBeUndefined();
  });

  it('keeps two jobs\' same-titled tasks apart on an exact match', () => {
    const a = task({ id: 'a', title: 'Write the tests', tab_id: 'T1', workstream_id: 'ws-auth' });
    const b = task({ id: 'b', title: 'Write the tests', tab_id: 'T1', workstream_id: 'ws-db' });
    expect(findDuplicate([a, b], 'Write the tests', 'T1', 'ws-db')?.id).toBe('b');
  });

  it('never adopts a row that belongs to a different job', () => {
    const other = task({ title: 'Wire the parser', tab_id: 'T1', workstream_id: 'ws-db' });
    // Incoming names ws-auth; the existing row is filed under ws-db, so moving it would
    // be a guess. A new row is correct here.
    expect(findDuplicate([other], 'Wire the parser', 'T1', 'ws-auth')).toBeUndefined();
  });
});

describe('findImportedDuplicate', () => {
  it('still recognizes a row a human has filed into a workstream', () => {
    // The importer re-reads the runtime's store every 5s. If filing a card into a job hid
    // it from this lookup, the same task would be re-imported forever.
    const filed = task({ title: 'Add the auth guard', tab_id: 'T1', workstream_id: 'ws-auth' });
    expect(findImportedDuplicate([filed], 'Add the auth guard', 'T1')?.id).toBe(filed.id);
  });

  it('still reclaims a released row regardless of grouping', () => {
    const released = task({ title: 'Add the auth guard', tab_id: null, workstream_id: 'ws-auth', status: 'active' });
    expect(findImportedDuplicate([released], 'Add the auth guard', 'T1')?.id).toBe(released.id);
  });
});

describe('coerceStatus', () => {
  it('accepts our own vocabulary unchanged', () => {
    for (const s of ['backlog', 'active', 'blocked', 'review', 'done'] as const) {
      expect(coerceStatus(s)).toBe(s);
    }
  });

  it('translates the runtimes\' vocabulary rather than storing it raw', () => {
    // A raw "completed" is invisible on the board (lanes match by equality) and
    // permanently unfinished to the dependency check, which wedges its dependents.
    expect(coerceStatus('completed')).toBe('done');
    expect(coerceStatus('in_progress')).toBe('active');
    // 'pending' is not-started work, which is `todo`. It must NOT land in `backlog`:
    // that is the parking lot, exempt from staleness, so live work would go invisible.
    expect(coerceStatus('pending')).toBe('todo');
    expect(coerceStatus('nonsense')).toBe('todo');
    expect(coerceStatus(undefined)).toBe('todo');
  });
});

describe('dependencies', () => {
  it('blocks while a prerequisite is unfinished', () => {
    const dep = task({ id: 'd1', status: 'active' });
    const t = task({ id: 't1', status: 'backlog', blocked_by: ['d1'] });
    expect(hasUnmetDeps(t, [dep, t])).toBe(true);
    expect(effectiveStatus(t, [dep, t])).toBe('blocked');
  });

  it('unblocks once the prerequisite is done', () => {
    const dep = task({ id: 'd1', status: 'done' });
    const t = task({ id: 't1', status: 'backlog', blocked_by: ['d1'] });
    expect(effectiveStatus(t, [dep, t])).toBe('backlog');
  });

  it('ignores a prerequisite that no longer exists rather than wedging forever', () => {
    const t = task({ id: 't1', status: 'backlog', blocked_by: ['gone'] });
    expect(hasUnmetDeps(t, [t])).toBe(false);
  });

  it('keeps blocking on a prerequisite parked by archiving its tab', () => {
    // Off `Workspace.tasks` but not deleted: archiving the tab that owned the migration
    // must not advertise the backfill waiting on it as ready work.
    const t = task({ id: 't1', status: 'todo', blocked_by: ['parked'] });
    expect(hasUnmetDeps(t, [t])).toBe(false); // unknown id: gone, so it must not wedge
    expect(hasUnmetDeps(t, [t], new Set(['parked']))).toBe(true);
    expect(effectiveStatus(t, [t], new Set(['parked']))).toBe('blocked');
    // Restoring the tab puts the row back in the list, where its real status decides.
    const dep = task({ id: 'parked', status: 'done' });
    expect(effectiveStatus(t, [dep, t], new Set(['parked']))).toBe('todo');
  });

  it('never overrides done — a finished task is finished', () => {
    const dep = task({ id: 'd1', status: 'active' });
    const t = task({ id: 't1', status: 'done', blocked_by: ['d1'] });
    expect(effectiveStatus(t, [dep, t])).toBe('done');
  });
});

describe('statusFromAgent', () => {
  it('maps the runtimes\' vocabulary onto ours', () => {
    expect(statusFromAgent('completed')).toBe('done');
    expect(statusFromAgent('in_progress')).toBe('active');
    expect(statusFromAgent('pending')).toBe('todo');
    expect(statusFromAgent(undefined)).toBe('todo');
    expect(statusFromAgent('something-new')).toBe('todo');
  });

  it('lets an unmet dependency win over pending/in_progress', () => {
    expect(statusFromAgent('in_progress', true)).toBe('blocked');
    // ...but not over completion.
    expect(statusFromAgent('completed', true)).toBe('done');
  });
});

describe('explainBlocked', () => {
  it('says nothing when nothing is holding the row', () => {
    const a = task({ title: 'A' });
    expect(explainBlocked(a, [a])).toBeNull();
  });

  it('names the prerequisite and its lane', () => {
    const dep = task({ title: 'Ship the migration', status: 'active' });
    const a = task({ title: 'A', blocked_by: [dep.id] });
    expect(explainBlocked(a, [a, dep])).toBe(
      'Waiting on “Ship the migration” (active). It clears on its own once that lands.',
    );
  });

  it('calls `todo` by the name the UI uses for it', () => {
    const dep = task({ title: 'Dep', status: 'todo' });
    const a = task({ title: 'A', blocked_by: [dep.id] });
    expect(explainBlocked(a, [a, dep])).toContain('“Dep” (to-do)');
  });

  /** The bug this function exists for: the board promised every blocked card that it
   *  "moves on its own once that task is done". A retracted prerequisite is never going to
   *  be done, so that promise could not be kept. */
  it('does not promise a clearance a retracted prerequisite cannot deliver', () => {
    const dep = task({ title: 'Retry queue', status: 'dropped' });
    const a = task({ title: 'A', blocked_by: [dep.id] });
    const why = explainBlocked(a, [a, dep])!;
    expect(why).toContain('“Retry queue” (dropped)');
    expect(why).toContain('was retracted, so this will not clear on its own');
    expect(why).not.toContain('clears on its own once');
  });

  it('warns about the retraction even when another prerequisite is still live', () => {
    const live = task({ title: 'Live', status: 'active' });
    const gone = task({ title: 'Gone', status: 'dropped' });
    const a = task({ title: 'A', blocked_by: [live.id, gone.id] });
    const why = explainBlocked(a, [a, live, gone])!;
    expect(why).toContain('“Live” (active) and “Gone” (dropped)');
    expect(why).toContain('was retracted');
  });

  it('ignores a met prerequisite', () => {
    const done = task({ title: 'Done', status: 'done' });
    const live = task({ title: 'Live', status: 'active' });
    const a = task({ title: 'A', blocked_by: [done.id, live.id] });
    const why = explainBlocked(a, [a, done, live])!;
    expect(why).toContain('“Live”');
    expect(why).not.toContain('“Done”');
  });

  /** A blocker parked with an archived tab is off the list but still blocking. Naming the
   *  tab holding it is what makes it recoverable rather than merely mysterious. */
  it('names the archived tab holding a parked prerequisite', () => {
    const a = task({ title: 'A', blocked_by: ['parked-1'] });
    const why = explainBlocked(a, [a], new Set(['parked-1']), () => ({
      title: 'Notarise the build',
      status: 'todo',
      tab_id: 't1',
      tab_name: 'release-bot',
    }))!;
    expect(why).toBe(
      'Waiting on “Notarise the build” (parked with “release-bot”). It clears on its own once that lands.',
    );
  });

  it('falls back when a parked prerequisite cannot even be named', () => {
    const a = task({ title: 'A', blocked_by: ['parked-1'] });
    expect(explainBlocked(a, [a], new Set(['parked-1']))).toContain(
      'a task parked with an archived tab',
    );
  });

  /** `gone` means deleted, which does NOT block — `hasUnmetDeps` draws the same line, and
   *  the two must not disagree about whether a row is held. */
  it('says nothing for a deleted prerequisite, matching hasUnmetDeps', () => {
    const a = task({ title: 'A', blocked_by: ['vanished'] });
    expect(hasUnmetDeps(a, [a])).toBe(false);
    expect(explainBlocked(a, [a])).toBeNull();
  });
});

describe("maiTerm's own rows and a standing Budget: question are the human's", () => {
  const blocker = (question: string) => ({ kind: 'decision', question, options: [], asked_at: 't', asked_by: 'agent' }) as unknown as Task['blocker'];

  it('knows the reserved titles however they are spelled', () => {
    expect(isReservedTaskTitle('Hive budget reached')).toBe(true);
    expect(isReservedTaskTitle('  hive BUDGET reached. ')).toBe(true);
    expect(isReservedTaskTitle('Hive paused: usage limit')).toBe(true);
    expect(isReservedTaskTitle('Hive paused: Claude account')).toBe(true);
    expect(isReservedTaskTitle('Hive budget review')).toBe(false);
    expect(isBudgetQuestion('  budget: may I spend $4?')).toBe(true);
    expect(isBudgetQuestion('Budgeting the sprint')).toBe(false);
  });

  it('refuses any change to a reserved row and a rename onto one', () => {
    expect(agentTaskWriteRefusal({ title: 'Hive budget reached', blocker: null }, { changesBlocker: false })).toMatch(/maiTerm's own row/);
    expect(agentTaskWriteRefusal({ title: 'Render the hero', blocker: null }, { title: 'Hive paused: usage limit', changesBlocker: false })).toMatch(/keeps for its own/);
  });

  it('lets an agent ask a Budget: question but not withdraw or rewrite one', () => {
    const plain = { title: 'Render the hero', blocker: null };
    expect(agentTaskWriteRefusal(plain, { changesBlocker: true })).toBeNull();
    const asking = { title: 'Render the hero', blocker: blocker('Budget: may I spend $4 on 8 frames?') };
    expect(agentTaskWriteRefusal(asking, { changesBlocker: true })).toMatch(/Budget: question/);
    expect(agentTaskWriteRefusal(asking, { changesBlocker: false })).toBeNull();
    expect(agentTaskWriteRefusal({ title: 'x', blocker: blocker('Which palette?') }, { changesBlocker: true })).toBeNull();
  });

  it("refuses an agent's delete of a reserved row or a standing Budget: question", () => {
    expect(agentTaskDeleteRefusal({ title: 'Hive budget reached', blocker: null })).toMatch(/can't delete it/);
    expect(agentTaskDeleteRefusal({ title: ' hive paused: USAGE limit', blocker: null })).toMatch(/maiTerm's own row/);
    expect(agentTaskDeleteRefusal({ title: 'Render the hero', blocker: blocker('budget: may I spend $4?') })).toMatch(/Budget: question/);
    expect(agentTaskDeleteRefusal({ title: 'Render the hero', blocker: blocker('Which palette?') })).toBeNull();
    expect(agentTaskDeleteRefusal({ title: 'Hive budget review', blocker: null })).toBeNull();
  });
});

// Mirror of run_place's test in src-tauri/src/mailink/board.rs (docs/tasks.md §3.1.2).
describe("an action card's Run sends only a one-line `!` command to a Claude agent", () => {
  it('routes by the command and the runtime', () => {
    expect(runPlace('! bash /tmp/r2-setup.sh', true)).toEqual({ place: 'agent', line: 'bash /tmp/r2-setup.sh' });
    expect(runPlace('  !npm test ', true)).toEqual({ place: 'agent', line: 'npm test' });
    expect(runPlace('sudo apt install jq', true)).toEqual({ place: 'tab', line: 'sudo apt install jq' });
    expect(runPlace('! make', false)).toEqual({ place: 'tab', line: 'make' });
    expect(runPlace('! cd x\nmake', true)).toEqual({ place: 'tab', line: 'cd x\nmake' });
    expect(runPlace(' ! ', true)).toBeNull();
    expect(runPlace(null, true)).toBeNull();
  });
});

describe('parseBlocker malformed runtime payloads', () => {
  it('refuses non-array options and non-string text fields instead of throwing', () => {
    const badOpts = parseBlocker(
      { kind: 'decision', question: 'Pick one?', options: 'yes' as unknown as [] },
      'agent',
    );
    expect(badOpts.ok).toBe(false);
    if (!badOpts.ok) expect(badOpts.detail).toContain('blocker.options must be an array');

    const badQuestion = parseBlocker(
      { kind: 'decision', question: 42 as unknown as string },
      'agent',
    );
    expect(badQuestion.ok).toBe(false);

    const badOptionLabel = parseBlocker(
      { kind: 'decision', question: 'Pick one?', options: [{ label: 123 as unknown as string }] },
      'agent',
    );
    expect(badOptionLabel.ok).toBe(false);

    const badCommand = parseBlocker(
      { kind: 'action', question: 'Run migration?', command: ['npm', 'run', 'migrate'] as unknown as string },
      'agent',
    );
    expect(badCommand.ok).toBe(false);
    if (!badCommand.ok) expect(badCommand.detail).toContain('blocker.command must be a string');

    const badContext = parseBlocker(
      { kind: 'decision', question: 'Pick one?', context: ['a', 'b'] as unknown as string },
      'agent',
    );
    expect(badContext.ok).toBe(false);
    if (!badContext.ok) expect(badContext.detail).toContain('blocker.context must be a string');

    const badOptionDetail = parseBlocker(
      { kind: 'decision', question: 'Pick one?', options: [{ label: 'A', detail: ['fast'] as unknown as string }] },
      'agent',
    );
    expect(badOptionDetail.ok).toBe(false);
    if (!badOptionDetail.ok) expect(badOptionDetail.detail).toContain('blocker.options[].detail must be a string');

    const badRunIn = parseBlocker(
      { kind: 'action', question: 'Run?', command: 'make', run_in: 123 as unknown as string },
      'agent',
    );
    expect(badRunIn.ok).toBe(false);
    if (!badRunIn.ok) expect(badRunIn.detail).toContain('blocker.run_in must be a peer name');
  });
});

describe('transferTabTasks', () => {
  const stream = (id: string, name: string) => ({
    id,
    name,
    normalized_name: normalizeTitle(name),
    created_at: '2026-12-08T00:00:00Z',
    updated_at: '2026-12-08T00:00:00Z',
  });

  it('carries a moved tab’s tasks, remaps workstreams, and prunes cross-workspace deps', () => {
    const res = transferTabTasks({
      sourceTasks: [
        task({ id: 't1', tab_id: 'tab-move', workstream_id: 's-only' }),
        task({ id: 't2', tab_id: 'tab-move', workstream_id: 's-shared', blocked_by: ['t1', 't-stay'] }),
        task({ id: 't3', tab_id: 'tab-move', workstream_id: 's-archived' }),
        task({ id: 't-stay', tab_id: 'tab-stay', workstream_id: 's-shared', blocked_by: ['t1'] }),
      ],
      sourceStreams: [
        stream('s-only', 'Auth flow'),
        stream('s-shared', 'Bug Fixes'),
        stream('s-archived', 'Legacy'),
      ],
      sourceArchivedStreamIds: new Set(['s-archived']),
      targetTasks: [],
      targetStreams: [
        stream('dst-bugs', 'bug fixes'),
        stream('s-only', 'Unrelated stream'),
      ],
      tabId: 'tab-move',
    });

    expect(res.movedCount).toBe(3);
    expect(res.movedIds).toEqual(['t1', 't2', 't3']);
    expect(res.sourceTasks.map((t) => t.id)).toEqual(['t-stay']);
    expect(res.sourceTasks[0].blocked_by).toEqual([]);
    expect(res.sourceStreams.map((w) => w.id)).toEqual(['s-shared', 's-archived']);

    expect(res.targetTasks?.map((t) => t.id)).toEqual(['t1', 't2', 't3']);
    expect(res.targetTasks?.[1].blocked_by).toEqual(['t1']);
    expect(res.targetTasks?.map((t) => t.workstream_id)).toEqual(['s-only-moved', 'dst-bugs', 's-archived']);
    expect(res.targetStreams?.some((w) => w.id === 's-only-moved' && w.name === 'Auth flow')).toBe(true);
    expect(res.targetStreams?.some((w) => w.id === 's-archived' && w.name === 'Legacy')).toBe(true);
    expect(res.targetStreams?.filter((w) => w.normalized_name === 'bug fixes')).toHaveLength(1);
  });

  it('extracts from source only when moving to another window (target null)', () => {
    const res = transferTabTasks({
      sourceTasks: [
        task({ id: 't1', tab_id: 'tab-move', workstream_id: 's-only' }),
        task({ id: 't-stay', tab_id: 'tab-stay', blocked_by: ['t1'] }),
      ],
      sourceStreams: [stream('s-only', 'Auth flow')],
      targetTasks: null,
      targetStreams: null,
      tabId: 'tab-move',
    });
    expect(res.movedCount).toBe(1);
    expect(res.movedIds).toEqual(['t1']);
    expect(res.sourceTasks.map((t) => t.id)).toEqual(['t-stay']);
    expect(res.sourceTasks[0].blocked_by).toEqual([]);
    expect(res.sourceStreams).toEqual([]);
    expect(res.targetTasks).toBeNull();
    expect(res.targetStreams).toBeNull();
  });
});
