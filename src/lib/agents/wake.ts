import { terminalsStore } from '$lib/stores/terminals.svelte';
import { replayAutoResume } from '$lib/stores/triggers.svelte';
import { error as logError, info as logInfo } from '@tauri-apps/plugin-log';

/**
 * Headless single-tab wake (`mailink-wake-tab` from Rust).
 *
 *   • `resume` — the agent exited and the PTY is back at a shell prompt → replay auto-resume.
 *   • `init`   — retired (agents register automatically via SessionStart / x-maiterm-tab;
 *                maiTerm never types `/maiterm init` into a PTY). Logged and skipped.
 */
export type WakeAction = 'init' | 'resume';

/** Tabs with a wake already running. Concurrent calls for the same tab no-op. */
const inFlight = new Set<string>();

/** Run one wake. Resolves when the remedy has been delivered, not when the agent is ready —
 *  the caller watches registration for that. Concurrent calls for the same tab no-op. */
export async function wakeTab(tabId: string, action: WakeAction, _budgetMs: number): Promise<void> {
  if (inFlight.has(tabId)) return;
  const inst = terminalsStore.get(tabId);
  if (!inst) return; // no live PTY — nothing to wake (a suspended workspace is resumed first)
  if (action === 'init') {
    logInfo(`wake: skipping obsolete init for tab ${tabId.slice(0, 8)} — agents register automatically`);
    return;
  }
  inFlight.add(tabId);
  try {
    await replayAutoResume(tabId);
    logInfo(`wake: resume delivered to tab ${tabId.slice(0, 8)}`);
  } catch (e) {
    logError(`wake: resume failed for tab ${tabId.slice(0, 8)}: ${e}`);
  } finally {
    inFlight.delete(tabId);
  }
}
