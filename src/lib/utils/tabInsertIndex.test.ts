import { describe, expect, it } from 'vitest';
import { tabInsertIndex } from './tabInsertIndex';

interface FakeTab {
  id: string;
  pinned?: boolean;
  suspended?: boolean;
}

/** Mirror TerminalTabs.svelte's display ordering: pinned first, then active, then suspended. */
function displayOrder(tabs: readonly FakeTab[], groupActiveTabs = false): string[] {
  const pinned = tabs.filter((t) => t.pinned);
  const rest = tabs.filter((t) => !t.pinned);
  if (!groupActiveTabs) return [...pinned, ...rest].map((t) => t.id);
  const active = rest.filter((t) => !t.suspended);
  const suspended = rest.filter((t) => t.suspended);
  return [...pinned, ...active, ...suspended].map((t) => t.id);
}

function insertAfter(tabs: FakeTab[], afterTabId: string | null | undefined, next: FakeTab): FakeTab[] {
  const copy = [...tabs];
  copy.splice(tabInsertIndex(copy, afterTabId), 0, next);
  return copy;
}

describe('tabInsertIndex', () => {
  it('inserts immediately after an unpinned anchor, or appends when missing/unset', () => {
    const tabs: FakeTab[] = [{ id: 'a' }, { id: 'b' }, { id: 'c' }];
    expect(tabInsertIndex(tabs, 'a')).toBe(1);
    expect(tabInsertIndex(tabs, 'c')).toBe(3);
    expect(tabInsertIndex(tabs, null)).toBe(3);
    expect(tabInsertIndex(tabs, undefined)).toBe(3);
    expect(tabInsertIndex(tabs, 'gone')).toBe(3);
  });

  it('places a file opened from a late-pinned tab right next to it in display order', () => {
    // Tab 'p' was pinned after 'a' and 'b' existed, so it sits at the end of storage
    // while rendering at the front of the tab strip.
    const tabs: FakeTab[] = [{ id: 'a' }, { id: 'b' }, { id: 'p', pinned: true }];
    expect(displayOrder(tabs)).toEqual(['p', 'a', 'b']);

    const after = insertAfter(tabs, 'p', { id: 'image.png' });
    expect(displayOrder(after)).toEqual(['p', 'image.png', 'a', 'b']);
    expect(displayOrder(after, true)).toEqual(['p', 'image.png', 'a', 'b']);
  });

  it('places a file opened from a mid-storage pinned tab right after the pinned cluster', () => {
    const tabs: FakeTab[] = [
      { id: 's1', suspended: true },
      { id: 'a' },
      { id: 'p', pinned: true },
      { id: 'b' },
    ];
    const after = insertAfter(tabs, 'p', { id: 'image.png' });
    expect(displayOrder(after, false)).toEqual(['p', 'image.png', 's1', 'a', 'b']);
    expect(displayOrder(after, true)).toEqual(['p', 'image.png', 'a', 'b', 's1']);
  });

  it('places a file opened from a front-clustered pinned tab at the pin boundary', () => {
    const tabs: FakeTab[] = [
      { id: 'p1', pinned: true },
      { id: 'p2', pinned: true },
      { id: 'a' },
      { id: 'b' },
    ];
    expect(tabInsertIndex(tabs, 'p1')).toBe(2);
    expect(tabInsertIndex(tabs, 'p2')).toBe(2);
    const after = insertAfter(tabs, 'p1', { id: 'image.png' });
    expect(displayOrder(after)).toEqual(['p1', 'p2', 'image.png', 'a', 'b']);
  });

  it('appends after the pinned cluster when all existing tabs are pinned', () => {
    const tabs: FakeTab[] = [
      { id: 'p1', pinned: true },
      { id: 'p2', pinned: true },
    ];
    expect(tabInsertIndex(tabs, 'p1')).toBe(2);
    const after = insertAfter(tabs, 'p1', { id: 'image.png' });
    expect(displayOrder(after)).toEqual(['p1', 'p2', 'image.png']);
  });
});
