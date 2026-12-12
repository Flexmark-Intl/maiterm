import { expect, it } from 'vitest';
import { makeTask } from './model';
import { reconcileChecklist } from './checklist';

const stamp = '2026-12-12T10:00:00Z';

it('mirrors edits, completion, replay and clearing without duplicate writes', () => {
  const first = reconcileChecklist([], 'tab', [
    { content: 'Read logs', status: 'in_progress' },
    { content: 'Fix', status: 'pending' },
  ], stamp)!;
  expect(first.map(t => t.status)).toEqual(['active', 'todo']);
  const edit = [
    { content: 'Read logs', status: 'completed' },
    { content: 'Fix parser', status: 'in_progress' },
    { content: 'fix parser.', status: 'in_progress' },
  ] as const;
  const next = reconcileChecklist(first, 'tab', [...edit], stamp)!;
  expect(next.map(t => t.status)).toEqual(['done', 'done', 'active']);
  expect(next[0].id).toBe(first[0].id);
  expect(reconcileChecklist(next, 'tab', [...edit], stamp)).toBeNull();
  const clear = reconcileChecklist(next, 'tab', [], stamp)!;
  expect(clear.every(t => t.status === 'done')).toBe(true);
  expect(reconcileChecklist(clear, 'tab', [...edit], stamp)).toBeNull();
});

it('reclaims an import on resume and preserves manual, agent, parked and other-tab tasks', () => {
  const saved = makeTask({ origin: 'imported', title: 'Resume', workstream_id: 'group' });
  const protectedRows = [
    makeTask({ title: 'Manual', tab_id: 'tab', status: 'review' }),
    makeTask({ title: 'Agent', origin: 'agent', tab_id: 'tab' }),
    makeTask({ title: 'Parked', origin: 'imported', tab_id: 'tab', status: 'backlog' }),
    makeTask({ title: 'Other', origin: 'imported', tab_id: 'other' }),
  ];
  const rows = reconcileChecklist([saved, ...protectedRows], 'tab', [
    { content: 'Resume', status: 'in_progress' },
    { content: 'Manual', status: 'completed' },
    { content: 'Agent', status: 'completed' },
  ], stamp)!;
  expect(rows[0]).toMatchObject({ id: saved.id, workstream_id: 'group', tab_id: 'tab', status: 'active' });
  expect(rows.slice(1)).toEqual(protectedRows);
  expect(reconcileChecklist(rows, 'tab', [], stamp)!.slice(1)).toEqual(protectedRows);
});
