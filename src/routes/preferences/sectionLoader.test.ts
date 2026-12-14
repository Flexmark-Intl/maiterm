import { describe, expect, it, vi } from 'vitest';
import { sectionLoader } from './sectionLoader';

describe('Preferences section lookups', () => {
  it('skips unrelated lookups and lets other sections load while shell detection is pending', async () => {
    let finish!: () => void;
    const terminal = vi.fn(() => new Promise<void>(resolve => { finish = resolve; }));
    const notifications = vi.fn(async () => {});
    const load = sectionLoader({ terminal, notifications });

    await load('appearance');
    expect(terminal).not.toHaveBeenCalled();
    expect(notifications).not.toHaveBeenCalled();
    const pending = load('terminal');
    await load('notifications');
    await load('terminal');
    expect(notifications).toHaveBeenCalledOnce();
    expect(terminal).toHaveBeenCalledOnce();
    finish();
    await pending;
    await load('terminal');
    expect(terminal).toHaveBeenCalledOnce();
  });

  it('retries a failed probe on return and starts fresh in a new window', async () => {
    const terminal = vi.fn(async () => {}).mockRejectedValueOnce(new Error('unavailable'));
    const load = sectionLoader({ terminal });
    await load('terminal');
    await load('appearance');
    await load('terminal');
    expect(terminal).toHaveBeenCalledTimes(2);
    await sectionLoader({ terminal })('terminal');
    expect(terminal).toHaveBeenCalledTimes(3);
  });
});
