/**
 * Compute the storage insertion index for a new (unpinned) tab opened from `afterTabId`.
 * Mirrors Rust's `tab_insert_index` in `src-tauri/src/commands/workspace.rs`.
 *
 * Normally inserts immediately after the anchor (`idx + 1`). When the anchor is pinned,
 * pinned tabs are always displayed clustered at the front of the tab strip regardless of
 * their storage index (pinning sets `tab.pinned` without moving the tab in `pane.tabs`).
 * Inserting before the first unpinned tab places the new tab directly after the pinned
 * cluster in display order instead of dropping it at the end of the strip.
 */
export function tabInsertIndex(
  tabs: readonly { id: string; pinned?: boolean }[],
  afterTabId?: string | null,
): number {
  if (!afterTabId) return tabs.length;
  const idx = tabs.findIndex((t) => t.id === afterTabId);
  if (idx === -1) return tabs.length;
  if (tabs[idx].pinned) {
    const firstUnpinned = tabs.findIndex((t) => !t.pinned);
    return firstUnpinned === -1 ? tabs.length : firstUnpinned;
  }
  return idx + 1;
}
