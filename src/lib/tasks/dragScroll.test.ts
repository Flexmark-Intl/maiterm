import { describe, expect, it } from 'vitest';
import { computeDragScrollVelocity, DEFAULT_MAX_PX_PER_SEC } from './dragScroll';

const rect = { top: 100, bottom: 500, left: 600, right: 900 };

describe('computeDragScrollVelocity', () => {
  it('returns 0 when the container is not scrollable or pointer is outside horizontal bounds', () => {
    expect(computeDragScrollVelocity({ clientX: 700, clientY: 105, rect, scrollTop: 0, scrollHeight: 400, clientHeight: 400 })).toBe(0);
    expect(computeDragScrollVelocity({ clientX: 599, clientY: 495, rect, scrollTop: 50, scrollHeight: 1000, clientHeight: 400 })).toBe(0);
    expect(computeDragScrollVelocity({ clientX: 901, clientY: 495, rect, scrollTop: 50, scrollHeight: 1000, clientHeight: 400 })).toBe(0);
  });

  it('returns 0 in the middle dead zone and beyond overshoot bounds', () => {
    expect(computeDragScrollVelocity({ clientX: 700, clientY: 300, rect, scrollTop: 200, scrollHeight: 1000, clientHeight: 400 })).toBe(0);
    expect(computeDragScrollVelocity({ clientX: 700, clientY: 50, rect, scrollTop: 200, scrollHeight: 1000, clientHeight: 400 })).toBe(0);
    expect(computeDragScrollVelocity({ clientX: 700, clientY: 550, rect, scrollTop: 200, scrollHeight: 1000, clientHeight: 400 })).toBe(0);
  });

  it('scrolls up near the top edge and stops at scrollTop 0', () => {
    const gentle = computeDragScrollVelocity({ clientX: 700, clientY: 140, rect, scrollTop: 200, scrollHeight: 1000, clientHeight: 400 });
    const fast = computeDragScrollVelocity({ clientX: 700, clientY: 100, rect, scrollTop: 200, scrollHeight: 1000, clientHeight: 400 });
    const overshoot = computeDragScrollVelocity({ clientX: 700, clientY: 80, rect, scrollTop: 200, scrollHeight: 1000, clientHeight: 400 });
    expect(gentle).toBeLessThan(0);
    expect(fast).toBeLessThan(gentle);
    expect(fast).toBeCloseTo(-DEFAULT_MAX_PX_PER_SEC);
    expect(overshoot).toBeCloseTo(-DEFAULT_MAX_PX_PER_SEC);
    expect(computeDragScrollVelocity({ clientX: 700, clientY: 100, rect, scrollTop: 0, scrollHeight: 1000, clientHeight: 400 })).toBe(0);
  });

  it('scrolls down near the bottom edge and stops at maxScroll', () => {
    const gentle = computeDragScrollVelocity({ clientX: 700, clientY: 460, rect, scrollTop: 200, scrollHeight: 1000, clientHeight: 400 });
    const fast = computeDragScrollVelocity({ clientX: 700, clientY: 500, rect, scrollTop: 200, scrollHeight: 1000, clientHeight: 400 });
    const overshoot = computeDragScrollVelocity({ clientX: 700, clientY: 520, rect, scrollTop: 200, scrollHeight: 1000, clientHeight: 400 });
    expect(gentle).toBeGreaterThan(0);
    expect(fast).toBeGreaterThan(gentle);
    expect(fast).toBeCloseTo(DEFAULT_MAX_PX_PER_SEC);
    expect(overshoot).toBeCloseTo(DEFAULT_MAX_PX_PER_SEC);
    expect(computeDragScrollVelocity({ clientX: 700, clientY: 500, rect, scrollTop: 600, scrollHeight: 1000, clientHeight: 400 })).toBe(0);
  });

  it('preserves a middle dead zone in very short panels', () => {
    const shortRect = { top: 100, bottom: 190, left: 600, right: 900 };
    expect(computeDragScrollVelocity({ clientX: 700, clientY: 145, rect: shortRect, scrollTop: 100, scrollHeight: 500, clientHeight: 90 })).toBe(0);
    expect(computeDragScrollVelocity({ clientX: 700, clientY: 105, rect: shortRect, scrollTop: 100, scrollHeight: 500, clientHeight: 90 })).toBeLessThan(0);
    expect(computeDragScrollVelocity({ clientX: 700, clientY: 185, rect: shortRect, scrollTop: 100, scrollHeight: 500, clientHeight: 90 })).toBeGreaterThan(0);
  });

  it('respects asymmetric top and bottom overshoot bounds', () => {
    const base = { clientX: 700, rect, scrollTop: 200, scrollHeight: 1000, clientHeight: 400, overshootTopPx: 30, overshootBottomPx: 0 };
    expect(computeDragScrollVelocity({ ...base, clientY: 70 })).toBeCloseTo(-DEFAULT_MAX_PX_PER_SEC);
    expect(computeDragScrollVelocity({ ...base, clientY: 69 })).toBe(0);
    expect(computeDragScrollVelocity({ ...base, clientY: 500 })).toBeCloseTo(DEFAULT_MAX_PX_PER_SEC);
    expect(computeDragScrollVelocity({ ...base, clientY: 501 })).toBe(0);
  });
});
