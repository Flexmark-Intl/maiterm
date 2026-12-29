<script lang="ts">
  import { untrack } from 'svelte';
  import { workspacesStore } from '$lib/stores/workspaces.svelte';
  import { terminalsStore } from '$lib/stores/terminals.svelte';
  import { claudeStateStore } from '$lib/stores/agentState.svelte';
  import { agentBridgeStore } from '$lib/stores/agentBridge.svelte';
  import { getAdapter } from '$lib/agents/adapter';
  import type { AgentRuntime } from '$lib/agents/types';
  import { getDescriptor } from '$lib/agents/descriptor';
  import * as commands from '$lib/tauri/commands';
  import type { BridgeCandidate } from '$lib/tauri/types';
  import { error as logError } from '@tauri-apps/plugin-log';

  interface Props {
    open: boolean;
    /** The tab initiating the bridge (the active terminal). */
    callerTabId: string | null;
    onclose: () => void;
  }

  let { open, callerTabId, onclose }: Props = $props();

  interface Candidate {
    tabId: string;
    /** Which CLI owns this session — decides the fork command establishBridge spawns. */
    runtime: AgentRuntime;
    sessionId: string;
    tabName: string;
    workspaceName: string;
    cwd: string | null;
    state: 'active' | 'idle' | 'permission';
    /** Last agent state change (ms) — for recency sorting. */
    lastActivity: number;
    /** Runtime brand for the candidate row (e.g. 'Claude Code' | 'Codex'). */
    runtimeLabel: string;
    /** The third agent it is bridged with; connecting closes that bridge. */
    bridgedWith: string | null;
    /** The window it is in, when that is not this one. */
    window: string | null;
    windowLabel: string;
  }

  /** Agents running in the other windows. Rust is asked when the picker opens and after a refusal,
   *  never while it is closed. */
  let elsewhere = $state<BridgeCandidate[]>([]);
  async function readElsewhere() {
    try {
      elsewhere = await commands.bridgeCandidates();
    } catch (e) {
      logError(`AgentBridgePicker: other windows: ${e}`);
    }
  }

  let selectedIndex = $state(0);
  let busy = $state(false);
  let errorMsg = $state<string | null>(null);
  // Free-text filter over tab name / workspace / cwd (for big agent fleets).
  let filter = $state('');
  let filterInput = $state<HTMLInputElement | null>(null);
  // 'existing' = bridge directly to the chosen running tab, no new pane (default).
  // 'fork' = fork the chosen session into a new split beside the caller.
  let mode = $state<'fork' | 'existing'>('existing');
  // Human-written context about the peer, fed into the calling agent's opener so it
  // knows what the peer is for (instead of blindly firing questions).
  let purpose = $state('');

  // Enumerate every terminal tab that has a live agent session, except the caller itself.
  const candidates = $derived.by((): Candidate[] => {
    void agentBridgeStore.version; // re-evaluate when bridges change
    const out: Candidate[] = [];
    const callerRole = workspacesStore.workspaces.flatMap((w) => w.panes.flatMap((p) => p.tabs)).find((t) => t.id === callerTabId)?.hive_role;
    for (const ws of workspacesStore.workspaces) {
      for (const pane of ws.panes) {
        for (const tab of pane.tabs) {
          if (tab.tab_type !== 'terminal') continue;
          if (tab.id === callerTabId) continue;
          // The one bridge a Hive allows (docs/hive.md §5.1): its coordinator connected, never
          // forked, with an agent outside every Hive. A worker is never offered or offered to.
          if (tab.hive_role || callerRole) {
            const ends = [tab.hive_role, callerRole];
            if (mode === 'fork' || !ends.includes('coordinator') || !ends.some((r) => !r)) continue;
          }
          // Only a LIVE bridge (partner tab still open) constrains selection. A dead
          // bridge — partner tab was closed — is effectively unbridged, so don't hide
          // the survivor (this is what previously made a tab invisible to the picker
          // after its old partner's tab was closed).
          let bridgedWith: string | null = null;
          if (agentBridgeStore.isBridgedToLivePartner(tab.id)) {
            // Fork mode: never fork a tab already in a live bridge. Existing mode: the caller's
            // OWN partner is a repair, and a third agent's bridge is closed, which the row says.
            if (mode === 'fork') continue;
            if (agentBridgeStore.getPartnerTabId(tab.id) !== callerTabId) bridgedWith = agentBridgeStore.getPartnerLabel(tab.id);
          }
          const cs = claudeStateStore.getState(tab.id);
          if (!cs) continue;
          // A runtime that can't fork must not be offered as a fork target. Claude appends
          // --fork-session to a resume; Codex uses its `codex fork` subcommand; Gemini has
          // neither. The runtime is carried on the candidate because establishBridge needs it
          // to pick the right spawn command.
          // Existing-tab bridging supports all runtimes (cross-runtime bridging is fine).
          const runtime = workspacesStore.getTabRuntime(tab.id);
          if (mode === 'fork' && !getAdapter(runtime).supportsFork) continue;
          const osc = terminalsStore.getOsc(tab.id);
          out.push({
            tabId: tab.id,
            runtime,
            sessionId: cs.sessionId,
            tabName: tab.name,
            workspaceName: ws.name,
            cwd: osc?.cwd ?? osc?.promptCwd ?? null,
            state: cs.state,
            lastActivity: cs.updatedAt,
            runtimeLabel: getDescriptor(runtime).displayName,
            bridgedWith,
            window: null,
            windowLabel: '',
          });
        }
      }
    }
    // Other windows' agents. A Hive's coordinator is only bridged within its window.
    if (!callerRole) {
      for (const c of elsewhere) {
        const own = c.bridged_with?.tab_id === callerTabId;
        if (mode === 'fork' && (c.bridged_with || !getAdapter(c.runtime).supportsFork)) continue;
        out.push({
          tabId: c.tab.tab_id,
          runtime: c.runtime,
          sessionId: c.session_id ?? '',
          tabName: c.tab.name,
          workspaceName: c.tab.workspace_name,
          cwd: c.cwd,
          state: c.state ?? 'idle',
          lastActivity: Date.now() - (c.idle_ms ?? Number.MAX_SAFE_INTEGER / 2),
          runtimeLabel: getDescriptor(c.runtime).displayName,
          bridgedWith: c.bridged_with && !own ? c.bridged_with.name : null,
          window: c.tab.window_name,
          windowLabel: c.tab.window_label,
        });
      }
    }
    return out;
  });

  // What the list actually renders: this window's agents first, then each other window's under its
  // name, most-recently-active first within each, narrowed by the filter.
  const visibleCandidates = $derived.by((): Candidate[] => {
    const q = filter.trim().toLowerCase();
    const list = q
      ? candidates.filter((c) =>
          c.tabName.toLowerCase().includes(q) ||
          c.workspaceName.toLowerCase().includes(q) ||
          (c.window?.toLowerCase().includes(q) ?? false) ||
          (c.cwd?.toLowerCase().includes(q) ?? false))
      : candidates.slice();
    list.sort((a, b) => a.windowLabel.localeCompare(b.windowLabel) || b.lastActivity - a.lastActivity);
    return list;
  });

  const callerName = $derived.by(() => {
    if (!callerTabId) return null;
    for (const ws of workspacesStore.workspaces) {
      for (const pane of ws.panes) {
        const tab = pane.tabs.find((t) => t.id === callerTabId);
        if (tab) return tab.name;
      }
    }
    return null;
  });

  /** The caller's own live partner: bridging with anyone else closes that bridge. */
  const callerPartner = $derived.by(() => {
    if (!open || !callerTabId || !agentBridgeStore.isBridgedToLivePartner(callerTabId)) return null;
    return { tabId: agentBridgeStore.getPartnerTabId(callerTabId), label: agentBridgeStore.getPartnerLabel(callerTabId) };
  });

  $effect(() => {
    if (open) {
      selectedIndex = 0;
      errorMsg = null;
      busy = false;
      mode = 'existing';
      purpose = '';
      filter = '';
      elsewhere = [];
      void readElsewhere();
      // Untracked: it reads the tab lists, and any tab change would then wipe what was typed here.
      untrack(() => { if (callerTabId) void agentBridgeStore.refreshPartner(callerTabId); });
    }
  });

  // Only while open. The picker is mounted for the life of the window, and reading
  // `visibleCandidates` here unconditionally kept `candidates` live while it was closed: a walk
  // of every tab in the window (with a runtime and bridge lookup per tab) on every agent-state,
  // tab or title change. At ~360 tabs that was the bulk of every hook event's cost (2026-11-05).
  $effect(() => {
    if (!open) return;
    if (selectedIndex >= visibleCandidates.length) selectedIndex = Math.max(0, visibleCandidates.length - 1);
  });

  // Auto-focus the filter so power users can type-to-narrow immediately. Arrow/Enter
  // still bubble to the dialog handler for navigation.
  $effect(() => {
    if (open && filterInput) filterInput.focus();
  });

  async function choose(c: Candidate) {
    if (busy || !callerTabId) return;
    busy = true;
    errorMsg = null;
    try {
      // Connect directly to the existing tab — no fork, no new pane.
      if (mode === 'existing') {
        const res = await agentBridgeStore.bridgeExistingTab(
          callerTabId, c.tabId, purpose, !!c.bridgedWith,
          // Another window's row was read when the picker opened: only the bridge it showed may close.
          c.window ? (elsewhere.find((x) => x.tab.tab_id === c.tabId)?.bridged_with?.tab_id ?? null) : undefined,
        );
        if (!res.ok) { errorMsg = res.error; busy = false; void readElsewhere(); return; } // its row may be out of date
        onclose();
        return;
      }

      // Fork mode: the tab as it reads now (an ssh tab's command and remote folder included,
      // so the fork reconnects) — the same reading an approved bridgeWith request forks from.
      const target = await agentBridgeStore.forkTarget(c.tabId);
      if ('error' in target) { errorMsg = target.error; busy = false; return; }
      const closed = callerPartner?.label;
      if (closed) agentBridgeStore.disconnect(callerTabId); // the dialog said so
      const res = await agentBridgeStore.establishBridge(callerTabId, target, purpose);
      if (!res.ok) {
        errorMsg = closed ? `The bridge with ${closed} was closed, but the fork failed: ${res.error}` : res.error;
        busy = false;
        return;
      }
      onclose();
    } catch (e) {
      logError(`AgentBridgePicker: ${e}`);
      errorMsg = String(e);
      busy = false;
    }
  }

  function handleKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.preventDefault();
      onclose();
      return;
    }
    // While typing the description, let the textarea own arrows/Enter (newlines);
    // Cmd/Ctrl+Enter still bridges the current selection.
    if ((e.target as HTMLElement)?.tagName === 'TEXTAREA') {
      if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
        e.preventDefault();
        const c = visibleCandidates[selectedIndex];
        if (c) void choose(c);
      }
      return;
    }
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (visibleCandidates.length) selectedIndex = (selectedIndex + 1) % visibleCandidates.length;
      return;
    }
    if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (visibleCandidates.length) selectedIndex = (selectedIndex - 1 + visibleCandidates.length) % visibleCandidates.length;
      return;
    }
    if (e.key === 'Enter') {
      e.preventDefault();
      const c = visibleCandidates[selectedIndex];
      if (c) void choose(c);
      return;
    }
  }

  function handleBackdropClick(e: MouseEvent) {
    if (e.target === e.currentTarget) onclose();
  }

  function shortCwd(cwd: string | null): string {
    if (!cwd) return '';
    return cwd.replace(/^\/Users\/[^/]+/, '~').replace(/^\/home\/[^/]+/, '~');
  }
</script>

{#if open}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div
    class="backdrop"
    onclick={handleBackdropClick}
    onkeydown={handleKeydown}
    role="dialog"
    aria-modal="true"
    tabindex="-1"
  >
    <div class="palette">
      <div class="header">
        <div class="title">Agent Bridge</div>
        <div class="subtitle">
          {#if mode === 'fork'}
            Fork another agent session into a split beside
          {:else}
            Connect an already-running tab directly to
          {/if}
          {#if callerName}<strong>{callerName}</strong>{:else}this tab{/if}.
          The two agents can then talk to each other.
        </div>
        <div class="mode-toggle" role="radiogroup" aria-label="Bridge mode">
          <button
            class="mode-btn"
            class:active={mode === 'existing'}
            role="radio"
            aria-checked={mode === 'existing'}
            disabled={busy}
            onclick={() => { mode = 'existing'; }}
          >Connect existing tab</button>
          <button
            class="mode-btn"
            class:active={mode === 'fork'}
            role="radio"
            aria-checked={mode === 'fork'}
            disabled={busy}
            onclick={() => { mode = 'fork'; }}
          >Fork into new pane</button>
        </div>
      </div>

      <div class="purpose-field">
        <textarea
          bind:value={purpose}
          rows="2"
          disabled={busy}
          placeholder="Describe this agent for your agent (optional) — what's it an expert on? How should your agent use it?"
        ></textarea>
      </div>

      {#if callerPartner}
        <div class="own-bridge">{callerName ?? 'This tab'} is bridged with {callerPartner.label}. {mode === 'fork' ? 'Forking an agent' : 'Connecting to another agent'} closes that bridge.</div>
      {/if}

      {#if errorMsg}
        <div class="error-banner">{errorMsg}</div>
      {/if}

      {#if callerTabId && candidates.length > 0}
        <div class="search-field">
          <input
            bind:this={filterInput}
            bind:value={filter}
            type="text"
            disabled={busy}
            placeholder="Filter agents by name, workspace, or path…"
            oninput={() => { selectedIndex = 0; }}
          />
        </div>
      {/if}

      <div class="results">
        {#if !callerTabId}
          <div class="status">Open this from a terminal tab running an agent.</div>
        {:else if candidates.length === 0}
          <div class="status">
            No other registered agents found. An agent appears here once it has
            registered with maiTerm — i.e. it has made at least one tool call (or you ran
            <code>/maiterm init</code> in its tab). Start an agent in another tab, let it take
            one turn, then reopen this.
          </div>
        {:else if visibleCandidates.length === 0}
          <div class="status">No agents match “{filter}”.</div>
        {:else}
          {#each visibleCandidates as c, i (c.tabId)}
            {#if c.window && c.windowLabel !== visibleCandidates[i - 1]?.windowLabel}
              <div class="window-heading">In another window: {c.window}</div>
            {/if}
            <button
              class="result-item"
              class:selected={i === selectedIndex}
              disabled={busy}
              onclick={() => choose(c)}
              onmouseenter={() => { selectedIndex = i; }}
            >
              <span class="state-dot" class:active={c.state === 'active'} class:permission={c.state === 'permission'}></span>
              <span class="info">
                <span class="name-row">
                  <span class="tab-name">{c.tabName}</span>
                  <span class="runtime-label">{c.runtimeLabel}</span>
                  <span class="ws-name">{c.workspaceName}</span>
                </span>
                {#if c.bridgedWith}<span class="bridged">Bridged with {c.bridgedWith}. Connecting closes that bridge.</span>{/if}
                {#if c.cwd}<span class="cwd" title={c.cwd}>{shortCwd(c.cwd)}</span>{/if}
              </span>
            </button>
          {/each}
        {/if}
      </div>

      <div class="footer">
        <span class="hint">↑↓ navigate · ↵ connect · esc close</span>
        {#if busy}
          <span class="hint">{mode === 'fork' ? 'forking session…' : 'connecting…'}</span>
        {:else if candidates.length > 0}
          <span class="hint">{visibleCandidates.length} of {candidates.length}</span>
        {/if}
      </div>
    </div>
  </div>
{/if}

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.4);
    display: flex;
    justify-content: center;
    padding-top: 15vh;
    z-index: 1000;
  }

  .palette {
    background: var(--bg-medium);
    border: 1px solid var(--bg-light);
    border-radius: 8px;
    width: 520px;
    max-height: 460px;
    display: flex;
    flex-direction: column;
    box-shadow: 0 8px 32px rgba(0, 0, 0, 0.5);
    align-self: flex-start;
  }

  .header {
    padding: 12px 14px 10px;
    border-bottom: 1px solid var(--bg-light);
  }

  .title {
    font-size: 1rem;
    font-weight: 600;
    color: var(--fg);
  }

  .subtitle {
    margin-top: 3px;
    font-size: 0.8rem;
    color: var(--fg-dim);
    line-height: 1.4;
  }

  .subtitle strong {
    color: var(--accent);
    font-weight: 600;
  }

  .mode-toggle {
    display: flex;
    gap: 4px;
    margin-top: 10px;
    padding: 3px;
    background: var(--bg-dark);
    border-radius: 6px;
    width: fit-content;
  }

  .mode-btn {
    padding: 4px 12px;
    font-size: 0.78rem;
    font-family: inherit;
    border: none;
    border-radius: 4px;
    background: none;
    color: var(--fg-dim);
    cursor: pointer;
  }

  .mode-btn:hover:not(:disabled) {
    color: var(--fg);
  }

  .mode-btn.active {
    background: var(--bg-light);
    color: var(--fg);
    font-weight: 600;
  }

  .mode-btn:disabled {
    cursor: default;
    opacity: 0.6;
  }

  .purpose-field {
    padding: 8px 12px 0;
  }

  .purpose-field textarea {
    width: 100%;
    box-sizing: border-box;
    resize: vertical;
    min-height: 38px;
    padding: 7px 9px;
    font-family: inherit;
    font-size: 0.8rem;
    line-height: 1.4;
    color: var(--fg);
    background: var(--bg-dark);
    border: 1px solid var(--bg-light);
    border-radius: 4px;
  }

  .purpose-field textarea:focus {
    outline: none;
    border-color: var(--accent);
  }

  .purpose-field textarea::placeholder {
    color: var(--fg-dim);
  }

  .search-field {
    padding: 8px 12px 4px;
  }

  .search-field input {
    width: 100%;
    box-sizing: border-box;
    padding: 6px 9px;
    font-family: inherit;
    font-size: 0.82rem;
    color: var(--fg);
    background: var(--bg-dark);
    border: 1px solid var(--bg-light);
    border-radius: 4px;
  }

  .search-field input:focus {
    outline: none;
    border-color: var(--accent);
  }

  .search-field input::placeholder {
    color: var(--fg-dim);
  }

  .status code {
    background: var(--bg-dark);
    padding: 1px 4px;
    border-radius: 3px;
    font-size: 0.85em;
  }

  .error-banner {
    margin: 8px 12px 0;
    padding: 6px 10px;
    font-size: 0.8rem;
    color: var(--red, #f7768e);
    border: 1px solid var(--red, #f7768e);
    border-radius: 4px;
    background: color-mix(in srgb, var(--red, #f7768e) 12%, transparent);
  }

  .results {
    flex: 1;
    overflow-y: auto;
    padding: 4px 0;
  }

  .status {
    padding: 18px 14px;
    color: var(--fg-dim);
    font-size: 0.9rem;
    text-align: center;
    line-height: 1.5;
  }

  .result-item {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 14px;
    width: 100%;
    border: none;
    background: none;
    color: var(--fg);
    font-family: inherit;
    cursor: pointer;
    text-align: left;
  }

  .result-item:hover,
  .result-item.selected {
    background: var(--bg-light);
  }

  .result-item:disabled {
    opacity: 0.5;
    cursor: default;
  }

  .state-dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    flex-shrink: 0;
    background: #9ece6a; /* idle = done/green */
  }

  .state-dot.active {
    background: var(--accent);
  }

  .state-dot.permission {
    background: #e0af68; /* needs attention = amber */
  }

  .info {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
    flex: 1;
  }

  .name-row {
    display: flex;
    align-items: baseline;
    gap: 8px;
    min-width: 0;
  }

  .tab-name {
    font-weight: 600;
    font-size: 0.9rem;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .runtime-label {
    font-size: 0.66rem;
    color: var(--fg-dim);
    background: var(--bg-dark);
    padding: 1px 5px;
    border-radius: 3px;
    flex-shrink: 0;
    text-transform: uppercase;
    letter-spacing: 0.04em;
  }

  .ws-name {
    font-size: 0.75rem;
    color: var(--fg-dim);
    flex-shrink: 0;
    margin-left: auto;
  }

  .own-bridge {
    padding: 8px 14px 0;
    font-size: 0.8rem;
    color: var(--yellow, var(--fg-dim));
    overflow-wrap: anywhere;
  }

  .window-heading {
    padding: 10px 14px 4px;
    font-size: 11px;
    color: var(--fg-dim);
    overflow-wrap: anywhere;
  }

  .bridged {
    font-size: 0.78rem;
    color: var(--yellow, var(--fg-dim));
    overflow-wrap: anywhere;
  }

  .cwd {
    font-size: 0.78rem;
    color: var(--fg-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .footer {
    padding: 6px 14px;
    border-top: 1px solid var(--bg-light);
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  .hint {
    font-size: 0.7rem;
    color: var(--fg-dim);
  }
</style>
