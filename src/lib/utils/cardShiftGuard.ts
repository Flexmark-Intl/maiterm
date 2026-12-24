/**
 * Per-card shift guard for approval cards (`AgentRequestCard`, `ScriptApprovalCard`,
 * `RuleChangeCard`).
 *
 * Approval cards must refuse accidental clicks right after they appeared or moved under the
 * pointer (e.g., an older item inserted above from a woken workspace, or a card above answered
 * and removed so this card slides into its slot).
 *
 * What must NOT trigger the guard:
 * - Opening a surface (corner pill, toast click, Decisions tab, Follow-ups modal, Hive Needs
 *   you, switching chats) that shows an already-existing request — the human deliberately opened
 *   it to act. Brand-new arrivals are still guarded by `age < FRESH_MS` from the request's own
 *   timestamp.
 * - Changes strictly AFTER a card in render order — those never move the card.
 */

export const CARD_FRESH_MS = 1500;

export interface CardShiftState {
  /** Render-order keys last seen while the surface was open (`null` before initial render / while closed). */
  prevKeys: string[] | null;
  /** Timestamp (ms) when each key newly appeared in an already-open list or had items above it change. */
  shiftedAt: Record<string, number>;
}

export function createCardShiftState(): CardShiftState {
  return { prevKeys: null, shiftedAt: {} };
}

/**
 * Advance the shift tracker for an open surface's current render-order keys.
 *
 * - Initial render after mount/open (`prevKeys === null`): records `nextKeys` with an empty
 *   `shiftedAt` map so already-existing cards can be acted on immediately.
 * - Subsequent renders (`prevKeys !== null`): any key at or after the first index where
 *   `nextKeys` diverges from `prevKeys` is stamped with `now` (it either newly appeared or items
 *   above it changed, moving it). Keys strictly before the first divergence preserve their prior
 *   timestamp unchanged.
 */
export function updateCardShifts(state: CardShiftState, nextKeys: readonly string[], now: number): CardShiftState {
  if (state.prevKeys === null) {
    return { prevKeys: [...nextKeys], shiftedAt: {} };
  }
  const prev = state.prevKeys;
  const nextShifted: Record<string, number> = {};
  let prefixMatches = true;
  for (let i = 0; i < nextKeys.length; i++) {
    const k = nextKeys[i];
    if (prefixMatches && (i >= prev.length || prev[i] !== k)) {
      prefixMatches = false;
    }
    if (!prefixMatches) {
      nextShifted[k] = now;
    } else if (state.shiftedAt[k]) {
      nextShifted[k] = state.shiftedAt[k];
    }
  }
  return { prevKeys: [...nextKeys], shiftedAt: nextShifted };
}

/**
 * Whether an approval card is still within its settle window: either newly asked (`askedAtMs`)
 * or recently appeared/shifted inside an already-open list (`shiftedAtMs`).
 * Future timestamps (clock skew) are treated as settled, matching `BlockerCard`.
 */
export function isCardFresh(askedAtMs: number, shiftedAtMs: number, now: number, freshMs = CARD_FRESH_MS): boolean {
  const age = now - askedAtMs;
  if (Number.isFinite(age) && age >= 0 && age < freshMs) return true;
  if (shiftedAtMs > 0) {
    const moved = now - shiftedAtMs;
    if (moved >= 0 && moved < freshMs) return true;
  }
  return false;
}
