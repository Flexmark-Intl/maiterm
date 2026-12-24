import { describe, expect, it } from 'vitest';
import { stripScrollDelta } from './horizontalWheel';

const wheel = (deltaX: number, deltaY: number, deltaMode = 0, cancelable = true) =>
  stripScrollDelta({ deltaX, deltaY, deltaMode, cancelable }, 900);

describe('stripScrollDelta', () => {
  it('leaves a sideways swipe to the browser, whatever its vertical wobble', () => {
    expect(wheel(20, 0)).toBeNull();
    expect(wheel(20, 2)).toBeNull();
    expect(wheel(-20, 3)).toBeNull();
    expect(wheel(5, 5)).toBeNull();
  });

  it('turns vertical movement into sideways scrolling, both ways', () => {
    expect(wheel(0, 30)).toBe(30);
    expect(wheel(2, -30)).toBe(-30);
  });

  it('scales wheels that report lines or pages', () => {
    expect(wheel(0, 3, 1)).toBe(48);
    expect(wheel(0, -1, 2)).toBe(-900);
  });

  it('keeps out of a gesture the browser already owns', () => {
    expect(wheel(0, 4, 0, false)).toBeNull();
  });
});
