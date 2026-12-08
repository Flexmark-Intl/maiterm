import type {
  OverlordCondition,
  OverlordGate,
  OverlordLedgerOutcome,
  OverlordRule,
  OverlordStep,
} from '$lib/tauri/types';

/**
 * Shared presentation vocabulary for the Overlord surfaces.
 *
 * The rules ARE the product surface (docs/overlord.md §5), and a rule the human can't
 * read at a glance is a rule they can't trust with the human's own authority. Every
 * screen renders the same phrasing from here — board, preferences editor, approval
 * prompt — so a rule never reads differently depending on where you meet it.
 */

/**
 * The agent states a rule may fire in when it names none: idle AND busy. An agent mid-turn
 * takes a typed directive the way it takes the human's own typing (queued, or folded into the
 * running turn), so waiting for idle only delivered "commit and push, don't start anything new"
 * after the agent had started something new. A `permission` prompt is never typed into.
 */
export const DEFAULT_AGENT_STATES: ('idle' | 'active' | 'permission')[] = ['idle', 'active'];

// ── Conditions ────────────────────────────────────────────────────────────────

export type ContextCondition = Extract<OverlordCondition, { event: 'context_pct' }>;

/** "130k", "1.5M": the tokens in a rule's own words. */
function fmtTokens(n: number): string {
  if (n >= 1_000_000) return `${+(n / 1_000_000).toFixed(1)}M`;
  return n >= 1000 ? `${Math.round(n / 1000)}k` : String(n);
}

/**
 * Whether a tab has reached a `context_pct` condition: the percentage AND any token floor.
 * A floor with no reading is not met: an unknown size is never a reason to fire.
 */
export function contextConditionMet(
  when: ContextCondition,
  facts: { context_pct?: number; context_used?: number } | undefined,
): boolean {
  if (facts?.context_pct === undefined || facts.context_pct < when.at_or_above) return false;
  return when.min_tokens === undefined || (facts.context_used ?? 0) >= when.min_tokens;
}

/**
 * The percentage of THIS window at which a condition fires. The floor can be the higher of
 * the two: 35% and 130k fires at 65% of a 200k window and at 35% of a 1M one. With no known
 * window, only the percentage can be stated.
 */
export function contextFiresAtPct(when: ContextCondition, contextLimit: number | undefined): number {
  if (!when.min_tokens || !contextLimit) return when.at_or_above;
  return Math.max(when.at_or_above, Math.ceil((when.min_tokens / contextLimit) * 100));
}

/** Full clause: "context reaches 55%". Reads after the word "When". */
export function describeCondition(when: OverlordCondition): string {
  switch (when.event) {
    case 'context_pct':
      return `context reaches ${when.at_or_above}%${when.min_tokens ? ` and ${fmtTokens(when.min_tokens)} tokens` : ''}`;
    case 'turn_end': return 'a turn ends';
    case 'commit': return 'a commit lands';
    case 'tab_idle': return `a tab idles ${fmtMinutes(when.minutes)}`;
    case 'task_stale': return `a task goes stale ${when.days}d`;
    case 'agent_unready': return 'an agent is running but unbound';
    case 'no_todo_list': return 'real work is not on the task list';
    case 'permission_pending': return `a permission waits ${fmtMinutes(when.minutes)}`;
    case 'directive_unacked': return `a directive goes unacked ${fmtMinutes(when.minutes)}`;
  }
}

/** Two-word chip label for dense rows. */
export function conditionChip(when: OverlordCondition): string {
  switch (when.event) {
    case 'context_pct':
      return `${when.at_or_above}%${when.min_tokens ? ` ${fmtTokens(when.min_tokens).toUpperCase()}` : ''} CTX`;
    case 'turn_end': return 'TURN END';
    case 'commit': return 'COMMIT';
    case 'tab_idle': return `IDLE ${when.minutes}M`;
    case 'task_stale': return `STALE ${when.days}D`;
    case 'agent_unready': return 'UNREADY';
    case 'no_todo_list': return 'UNTRACKED';
    case 'permission_pending': return `PERM ${when.minutes}M`;
    case 'directive_unacked': return `UNACKED ${when.minutes}M`;
  }
}

/**
 * The signal each condition reads — shown as a hint so a rule's cost is legible.
 *
 * It also has to be honest about WHICH RUNTIMES resolve it, because a rule that silently
 * covers two of your three agent kinds is the same defect as one that can't fire at all.
 * Claude and Antigravity (`agy`, wire key `'gemini'`) carry turns, token usage, and git
 * commit detection; Codex's tail carries turns and token usage but no commit markers.
 * Only `commit` used to disclose its limit, and it named the wrong set.
 */
export function conditionSource(when: OverlordCondition): string {
  switch (when.event) {
    case 'context_pct':
    case 'tab_idle': return 'transcript tail · cached · every runtime';
    case 'turn_end':
    case 'permission_pending': return 'agent hooks';
    case 'commit': return 'git commit tool calls · Claude & Antigravity';
    case 'no_todo_list': return 'maiTerm tasks + context size · every runtime';
    case 'task_stale': return 'board timers · every runtime';
    case 'agent_unready': return 'agent state + liveness probe · every runtime';
    case 'directive_unacked': return 'directive ledger · every runtime';
  }
}

/** What kind of thing a deck escalation card is. Every card used to be chipped
 *  "escalation", which made a tab that hit a wall look identical to one that asked for a
 *  decision and to a step that timed out — three different next moves under one word. */
export function escalationLabel(kind: string): string {
  switch (kind) {
    case 'blocked': return 'blocked';
    case 'step_timeout': return 'timed out';
    case 'directive_unacked': return 'unacked';
    case 'agent_report': return 'from agent';
    default: return 'escalation';
  }
}

// ── Steps & gates ─────────────────────────────────────────────────────────────

export function describeGate(gate: OverlordGate | null | undefined): string {
  if (!gate) return 'then move on';
  switch (gate.until) {
    case 'turn_end': return 'wait for the turn to finish';
    case 'ack': return 'wait for an ack';
    case 'context_below': return `wait until context drops under ${gate.pct}%`;
    case 'idle_ms': return `wait for ${Math.round(gate.ms / 1000)}s of quiet`;
  }
}

export function gateChip(gate: OverlordGate | null | undefined): string {
  if (!gate) return 'NO WAIT';
  switch (gate.until) {
    case 'turn_end': return 'TURN';
    case 'ack': return 'ACK';
    case 'context_below': return `< ${gate.pct}%`;
    case 'idle_ms': return `${Math.round(gate.ms / 1000)}s QUIET`;
  }
}

/** One-line summary of what a rule actually does, for collapsed rows. */
export function sequenceSummary(sequence: OverlordStep[]): string {
  if (!sequence.length) return 'no steps';
  const slash = sequence.filter((s) => s.kind === 'slash');
  const talk = sequence.filter((s) => s.kind === 'process');
  const parts: string[] = [];
  if (talk.length) parts.push(`${talk.length} directive${talk.length === 1 ? '' : 's'}`);
  if (slash.length) parts.push(slash.map((s) => s.text).join(' '));
  return parts.join(' + ');
}

export function scopeLabel(rule: OverlordRule, nameOf: (id: string) => string): string {
  if (!rule.workspaces.length) return 'every workspace';
  if (rule.workspaces.length === 1) return nameOf(rule.workspaces[0]);
  return `${rule.workspaces.length} workspaces`;
}

/**
 * Repair the guards a condition would otherwise contradict.
 *
 * Three conditions describe a state the DEFAULT guards exclude by definition, so a rule
 * carrying both is born dead. The human editor applied this coupling and the MCP path did
 * not — `AGENT_RULE_GUARDS` handled only `agent_unready` — so an agent-proposed
 * `permission_pending` or `directive_unacked` rule arrived unfireable, and the approval
 * modal cheerfully asked the human to approve it.
 *
 * This is the repair; `ruleWarnings` below is the same knowledge stated as a diagnosis.
 * They must agree — every warning here has a matching clause there.
 */
export function guardsForCondition(
  guards: OverlordRule['guards'],
  event: OverlordCondition['event'],
): OverlordRule['guards'] {
  // The condition MEANS no agent is running; requiring a live REPL makes it unfireable.
  if (event === 'agent_unready') return { ...guards, require_live_repl: false };
  // The condition needs the agent stopped at a prompt, which `idle` excludes.
  if (event === 'permission_pending') {
    const st = guards.agent_state ?? DEFAULT_AGENT_STATES;
    return st.includes('permission') ? guards : { ...guards, agent_state: [...st, 'permission'] };
  }
  // The condition needs an outstanding directive; "serialize" requires there be none.
  if (event === 'directive_unacked') return { ...guards, only_if_no_outstanding: false };
  return guards;
}

/** Guard combinations that make a condition unreachable — surfaced inline so a rule
 *  can never be silently dead (the engine inverts agent_state for agent_unready). */
export function ruleWarnings(rule: OverlordRule): string[] {
  const out: string[] = [];
  const states = rule.guards.agent_state ?? DEFAULT_AGENT_STATES;
  if (rule.when.event === 'permission_pending' && !states.includes('permission')) {
    out.push('This never fires: the condition needs the agent in “permission”, but the guard excludes it.');
  }
  if (rule.when.event === 'directive_unacked' && rule.guards.only_if_no_outstanding) {
    out.push('This never fires: the condition needs an outstanding directive, but “serialize” requires none.');
  }
  if (rule.when.event === 'agent_unready' && rule.guards.require_live_repl) {
    out.push('This never fires: the condition means no agent is running, but a live REPL is required.');
  }
  if (!rule.sequence.length || rule.sequence.every((s) => !s.text.trim())) {
    out.push('No directive text — nothing would be sent.');
  }
  // A slash step waits for the turn to end, so it needs a state other than `active` to go in.
  if (rule.sequence.some((s) => s.kind === 'slash' && s.text.trim()) && !states.some((s) => s !== 'active')) {
    out.push('A slash command here can never run: it waits for the turn to end, but the guard allows only “active”.');
  }
  // Runtime coverage is NOT warned about here. It belongs to `conditionSource`, which
  // states it neutrally where the condition is picked: every context_pct rule — including
  // the shipped default — is blind to Gemini, and turning that into a red warning on rules
  // that are working perfectly for the tabs the human actually runs is how a warning stops
  // being read. A warning here means the rule cannot fire AT ALL.
  return out;
}

// ── Ledger ────────────────────────────────────────────────────────────────────

export function outcomeTone(outcome: OverlordLedgerOutcome): 'good' | 'warn' | 'bad' | 'muted' {
  switch (outcome) {
    case 'sent':
    case 'acked': return 'good';
    case 'timed_out':
    case 'aborted':
    case 'proposed': return 'warn';
    case 'blocked_no_repl':
    case 'blocked_guard': return 'bad';
    case 'skipped_runtime': return 'muted';
  }
}

export function outcomeLabel(outcome: OverlordLedgerOutcome): string {
  switch (outcome) {
    case 'sent': return 'sent';
    case 'acked': return 'acked';
    case 'timed_out': return 'timed out';
    case 'aborted': return 'aborted';
    case 'proposed': return 'proposed';
    case 'blocked_no_repl': return 'no live repl';
    case 'blocked_guard': return 'guard blocked';
    case 'skipped_runtime': return 'skipped';
  }
}

// ── Time ──────────────────────────────────────────────────────────────────────

function fmtMinutes(m: number): string {
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  const rem = m % 60;
  return rem ? `${h}h${rem}m` : `${h}h`;
}

/** Compact age: 2d, 4h, 12m, now. */
export function fmtAge(at: number | string | undefined | null, now = Date.now()): string {
  if (at === undefined || at === null) return '—';
  const ms = now - (typeof at === 'number' ? at : Date.parse(at));
  if (!Number.isFinite(ms) || ms < 0) return '—';
  const d = Math.floor(ms / 86_400_000);
  if (d > 0) return `${d}d`;
  const h = Math.floor(ms / 3_600_000);
  if (h > 0) return `${h}h`;
  const m = Math.floor(ms / 60_000);
  if (m > 0) return `${m}m`;
  return 'now';
}

// ── Manual fire ───────────────────────────────────────────────────────────────

/**
 * Why `fireRule` / `checkpointTab` refused, in words. One vocabulary for the deck's
 * Checkpoint button, the fleet card's Trigger menu and the composer bar's, so a refusal
 * reads the same wherever the human met it. A button that silently does nothing is the
 * exact failure the Overlord surfaces were built to remove.
 */
export function fireRefusal(reason: string | undefined, what = 'that'): string {
  switch (reason) {
    case 'tab_unbound':
      return "That tab's agent is running but hasn't registered with maiTerm, so nothing can be sent to it yet. A starting agent registers on its own within seconds.";
    case 'tab_ready':
      return "That tab's agent is already registered and running. This rule is for one that isn't.";
    case 'tab_permission':
      return 'That tab is stopped at a permission prompt. Answer it first — this rule waits for the agent to be idle.';
    case 'tab_stopped':
      return `Nothing is running in that tab, so there's nothing to run ${what} on.`;
    case 'tab_unknown':
    case 'tab_no_terminal':
      return "That tab isn't loaded in this window, so it can't be checked or driven. Open its workspace and try again.";
    case 'outstanding':
      return 'That tab is still working on an earlier directive.';
    case 'already_running':
      return 'A ritual is already running on that tab.';
    case 'no_rule':
      return 'No rule with a sequence to run.';
    default:
      return `Couldn't start ${what} (${reason ?? 'unknown'}).`;
  }
}

/** Cooldown in human units for the rules editor. */
export function fmtSeconds(s: number): string {
  if (s <= 0) return 'none';
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.round(s / 60)}m`;
  return `${+(s / 3600).toFixed(1)}h`;
}
