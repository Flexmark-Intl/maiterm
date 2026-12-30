/**
 * Before maiTerm types a tab's resume command into ssh: end what is left there of the tab's agent.
 *
 * An agent can outlive the connection it ran on, and resuming its conversation then starts a
 * second beside it (src-tauri/src/commands/stale_agents.rs, which ends it first).
 *
 * Nothing here ever asks the human anything: with hundreds of tabs, one question per tab is worse
 * than a rare second agent. A host that gives no clear answer is asked again for a few minutes,
 * quietly and without holding up the other tabs, and then the tab is resumed anyway: by then an
 * agent whose connection died has usually gone by itself.
 */
import { endLeftoverAgent, getPtyForegroundJob } from '$lib/tauri/commands';
import { terminalsStore } from '$lib/stores/terminals.svelte';
import { info as logInfo } from '@tauri-apps/plugin-log';

const RETRY_MS = [10_000, 20_000, 40_000, 60_000, 60_000];

/** tabId → its latest resume. A newer one (the tab dropped again) replaces one still waiting. */
const latest = new Map<string, object>();

/**
 * `type` types the resume, now or (still waiting for the host) later. Resolves once it has typed,
 * or once it is left waiting. `onHost`: the tab's terminal is in the ssh session by now, rather
 * than at the local shell; a late resume is dropped if that changed, or if the human has typed
 * in the tab since: it is theirs then.
 */
export async function resumeOverSsh(o: {
  tabId: string;
  ptyId: string;
  sshCommand: string;
  onHost: boolean;
  type: () => Promise<unknown>;
}): Promise<void> {
  const mine = {};
  latest.set(o.tabId, mine);
  const since = Date.now();
  // 'kept' is one in tmux or screen, which the human set up to outlive the connection.
  const clear = async () => (await endLeftoverAgent(o.sshCommand, o.tabId).catch(() => 'unsure')) !== 'unsure';

  if (await clear()) {
    if (latest.get(o.tabId) !== mine) return;
    latest.delete(o.tabId);
    await o.type();
    return;
  }
  void (async () => {
    for (const ms of RETRY_MS) {
      await new Promise(r => setTimeout(r, ms));
      if (latest.get(o.tabId) !== mine) return;
      if (await clear()) break;
    }
    if (latest.get(o.tabId) !== mine) return;
    latest.delete(o.tabId);
    const typed = terminalsStore.getLastTakeoverInputAt(o.tabId);
    const atLocalPrompt = (await getPtyForegroundJob(o.ptyId).catch(() => null))?.shell_at_prompt;
    if ((typed !== undefined && typed >= since) || atLocalPrompt !== !o.onHost) {
      logInfo(`SSH resume: tab ${o.tabId} was used or lost its ssh while its host was asked, leaving it`);
      return;
    }
    await o.type();
  })().catch(e => logInfo(`SSH resume: tab ${o.tabId} failed: ${e}`));
}
