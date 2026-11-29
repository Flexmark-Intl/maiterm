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
 *  - Moving INTO review with no reviewer asked for and none stored stamps `'agent'`, the
 *    decided default. A stored reviewer is kept.
 *  - An asked-for reviewer is stored as given.
 *  - An agent review sending the task from review back to todo or active counts a round.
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
  // Sent back to work, whether queued (todo) or picked up at once (active): either way the
  // agent's review found something, and the next pass is the human's.
  if (prev.status === 'review' && (nextStatus === 'todo' || nextStatus === 'active') && reviewer === 'agent') rounds += 1;
  const entering = nextStatus === 'review' && prev.status !== 'review';
  if (asked) reviewer = asked;
  // Only an EMPTY reviewer takes the default. One the agent declared earlier (at creation, on
  // an earlier update) or the human chose before sending the task back is what review means
  // for this task; a plain "status: review" must not quietly turn the human's review into the
  // agent's. A leftover 'agent' still escalates below once a round has been counted.
  else if (entering && !reviewer) reviewer = 'agent';
  let escalated = false;
  if (nextStatus === 'review' && (entering || asked) && reviewer === 'agent' && rounds >= 1) {
    reviewer = 'human';
    escalated = true;
  }
  return { reviewer, review_rounds: rounds, escalated };
}
