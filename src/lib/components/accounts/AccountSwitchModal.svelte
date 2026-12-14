<script module lang="ts">
  export interface SwitchAuthWarning {
    tone: 'error' | 'warn';
    headline: string;
    detail: string;
    canEnableLocalToken?: boolean;
    canSignInAgain?: boolean;
    canMintToken?: boolean;
  }
</script>

<script lang="ts">
  /** Shown after switching the active account (docs/login.md §10).
   *
   *  **Why a modal and not a notice.** Switching is the one control in Preferences that does not
   *  take effect immediately — the account is an environment variable handed to the shell at
   *  exec, so a running tab cannot be moved, only respawned. A line of text under the account
   *  list was too quiet for something that surprising, and it left the obvious next question
   *  ("so how do I move them?") unanswered.
   *
   *  So this states the constraint and then offers the remedy at the granularity people actually
   *  think in: everything, a window, or one workspace. Closing without reloading is a first-class
   *  outcome — most of the time the right move is to leave running agents alone and let the next
   *  tab pick the new account up.
   *
   *  Only tabs with a live PTY are counted or touched. A suspended or never-opened tab already
   *  starts under the active account, so reloading it would spawn shells nobody asked for. */
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import { listen, type UnlistenFn } from '@tauri-apps/api/event';
  import { info as logInfo } from '@tauri-apps/plugin-log';
  import Button from '$lib/components/ui/Button.svelte';
  import * as commands from '$lib/tauri/commands';
  import type { AccountReloadWindow, AccountReloadDone } from '$lib/tauri/commands';

  interface Props {
    /** Headline — what just changed. */
    title: string;
    /** One sentence on what it means for tabs opened from now on. */
    subtitle: string;
    /** What new tabs will use, named so the "nothing is running" case can be specific. */
    destination: string;
    /** Pre-flight local auth warning when switching to an account whose local login is expired,
     *  signed out, failed recently, or approaching Claude's ~30-day limit. */
    authWarning?: SwitchAuthWarning | null;
    tokenUnavailable?: boolean;
    /** True while a child modal (re-auth or token mint) is open on top of this one. Restores
     *  keyboard focus to `panelEl` when the child closes so Escape stays trapped here. */
    suspended?: boolean;
    onEnableLocalToken?: () => void | Promise<void>;
    onSignInAgain?: () => void;
    onMintToken?: () => void;
    onclose: () => void;
  }

  let {
    title,
    subtitle,
    destination,
    authWarning = null,
    tokenUnavailable = false,
    suspended = false,
    onEnableLocalToken,
    onSignInAgain,
    onMintToken,
    onclose,
  }: Props = $props();

  let fixingAuth = $state(false);

  async function enableLocalToken() {
    if (!onEnableLocalToken || fixingAuth) return;
    fixingAuth = true;
    error = null;
    try {
      await onEnableLocalToken();
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      fixingAuth = false;
    }
  }

  let windows = $state<AccountReloadWindow[]>([]);
  let loading = $state(true);
  let error = $state<string | null>(null);
  let panelEl = $state<HTMLDivElement | null>(null);

  /** Per-target progress, keyed by window id or workspace id. `pending` until the window that
   *  did the work reports back — there is no other completion signal, because the live tab
   *  counts look identical afterwards (the replacements are live too). */
  type Progress =
    | { state: 'pending'; requestId: string; reloaded: number; total: number | null }
    | { state: 'done'; requestId: string; reloaded: number; total: number; stalled: string | null };
  let progress = $state<Record<string, Progress>>({});

  $effect(() => {
    let unlisten: UnlistenFn | null = null;
    let dead = false;
    void (async () => {
      const fn = await listen<AccountReloadDone>(commands.ACCOUNT_RELOAD_DONE_EVENT, e => {
        const { request_id, reloaded, total, finished, stalled } = e.payload;
        if (finished) {
          logInfo(`[accounts] reload ${request_id.slice(0, 8)} finished: ${reloaded}/${total}${stalled ? `, stalled on ${stalled}` : ''}`);
        }
        for (const [key, p] of Object.entries(progress)) {
          if (p.requestId !== request_id) continue;
          if (finished) {
            // Two final reports can arrive — the stall release, then the real end — and in
            // either order. A clean finish is never replaced by a stalled one.
            if (p.state === 'done' && !p.stalled) continue;
            progress = { ...progress, [key]: { state: 'done', requestId: request_id, reloaded, total, stalled } };
          } else if (p.state === 'pending') {
            // Progress reports are fire-and-forget, so one can land after the final report; once
            // done, a request stays done. Among themselves, the higher count wins.
            progress = {
              ...progress,
              [key]: { ...p, reloaded: Math.max(p.reloaded, reloaded), total },
            };
          }
        }
      });
      if (dead) void fn();
      else unlisten = fn;
    })();
    return () => {
      dead = true;
      void unlisten?.();
    };
  });

  $effect(() => {
    if (suspended) return;
    const id = requestAnimationFrame(() => panelEl?.focus());
    return () => cancelAnimationFrame(id);
  });

  $effect(() => {
    void (async () => {
      try {
        windows = await commands.accountReloadTargets();
      } catch (e) {
        error = e instanceof Error ? e.message : String(e);
      } finally {
        loading = false;
      }
    })();
  });

  /** Windows that actually have something to reload. A window whose tabs are all suspended is
   *  not a choice worth rendering — it would offer an action that does nothing. */
  const live = $derived(
    windows
      .map(w => ({ ...w, workspaces: w.workspaces.filter(ws => ws.live_tabs > 0) }))
      .filter(w => w.workspaces.length > 0),
  );

  const totalTabs = $derived(
    live.reduce((n, w) => n + w.workspaces.reduce((m, ws) => m + ws.live_tabs, 0), 0),
  );

  function windowTitle(w: AccountReloadWindow): string {
    return w.name ?? (w.label === 'main' ? 'Main window' : w.label);
  }

  async function reload(w: AccountReloadWindow, workspaceIds: string[] | undefined, key: string) {
    error = null;
    const requestId = crypto.randomUUID();
    progress = { ...progress, [key]: { state: 'pending', requestId, reloaded: 0, total: null } };
    try {
      await commands.requestAccountReload(
        w.label,
        workspaceIds,
        getCurrentWindow().label,
        requestId,
      );
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
      // Drop the pending marker, or the row claims work that was never started.
      const { [key]: _dropped, ...rest } = progress;
      progress = rest;
    }
  }

  async function reloadEverything() {
    for (const w of live) {
      await reload(w, undefined, `w:${w.window_id}`);
    }
  }

  /** A workspace row follows its own request, or its window's if that is what was asked. */
  function rowProgress(wKey: string, wsKey: string): Progress | null {
    return progress[wsKey] ?? progress[wKey] ?? null;
  }

  /** Anything still running. The receiving window queues overlapping requests rather than
   *  racing them, but two requests over the same tabs is never what anyone meant — "Reload all"
   *  after a workspace reload would reload those tabs twice. Block it at the source. */
  const pending = $derived(Object.values(progress).some(p => p.state === 'pending'));

  function pendingLabel(p: Progress & { state: 'pending' }): string {
    return p.total === null ? 'Reloading…' : `Reloading ${Math.min(p.reloaded + 1, p.total)} of ${p.total}…`;
  }

  function doneLabel(p: Progress & { state: 'done' }): string {
    if (p.stalled && p.total === 0) return `Waiting — the window is still on “${p.stalled}”`;
    if (p.stalled) return `${p.reloaded} of ${p.total} reloaded — still on “${p.stalled}”`;
    return p.total === 0 ? 'Nothing to reload' : `Reloaded ${p.reloaded}`;
  }

  function handleKeydown(e: KeyboardEvent) {
    const closeKey = e.key === 'Escape' || (e.key.toLowerCase() === 'w' && (e.metaKey || e.ctrlKey));
    if (!closeKey) return;
    // Swallowed so the preferences window does not close underneath this dialog.
    e.stopPropagation();
    e.preventDefault();
    onclose();
  }

  function handleBackdropClick(e: MouseEvent) {
    if (e.target === e.currentTarget) onclose();
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div
  class="backdrop"
  onclick={handleBackdropClick}
  onkeydown={handleKeydown}
  role="dialog"
  aria-modal="true"
  aria-label="Account switched"
  tabindex="-1"
>
  <div class="panel" bind:this={panelEl} tabindex="-1">
    <div class="header">
      <div class="title">{title}</div>
      <div class="subtitle">{subtitle}</div>
    </div>

    <div class="body">
      {#if authWarning}
        <section class="auth-alert" class:is-error={authWarning.tone === 'error'} role="alert">
          <div class="auth-alert-head">{authWarning.headline}</div>
          <p class="auth-alert-detail">{authWarning.detail}</p>
          {#if authWarning.canEnableLocalToken || authWarning.canSignInAgain || authWarning.canMintToken}
            <div class="auth-alert-actions">
              {#if authWarning.canEnableLocalToken && onEnableLocalToken}
                <Button variant="primary" disabled={fixingAuth || pending} onclick={enableLocalToken}>
                  {fixingAuth ? 'Enabling…' : 'Use 1-year token for local tabs'}
                </Button>
              {/if}
              {#if authWarning.canSignInAgain && onSignInAgain}
                <Button
                  variant={authWarning.canEnableLocalToken ? 'secondary' : 'primary'}
                  disabled={fixingAuth || pending}
                  onclick={onSignInAgain}
                >
                  Sign in again…
                </Button>
              {/if}
              {#if authWarning.canMintToken && onMintToken}
                <Button variant="secondary" disabled={fixingAuth || pending} onclick={onMintToken}>
                  Mint 1-year token…
                </Button>
              {/if}
            </div>
            {#if authWarning.canEnableLocalToken}
              <p class="auth-alert-note">
                Using the 1-year token locally avoids Claude's ~30-day browser login expiry. Local
                MCP servers and hooks work normally; Remote Control and claude.ai connectors are
                unavailable locally.
              </p>
            {/if}
          {/if}
        </section>
      {/if}

      {#if tokenUnavailable}
        <section class="auth-alert" role="alert">
          <div class="auth-alert-head">Cannot check the 1-year token</div>
          <p class="auth-alert-detail">
            Check Keychain access and any pending moves in Accounts before relying on this token.
          </p>
        </section>
      {/if}

      <section>
        <p>
          <strong>Tabs already running keep the account they started with.</strong> An account is
          an environment variable handed to the shell when a tab starts, and that cannot be
          changed from outside once it is running — so the only way to move a tab across is to
          respawn its shell. This is true of turning the feature on and off as well as of
          switching between accounts.
        </p>
        <p class="hint">
          Reloading keeps the tab, its name, directory and scrollback, and restarts the shell
          inside it. An agent mid-turn in that tab is interrupted, so leaving them be and letting
          your next tab pick the account up is often the better answer.
        </p>
        <p class="hint">
          <strong>Workspaces you are not currently viewing come back dormant.</strong> Their tabs
          are reloaded, but the shell only starts when you next open that workspace — so an agent
          running there stops now and is unreachable until you visit it. Reload the workspace you
          are in; leave the rest unless you mean to stop them.
        </p>
      </section>

      {#if loading}
        <p class="hint">Looking for running tabs…</p>
      {:else if totalTabs === 0}
        <section>
          <h4>Nothing is running under the old setting</h4>
          <p class="hint">
            No tab currently has a live shell, so there is nothing to move — every tab will start
            under {destination}.
          </p>
        </section>
      {:else}
        <section>
          <div class="section-head">
            <h4>{totalTabs} running tab{totalTabs === 1 ? '' : 's'}</h4>
            <Button variant="secondary" disabled={pending || fixingAuth} onclick={reloadEverything}>
              Reload all
            </Button>
          </div>
          {#each live as w (w.window_id)}
            {@const wKey = `w:${w.window_id}`}
            {@const wp = progress[wKey]}
            <div class="win">
              <div class="win-head">
                <span class="win-name">{windowTitle(w)}</span>
                {#if wp?.state === 'pending'}
                  <span class="done">{pendingLabel(wp)}</span>
                {:else if wp?.state === 'done'}
                  <span class="done" class:warn={!!wp.stalled}>{doneLabel(wp)}</span>
                {:else}
                  <Button variant="ghost" disabled={pending || fixingAuth} onclick={() => reload(w, undefined, wKey)}>
                    Reload window
                  </Button>
                {/if}
              </div>
              {#each w.workspaces as ws (ws.id)}
                {@const wsKey = `ws:${ws.id}`}
                {@const p = rowProgress(wKey, wsKey)}
                {@const fromWindow = !progress[wsKey]}
                <div class="ws">
                  <span class="ws-name">
                    {ws.name}
                    <span class="count">
                      {ws.live_tabs} tab{ws.live_tabs === 1 ? '' : 's'}
                    </span>
                  </span>
                  {#if p?.state === 'pending'}
                    <!-- A window-wide request reports for the whole window, so its workspace rows
                         say only that they are covered; the count is on the window's row. -->
                    <span class="done">{fromWindow ? 'Included' : pendingLabel(p)}</span>
                  {:else if p?.state === 'done'}
                    <!-- The count is what the window actually reloaded, not what we asked for. -->
                    <span class="done" class:warn={!!p.stalled}>
                      {fromWindow ? (p.stalled ? 'See above' : 'Reloaded') : doneLabel(p)}
                    </span>
                  {:else}
                    <Button variant="ghost" disabled={pending || fixingAuth} onclick={() => reload(w, [ws.id], wsKey)}>
                      Reload
                    </Button>
                  {/if}
                </div>
              {/each}
            </div>
          {/each}
        </section>
      {/if}

      {#if pending}
        <!-- The question this dialog left people sitting on: the work is the other window's,
             so closing here stops nothing. -->
        <p class="hint">
          You can close this — the reload carries on in its window whether this dialog is open or
          not.
        </p>
      {/if}

      {#if error}<p class="error">{error}</p>{/if}
    </div>

    <div class="footer">
      <Button variant="primary" onclick={onclose}>Close</Button>
    </div>
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.4);
    display: flex;
    justify-content: center;
    padding-top: 10vh;
    z-index: 1000;
  }

  .panel {
    align-self: flex-start;
    background: var(--bg-medium);
    border: 1px solid var(--bg-light);
    border-radius: 8px;
    box-shadow: 0 8px 32px rgba(0, 0, 0, 0.5);
    display: flex;
    flex-direction: column;
    max-height: 78vh;
    width: 520px;
  }

  .header {
    border-bottom: 1px solid var(--bg-light);
    padding: 12px 14px 10px;
  }

  .title {
    color: var(--fg);
    font-size: 1rem;
    font-weight: 600;
    overflow-wrap: anywhere;
  }

  .subtitle {
    color: var(--fg-dim);
    font-size: 0.8rem;
    line-height: 1.4;
    margin-top: 3px;
  }

  .body {
    display: flex;
    flex-direction: column;
    gap: 14px;
    overflow-y: auto;
    padding: 14px;
  }

  h4 {
    color: var(--fg);
    font-size: 0.85rem;
    font-weight: 600;
    margin: 0;
  }

  .section-head {
    align-items: center;
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    justify-content: space-between;
    margin-bottom: 8px;
  }

  p {
    color: var(--fg-dim);
    font-size: 0.8rem;
    line-height: 1.5;
    margin: 0 0 6px;
    overflow-wrap: anywhere;
  }

  p:last-child {
    margin-bottom: 0;
  }

  .hint {
    font-size: 0.75rem;
  }

  .win {
    border: 1px solid var(--bg-light);
    border-radius: 6px;
    margin-bottom: 8px;
    overflow: hidden;
  }

  .win:last-child {
    margin-bottom: 0;
  }

  .win-head {
    align-items: center;
    background: var(--bg-dark);
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    justify-content: space-between;
    padding: 6px 10px;
  }

  .win-name {
    color: var(--fg);
    font-size: 0.8rem;
    font-weight: 600;
    /* Window and workspace names are user-chosen and routinely longer than this panel. */
    overflow-wrap: anywhere;
  }

  .ws {
    align-items: center;
    border-top: 1px solid var(--bg-light);
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    justify-content: space-between;
    padding: 5px 10px 5px 18px;
  }

  .ws-name {
    color: var(--fg-dim);
    font-size: 0.8rem;
    overflow-wrap: anywhere;
  }

  .count {
    color: var(--fg-dim);
    font-size: 0.7rem;
    opacity: 0.8;
    padding-left: 6px;
  }

  .done.warn {
    color: var(--yellow);
  }

  .done {
    color: var(--accent);
    font-size: 0.75rem;
    padding-right: 6px;
  }

  .error {
    background: rgba(220, 80, 80, 0.12);
    border-radius: 4px;
    color: #e06c75;
    padding: 8px;
  }

  .auth-alert {
    background: rgba(224, 175, 104, 0.12);
    border: 1px solid rgba(224, 175, 104, 0.4);
    border-radius: 6px;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
  }

  .auth-alert.is-error {
    background: rgba(220, 80, 80, 0.12);
    border-color: rgba(220, 80, 80, 0.45);
  }

  .auth-alert-head {
    color: var(--yellow);
    font-size: 0.85rem;
    font-weight: 600;
  }

  .auth-alert.is-error .auth-alert-head {
    color: #e06c75;
  }

  .auth-alert-detail {
    color: var(--fg);
    font-size: 0.8rem;
    line-height: 1.45;
    margin: 0;
  }

  .auth-alert-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .auth-alert-note {
    color: var(--fg-dim);
    font-size: 0.72rem;
    line-height: 1.4;
    margin: 0;
  }

  .footer {
    border-top: 1px solid var(--bg-light);
    display: flex;
    gap: 8px;
    justify-content: flex-end;
    padding: 10px 14px;
  }
</style>
