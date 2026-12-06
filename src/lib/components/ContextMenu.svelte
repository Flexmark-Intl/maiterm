<script lang="ts" module>
  export interface MenuItem {
    label: string;
    shortcut?: string;
    action: () => void;
    disabled?: boolean;
    separator?: boolean;
    /** Shown in red: the item destroys something (it should still ask before it does). */
    danger?: boolean;
    /** Shown in accent color (e.g. a multi-select submenu's Apply button). */
    primary?: boolean;
    /** Checkbox item: renders a check indicator and keeps the menu open on click so several
     *  items can be toggled in one visit. */
    checked?: boolean;
    /** Keep the menu open after `action` runs (defaults to true when `checked` is set). */
    keepOpen?: boolean;
    /** Opens a flyout on hover instead of acting; `action` is not called. An empty list
     *  shows the item disabled. */
    submenu?: MenuItem[];
    /** Pinned footer items rendered below the scrollable list of a submenu flyout. */
    submenuFooter?: MenuItem[];
  }

  /** How long the rest of a double-click is waited for after an item acts. */
  const GESTURE_TAIL_MS = 600;

  /**
   * An item acts on `click` and the menu is gone at once, so the second press of a
   * double-click on it lands on whatever the menu covered: a Files row is then selected,
   * opened and handed the keyboard, a terminal takes focus. Those presses carry
   * `detail > 1` (the same multi-click gesture), so they are swallowed at the window before
   * anything sees them; the first press of a new gesture (`detail` 1) ends the watch.
   */
  function swallowRestOfGesture() {
    const types = ['mousedown', 'mouseup', 'click', 'dblclick'] as const;
    const onEvent = (e: MouseEvent) => {
      if (e.type === 'dblclick' || e.detail > 1) {
        e.preventDefault();
        e.stopImmediatePropagation();
        return;
      }
      off();
    };
    const timer = setTimeout(() => off(), GESTURE_TAIL_MS);
    function off() {
      clearTimeout(timer);
      for (const t of types) window.removeEventListener(t, onEvent, true);
    }
    for (const t of types) window.addEventListener(t, onEvent, true);
  }
</script>

<script lang="ts">
  import { onMount } from 'svelte';
  import ContextMenu from './ContextMenu.svelte';

  interface Props {
    items: MenuItem[];
    x: number;
    y: number;
    onclose: () => void;
    /** The button that opened the menu, when there is one. A mousedown on it is left to
     *  that button's own click handler (which toggles), instead of closing here first and
     *  then having the click reopen it — the sequence that made a dropdown un-closable
     *  from its own button. */
    anchor?: HTMLElement | null;
    /** Set on a submenu flyout: the x to open at when there is no room to the right (the
     *  parent menu's left edge). A flyout also leaves dismissal to the root menu, whose
     *  DOM it sits inside — so a click in the parent is not "outside" and closes nothing. */
    flipX?: number;
    /** Set on a submenu flyout: the pointer reached it, so the parent drops a pending switch. */
    onpointerin?: () => void;
    /** Optional footer items pinned below the scrollable menu items (e.g. Apply on multi-select). */
    footer?: MenuItem[];
  }

  let { items, x, y, onclose, anchor = null, flipX, onpointerin, footer }: Props = $props();
  const nested = $derived(flipX !== undefined);

  let menuEl = $state<HTMLDivElement | null>(null);
  let openSub = $state<{ index: number; x: number; y: number; flipX: number } | null>(null);

  function showSub(item: MenuItem, index: number, el: HTMLElement) {
    if (!item.submenu || item.submenu.length === 0 || item.disabled) {
      openSub = null;
      return;
    }
    if (openSub?.index === index) return;
    const r = el.getBoundingClientRect();
    const m = menuEl?.getBoundingClientRect() ?? r;
    openSub = { index, x: m.right - 2, y: r.top - 5, flipX: m.left + 2 };
  }

  // Hover intent. Opening a flyout the instant the pointer crosses its row made a big one
  // (Move to workstream) pop over the rows the human was heading for. So a flyout opens only
  // once the pointer rests on its row, and an open one waits before giving way, long enough
  // for a diagonal move to reach it (entering the flyout cancels the switch). A click opens
  // at once.
  const OPEN_DELAY_MS = 220;
  const SWITCH_DELAY_MS = 300;
  let hoverTimer: ReturnType<typeof setTimeout> | undefined;

  function hoverItem(item: MenuItem, index: number, el: HTMLElement) {
    clearTimeout(hoverTimer);
    if (openSub?.index === index) return;
    const hasSub = !!item.submenu?.length && !item.disabled;
    if (!hasSub && !openSub) return;
    hoverTimer = setTimeout(
      () => (hasSub ? showSub(item, index, el) : (openSub = null)),
      openSub ? SWITCH_DELAY_MS : OPEN_DELAY_MS,
    );
  }

  $effect(() => () => clearTimeout(hoverTimer));

  const MARGIN = 8; // keep this gap from the window edges

  // Keep the menu fully inside the window. Prefer opening down-right of the
  // cursor, flip when it would overflow, then clamp. When the menu is taller
  // than the viewport (more items than fit), cap its height — `overflow-y:auto`
  // turns it into a scrollable list instead of clipping off-screen.
  const layout = $derived.by(() => {
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const maxHeight = Math.max(0, vh - MARGIN * 2);
    if (!menuEl) return { left: x, top: y, maxHeight };

    const rect = menuEl.getBoundingClientRect();
    const menuW = rect.width;

    // Horizontal: flip left if it overflows the right edge, then clamp. A flyout flips to
    // the far side of its parent rather than of the cursor.
    let left = x + menuW > vw - MARGIN ? (flipX ?? x) - menuW : x;
    left = Math.max(MARGIN, Math.min(left, vw - menuW - MARGIN));

    // Vertical: place below the cursor if it fits, else above, else pin to the
    // top and let the capped height scroll.
    const cappedH = Math.min(rect.height, maxHeight);
    const spaceBelow = vh - MARGIN - y;
    const spaceAbove = y - MARGIN;
    let top: number;
    // A flyout slides up instead of flipping above its row: flipped, it detaches from the
    // item that opened it, and the diagonal path to it crosses sibling rows whose hover
    // closes it before the pointer arrives.
    if (flipX !== undefined) top = y;
    else if (cappedH <= spaceBelow) top = y;
    else if (cappedH <= spaceAbove) top = y - cappedH;
    else top = MARGIN;
    top = Math.max(MARGIN, Math.min(top, vh - cappedH - MARGIN));

    return { left, top, maxHeight };
  });

  function handleItemClick(item: MenuItem, index: number, el: HTMLElement) {
    if (item.disabled) return;
    if (item.submenu) {
      clearTimeout(hoverTimer);
      showSub(item, index, el);
      return;
    }
    if (item.keepOpen ?? item.checked !== undefined) {
      item.action();
      return;
    }
    swallowRestOfGesture();
    item.action();
    onclose();
  }

  // Window-level listeners for robust dismissal (avoids pointer-events
  // inheritance issues when rendered inside pointer-events:none containers)
  onMount(() => {
    if (nested) return;
    function onMousedown(e: MouseEvent) {
      const t = e.target as Node;
      if (anchor?.contains(t)) return;
      if (menuEl && !menuEl.contains(t)) {
        onclose();
      }
    }
    function onKeydown(e: KeyboardEvent) {
      if (e.key === 'Escape') {
        e.stopPropagation();
        onclose();
      }
    }
    function onContextmenu(e: MouseEvent) {
      if (menuEl && !menuEl.contains(e.target as Node)) {
        e.preventDefault();
        onclose();
      }
    }
    window.addEventListener('mousedown', onMousedown, true);
    window.addEventListener('keydown', onKeydown, true);
    window.addEventListener('contextmenu', onContextmenu, true);
    return () => {
      window.removeEventListener('mousedown', onMousedown, true);
      window.removeEventListener('keydown', onKeydown, true);
      window.removeEventListener('contextmenu', onContextmenu, true);
    };
  });
</script>

<div
  class="context-menu"
  class:has-footer={!!footer?.length}
  bind:this={menuEl}
  style="left: {layout.left}px; top: {layout.top}px; max-height: {layout.maxHeight}px"
  role="menu"
  tabindex="-1"
  onmouseenter={() => onpointerin?.()}
  onmouseleave={() => clearTimeout(hoverTimer)}
>
  {#snippet renderItem(item: MenuItem, i: number)}
    {#if item.separator}
      <div class="separator"></div>
    {:else}
      {@const emptySub = !!item.submenu && item.submenu.length === 0}
      <button
        class="menu-item"
        class:disabled={item.disabled || emptySub}
        class:danger={item.danger}
        class:primary={item.primary}
        class:open={openSub?.index === i}
        onclick={(e) => handleItemClick(item, i, e.currentTarget)}
        onmouseenter={(e) => hoverItem(item, i, e.currentTarget)}
        role={item.checked !== undefined ? 'menuitemcheckbox' : 'menuitem'}
        aria-checked={item.checked !== undefined ? item.checked : undefined}
        aria-haspopup={item.submenu ? 'menu' : undefined}
        aria-expanded={item.submenu ? openSub?.index === i : undefined}
        disabled={item.disabled || emptySub}
      >
        {#if item.checked !== undefined}
          <span class="menu-check" class:checked={item.checked} aria-hidden="true">{#if item.checked}✓{/if}</span>
        {/if}
        <span class="menu-label">{item.label}</span>
        {#if item.shortcut}
          <span class="menu-shortcut">{item.shortcut}</span>
        {/if}
        {#if item.submenu}
          <span class="menu-chevron" aria-hidden="true">›</span>
        {/if}
      </button>
    {/if}
  {/snippet}

  {#if footer?.length}
    <div class="menu-scroll">
      {#each items as item, i}
        {@render renderItem(item, i)}
      {/each}
    </div>
    <div class="menu-footer">
      {#each footer as item, i}
        {@render renderItem(item, items.length + i)}
      {/each}
    </div>
  {:else}
    {#each items as item, i}
      {@render renderItem(item, i)}
    {/each}
  {/if}
  {#if openSub && items[openSub.index]?.submenu?.length && !items[openSub.index]?.disabled}
    {#key openSub.index}
      <ContextMenu
        items={items[openSub.index].submenu ?? []}
        footer={items[openSub.index].submenuFooter}
        x={openSub.x}
        y={openSub.y}
        flipX={openSub.flipX}
        onpointerin={() => clearTimeout(hoverTimer)}
        {onclose}
      />
    {/key}
  {/if}
</div>

<style>
  .context-menu {
    position: fixed;
    z-index: 1000;
    pointer-events: auto;
    background: var(--bg-medium);
    border: 1px solid var(--bg-light);
    border-radius: 6px;
    padding: 4px;
    min-width: 180px;
    box-shadow: 0 4px 16px rgba(0, 0, 0, 0.4);
    overflow-y: auto;
  }

  .menu-item {
    display: flex;
    align-items: center;
    width: 100%;
    padding: 6px 12px;
    border-radius: 4px;
    font-size: 1rem;
    color: var(--fg);
    text-align: left;
    cursor: pointer;
  }

  .menu-item:hover:not(:disabled) {
    background: var(--bg-light);
  }

  .menu-item:disabled {
    color: var(--fg-dim);
    cursor: default;
  }

  .menu-label {
    flex: 1;
  }

  .context-menu.has-footer {
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }

  .menu-scroll {
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
  }

  .menu-footer {
    flex-shrink: 0;
    border-top: 1px solid var(--bg-light);
    margin-top: 4px;
    padding-top: 4px;
  }

  .menu-check {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 14px;
    height: 14px;
    margin-right: 8px;
    flex-shrink: 0;
    border-radius: 3px;
    border: 1px solid var(--fg-dim);
    background: var(--bg-dark);
    font-size: 0.769rem;
    line-height: 1;
    color: transparent;
  }

  .menu-check.checked {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--bg-dark);
    font-weight: 700;
  }

  .menu-item.danger:not(:disabled) { color: var(--red); }
  .menu-item.danger:hover:not(:disabled) {
    background: color-mix(in srgb, var(--red) 18%, transparent);
  }

  .menu-item.primary:not(:disabled) {
    color: var(--accent);
    font-weight: 600;
  }
  .menu-item.primary:hover:not(:disabled) {
    background: color-mix(in srgb, var(--accent) 18%, transparent);
  }

  .menu-item.open:not(:disabled) {
    background: var(--bg-light);
  }

  .menu-chevron {
    margin-left: 16px;
    color: var(--fg-dim);
  }

  .menu-shortcut {
    margin-left: 24px;
    color: var(--fg-dim);
    font-size: 0.923rem;
  }

  .separator {
    height: 1px;
    background: var(--bg-light);
    margin: 4px 8px;
  }
</style>
