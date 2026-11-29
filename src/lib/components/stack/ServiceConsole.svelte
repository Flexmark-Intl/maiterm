<script lang="ts">
  /** The service console drawer (docs/stack.md §7).
   *
   *  A service's tab is never in the tab strip and never a pane's active tab, so this is
   *  the only way to watch or type into one. It is a DRAWER, not a dock: it floats over
   *  the terminal area, absolutely positioned inside `.main-content`, so opening it
   *  changes neither the width nor the height of the tab underneath. That matters here
   *  beyond tidiness — a width change makes Claude Code re-render its whole transcript
   *  into scrollback (root CLAUDE.md), which is exactly what a side dock would cause on
   *  every open and close.
   *
   *  The terminal is not re-parented between panes: the flat TerminalPane in `+page`
   *  portals its container into the `data-terminal-slot` below, the same mechanism the
   *  mesh stage uses. Closing the drawer detaches it again; the PTY is untouched either
   *  way, which is the whole point — hiding a service must never stop it.
   *
   *  It slides, and it dims what it covers. Appearing and vanishing outright read as a
   *  layout change rather than as something arriving over your work — the drawer has to
   *  say which of the two it is, because it is the one kind of panel here that doesn't
   *  move anything else. The scrim is deliberately light and `pointer-events: none`: the
   *  tab behind keeps the keyboard and stays clickable (that click is what puts the
   *  drawer away), so a full modal dim would be a lie about what is still live.
   */
  import { tick } from 'svelte';
  import { stackStore, leaseAskOf, type LeaseAsk } from '$lib/stores/stack.svelte';
  import LeaseHeldChoice from './LeaseHeldChoice.svelte';
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { toastStore } from '$lib/stores/toasts.svelte';
  import { copyTitle, launchableUrl, parseCopyKey } from '$lib/stack/model';
  import { open as shellOpen } from '@tauri-apps/plugin-shell';
  import { error as logError } from '@tauri-apps/plugin-log';
  import StatusDot from '$lib/components/ui/StatusDot.svelte';
  import Tooltip from '$lib/components/Tooltip.svelte';

  interface Props {
    workspaceId: string;
  }

  let { workspaceId }: Props = $props();

  const services = $derived(stackStore.services(workspaceId));
  /** One pill per copy (docs/hive.md §6.9): a service on two branches is two consoles. A
   *  shared service runs elsewhere and has no console here. */
  const pills = $derived(
    services.filter((s) => !s.shared_from).flatMap((s) => stackStore.copies(workspaceId, s.id).map((c) => ({ s, c }))),
  );
  /** Open vs. still on screen. The store holds the close back by the slide-out (see
   *  `consoleVisibleServiceId` there) so that the drawer AND `+page`'s `visible` prop for
   *  the service terminal agree on what is showing — otherwise the terminal is hidden at
   *  t=0 and what slides out is an empty box. `closing` is the gap between the two. Both
   *  hold a copy key; a bare service id is its own folder's copy. */
  const openId = $derived(stackStore.consoleServiceId(workspaceId));
  const shownId = $derived(stackStore.consoleVisibleServiceId(workspaceId));
  const shownTabId = $derived(stackStore.consoleTabId(workspaceId));
  const closing = $derived(!openId && !!shownId);

  const shown = $derived(shownId ? parseCopyKey(shownId) : null);
  const service = $derived(services.find((s) => s.id === shown?.serviceId) ?? null);
  const target = $derived(shown?.target ?? '');
  const status = $derived(shownId ? stackStore.status(shownId) : 'stopped');
  const live = $derived(status === 'running' || status === 'ready' || status === 'starting');
  const note = $derived(shownId ? stackStore.runtime(shownId).note : null);
  const portConflict = $derived(shownId ? stackStore.runtime(shownId).portConflict : null);
  const adoptedPid = $derived(shownId ? stackStore.runtime(shownId).adoptedPid : null);
  const title = $derived(service ? copyTitle(service.name, target, shownId ? stackStore.runtime(shownId).copy : null) : '');
  const endpoint = $derived(service ? stackStore.endpoint(workspaceId, service.id, target) : { port: null, url: null });
  const liveUrl = $derived.by(() => {
    if (!shownId || (status !== 'running' && status !== 'ready')) return null;
    if (!stackStore.runtime(shownId).endpointFrom) return null;
    return launchableUrl(endpoint);
  });

  function dotColor(s: string): 'green' | 'yellow' | 'red' | 'dim' {
    switch (s) {
      case 'ready':
      case 'running': return 'green';
      case 'starting': return 'yellow';
      case 'crashed': return 'red';
      default: return 'dim';
    }
  }

  /** A stop or restart refused because a queued run uses the copy: the human's choice. */
  let leaseAsk = $state<LeaseAsk | null>(null);

  function run(label: string, p: Promise<unknown>, lease?: LeaseAsk['action']) {
    p.catch((e) => {
      const ask = lease ? leaseAskOf(e, workspaceId, lease) : null;
      if (ask) { leaseAsk = ask; return; }
      logError(`stack console: ${label}: ${e}`);
      toastStore.addToast(`Couldn't ${label}`, String(e).replace(/^Error: /, ''), 'error');
    });
  }

  // Re-home the terminal whenever the shown tab changes. Same contract as MeshStageView:
  // the portal matches on `data-terminal-slot`, and this event tells the pane to look again.
  $effect(() => {
    const id = shownTabId;
    if (!id) return;
    tick().then(() => {
      window.dispatchEvent(new CustomEvent('terminal-slot-ready', { detail: { tabId: id } }));
    });
  });

  /** On screen and typeable are separate facts now, and the close splits them: the drawer
   *  rides out the slide, but it stops being somewhere you can type the moment you close it.
   *
   *  The terminal's own blur hangs off its `visible` prop, which is held back for exactly
   *  that slide — so without this, a key pressed in the window lands in the service's
   *  shell. Neither dismiss path that gets here moves DOM focus on its own: the pointerdown
   *  handler below bails inside `.service-console`, and WebKit doesn't mouse-focus a
   *  `<button>` (root CLAUDE.md), so the × and the sidebar row both leave the keyboard in
   *  the console. The other two paths don't need this — Escape can't fire from inside the
   *  console, and a click on the work behind focuses that terminal on the same press. */
  $effect(() => {
    if (!closing) return;
    const active = document.activeElement as HTMLElement | null;
    if (active?.closest?.('.console-slot')) active.blur();
  });

  // Escape closes. Capture phase would steal it from the terminal's own handlers; the
  // drawer is a peer of the tab underneath, not a modal, so it listens on the bubble.
  $effect(() => {
    if (!openId) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      // Not when the service's own terminal has the keyboard: Escape is a byte a shell or
      // TUI wants (leaving insert mode, dismissing a completion), and swallowing it to
      // close the drawer would make the console unusable for the thing it is for. The × ,
      // the sidebar row and a click on the work behind still dismiss it.
      const target = e.target as Element | null;
      if (target?.closest?.('.console-slot')) return;
      e.preventDefault();
      stackStore.closeConsole(workspaceId);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  /** Clicking the work behind the drawer dismisses it — it is an overlay, and reaching for
   *  the tab underneath IS the intent to put the service away. Scoped to the content area
   *  so the sidebar stays usable: clicking another service there swaps the drawer's
   *  contents rather than closing it. Capture phase, and never `preventDefault` — the
   *  click must still land, so the terminal takes focus on the same press. */
  $effect(() => {
    if (!openId) return;
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as HTMLElement | null;
      if (!target || !(target instanceof Element)) return;
      if (target.closest('.service-console')) return;
      if (!target.closest('.main-content')) return;
      stackStore.closeConsole(workspaceId);
    };
    window.addEventListener('pointerdown', onPointerDown, true);
    return () => window.removeEventListener('pointerdown', onPointerDown, true);
  });

  // ── Drag-resize from the top edge (TasksPanel.svelte does the same on its left edge) ──
  let dragging = false;
  let dragStartY = 0;
  let dragStartHeight = 0;
  let drawerEl = $state<HTMLElement | null>(null);

  function handleResizePointerDown(e: PointerEvent) {
    e.preventDefault();
    dragging = true;
    dragStartY = e.clientY;
    dragStartHeight = preferencesStore.stackConsoleHeight;
    (e.target as HTMLElement).setPointerCapture(e.pointerId);
  }

  function handleResizePointerMove(e: PointerEvent) {
    if (!dragging) return;
    const delta = dragStartY - e.clientY;
    const areaHeight = drawerEl?.parentElement?.clientHeight ?? window.innerHeight;
    const maxHeight = Math.floor(areaHeight * 0.9);
    void preferencesStore.setStackConsoleHeight(Math.max(120, Math.min(maxHeight, dragStartHeight + delta)));
  }

  function handleResizePointerUp() {
    dragging = false;
  }

  // Deliberately NOT focused on open. A peek should not take the keyboard away from the
  // tab you are working in — and with focus in the service's terminal, Escape belongs to
  // that terminal, so the drawer would lose its keyboard dismiss. Click into it to type.
</script>

{#if service}
  <!-- Dims the terminal area the drawer is covering. Never takes the pointer: a click on
       the work behind has to land, both to dismiss the drawer and to focus what was hit. -->
  <div class="console-scrim" class:out={closing} aria-hidden="true"></div>

  <section
    class="service-console"
    class:out={closing}
    bind:this={drawerEl}
    style:height="{preferencesStore.stackConsoleHeight}px"
    aria-label="Service console"
  >
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div
      class="resize-handle"
      onpointerdown={handleResizePointerDown}
      onpointermove={handleResizePointerMove}
      onpointerup={handleResizePointerUp}
    ></div>

    <header class="console-header">
      <div class="pills">
        {#each pills as { s, c } (c.key)}
          {@const st = c.runtime.status}
          <button
            class="pill"
            class:on={c.key === shownId}
            onclick={() => stackStore.viewConsole(workspaceId, c.key)}
          >
            <StatusDot color={dotColor(st)} pulse={st === 'starting'} />
            <span class="pill-name">{copyTitle(s.name, c.target, c.runtime.copy)}</span>
          </button>
        {/each}
      </div>

      <div class="controls">
        {#if liveUrl}
          <Tooltip text={`Open ${liveUrl}`}>
            <button type="button" class="endpoint launch" onclick={() => run('open it', shellOpen(liveUrl))}>
              {liveUrl} ↗
            </button>
          </Tooltip>
        {:else if endpoint.port || endpoint.url}
          <!-- Last REPORTED, not observed: nothing sniffs sockets (docs/stack.md §9), so a
               service that moved ports this run still shows the old one until an agent or
               the ready trigger says otherwise. Say "last reported" rather than implying
               this is where it is listening now. -->
          <Tooltip text="Last reported endpoint">
            <span class="endpoint">{endpoint.url ?? `:${endpoint.port}`}</span>
          </Tooltip>
        {/if}
        {#if live}
          <Tooltip text="Restart {title}">
            <button class="ctl" onclick={() => run('restart it', stackStore.restart(workspaceId, service.id, target), 'restart')}>Restart</button>
          </Tooltip>
          <Tooltip text="Stop {title}">
            <button class="ctl" onclick={() => run('stop it', stackStore.stop(workspaceId, service.id, target), 'stop')}>Stop</button>
          </Tooltip>
        {:else}
          <Tooltip text="Start {title}">
            <button class="ctl primary" onclick={() => run('start it', stackStore.start(workspaceId, service.id, target))}>Start</button>
          </Tooltip>
        {/if}
        <Tooltip text="Hide the console (Esc)">
          <button class="ctl close" onclick={() => stackStore.closeConsole(workspaceId)} aria-label="Hide the console">&times;</button>
        </Tooltip>
      </div>
    </header>

    {#if leaseAsk}
      <!-- Over the terminal, never above it in the flow: a height change would resize the PTY. -->
      <div class="lease-float">
        <LeaseHeldChoice ask={leaseAsk} onclose={() => { leaseAsk = null; }} />
      </div>
    {/if}

    {#if shownTabId}
      <!-- The portaled terminal fills this and takes its own focus on click. -->
      <div class="console-slot" data-terminal-slot={shownTabId}></div>
      {#if portConflict}
        <div class="lease-float">
          <div class="conflict-bar">
            <span class="conflict-text">{note ?? `Port ${portConflict.port} is in use.`}</span>
            {#if portConflict.kind === 'leftover'}
              <button class="ctl primary" onclick={() => run('adopt it', stackStore.adoptLeftover(workspaceId, service.id, target))}>Adopt</button>
              <button class="ctl" onclick={() => run('stop leftover & start', stackStore.stopLeftoverAndStart(workspaceId, service.id, target))}>Stop &amp; start</button>
            {:else}
              <button class="ctl" onclick={() => run('retry start', stackStore.start(workspaceId, service.id, target))}>Retry</button>
              <button class="ctl" onclick={() => run('start it', stackStore.start(workspaceId, service.id, target, null, true))}>Start anyway</button>
            {/if}
          </div>
        </div>
      {/if}
    {:else}
      <div class="console-empty">
        <p>{title} is {status}{note ? ` — ${note}` : ''}.</p>
        {#if portConflict?.kind === 'leftover'}
          <div class="conflict-actions">
            <button class="ctl primary" onclick={() => run('adopt it', stackStore.adoptLeftover(workspaceId, service.id, target))}>Adopt running</button>
            <button class="ctl" onclick={() => run('stop leftover & start', stackStore.stopLeftoverAndStart(workspaceId, service.id, target))}>Stop leftover &amp; start</button>
          </div>
        {:else if portConflict?.kind === 'foreign'}
          <div class="conflict-actions">
            <button class="ctl primary" onclick={() => run('retry start', stackStore.start(workspaceId, service.id, target))}>Retry</button>
            <button class="ctl" onclick={() => run('start it', stackStore.start(workspaceId, service.id, target, null, true))}>Start anyway</button>
          </div>
        {:else if adoptedPid != null && live}
          <button class="ctl" onclick={() => run('stop it', stackStore.stop(workspaceId, service.id, target), 'stop')}>Stop adopted process</button>
        {:else}
          <button class="ctl primary" onclick={() => run('start it', stackStore.start(workspaceId, service.id, target))}>Start it</button>
        {/if}
      </div>
    {/if}
  </section>
{/if}

<style>
  /* Same box as the drawer's anchor, one layer under it. Light on purpose — what it
     covers is still focused and still typeable (see the note at the top of this file). */
  .console-scrim {
    position: absolute;
    inset: 0;
    z-index: 39;
    background: rgba(0, 0, 0, 0.25);
    pointer-events: none;
    animation: console-scrim-in 180ms ease-out;
    transition: opacity 160ms ease-in;
  }
  .console-scrim.out { opacity: 0; animation: none; }

  /* Absolute, not fixed: the drawer covers the terminal area only, so the sidebar stays
     live and you can click straight from one service to the next while it is open. */
  .service-console {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    z-index: 40;
    display: flex;
    flex-direction: column;
    min-height: 120px;
    background: var(--bg-medium);
    border-top: 1px solid var(--bg-light);
    box-shadow: 0 -8px 24px rgba(0, 0, 0, 0.35);
    overflow: hidden;
    /* Slides on TRANSFORM, never on height: the drawer holds a live terminal, and
       animating its height would fire a resize per frame at the PTY — the thing that
       makes an agent re-render its transcript into scrollback (root CLAUDE.md). A
       transform moves no layout, so the terminal inside never hears about it.
       `.app-body` clips, so the off-screen half is never painted below the window.

       Open is a keyframe rather than a transition because the element is mounting:
       there is no previous value to transition from, and committing a start state by
       hand would need a rAF — which WKWebView pauses in an occluded window. Close is a
       transition on an element already on screen, where that problem doesn't arise. */
    animation: console-drawer-in 180ms cubic-bezier(0.2, 0, 0, 1);
    transition: transform 160ms ease-in;
  }
  .service-console.out {
    transform: translateY(100%);
    animation: none;
    pointer-events: none;
  }

  @keyframes console-drawer-in {
    from { transform: translateY(100%); }
    to { transform: translateY(0); }
  }
  @keyframes console-scrim-in {
    from { opacity: 0; }
    to { opacity: 1; }
  }

  @media (prefers-reduced-motion: reduce) {
    .service-console,
    .console-scrim {
      animation: none;
      transition: none;
    }
  }

  .resize-handle {
    position: absolute;
    top: -3px;
    left: 0;
    right: 0;
    height: 6px;
    cursor: row-resize;
    z-index: 10;
  }
  .resize-handle:hover,
  .resize-handle:active {
    background: var(--accent);
    opacity: 0.3;
  }

  .lease-float {
    position: absolute;
    top: 40px;
    right: 8px;
    max-width: min(420px, calc(100% - 16px));
    z-index: 2;
  }

  .console-header {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 4px 8px;
    background: var(--bg-dark);
    border-bottom: 1px solid var(--bg-light);
    flex-shrink: 0;
  }

  .pills {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-wrap: wrap;
    min-width: 0;
  }

  .pill {
    display: flex;
    align-items: center;
    gap: 5px;
    padding: 3px 8px;
    border: 1px solid transparent;
    border-radius: 4px;
    background: transparent;
    color: var(--fg-dim);
    font-size: 11px;
    font-family: inherit;
    cursor: pointer;
    /* Real service names overflow a narrow window; let them wrap rather than clip two
       services down to the same visible string (root CLAUDE.md). */
    overflow-wrap: anywhere;
    text-align: left;
  }
  .pill:hover { background: var(--bg-medium); color: var(--fg); }
  .pill.on {
    background: var(--bg-medium);
    border-color: var(--bg-light);
    color: var(--fg);
  }

  .controls {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-left: auto;
    flex-shrink: 0;
  }

  .endpoint {
    font-family: var(--font-mono, monospace);
    font-size: 11px;
    color: var(--fg-dim);
  }
  .endpoint.launch {
    background: none;
    border: 1px solid transparent;
    border-radius: 4px;
    cursor: pointer;
    padding: 2px 6px;
  }
  .endpoint.launch:hover {
    color: var(--accent);
    border-color: var(--bg-light);
  }

  .ctl {
    padding: 3px 8px;
    border: 1px solid var(--bg-light);
    border-radius: 4px;
    background: transparent;
    color: var(--fg-dim);
    font-size: 11px;
    font-family: inherit;
    cursor: pointer;
  }
  .ctl:hover { color: var(--fg); border-color: var(--accent); }
  .ctl.primary { color: var(--accent); border-color: var(--accent); }
  .ctl.close {
    border-color: transparent;
    font-size: 15px;
    line-height: 1;
    padding: 1px 6px;
  }

  /* display:flex is load-bearing: the portaled TerminalPane container is `flex:1`, so the
     slot MUST be a flex container or the terminal hugs its initial fit and never grows
     (same note as .stage-slot in MeshStageView and .terminal-slot in SplitPane). */
  .console-slot {
    flex: 1;
    min-height: 0;
    min-width: 0;
    display: flex;
    position: relative;
    overflow: hidden;
  }

  .console-empty {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 10px;
    color: var(--fg-dim);
    font-size: 12px;
    padding: 0 24px;
    text-align: center;
  }

  .conflict-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 10px;
    background: var(--bg-medium);
    border: 1px solid var(--bg-light);
    border-radius: 6px;
    box-shadow: 0 4px 12px rgba(0, 0, 0, 0.3);
    font-size: 12px;
    color: var(--fg);
  }
  .conflict-text { flex: 1; min-width: 0; }
  .conflict-actions { display: flex; gap: 8px; flex-wrap: wrap; justify-content: center; }
</style>
