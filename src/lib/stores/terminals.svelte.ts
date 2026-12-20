import type { Terminal } from '@xterm/xterm';
import { setTabScrollback, killTerminal, serializeTerminal, searchTerminal, clearTerminalScrollback, saveTerminalScrollback } from '$lib/tauri/commands';
import { error as logError } from '@tauri-apps/plugin-log';
import { getCompiledTitlePatterns } from '$lib/utils/promptPattern';
import { preferencesStore } from '$lib/stores/preferences.svelte';

/**
 * Per-terminal state collected from OSC escape sequences.
 *
 * Supported:
 *   OSC 0/2 — title (shown in tab)
 *   OSC 7   — cwd   (used for split cloning)
 *
 * Future candidates:
 *   OSC 9   — desktop notification when a command finishes
 *   OSC 133 — shell integration (prompt/command boundaries)
 */
export interface OscState {
  title: string | null;
  cwd: string | null;
  /** Hostname from the OSC 7 URL — used to distinguish local vs remote cwd. */
  cwdHost: string | null;
  /** Remote cwd extracted from title via prompt pattern matching. */
  promptCwd: string | null;
}

interface TerminalInstance {
  terminal: Terminal;
  ptyId: string;
  workspaceId: string;
  paneId: string;
  tabId: string;
  /** ms epoch when this PTY was spawned (0 when reattached after reload or cross-window move). */
  registeredAt: number;
  osc: OscState;
}

export interface SplitContext {
  cwd: string | null;
  sshCommand: string | null;
  remoteCwd: string | null;
  /** When true, fire auto-resume command even though this is a split context (used by reload tab). */
  fireAutoResume?: boolean;
  /** One-shot command typed once the shell (or the ssh hop and its bridge) is ready, INSTEAD of
   *  the tab's auto-resume command. Never persisted: a shared workspace's first launch
   *  (docs/workspace-share.md §5) must not become what every later restart replays. */
  launchCommand?: string;
  /** If output within `withinMs` of the launch matches `pattern`, type `command` instead — a
   *  remote fork of a session the receiver can't read falls back to a fresh agent (§5). */
  launchFallback?: { pattern: RegExp; command: string; withinMs: number };
}

function createTerminalsStore() {
  let instances = $state<Map<string, TerminalInstance>>(new Map());
  /** Bumped on register/unregister so external $derived can track instance set changes. */
  let instanceVersion = $state(0);
  let searchVisibleFor = $state<string | null>(null);
  let canvasTabs = $state(new Set<string>());
  let _shuttingDown = false;
  const splitContexts = new Map<string, SplitContext>();
  // PTY IDs that should NOT be killed on component destroy (e.g. tab moving between workspaces)
  const preservedPtyIds = new Set<string>();
  // PTY IDs found still alive in the Rust registry at load time (window reload,
  // not a full app restart). A tab whose persisted pty_id is in here reattaches
  // to the running PTY instead of respawning. Consumed when the tab registers.
  const reattachPtyIds = new Set<string>();
  // The same load-time snapshot, never consumed: "this shell was already running when
  // this webview loaded", which outlives the tab registering (docs/stack.md §5).
  const liveAtLoadPtyIds = new Set<string>();
  // PTY IDs of tabs that arrived from another window still running (see markMovedIn).
  const movedInPtyIds = new Set<string>();
  // Listeners notified when any terminal's OSC state changes
  const oscListeners = new Set<(tabId: string, osc: OscState) => void>();
  // Dirty tracking: tabs that have received PTY output since last auto-save.
  // Prevents pointless serialization of idle terminals, which creates large
  // temporary strings that pressure the GC (81 terminals × ~300KB = 24MB/cycle).
  const dirtyTabs = new Set<string>();
  // Last raw PTY output per tab (ms epoch), stamped on every chunk — including TUI
  // spinner/redraw frames that activityStore deliberately filters out. Non-reactive:
  // consumers poll it (e.g. mesh setup waits for output quiescence before injecting
  // a command, so a paste can't land mid-compaction or mid-dialog-transition).
  const lastOutputAt = new Map<string, number>();
  // Last HUMAN keyboard input per tab (ms epoch), stamped from the xterm onData path
  // only — programmatic injections (mesh, composer, Overlord) write to the PTY directly
  // and never touch this. The Overlord engine uses it to abort an in-flight ritual the
  // moment the human types into the target tab (docs/overlord.md §7).
  const lastUserInputAt = new Map<string, number>();
  // The same, minus keystrokes that answered an agent's permission prompt. Answering a
  // prompt is not taking the conversation over: the agent's turn carries on, and a
  // ritual that aborted on it (§7 says a prompt PAUSES a ritual) died mid-step with the
  // agent still working — the checkpoint did all its prep and never typed /compact.
  const lastTakeoverInputAt = new Map<string, number>();
  // Tabs whose PTY is being spawned — treated as "active" by the tab grouping
  // logic so they don't flash into the suspended group before registration.
  let spawningTabs = $state(new Set<string>());
  // Tabs just restored from the archive. restoreArchivedTab gives them a
  // deliberate placement (next to the active tab), so the active-group
  // promotion effect in TerminalTabs must NOT yank them to the group boundary
  // on their first live transition. One-shot: consumed the first time the tab
  // goes live (unlike suspend→resume, which should still be promoted).
  const restoredFromArchive = new Set<string>();
  // Tabs woken programmatically whose existing strip position must stay put
  // (Move project's suspend→wake cycle, workspace resume). One-shot: consumed
  // when the tab goes live, cleared on teardown if it never mounted a tab strip,
  // and cleared if a restore batch is cancelled before activating the tab.
  const preserveOrderOnWake = new Set<string>();
  // Resolvers parked by waitForRegister(), fired the moment the tab registers.
  const registerWaiters = new Map<string, Set<() => void>>();

  function emitOscChange(tabId: string, osc: OscState) {
    for (const fn of oscListeners) fn(tabId, osc);
  }

  return {
    get instances() { return instances; },
    get shuttingDown() { return _shuttingDown; },
    /** Another window is ending the process (`app-shutting-down`): this window's shells are
     *  about to die too, and their pty-close must not close tabs. */
    markShuttingDown() { _shuttingDown = true; },
    get searchVisibleFor() { return searchVisibleFor; },
    isCanvasRenderer(tabId: string) { return canvasTabs.has(tabId); },
    markDirty(tabId: string) { dirtyTabs.add(tabId); lastOutputAt.set(tabId, Date.now()); },
    /** ms epoch of the tab's last raw PTY output, or undefined if none seen. */
    getLastOutputAt(tabId: string): number | undefined { return lastOutputAt.get(tabId); },
    /** Stamp human keyboard input (called from TerminalPane's onData only).
     *  `answeringPrompt`: a permission dialog may be on screen and this key answers it. */
    noteUserInput(tabId: string, answeringPrompt = false) {
      const now = Date.now();
      lastUserInputAt.set(tabId, now);
      if (!answeringPrompt) lastTakeoverInputAt.set(tabId, now);
    },
    /** ms epoch of the tab's last human keystroke, or undefined if none seen. */
    getLastUserInputAt(tabId: string): number | undefined { return lastUserInputAt.get(tabId); },
    /** Last human keystroke that was NOT answering a permission prompt. */
    getLastTakeoverInputAt(tabId: string): number | undefined { return lastTakeoverInputAt.get(tabId); },
    isDirty(tabId: string) { return dirtyTabs.has(tabId); },
    clearDirty(tabId: string) { dirtyTabs.delete(tabId); },
    markSpawning(tabId: string) { spawningTabs = new Set(spawningTabs).add(tabId); },
    isSpawning(tabId: string) { return spawningTabs.has(tabId); },
    markRestoredFromArchive(tabId: string) { restoredFromArchive.add(tabId); },
    consumeRestoredFromArchive(tabId: string): boolean { return restoredFromArchive.delete(tabId); },
    markPreserveOrderOnWake(tabId: string) { preserveOrderOnWake.add(tabId); },
    consumePreserveOrderOnWake(tabId: string): boolean { return preserveOrderOnWake.delete(tabId); },
    clearPreserveOrderOnWake(tabId: string) { preserveOrderOnWake.delete(tabId); },
    canvasRendererLoaded(tabId: string) { canvasTabs = new Set(canvasTabs).add(tabId); },
    canvasRendererUnloaded(tabId: string) { const s = new Set(canvasTabs); s.delete(tabId); canvasTabs = s; },

    preservePty(ptyId: string) {
      preservedPtyIds.add(ptyId);
    },

    /** Seed the set of backend-alive PTY IDs (from listLivePtys at load). */
    seedReattachPtyIds(ptyIds: string[]) {
      reattachPtyIds.clear();
      liveAtLoadPtyIds.clear();
      for (const id of ptyIds) { reattachPtyIds.add(id); liveAtLoadPtyIds.add(id); }
    },

    /** PTYs that arrived live from ANOTHER window (a tab or workspace moved here), so their
     *  panes reattach instead of spawning. Consumed when the tab registers.
     *  Also taken OUT of the reload set: the load-time seed is every live PTY in the app,
     *  not just this window's, so a window opened or reloaded while another window's tab
     *  was running still holds that tab's id — and would read its arrival as a reload. */
    markMovedIn(ptyIds: string[]) {
      for (const id of ptyIds) {
        reattachPtyIds.delete(id);
        movedInPtyIds.add(id);
      }
    },

    /** The PTY was alive in Rust when this webview loaded — a window reload, not a launch. */
    wasLiveAtLoad(ptyId: string | null | undefined): boolean {
      return !!ptyId && liveAtLoadPtyIds.has(ptyId);
    },

    /** Reattach eligibility of either kind: a reload's or a move's. */
    canReattach(ptyId: string | null | undefined): boolean {
      return !!ptyId && (reattachPtyIds.has(ptyId) || movedInPtyIds.has(ptyId));
    },

    /** True if this persisted pty_id is still alive in the backend (reload). */
    shouldReattach(ptyId: string | null | undefined): boolean {
      return !!ptyId && reattachPtyIds.has(ptyId);
    },

    consumePreserve(ptyId: string): boolean {
      return preservedPtyIds.delete(ptyId);
    },

    setSplitContext(tabId: string, ctx: SplitContext) {
      splitContexts.set(tabId, ctx);
    },

    /** Read a pending split context WITHOUT consuming it — the spawning pane still needs it. */
    peekSplitContext(tabId: string): SplitContext | undefined {
      return splitContexts.get(tabId);
    },

    consumeSplitContext(tabId: string): SplitContext | undefined {
      const ctx = splitContexts.get(tabId);
      if (ctx) splitContexts.delete(tabId);
      return ctx;
    },

    hasSplitContext(tabId: string): boolean {
      return splitContexts.has(tabId);
    },

    register(
      tabId: string,
      terminal: Terminal,
      ptyId: string,
      workspaceId: string,
      paneId: string
    ) {
      const wasExisting = reattachPtyIds.has(ptyId) || movedInPtyIds.has(ptyId);
      const prev = instances.get(tabId);
      const registeredAt = prev?.ptyId === ptyId
        ? prev.registeredAt
        : wasExisting ? 0 : Date.now();
      instances = new Map(instances);
      instances.set(tabId, {
        terminal, ptyId,
        workspaceId, paneId, tabId,
        registeredAt,
        osc: { title: null, cwd: null, cwdHost: null, promptCwd: null },
      });
      // This PTY is now live in the frontend — consume any reattach eligibility
      // so a later remount (split/move) can't try to reattach a stale ID.
      reattachPtyIds.delete(ptyId);
      movedInPtyIds.delete(ptyId);
      if (spawningTabs.has(tabId)) {
        const s = new Set(spawningTabs);
        s.delete(tabId);
        spawningTabs = s;
      }
      instanceVersion++;
      const waiters = registerWaiters.get(tabId);
      if (waiters) {
        registerWaiters.delete(tabId);
        for (const wake of waiters) wake();
      }
    },

    /**
     * Resolves once the tab has registered (PTY spawned or reattached), or after
     * `timeoutMs` so one wedged tab can't stall a queue. Event-driven rather than
     * polled: WKWebView throttles timers to ~1 s while the window is occluded
     * (display sleep, lock screen), which turned a 50 ms poll into a multi-second
     * wait per tab during a session restore.
     */
    waitForRegister(tabId: string, timeoutMs: number): Promise<void> {
      if (instances.has(tabId)) return Promise.resolve();
      return new Promise<void>((resolve) => {
        let set = registerWaiters.get(tabId);
        if (!set) {
          set = new Set();
          registerWaiters.set(tabId, set);
        }
        const waiters = set;
        const wake = () => {
          clearTimeout(timer);
          resolve();
        };
        const timer = setTimeout(() => {
          waiters.delete(wake);
          if (waiters.size === 0 && registerWaiters.get(tabId) === waiters) registerWaiters.delete(tabId);
          resolve();
        }, timeoutMs);
        waiters.add(wake);
      });
    },

    unregister(tabId: string) {
      const next = new Map(instances);
      const wasRegistered = next.delete(tabId);
      instances = next;
      lastOutputAt.delete(tabId);
      if (wasRegistered) {
        // A tab woken in a background workspace whose TerminalTabs never mounted
        // would otherwise carry its one-shot wake marker into a later manual
        // suspend→resume cycle. Only clear when a live instance is actually
        // tearing down so a redundant onDestroy after suspendTab cannot wipe a
        // freshly queued wake marker.
        restoredFromArchive.delete(tabId);
        preserveOrderOnWake.delete(tabId);
      }
      instanceVersion++;
    },

    updateTabLocation(tabId: string, workspaceId: string, paneId: string) {
      const instance = instances.get(tabId);
      if (!instance) return;
      instance.workspaceId = workspaceId;
      instance.paneId = paneId;
      instances = new Map(instances);
    },

    get(tabId: string): TerminalInstance | undefined {
      return instances.get(tabId);
    },

    /** Reactive version counter — read this in $derived to track register/unregister. */
    get instanceVersion() { return instanceVersion; },

    /** Diagnostic snapshot of internal map/set sizes (for getDiagnostics). */
    getInternalSizes() {
      return {
        instances: instances.size,
        canvas_renderer_tabs: canvasTabs.size,
        spawning_tabs: spawningTabs.size,
        restored_from_archive: restoredFromArchive.size,
        preserve_order_on_wake: preserveOrderOnWake.size,
        split_contexts: splitContexts.size,
        preserved_pty_ids: preservedPtyIds.size,
        osc_listeners: oscListeners.size,
        dirty_tabs: dirtyTabs.size,
      };
    },

    // --- OSC state ---

    updateOsc(tabId: string, patch: Partial<OscState>) {
      const instance = instances.get(tabId);
      if (!instance) return;
      // Auto-derive promptCwd from title via prompt patterns (with \p optional,
      // since terminal titles omit the prompt character)
      if (patch.title) {
        const patterns = getCompiledTitlePatterns(preferencesStore.promptPatterns);
        for (const re of patterns) {
          const m = patch.title.match(re);
          if (m?.[1]) { patch.promptCwd = m[1].trim(); break; }
        }
      }
      Object.assign(instance.osc, patch);
      emitOscChange(tabId, instance.osc);
    },

    getOsc(tabId: string): OscState | undefined {
      return instances.get(tabId)?.osc;
    },

    onOscChange(fn: (tabId: string, osc: OscState) => void): () => void {
      oscListeners.add(fn);
      return () => oscListeners.delete(fn);
    },

    // --- terminal actions ---

    focusTerminal(tabId: string) {
      const instance = instances.get(tabId);
      if (instance) {
        instance.terminal.focus();
      }
    },

    async clearTerminal(tabId: string) {
      const instance = instances.get(tabId);
      if (!instance) return;
      // Clear the Rust alacritty_terminal scrollback buffer.
      // The command emits a fresh frame so xterm.js updates automatically.
      try {
        await clearTerminalScrollback(instance.ptyId);
        // Persist the cleared state so auto-save doesn't re-save stale content
        await saveTerminalScrollback(instance.ptyId, instance.tabId);
      } catch { /* terminal may have been killed */ }
      dirtyTabs.delete(tabId);
    },

    showSearch(tabId: string) {
      searchVisibleFor = tabId;
    },

    hideSearch(tabId: string) {
      if (searchVisibleFor === tabId) {
        searchVisibleFor = null;
      }
      const instance = instances.get(tabId);
      if (instance) {
        instance.terminal.focus();
      }
    },

    toggleSearch(tabId: string) {
      if (searchVisibleFor === tabId) {
        this.hideSearch(tabId);
      } else {
        this.showSearch(tabId);
      }
    },

    async findNext(tabId: string, query: string) {
      const instance = instances.get(tabId);
      if (instance && query) {
        try {
          await searchTerminal(instance.ptyId, query, false);
        } catch { /* terminal may have been killed */ }
      }
    },

    async findPrevious(tabId: string, query: string) {
      const instance = instances.get(tabId);
      if (instance && query) {
        try {
          await searchTerminal(instance.ptyId, query, false);
        } catch { /* terminal may have been killed */ }
      }
    },

    async killAllTerminals(): Promise<void> {
      const ptyIds = [...instances.values()].map(i => i.ptyId);
      await Promise.allSettled(
        ptyIds.map(id => killTerminal(id).catch(e => logError(`killAll: ${id} failed: ${e}`)))
      );
    },

    async saveAllScrollback(): Promise<void> {
      _shuttingDown = true;

      // Serialize all terminals via Rust backend
      const saves: Promise<void>[] = [];
      for (const [tabId, instance] of instances) {
        saves.push(
          (async () => {
            try {
              await saveTerminalScrollback(instance.ptyId, instance.tabId);
            } catch (e) {
              logError(`saveAllScrollback: FAILED ${tabId} - ${e}`);
            }
          })()
        );
      }

      const results = await Promise.allSettled(saves);
      for (const r of results) {
        if (r.status === 'rejected') logError(`Failed to save scrollback: ${r.reason}`);
      }
    }
  };
}

export const terminalsStore = createTerminalsStore();
