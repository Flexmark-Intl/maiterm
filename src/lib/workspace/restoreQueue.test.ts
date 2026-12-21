import { describe, it, expect } from 'vitest';
import { enqueueItems, pickNext, splitQueue, type RestoreItem } from './restoreQueue';

const launch = (tabId: string): RestoreItem => ({ tabId, origin: 'launch' });
const wake = (tabId: string): RestoreItem => ({ tabId, origin: 'wake', preserveOrder: true });

describe('enqueueItems', () => {
  it('appends in order and never queues a tab twice', () => {
    expect(enqueueItems([launch('a')], [launch('b'), launch('a'), launch('b')]).map((i) => i.tabId)).toEqual(['a', 'b']);
  });

  it('makes a queued launch tab a wake when it is owed back, never the reverse', () => {
    expect(enqueueItems([launch('a')], [wake('a')])).toEqual([wake('a')]);
    expect(enqueueItems([wake('a')], [launch('a')])).toEqual([wake('a')]);
  });
});

describe('pickNext', () => {
  it('takes the workspace on screen first, in queue order', () => {
    expect(pickNext([launch('a'), launch('b'), launch('c')], new Set(['c', 'b']))?.tabId).toBe('b');
  });

  it('falls back to the oldest', () => {
    expect(pickNext([launch('a'), launch('b')], new Set(['z']))?.tabId).toBe('a');
    expect(pickNext([], new Set())).toBeUndefined();
  });
});

describe('splitQueue', () => {
  it('a Stop drops the launch tabs and keeps what maiTerm owes back', () => {
    const { kept, dropped } = splitQueue([launch('a'), wake('b'), launch('c')], (i) => i.origin === 'launch');
    expect(kept.map((i) => i.tabId)).toEqual(['b']);
    expect(dropped.map((i) => i.tabId)).toEqual(['a', 'c']);
  });
});
