/** Who judges a finished task (docs/tasks-run-order.md §6.1, §6.5).
 *
 *  Review is the agent's: `reviewer` `'agent'` means the agent checks its own work
 *  with reviewers that haven't seen it, and the queue moves on meanwhile. Work that needs the
 *  human's look is NOT held in Review: it is Done with `awaiting_check` ("Check it"), so
 *  whatever depends on it goes ahead, and the row carries Looks good / Needs changes. Something
 *  the agent cannot get past without the human is a blocker (a decision card), never a review.
 *  Pure, so the MCP handler and the panel apply one rule. */

import type { Task, TaskBlocker, TaskStatus } from '$lib/tauri/types';

export type ReviewerAsk = 'human' | 'agent';

export function isReviewerAsk(v: unknown): v is ReviewerAsk {
  return v === 'human' || v === 'agent';
}

/** Done and waiting for the human's look. */
export function needsCheck(t: Pick<Task, 'status' | 'awaiting_check'>): boolean {
  return t.status === 'done' && !!t.awaiting_check;
}

/** What the agent is told when its review request becomes the human's check. */
export const SENT_TO_CHECK =
  'Your human reviews this one, so maiTerm marked it done and flagged it for them to check. ' +
  'Carry on with your next task: if they want changes, it comes back to your list with their note.';

/** What the agent is told when maiTerm turns a second agent review into a decision. */
export const ESCALATED_TO_DECISION =
  'An agent review already sent this task back once, so maiTerm asked your human what to do ' +
  'with it instead of a second review. Carry on with your next task; their answer comes to you.';

/** The decision card a second agent review becomes. The answer is typed back to the agent,
 *  which acts on it, so every option is something it can do on its own. */
export function escalationBlocker(now = new Date().toISOString()): TaskBlocker {
  return {
    kind: 'decision',
    question: 'The agent fixed what its review found. Ship it, or flag it for you to check?',
    context:
      'An agent review already sent this task back once. Rather than reviewing its own fix ' +
      'again, the agent asks you. The task’s notes say what the review found.',
    options: [
      { label: 'Ship it', detail: 'Mark it done.', recommended: true },
      { label: 'Flag it for me to check', detail: 'Mark it done, flagged on its row for you to check.' },
      { label: 'Drop it', detail: 'Decided against: it does not count as done.' },
    ],
    asked_at: now,
    asked_by: 'agent',
  };
}

/** A lane the HUMAN set (the panel's Set status, the board's drag and stepper). Not the agent's
 *  rule: a human move is never an agent review round and never escalates, Review from a human
 *  is the agent's review, and a human's own Done is not flagged for their own check. Mirrors
 *  Rust's `Task::set_status_by_human` (the phone). */
export function settleHumanStatus(
  prev: { status: string; reviewer?: string | null; awaiting_check?: boolean | null },
  status: TaskStatus,
): Pick<Task, 'status' | 'reviewer' | 'awaiting_check'> {
  const entering = status === 'review' && prev.status !== 'review';
  return {
    status,
    reviewer: entering ? 'agent' : (prev.reviewer ?? ''),
    awaiting_check: status === 'done' && prev.status === 'done' && !!prev.awaiting_check,
  };
}

export interface Settled {
  /** The lane the row ends in: the one asked for, or `done` (a check) or `blocked` (a decision). */
  status: TaskStatus;
  reviewer: string;
  review_rounds: number;
  awaiting_check: boolean;
  /** The decision card a second agent review became, when it did. */
  blocker?: TaskBlocker;
  /** Words for the agent when the row did not land where it asked. */
  notice?: string;
}

/** The review fields after one status change.
 *
 *  - Moving INTO review with no reviewer asked for and none stored stamps `'agent'`, the
 *    decided default. A stored reviewer is kept.
 *  - Review for the human (`'human'`, or an empty reviewer from before review kinds) is Done
 *    awaiting the human's check instead. So is `done` asked with reviewer `'human'`.
 *  - An agent review sending the task from review back to todo or active counts a round.
 *  - Landing in review as `'agent'` once a round has been counted becomes a decision card
 *    (`blocked`), so an agent can't loop on its own reviews.
 *  - The check flag lives only on a Done row: any other lane clears it. */
export function settleReviewer(
  prev: { status: string; reviewer?: string | null; review_rounds?: number | null; awaiting_check?: boolean | null },
  nextStatus: TaskStatus,
  asked?: ReviewerAsk,
): Settled {
  let reviewer = prev.reviewer ?? '';
  let rounds = prev.review_rounds ?? 0;
  // Sent back to work, whether queued (todo) or picked up at once (active): either way the
  // agent's review found something.
  if (prev.status === 'review' && (nextStatus === 'todo' || nextStatus === 'active') && reviewer === 'agent') rounds += 1;
  const entering = nextStatus === 'review' && prev.status !== 'review';
  if (asked) reviewer = asked;
  // Only an EMPTY reviewer takes the default. One the agent declared earlier (at creation, on
  // an earlier update) or the human chose is what review means for this task; a plain
  // "status: review" must not quietly turn the human's check into the agent's review.
  else if (entering && !reviewer) reviewer = 'agent';
  const base = { reviewer, review_rounds: rounds };
  if (nextStatus === 'review' && reviewer !== 'agent') {
    return { ...base, status: 'done', reviewer: '', awaiting_check: true, notice: SENT_TO_CHECK };
  }
  if (nextStatus === 'review' && (entering || asked) && rounds >= 1) {
    return { ...base, status: 'blocked', awaiting_check: false, blocker: escalationBlocker(), notice: ESCALATED_TO_DECISION };
  }
  if (nextStatus === 'done') {
    // Becoming done now, asked now or declared earlier (at creation); or already flagged and
    // staying done. A row that was already done is never flagged again: an agent re-sending its
    // list after a compact must not re-flag a check the human already cleared.
    const check =
      (prev.status !== 'done' && reviewer === 'human') ||
      (!!prev.awaiting_check && prev.status === 'done');
    return { ...base, status: 'done', reviewer: check ? '' : reviewer, awaiting_check: check };
  }
  return { ...base, status: nextStatus, awaiting_check: false };
}
