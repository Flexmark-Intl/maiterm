import type { Tab } from '$lib/tauri/types';

export interface PromotionState {
  everLive: Set<string>;
  prevLive: Set<string>;
  liveSeeded: boolean;
  userResumedIds: Set<string>;
  resumeAnchorIds: Map<string, string>;
}

export interface PromotionCheck {
  visibleTabs: readonly Tab[];
  liveNow: ReadonlySet<string>;
  grouping: boolean;
  state: PromotionState;
  consumeRestoredFromArchive: (tabId: string) => boolean;
  consumePreserveOrderOnWake: (tabId: string) => boolean;
}

export interface PromotionDecision {
  id: string;
  anchor: string | null;
}

const isTerminalTab = (t: Tab): boolean => t.tab_type === 'terminal' || !t.tab_type;

/**
 * Compute which newly-live terminal tabs should be promoted into the active group
 * on this tick, updating `state` in place and consuming one-shot wake/restore markers.
 *
 * Always consumes one-shot markers (`restoredFromArchive`, `preserveOrderOnWake`) on
 * any live transition — even when `grouping` is off or on initial mount (`!liveSeeded`)
 * — so a marker from an archive restore, Move project reload, or background workspace
 * wake can never leak into a later manual suspend→resume cycle.
 */
export function collectTabsToPromote(input: PromotionCheck): PromotionDecision[] {
  const { visibleTabs, liveNow, grouping, state, consumeRestoredFromArchive, consumePreserveOrderOnWake } = input;
  const resumed: PromotionDecision[] = [];

  for (const t of visibleTabs) {
    // Only tabs that just went live this tick are candidates.
    if (!isTerminalTab(t) || !liveNow.has(t.id) || state.prevLive.has(t.id)) continue;

    // Evaluate both consumers eagerly (never short-circuit with ||) so neither
    // one-shot marker can stay armed if both happened to be set.
    const justRestored = consumeRestoredFromArchive(t.id);
    const preserveOrder = consumePreserveOrderOnWake(t.id);

    // Promote on a real resume: either the tab was live before this session
    // (everLive), or the user just clicked it to unsuspend (userResumed).
    const userResumed = state.userResumedIds.delete(t.id);
    const anchor = state.resumeAnchorIds.get(t.id) ?? null;
    state.resumeAnchorIds.delete(t.id);

    if (state.liveSeeded && grouping && (state.everLive.has(t.id) || userResumed) && !justRestored && !preserveOrder) {
      resumed.push({ id: t.id, anchor });
    }
  }

  for (const id of liveNow) state.everLive.add(id);
  state.prevLive = new Set(liveNow);
  state.liveSeeded = true;
  return resumed;
}
