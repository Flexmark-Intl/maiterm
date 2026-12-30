import { afterEach, beforeEach, expect, it, vi } from 'vitest';

const { end, job, input } = vi.hoisted(() => ({ end: vi.fn(), job: vi.fn(), input: vi.fn() }));
vi.mock('$lib/tauri/commands', () => ({ endLeftoverAgent: end, getPtyForegroundJob: job }));
vi.mock('$lib/stores/terminals.svelte', () => ({ terminalsStore: { getLastTakeoverInputAt: input } }));
vi.mock('@tauri-apps/plugin-log', () => ({ info: vi.fn() }));

import { newLogin, resumeOverSsh } from './leftoverAgent';

const type = vi.fn();
const resume = (tabId = 't1', onHost = true) => resumeOverSsh({ tabId, ptyId: 'p1', sshCommand: 'ssh me@host', onHost, type });

beforeEach(() => {
  vi.useFakeTimers();
  for (const f of [end, job, input, type]) f.mockReset();
  job.mockResolvedValue({ shell_at_prompt: false });
  newLogin('t1');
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
  input.mockReturnValue(Date.now());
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

it('names the current login, so an agent started in it is never ended', async () => {
  end.mockResolvedValue('clear');
  const login = newLogin('t1');
  await resume();
  expect(end).toHaveBeenLastCalledWith('ssh me@host', 't1', login);
  // Not on the host: every login there is an old one.
  await resume('t1', false);
  expect(end).toHaveBeenLastCalledWith('ssh me@host', 't1', null);
  // An ssh maiTerm didn't type: nothing could be told apart, so nothing is ended.
  end.mockClear();
  await resume('hand-typed');
  expect(end).not.toHaveBeenCalled();
  expect(type).toHaveBeenCalledTimes(3);
});

it('a check that hangs holds nobody up, and no second one starts beside it', async () => {
  let answer = (_: string) => {};
  end.mockImplementationOnce(() => new Promise(r => { answer = r; })).mockResolvedValue('clear');
  const first = resume();
  await vi.advanceTimersByTimeAsync(15_000);
  await first;
  // The tab dropped again: its next resume waits for the check still running.
  const second = resume('t1', true);
  await vi.advanceTimersByTimeAsync(1_000);
  expect(end).toHaveBeenCalledTimes(1);
  answer('clear');
  await second;
  await vi.runAllTimersAsync();
  expect(end).toHaveBeenCalledTimes(2);
  expect(type).toHaveBeenCalledTimes(1);
});
