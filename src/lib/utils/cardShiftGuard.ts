/**
 * Per-card shift guard for approval cards (`AgentRequestCard`, `ScriptApprovalCard`,
 * `RuleChangeCard`).
 *
 * Approval cards must refuse accidental clicks right after they appeared or moved under the
 * pointer (e.g., an older item inserted above from a woken workspace, a card above answered
 * and removed so this card slides into its slot, or an auto-opened surface landing under the
 * cursor without a click).
 *
 * What must NOT trigger the guard:
 * - Deliberately opening a surface (corner pill, toast click, Decisions tab, Follow-ups modal,
 *   Hive Needs you, switching chats) that shows an already-existing request. Brand-new arrivals
 *   are still guarded by `age < FRESH_MS` from the request's own timestamp.
 * - On top-anchored lists, changes strictly AFTER a card in render order — those never move it.
 *   On bottom-anchored lists (`anchor: 'bottom'`, such as `WaitingCorner` and `ChatColumn`),
 *   adding or removing a card at the tail shifts every earlier card vertically, so any list
 *   change guards all visible cards.
 */

export const CARD_FRESH_MS = 1500;

export interface CardShiftState {
  /** Render-order keys last seen while the surface was open (`null` before initial render / while closed). */
  prevKeys: string[] | null;
  /** Timestamp (ms) when each key newly appeared in an already-open list or shifted. */
  shiftedAt: Record<string, number>;
}

export interface CardShiftOptions {
  /** `'top'` (default): only keys at or after the first divergence from `prevKeys` shift.
   *  `'bottom'`: bottom-anchored container where any add/remove/reorder shifts every card. */
  anchor?: 'top' | 'bottom';
  /** When true on initial open (`prevKeys === null`), guard every visible card for `CARD_FRESH_MS`
   *  (for surfaces opened programmatically without a user click, e.g. HiveView's queen-ask
   *  auto-switch or WaitingCorner's passive return). */
  guardInitial?: boolean;
}

export function createCardShiftState(): CardShiftState {
  return { prevKeys: null, shiftedAt: {} };
}

/**
 * Advance the shift tracker for an open surface's current render-order keys.
 *
 * - Initial render after mount/open (`prevKeys === null`): records `nextKeys` with an empty
 *   `shiftedAt` map (unless `guardInitial` is true, which stamps every key with `now`).
 * - Subsequent renders (`prevKeys !== null`):
 *   - For `anchor: 'bottom'`: if `nextKeys` differs in any way from `prevKeys`, every key in
 *     `nextKeys` is stamped with `now`; identical keys preserve prior timestamps.
 *   - For `anchor: 'top'` (default): any key at or after the first index where `nextKeys`
 *     diverges from `prevKeys` is stamped with `now`; keys strictly before the first divergence
 *     preserve their prior timestamp unchanged.
 */
export function updateCardShifts(
  state: CardShiftState,
  nextKeys: readonly string[],
  now: number,
  options: CardShiftOptions = {},
): CardShiftState {
  if (state.prevKeys === null) {
    const shiftedAt: Record<string, number> = {};
    if (options.guardInitial) {
      for (const k of nextKeys) shiftedAt[k] = now;
    }
    return { prevKeys: [...nextKeys], shiftedAt };
  }
  const prev = state.prevKeys;
  if (options.anchor === 'bottom') {
    const unchanged = prev.length === nextKeys.length && nextKeys.every((k, i) => prev[i] === k);
    const nextShifted: Record<string, number> = {};
    for (const k of nextKeys) {
      if (!unchanged) nextShifted[k] = now;
      else if (state.shiftedAt[k]) nextShifted[k] = state.shiftedAt[k];
    }
    return { prevKeys: [...nextKeys], shiftedAt: nextShifted };
  }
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
