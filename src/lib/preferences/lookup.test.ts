import { expect, it, vi } from 'vitest';
import { lookup } from './lookup';

it('asks only when first wanted, and shares the answer', async () => {
  const ask = vi.fn(async () => ['Glass']);
  const sounds = lookup(ask);
  expect(ask).not.toHaveBeenCalled();
  expect(await Promise.all([sounds(), sounds()])).toEqual([['Glass'], ['Glass']]);
  await sounds();
  expect(ask).toHaveBeenCalledTimes(1);
});

it('asks again after a failure', async () => {
  const ask = vi.fn<() => Promise<number>>().mockRejectedValueOnce(new Error('busy')).mockResolvedValueOnce(7);
  const shells = lookup(ask);
  await expect(shells()).rejects.toThrow('busy');
  expect(await shells()).toBe(7);
});
