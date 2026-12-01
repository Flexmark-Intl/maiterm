import { describe, expect, it } from 'vitest';
import type { OverlordRule } from '$lib/tauri/types';
import {
  DEFAULT_OVERLORD_RULES,
  pruneHiddenDefaultOverlordRules,
  seedDefaultOverlordRules,
} from './defaults';

/**
 * The retirement rule (2026-09-21): **a retired default may delete maiTerm's work, never the
 * human's.** The seeder used to filter every rule whose `default_id` had left the template map,
 * which deleted a rule the human had spent time editing — silently, with no ledger row, no
 * toast, and nothing in `hidden_default_overlord_rules` to restore from.
 *
 * These are regression tests for a data-loss path, so they assert on the human's fields
 * surviving, not just on the row count.
 */

const RETIRED = 'retired_default_for_test';

function rule(over: Partial<OverlordRule> = {}): OverlordRule {
  return {
    id: crypto.randomUUID(),
    name: 'A rule',
    description: null,
    enabled: true,
    workspaces: [],
    cooldown: 900,
    when: { event: 'turn_end' },
    guards: {},
    sequence: [{ kind: 'process', text: 'do the thing' }],
    ...over,
  } as OverlordRule;
}

describe('seedDefaultOverlordRules — retiring a default', () => {
  it('drops an untouched copy of a retired default', () => {
    const seeded = seedDefaultOverlordRules([rule({ default_id: RETIRED })], []);
    expect(seeded).not.toBeNull();
    expect(seeded!.some((r) => r.default_id === RETIRED)).toBe(false);
  });

  it('KEEPS an edited copy, as a plain user rule with its edits intact', () => {
    const edited = rule({
      default_id: RETIRED,
      user_modified: true,
      name: 'My renamed rule',
      cooldown: 60,
      sequence: [{ kind: 'process', text: 'my own wording' }],
    });

    const seeded = seedDefaultOverlordRules([edited], []);
    expect(seeded).not.toBeNull();

    const kept = seeded!.find((r) => r.id === edited.id);
    expect(kept, 'an edited rule must survive its template being retired').toBeDefined();
    // Their work, untouched.
    expect(kept!.name).toBe('My renamed rule');
    expect(kept!.cooldown).toBe(60);
    expect(kept!.sequence[0].text).toBe('my own wording');
    // No longer a default, and no longer claiming to be an edit of one — the editor enables
    // "Reset to default" on `user_modified` alone, so leaving it set offers a dead button.
    expect(kept!.default_id ?? null).toBeNull();
    expect(kept!.user_modified ?? false).toBe(false);
  });

  it('leaves a user-created rule alone either way', () => {
    const mine = rule({ name: 'Mine' });
    const seeded = seedDefaultOverlordRules([mine], []);
    // Either unchanged (null) or present — never dropped.
    if (seeded) expect(seeded.some((r) => r.id === mine.id)).toBe(true);
  });

  it('still auto-updates an un-modified live default, and still freezes an edited one', () => {
    const [defaultId, tmpl] = Object.entries(DEFAULT_OVERLORD_RULES)[0];

    const stale = seedDefaultOverlordRules([rule({ default_id: defaultId, name: 'stale name' })], []);
    expect(stale!.find((r) => r.default_id === defaultId)!.name).toBe(tmpl.name);

    const frozen = seedDefaultOverlordRules(
      [rule({ default_id: defaultId, name: 'my name', user_modified: true })],
      [],
    );
    // `frozen` may be null (nothing to change) — either way the name must not be rewritten.
    const row = (frozen ?? []).find((r) => r.default_id === defaultId);
    if (row) expect(row.name).toBe('my name');
  });
});

describe('seedDefaultOverlordRules — a flagged rule that is still ours', () => {
  const ID = 'checkpoint_at_context_pressure';
  const tmpl = DEFAULT_OVERLORD_RULES[ID];
  /** The description every version before 2026-10-31 shipped with. */
  const OLD_DESCRIPTION =
    'At ~55% context, have the agent update docs/memory, prepare for compaction, then compact — instead of hitting the auto-compact wall mid-thought.';
  /** Exactly what shipped before 2026-10-05 — a separate prep and "Prepare for compaction." */
  const OLD_SEQUENCE = [
    { kind: 'process', text: 'Before we continue — make sure any relevant docs, memory, code comments and tasks are updated if needed.', await: { until: 'turn_end' }, timeout_seconds: 900, on_timeout: 'abort' },
    { kind: 'process', text: 'Prepare for compaction.', await: { until: 'turn_end' }, timeout_seconds: 600, on_timeout: 'abort' },
    { kind: 'slash', text: '/compact', runtimes: ['claude'], await: { until: 'context_below', pct: 30 }, timeout_seconds: 300, on_timeout: 'notify_human' },
  ] as OverlordRule['sequence'];

  function shipped(over: Partial<OverlordRule> = {}): OverlordRule {
    return rule({ ...structuredClone(tmpl), default_id: ID, ...over });
  }

  /** Every default was idle-only until 2026-10-19. */
  const IDLE_ONLY = { ...tmpl.guards, agent_state: ['idle'] } as OverlordRule['guards'];
  /** The one rule fired at 55% with no floor, for idle and busy agents, until 2026-10-31. */
  const OLD_WHEN = { event: 'context_pct', at_or_above: 55 } as OverlordRule['when'];
  const IDLE_OR_BUSY = { ...tmpl.guards, agent_state: ['idle', 'active'] } as OverlordRule['guards'];
  const CLAUDE_ONLY_COMPACT = { ...tmpl.sequence[1], runtimes: ['claude'] } as OverlordRule['sequence'][number];
  // The prep step as it shipped until 2026-11-24, before it said how to change memory. Written
  // out, not taken from the live template: an old version must stay what really shipped.
  const PREP_UNTIL_NOV_24 = {
    ...tmpl.sequence[0],
    text: "Prepare for compaction: commit finished work (never half-finished work) and update any docs, memory and code comments that need it. Clean up your own tasks on the maiTerm board (listTasks, scope 'tab'): mark finished ones done, drop ones that are outdated or superseded, and fix any stale status or title. On the task you are in the middle of, add a note saying where you are and what comes next, so you can pick it up after compaction. Leave other tabs' tasks and anything waiting on your human alone.",
  } as OverlordRule['sequence'][number];

  it('migrates a flagged copy of a previous version, keeping scope and enabled', () => {
    const r = shipped({ description: OLD_DESCRIPTION, when: OLD_WHEN, sequence: OLD_SEQUENCE, guards: IDLE_ONLY, user_modified: true, enabled: false, workspaces: ['ws-1'] });
    const row = seedDefaultOverlordRules([r], [])!.find((x) => x.default_id === ID)!;
    expect(row.sequence).toEqual(tmpl.sequence);
    expect(row.guards).toEqual(tmpl.guards);
    expect(row.when).toEqual(tmpl.when);
    expect(row.user_modified).toBe(false);
    expect(row.enabled).toBe(false);
    expect(row.workspaces).toEqual(['ws-1']);
  });

  it('moves an untouched copy of the wording that left stale tasks onto the current one', () => {
    const old = shipped({
      description: OLD_DESCRIPTION,
      when: OLD_WHEN,
      guards: IDLE_OR_BUSY,
      sequence: [
        { ...tmpl.sequence[0], text: 'Prepare for compaction: make sure any relevant docs, memory, code comments and tasks are updated if needed.' },
        CLAUDE_ONLY_COMPACT,
      ],
    });
    const row = seedDefaultOverlordRules([old], [])!.find((x) => x.default_id === ID)!;
    expect(row.sequence).toEqual(tmpl.sequence);
    expect(row.description).toBe(tmpl.description);
  });

  it('moves a flagged copy of the single 55% rule onto the idle rule, and adds the busy one', () => {
    const old = shipped({
      description: 'At ~55% context, have the agent commit finished work, update docs/memory, clean up its tasks and note where it is, then compact — instead of hitting the auto-compact wall mid-thought.',
      when: OLD_WHEN,
      guards: IDLE_OR_BUSY,
      sequence: [PREP_UNTIL_NOV_24, CLAUDE_ONLY_COMPACT],
      user_modified: true,
    });
    const rows = seedDefaultOverlordRules([old], [])!;
    const idle = rows.find((x) => x.default_id === ID)!;
    expect(idle.when).toEqual({ event: 'context_pct', at_or_above: 35, min_tokens: 130_000 });
    expect(idle.guards.agent_state).toEqual(['idle']);
    expect(idle.user_modified).toBe(false);
    const busy = rows.find((x) => x.default_id === 'checkpoint_busy_agent')!;
    expect(busy.when).toEqual({ event: 'context_pct', at_or_above: 55, min_tokens: 130_000 });
    expect(busy.guards.agent_state).toEqual(['idle', 'active']);
  });

  it('keeps idle in both rules, or their /compact step could never go in', () => {
    for (const id of [ID, 'checkpoint_busy_agent']) {
      expect(DEFAULT_OVERLORD_RULES[id].guards.agent_state).toContain('idle');
    }
  });

  describe('the busy rule arrives on the terms of the rule it was split from', () => {
    const BUSY = 'checkpoint_busy_agent';
    const busyOf = (rows: OverlordRule[] | null) => rows?.find((x) => x.default_id === BUSY);

    it('takes its on/off and scope', () => {
      const rows = seedDefaultOverlordRules([shipped({ enabled: false, workspaces: ['ws-1'] })], []);
      expect(busyOf(rows)!.enabled).toBe(false);
      expect(busyOf(rows)!.workspaces).toEqual(['ws-1']);
    });

    it('stays out when the human deleted the rule', () => {
      expect(busyOf(seedDefaultOverlordRules([], [ID]))).toBeUndefined();
    });

    it('stays out while the rule holds their own words, and arrives once it is back on the default', () => {
      const edited = shipped({ sequence: [{ ...tmpl.sequence[0], text: 'My own wording.' }, tmpl.sequence[1]], user_modified: true });
      expect(busyOf(seedDefaultOverlordRules([edited], []))).toBeUndefined();
      expect(busyOf(seedDefaultOverlordRules([shipped()], []))).toBeDefined();
    });

    it('stays out when a rule of theirs supersedes it', () => {
      const mine = rule({ id: 'mine', default_id: null, supersedes: [ID] });
      expect(busyOf(seedDefaultOverlordRules([shipped(), mine], []))).toBeUndefined();
    });

    it('arrives with the rule on a fresh install', () => {
      const rows = seedDefaultOverlordRules([], [])!;
      expect(rows.find((x) => x.default_id === ID)!.enabled).toBe(true);
      expect(busyOf(rows)!.enabled).toBe(true);
    });
  });

  it('compacts on Codex and Antigravity too, so tabs never repeat the prep with nothing to show for it', () => {
    for (const id of [ID, 'checkpoint_busy_agent']) {
      expect(DEFAULT_OVERLORD_RULES[id].sequence[1].runtimes).toEqual(['claude', 'codex', 'gemini']);
    }
  });

  it('moves a flagged copy of the prep step that never said how to change memory onto the current one', () => {
    for (const id of [ID, 'checkpoint_busy_agent']) {
      const current = DEFAULT_OVERLORD_RULES[id];
      const seq = structuredClone(current.sequence.slice(0, 2));
      seq[0].text = PREP_UNTIL_NOV_24.text;
      const old = rule({ ...structuredClone(current), default_id: id, workspaces: ['ws-1'], sequence: seq, user_modified: true });
      const row = seedDefaultOverlordRules([old], [])!.find((x) => x.default_id === id)!;
      expect(row.sequence[0].text).toContain('only with your Write or Edit tool');
      expect(row.sequence[2]).toEqual({ kind: 'process', text: 'resume', timeout_seconds: 600, on_timeout: 'abort' });
      expect(row.workspaces).toEqual(['ws-1']);
      expect(row.user_modified).toBe(false);
    }
  });

  it('migrates workspace-scoped checkpoint rules from the previous claude+codex template onto gemini too', () => {
    for (const id of [ID, 'checkpoint_busy_agent']) {
      const current = DEFAULT_OVERLORD_RULES[id];
      const preGeminiSeq = structuredClone(current.sequence.slice(0, 2));
      preGeminiSeq[0].text = PREP_UNTIL_NOV_24.text;
      preGeminiSeq[1].runtimes = ['claude', 'codex'];
      const scoped = rule({
        ...structuredClone(current),
        default_id: id,
        workspaces: ['ws-1'],
        sequence: preGeminiSeq,
        user_modified: true,
      });
      const seeded = seedDefaultOverlordRules([scoped], []);
      const row = seeded!.find((x) => x.default_id === id)!;
      expect(row.sequence[1].runtimes).toEqual(['claude', 'codex', 'gemini']);
      expect(row.sequence[2]).toEqual({ kind: 'process', text: 'resume', timeout_seconds: 600, on_timeout: 'abort' });
      expect(row.workspaces).toEqual(['ws-1']);
      expect(row.user_modified).toBe(false);
    }
  });

  it('adds the post-compact resume step to both defaults and migrates flagged 2-step copies onto it', () => {
    for (const id of [ID, 'checkpoint_busy_agent']) {
      const current = DEFAULT_OVERLORD_RULES[id];
      expect(current.sequence).toHaveLength(3);
      expect(current.sequence[2]).toEqual({
        kind: 'process',
        text: 'resume',
        timeout_seconds: 600,
        on_timeout: 'abort',
      });

      const prevTwoStep = rule({
        ...structuredClone(current),
        default_id: id,
        workspaces: ['ws-1'],
        enabled: false,
        sequence: structuredClone(current.sequence.slice(0, 2)),
        user_modified: true,
      });
      const migrated = seedDefaultOverlordRules([prevTwoStep], [])!.find((x) => x.default_id === id)!;
      expect(migrated.sequence).toEqual(current.sequence);
      expect(migrated.workspaces).toEqual(['ws-1']);
      expect(migrated.enabled).toBe(false);
      expect(migrated.user_modified).toBe(false);

      // A rule already adjusted to match the new 3-step template clears user_modified too.
      const alreadyAdjusted = rule({
        ...structuredClone(current),
        default_id: id,
        user_modified: true,
      });
      const cleared = seedDefaultOverlordRules([alreadyAdjusted], [])!.find((x) => x.default_id === id)!;
      expect(cleared.sequence).toEqual(current.sequence);
      expect(cleared.user_modified).toBe(false);
    }
  });

  it('moves every untouched idle-only default onto busy-or-idle', () => {
    // The checkpoint is idle-only again, on purpose: its busy half is a separate rule.
    const others = Object.entries(DEFAULT_OVERLORD_RULES).filter(([id]) => id !== ID && id !== 'checkpoint_busy_agent');
    for (const [id, t] of others) {
      const old = rule({ ...structuredClone(t), default_id: id, guards: { ...t.guards, agent_state: ['idle'] } });
      const row = seedDefaultOverlordRules([old], [])!.find((x) => x.default_id === id)!;
      expect(row.guards.agent_state).toEqual(['idle', 'active']);
    }
  });

  it('clears the flag on a copy identical to the current template', () => {
    const seeded = seedDefaultOverlordRules([shipped({ user_modified: true })], []);
    expect(seeded!.find((x) => x.default_id === ID)!.user_modified).toBe(false);
  });

  it('leaves a real edit frozen', () => {
    const mine = [...OLD_SEQUENCE.slice(0, 1), { ...OLD_SEQUENCE[1], text: 'My own wording.' }, OLD_SEQUENCE[2]];
    const r = shipped({ sequence: mine, user_modified: true });
    const seeded = seedDefaultOverlordRules([r], []);
    // null = nothing changed; otherwise the row must still be there, untouched.
    const row = seeded ? seeded.find((x) => x.id === r.id) : r;
    expect(row).toBeDefined();
    expect(row!.sequence[1].text).toBe('My own wording.');
    expect(row!.user_modified).toBe(true);
  });

  it('reports no change for an untouched, current rule', () => {
    const all = Object.entries(DEFAULT_OVERLORD_RULES).map(([id, t]) => rule({ ...structuredClone(t), default_id: id }));
    expect(seedDefaultOverlordRules(all, [])).toBeNull();
  });
});

describe('pruneHiddenDefaultOverlordRules', () => {
  it('forgets a deletion of a template that has since been retired', () => {
    expect(pruneHiddenDefaultOverlordRules([RETIRED])).toEqual([]);
  });

  it('returns null when every hidden id still resolves, so nothing is written', () => {
    const live = Object.keys(DEFAULT_OVERLORD_RULES)[0];
    expect(pruneHiddenDefaultOverlordRules([live])).toBeNull();
    expect(pruneHiddenDefaultOverlordRules([])).toBeNull();
  });

  it('keeps live ids while dropping retired ones', () => {
    const live = Object.keys(DEFAULT_OVERLORD_RULES)[0];
    expect(pruneHiddenDefaultOverlordRules([live, RETIRED])).toEqual([live]);
  });

  it('a hidden default is not re-seeded, so agreement stays agreement', () => {
    const live = Object.keys(DEFAULT_OVERLORD_RULES)[0];
    const seeded = seedDefaultOverlordRules([], [live]);
    expect((seeded ?? []).some((r) => r.default_id === live)).toBe(false);
  });
});
