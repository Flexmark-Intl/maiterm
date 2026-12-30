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
/** How long a resume, and the reconnect slot it is in, waits for the first answer. */
const FIRST_ANSWER_MS = 15_000;
/** A resume later than this looks for signs that the human is using the tab. */
const PROMPT_MS = 20_000;

/** tabId → the `MAITERM_LOGIN` of the last ssh maiTerm typed into it. */
const logins = new Map<string, string>();
/** tabId → its latest resume. A newer one (the tab dropped again) replaces one still waiting. */
const latest = new Map<string, object>();
/** tabId → its last check. One at a time: a check knows only the login it was started for, and
 *  must not still be looking when a later login's agent starts. */
const checks = new Map<string, Promise<boolean>>();

/** The login id for an ssh about to be typed into this tab: pass it to `buildSshCommand`. */
export function newLogin(tabId: string): string {
  const login = crypto.randomUUID().slice(0, 8);
  logins.set(tabId, login);
  return login;
}

/** False when the host gave no clear answer. 'kept' is an agent in tmux or screen, which the human
 *  set up to outlive the connection. */
function check(tabId: string, sshCommand: string, login: string | null): Promise<boolean> {
  const run = (checks.get(tabId) ?? Promise.resolve(true))
    .then(() => endLeftoverAgent(sshCommand, tabId, login))
    .then(left => left !== 'unsure', () => false);
  checks.set(tabId, run);
  void run.then(() => { if (checks.get(tabId) === run) checks.delete(tabId); });
  return run;
}

/**
 * `type` types the resume, now or (still waiting for the host) later. Resolves once it has typed,
 * or once it is left waiting. `onHost`: the tab's terminal is in the ssh session by now, rather
 * than at the local shell; a late resume is dropped if that changed, or if the human has typed
 * in the tab since: it is theirs then. `since`: when the wait for this resume began, if that was
 * before this call (not for an unbridged host: what was typed there may be its password).
 */
export async function resumeOverSsh(o: {
  tabId: string;
  ptyId: string;
  sshCommand: string;
  onHost: boolean;
  since?: number;
  type: () => Promise<unknown>;
}): Promise<void> {
  const mine = {};
  latest.set(o.tabId, mine);
  const since = o.since ?? Date.now();
  const login = o.onHost ? logins.get(o.tabId) ?? null : null;

  const finish = async () => {
    if (latest.get(o.tabId) !== mine) return;
    latest.delete(o.tabId);
    if (Date.now() - since > PROMPT_MS) {
      const typed = terminalsStore.getLastTakeoverInputAt(o.tabId);
      const atLocalPrompt = (await getPtyForegroundJob(o.ptyId).catch(() => null))?.shell_at_prompt;
      if ((typed !== undefined && typed >= since) || atLocalPrompt !== !o.onHost) {
        logInfo(`SSH resume: tab ${o.tabId} was used or lost its ssh while its host was asked, leaving it`);
        return;
      }
    }
    await o.type();
  };

  // An ssh maiTerm didn't type (or typed before this window reloaded) has no known login, so an
  // agent of its own couldn't be told from a leftover: nothing is ended.
  if (o.onHost && !login) return finish();

  const first = check(o.tabId, o.sshCommand, login);
  if (await Promise.race([first, new Promise<boolean>(r => setTimeout(() => r(false), FIRST_ANSWER_MS))])) return finish();
  void (async () => {
    let clear = await first;
    for (const ms of RETRY_MS) {
      if (clear) break;
      await new Promise(r => setTimeout(r, ms * (0.8 + Math.random() * 0.4)));
      if (latest.get(o.tabId) !== mine) return;
      clear = await check(o.tabId, o.sshCommand, login);
    }
    await finish();
  })().catch(e => logInfo(`SSH resume: tab ${o.tabId} failed: ${e}`));
}
