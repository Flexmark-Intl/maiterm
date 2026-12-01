import { describe, expect, it } from 'vitest';
import type { Task, Workstream } from '$lib/tauri/types';
import { makeTask, makeWorkstream } from './model';
import {
  isAtOrPastStop,
  moveStream,
  moveTasks,
  nextRunnable,
  placeTask,
  runnableBeforeStop,
  lineIndex,
  placeInScope,
  runScope,
  scopeAt,
  runOrder,
  skipReason,
  workstreamFinished,
} from './runOrder';

const T = 'tab-a';
function task(title: string, ws: string | null, extra: Partial<Task> = {}): Task {
  return { ...makeTask({ title, tab_id: T, workstream_id: ws }), id: title, ...extra };
}
function stream(id: string): Workstream {
  return { ...makeWorkstream(id), id };
}

describe('runOrder', () => {
  it('walks workstreams in stored order, loose last, tasks in list order', () => {
    const list = [task('loose1', null), task('b1', 'B'), task('a1', 'A'), task('b2', 'B'), task('a2', 'A')];
    const order = runOrder(list, [stream('B'), stream('A')]);
    expect(order.map((t) => t.id)).toEqual(['b1', 'b2', 'a1', 'a2', 'loose1']);
  });

  it('runs a row whose workstream is gone with the loose ones', () => {
    const order = runOrder([task('x', 'gone'), task('a', 'A')], [stream('A')]);
    expect(order.map((t) => t.id)).toEqual(['a', 'x']);
  });
});

describe('nextRunnable', () => {
  const streams = [stream('A'), stream('B')];

  it('skips blocked, review, parked and dependency-held rows', () => {
    const list = [
      task('done', 'A', { status: 'done' }),
      task('rev', 'A', { status: 'review' }),
      task('held', 'A', { blocked_by: ['later'] }),
      task('parked', 'A', { status: 'backlog' }),
      task('later', 'B'),
    ];
    const order = runOrder(list, streams);
    expect(nextRunnable(order, null, list)?.id).toBe('later');
  });

  it('runs the task the line sits under, and nothing below it', () => {
    const list = [task('a1', 'A'), task('a2', 'A')];
    const order = runOrder(list, streams);
    expect(nextRunnable(order, 'a1', list)?.id).toBe('a1');
    const afterA1 = list.map((t) => (t.id === 'a1' ? { ...t, status: 'done' as const } : t));
    expect(nextRunnable(runOrder(afterA1, streams), 'a1', afterA1)).toBeNull();
  });

  it('treats a line whose task is not in the order as no line', () => {
    const list = [task('a1', 'A', { status: 'done' }), task('a2', 'A')];
    expect(nextRunnable(runOrder(list, streams), 'elsewhere', list)?.id).toBe('a2');
  });

  it('counts what is left before the line', () => {
    const list = [task('a1', 'A'), task('a2', 'A', { status: 'review' }), task('a3', 'A'), task('b1', 'B')];
    const order = runOrder(list, streams);
    expect(runnableBeforeStop(order, 'a3', list)).toBe(2);
    expect(runnableBeforeStop(order, null, list)).toBe(3);
  });
});

describe('skipReason', () => {
  it('says a row in review waits for the agent: review is only ever the agent\'s', () => {
    const all = [task('a', null, { status: 'review', reviewer: 'agent' })];
    expect(skipReason(all[0], all)).toBe('Waiting for the agent’s review pass');
  });
});

describe('isAtOrPastStop / workstreamFinished', () => {
  const list = [task('a1', 'A', { status: 'done' }), task('a2', 'A', { status: 'review' }), task('b1', 'B')];
  const order = runOrder(list, [stream('A'), stream('B')]);

  it('knows when the line is at or above a task', () => {
    expect(isAtOrPastStop(order, 'a1', 'a2')).toBe(true);
    expect(isAtOrPastStop(order, 'a2', 'a2')).toBe(true);
    expect(isAtOrPastStop(order, 'b1', 'a2')).toBe(false);
    expect(isAtOrPastStop(order, null, 'a2')).toBe(false);
  });

  it('a workstream is finished when nothing in it is active or startable', () => {
    expect(workstreamFinished(order, 'A', list)).toBe(true);
    expect(workstreamFinished(order, 'B', list)).toBe(false);
  });
});

describe('moveTasks', () => {
  const other = { ...task('other', 'A'), tab_id: 'tab-b' };

  it('moves rows before a target without disturbing another tab’s rows', () => {
    const list = [task('a1', 'A'), other, task('a2', 'A'), task('a3', 'A')];
    const out = moveTasks(list, ['a3'], 'A', 'a1', T);
    expect(out.map((t) => t.id)).toEqual(['a3', 'a1', 'other', 'a2']);
  });

  it('appends after this tab’s last row in the target workstream', () => {
    const list = [task('a1', 'A'), task('b1', 'B'), task('a2', 'A'), other];
    const out = moveTasks(list, ['b1'], 'A', null, T);
    expect(out.map((t) => t.id)).toEqual(['a1', 'a2', 'b1', 'other']);
    expect(out.find((t) => t.id === 'b1')?.workstream_id).toBe('A');
  });

  it('places several moved rows in the order given', () => {
    const list = [task('a1', 'A'), task('a2', 'A'), task('a3', 'A'), task('a4', 'A')];
    expect(moveTasks(list, ['a1', 'a3'], 'A', 'a4', T).map((t) => t.id)).toEqual(['a2', 'a1', 'a3', 'a4']);
    // Run order across workstreams can differ from the vector's: the caller's order wins.
    expect(moveTasks(list, ['a3', 'a1'], 'A', 'a4', T).map((t) => t.id)).toEqual(['a2', 'a3', 'a1', 'a4']);
  });

  it('a target that is itself moving falls back to appending', () => {
    const list = [task('a1', 'A'), task('a2', 'A')];
    expect(moveTasks(list, ['a1'], 'A', 'a1', T).map((t) => t.id)).toEqual(['a2', 'a1']);
  });
});

describe('moveStream', () => {
  it('reorders workstreams', () => {
    const s = [stream('A'), stream('B'), stream('C')];
    expect(moveStream(s, 'C', 'A').map((w) => w.id)).toEqual(['C', 'A', 'B']);
    expect(moveStream(s, 'A', null).map((w) => w.id)).toEqual(['B', 'C', 'A']);
  });
});

describe('placeTask', () => {
  const other = { ...task('other', 'A'), tab_id: 'tab-b' };

  it('top goes under the Active row, at the head of its own workstream', () => {
    const list = [other, task('a1', 'A', { status: 'active' }), task('a2', 'A'), task('b1', 'B'), task('a3', 'A')];
    expect(placeTask(list, 'a3', 'top').map((t) => t.id)).toEqual(['other', 'a1', 'a3', 'a2', 'b1']);
  });

  it('bottom goes after the last row of its workstream on its tab', () => {
    const list = [task('a1', 'A'), task('a2', 'A'), task('b1', 'B'), other];
    expect(placeTask(list, 'a1', 'bottom').map((t) => t.id)).toEqual(['a2', 'a1', 'b1', 'other']);
  });

  it('before joins the target’s workstream, like a drop on that row', () => {
    const list = [task('a1', 'A'), task('b1', 'B'), task('b2', 'B')];
    const out = placeTask(list, 'a1', { before: 'b2' });
    expect(out.map((t) => t.id)).toEqual(['b1', 'a1', 'b2']);
    expect(out.find((t) => t.id === 'a1')?.workstream_id).toBe('B');
  });

  it('leaves a row on no tab where it is', () => {
    const list = [task('a1', 'A'), { ...task('loose', 'A'), tab_id: null }];
    expect(placeTask(list, 'loose', 'top')).toBe(list);
  });
});

describe('scopeAt / runScope', () => {
  const streams = [stream('A'), stream('B')];
  const list = [task('a1', 'A'), task('a2', 'A'), task('b1', 'B'), task('b2', 'B')];
  const ids = (l: Task[]) => l.map((t) => t.id);

  it('records the tasks at or above the line', () => {
    expect(scopeAt(runOrder(list, streams), 'a2')).toEqual(['a1', 'a2']);
    expect(scopeAt(runOrder(list, streams), 'gone')).toEqual([]);
  });

  it('runs only the recorded tasks, wherever they moved, and nothing added since', () => {
    const moved = placeTask([...list, task('new', 'A')], 'b1', { before: 'a1' });
    const order = runOrder(moved, streams);
    expect(ids(runScope(order, 'a2', ['a1', 'a2']))).toEqual(['a1', 'a2']);
    // The line's task deleted: the recorded run still holds.
    expect(ids(runScope(order.filter((t) => t.id !== 'a2'), 'a2', ['a1', 'a2']))).toEqual(['a1']);
  });

  it('a line with no recorded scope bounds by position, and no line runs everything', () => {
    const order = runOrder(list, streams);
    expect(ids(runScope(order, 'b1', []))).toEqual(['a1', 'a2', 'b1']);
    expect(ids(runScope(order, null, []))).toEqual(ids(order));
    expect(ids(runScope(order, 'gone', []))).toEqual(ids(order));
  });
});

describe('lineIndex / placeInScope', () => {
  const streams = [stream('A'), stream('B')];
  const list = [task('a1', 'A'), task('a2', 'A'), task('b1', 'B'), task('b2', 'B')];
  const order = () => runOrder(list, streams);

  it('draws the line under its task, or the last recorded one when it is gone', () => {
    expect(lineIndex(order(), 'a2', ['a1', 'a2'])).toBe(1);
    expect(lineIndex(order().filter((t) => t.id !== 'a2'), 'a2', ['a1', 'a2'])).toBe(0);
    expect(lineIndex(order(), null, [])).toBe(-1);
  });

  it('adds what the human placed above the line, drops what they placed below, leaves the rest', () => {
    // b1 is above the line only because it moved there; b2 was moved by an agent (not named).
    const moved = runOrder(placeTask(placeTask(list, 'b1', { before: 'a1' }), 'b2', { before: 'a1' }), streams);
    expect(placeInScope(moved, 'a2', ['a1', 'a2'], ['b1'])).toEqual(['b1', 'a1', 'a2']);
    expect(placeInScope(order(), 'a2', ['a1', 'a2'], ['a1'])).toEqual(['a1', 'a2']);
    const a1Down = runOrder(placeTask(list, 'a1', { before: 'b1' }), streams);
    expect(placeInScope(a1Down, 'a2', ['a1', 'a2'], ['a1'])).toEqual(['a2']);
  });

  it('still counts the human’s moves after the line’s task was deleted', () => {
    const gone = runOrder(placeTask(list.filter((t) => t.id !== 'a2'), 'b1', { before: 'a1' }), streams);
    expect(placeInScope(gone, 'a2', ['a1', 'a2'], ['b1'])).toEqual(['b1', 'a1', 'a2']);
  });

  it('leaves a line with no recorded run alone', () => {
    expect(placeInScope(order(), 'a2', [], ['b1'])).toEqual([]);
  });
});
