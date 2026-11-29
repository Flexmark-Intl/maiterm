/** Who judges a task in Review (docs/tasks-run-order.md §6.1–6.2).
 *
 *  `reviewer` is `'agent'` (the agent checks its own work with reviewers that haven't seen it),
 *  `'human'`, or `''` — plain review that waits for the human, which is what every row already
 *  in Review before this existed reads as. Pure, so the MCP handler and the panel apply one rule. */

export type ReviewerAsk = 'human' | 'agent';

export function isReviewerAsk(v: unknown): v is ReviewerAsk {
  return v === 'human' || v === 'agent';
}

/** What the agent is told when maiTerm turns a second agent review into the human's. */
export const ESCALATED_TO_HUMAN =
  'This task already went through one agent review, so it now waits for your human\'s review.';

/** The reviewer fields after one status change.
 *
 *  - Moving INTO review with no reviewer asked for stamps `'agent'`, the decided default.
 *  - An asked-for reviewer is stored as given.
 *  - An agent review sending the task from review back to todo counts a round.
 *  - Landing in review as `'agent'` once a round has been counted becomes `'human'`
 *    (`escalated`), so an agent can't loop on its own reviews.
 *  - Leaving review to anything else leaves the reviewer alone: it is only read in review. */
export function settleReviewer(
  prev: { status: string; reviewer?: string | null; review_rounds?: number | null },
  nextStatus: string,
  asked?: ReviewerAsk,
): { reviewer: string; review_rounds: number; escalated: boolean } {
  let reviewer = prev.reviewer ?? '';
  let rounds = prev.review_rounds ?? 0;
  if (prev.status === 'review' && nextStatus === 'todo' && reviewer === 'agent') rounds += 1;
  const entering = nextStatus === 'review' && prev.status !== 'review';
  if (asked) reviewer = asked;
  else if (entering) reviewer = 'agent';
  let escalated = false;
  if (nextStatus === 'review' && (entering || asked) && reviewer === 'agent' && rounds >= 1) {
    reviewer = 'human';
    escalated = true;
  }
  return { reviewer, review_rounds: rounds, escalated };
}
