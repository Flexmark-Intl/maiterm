/**
 * May maiTerm type this tab's resume command into its ssh session? Asked before every one.
 *
 * An agent can outlive the connection it ran on, and resuming its conversation then starts a
 * second beside it (src-tauri/src/commands/stale_agents.rs, which ends it first). So an unclear
 * answer is asked again, and in the end means no: a host too busy to answer is the last one that
 * should get another agent.
 */
import { endLeftoverAgent } from '$lib/tauri/commands';
import { dispatch } from '$lib/stores/notificationDispatch';
import { info as logInfo } from '@tauri-apps/plugin-log';

const RETRY_MS = [10_000, 30_000];
/** A resume that goes back INTO the multiplexer the agent is in. */
const MULTIPLEXER = /(^|[\s;&|(/])(tmux|screen|zellij)(\s|$)/;

export async function mayResumeOverSsh(tabId: string, tabName: string, sshCommand: string, resumeCommand: string): Promise<boolean> {
  for (let i = 0; ; i++) {
    const left = await endLeftoverAgent(sshCommand, tabId).catch(() => 'unsure' as const);
    if (left === 'clear' || left === 'unreachable') return true;
    if (left === 'kept') {
      if (MULTIPLEXER.test(resumeCommand)) return true;
      logInfo(`SSH resume: not resuming tab ${tabId} — its agent is still running in tmux, screen or zellij`);
      dispatch('Agent not resumed', `${tabName}: its agent is still running in tmux or screen on the server. Attach to it there.`, 'info', { tabId });
      return false;
    }
    if (i >= RETRY_MS.length) break;
    await new Promise(r => setTimeout(r, RETRY_MS[i]));
  }
  logInfo(`SSH resume: not resuming tab ${tabId} — could not confirm that its earlier agent has ended`);
  dispatch('Agent not resumed', `${tabName}: the server didn't confirm that the earlier agent has stopped, so a second one wasn't started. To try again, type exit in the tab, then right-click it and choose Replay Auto-Resume.`, 'error', { tabId });
  return false;
}
