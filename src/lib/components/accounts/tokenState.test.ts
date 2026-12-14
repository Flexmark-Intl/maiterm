import { expect, it } from 'vitest';
import { tokenState } from './tokenState';

it('never treats metadata as proof of Keychain access', () => {
  const now = Math.floor(Date.now() / 1000);
  expect(tokenState(null, now)).toBe('unavailable');
  expect(tokenState(null)).toBe('unavailable');
  expect(tokenState(undefined, now)).toBe('checking');
  expect(tokenState(false, now)).toBe('missing');
  expect(tokenState(true)).toBe('unrecorded');
  expect(tokenState(true, now - 366 * 86400)).toBe('expired');
  expect(tokenState(true, now)).toBe('usable');
});
