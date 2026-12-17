<script lang="ts">
  /**
   * Move project (docs/relocate.md): move a project folder — or point maiTerm at one that was
   * moved outside it — and carry every tab, service and agent session along. Shows exactly what
   * will change and which running tabs will restart before anything happens.
   */
  import { error as logError } from '@tauri-apps/plugin-log';
  import * as commands from '$lib/tauri/commands';
  import type { RelocateOutcome, RelocatePreview } from '$lib/tauri/types';
  import { relocateStore, liveTabsUnder } from '$lib/stores/relocate.svelte';
  import { clearFallback } from '$lib/stores/relocateFallback';
  import { workspacesStore, navigateToTab } from '$lib/stores/workspaces.svelte';
  import { terminalsStore } from '$lib/stores/terminals.svelte';
  import { dispatch } from '$lib/stores/notificationDispatch';
  import { closeAllTabsLabel, formatMissingAffected, resolveMissingTabs, type MissingTabInfo } from '$lib/relocate/missingTabs';
  import Button from '$lib/components/ui/Button.svelte';
  import IconButton from '$lib/components/ui/IconButton.svelte';
  import Tooltip from '$lib/components/Tooltip.svelte';

  const req = $derived(relocateStore.request);
  const repoint = $derived(req?.mode === 'repoint');
  const affectedTabs = $derived(repoint && req?.missing ? resolveMissingTabs(req.missing.tab_ids, workspacesStore.workspaces) : []);
  const affectedSummary = $derived(
    req?.missing ? formatMissingAffected(affectedTabs.length, req.missing.service_ids.length) : null,
  );

  let target = $state('');
  let preview = $state<RelocatePreview | null>(null);
  let previewError = $state<string | null>(null);
  let restarts = $state<{ name: string; working: boolean }[]>([]);
  let running = $state(false);
  let closing = $state(false);
  let outcome = $state<RelocateOutcome | null>(null);
  let runError = $state<string | null>(null);
  let input = $state<HTMLInputElement | null>(null);
  let backdropEl = $state<HTMLDivElement | null>(null);
  let dialogEl = $state<HTMLDivElement | null>(null);

  const busy = $derived(running || closing);

  // A fresh request resets the dialog.
  let seenFor: object | null = null;
  $effect(() => {
    if (!req || req === seenFor) return;
    seenFor = req;
    target = req.suggested ?? (req.mode === 'move' ? req.old : '');
    preview = null;
    previewError = null;
    outcome = null;
    runError = null;
    running = false;
    closing = false;
    restarts = [];
    // Explicit focus: Svelte's autofocus doesn't move focus off a keyboard opener (CLAUDE.md).
    requestAnimationFrame(() => {
      input?.focus();
      if (req.mode === 'move') input?.select();
    });
  });

  // Preview whenever the target settles (or affected tabs change after closing one).
  let previewSeq = 0;
  $effect(() => {
    const r = req;
    const t = target.trim();
    void affectedTabs.length;
    if (!r || !t || outcome) return;
    // Moving: the field starts as the folder itself, to be edited — not an error yet.
    if (r.mode === 'move' && t.replace(/\/+$/, '') === r.old.replace(/\/+$/, '')) { preview = null; previewError = null; return; }
    const seq = ++previewSeq;
    const timer = setTimeout(async () => {
      try {
        const p = await commands.previewRelocation(r.old, t, r.mode === 'move');
        if (seq === previewSeq) { preview = p; previewError = null; }
        const live = await liveTabsUnder([r.old], p.fold, r.mode === 'repoint' ? [p.new] : []);
        if (seq === previewSeq) restarts = live.map((x) => ({ name: x.tab.name || 'Terminal', working: x.working }));
      } catch (e) {
        if (seq === previewSeq) { preview = null; previewError = String(e); }
      }
    }, 250);
    return () => clearTimeout(timer);
  });

  async function browse() {
    if (!req) return;
    const start = repoint ? (req.old.split('/').slice(0, -1).join('/') || null) : (target || req.old);
    const picked = await commands.pickFolder(start);
    if (!picked) return;
    // Moving: the picked folder is where it goes INTO, keeping its name.
    target = repoint ? picked : `${picked.replace(/\/+$/, '')}/${req.old.split('/').filter(Boolean).pop()}`;
  }

  async function run() {
    const activeReq = req;
    if (!activeReq || !preview || busy) return;
    const isRepoint = activeReq.mode === 'repoint';
    const dest = preview.new;
    // Move focus off the about-to-be-disabled input onto the dialog container.
    dialogEl?.focus();
    running = true;
    runError = null;
    relocateStore.markRan();
    try {
      const res = await commands.relocateProject(activeReq.old, target.trim(), activeReq.mode === 'move');
      if (relocateStore.request === activeReq) outcome = res;
      const n = res.state.tabs.length;
      dispatch(
        isRepoint ? 'Project located' : 'Project moved',
        `${n} tab${n === 1 ? '' : 's'} now in ${dest}`,
        res.agents.warnings.length ? 'error' : 'success',
      );
      if (isRepoint) await relocateStore.scan();
    } catch (e) {
      logError(`relocate: ${e}`);
      if (relocateStore.request === activeReq) runError = String(e);
    } finally {
      if (relocateStore.request === activeReq || relocateStore.request === null) running = false;
    }
  }

  async function showTab(t: MissingTabInfo) {
    if (busy || t.archived) return;
    // Dismiss before navigating so mounting a suspended tab in the missing folder doesn't
    // immediately re-open this prompt over the tab the human just asked to inspect.
    relocateStore.close();
    try {
      const ws = workspacesStore.workspaces.find((w) => w.id === t.workspaceId);
      if (ws?.suspended) {
        await workspacesStore.resumeWorkspace(t.workspaceId);
      }
      await navigateToTab(t.tabId);
      if (t.paneId) {
        const liveWs = workspacesStore.workspaces.find((w) => w.id === t.workspaceId);
        if (liveWs && liveWs.active_pane_id !== t.paneId) {
          await workspacesStore.setActivePane(t.workspaceId, t.paneId);
        }
      }
      // Refocus explicitly: unmounting the modal drops focus to document.body, and an
      // already-visible tab doesn't transition `visible` false -> true to refocus itself.
      terminalsStore.focusTerminal(t.tabId);
    } catch (e) {
      logError(`relocate: show tab failed: ${e}`);
    }
  }

  function tabStillExists(id: string): boolean {
    for (const ws of workspacesStore.workspaces) {
      for (const pane of ws.panes) {
        if (pane.tabs.some((t) => t.id === id)) return true;
      }
      if ((ws.archived_tabs ?? []).some((t) => t.id === id)) return true;
    }
    return false;
  }

  async function closeTabs(tabIds: string[]) {
    const activeReq = req;
    if (!activeReq || busy || tabIds.length === 0 || terminalsStore.shuttingDown) return;
    // Keep focus on the dialog container before disabling/removing tab rows so Escape
    // and Enter keep working inside this modal without intercepting other modals.
    dialogEl?.focus();
    closing = true;
    runError = null;
    try {
      // Sequential: each close mutates and persists the window's pane tree, and re-locating
      // per iteration handles pane collapse when an earlier close removes a split's last tab.
      for (const id of tabIds) {
        if (terminalsStore.shuttingDown || relocateStore.request !== activeReq) break;
        let handled = false;
        for (const ws of workspacesStore.workspaces) {
          for (const pane of ws.panes) {
            if (pane.tabs.some((t) => t.id === id)) {
              await workspacesStore.closeTabOrPane(ws.id, pane.id, id);
              handled = true;
              break;
            }
          }
          if (handled) break;
          if ((ws.archived_tabs ?? []).some((t) => t.id === id)) {
            await workspacesStore.deleteArchivedTab(ws.id, id);
            handled = true;
            break;
          }
        }
        // Only drop fallback tracking if the tab was actually removed (e.g. a shutdown
        // refusal leaves the tab live and still needing its wanted folder).
        if (!tabStillExists(id)) clearFallback(id);
      }
    } catch (e) {
      logError(`relocate: close tab failed: ${e}`);
      if (relocateStore.request === activeReq) runError = String(e);
    } finally {
      if (relocateStore.request === activeReq) {
        await relocateStore.refreshRequest();
      }
      if (relocateStore.request === activeReq || relocateStore.request === null) {
        closing = false;
      }
      if (relocateStore.request === activeReq) {
        const active = document.activeElement;
        if (!active || active === document.body || active === document.documentElement) {
          dialogEl?.focus();
        }
      }
    }
  }

  function close() {
    if (busy) return;
    relocateStore.close();
  }

  function overlayZ(el: HTMLElement): number {
    let best = 0;
    let cur: HTMLElement | null = el;
    while (cur && cur !== document.body && cur !== document.documentElement) {
      const z = Number.parseInt(getComputedStyle(cur).zIndex, 10);
      if (!Number.isNaN(z)) best = z;
      cur = cur.parentElement;
    }
    return best;
  }

  /** True when no other visible `aria-modal="true"` dialog is stacked above this backdrop. */
  function isTopmostModal(backdrop: HTMLElement): boolean {
    const myZ = overlayZ(backdrop);
    for (const other of document.querySelectorAll<HTMLElement>('[aria-modal="true"]')) {
      if (backdrop.contains(other) || !other.isConnected) continue;
      if (getComputedStyle(other).display === 'none') continue;
      const otherZ = overlayZ(other);
      if (otherZ > myZ) return false;
      if (otherZ === myZ && (backdrop.compareDocumentPosition(other) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0) {
        return false;
      }
    }
    return true;
  }

  function onkeydown(e: KeyboardEvent) {
    if (!req || !backdropEl || e.defaultPrevented || !isTopmostModal(backdropEl)) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      close();
    } else if (e.key === 'Enter') {
      const onButton = e.target instanceof HTMLElement && !!e.target.closest('button');
      if (!outcome && preview && !busy && !onButton) {
        e.preventDefault();
        e.stopPropagation();
        run();
      } else if (e.target instanceof Node && !backdropEl.contains(e.target)) {
        // Background terminal/editor stole focus behind the open modal: don't leak Enter into it.
        e.preventDefault();
        e.stopPropagation();
      }
    }
  }

  const working = $derived(restarts.filter((r) => r.working));
  const agentLines = $derived.by(() => {
    const a = preview?.agents;
    if (!a) return [];
    const out: string[] = [];
    if (a.claude_sessions || a.claude_memory) out.push(`Claude: ${a.claude_sessions} session${a.claude_sessions === 1 ? '' : 's'}${a.claude_memory ? ' and project memory' : ''}`);
    if (a.claude_trust) out.push('Claude: folder trust and project settings');
    if (a.codex_sessions) out.push(`Codex: ${a.codex_sessions} session${a.codex_sessions === 1 ? '' : 's'}`);
    if (a.codex_trust) out.push('Codex: folder trust');
    if (a.gemini_projects) out.push(`Gemini: ${a.gemini_projects} project${a.gemini_projects === 1 ? '' : 's'}`);
    if (a.agy_sessions) out.push(`Antigravity: ${a.agy_sessions} session${a.agy_sessions === 1 ? '' : 's'}`);
    if (a.agy_trust) out.push('Antigravity: folder trust');
    return out;
  });
</script>

<svelte:window onkeydowncapture={onkeydown} />

{#if req}
  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <div
    class="backdrop"
    bind:this={backdropEl}
    onclick={(e) => { if (e.target === e.currentTarget) close(); }}
    role="presentation"
  >
    <div
      class="modal"
      bind:this={dialogEl}
      role="dialog"
      aria-modal="true"
      aria-label={repoint ? 'Locate moved project' : 'Move project'}
      tabindex="-1"
    >
      <div class="header">
        <h2>{repoint ? 'Locate moved project' : 'Move project'}</h2>
        <IconButton tooltip="Close" style="font-size: 1.538rem;padding:4px 8px;width:auto;height:auto" onclick={close}>&times;</IconButton>
      </div>

      <div class="content">
        {#if repoint}
          <p class="lead">
            <code>{req.old}</code> no longer exists.
            {#if affectedSummary}{affectedSummary} in this window would open in your home folder instead.{/if}
            Where is it now?
          </p>
          {#if !outcome && affectedTabs.length > 0}
            <div class="affected-tabs">
              {#each affectedTabs as t (t.tabId)}
                <div class="affected-tab">
                  <Tooltip text={`${t.workspaceName} › ${t.tabName}`}>
                    <span class="affected-tab-label">
                      <span class="tab-ws">{t.workspaceName}</span>
                      <span class="tab-sep">›</span>
                      <span class="tab-name">{t.tabName}</span>
                    </span>
                  </Tooltip>
                  {#if t.archived}<span class="tab-badge">Archived</span>{/if}
                  {#if affectedTabs.length > 1}
                    <div class="affected-tab-actions">
                      {#if !t.archived}
                        <button type="button" class="tab-act" onclick={() => showTab(t)} disabled={busy}>Show</button>
                      {/if}
                      <button type="button" class="tab-act danger" onclick={() => closeTabs([t.tabId])} disabled={busy}>
                        {t.archived ? 'Delete' : 'Close'}
                      </button>
                    </div>
                  {/if}
                </div>
              {/each}
            </div>
          {/if}
          {#if req.missing?.candidates.length}
            <div class="candidates">
              {#each req.missing.candidates as c (c)}
                <label class="candidate">
                  <input type="radio" name="candidate" value={c} bind:group={target} disabled={busy || !!outcome} />
                  <code>{c}</code>
                </label>
              {/each}
            </div>
          {/if}
        {:else}
          <div class="row"><span class="label">From</span><code class="path">{req.old}</code></div>
        {/if}

        <div class="row">
          <span class="label">{repoint ? 'Folder' : 'To'}</span>
          <input bind:this={input} bind:value={target} spellcheck="false" autocomplete="off" disabled={busy || !!outcome} />
          <Button variant="secondary" onclick={browse} disabled={busy || !!outcome}>Browse…</Button>
        </div>

        {#if previewError && !outcome}
          <p class="error">{previewError}</p>
        {/if}

        {#if preview && !outcome}
          <div class="summary">
            <div class="summary-title">This will</div>
            <ul>
              {#if !repoint}<li>Rename the folder on disk</li>{/if}
              <li>Point {preview.tabs} tab{preview.tabs === 1 ? '' : 's'}{#if preview.services}, {preview.services} service{preview.services === 1 ? '' : 's'}{/if} at the new location</li>
              {#each agentLines as l (l)}<li>Carry {l}</li>{/each}
              {#if restarts.length}
                <li>Restart {restarts.length} running tab{restarts.length === 1 ? '' : 's'} in this window, each resuming its agent</li>
              {/if}
            </ul>
            {#if working.length}
              <p class="warn">
                Still working — interrupted mid-turn: {working.map((w) => w.name).join(', ')}
              </p>
            {/if}
            <p class="hint">Tabs in other windows are restarted by their own window. If one doesn't answer, nothing is moved.</p>
          </div>
        {/if}

        {#if runError}
          <p class="error">{runError}</p>
        {/if}

        {#if outcome}
          <div class="summary">
            <div class="summary-title">Done</div>
            <ul>
              <li>{outcome.state.tabs.length} tab{outcome.state.tabs.length === 1 ? '' : 's'}{#if outcome.state.services}, {outcome.state.services} service{outcome.state.services === 1 ? '' : 's'}{/if} moved{#if outcome.state.approvals_carried}; {outcome.state.approvals_carried} watch-script approval{outcome.state.approvals_carried === 1 ? '' : 's'} kept{/if}</li>
              {#each outcome.agents.done as d (d)}<li>{d}</li>{/each}
            </ul>
            {#each outcome.agents.warnings as w (w)}<p class="warn">{w}</p>{/each}
            {#if outcome.unconfirmed_windows.length}
              <p class="warn">{outcome.unconfirmed_windows.length} window{outcome.unconfirmed_windows.length === 1 ? '' : 's'} didn't confirm — reload {outcome.unconfirmed_windows.length === 1 ? 'it' : 'them'} (Cmd+R) before using {outcome.unconfirmed_windows.length === 1 ? 'it' : 'them'}.</p>
            {/if}
          </div>
        {/if}
      </div>

      <div class="footer">
        {#if outcome}
          <Button onclick={close}>Close</Button>
        {:else}
          {#if repoint && affectedTabs.length > 0}
            <div class="footer-left">
              {#if affectedTabs.length === 1 && !affectedTabs[0].archived}
                <Button variant="secondary" onclick={() => showTab(affectedTabs[0])} disabled={busy}>Show tab</Button>
              {/if}
              <span class="danger-action">
                <Button variant="secondary" onclick={() => closeTabs(affectedTabs.map((t) => t.tabId))} disabled={busy}>
                  {closing ? 'Closing…' : closeAllTabsLabel(affectedTabs)}
                </Button>
              </span>
            </div>
          {/if}
          <div class="footer-right">
            <Button variant="secondary" onclick={close} disabled={busy}>Cancel</Button>
            <Button onclick={run} disabled={!preview || busy}>
              {#if running}Working…{:else if repoint}Use this folder{:else}Move{/if}
            </Button>
          </div>
        {/if}
      </div>
    </div>
  </div>
{/if}

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.6);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 1000;
  }
  .modal {
    background: var(--bg-medium);
    border: 1px solid var(--bg-light);
    border-radius: 10px;
    width: 560px;
    max-width: calc(100vw - 32px);
    max-height: 80vh;
    display: flex;
    flex-direction: column;
    box-shadow: 0 8px 32px rgba(0, 0, 0, 0.4);
    outline: none;
  }
  .header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 16px 20px 12px;
    border-bottom: 1px solid var(--bg-light);
  }
  .header h2 {
    font-size: 1.154rem;
    font-weight: 600;
    color: var(--fg);
    margin: 0;
  }
  .content {
    padding: 16px 20px;
    overflow-y: auto;
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .lead, .hint, .error, .warn {
    margin: 0;
    font-size: 0.923rem;
    overflow-wrap: anywhere;
  }
  .lead { color: var(--fg); }
  .hint { color: var(--fg-dim); font-size: 0.846rem; margin-top: 6px; }
  .error { color: var(--red, #f7768e); }
  .warn { color: var(--yellow, #e0af68); margin-top: 6px; }
  code {
    font-family: monospace;
    font-size: 0.885rem;
    overflow-wrap: anywhere;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .label {
    width: 52px;
    flex-shrink: 0;
    font-size: 0.923rem;
    color: var(--fg-dim);
  }
  .path { color: var(--fg); }
  .row input {
    flex: 1;
    min-width: 0;
    font-family: monospace;
    font-size: 0.885rem;
    padding: 5px 8px;
    border-radius: 4px;
    border: 1px solid var(--bg-light);
    background: var(--bg-dark);
    color: var(--fg);
  }
  .affected-tabs {
    display: flex;
    flex-direction: column;
    gap: 4px;
    max-height: 136px;
    overflow-y: auto;
    padding: 6px 8px;
    background: var(--bg-dark);
    border: 1px solid var(--bg-light);
    border-radius: 6px;
  }
  .affected-tab {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    font-size: 0.846rem;
    line-height: 1.4;
  }
  .affected-tab > :global(.tooltip-wrapper) {
    min-width: 0;
  }
  .affected-tab-label {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
  }
  .tab-ws {
    color: var(--fg-dim);
    flex-shrink: 1;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .tab-sep {
    color: var(--fg-dim);
    opacity: 0.6;
    flex-shrink: 0;
  }
  .tab-name {
    color: var(--fg);
    font-weight: 500;
    flex-shrink: 1;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .tab-badge {
    flex-shrink: 0;
    font-size: 0.692rem;
    text-transform: uppercase;
    letter-spacing: 0.03em;
    padding: 1px 5px;
    border-radius: 3px;
    background: var(--bg-light);
    color: var(--fg-dim);
  }
  .affected-tab-actions {
    margin-left: auto;
    display: flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
  }
  .tab-act {
    background: transparent;
    border: 1px solid transparent;
    border-radius: 4px;
    color: var(--fg-dim);
    cursor: pointer;
    font-size: 0.769rem;
    padding: 2px 7px;
    transition: background 0.1s, color 0.1s, border-color 0.1s;
  }
  .tab-act:hover:not(:disabled) {
    background: var(--bg-light);
    color: var(--fg);
  }
  .tab-act.danger:hover:not(:disabled) {
    background: color-mix(in srgb, var(--red, #f7768e) 14%, transparent);
    border-color: color-mix(in srgb, var(--red, #f7768e) 45%, transparent);
    color: var(--red, #f7768e);
  }
  .tab-act:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }
  .candidates {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .candidate {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 4px 6px;
    border-radius: 4px;
    cursor: pointer;
    color: var(--fg);
  }
  .candidate:hover { background: color-mix(in srgb, var(--bg-light) 50%, transparent); }
  .candidate input { accent-color: var(--accent); }
  .summary {
    background: var(--bg-dark);
    border-radius: 6px;
    padding: 10px 12px;
  }
  .summary-title {
    font-size: 0.846rem;
    font-weight: 600;
    color: var(--fg-dim);
    text-transform: uppercase;
    letter-spacing: 0.5px;
    margin-bottom: 4px;
  }
  .summary ul {
    margin: 0;
    padding-left: 18px;
    font-size: 0.923rem;
    color: var(--fg);
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .footer {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
    padding: 12px 20px;
    border-top: 1px solid var(--bg-light);
  }
  .footer-left {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-right: auto;
  }
  .footer-right {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .danger-action :global(.btn:hover:not(:disabled)) {
    background: color-mix(in srgb, var(--red, #f7768e) 14%, transparent);
    border-color: color-mix(in srgb, var(--red, #f7768e) 55%, var(--bg-light));
    color: var(--red, #f7768e);
  }
</style>
