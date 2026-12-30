import { afterEach, beforeEach, expect, it, vi } from 'vitest';

const { end, notify } = vi.hoisted(() => ({ end: vi.fn(), notify: vi.fn() }));
vi.mock('$lib/tauri/commands', () => ({ endLeftoverAgent: end }));
vi.mock('$lib/stores/notificationDispatch', () => ({ dispatch: notify }));
vi.mock('@tauri-apps/plugin-log', () => ({ info: vi.fn() }));

import { mayResumeOverSsh } from './leftoverAgent';

const ask = (cmd = 'claude --resume abc') => mayResumeOverSsh('t1', 'API', 'ssh me@host', cmd);

beforeEach(() => { vi.useFakeTimers(); end.mockReset(); notify.mockReset(); });
afterEach(() => vi.useRealTimers());

it('resumes when nothing is left, or the host cannot be asked at all', async () => {
  end.mockResolvedValueOnce('clear');
  expect(await ask()).toBe(true);
  end.mockResolvedValueOnce('unreachable');
  expect(await ask()).toBe(true);
  expect(notify).not.toHaveBeenCalled();
});

it('asks an unclear host again, and resumes once it is clear', async () => {
  end.mockRejectedValueOnce(new Error('x')).mockResolvedValueOnce('unsure').mockResolvedValueOnce('clear');
  const answer = ask();
  await vi.runAllTimersAsync();
  expect(await answer).toBe(true);
  expect(end).toHaveBeenCalledTimes(3);
});

it('never resumes on a guess, and says so', async () => {
  end.mockResolvedValue('unsure');
  const answer = ask();
  await vi.runAllTimersAsync();
  expect(await answer).toBe(false);
  expect(end).toHaveBeenCalledTimes(3);
  expect(notify).toHaveBeenCalledTimes(1);
});

it('leaves an agent in tmux alone, unless the resume goes back into tmux', async () => {
  end.mockResolvedValue('kept');
  expect(await ask()).toBe(false);
  expect(await ask('claude --resume tmux-notes')).toBe(false);
  expect(await ask('tmux attach -t api || claude')).toBe(true);
  expect(await ask('cd x && /usr/bin/screen -r')).toBe(true);
});
