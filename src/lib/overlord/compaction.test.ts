import { expect, it } from 'vitest';
import { contextBelowOrCompacted } from './compaction';

const sentAt = Date.parse('2026-10-31T17:10:48.108Z');
const directive = { sentAt, baselineCompactTs: sentAt - 500 };
const codex = { runtime: 'codex', context_pct: 90 } as const;

it('releases the Codex wait on a fresh completion with stale or missing usage', () => {
  const last_compact_ts = sentAt + 1;
  expect(contextBelowOrCompacted({ ...codex, last_compact_ts }, 30, directive)).toBe(true);
  expect(contextBelowOrCompacted({ runtime: 'codex', last_compact_ts }, 30, directive)).toBe(true);
});

it('keeps waiting for missing, earlier, equal or already observed Codex boundaries', () => {
  for (const last_compact_ts of [undefined, sentAt - 500, sentAt - 1, sentAt]) {
    expect(contextBelowOrCompacted({ ...codex, last_compact_ts }, 30, directive)).toBe(false);
  }
  expect(contextBelowOrCompacted({ ...codex, last_compact_ts: sentAt + 1 }, 30,
    { sentAt, baselineCompactTs: sentAt + 1 })).toBe(false);
});

it('retains the strict usage fallback even with an old boundary', () => {
  expect(contextBelowOrCompacted(undefined, 30, directive)).toBe(false);
  expect(contextBelowOrCompacted({ ...codex, context_pct: 30 }, 30, directive)).toBe(false);
  expect(contextBelowOrCompacted({ ...codex, context_pct: 29, last_compact_ts: sentAt - 1 },
    30, directive)).toBe(true);
});

it('reserves whole-second tolerance for new Antigravity checkpoints', () => {
  const last_compact_ts = Math.floor(sentAt / 1000) * 1000;
  const checkpoint = { runtime: 'gemini', last_compact_ts } as const;
  expect(contextBelowOrCompacted(checkpoint, 30, directive)).toBe(true);
  expect(contextBelowOrCompacted(checkpoint, 30, { sentAt, baselineCompactTs: last_compact_ts })).toBe(false);
  expect(contextBelowOrCompacted({ runtime: 'claude', last_compact_ts }, 30, directive)).toBe(false);
});
