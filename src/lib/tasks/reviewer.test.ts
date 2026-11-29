import { describe, expect, it } from 'vitest';
import { isReviewerAsk, settleReviewer } from './reviewer';

describe('settleReviewer', () => {
  it('stamps agent when a task moves into review with no reviewer asked', () => {
    expect(settleReviewer({ status: 'active' }, 'review')).toEqual({ reviewer: 'agent', review_rounds: 0, escalated: false });
  });

  it('stores an asked reviewer as given', () => {
    expect(settleReviewer({ status: 'active' }, 'review', 'human').reviewer).toBe('human');
    expect(settleReviewer({ status: 'todo', reviewer: 'human' }, 'todo', 'agent').reviewer).toBe('agent');
  });

  it('counts a round when an agent review sends the task back to todo', () => {
    const r = settleReviewer({ status: 'review', reviewer: 'agent' }, 'todo');
    expect(r).toEqual({ reviewer: 'agent', review_rounds: 1, escalated: false });
  });

  it('counts a round when an agent review sends the task straight back to Active', () => {
    // The agent fixing its reviewed row at once: review → active → review must reach the human.
    const back = settleReviewer({ status: 'review', reviewer: 'agent' }, 'active');
    expect(back.review_rounds).toBe(1);
    const again = settleReviewer({ status: 'active', reviewer: back.reviewer, review_rounds: back.review_rounds }, 'review');
    expect(again).toEqual({ reviewer: 'human', review_rounds: 1, escalated: true });
  });

  it('does not count a round for a human review sent back', () => {
    expect(settleReviewer({ status: 'review', reviewer: 'human' }, 'todo').review_rounds).toBe(0);
    expect(settleReviewer({ status: 'review', reviewer: '' }, 'todo').review_rounds).toBe(0);
  });

  it('turns a second agent review into the human\'s, stamped or asked', () => {
    const prev = { status: 'active', reviewer: 'agent', review_rounds: 1 };
    expect(settleReviewer(prev, 'review')).toEqual({ reviewer: 'human', review_rounds: 1, escalated: true });
    expect(settleReviewer(prev, 'review', 'agent').escalated).toBe(true);
    expect(settleReviewer(prev, 'review', 'human')).toEqual({ reviewer: 'human', review_rounds: 1, escalated: false });
  });

  it('does not re-stamp a task already in review, and leaves an old empty reviewer alone', () => {
    expect(settleReviewer({ status: 'review', reviewer: '' }, 'review').reviewer).toBe('');
  });

  it('leaves the reviewer alone when the task leaves review for anything but a counted todo', () => {
    expect(settleReviewer({ status: 'review', reviewer: 'agent' }, 'done')).toEqual({ reviewer: 'agent', review_rounds: 0, escalated: false });
  });

  it('keeps a reviewer stored before the task enters review', () => {
    // Declared at creation or on an earlier update, or the human's review sent back for fixes:
    // a plain move into review must not turn the human's review into the agent's.
    expect(settleReviewer({ status: 'todo', reviewer: 'human' }, 'review').reviewer).toBe('human');
    expect(settleReviewer({ status: 'active', reviewer: 'human', review_rounds: 0 }, 'review').reviewer).toBe('human');
    // A leftover agent reviewer after a counted round still escalates.
    const again = settleReviewer({ status: 'todo', reviewer: 'agent', review_rounds: 1 }, 'review');
    expect(again).toEqual({ reviewer: 'human', review_rounds: 1, escalated: true });
  });

  it('accepts only human or agent as an ask', () => {
    expect(isReviewerAsk('human')).toBe(true);
    expect(isReviewerAsk('agent')).toBe(true);
    expect(isReviewerAsk('')).toBe(false);
    expect(isReviewerAsk('Human')).toBe(false);
  });
});
