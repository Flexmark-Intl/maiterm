import { describe, expect, it } from 'vitest';
import { CARD_FRESH_MS, createCardShiftState, isCardFresh, updateCardShifts } from './cardShiftGuard';

describe('cardShiftGuard', () => {
  it('does not mark existing cards as shifted on deliberate initial open', () => {
    const s0 = createCardShiftState();
    const s1 = updateCardShifts(s0, ['a', 'b'], 10_000);
    expect(s1.prevKeys).toEqual(['a', 'b']);
    expect(s1.shiftedAt).toEqual({});
  });

  it('guards all visible cards on programmatic initial open when guardInitial is true', () => {
    const s = updateCardShifts(createCardShiftState(), ['a', 'b'], 10_000, { guardInitial: true });
    expect(s.prevKeys).toEqual(['a', 'b']);
    expect(s.shiftedAt).toEqual({ a: 10_000, b: 10_000 });
  });

  it('guards only newly appended cards on top-anchored lists without locking cards above them', () => {
    let s = updateCardShifts(createCardShiftState(), ['a', 'b'], 10_000);
    s = updateCardShifts(s, ['a', 'b', 'c'], 12_000);
    expect(s.shiftedAt).toEqual({ c: 12_000 });
  });

  it('guards all cards on bottom-anchored lists when tail items are added or removed', () => {
    let s = updateCardShifts(createCardShiftState(), ['a', 'b'], 10_000, { anchor: 'bottom' });
    expect(s.shiftedAt).toEqual({});

    // Appending 'c' grows a bottom-anchored list upward, moving 'a' and 'b'.
    s = updateCardShifts(s, ['a', 'b', 'c'], 12_000, { anchor: 'bottom' });
    expect(s.shiftedAt).toEqual({ a: 12_000, b: 12_000, c: 12_000 });

    // Identical keys preserve prior timestamps without extending them.
    s = updateCardShifts(s, ['a', 'b', 'c'], 12_500, { anchor: 'bottom' });
    expect(s.shiftedAt).toEqual({ a: 12_000, b: 12_000, c: 12_000 });

    // Removing tail 'c' shrinks a bottom-anchored list downward, moving 'a' and 'b'.
    s = updateCardShifts(s, ['a', 'b'], 14_000, { anchor: 'bottom' });
    expect(s.shiftedAt).toEqual({ a: 14_000, b: 14_000 });
  });

  it('guards all cards at and below an insertion or banner change above them', () => {
    let s = updateCardShifts(createCardShiftState(), ['banner:', 'b', 'c'], 10_000);
    s = updateCardShifts(s, ['banner:1', 'b'], 12_000);
    expect(s.shiftedAt).toEqual({ 'banner:1': 12_000, b: 12_000 });
  });

  it('guards cards that slide up when a card above is removed, but not cards above a tail removal on top-anchored lists', () => {
    let s = updateCardShifts(createCardShiftState(), ['a', 'b', 'c'], 10_000);
    // Removing tail 'c' does not move 'a' or 'b'.
    s = updateCardShifts(s, ['a', 'b'], 11_000);
    expect(s.shiftedAt).toEqual({});

    // Removing 'a' slides 'b' up into 'a's slot -> 'b' is guarded.
    s = updateCardShifts(s, ['b'], 12_000);
    expect(s.shiftedAt).toEqual({ b: 12_000 });
  });

  it('guards a card arriving into an already-open empty list and a card replacing another in-place', () => {
    let s = updateCardShifts(createCardShiftState(), [], 10_000);
    s = updateCardShifts(s, ['a'], 11_000);
    expect(s.shiftedAt).toEqual({ a: 11_000 });

    s = updateCardShifts(s, ['b'], 13_000);
    expect(s.shiftedAt).toEqual({ b: 13_000 });
  });

  it('is idempotent on identical keys and preserves active shift timestamps on unaffected prefix', () => {
    let s = updateCardShifts(createCardShiftState(), [], 10_000);
    s = updateCardShifts(s, ['a'], 11_000);
    // Identical keys do not extend 'a'.
    s = updateCardShifts(s, ['a'], 11_500);
    expect(s.shiftedAt).toEqual({ a: 11_000 });
    // Appending 'b' preserves 'a's original timestamp rather than clearing or extending it.
    s = updateCardShifts(s, ['a', 'b'], 11_800);
    expect(s.shiftedAt).toEqual({ a: 11_000, b: 11_800 });
  });

  it('isCardFresh enforces both askedAt and shiftedAt windows and ignores future timestamps', () => {
    const now = 20_000;
    // Existing card on initial open: asked 5 s ago, shiftedAt = 0 -> clickable immediately.
    expect(isCardFresh(now - 5_000, 0, now)).toBe(false);
    // Brand-new card asked 500 ms ago -> guarded.
    expect(isCardFresh(now - 500, 0, now)).toBe(true);
    // Exact boundary -> settled.
    expect(isCardFresh(now - CARD_FRESH_MS, 0, now)).toBe(false);
    // Older card shifted 400 ms ago -> guarded.
    expect(isCardFresh(now - 60_000, now - 400, now)).toBe(true);
    // Older card shifted 1500 ms ago -> settled.
    expect(isCardFresh(now - 60_000, now - CARD_FRESH_MS, now)).toBe(false);
    // Future askedAt (clock skew) or NaN does not permanently lock the card.
    expect(isCardFresh(now + 5_000, 0, now)).toBe(false);
    expect(isCardFresh(Number.NaN, 0, now)).toBe(false);
  });
});
