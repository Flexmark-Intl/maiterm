<script module lang="ts">
  /** Per-tab attachment lists, surviving keyed remounts on tab switch. */
  const attachmentsByTab = new Map<string, { path: string; name: string; thumb?: string }[]>();

  /**
   * Attach files to a tab's composer from outside it (Files: a drag onto the dock, "Ask
   * about this…"). The list is the module's, so a dock that isn't mounted yet shows them when
   * it is; a mounted one is told to re-read it. Never sends: the human writes the prompt.
   */
  export function attachToComposer(tabId: string, paths: string[]): void {
    const current = attachmentsByTab.get(tabId) ?? [];
    const existing = new Set(current.map((a) => a.path));
    const next = [...current, ...paths.filter((p) => !existing.has(p)).map((p) => ({ path: p, name: p.split(/[\\/]/).pop() || p }))];
    if (next.length) attachmentsByTab.set(tabId, next);
    window.dispatchEvent(new CustomEvent('composer-attachments-changed', { detail: { tabId } }));
  }
</script>

<script lang="ts">
  import { tick, onMount, onDestroy } from 'svelte';
  import { getCurrentWebview } from '@tauri-apps/api/webview';
  import { dropPointToCss } from '$lib/utils/dropPoint';
  import type { UnlistenFn } from '@tauri-apps/api/event';
  import { workspacesStore } from '$lib/stores/workspaces.svelte';
  import { terminalsStore } from '$lib/stores/terminals.svelte';
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { overlordStore } from '$lib/stores/overlord.svelte';
  import { toastStore } from '$lib/stores/toasts.svelte';
  import { fireRefusal } from '$lib/overlord/format';
  import ContextMenu from '$lib/components/ContextMenu.svelte';
  import { writeTerminal, terminalBracketedPaste, getPtyInfo } from '$lib/tauri/commands';
  import { uploadWithProgress, AGENT_UPLOAD_DIR } from '$lib/utils/scpUpload';
  import { bracketedPasteSubmit } from '$lib/utils/agentPrompt';
  import { fromPaths, mergeAttachments, pasteCarriesFiles, readPaste, type ComposerAttachment } from '$lib/composer/attachments';
  import AttachmentChips from '$lib/components/composer/AttachmentChips.svelte';
  import { isModKey, modLabel } from '$lib/utils/platform';
  import { error as logError } from '@tauri-apps/plugin-log';
  import Tooltip from '$lib/components/Tooltip.svelte';
  import IconButton from '$lib/components/ui/IconButton.svelte';

  interface Props {
    tabId: string;
    draft: string | null;
  }

  let { tabId, draft }: Props = $props();

  // Initial value only — the component is keyed per tab, so a tab switch remounts
  // it with that tab's persisted draft; live edits flow through `value`.
  // svelte-ignore state_referenced_locally
  let value = $state(draft ?? '');
  let textareaEl = $state<HTMLTextAreaElement | null>(null);
  let open = $derived(workspacesStore.isComposerOpen(tabId));

  // ── Overlord: fire a rule by hand ──────────────────────────────────────────
  // Every defined rule with a sequence, in scope for this tab, offered at the bottom of
  // the tab itself so a routine can be run without going to the deck. Present only when
  // Overlord is on and there is something to run; `rulesForTab` is empty for a tab that
  // has never hosted an agent, so a plain shell never gets a button that types into bash.
  const overlordRules = $derived(preferencesStore.overlordEnabled ? overlordStore.rulesForTab(tabId) : []);
  let ruleMenu = $state<{ x: number; y: number; anchor: HTMLElement } | null>(null);

  /** Toggles; the menu ignores a mousedown on its anchor so a second press lands here. */
  function openRuleMenu(e: MouseEvent) {
    if (ruleMenu) { ruleMenu = null; return; }
    const anchor = e.currentTarget as HTMLElement;
    const r = anchor.getBoundingClientRect();
    // Anchored to the button's top edge: the menu opens upward when it won't fit below,
    // which at the bottom of a tab is always.
    ruleMenu = { x: r.left, y: r.top - 4, anchor };
  }

  const ruleItems = $derived(overlordRules.map((rule) => ({
    label: rule.name,
    shortcut: rule.enabled ? undefined : 'off',
    action: () => void fireRule(rule.id, rule.name),
  })));

  async function fireRule(ruleId: string, name: string) {
    const r = await overlordStore.fireRule(tabId, ruleId);
    if (r.started) toastStore.addToast(name, 'Running on this tab — it types once the agent is idle.', 'success');
    else toastStore.addToast(`Couldn't run “${name}”`, fireRefusal(r.reason, 'that rule'), 'error');
  }

  // Attachments survive tab switches (keyed remounts) via this module-level map,
  // but are not persisted to disk — pasted screenshots live in temp files anyway.
  // Initial read only, same keyed-remount pattern as `draft` above.
  // svelte-ignore state_referenced_locally
  let attachments = $state<ComposerAttachment[]>(attachmentsByTab.get(tabId) ?? []);
  let isDragOver = $state(false);

  function setAttachments(next: ComposerAttachment[]) {
    attachments = next;
    if (next.length) attachmentsByTab.set(tabId, next);
    else attachmentsByTab.delete(tabId);
  }

  function addAttachments(items: ComposerAttachment[]) {
    setAttachments(mergeAttachments(attachments, items));
  }

  function removeAttachment(index: number) {
    setAttachments(attachments.filter((_, i) => i !== index));
    textareaEl?.focus();
  }

  let draftTimer: ReturnType<typeof setTimeout> | undefined;
  let draftDirty = false;

  function persistDraft() {
    clearTimeout(draftTimer);
    draftTimer = undefined;
    if (!draftDirty) return;
    draftDirty = false;
    workspacesStore.setComposerDraft(tabId, value || null);
  }

  function onInput() {
    draftDirty = true;
    clearTimeout(draftTimer);
    draftTimer = setTimeout(persistDraft, 500);
    autogrow();
  }

  // Resting 1-line dock height in px, kept constant in flex flow while open so
  // extra lines and attachment chips float upward over the terminal without
  // resizing TerminalPane or sending SIGWINCH to the running TUI:
  // border-top (1) + dock vertical padding (20) + max(30, ceil(fontSize * 1.4) + input padding/border (14)).
  const singleLineInputPx = $derived(Math.max(30, Math.ceil(preferencesStore.fontSize * 1.4) + 14));
  const baseHeightPx = $derived(21 + singleLineInputPx);

  let isExpanded = $state(false);
  let dockEl = $state<HTMLDivElement | null>(null);
  let maxDockHeightPx = $state<number | null>(null);

  function updateExpanded() {
    isExpanded = open && !!dockEl && dockEl.offsetHeight > baseHeightPx + 1;
  }

  function autogrow() {
    if (!textareaEl) return;
    textareaEl.style.height = 'auto';
    // `box-sizing: border-box` excludes borders from `scrollHeight`; add 2px for top+bottom border.
    const needed = Math.max(singleLineInputPx, textareaEl.scrollHeight + 2);
    textareaEl.style.height = `${needed}px`;
    updateExpanded();
  }

  function toggle() {
    workspacesStore.toggleComposer(tabId);
  }

  let shellEl = $state<HTMLDivElement | null>(null);

  // Explicit height animation: WebKit doesn't collapse a 0fr grid row below its
  // content min-content, and a transition:slide outro left orphaned DOM — so the
  // shell stays mounted and we animate its measured height by hand. While open
  // the shell stays fixed at `var(--composer-base)` with `overflow: visible` so
  // `.composer-dock` floats any extra lines upward over the terminal without
  // changing `.terminal-area`'s height.
  //
  // Deliberately rAF-free: WKWebView pauses requestAnimationFrame in occluded
  // windows, so any rAF-dependent step would leave the dock in a wrong visual
  // state if toggled while the window is in the background. Synchronous reflow
  // (offsetHeight) commits start values instead; only the cosmetic release back
  // to CSS sizing/overflow uses transitionend with a timed fallback.
  let animSeq = 0;
  let releaseTimer: ReturnType<typeof setTimeout> | undefined;
  let releaseCleanup: (() => void) | undefined;
  function clearRelease() {
    clearTimeout(releaseTimer);
    releaseTimer = undefined;
    releaseCleanup?.();
    releaseCleanup = undefined;
  }
  function setShellHeight(isOpen: boolean, animate: boolean) {
    const el = shellEl;
    if (!el) return;
    const seq = ++animSeq;
    clearRelease();
    const targetPx = `${baseHeightPx}px`;
    if (!animate) {
      el.style.transitionProperty = 'none';
      el.style.overflow = isOpen ? '' : 'hidden';
      el.style.height = isOpen ? 'var(--composer-base)' : '0px';
      void el.offsetHeight; // flush so the height change doesn't animate
      el.style.transitionProperty = '';
      updateExpanded();
      return;
    }
    if (isOpen) {
      // Inline height is 0px (or mid-close px) — clip during the slide-in, then
      // hand height back to `var(--composer-base)` and release overflow so extra
      // growth floats upward over the terminal.
      el.style.overflow = 'hidden';
      el.style.height = targetPx;
      const release = (e?: TransitionEvent) => {
        if (e && (e.target !== el || e.propertyName !== 'height')) return;
        clearRelease();
        if (seq === animSeq) {
          el.style.height = 'var(--composer-base)';
          el.style.overflow = '';
          updateExpanded();
        }
      };
      releaseTimer = setTimeout(() => release(), 250);
      el.addEventListener('transitionend', release);
      releaseCleanup = () => el.removeEventListener('transitionend', release);
    } else {
      // Collapse from the resting slot height back to 0px; clip any upward float
      // so the dock slides smoothly away instead of lingering above the terminal.
      isExpanded = false;
      el.style.transitionProperty = 'none';
      el.style.overflow = 'hidden';
      el.style.height = targetPx;
      void el.offsetHeight; // commit the explicit start height without animating
      el.style.transitionProperty = '';
      el.style.height = '0px';
    }
  }

  // Height + focus handoff on open/close transitions (button or Cmd+Shift+C
  // alike). The initial run snaps without animation so a tab switch (keyed
  // remount) doesn't replay the slide or steal focus from the terminal.
  let prevOpen: boolean | undefined;
  $effect(() => {
    const isOpen = open;
    if (prevOpen === undefined) {
      setShellHeight(isOpen, false);
    } else if (isOpen !== prevOpen) {
      setShellHeight(isOpen, true);
      if (isOpen) {
        terminalsStore.get(tabId)?.terminal?.blur();
        textareaEl?.focus();
        autogrow();
      } else {
        terminalsStore.get(tabId)?.terminal?.focus();
      }
    }
    prevOpen = isOpen;
  });

  function focusTerminal() {
    terminalsStore.get(tabId)?.terminal?.focus();
  }

  function insertAtCursor(text: string) {
    const el = textareaEl;
    if (!el) {
      value += text;
      return;
    }
    el.setRangeText(text, el.selectionStart, el.selectionEnd, 'end');
    value = el.value;
    onInput();
  }

  /** Native-pasteboard paste, mirroring the terminal's paste priorities:
      Finder file copies → attachment chips; screenshot image data → temp PNG +
      chip with preview; otherwise plain text into the textarea. */
  async function pasteIntoComposer() {
    try {
      const r = await readPaste();
      if (r?.kind === 'attachments') addAttachments(r.items);
      else if (r?.kind === 'text') insertAtCursor(r.text);
    } catch (e) {
      logError(`Composer paste failed: ${e}`);
    }
  }

  function onPaste(e: ClipboardEvent) {
    // Cmd+V is intercepted in onKeydown; this catches menu/context pastes.
    if (pasteCarriesFiles(e)) {
      e.preventDefault();
      void pasteIntoComposer();
    }
  }

  let sending = $state(false);

  /** Resolve attachment paths into the text to send. Local sessions reference
      the files directly; SSH sessions SCP-upload first and reference the
      remote copies — same routing the terminal's drop handler uses. */
  async function resolveAttachmentPaths(ptyId: string): Promise<string | null> {
    if (attachments.length === 0) return '';
    const info = await getPtyInfo(ptyId).catch(() => null);
    const sshCommand = info?.foreground_command;
    if (sshCommand) {
      const localPaths = attachments.map(a => a.path);
      const outcome = await uploadWithProgress(sshCommand, localPaths, AGENT_UPLOAD_DIR, { titlePrefix: 'Attachment' });
      if (outcome.status !== 'done') {
        if (outcome.status === 'error') {
          toastStore.addToast('Attachment Upload Failed', outcome.error ?? 'Upload failed', 'error');
        }
        return null; // abort send, keep draft + chips
      }
      return attachments.map(a => `${AGENT_UPLOAD_DIR}/${a.name}`).join(' ');
    }
    // Send raw, unescaped paths. Composer attachments are file references for
    // the foreground agent (Claude Code et al.), which wants the literal path —
    // matching the terminal's own local-Claude drop convention. We deliberately
    // don't shell-escape: escaping only ever helped a plain shell consume the
    // path as a command argument, but it broke file detection in a Claude
    // session maiTerm hadn't recognized as Claude (no hooks → backslashes Claude
    // won't un-escape, so a path with spaces never resolves). Raw is correct for
    // the agent case and a no-op for screenshot temp paths (no special chars).
    return attachments.map(a => a.path).join(' ');
  }

  async function send() {
    if (sending) return;
    const text = value.replace(/\s+$/, '');
    if (!text && attachments.length === 0) return;
    const instance = terminalsStore.get(tabId);
    if (!instance) {
      // Suspended tab / PTY not up yet — keep the draft, tell the user instead
      // of silently doing nothing.
      toastStore.addToast('Composer', 'No live terminal in this tab — resume it first', 'info');
      return;
    }
    sending = true;
    try {
      const attachmentCount = attachments.length;
      const pathsPart = await resolveAttachmentPaths(instance.ptyId);
      if (pathsPart === null) return; // upload failed — nothing was sent
      // Attachment paths go on their own line for multi-line prompts, after a
      // space for one-liners.
      const full = [text, pathsPart].filter(Boolean).join(text.includes('\n') ? '\n' : ' ');
      // When the foreground app has bracketed paste on (Claude Code, modern
      // readline), wrap the text so embedded newlines stay literal and the
      // trailing CR is one submit. Otherwise (e.g. macOS bash 3.2) the markers
      // would arrive as garbage input — send raw with CR line breaks instead,
      // which executes line-by-line, the natural semantics for such shells.
      const bracketed = await terminalBracketedPaste(instance.ptyId).catch(() => false);
      if (bracketed) {
        // Submit via bracketed paste with a settle-delayed CR sent as its own
        // keystroke — see bracketedPasteSubmit for why a CR packed into the same
        // write gets swallowed when Claude collapses the paste into a chip.
        await bracketedPasteSubmit(instance.ptyId, full, attachmentCount);
      } else {
        // Old shells (macOS bash 3.2): the markers would arrive as garbage; send
        // raw with CR line breaks, which executes line-by-line — the natural
        // semantics there.
        const enc = (s: string) => Array.from(new TextEncoder().encode(s));
        await writeTerminal(instance.ptyId, enc(`${full.replace(/\n/g, '\r')}\r`));
      }
      value = '';
      setAttachments([]);
      draftDirty = true;
      persistDraft();
      await tick();
      autogrow();
      textareaEl?.focus();
    } catch (e) {
      logError(`Composer send failed: ${e}`);
    } finally {
      sending = false;
    }
  }

  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Enter' && isModKey(e)) {
      e.preventDefault();
      send();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      focusTerminal();
    } else if (isModKey(e) && !e.shiftKey && e.key.toLowerCase() === 'v') {
      // Native-pasteboard paste: WKWebView's clipboardData misses Finder file
      // copies and screenshots, so route through the same NSPasteboard checks
      // the terminal paste uses.
      e.preventDefault();
      void pasteIntoComposer();
    }
  }

  // Re-measure height on mount with a restored draft, font changes, or attachment changes.
  $effect(() => {
    void preferencesStore.fontSize;
    void preferencesStore.fontFamily;
    void attachments.length;
    if (open && textareaEl) autogrow();
  });

  // Drop files onto the open dock → attachment chips. Same window-scoped Tauri
  // event the terminal uses (HTML5 drop is disabled under Tauri's dragDrop
  // interception). Both ComposerDock and TerminalPane hit-test with
  // `document.elementFromPoint(...)?.closest('[data-composer-tab]')` so their
  // drop zones are exact complements even when occluded, clipped, or animating.
  let unlistenDragDrop: UnlistenFn | undefined;
  let dockResizeObserver: ResizeObserver | undefined;
  let lastDockWidth = 0;
  let destroyed = false;
  function hitsDock(pos: { x: number; y: number }): boolean {
    if (!dockEl?.isConnected) return false;
    const p = dropPointToCss(pos);
    return document.elementFromPoint(p.x, p.y)?.closest('[data-composer-tab]') === dockEl;
  }
  function onAttachedElsewhere(e: Event) {
    if ((e as CustomEvent<{ tabId: string }>).detail?.tabId !== tabId) return;
    attachments = attachmentsByTab.get(tabId) ?? [];
  }
  onMount(() => {
    window.addEventListener('composer-attachments-changed', onAttachedElsewhere);
    const columnEl = shellEl?.parentElement ?? null;
    const syncColumnCap = () => {
      const h = columnEl?.clientHeight ?? 0;
      maxDockHeightPx = h > 0 ? h : null;
    };
    syncColumnCap();
    if (dockEl || columnEl) {
      lastDockWidth = dockEl?.clientWidth ?? 0;
      dockResizeObserver = new ResizeObserver(() => {
        syncColumnCap();
        if (dockEl) {
          const w = dockEl.clientWidth;
          if (w !== lastDockWidth) {
            lastDockWidth = w;
            if (open && textareaEl) autogrow();
          }
        }
        updateExpanded();
      });
      if (dockEl) dockResizeObserver.observe(dockEl);
      if (columnEl) dockResizeObserver.observe(columnEl);
    }
    void (async () => {
      const unlisten = await getCurrentWebview().onDragDropEvent((event) => {
        const { type } = event.payload;
        if (!open || !dockEl?.isConnected) { isDragOver = false; return; }
        if (type === 'over') {
          isDragOver = hitsDock(event.payload.position);
        } else if (type === 'drop') {
          isDragOver = false;
          if (!hitsDock(event.payload.position)) return;
          const { paths } = event.payload;
          addAttachments(fromPaths(paths));
          textareaEl?.focus();
        } else {
          isDragOver = false;
        }
      });
      if (destroyed) unlisten();
      else unlistenDragDrop = unlisten;
    })();
  });

  onDestroy(() => {
    destroyed = true;
    clearRelease();
    persistDraft();
    dockResizeObserver?.disconnect();
    unlistenDragDrop?.();
    window.removeEventListener('composer-attachments-changed', onAttachedElsewhere);
  });
</script>

<!-- Always mounted; see setShellHeight for why the open/close animation is
     hand-rolled. While open the shell reserves only the 1-line base height in
     flex flow and `.composer-dock` floats extra growth upward over the terminal.
     inert blocks focus/input while collapsed. `data-composer-tab` marks the open
     dock as a drop target for Files drags and excludes Finder drops from the
     terminal underneath. -->
<div
  class="composer-shell"
  class:open
  inert={!open}
  bind:this={shellEl}
  style:--composer-base="{baseHeightPx}px"
  style:--composer-input-base="{singleLineInputPx}px"
  style:--composer-max-h={maxDockHeightPx ? `${maxDockHeightPx}px` : undefined}
>
  <div
    class="composer-dock"
    class:expanded={isExpanded}
    class:drag-over={isDragOver}
    bind:this={dockEl}
    data-composer-tab={open ? tabId : undefined}
  >
    <AttachmentChips {attachments} onremove={removeAttachment} />
    <div class="composer-row">
      <!-- Everything that is not Send sits left of the input, so the right-hand button is
           only ever the one that sends. Collapse is outermost. -->
      <div class="composer-actions">
        <IconButton tooltip="Collapse composer ({modLabel}+Shift+C)" size={26} onclick={toggle} aria-label="Collapse composer">
          <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round">
            <path d="M4 6.5 8 10.5 12 6.5"/>
          </svg>
        </IconButton>
        {#if overlordRules.length > 0}
          <IconButton tooltip="Run an Overlord rule on this tab" size={26} onclick={openRuleMenu} active={!!ruleMenu} aria-label="Run an Overlord rule" aria-haspopup="menu">
            {@render bolt()}
          </IconButton>
        {/if}
      </div>
      <textarea
        bind:this={textareaEl}
        bind:value
        class="composer-input"
        style:font-family={preferencesStore.fontFamily}
        style:font-size="{preferencesStore.fontSize}px"
        rows="1"
        placeholder="Compose… ({modLabel}+Enter to send, Esc for terminal)"
        spellcheck="false"
        oninput={onInput}
        onkeydown={onKeydown}
        onpaste={onPaste}
      ></textarea>
      <div class="composer-actions">
        <IconButton tooltip="Send ({modLabel}+Enter)" size={26} onclick={send} disabled={sending} aria-label="Send">
          <svg width="14" height="14" viewBox="0 0 16 16" fill="currentColor">
            <path d="M1.7 8 1 2.4c-.1-.6.5-1 1-.8l12.6 5.7c.5.2.5 1 0 1.2L2 14.4c-.5.2-1.1-.2-1-.8L1.7 8Zm0 0h6.6"
              fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" stroke-linecap="round"/>
          </svg>
        </IconButton>
      </div>
    </div>
  </div>
</div>
{#snippet bolt()}
  <svg width="14" height="14" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
    <path d="M9.2 1.2 3.4 9h4l-1.2 5.8L12.6 7h-4z"/>
  </svg>
{/snippet}

{#if ruleMenu}
  <ContextMenu items={ruleItems} x={ruleMenu.x} y={ruleMenu.y} anchor={ruleMenu.anchor} onclose={() => (ruleMenu = null)} />
{/if}

{#if !open}
  <div class="composer-handle-pos">
    {#if overlordRules.length > 0}
      <Tooltip text="Run an Overlord rule on this tab">
        <button class="composer-handle" class:on={!!ruleMenu} onclick={openRuleMenu} aria-label="Run an Overlord rule" aria-haspopup="menu">
          {@render bolt()}
        </button>
      </Tooltip>
    {/if}
    <Tooltip text="Open composer ({modLabel}+Shift+C)">
      <button class="composer-handle" onclick={toggle} aria-label="Open composer">
        <svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round">
          <rect x="1.5" y="3.5" width="13" height="9" rx="1.5"/>
          <path d="M4.5 9.5h7"/>
        </svg>
      </button>
    </Tooltip>
  </div>
{/if}

<style>
  .composer-shell {
    position: relative;
    flex: none;
    height: 0;
    overflow: hidden;
    transition: height 160ms ease;
  }

  .composer-shell.open {
    height: var(--composer-base, 54px);
    overflow: visible;
  }

  .composer-dock {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    /* Above in-pane terminal overlays (scrollbar 5, resume 5, WaitingCorner 6,
       drop/search 10), below ServiceConsole (39/40) and menus/modals (1000). */
    z-index: 11;
    min-height: var(--composer-base, 54px);
    max-height: var(--composer-max-h, 75vh);
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px 12px;
    background: var(--bg-medium);
    border-top: 1px solid var(--bg-light);
    transition: box-shadow 140ms ease, border-top-color 140ms ease;
  }

  .composer-dock.expanded {
    border-top-color: color-mix(in srgb, var(--accent) 30%, var(--bg-light));
    box-shadow: 0 -8px 24px rgba(0, 0, 0, 0.35);
  }

  .composer-dock.drag-over {
    background: var(--bg-light);
    box-shadow: inset 0 0 0 1px var(--accent);
  }

  .composer-dock.expanded.drag-over {
    box-shadow: inset 0 0 0 1px var(--accent), 0 -8px 24px rgba(0, 0, 0, 0.35);
  }

  .composer-row {
    display: flex;
    align-items: flex-end;
    gap: 8px;
    flex-shrink: 0;
  }

  .composer-input {
    flex: 1;
    resize: none;
    overflow-y: auto;
    min-height: var(--composer-input-base, 30px);
    max-height: min(35vh, max(var(--composer-input-base, 30px), calc(var(--composer-max-h, 75vh) - 21px)));
    padding: 6px 8px;
    background: var(--bg-dark);
    color: var(--fg);
    border: 1px solid var(--bg-light);
    border-radius: 6px;
    line-height: 1.4;
    outline: none;
  }

  .composer-input:focus {
    border-color: var(--accent);
  }

  .composer-input::placeholder {
    color: var(--fg-dim);
  }

  .composer-actions {
    display: flex;
    align-items: center;
    gap: 4px;
    /* Keep the row vertically centered on the input's single-line height,
       pinned to the bottom as the textarea grows. */
    margin-bottom: 3px;
  }

  .composer-handle-pos {
    position: absolute;
    right: 14px;
    bottom: 8px;
    z-index: 5;
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .composer-handle {
    display: flex;
    align-items: center;
    justify-content: center;
    width: 26px;
    height: 26px;
    padding: 0;
    color: var(--fg-dim);
    background: var(--bg-medium);
    border: 1px solid var(--bg-light);
    border-radius: 6px;
    opacity: 0.45;
    transition: opacity 0.15s, color 0.15s, background 0.15s;
  }

  .composer-handle:hover,
  .composer-handle.on {
    opacity: 1;
    color: var(--fg);
    background: var(--bg-light);
  }
</style>
