<!--
  Compare the files a decision offers (maiLink 0.37 options with a `file`) and pick, as the phone's
  compare view does (maiLink `src/lib/components/compare-view.svelte`).

  Images: every option at once in a grid, and one at a time, where the arrows flip to the next.
  Flipping keeps the zoom and the spot, so the same corner of each option can be compared. The
  wheel zooms at the pointer, a drag pans, a double-click zooms in or back out.

  Audio and video: one timeline over every take (`tasks/abPlayer.svelte.ts`, the phone's player).
  Click a take to hear (and see) it from the same moment; the takes line up on each option's
  `start_at`. Video adds a stage with every take's picture stacked, the heard one on top.

  Owned by BlockerCard, which opens it from the card and keys it on the question's `asked_at`:
  a re-asked question closes it. The answer is made here and sent from the bar at the foot: pick
  one or tick several, add a note (the card's own draft, so it is the same text either place), Send.
  A pick-one click only chooses; nothing answers until Send. Ticks, the note and Send all go back
  through the card's own tick, draft and answer, with their guards, never straight to the store.
  A framed panel over a dimmed window, opened only by the human's click: the card lives in the task
  panel, the Loom and the terminal's corner alike, and the terminal area is never overlaid by
  anything that opens on its own. A click on the dimmed window around it closes it.

  Keys stay here while it is open: Space, digits and arrows must never reach a terminal behind it.
  They are read on the window (capture), the app's shortcut handler stands aside for `data-compare`
  (+layout), Tab goes round the view's own controls, and focus that falls out is taken back.
-->
<script lang="ts">
  import { onDestroy, onMount, untrack } from 'svelte';
  import { AbPlayer } from '$lib/tasks/abPlayer.svelte';
  import { decisionUrl, formatBytes, formatDuration, type CompareKind } from '$lib/tasks/compare';
  import type { DecisionFileInfo } from '$lib/tauri/types';
  import TaskText from './TaskText.svelte';

  export interface CompareOption {
    label: string;
    detail?: string | null;
    recommended?: boolean;
    asset_id: string;
    start_at?: number | null;
    info?: DecisionFileInfo;
  }

  interface Props {
    question: string;
    /** For TaskText: the task the agent's words are from. */
    of: string;
    kind: CompareKind;
    options: CompareOption[];
    many: boolean;
    /** The indexes the card has ticked (pick-several only). */
    picked: number[];
    /** Read-only: the question is with a Hive coordinator, or an answer is on its way. */
    readonly: boolean;
    /** Open on this option (images: full view); null opens the grid. */
    startAt?: number | null;
    /** The card's note under this question (its draft), and the card's handler for typing in it. */
    note: string;
    ontype: (e: Event & { currentTarget: HTMLInputElement }) => void;
    /** Pick-several: tick or untick. */
    ontick: (i: number, e: MouseEvent) => void;
    /** Send the answer: the chosen option for pick-one, undefined for pick-several (the ticks). */
    onsend: (option: number | undefined, e: MouseEvent | KeyboardEvent) => void;
    onclose: () => void;
  }

  let { question, of, kind, options, many, picked, readonly, startAt = null, note, ontype, ontick, onsend, onclose }: Props = $props();

  /** Out from under any transformed ancestor (the Loom, a panel): `fixed` would be boxed in. */
  function portal(node: HTMLElement) {
    document.body.appendChild(node);
    return { destroy: () => node.remove() };
  }

  let root = $state<HTMLElement | null>(null);
  let opener: Element | null = null;
  onMount(() => {
    opener = document.activeElement;
    // Explicitly, now and again on the next frame (`autofocus` doesn't take when a keyboard
    // opened it). Focus must leave the terminal at once: until it does, keys go to the PTY.
    root?.focus();
    requestAnimationFrame(() => root?.focus());
  });
  onDestroy(() => {
    player?.destroy();
    if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
  });

  // svelte-ignore state_referenced_locally
  let focus = $state<number | null>(kind === 'image' ? startAt : null);

  // The card keys this view on `asked_at`: one player per question.
  const player = untrack(() => {
    if (kind === 'image') return null;
    const p = new AbPlayer(options.map((o) => o.start_at ?? 0), { video: kind === 'video' });
    options.forEach((o, i) => p.setSource(i, o.info?.available === false ? null : decisionUrl(o.asset_id)));
    if (startAt !== null) p.startOn(startAt);
    return p;
  });

  const letter = (i: number) => String.fromCharCode(65 + i);

  /** Pick-one: the option chosen here, sent only by Send. Starts with none: the agent's pick is
   *  marked, never pre-chosen, so Send always sends what the human chose. */
  let chosen = $state<number | null>(null);
  /** What is selected, either way. */
  const isOn = (i: number) => (many ? picked.includes(i) : chosen === i);
  const pickLabel = (i: number) => (many ? (isOn(i) ? 'Included' : 'Include') : isOn(i) ? 'Chosen' : 'Choose this');

  function pick(i: number, e: MouseEvent) {
    if (readonly) return;
    if (many) ontick(i, e);
    // A double-click's second click would undo the first.
    else if (e.detail <= 1) chosen = chosen === i ? null : i;
  }

  // Pick-one with nothing chosen sends the note alone, as the card's own field does.
  const canSend = $derived(!readonly && (many || chosen !== null || !!note.trim()));
  const sendLabel = $derived(
    many
      ? picked.length ? `Send ${picked.length} of ${options.length}` : 'Send: none'
      : chosen !== null ? `Send ${letter(chosen)} · ${options[chosen].label}` : note.trim() ? 'Send the note' : 'Choose one to send',
  );
  function send(e: MouseEvent | KeyboardEvent) {
    if (!canSend) return;
    onsend(many ? undefined : (chosen ?? undefined), e);
  }

  /** Image loads that failed, by option. */
  let broken = $state<Record<number, boolean>>({});

  // ---- one image at a time: flip, zoom, pan ----

  let scale = $state(1);
  let tx = $state(0);
  let ty = $state(0);
  let stage = $state<HTMLElement | null>(null);
  const zoomed = $derived(scale > 1.01);

  function go(delta: number) {
    if (focus === null) return;
    const next = focus + delta;
    if (next < 0 || next >= options.length) return;
    focus = next; // zoom and spot stay: that's the comparison
  }

  function clamp() {
    const r = stage?.getBoundingClientRect();
    const mx = r ? (r.width * (scale - 1)) / 2 : 0;
    const my = r ? (r.height * (scale - 1)) / 2 : 0;
    tx = Math.max(-mx, Math.min(mx, tx));
    ty = Math.max(-my, Math.min(my, ty));
  }

  /** Zoom to `next` keeping the point under (x, y) where it is. */
  function zoomTo(next: number, x: number, y: number) {
    const r = stage?.getBoundingClientRect();
    if (!r) return;
    next = Math.max(1, Math.min(8, next));
    const cx = x - (r.left + r.width / 2);
    const cy = y - (r.top + r.height / 2);
    const k = next / scale;
    tx = cx - (cx - tx) * k;
    ty = cy - (cy - ty) * k;
    scale = next;
    if (scale <= 1.01) {
      scale = 1;
      tx = ty = 0;
    }
    clamp();
  }

  function wheel(e: WheelEvent) {
    e.preventDefault();
    zoomTo(scale * Math.exp(-e.deltaY * 0.002), e.clientX, e.clientY);
  }

  function dblclick(e: MouseEvent) {
    if (zoomed) {
      scale = 1;
      tx = ty = 0;
    } else zoomTo(2.5, e.clientX, e.clientY);
  }

  let drag = $state<{ x: number; y: number; tx: number; ty: number; id: number } | null>(null);
  function down(e: PointerEvent) {
    if (!zoomed || e.button !== 0) return;
    drag = { x: e.clientX, y: e.clientY, tx, ty, id: e.pointerId };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }
  function move(e: PointerEvent) {
    if (!drag || e.pointerId !== drag.id) return;
    tx = drag.tx + (e.clientX - drag.x);
    ty = drag.ty + (e.clientY - drag.y);
    clamp();
  }
  function up(e: PointerEvent) {
    if (drag && e.pointerId === drag.id) drag = null;
  }

  /** Put a take's picture into its slot on the stage. The player owns the element. */
  function picture(node: HTMLElement, v: HTMLVideoElement | undefined) {
    const put = (el: HTMLVideoElement | undefined) => {
      if (!el || el.parentNode === node) return;
      el.className = 'pic';
      node.replaceChildren(el);
    };
    put(v);
    return { update: put, destroy: () => node.replaceChildren() };
  }

  /** Keys are read on the window, in the capture phase, whatever has focus: the app's own
   *  shortcut handler stands aside while this view is open (`data-compare`, +layout), and nothing
   *  reaches a terminal or a field behind it. Focus is brought back in if it got out. */
  function key(e: KeyboardEvent) {
    if (!root) return;
    e.stopPropagation();
    if (!root.contains(document.activeElement)) {
      root.focus();
      if (e.key !== 'Escape') {
        e.preventDefault();
        return;
      }
    }
    if (e.key === 'Tab') {
      trapTab(e);
      return;
    }
    // A Cmd/Ctrl key's DEFAULT is the native menu's accelerator (Window ▸ Close on Cmd+W kills
    // every terminal in the window), and the app's handler that used to cancel them stands aside
    // while this is open. So this view cancels them all, except copy, what opens a window of its
    // own (new/duplicate window, Preferences, Help) and what the OS owns (quit, hide, minimize).
    // Cmd+W does nothing here, not "close the view": held, its repeats would land on the tab
    // behind the view once it closed. Select-all only in a field: on the view it would select
    // the page behind it, and a copy would carry that hidden text.
    // In the note field, its editing keys too (select all, paste, cut, undo).
    const typing = e.target instanceof HTMLInputElement && e.target.type === 'text';
    if (e.metaKey || e.ctrlKey) {
      const k = e.key.toLowerCase();
      const own =
        ['c', 'q', 'h', 'm', 'n', ',', '/'].includes(k) ||
        (typing && (['a', 'v', 'x', 'z'].includes(k) || ['backspace', 'delete', 'arrowleft', 'arrowright', 'arrowup', 'arrowdown'].includes(k)));
      if (own) return;
      e.preventDefault();
      return;
    }
    // The note field keeps its own keys: Space, digits and arrows are text there. Enter sends.
    if (typing) {
      if (e.key === 'Escape') onclose();
      else if (e.key === 'Enter' && !e.isComposing) {
        e.preventDefault();
        send(e);
      }
      return;
    }
    // Only this view's keys from here; anything else is left to the focused control in it.
    const inRange = e.target instanceof HTMLInputElement && e.target.type === 'range';
    if (player) {
      if (e.key === 'Escape') onclose();
      else if (e.key === ' ') {
        e.preventDefault();
        if (player.ready) player.toggle();
      } else if (/^[1-6]$/.test(e.key)) player.switchTo(Number(e.key) - 1);
      else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        // Also the scrubber's keys when it has focus: a nudge there would seek what you hear.
        e.preventDefault();
        player.switchTo(e.key === 'ArrowDown' ? Math.min(options.length - 1, player.active + 1) : Math.max(0, player.active - 1));
      } else if (inRange && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
        // The scrubber's own step is a hundredth of a second: five seconds is a useful nudge.
        e.preventDefault();
        player.seek(player.pos + (e.key === 'ArrowRight' ? 5 : -5));
      }
      return;
    }
    if (e.key === 'Escape') {
      if (focus !== null) focus = null;
      else onclose();
    } else if (focus !== null && e.key === 'ArrowRight') go(1);
    else if (focus !== null && e.key === 'ArrowLeft') go(-1);
    else if (focus !== null && e.key === '0') {
      scale = 1;
      tx = ty = 0;
    }
  }

  /** Tab and Shift+Tab go round this view's own controls, never out to what is behind it. */
  function trapTab(e: KeyboardEvent) {
    e.preventDefault();
    const els = [...root!.querySelectorAll<HTMLElement>('button:not(:disabled), input:not(:disabled)')];
    if (!els.length) return;
    const at = els.indexOf(document.activeElement as HTMLElement);
    const next = e.shiftKey ? (at <= 0 ? els.length - 1 : at - 1) : (at + 1) % els.length;
    els[next].focus();
  }

  /** A focused control that goes away (a grid tile opened from the keyboard) drops focus to the
   *  page: take it back, or Escape and the arrows would stop working. */
  function focusout(e: FocusEvent) {
    const to = e.relatedTarget as Node | null;
    if (to && root?.contains(to)) return;
    queueMicrotask(() => {
      if (root?.isConnected && !root.contains(document.activeElement)) root.focus();
    });
  }

  // ---- the grid: tiles shaped like the pictures ----

  /** Each picture's width / height, once it has loaded. */
  let ratios = $state<Record<number, number>>({});
  /** The usual shape of the pictures: phone screenshots want a row of tall tiles, wide renders
   *  a column of wide ones. Square until one has loaded. */
  const aspect = $derived.by(() => {
    const r = Object.values(ratios).sort((a, b) => a - b);
    return r.length ? r[Math.floor(r.length / 2)] : 1;
  });
  let gw = $state(0);
  let gh = $state(0);
  const GAP = 12;
  /** The label row under each picture. */
  const CAP = 40;
  /** The column count that shows the pictures largest in the space there is, and the picture
   *  width it gives. Every tile is that wide, so its caption and outline hug the picture. */
  const fit = $derived.by(() => {
    const n = options.length;
    let best = { cols: Math.min(n, 3), w: 0 };
    if (!gw || !gh) return best;
    let area = 0;
    for (let c = 1; c <= n; c++) {
      const rows = Math.ceil(n / c);
      const cw = (gw - GAP * (c - 1)) / c;
      const ch = (gh - GAP * (rows - 1)) / rows - CAP;
      if (cw <= 0 || ch <= 0) continue;
      const w = Math.min(cw, ch * aspect);
      if (w * w > area) {
        area = w * w;
        best = { cols: c, w: Math.floor(w) };
      }
    }
    return best;
  });
</script>

<svelte:window onkeydowncapture={key} />

<!-- The dimmed window around the panel: a click on it (not a drag out of the panel) closes. -->
<div
  use:portal
  class="backdrop"
  role="presentation"
  onmousedown={(e) => { if (e.target === e.currentTarget) onclose(); }}
>
<div
  bind:this={root}
  data-compare
  class="compare"
  role="dialog"
  aria-modal="true"
  aria-label="Compare: {question}"
  tabindex="-1"
  onfocusout={focusout}
>
  <header>
    {#if focus !== null && !player}
      <button type="button" class="textbtn" onclick={() => (focus = null)}>← All {options.length}</button>
    {/if}
    <p class="q selectable"><TaskText text={question} {of} links={false} /></p>
    <span class="count">
      {#if readonly}Read only{:else if many}{picked.length} of {options.length} included{:else}Choose one{/if}
    </span>
    <button type="button" class="textbtn" onclick={onclose}>Back to the card <kbd>Esc</kbd></button>
  </header>

  {#if player}
    {@render takes(player)}
  {:else if focus === null}
    <div class="gridwrap">
      <div class="gridbox" bind:clientWidth={gw} bind:clientHeight={gh}>
        <div
          class="grid"
          role="group"
          aria-label="All options"
          style="grid-template-columns: repeat({fit.cols}, {fit.w ? `${fit.w}px` : 'minmax(0, 1fr)'}); --tile-h: {fit.w ? `${Math.floor(fit.w / aspect)}px` : '160px'}"
        >
          {#each options as opt, i (i)}
            {@const on = isOn(i)}
            <div class="cell" class:on class:rec={opt.recommended && !on}>
              <button type="button" class="open" onclick={() => (focus = i)} aria-label="Open {opt.label}">
                {#if opt.info?.available === false}
                  <span class="gone">No longer on the computer</span>
                {:else if broken[i]}
                  <span class="gone">Couldn’t load it</span>
                {:else}
                  <img
                    src={decisionUrl(opt.asset_id)}
                    alt={opt.label}
                    draggable="false"
                    onload={(e) => {
                      const im = e.currentTarget as HTMLImageElement;
                      if (im.naturalWidth && im.naturalHeight) ratios = { ...ratios, [i]: im.naturalWidth / im.naturalHeight };
                    }}
                    onerror={() => (broken = { ...broken, [i]: true })}
                  />
                {/if}
              </button>
              {#if opt.recommended}<span class="badge corner">★ Agent’s pick</span>{/if}
              {#if !readonly}
                <button
                  type="button"
                  class="check"
                  class:on
                  class:radio={!many}
                  onclick={(e) => pick(i, e)}
                  aria-pressed={on}
                  aria-label="{pickLabel(i)}: {opt.label}"
                >✓</button>
              {/if}
              <div class="caption">
                <p class="label">{letter(i)} · {opt.label}</p>
                {#if opt.detail}<p class="detail"><TaskText text={opt.detail} {of} links={false} /></p>{/if}
              </div>
            </div>
          {/each}
        </div>
      </div>
    </div>
  {:else}
    {@const opt = options[focus]}
    {@const on = isOn(focus)}
    <div
      bind:this={stage}
      class="stage"
      class:zoomed
      class:dragging={!!drag}
      role="presentation"
      onwheel={wheel}
      ondblclick={dblclick}
      onpointerdown={down}
      onpointermove={move}
      onpointerup={up}
      onpointercancel={up}
    >
      {#if opt.info?.available === false}
        <span class="gone">No longer on the computer</span>
      {:else if broken[focus]}
        <span class="gone">Couldn’t load it</span>
      {:else}
        {@const at = focus}
        <img
          src={decisionUrl(opt.asset_id)}
          alt={opt.label}
          draggable="false"
          style="transform: translate({tx}px, {ty}px) scale({scale})"
          onerror={() => (broken = { ...broken, [at]: true })}
        />
      {/if}
      <button type="button" class="round flip prev" disabled={focus === 0} onclick={() => go(-1)} aria-label="Previous option">‹</button>
      <button type="button" class="round flip next" disabled={focus === options.length - 1} onclick={() => go(1)} aria-label="Next option">›</button>
    </div>
    <footer>
      <div class="about">
        <p class="label">
          <span>{letter(focus)} · {opt.label}</span>
          {#if opt.recommended}<span class="badge">★ Agent’s pick</span>{/if}
        </p>
        {#if opt.detail}<p class="detail whole selectable"><TaskText text={opt.detail} {of} links={false} /></p>{/if}
        <p class="hint">{focus + 1} of {options.length} · ← → to flip · scroll to zoom{zoomed ? ' · 0 to reset' : ''}</p>
      </div>
      {#if !readonly}
        {@const i = focus}
        <button type="button" class="pickbtn" class:on onclick={(e) => pick(i, e)} aria-pressed={on}>
          {on ? '✓ ' : ''}{pickLabel(focus)}
        </button>
      {/if}
    </footer>
  {/if}

  <!-- The answer, from wherever the human is in the view. -->
  {#if !readonly}
    <div class="sendbar">
      <input
        id="compare-note"
        type="text"
        placeholder="Add a note for the agent (optional)"
        value={note}
        oninput={ontype}
        aria-label="Note for the agent"
      />
      <button type="button" class="sendbtn" disabled={!canSend} onclick={send}>{sendLabel}</button>
    </div>
  {/if}
</div>
</div>

{#snippet takes(p: AbPlayer)}
  {#if kind === 'video'}
    <!-- Every take's picture, stacked; the heard one on top. All of them stay laid out and
         playing (hidden ones are only covered), so the one revealed by a switch is already there. -->
    <button
      type="button"
      class="vstage"
      aria-label="{p.playing ? 'Pause' : 'Play'} {options[p.active].label}"
      onclick={() => p.ready && p.toggle()}
    >
      {#each options as _, i (i)}
        <div class="slot" style="z-index: {p.shown === i ? 2 : 1}" use:picture={p.videos[i]}></div>
      {/each}
      <span class="vlabel">{letter(p.shown)} · {options[p.shown].label}</span>
    </button>
  {/if}
  <!-- One row per take. Clicking a row is the A/B: the same moment, from that take. -->
  <div class="takes" role="group" aria-label="Takes">
    {#each options as opt, i (i)}
      {@const heard = p.active === i}
      {@const on = isOn(i)}
      <div class="take" class:heard class:rec={opt.recommended && !heard}>
        <button
          type="button"
          class="listen"
          onclick={() => p.switchTo(i)}
          aria-pressed={heard}
          aria-label="{kind === 'video' ? 'Watch' : 'Listen to'} {opt.label}"
        >
          <span class="letter">{letter(i)}</span>
          <span class="tbody">
            <span class="tlabel">
              <span>{opt.label}</span>
              {#if opt.recommended}<span class="badge">★ Agent’s pick</span>{/if}
            </span>
            {#if opt.detail}<span class="detail"><TaskText text={opt.detail} {of} links={false} /></span>{/if}
            <span class="meta">
              {#if p.failed[i] || opt.info?.available === false}
                Couldn’t load this take
              {:else if Number.isFinite(p.durations[i])}
                {formatDuration(p.durations[i])}{opt.start_at ? ` · lined up at ${formatDuration(opt.start_at)}` : ''}
              {:else}
                Loading… {opt.info ? formatBytes(opt.info.bytes) : ''}
              {/if}
            </span>
          </span>
        </button>
        {#if !readonly}
          <button
            type="button"
            class="check inline"
            class:on
            onclick={(e) => pick(i, e)}
            aria-pressed={on}
            aria-label="{pickLabel(i)}: {opt.label}"
          >✓</button>
        {/if}
      </div>
    {/each}
  </div>
  <footer class="bar">
    <button
      type="button"
      class="play"
      onclick={() => p.toggle()}
      disabled={!p.ready}
      aria-label={p.playing ? 'Pause' : p.starting ? 'Starting, click to cancel' : 'Play'}
    >{!p.ready || p.starting ? '…' : p.playing ? '❚❚' : '▶'}</button>
    <div class="track">
      <div class="now">
        <span>{letter(p.active)} · {options[p.active].label}</span>
        <span class="time">{formatDuration(p.activeTime)}</span>
      </div>
      <!-- Until every take's length is known the range is a guess: no scrubbing on it. -->
      <input
        id="compare-position"
        type="range"
        min={p.start}
        max={p.end}
        step="0.01"
        value={p.pos}
        disabled={!p.known}
        oninput={(e) => p.seek(Number(e.currentTarget.value))}
        aria-label="Position"
      />
      <p class="hint">Space plays · 1–{options.length} or ↑ ↓ switch take · Esc closes</p>
    </div>
  </footer>
{/snippet}

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: 2000;
    display: grid;
    place-items: center;
    padding: 28px;
    background: rgb(0 0 0 / 0.5);
  }
  .compare {
    --pick: var(--accent);
    --agent: var(--yellow, #e0af68);
    width: min(1500px, 100%);
    height: 100%;
    max-height: 1100px;
    display: flex;
    flex-direction: column;
    border: 1px solid var(--bg-light);
    border-radius: 12px;
    box-shadow: 0 24px 60px rgb(0 0 0 / 0.5);
    overflow: hidden;
    background: var(--bg-dark);
    color: var(--fg);
    outline: none;
  }
  header {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 12px 10px 16px;
    border-bottom: 1px solid var(--bg-light);
    flex-shrink: 0;
  }
  .textbtn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex-shrink: 0;
    height: 30px;
    padding: 0 10px;
    border-radius: 6px;
    border: 1px solid var(--bg-light);
    background: var(--bg-medium);
    color: var(--fg);
    font-size: 12px;
    cursor: pointer;
  }
  .textbtn:hover, .textbtn:focus-visible { border-color: var(--fg-dim); }
  kbd {
    padding: 0 4px;
    border-radius: 3px;
    border: 1px solid var(--bg-light);
    color: var(--fg-dim);
    font-family: inherit;
    font-size: 10px;
  }
  .q {
    flex: 1;
    min-width: 0;
    margin: 0;
    font-size: 14px;
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .count { color: var(--fg-dim); font-size: 12px; flex-shrink: 0; }
  .round {
    display: grid;
    place-items: center;
    width: 34px;
    height: 34px;
    flex-shrink: 0;
    border-radius: 50%;
    border: 0;
    background: transparent;
    color: var(--fg);
    font-size: 16px;
    cursor: pointer;
  }
  .round:hover:not(:disabled), .round:focus-visible { background: var(--bg-light); }
  .badge {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--agent);
    color: #1a1b26;
    font-size: 10.5px;
    font-weight: 700;
    white-space: nowrap;
  }
  .badge.corner { position: absolute; top: 8px; left: 8px; pointer-events: none; }
  .gone { color: var(--fg-dim); font-size: 13px; padding: 0 12px; text-align: center; }

  /* grid: tiles as wide as the pictures fit (`fit`), centred in the space */
  .gridwrap { position: relative; flex: 1; min-height: 0; }
  /* Measured for `fit`: exactly the space the tiles may use. */
  .gridbox { position: absolute; inset: 16px; display: grid; place-items: center; }
  .grid { display: grid; gap: 12px; }
  .cell {
    position: relative;
    display: flex;
    flex-direction: column;
    border-radius: 8px;
    outline: 2px solid transparent;
    outline-offset: 3px;
  }
  .cell.on { outline-color: var(--pick); }
  .cell.rec { outline-color: color-mix(in srgb, var(--agent) 70%, transparent); }
  .open {
    position: relative;
    height: var(--tile-h);
    border: 0;
    border-radius: 8px;
    padding: 0;
    overflow: hidden;
    background: var(--bg-medium);
    cursor: zoom-in;
    display: grid;
    place-items: center;
  }
  /* Pinned to the tile: as a grid item in a <button>, WebKit sized the row to the picture's own
     height and it overflowed. */
  .open img { position: absolute; inset: 0; width: 100%; height: 100%; object-fit: contain; }
  .caption {
    height: 40px;
    box-sizing: border-box;
    padding: 5px 2px 0;
    min-width: 0;
  }
  .label { margin: 0; font-size: 13px; font-weight: 600; display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
  .detail { margin: 2px 0 0; font-size: 12px; line-height: 1.35; color: var(--fg-dim); }
  .caption .label, .caption .detail { display: block; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .check {
    position: absolute;
    top: 8px;
    right: 8px;
    display: grid;
    place-items: center;
    width: 32px;
    height: 32px;
    border-radius: 50%;
    border: 2px solid rgb(255 255 255 / 0.8);
    background: rgb(0 0 0 / 0.45);
    color: transparent;
    font-size: 15px;
    font-weight: 700;
    cursor: pointer;
  }
  .check:hover, .check:focus-visible { color: rgb(255 255 255 / 0.6); }
  .check.on { border-color: var(--pick); background: var(--pick); color: var(--bg-dark); }
  .check.inline { position: static; align-self: center; margin: 0 12px; border-color: var(--fg-dim); background: none; }
  .check.inline.on { border-color: var(--pick); background: var(--pick); color: var(--bg-dark); }

  /* one at a time */
  .stage {
    position: relative;
    flex: 1;
    min-height: 0;
    overflow: hidden;
    display: grid;
    place-items: center;
    touch-action: none;
  }
  .stage.zoomed { cursor: grab; }
  .stage.dragging { cursor: grabbing; }
  .stage img { position: absolute; inset: 0; width: 100%; height: 100%; object-fit: contain; user-select: none; -webkit-user-drag: none; }
  .flip {
    position: absolute;
    top: 50%;
    transform: translateY(-50%);
    width: 42px;
    height: 42px;
    background: rgb(0 0 0 / 0.5);
    color: #fff;
    font-size: 26px;
    z-index: 3;
  }
  .flip:disabled { opacity: 0; pointer-events: none; }
  .prev { left: 10px; }
  .next { right: 10px; }
  footer {
    display: flex;
    align-items: center;
    gap: 14px;
    padding: 10px 16px 14px;
    flex-shrink: 0;
  }
  .about { flex: 1; min-width: 0; }
  .detail.whole { max-height: 4.5em; overflow-y: auto; }
  .hint { margin: 3px 0 0; color: var(--fg-dim); font-size: 11px; }
  .pickbtn {
    flex-shrink: 0;
    height: 36px;
    padding: 0 16px;
    border-radius: 8px;
    border: 0;
    background: var(--fg);
    color: var(--bg-dark);
    font-size: 13px;
    font-weight: 700;
    cursor: pointer;
  }
  .pickbtn.on { background: var(--pick); }

  /* the answer */
  .sendbar {
    display: flex;
    gap: 10px;
    align-items: center;
    padding: 10px 16px;
    border-top: 1px solid var(--bg-light);
    background: var(--bg-medium);
    flex-shrink: 0;
  }
  .sendbar input {
    flex: 1;
    min-width: 0;
    height: 34px;
    box-sizing: border-box;
    padding: 0 10px;
    border-radius: 6px;
    border: 1px solid var(--bg-light);
    background: var(--bg-dark);
    color: var(--fg);
    font-size: 13px;
  }
  .sendbar input:focus { outline: none; border-color: var(--pick); }
  .sendbtn {
    flex-shrink: 1;
    min-width: 0;
    max-width: 45%;
    height: 34px;
    padding: 0 16px;
    border-radius: 6px;
    border: 0;
    background: var(--pick);
    color: var(--bg-dark);
    font-size: 13px;
    font-weight: 700;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    cursor: pointer;
  }
  .sendbtn:disabled { background: var(--bg-light); color: var(--fg-dim); cursor: default; }

  /* takes */
  .vstage {
    position: relative;
    flex-shrink: 0;
    width: 100%;
    max-width: 960px;
    max-height: 50vh;
    aspect-ratio: 16 / 9;
    margin: 0 auto;
    padding: 0;
    border: 0;
    background: #000;
    cursor: pointer;
  }
  .slot { position: absolute; inset: 0; }
  .slot :global(.pic) { width: 100%; height: 100%; object-fit: contain; background: #000; display: block; }
  .vlabel {
    position: absolute;
    top: 8px;
    left: 8px;
    z-index: 10;
    padding: 3px 10px;
    border-radius: 999px;
    background: rgb(0 0 0 / 0.6);
    color: #fff;
    font-size: 12px;
    font-weight: 600;
    pointer-events: none;
  }
  .takes {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
    width: 100%;
    max-width: 720px;
    margin: 0 auto;
    box-sizing: border-box;
  }
  .take {
    display: flex;
    align-items: stretch;
    border-radius: 12px;
    border: 1px solid var(--bg-light);
    background: var(--bg-medium);
  }
  .take.heard { border-color: var(--pick); background: color-mix(in srgb, var(--pick) 14%, var(--bg-medium)); }
  .take.rec { border-color: color-mix(in srgb, var(--agent) 70%, transparent); }
  .listen {
    flex: 1;
    min-width: 0;
    display: flex;
    gap: 12px;
    align-items: flex-start;
    padding: 10px 12px;
    border: 0;
    background: none;
    color: var(--fg);
    text-align: left;
    cursor: pointer;
  }
  .letter {
    display: grid;
    place-items: center;
    width: 34px;
    height: 34px;
    flex-shrink: 0;
    border-radius: 50%;
    background: var(--bg-light);
    font-weight: 700;
  }
  .heard .letter { background: var(--pick); color: var(--bg-dark); }
  .tbody { min-width: 0; display: flex; flex-direction: column; gap: 3px; }
  .tlabel { display: flex; flex-wrap: wrap; gap: 4px 8px; align-items: center; font-size: 13.5px; font-weight: 600; }
  .meta { color: var(--fg-dim); font-size: 11px; }
  .bar { border-top: 1px solid var(--bg-light); max-width: 720px; width: 100%; margin: 0 auto; box-sizing: border-box; }
  .play {
    width: 44px;
    height: 44px;
    flex-shrink: 0;
    border-radius: 50%;
    border: 0;
    background: var(--fg);
    color: var(--bg-dark);
    font-size: 14px;
    cursor: pointer;
  }
  .play:disabled { opacity: 0.4; cursor: default; }
  .track { flex: 1; min-width: 0; }
  .now { display: flex; justify-content: space-between; gap: 8px; color: var(--fg-dim); font-size: 12px; }
  .now span:first-child { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .time { font-variant-numeric: tabular-nums; flex-shrink: 0; }
  .track input { width: 100%; margin: 4px 0 0; accent-color: var(--fg); }
  .track input:disabled { opacity: 0.4; }
</style>
