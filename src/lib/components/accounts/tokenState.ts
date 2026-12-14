// A read error still needs a recovery action, even when the mint metadata
// was never saved. Only an affirmative read can enable a new use.
export type TokenPresence = boolean | null | undefined;

export function tokenState(presence: TokenPresence, mintedAt?: number | null) {
  if (presence === undefined) return 'checking';
  if (presence === null) return 'unavailable';
  if (!presence) return 'missing';
  if (!mintedAt) return 'unrecorded';
  return secondsRemaining(mintedAt) < 0 ? 'expired' : 'usable';
}

export function secondsRemaining(mintedAt: number) {
  return mintedAt + 365 * 86400 - Math.floor(Date.now() / 1000);
}
