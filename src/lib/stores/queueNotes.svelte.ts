/** maiLink 0.32 (docs/mailink-protocol.md §13.6): publishes this window's auto-continue reasons
 *  ("Paused: …", "Queue finished. …") to Rust, which serves them as `Chat.queueNote`. The reason
 *  lives only in `autoContinueStore`, in memory, so — the §13.1 rule — the frontend publishes and
 *  Rust serves the last one; the phone never waits on a webview that may be asleep.
 *
 *  Tracks the reasons map alone (replaced on every change), never the workspaces: the tab walk
 *  runs once per reason change, not on every workspace edit (CLAUDE.md: tab-walking readers). */
import { untrack } from 'svelte';
import { warn as logWarn } from '@tauri-apps/plugin-log';
import * as commands from '$lib/tauri/commands';
import { autoContinueStore } from './autoContinue.svelte';
import { workspacesStore } from './workspaces.svelte';

/** Start publishing; returns the stop function. */
export function startQueueNotePublisher(): () => void {
  let last: string | null = null;
  return $effect.root(() => {
    $effect(() => {
      // Any lookup reads the reasons map, which is all this effect depends on.
      autoContinueStore.reasonFor('');
      untrack(() => {
        const notes: Record<string, string> = {};
        for (const ws of workspacesStore.workspaces) {
          for (const pane of ws.panes) {
            for (const tab of pane.tabs) {
              const note = autoContinueStore.reasonFor(tab.id);
              if (note) notes[tab.id] = note;
            }
          }
        }
        const key = JSON.stringify(notes);
        if (key === last) return;
        last = key;
        commands.publishQueueNotes(notes).catch((e) => logWarn(`queue notes publish failed: ${e}`));
      });
    });
  });
}
