import type { Tab } from '$lib/tauri/types';

/** What a tab leaves behind when it is closed for good. */
export interface ClosedTabSteps {
  /** End its 1:1 bridge and its place in a mesh, so no partner stays bridged to a ghost. */
  leaveAgents(tabId: string): void;
  /** Give its unfinished tasks back to the project. */
  releaseTasks(tabId: string): void;
  /** Say that its pending follow-ups went with it. */
  logFollowUps(tab: Tab): void;
  /** Answer the agent still waiting on a diff nobody accepted. */
  rejectDiff(requestId: string): void;
  /** Keep its notes as a workspace note; null when the human switched that off. */
  keepNotes: ((content: string, mode: string | null) => Promise<void>) | null;
}

/** Every way of closing a tab for good runs this: one tab, or a whole pane with its tabs. The
 *  pane path once had its own shorter list, and the last tab of a split pane lost its notes. */
export async function settleClosedTab(tab: Tab, steps: ClosedTabSteps): Promise<void> {
  steps.leaveAgents(tab.id);
  steps.releaseTasks(tab.id);
  steps.logFollowUps(tab);
  if (tab.tab_type === 'diff' && tab.diff_context?.request_id) steps.rejectDiff(tab.diff_context.request_id);
  if (steps.keepNotes && tab.notes?.trim()) await steps.keepNotes(tab.notes, tab.notes_mode ?? null);
}
