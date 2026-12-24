import { describe, expect, it } from 'vitest';
import {
  AGENT_ONLY_ESCALATIONS,
  BOARD_ONLY_ESCALATIONS,
  DEDUPED_ESCALATIONS,
  RECOVERED_STATES,
  isDeliverableToAgent,
  isHumanEscalation,
  replyEscalationKind,
  type OverlordEscalationKind,
} from './escalations';

describe('Overlord escalation audiences', () => {
  it('routes bare blocked status reports to the Overlord agent only, not human Needs you', () => {
    expect(replyEscalationKind({ kind: 'ready', state: 'blocked' })).toBe('blocked');
    expect(replyEscalationKind({ kind: 'status', state: 'blocked' })).toBe('blocked');
    expect(AGENT_ONLY_ESCALATIONS.has('blocked')).toBe(true);
    expect(isHumanEscalation('blocked')).toBe(false);
    expect(isDeliverableToAgent({ kind: 'blocked' }, false)).toBe(true);
    expect(isDeliverableToAgent({ kind: 'blocked' }, true)).toBe(true);
    expect(DEDUPED_ESCALATIONS.has('blocked')).toBe(true);
  });

  it('keeps explicit escalate and needs_human reports on human Needs you as agent_report', () => {
    expect(replyEscalationKind({ kind: 'escalate', state: 'blocked' })).toBe('agent_report');
    expect(replyEscalationKind({ kind: 'status', state: 'blocked', needs_human: true })).toBe('agent_report');
    expect(replyEscalationKind({ kind: 'status', state: 'working', needs_human: true })).toBe('agent_report');
    expect(isHumanEscalation('agent_report')).toBe(true);
    expect(BOARD_ONLY_ESCALATIONS.has('agent_report')).toBe(true);
    // Board-only when escalationsToOverlord is off; deliverable to agent only when stamped + on.
    expect(isDeliverableToAgent({ kind: 'agent_report', toAgent: true }, false)).toBe(false);
    expect(isDeliverableToAgent({ kind: 'agent_report', toAgent: false }, true)).toBe(false);
    expect(isDeliverableToAgent({ kind: 'agent_report', toAgent: true }, true)).toBe(true);
  });

  it('keeps human Needs you limited to agent_report, step_timeout, and directive_unacked', () => {
    const allKinds: OverlordEscalationKind[] = [
      'step_timeout',
      'blocked',
      'directive_unacked',
      'permission_stuck',
      'agent_report',
      'drive_reply',
      'task_handoff',
      'task_dropped',
    ];
    expect(allKinds.filter(isHumanEscalation)).toEqual([
      'step_timeout',
      'directive_unacked',
      'agent_report',
    ]);
  });

  it('raises no escalation on non-blocked routine reports and keeps recovered-state allowlist strict', () => {
    expect(replyEscalationKind({ kind: 'ready', state: 'idle' })).toBeNull();
    expect(replyEscalationKind({ kind: 'status', state: 'working' })).toBeNull();
    expect(replyEscalationKind({ kind: 'ack', state: 'done' })).toBeNull();
    expect(RECOVERED_STATES.has('working')).toBe(true);
    expect(RECOVERED_STATES.has('done')).toBe(true);
    expect(RECOVERED_STATES.has('idle')).toBe(true);
    expect(RECOVERED_STATES.has('blocked')).toBe(false);
    expect(RECOVERED_STATES.has('stuck')).toBe(false);
  });
});
