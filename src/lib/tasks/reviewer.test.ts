import { describe, expect, it } from 'vitest';
import { isReviewerAsk, needsCheck, settleHumanStatus, settleReviewer } from './reviewer';

describe('settleReviewer', () => {
  it('stamps agent when a task moves into review with no reviewer asked', () => {
    const r = settleReviewer({ status: 'active' }, 'review');
    expect(r).toMatchObject({ status: 'review', reviewer: 'agent', review_rounds: 0, awaiting_check: false });
    expect(r.blocker).toBeUndefined();
    expect(r.notice).toBeUndefined();
  });

  it('turns review for the human into Done awaiting their check, and says so', () => {
    const r = settleReviewer({ status: 'active' }, 'review', 'human');
    expect(r).toMatchObject({ status: 'done', reviewer: '', awaiting_check: true });
    expect(r.notice).toMatch(/flagged it for them to check/);
    // Declared at creation: a plain move into review is still the human's.
    expect(settleReviewer({ status: 'todo', reviewer: 'human' }, 'review')).toMatchObject({ status: 'done', awaiting_check: true });
  });

  it('flags done asked with reviewer human, or declared human at creation', () => {
    expect(settleReviewer({ status: 'active' }, 'done', 'human')).toMatchObject({ status: 'done', awaiting_check: true });
    expect(settleReviewer({ status: 'active', reviewer: 'human' }, 'done')).toMatchObject({ status: 'done', awaiting_check: true });
    expect(settleReviewer({ status: 'active' }, 'done')).toMatchObject({ status: 'done', awaiting_check: false });
  });

  it('passes an agent review without a flag', () => {
    expect(settleReviewer({ status: 'review', reviewer: 'agent' }, 'done')).toMatchObject({ status: 'done', reviewer: 'agent', awaiting_check: false });
  });

  it('keeps the flag while the row stays done, and clears it in any other lane', () => {
    const flagged = { status: 'done', awaiting_check: true };
    expect(settleReviewer(flagged, 'done').awaiting_check).toBe(true);
    expect(settleReviewer(flagged, 'todo')).toMatchObject({ status: 'todo', awaiting_check: false });
    expect(settleReviewer(flagged, 'dropped').awaiting_check).toBe(false);
  });

  it('counts a round when an agent review sends the task back to todo or Active', () => {
    expect(settleReviewer({ status: 'review', reviewer: 'agent' }, 'todo').review_rounds).toBe(1);
    expect(settleReviewer({ status: 'review', reviewer: 'agent' }, 'active').review_rounds).toBe(1);
  });

  it('turns a second agent review into a decision card, stamped or asked', () => {
    const prev = { status: 'active', reviewer: 'agent', review_rounds: 1 };
    for (const r of [settleReviewer(prev, 'review'), settleReviewer(prev, 'review', 'agent')]) {
      expect(r).toMatchObject({ status: 'blocked', review_rounds: 1, awaiting_check: false });
      expect(r.blocker?.kind).toBe('decision');
      expect(r.blocker?.options?.map((o) => o.label)).toEqual(['Ship it', 'Flag it for me to check', 'Drop it']);
      expect(r.notice).toMatch(/asked your human/);
    }
    // Asking for the human's check instead is never held up.
    expect(settleReviewer(prev, 'review', 'human')).toMatchObject({ status: 'done', awaiting_check: true });
  });

  it('does not re-stamp an agent review already in review', () => {
    expect(settleReviewer({ status: 'review', reviewer: 'agent' }, 'review')).toMatchObject({ status: 'review', reviewer: 'agent' });
  });

  it('accepts only human or agent as an ask', () => {
    expect(isReviewerAsk('human')).toBe(true);
    expect(isReviewerAsk('agent')).toBe(true);
    expect(isReviewerAsk('')).toBe(false);
    expect(isReviewerAsk('bob')).toBe(false);
  });
});

describe('needsCheck', () => {
  it('is only a Done row with the flag', () => {
    expect(needsCheck({ status: 'done', awaiting_check: true })).toBe(true);
    expect(needsCheck({ status: 'done' })).toBe(false);
    expect(needsCheck({ status: 'todo', awaiting_check: true })).toBe(false);
  });
});

describe('review fixes from review', () => {
  it('does not re-flag a Done row when an agent re-sends reviewer human', () => {
    expect(settleReviewer({ status: 'done', awaiting_check: false }, 'done', 'human').awaiting_check).toBe(false);
  });
});

describe('settleHumanStatus', () => {
  it('makes a human Review the agent\'s, never escalates or counts a round', () => {
    expect(settleHumanStatus({ status: 'todo', reviewer: 'agent' }, 'review')).toEqual({ status: 'review', reviewer: 'agent', awaiting_check: false });
    expect(settleHumanStatus({ status: 'review', reviewer: 'agent' }, 'todo')).toEqual({ status: 'todo', reviewer: 'agent', awaiting_check: false });
  });
  it('never flags a human\'s own Done, keeps a flag that stays Done, clears it elsewhere', () => {
    expect(settleHumanStatus({ status: 'todo', reviewer: 'human' }, 'done').awaiting_check).toBe(false);
    expect(settleHumanStatus({ status: 'done', awaiting_check: true }, 'done').awaiting_check).toBe(true);
    expect(settleHumanStatus({ status: 'done', awaiting_check: true }, 'todo').awaiting_check).toBe(false);
  });
});
