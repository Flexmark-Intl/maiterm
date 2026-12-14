import { expect, it } from 'vitest';
import { switchPreflight } from './switchPreflight';

const identity = {
  is_account_login: true,
  shadowed_by: null,
  login_expired: false,
  login_status: null,
};
const account = {
  label: 'Test',
  useLocalToken: false,
  ageDays: 1,
  identity,
  token: 'unavailable',
} as const;

it.each([false, true])('keeps browser recovery alongside an unreadable token (local use %s)', useLocalToken => {
  const expired = switchPreflight({
    ...account, useLocalToken,
    identity: { ...identity, login_expired: true, login_status: 'Expired yesterday' },
  });
  const reported = switchPreflight({
    ...account, useLocalToken,
    failure: { via_local_token: false, message: 'Session revoked' },
  });
  expect(expired.authWarning?.detail).toContain('Expired yesterday');
  expect(reported.authWarning?.detail).toContain('Session revoked');
  for (const result of [expired, reported]) {
    expect(result).toMatchObject({
      tokenUnavailable: true, verifyLocal: false,
      authWarning: {
        tone: 'error', canSignInAgain: true, canEnableLocalToken: false, canMintToken: false,
      },
    });
  }
});

it('keeps a healthy browser login separate from token failures', () => {
  expect(switchPreflight({
    ...account, failure: { via_local_token: true, message: 'Revoked' },
  })).toEqual({ tokenUnavailable: true, verifyLocal: false, authWarning: null });
});

it('gives a shadowing credential priority over sign-in actions', () => {
  const result = switchPreflight({
    ...account, useLocalToken: true,
    identity: { ...identity, is_account_login: false, shadowed_by: 'apiKeyHelper' },
  });
  expect(result.authWarning?.headline).toContain('apiKeyHelper');
  expect(result.authWarning?.canSignInAgain).toBeFalsy();
  expect(result.tokenUnavailable).toBe(true);
  expect(result.verifyLocal).toBe(false);
});

it('still offers usable tokens and verifies them when enabled locally', () => {
  const expired = { ...account, token: 'usable', identity: { ...identity, login_expired: true } } as const;
  expect(switchPreflight(expired).authWarning?.canEnableLocalToken).toBe(true);
  expect(switchPreflight({ ...expired, useLocalToken: true })).toEqual({
    tokenUnavailable: false, verifyLocal: true, authWarning: null,
  });
  expect(switchPreflight({ ...expired, token: 'missing' }).authWarning?.canMintToken).toBe(true);
});
