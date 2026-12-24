/**
 * Pure audience and routing policy for Overlord escalations (docs/overlord.md §3.1, §9.1.1).
 *
 * Three audiences:
 * - `AGENT_ONLY_ESCALATIONS`: delivered to the Overlord agent and deleted on delivery; hidden
 *   from human Needs you (desktop Overlord deck, sidebar badge, phone mirror, doorbell push).
 * - `BOARD_ONLY_ESCALATIONS`: shown on the human's board/phone, never queued for the Overlord
 *   agent unless `toAgent` was stamped under `escalationsToOverlord` (§9.1.2).
 * - Everything else (`step_timeout`, `directive_unacked`): shown on both the human's board and
 *   the Overlord agent's queue.
 */

export type OverlordEscalationKind =
  | 'step_timeout'
  | 'blocked'
  | 'directive_unacked'
  | 'permission_stuck'
  | 'agent_report'
  | 'drive_reply'
  | 'task_handoff'
  | 'task_dropped';

/** Escalation kinds addressed to the Overlord AGENT rather than the human. The deck and phone
 *  hide these, so nobody will ever dismiss one — `consumeEscalations` therefore DELETES them on
 *  delivery instead of marking them read, and `sweepUndeliverableEscalations` expires them by
 *  TTL when no agent tab is running.
 *
 *  Bare `replyToOverlord(..., state: 'blocked')` reports live here: priming tells agents to
 *  surface human questions via a task `blocker` and to call `replyToOverlord` on start /
 *  compaction-resume, so a bare `blocked` status report (e.g. a tab resuming while waiting on
 *  its own decision card) is supervisor status, not a separate human card. Explicit
 *  `needs_human` / `kind: 'escalate'` reports still file `agent_report` on the human board. */
export const AGENT_ONLY_ESCALATIONS = new Set<OverlordEscalationKind>([
  'blocked',
  'drive_reply',
  'permission_stuck',
  'task_handoff',
  'task_dropped',
]);

/** Escalations that carry a HUMAN's board action to the agent rather than the engine's own
 *  judgement. They outlive exemption of the tab they name (`sweepClosedTabs`). */
export const HUMAN_BOARD_ESCALATIONS = new Set<OverlordEscalationKind>(['task_handoff', 'task_dropped']);

/** Escalations addressed to the human's BOARD ONLY — never queued for the Overlord agent unless
 *  the human enabled `escalationsToOverlord` (docs/overlord.md §9.1.2). */
export const BOARD_ONLY_ESCALATIONS = new Set<OverlordEscalationKind>(['agent_report']);

/** Kinds where a second card for the same tab is the SAME fact restated, so `escalate` refreshes
 *  the open unread entry in place instead of appending duplicates before the Overlord agent
 *  pulls (or while no agent tab is running). */
export const DEDUPED_ESCALATIONS = new Set<OverlordEscalationKind>(['blocked']);

/** `replyToOverlord` states that mean a tab is no longer blocked, so its open `blocked`
 *  escalation can be withdrawn. Spelled out as an allowlist rather than `!== 'blocked'` so an
 *  off-vocabulary state cannot retract a live wait. */
export const RECOVERED_STATES = new Set(['working', 'done', 'idle']);

/** Whether an escalation surfaces on the human's board (desktop Overlord deck, sidebar badge,
 *  phone Needs you, doorbell push). */
export function isHumanEscalation(kind: OverlordEscalationKind): boolean {
  return !AGENT_ONLY_ESCALATIONS.has(kind);
}

/** Whether an escalation enters the Overlord agent's queue (`consumeEscalations` + doorbell). */
export function isDeliverableToAgent(
  e: { kind: OverlordEscalationKind; toAgent?: boolean },
  escalationsToOverlord: boolean,
): boolean {
  if (e.kind === 'agent_report') return !!e.toAgent && escalationsToOverlord;
  return !BOARD_ONLY_ESCALATIONS.has(e.kind);
}

/** Which escalation kind (if any) a `replyToOverlord` call raises. Explicit human asks
 *  (`needs_human` or `kind: 'escalate'`) file `agent_report` (human board); a bare
 *  `state: 'blocked'` status files `blocked` (agent-only). */
export function replyEscalationKind(args: {
  kind: string;
  state: string;
  needs_human?: boolean;
}): 'agent_report' | 'blocked' | null {
  if (args.needs_human || args.kind === 'escalate') return 'agent_report';
  if (args.state === 'blocked') return 'blocked';
  return null;
}
