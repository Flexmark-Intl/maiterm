import { expect, it } from 'vitest';
import { observeCommit } from './commit';
import { conditionSource } from './format';

it('fires once per newly confirmed commit even when snapshots disappear or replay', () => {
  const seen = new Map<string, number>();
  const poll = (timestamp?: number) => observeCommit(seen, 'tab', timestamp, 10_000);
  expect([100, 100, 200, undefined, 100, 200, 300, 300].map(poll))
    .toEqual([false, false, true, false, false, false, true, false]);
  expect(conditionSource({ event: 'commit' })).toContain('every runtime');
});

it('tracks tabs independently and ignores stale commits', () => {
  const seen = new Map<string, number>();
  const now = 2_000_000;
  expect(observeCommit(seen, 'a', undefined, now)).toBe(false);
  expect(observeCommit(seen, 'a', 1, now)).toBe(false);
  expect(observeCommit(seen, 'a', now, now)).toBe(true);
  expect(observeCommit(seen, 'b', now, now)).toBe(false);
});
