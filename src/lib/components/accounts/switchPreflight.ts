import type { AccountAuthFailure, AccountIdentity } from '$lib/tauri/commands';
import type { SwitchAuthWarning } from './AccountSwitchModal.svelte';
import type { tokenState } from './tokenState';

/** Interactive Claude `/login` sessions hit an absolute ~30-day ceiling even when idle. Warn
 *  once a browser login is 25+ days old unless local tabs are using the 1-year token instead. */
export const LOGIN_AGE_WARN_DAYS = 25;

interface Preflight {
  label: string;
  useLocalToken: boolean;
  ageDays: number;
  identity?: Pick<AccountIdentity, 'is_account_login' | 'shadowed_by' | 'login_expired' | 'login_status'>;
  failure?: Pick<AccountAuthFailure, 'via_local_token' | 'message'>;
  token: ReturnType<typeof tokenState>;
}

// A token may only be for SSH. Local tabs may still have a cached token
// after a failed Keychain read, so describe browser fallback separately.
export function switchPreflight({
  label, useLocalToken, ageDays, identity, failure, token,
}: Preflight) {
  const tokenUnavailable = token === 'unavailable' || token === 'checking';
  let authWarning: SwitchAuthWarning | null = null;
  let verifyLocal = false;
  if (identity && !identity.is_account_login && identity.shadowed_by) {
    authWarning = {
      tone: 'error',
      headline: `${label} is shadowed by ${identity.shadowed_by}`,
      detail:
        `${identity.shadowed_by} outranks managed accounts in Claude Code's credential ` +
        `precedence (including 1-year tokens), so local tabs will not run as ${label} ` +
        `until it is removed or unset.`,
    };
  } else if (useLocalToken && !tokenUnavailable) {
    verifyLocal = true;
  } else {
    const loginPrompt = useLocalToken
      ? 'Local tabs that fall back to the browser login will prompt for /login. Sign in again before reloading.'
      : 'Local tabs opened or reloaded under this account will prompt for /login. Fix it here before reloading.';
    const actions = {
      canSignInAgain: true,
      canEnableLocalToken: token === 'usable',
      canMintToken: token !== 'usable' && !tokenUnavailable,
    };
    if (identity && !identity.is_account_login) {
      authWarning = {
        tone: 'error',
        headline: `${label}'s local login is signed out`,
        detail: loginPrompt,
        ...actions,
      };
    } else if (identity?.login_expired) {
      authWarning = {
        tone: 'error',
        headline: `${label}'s local browser login has expired`,
        detail: identity.login_status ? `${identity.login_status}. ${loginPrompt}` : loginPrompt,
        ...actions,
      };
    } else if (failure && !failure.via_local_token) {
      authWarning = {
        tone: 'error',
        headline: `A local tab reported an expired login for ${label}`,
        detail:
          `${failure.message ?? 'Claude returned authentication_failed.'} Sign in again before reloading.`,
        ...actions,
      };
    } else if (identity?.login_status) {
      authWarning = {
        tone: 'warn',
        headline: `${label}'s local login is expiring soon (${identity.login_status})`,
        detail:
          'Sign in again now to avoid /login interruptions.',
        ...actions,
      };
    } else if (ageDays >= LOGIN_AGE_WARN_DAYS) {
      authWarning = {
        tone: 'warn',
        headline: `${label}'s browser login is ${ageDays} days old`,
        detail:
          'Claude interactive logins expire after ~30 days (even while idle). Consider signing in again.',
        ...actions,
      };
    }
  }
  return { authWarning, tokenUnavailable, verifyLocal };
}
