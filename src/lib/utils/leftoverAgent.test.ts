import { afterEach, beforeEach, expect, it, vi } from 'vitest';

const { end, job, input } = vi.hoisted(() => ({ end: vi.fn(), job: vi.fn(), input: vi.fn() }));
vi.mock('$lib/tauri/commands', () => ({ endLeftoverAgent: end, getPtyForegroundJob: job }));
vi.mock('$lib/stores/terminals.svelte', () => ({ terminalsStore: { getLastTakeoverInputAt: input } }));
vi.mock('@tauri-apps/plugin-log', () => ({ info: vi.fn() }));

import { resumeOverSsh } from './leftoverAgent';

const type = vi.fn();
const resume = (tabId = 't1', onHost = true) => resumeOverSsh({ tabId, ptyId: 'p1', sshCommand: 'ssh me@host', onHost, type });

beforeEach(() => {
  vi.useFakeTimers();
  for (const f of [end, job, input, type]) f.mockReset();
  job.mockResolvedValue({ shell_at_prompt: false });
});
afterEach(() => vi.useRealTimers());

it.each(['clear', 'kept', 'unreachable'])('resumes at once when the host says %s', async (answer) => {
  end.mockResolvedValue(answer);
  await resume();
  expect(type).toHaveBeenCalledTimes(1);
  expect(end).toHaveBeenCalledTimes(1);
});

it('leaves an unclear host to the background, and resumes once it is clear', async () => {
  end.mockRejectedValueOnce(new Error('x')).mockResolvedValueOnce('unsure').mockResolvedValueOnce('clear');
  await resume();
  expect(type).not.toHaveBeenCalled();
  await vi.runAllTimersAsync();
  expect(type).toHaveBeenCalledTimes(1);
  expect(end).toHaveBeenCalledTimes(3);
});

it('resumes anyway when the host never gives a clear answer', async () => {
  end.mockResolvedValue('unsure');
  await resume();
  await vi.advanceTimersByTimeAsync(150_000);
  expect(type).not.toHaveBeenCalled();
  await vi.runAllTimersAsync();
  expect(type).toHaveBeenCalledTimes(1);
});

it('types nothing late into a tab the human has used, or whose ssh is gone', async () => {
  end.mockResolvedValue('unsure');
  await resume();
  input.mockReturnValue(Date.now() + 1);
  await vi.runAllTimersAsync();
  input.mockReturnValue(undefined);
  job.mockResolvedValue({ shell_at_prompt: true });
  await resume();
  await vi.runAllTimersAsync();
  job.mockResolvedValue(null);
  await resume();
  await vi.runAllTimersAsync();
  expect(type).not.toHaveBeenCalled();
});

it('a newer resume of the tab replaces one still waiting', async () => {
  end.mockResolvedValueOnce('unsure').mockResolvedValue('clear');
  await resume();
  await resume();
  await vi.runAllTimersAsync();
  expect(type).toHaveBeenCalledTimes(1);
});
