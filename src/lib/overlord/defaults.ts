import type { OverlordRule } from '$lib/tauri/types';

/**
 * App-provided default Overlord rules (docs/overlord.md §5, §7). Keyed by stable
 * default_id, same lifecycle contract as DEFAULT_TRIGGERS: seeded on startup, hideable,
 * auto-updated while un-modified, frozen once the user edits. "Edited" is judged by content,
 * not the `user_modified` flag alone — see PREVIOUS_DEFAULT_OVERLORD_RULES, and record the old
 * version there whenever you change a template here.
 *
 * Rules are seeded ENABLED — the engine only runs when `overlord_enabled` is on, and
 * propose-mode (default) additionally holds every directive for a human click, so an
 * enabled seed can't type into anything by surprise.
 */
/**
 * The checkpoint ritual, shared by the two rules below.
 *
 * The floor is below where Claude auto-compacts on a small window (about 167k, measured) by
 * enough to fit the prep turn. Well under 1M, the percentage is what decides.
 */
const CHECKPOINT_MIN_TOKENS = 130_000;
const CHECKPOINT_SEQUENCE: OverlordRule['sequence'] = [
  {
    kind: 'process',
    // One prep turn, not two: a separate "Prepare for compaction." after this asked for
    // the same work again and spent a whole turn on "already done".
    // One line: this is typed into the agent's input box.
    // The memory sentence: a shell write into Claude's memory folder raises a permission prompt
    // that waits for the human, which stalled a checkpoint for 25 minutes (2026-11-24). The
    // Deshittify memory hook refuses one at once; this saves the round trip.
    text: "Prepare for compaction: commit finished work (never half-finished work) and update any docs, memory and code comments that need it. Change memory files only with your Write or Edit tool, never a shell command: a shell write there waits for your human. Clean up your own tasks on the maiTerm board (listTasks, scope 'tab'): mark finished ones done, drop ones that are outdated or superseded, and fix any stale status or title. On the task you are in the middle of, add a note saying where you are and what comes next, so you can pick it up after compaction. Leave other tabs' tasks and anything waiting on your human alone.",
    await: { until: 'turn_end' },
    timeout_seconds: 900,
    on_timeout: 'abort',
  },
  {
    // Claude, Codex, and Antigravity (agy, wire key 'gemini') all take /compact.
    // Without a runtime listed here, the prep turn would run and the context would stay high,
    // so the rule would prep the same tab again every time its limits allowed.
    kind: 'slash',
    text: '/compact',
    runtimes: ['claude', 'codex', 'gemini'],
    await: { until: 'context_below', pct: 30 },
    timeout_seconds: 300,
    on_timeout: 'notify_human',
  },
  {
    // Prompt the compacted agent to pick its work right back up (fire-and-forget so the ritual
    // releases the tab immediately instead of holding an outstanding slot through the resumed turn).
    kind: 'process',
    text: 'resume',
    timeout_seconds: 600,
    on_timeout: 'abort',
  },
];

export const DEFAULT_OVERLORD_RULES: Record<string, Omit<OverlordRule, 'id' | 'enabled' | 'workspaces' | 'default_id'>> = {
  checkpoint_at_context_pressure: {
    name: 'Checkpoint before compaction',
    description:
      'When an idle agent reaches 35% context and 130k tokens, have it commit finished work, update docs/memory, clean up its tasks and note where it is, then compact.',
    cooldown: 1800,
    when: { event: 'context_pct', at_or_above: 35, min_tokens: CHECKPOINT_MIN_TOKENS },
    guards: {
      agent_state: ['idle'],
      min_quiet_ms: 3000,
      require_live_repl: true,
      max_per_hour: 1,
      only_if_no_outstanding: true,
    },
    sequence: CHECKPOINT_SEQUENCE,
  },

  // The same ritual for an agent that never goes idle. Later than the idle rule because this
  // one interrupts work. It shares that rule's cooldown (`cooldownStartedAt`).
  //
  // `agent_state` gates every STEP as well as the fire, and a slash step never runs in
  // `active`. So `idle` has to stay listed or /compact can never go in. At an idle tab this
  // rule and the idle one both qualify, and the shared cooldown lets only one fire.
  checkpoint_busy_agent: {
    name: 'Checkpoint a busy agent',
    description:
      'When a working agent reaches 55% context and 130k tokens, interrupt it to run the same checkpoint, instead of hitting the auto-compact wall mid-thought.',
    cooldown: 1800,
    when: { event: 'context_pct', at_or_above: 55, min_tokens: CHECKPOINT_MIN_TOKENS },
    guards: {
      agent_state: ['idle', 'active'],
      min_quiet_ms: 3000,
      require_live_repl: true,
      max_per_hour: 1,
      only_if_no_outstanding: true,
    },
    sequence: CHECKPOINT_SEQUENCE,
  },

  // The method lives in maiTerm's getReviewBrief tool (claude_code/review_brief.rs,
  // docs/overlord.md §9.5), not here: typed text should be short, and a brief that changes in
  // the tool reaches every copy of this rule without a migration. The tool also knows the
  // commits since this tab's last review, which matters because this rule fires at most twice
  // an hour and an agent that commits logically makes several.
  review_after_commit: {
    name: 'Review after commit',
    description:
      "After a commit lands, have the agent get non-trivial work reviewed, following maiTerm's review brief, before moving on.",
    cooldown: 3600,
    when: { event: 'commit' },
    guards: {
      agent_state: ['idle', 'active'],
      min_quiet_ms: 3000,
      require_live_repl: true,
      max_per_hour: 2,
      only_if_no_outstanding: true,
    },
    sequence: [
      {
        kind: 'process',
        text: "A commit landed. If it is more than a trivial change, call maiTerm's getReviewBrief tool and follow it before moving on. If it is trivial, carry on.",
        await: { until: 'turn_end' },
        timeout_seconds: 1800,
        on_timeout: 'continue',
      },
    ],
  },

  // `reinit_unbound_agent` lived here and is GONE (2026-09-21). It typed `/maiterm init`
  // at any tab whose agent was running but unbound, up to 3×/hour. Binding is no longer
  // something a tab has to be told to do: the SessionStart hook carries the tab id and
  // session id, and every request carries `x-maiterm-tab`, so a live agent is bound from
  // its first breath and `initSession` is REPAIR only. The rule was firing an obsolete
  // command at a condition that should no longer arise, and when it misfired it typed a
  // slash command into somebody's session.
  //
  // What did NOT go with it, deliberately:
  //   - the `agent_unready` EVENT, still selectable in the rules editor and still in the
  //     proposeRuleChanges schema — a user or agent can still build a rule on it, and all
  //     the engine machinery below is keyed on the event (or on the text typed), never on
  //     this rule's id, so it stays correct for one;
  // `recoverTab` and the triage deck's re-bind sweep went later (2026-10-21): recoverTab now
  // only relaunches a stopped agent, and nothing in maiTerm types `/maiterm init`.

  todo_hygiene: {
    name: 'Keep a task list',
    description:
      'A tab doing sustained work with nothing on the maiTerm task list gets nudged to record it.',
    cooldown: 14400,
    when: { event: 'no_todo_list' },
    guards: {
      agent_state: ['idle', 'active'],
      min_quiet_ms: 3000,
      require_live_repl: true,
      max_per_hour: 1,
      only_if_no_outstanding: true,
    },
    sequence: [
      {
        kind: 'process',
        text: "If the current work is multi-step, track it: call createTasks with what you're actually working on, so nothing gets lost and your human can see it. If it's a one-off, ignore this.",
        await: { until: 'turn_end' },
        timeout_seconds: 600,
        on_timeout: 'continue',
      },
    ],
  },
};

/** The defaults that are one job: they share a cooldown and a card (`overlord.svelte.ts`). A
 *  human's own `context_pct` rule is a different job and stays out of it. */
export const CHECKPOINT_DEFAULT_IDS: ReadonlySet<string> = new Set([
  'checkpoint_at_context_pressure',
  'checkpoint_busy_agent',
]);

/**
 * A default split out of an older one, keyed to that one, which must come first in
 * DEFAULT_OVERLORD_RULES. It arrives on the human's terms for the job: with the same on/off and
 * scope, and not at all if they deleted, edited or superseded the rule it came from. A new
 * enabled, global rule would otherwise undo each of those decisions.
 */
const SPLIT_FROM: Record<string, string> = {
  checkpoint_busy_agent: 'checkpoint_at_context_pressure',
};

type OverlordRuleTemplate = (typeof DEFAULT_OVERLORD_RULES)[string];

/**
 * Earlier versions of a default, by default_id. **When you change a template above, push its
 * old fields here** (the template fields only — `matchesTemplate` compares nothing else).
 *
 * `user_modified` is not evidence of an edit: scoping a rule to a workspace sets it, and so
 * does a field changed and changed back. A rule whose template fields still equal a version
 * we shipped holds no words of the human's, so the seeder migrates it whatever the flag says.
 * Without this list a flagged-but-untouched rule is frozen at whatever we shipped when the
 * flag got set — which is how a checkpoint kept its redundant "Prepare for compaction." step.
 */
const PREVIOUS_DEFAULT_OVERLORD_RULES: Record<string, OverlordRuleTemplate[]> = {
  checkpoint_at_context_pressure: [
    // Until 2026-10-05: prep split across two turns that asked for the same work.
    // Written out in full, never spread from the live template: a later change there would
    // silently rewrite this "old" version and it would stop matching what really shipped.
    {
      name: 'Checkpoint before compaction',
      description:
        'At ~55% context, have the agent update docs/memory, prepare for compaction, then compact — instead of hitting the auto-compact wall mid-thought.',
      cooldown: 1800,
      when: { event: 'context_pct', at_or_above: 55 },
      guards: {
        agent_state: ['idle'],
        min_quiet_ms: 3000,
        require_live_repl: true,
        max_per_hour: 1,
        only_if_no_outstanding: true,
      },
      sequence: [
        {
          kind: 'process',
          text: 'Before we continue — make sure any relevant docs, memory, code comments and tasks are updated if needed.',
          await: { until: 'turn_end' },
          timeout_seconds: 900,
          on_timeout: 'abort',
        },
        {
          kind: 'process',
          text: 'Prepare for compaction.',
          await: { until: 'turn_end' },
          timeout_seconds: 600,
          on_timeout: 'abort',
        },
        {
          kind: 'slash',
          text: '/compact',
          runtimes: ['claude'],
          await: { until: 'context_below', pct: 30 },
          timeout_seconds: 300,
          on_timeout: 'notify_human',
        },
      ],
    },
    // Until 2026-10-19: idle-only. A busy agent now takes a rule's message (docs/overlord.md §3).
    {
      name: 'Checkpoint before compaction',
      description:
        'At ~55% context, have the agent update docs/memory, prepare for compaction, then compact — instead of hitting the auto-compact wall mid-thought.',
      cooldown: 1800,
      when: { event: 'context_pct', at_or_above: 55 },
      guards: {
        agent_state: ['idle'],
        min_quiet_ms: 3000,
        require_live_repl: true,
        max_per_hour: 1,
        only_if_no_outstanding: true,
      },
      sequence: [
        {
          kind: 'process',
          text: 'Prepare for compaction: make sure any relevant docs, memory, code comments and tasks are updated if needed.',
          await: { until: 'turn_end' },
          timeout_seconds: 900,
          on_timeout: 'abort',
        },
        {
          kind: 'slash',
          text: '/compact',
          runtimes: ['claude'],
          await: { until: 'context_below', pct: 30 },
          timeout_seconds: 300,
          on_timeout: 'notify_human',
        },
      ],
    },
    // Until 2026-10-31: no commit, no note of where the agent is, and "tasks ... updated"
    // left outdated rows on the board.
    {
      name: 'Checkpoint before compaction',
      description:
        'At ~55% context, have the agent update docs/memory, prepare for compaction, then compact — instead of hitting the auto-compact wall mid-thought.',
      cooldown: 1800,
      when: { event: 'context_pct', at_or_above: 55 },
      guards: {
        agent_state: ['idle', 'active'],
        min_quiet_ms: 3000,
        require_live_repl: true,
        max_per_hour: 1,
        only_if_no_outstanding: true,
      },
      sequence: [
        {
          kind: 'process',
          text: 'Prepare for compaction: make sure any relevant docs, memory, code comments and tasks are updated if needed.',
          await: { until: 'turn_end' },
          timeout_seconds: 900,
          on_timeout: 'abort',
        },
        {
          kind: 'slash',
          text: '/compact',
          runtimes: ['claude'],
          await: { until: 'context_below', pct: 30 },
          timeout_seconds: 300,
          on_timeout: 'notify_human',
        },
      ],
    },
    // Until 2026-10-31: one 55% rule for idle and busy agents alike, a percentage with no
    // floor, and a /compact only Claude got, so a Codex tab repeated the prep with no compaction.
    {
      name: 'Checkpoint before compaction',
      description:
        'At ~55% context, have the agent commit finished work, update docs/memory, clean up its tasks and note where it is, then compact — instead of hitting the auto-compact wall mid-thought.',
      cooldown: 1800,
      when: { event: 'context_pct', at_or_above: 55 },
      guards: {
        agent_state: ['idle', 'active'],
        min_quiet_ms: 3000,
        require_live_repl: true,
        max_per_hour: 1,
        only_if_no_outstanding: true,
      },
      sequence: [
        {
          kind: 'process',
          text: "Prepare for compaction: commit finished work (never half-finished work) and update any docs, memory and code comments that need it. Clean up your own tasks on the maiTerm board (listTasks, scope 'tab'): mark finished ones done, drop ones that are outdated or superseded, and fix any stale status or title. On the task you are in the middle of, add a note saying where you are and what comes next, so you can pick it up after compaction. Leave other tabs' tasks and anything waiting on your human alone.",
          await: { until: 'turn_end' },
          timeout_seconds: 900,
          on_timeout: 'abort',
        },
        {
          kind: 'slash',
          text: '/compact',
          runtimes: ['claude'],
          await: { until: 'context_below', pct: 30 },
          timeout_seconds: 300,
          on_timeout: 'notify_human',
        },
      ],
    },
    // Until 2026-11-20: /compact skipped Gemini before Antigravity (`agy`) gained transcript context telemetry.
    {
      name: 'Checkpoint before compaction',
      description:
        'When an idle agent reaches 35% context and 130k tokens, have it commit finished work, update docs/memory, clean up its tasks and note where it is, then compact.',
      cooldown: 1800,
      when: { event: 'context_pct', at_or_above: 35, min_tokens: 130_000 },
      guards: {
        agent_state: ['idle'],
        min_quiet_ms: 3000,
        require_live_repl: true,
        max_per_hour: 1,
        only_if_no_outstanding: true,
      },
      sequence: [
        {
          kind: 'process',
          text: "Prepare for compaction: commit finished work (never half-finished work) and update any docs, memory and code comments that need it. Clean up your own tasks on the maiTerm board (listTasks, scope 'tab'): mark finished ones done, drop ones that are outdated or superseded, and fix any stale status or title. On the task you are in the middle of, add a note saying where you are and what comes next, so you can pick it up after compaction. Leave other tabs' tasks and anything waiting on your human alone.",
          await: { until: 'turn_end' },
          timeout_seconds: 900,
          on_timeout: 'abort',
        },
        {
          kind: 'slash',
          text: '/compact',
          runtimes: ['claude', 'codex'],
          await: { until: 'context_below', pct: 30 },
          timeout_seconds: 300,
          on_timeout: 'notify_human',
        },
      ],
    },
    // Until 2026-11-24: the prep step didn't say to change memory with Write/Edit.
    {
      name: 'Checkpoint before compaction',
      description:
        'When an idle agent reaches 35% context and 130k tokens, have it commit finished work, update docs/memory, clean up its tasks and note where it is, then compact.',
      cooldown: 1800,
      when: { event: 'context_pct', at_or_above: 35, min_tokens: 130_000 },
      guards: {
        agent_state: ['idle'],
        min_quiet_ms: 3000,
        require_live_repl: true,
        max_per_hour: 1,
        only_if_no_outstanding: true,
      },
      sequence: [
        {
          kind: 'process',
          text: "Prepare for compaction: commit finished work (never half-finished work) and update any docs, memory and code comments that need it. Clean up your own tasks on the maiTerm board (listTasks, scope 'tab'): mark finished ones done, drop ones that are outdated or superseded, and fix any stale status or title. On the task you are in the middle of, add a note saying where you are and what comes next, so you can pick it up after compaction. Leave other tabs' tasks and anything waiting on your human alone.",
          await: { until: 'turn_end' },
          timeout_seconds: 900,
          on_timeout: 'abort',
        },
        {
          kind: 'slash',
          text: '/compact',
          runtimes: ['claude', 'codex', 'gemini'],
          await: { until: 'context_below', pct: 30 },
          timeout_seconds: 300,
          on_timeout: 'notify_human',
        },
      ],
    },
    // Until 2026-12-01: ended at /compact with no follow-up `resume` step.
    {
      name: 'Checkpoint before compaction',
      description:
        'When an idle agent reaches 35% context and 130k tokens, have it commit finished work, update docs/memory, clean up its tasks and note where it is, then compact.',
      cooldown: 1800,
      when: { event: 'context_pct', at_or_above: 35, min_tokens: 130_000 },
      guards: {
        agent_state: ['idle'],
        min_quiet_ms: 3000,
        require_live_repl: true,
        max_per_hour: 1,
        only_if_no_outstanding: true,
      },
      sequence: [
        {
          kind: 'process',
          text: "Prepare for compaction: commit finished work (never half-finished work) and update any docs, memory and code comments that need it. Change memory files only with your Write or Edit tool, never a shell command: a shell write there waits for your human. Clean up your own tasks on the maiTerm board (listTasks, scope 'tab'): mark finished ones done, drop ones that are outdated or superseded, and fix any stale status or title. On the task you are in the middle of, add a note saying where you are and what comes next, so you can pick it up after compaction. Leave other tabs' tasks and anything waiting on your human alone.",
          await: { until: 'turn_end' },
          timeout_seconds: 900,
          on_timeout: 'abort',
        },
        {
          kind: 'slash',
          text: '/compact',
          runtimes: ['claude', 'codex', 'gemini'],
          await: { until: 'context_below', pct: 30 },
          timeout_seconds: 300,
          on_timeout: 'notify_human',
        },
      ],
    },
  ],
  checkpoint_busy_agent: [
    // Until 2026-12-01: ended at /compact with no follow-up `resume` step.
    {
      name: 'Checkpoint a busy agent',
      description:
        'When a working agent reaches 55% context and 130k tokens, interrupt it to run the same checkpoint, instead of hitting the auto-compact wall mid-thought.',
      cooldown: 1800,
      when: { event: 'context_pct', at_or_above: 55, min_tokens: 130_000 },
      guards: {
        agent_state: ['idle', 'active'],
        min_quiet_ms: 3000,
        require_live_repl: true,
        max_per_hour: 1,
        only_if_no_outstanding: true,
      },
      sequence: [
        {
          kind: 'process',
          text: "Prepare for compaction: commit finished work (never half-finished work) and update any docs, memory and code comments that need it. Change memory files only with your Write or Edit tool, never a shell command: a shell write there waits for your human. Clean up your own tasks on the maiTerm board (listTasks, scope 'tab'): mark finished ones done, drop ones that are outdated or superseded, and fix any stale status or title. On the task you are in the middle of, add a note saying where you are and what comes next, so you can pick it up after compaction. Leave other tabs' tasks and anything waiting on your human alone.",
          await: { until: 'turn_end' },
          timeout_seconds: 900,
          on_timeout: 'abort',
        },
        {
          kind: 'slash',
          text: '/compact',
          runtimes: ['claude', 'codex', 'gemini'],
          await: { until: 'context_below', pct: 30 },
          timeout_seconds: 300,
          on_timeout: 'notify_human',
        },
      ],
    },
    // Until 2026-11-24: the prep step didn't say to change memory with Write/Edit.
    {
      name: 'Checkpoint a busy agent',
      description:
        'When a working agent reaches 55% context and 130k tokens, interrupt it to run the same checkpoint, instead of hitting the auto-compact wall mid-thought.',
      cooldown: 1800,
      when: { event: 'context_pct', at_or_above: 55, min_tokens: 130_000 },
      guards: {
        agent_state: ['idle', 'active'],
        min_quiet_ms: 3000,
        require_live_repl: true,
        max_per_hour: 1,
        only_if_no_outstanding: true,
      },
      sequence: [
        {
          kind: 'process',
          text: "Prepare for compaction: commit finished work (never half-finished work) and update any docs, memory and code comments that need it. Clean up your own tasks on the maiTerm board (listTasks, scope 'tab'): mark finished ones done, drop ones that are outdated or superseded, and fix any stale status or title. On the task you are in the middle of, add a note saying where you are and what comes next, so you can pick it up after compaction. Leave other tabs' tasks and anything waiting on your human alone.",
          await: { until: 'turn_end' },
          timeout_seconds: 900,
          on_timeout: 'abort',
        },
        {
          kind: 'slash',
          text: '/compact',
          runtimes: ['claude', 'codex', 'gemini'],
          await: { until: 'context_below', pct: 30 },
          timeout_seconds: 300,
          on_timeout: 'notify_human',
        },
      ],
    },
    // Until 2026-11-20: /compact skipped Gemini before Antigravity (`agy`) gained transcript context telemetry.
    {
      name: 'Checkpoint a busy agent',
      description:
        'When a working agent reaches 55% context and 130k tokens, interrupt it to run the same checkpoint, instead of hitting the auto-compact wall mid-thought.',
      cooldown: 1800,
      when: { event: 'context_pct', at_or_above: 55, min_tokens: 130_000 },
      guards: {
        agent_state: ['idle', 'active'],
        min_quiet_ms: 3000,
        require_live_repl: true,
        max_per_hour: 1,
        only_if_no_outstanding: true,
      },
      sequence: [
        {
          kind: 'process',
          text: "Prepare for compaction: commit finished work (never half-finished work) and update any docs, memory and code comments that need it. Clean up your own tasks on the maiTerm board (listTasks, scope 'tab'): mark finished ones done, drop ones that are outdated or superseded, and fix any stale status or title. On the task you are in the middle of, add a note saying where you are and what comes next, so you can pick it up after compaction. Leave other tabs' tasks and anything waiting on your human alone.",
          await: { until: 'turn_end' },
          timeout_seconds: 900,
          on_timeout: 'abort',
        },
        {
          kind: 'slash',
          text: '/compact',
          runtimes: ['claude', 'codex'],
          await: { until: 'context_below', pct: 30 },
          timeout_seconds: 300,
          on_timeout: 'notify_human',
        },
      ],
    },
  ],
  review_after_commit: [
    // Until 2026-11-13: the whole method was one sentence, and it named only the newest commit.
    {
      name: 'Review after commit',
      description:
        'After a commit lands, nudge the agent to have non-trivial work reviewed by a subagent before moving on.',
      cooldown: 3600,
      when: { event: 'commit' },
      guards: {
        agent_state: ['idle', 'active'],
        min_quiet_ms: 3000,
        require_live_repl: true,
        max_per_hour: 2,
        only_if_no_outstanding: true,
      },
      sequence: [
        {
          kind: 'process',
          text: 'If that commit was non-trivial, spin up a subagent to review it for correctness before moving on. If it was a trivial change, skip the review and carry on.',
          await: { until: 'turn_end' },
          timeout_seconds: 1800,
          on_timeout: 'continue',
        },
      ],
    },
    // Until 2026-10-19: idle-only.
    {
      name: 'Review after commit',
      description:
        'After a commit lands, nudge the agent to have non-trivial work reviewed by a subagent before moving on.',
      cooldown: 3600,
      when: { event: 'commit' },
      guards: {
        agent_state: ['idle'],
        min_quiet_ms: 3000,
        require_live_repl: true,
        max_per_hour: 2,
        only_if_no_outstanding: true,
      },
      sequence: [
        {
          kind: 'process',
          text: 'If that commit was non-trivial, spin up a subagent to review it for correctness before moving on. If it was a trivial change, skip the review and carry on.',
          await: { until: 'turn_end' },
          timeout_seconds: 1800,
          on_timeout: 'continue',
        },
      ],
    },
  ],
  todo_hygiene: [
    // Until 2026-10-19: idle-only.
    {
      name: 'Keep a task list',
      description:
        'A tab doing sustained work with nothing on the maiTerm task list gets nudged to record it.',
      cooldown: 14400,
      when: { event: 'no_todo_list' },
      guards: {
        agent_state: ['idle'],
        min_quiet_ms: 3000,
        require_live_repl: true,
        max_per_hour: 1,
        only_if_no_outstanding: true,
      },
      sequence: [
        {
          kind: 'process',
          text: "If the current work is multi-step, track it: call createTasks with what you're actually working on, so nothing gets lost and your human can see it. If it's a one-off, ignore this.",
          await: { until: 'turn_end' },
          timeout_seconds: 600,
          on_timeout: 'continue',
        },
      ],
    },
  ],
};

/** The template-owned fields equal — `enabled` and `workspaces` are the human's either way. */
function matchesTemplate(rule: OverlordRule, tmpl: OverlordRuleTemplate): boolean {
  return (
    rule.name === tmpl.name &&
    (rule.description ?? null) === (tmpl.description ?? null) &&
    rule.cooldown === tmpl.cooldown &&
    stableStringify(rule.when) === stableStringify(tmpl.when) &&
    stableStringify(rule.guards) === stableStringify(tmpl.guards) &&
    stableStringify(rule.sequence) === stableStringify(tmpl.sequence) &&
    stableStringify(rule.supersedes ?? null) === stableStringify(tmpl.supersedes ?? null)
  );
}

/** Key-order-insensitive stringify — persisted rules round-trip through serde, whose
 *  field order need not match the template literals here. Order-sensitive comparison
 *  would re-report "changed" (and re-save preferences) on every launch. */
function stableStringify(v: unknown): string {
  if (Array.isArray(v)) return `[${v.map(stableStringify).join(',')}]`;
  if (v !== null && typeof v === 'object') {
    const entries = Object.entries(v as Record<string, unknown>)
      .filter(([, val]) => val !== undefined)
      .sort(([a], [b]) => (a < b ? -1 : 1));
    return `{${entries.map(([k, val]) => `${JSON.stringify(k)}:${stableStringify(val)}`).join(',')}}`;
  }
  return JSON.stringify(v) ?? 'null';
}

/**
 * Seed default Overlord rules into an existing rule list. Same mechanics as
 * seedDefaultTriggers: removes stale defaults, auto-updates un-modified ones to the
 * latest template, seeds missing ones. Returns the updated list, or null if unchanged.
 *
 * NOTE: assumes ONE rule per default_id (`list.find`) — a workspace-scoped override of
 * a default must be its own rule with default_id null + supersedes (docs/overlord.md §6).
 */
/**
 * Hidden-default ids whose template no longer exists, pruned — or null if all still resolve.
 *
 * `hidden_default_overlord_rules` records defaults the human deleted, so the seeder stops
 * putting them back. When a default is retired from the map its id is stranded there, and an
 * id pointing at nothing makes the Ruleset bar lie: "Restore defaults" renders on
 * `length > 0`, so it shows forever, and clicking it clears the list, finds every remaining
 * template already present and identical, and restores nothing. That is the live state for
 * anyone who had deleted `reinit_unbound_agent` before it was retired.
 *
 * Separate from the seeder because they write different preferences — this one has no rules
 * to return, and folding it in would have `seedDefaultOverlordRules` report "changed" for a
 * list it does not own.
 */
export function pruneHiddenDefaultOverlordRules(hiddenIds: string[]): string[] | null {
  const kept = hiddenIds.filter((id) => id in DEFAULT_OVERLORD_RULES);
  return kept.length === hiddenIds.length ? null : kept;
}

export function seedDefaultOverlordRules(
  existing: OverlordRule[],
  hiddenIds: string[],
): OverlordRule[] | null {
  let list = [...existing];
  let changed = false;

  // A retired template. **A retirement may delete maiTerm's work, never the human's.**
  //
  // An untouched copy is purely app-provided — every word in it is ours, so dropping it
  // drops our own row and takes nothing from them. A copy they EDITED is theirs: it keeps
  // its name, its text, its guards and its place in the list, and merely stops being a
  // default. It is un-adoptable afterwards (`default_id: null`), which is what it already
  // was in the only sense that mattered to them.
  //
  // `user_modified` is cleared with it, and that is load-bearing rather than tidiness: the
  // editor renders an "edited" chip and enables **Reset to default** on that flag alone,
  // without consulting `default_id`. Left set, a preserved rule would offer a reset button
  // whose handler looks up a template that no longer exists and returns silently.
  //
  // The one case where a retirement may remove something of theirs is when they removed it
  // too — a default the human deleted is not in this list at all, it is an id in
  // `hiddenIds`, and `pruneHiddenDefaultOverlordRules` syncs that side. Agreement, not loss.
  const kept: OverlordRule[] = [];
  for (const r of list) {
    if (!r.default_id || r.default_id in DEFAULT_OVERLORD_RULES) { kept.push(r); continue; }
    changed = true;
    if (r.user_modified) kept.push({ ...r, default_id: null, user_modified: false });
  }
  list = kept;

  for (const [defaultId, tmpl] of Object.entries(DEFAULT_OVERLORD_RULES)) {
    if (hiddenIds.includes(defaultId)) continue;

    const linked = list.find(r => r.default_id === defaultId);
    if (linked) {
      // Auto-update un-modified defaults — but only when the template actually
      // differs. An unconditional rewrite makes this function report "changed" on
      // every call, which turns every window start into a preferences save + full
      // state-file write + preferences-changed broadcast.
      const same = matchesTemplate(linked, tmpl);
      // A flagged rule still word-for-word one of ours is not an edit (see
      // PREVIOUS_DEFAULT_OVERLORD_RULES): migrate it, and drop the flag so the "edited"
      // chip and Reset button stop claiming otherwise.
      const ours = !linked.user_modified || same
        || (PREVIOUS_DEFAULT_OVERLORD_RULES[defaultId] ?? []).some((prev) => matchesTemplate(linked, prev));
      if (ours && linked.user_modified) {
        linked.user_modified = false;
        changed = true;
      }
      if (ours && !same) {
        linked.name = tmpl.name;
        linked.description = tmpl.description ?? null;
        linked.cooldown = tmpl.cooldown;
        linked.when = structuredClone(tmpl.when);
        linked.guards = structuredClone(tmpl.guards);
        linked.sequence = structuredClone(tmpl.sequence);
        linked.supersedes = tmpl.supersedes ? [...tmpl.supersedes] : undefined;
        changed = true;
      }
      continue;
    }

    const sourceId = SPLIT_FROM[defaultId];
    const source = sourceId ? list.find((r) => r.default_id === sourceId) : undefined;
    if (sourceId) {
      const superseded = source && list.some((r) => r.supersedes?.some((key) => key === source.id || key === sourceId));
      if (!source || source.user_modified || superseded) continue;
    }

    list = [{
      id: crypto.randomUUID(),
      ...structuredClone(tmpl),
      enabled: source?.enabled ?? true,
      workspaces: source ? [...source.workspaces] : [],
      default_id: defaultId,
      origin: 'default',
    }, ...list];
    changed = true;
  }

  return changed ? list : null;
}
