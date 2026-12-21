import { describe, it, expect } from 'vitest';
import type { Tab } from '$lib/tauri/types';
import { collectTabsToPromote, type PromotionState } from './tabPromotion';

function makeTab(id: string, tabType: Tab['tab_type'] = 'terminal'): Tab {
  return { id, name: id, tab_type: tabType } as Tab;
}

function makeState(): PromotionState {
  return {
    everLive: new Set(),
    prevLive: new Set(),
    liveSeeded: false,
    userResumedIds: new Set(),
    resumeAnchorIds: new Map(),
  };
}

describe('collectTabsToPromote', () => {
  it('promotes a manually suspended tab when it resumes under active-grouping', () => {
    const tabs = [makeTab('p1'), makeTab('o1'), makeTab('o2')];
    const state = makeState();
    const restored = new Set<string>();
    const preserve = new Set<string>();

    // Initial mount: all live — seeded, no promotions.
    expect(collectTabsToPromote({
      visibleTabs: tabs,
      liveNow: new Set(['p1', 'o1', 'o2']),
      grouping: true,
      state,
      consumeRestoredFromArchive: (id) => restored.delete(id),
      consumePreserveOrderOnWake: (id) => preserve.delete(id),
    })).toEqual([]);

    // User suspends p1.
    expect(collectTabsToPromote({
      visibleTabs: tabs,
      liveNow: new Set(['o1', 'o2']),
      grouping: true,
      state,
      consumeRestoredFromArchive: (id) => restored.delete(id),
      consumePreserveOrderOnWake: (id) => preserve.delete(id),
    })).toEqual([]);

    // User clicks p1 to resume it from o1.
    state.userResumedIds.add('p1');
    state.resumeAnchorIds.set('p1', 'o1');
    expect(collectTabsToPromote({
      visibleTabs: tabs,
      liveNow: new Set(['p1', 'o1', 'o2']),
      grouping: true,
      state,
      consumeRestoredFromArchive: (id) => restored.delete(id),
      consumePreserveOrderOnWake: (id) => preserve.delete(id),
    })).toEqual([{ id: 'p1', anchor: 'o1' }]);
  });

  it('skips promotion for Move project suspend→wake even when active tab wakes first', () => {
    const tabs = [makeTab('p1'), makeTab('p2'), makeTab('p3'), makeTab('o1'), makeTab('o2')];
    const state = makeState();
    const restored = new Set<string>();
    const preserve = new Set<string>();

    // Initial mount: all five live.
    collectTabsToPromote({
      visibleTabs: tabs,
      liveNow: new Set(['p1', 'p2', 'p3', 'o1', 'o2']),
      grouping: true,
      state,
      consumeRestoredFromArchive: (id) => restored.delete(id),
      consumePreserveOrderOnWake: (id) => preserve.delete(id),
    });

    // Move project suspends p1, p2, p3 while o1, o2 stay live.
    collectTabsToPromote({
      visibleTabs: tabs,
      liveNow: new Set(['o1', 'o2']),
      grouping: true,
      state,
      consumeRestoredFromArchive: (id) => restored.delete(id),
      consumePreserveOrderOnWake: (id) => preserve.delete(id),
    });

    // Move project marks p1, p2, p3 and wakes active tab p3 first, then p1, then p2.
    preserve.add('p3');
    preserve.add('p1');
    preserve.add('p2');

    for (const liveNow of [
      new Set(['o1', 'o2', 'p3']),
      new Set(['o1', 'o2', 'p3', 'p1']),
      new Set(['o1', 'o2', 'p3', 'p1', 'p2']),
    ]) {
      expect(collectTabsToPromote({
        visibleTabs: tabs,
        liveNow,
        grouping: true,
        state,
        consumeRestoredFromArchive: (id) => restored.delete(id),
        consumePreserveOrderOnWake: (id) => preserve.delete(id),
      })).toEqual([]);
    }
    expect(preserve.size).toBe(0);

    // A later manual suspend→resume of p2 MUST still promote normally (marker was one-shot).
    collectTabsToPromote({
      visibleTabs: tabs,
      liveNow: new Set(['o1', 'o2', 'p3', 'p1']),
      grouping: true,
      state,
      consumeRestoredFromArchive: (id) => restored.delete(id),
      consumePreserveOrderOnWake: (id) => preserve.delete(id),
    });
    expect(collectTabsToPromote({
      visibleTabs: tabs,
      liveNow: new Set(['o1', 'o2', 'p3', 'p1', 'p2']),
      grouping: true,
      state,
      consumeRestoredFromArchive: (id) => restored.delete(id),
      consumePreserveOrderOnWake: (id) => preserve.delete(id),
    })).toEqual([{ id: 'p2', anchor: null }]);
  });

  it('preserves order if the user clicks a queued Move project tab before the restore queue reaches it', () => {
    const tabs = [makeTab('p1'), makeTab('o1')];
    const state = makeState();
    const restored = new Set<string>();
    const preserve = new Set<string>();

    collectTabsToPromote({
      visibleTabs: tabs,
      liveNow: new Set(['p1', 'o1']),
      grouping: true,
      state,
      consumeRestoredFromArchive: (id) => restored.delete(id),
      consumePreserveOrderOnWake: (id) => preserve.delete(id),
    });
    collectTabsToPromote({
      visibleTabs: tabs,
      liveNow: new Set(['o1']),
      grouping: true,
      state,
      consumeRestoredFromArchive: (id) => restored.delete(id),
      consumePreserveOrderOnWake: (id) => preserve.delete(id),
    });

    preserve.add('p1');
    state.userResumedIds.add('p1');
    state.resumeAnchorIds.set('p1', 'o1');

    expect(collectTabsToPromote({
      visibleTabs: tabs,
      liveNow: new Set(['p1', 'o1']),
      grouping: true,
      state,
      consumeRestoredFromArchive: (id) => restored.delete(id),
      consumePreserveOrderOnWake: (id) => preserve.delete(id),
    })).toEqual([]);
    expect(preserve.size).toBe(0);
    expect(state.userResumedIds.size).toBe(0);
    expect(state.resumeAnchorIds.size).toBe(0);
  });

  it('consumes markers on live transition even when grouping is off or on initial mount', () => {
    const tabs = [makeTab('p1'), makeTab('p2')];
    const state = makeState();
    const restored = new Set<string>(['p1']);
    const preserve = new Set<string>(['p1', 'p2']);

    // Initial mount (e.g. switching to a background workspace after Move project woke p2):
    // both restored and preserve markers on p1 must be consumed eagerly (no short-circuit).
    expect(collectTabsToPromote({
      visibleTabs: tabs,
      liveNow: new Set(['p1', 'p2']),
      grouping: false,
      state,
      consumeRestoredFromArchive: (id) => restored.delete(id),
      consumePreserveOrderOnWake: (id) => preserve.delete(id),
    })).toEqual([]);
    expect(restored.size).toBe(0);
    expect(preserve.size).toBe(0);
  });
});
