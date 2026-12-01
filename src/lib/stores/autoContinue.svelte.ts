/** Auto-continue (docs/tasks-run-order.md §6.3): each time a tab's agent ends a turn with
 *  nothing Active, hand it the next task in its list, up to the stop line the human placed.
 *  When a workstream has nothing left to start, its `Review: agent` rows get one review pass
 *  first.
 *
 *  Driven by the turn ending (`agent-hook-stop`), never by the agent merely being idle: a tab
 *  left switched on does nothing at launch until a real turn ends, and an `idle_prompt`
 *  notification (which also reads as idle) is not a turn end. A failed turn (`error`: an API
 *  error, a usage limit) and one a background subagent's dialog still holds (`gate_held`) do
 *  not advance either.
 *
 *  Each window runs its own copy and acts only for tabs it holds — hook events broadcast to
 *  every window. */
import { info as logInfo } from '@tauri-apps/plugin-log';
import { countedListen as listen } from '$lib/utils/listenCounter';
import type { UnlistenFn } from '@tauri-apps/api/event';
import type { Task, Workspace } from '$lib/tauri/types';
import { tasksStore } from './tasks.svelte';
import { workspacesStore } from './workspaces.svelte';
import { overlordStore } from './overlord.svelte';
import { dispatch } from './notificationDispatch';
import { effectiveStatus } from '$lib/tasks/model';
import { isRunnable, nextRunnable, placeInScope, runnableBeforeStop, runOrder, runScope, scopeAt } from '$lib/tasks/runOrder';
import { isStripHidden } from '$lib/workspace/hiddenTabs';
import { needsCheck } from '$lib/tasks/reviewer';

interface Place {
  ws: Workspace;
  tabName: string;
}

function createAutoContinueStore() {
  /** Why a tab's queue is paused or has stopped, shown in its panel. Cleared on the next
   *  advance or when the switch is turned on again. */
  let reasons = $state<Map<string, string>>(new Map());
  /** A turn has started since the last advance. One advance per turn: hook events can arrive
   *  twice, and a second stop for the same turn must not start a second task. */
  const armed = new Map<string, boolean>();
  /** `Review: agent` rows already sent for review in this run, so a later turn end does not
   *  ask again for the same rows while the agent is still on them. */
  const reviewAsked = new Map<string, Set<string>>();
  /** The task whose notice is HELD (a draft or a dialog in the way) and not yet typed. Its row
   *  stays To-do until then, so this is what stops a second advance — the switch flipped off
   *  and on, a turn ending before the 2 s typing guard lets it through — from sending the same
   *  task again. Cleared only by the notice's own outcome, typed or dropped: the notice is
   *  still queued in Rust whatever the switch does meanwhile. */
  const pending = new Map<string, string>();
  /** Tabs whose LAST hand-off was a review notice: the one turn end after it may wait for
   *  reviewers still running in the background (Claude ends that turn with them working).
   *  One wait, not open-ended — a row the agent never settles must not keep the queue on
   *  forever. A task hand-off clears it: by the run's end those reviewers have had their
   *  turns, and whatever is still in review is reported, not waited on. */
  const reviewJustSent = new Set<string>();
  /** Bumped when rows are asked, so the watcher below starts tracking them. */
  let askedVersion = $state(0);
  const unlisten: UnlistenFn[] = [];

  function setReason(tabId: string, text: string | null) {
    const next = new Map(reasons);
    if (text) next.set(tabId, text);
    else next.delete(tabId);
    reasons = next;
  }

  function placeOf(tabId: string): Place | null {
    for (const ws of workspacesStore.workspaces) {
      for (const pane of ws.panes) {
        const tab = pane.tabs.find((t) => t.id === tabId);
        if (tab) {
          // Never a Hive or a service tab, and never inside a parked workspace.
          if (isStripHidden(tab) || ws.suspended) return null;
          return { ws, tabName: tab.name };
        }
      }
    }
    return null;
  }

  function tabState(tabId: string, ws: Workspace) {
    const all = tasksStore.forWorkspace(ws.id);
    const mine = all.filter((t) => t.tab_id === tabId);
    const parked = workspacesStore.parkedTaskIds;
    const order = runOrder(mine, tasksStore.workstreams(ws.id));
    const { stopAfter, stopScope } = workspacesStore.autoContinueOf(tabId);
    // The run is what the line covered when the human drew it (§6.6), in today's order.
    const scope = runScope(order, stopAfter, stopScope);
    const line = !!stopAfter && (stopScope.length > 0 || order.some((t) => t.id === stopAfter));
    return { all, mine, parked, order, scope, line };
  }

  const isAgentReview = (t: Task) => t.status === 'review' && (t.reviewer ?? '') === 'agent';

  function nextNotice(t: Task, left: number, line: boolean): string {
    return (
      `⟦QUEUE⟧ Next in your task list: "${t.title}" (task id ${t.id}). I'm moving it to Active.` +
      (t.detail ? `\n\n${t.detail}\n\n` : ' ') +
      `Keep its status current with the maiTerm task tools. When it's finished, mark it done, or ` +
      `move it to review (reviewer "agent") to check it yourself with a fresh reviewer. If only ` +
      `your human can judge it, mark it done with reviewer "human": it is flagged for them to ` +
      `check and the queue moves on. ` +
      (left > 0
        ? `${left} more ${line ? 'before the stop line' : 'after this'}.`
        : line ? 'This is the last one before the stop line.' : 'This is the last one in the list.')
    );
  }

  /** `more`: something else is left to start in this run, so the agent should not sit idle
   *  while its reviewers work (docs/tasks-run-order.md §7): commit, start them in the
   *  background, end the turn, and the turn end hands it the next task. */
  function reviewNotice(name: string | null, rows: Task[], more: boolean): string {
    const list = rows.map((t) => `- "${t.title}" (task id ${t.id})`).join('\n');
    return (
      `⟦REVIEW⟧ ${name ? `The workstream "${name}" is` : 'Your loose tasks are'} finished. Review ` +
      `these with a reviewer that hasn't seen the work (in Claude, run reviewer subagents, in ` +
      `parallel where you can):\n${list}\n\n` +
      (more
        ? `Commit this work first, then start the reviewers in the background against that commit ` +
          `and end your turn: I'll hand you the next task while they run. When they report, ` +
          `record each result as below.\n\n`
        : '') +
      `For each one, record what the review found as a note on the task, then mark it done, ` +
      `send it back to todo with the fix to make, or mark it done with reviewer "human" if only ` +
      `your human can judge it (it is flagged for them to check). Fix what you can before moving on.`
    );
  }

  /** Decide and act for one tab: pause, review a finished workstream, start the next task,
   *  or stop. */
  async function advance(tabId: string): Promise<void> {
    const ac = workspacesStore.autoContinueOf(tabId);
    if (!ac.on) return;
    const place = placeOf(tabId);
    if (!place) return;
    const s = tabState(tabId, place.ws);

    // An asked row stays asked only while it is in `Review: agent`; the watcher in `init`
    // drops it the moment any writer moves it out, so a row that comes back gets a fresh pass.
    // Loops are stopped by `settleReviewer` (a second agent review becomes a decision card).

    const held = pending.get(tabId);
    if (held) {
      const t = s.all.find((x) => x.id === held);
      setReason(tabId, `Waiting to hand the agent “${t?.title ?? 'the next task'}”: it goes in once the agent's input box is free.`);
      return;
    }

    const active = s.mine.find((t) => effectiveStatus(t, s.all, s.parked) === 'active');
    if (active) {
      setReason(tabId, `Paused: the agent stopped with “${active.title}” still Active.`);
      return;
    }

    // A workstream with nothing left to start in this run gets its review pass first.
    const asked = reviewAsked.get(tabId) ?? new Set<string>();
    const streamKeys = [...new Set(s.scope.map((t) => t.workstream_id ?? null))];
    for (const key of streamKeys) {
      const inStream = s.scope.filter((t) => (t.workstream_id ?? null) === key);
      const startable = inStream.some((t) => isRunnable(t, s.all, s.parked));
      const toReview = inStream.filter((t) => isAgentReview(t) && !asked.has(t.id));
      if (startable || !toReview.length) continue;
      const name = key ? (tasksStore.workstream(place.ws.id, key)?.name ?? null) : null;
      // Claimed BEFORE the await, both of them. The agent's review turn can start (and re-arm)
      // while the delivery is still resolving — with the maiterm-tab mod it always has — so
      // disarming afterwards would swallow that turn's end and stall the queue. And a second
      // stop for the same turn arriving mid-await must find these rows already asked.
      armed.set(tabId, false);
      for (const t of toReview) asked.add(t.id);
      reviewAsked.set(tabId, asked);
      askedVersion++;
      const forget = () => { for (const t of toReview) reviewAsked.get(tabId)?.delete(t.id); };
      const ok = await overlordStore.tellTab(tabId, reviewNotice(name, toReview, !!nextRunnable(s.scope, null, s.all, s.parked)), 'auto_continue_review', () => {
        // Held, then dropped undelivered: these rows were never asked after all.
        forget();
        void stop(tabId, 'Stopped: the review request waited too long to be typed and was dropped.');
      });
      if (!ok) {
        forget();
        return stop(tabId, 'Stopped: the review notice could not reach the agent.');
      }
      reviewJustSent.add(tabId);
      setReason(tabId, null);
      logInfo(`auto-continue: review pass for ${toReview.length} task(s) on ${tabId.slice(0, 8)}`);
      return;
    }

    const next = nextRunnable(s.scope, null, s.all, s.parked);
    if (next) {
      const left = runnableBeforeStop(s.scope, null, s.all, s.parked) - 1;
      armed.set(tabId, false);
      reviewJustSent.delete(tabId);
      // Claimed before the await, like `armed`: the outcome callbacks can run before it resolves.
      pending.set(tabId, next.id);
      const r = await overlordStore.queueTask(next.id, nextNotice(next, left, s.line), {
        typed: () => {
          if (pending.get(tabId) === next.id) pending.delete(tabId);
          setReason(tabId, null);
        },
        dropped: () => {
          if (pending.get(tabId) === next.id) pending.delete(tabId);
          if (workspacesStore.autoContinueOf(tabId).on) void stop(tabId, 'Stopped: the next task waited too long to be typed and was dropped.');
        },
      });
      // Delivered: the row is Active now, which is what holds the queue from here.
      if (r !== 'held' && pending.get(tabId) === next.id) pending.delete(tabId);
      if (r === 'refused') return stop(tabId, 'Stopped: the agent in this tab could not be reached.');
      // Held (a draft or a dialog in the way): the row stays To-do until it is typed.
      setReason(tabId, r === 'held' ? `Waiting to hand the agent “${next.title}”: it goes in once the agent's input box is free.` : null);
      logInfo(`auto-continue: started ${next.id.slice(0, 8)} on ${tabId.slice(0, 8)}`);
      return;
    }

    // A review pass still running. Claude runs reviewer subagents in the background and ends
    // its turn while they work (seen live 2026-11-29), so the turn end right after the review
    // notice is not the review's end: wait that once, and finish at the next turn end.
    const reviewing = s.scope.filter((t) => isAgentReview(t) && asked.has(t.id)).length;
    if (reviewing && reviewJustSent.has(tabId)) {
      reviewJustSent.delete(tabId);
      setReason(tabId, `Waiting for the agent's review of ${reviewing} task${reviewing === 1 ? '' : 's'}.`);
      return;
    }

    const forYou = s.scope.filter(needsCheck).length;
    const agentLeft = s.scope.filter(isAgentReview).length;
    const tail =
      (forYou ? ` ${forYou} for you to check.` : '') +
      (agentLeft ? ` ${agentLeft} still in the agent's review.` : '');
    await stop(tabId, (s.line ? 'Stopped at your line.' : 'Queue finished.') + tail, true);
  }

  async function stop(tabId: string, why: string, finished = false): Promise<void> {
    reviewAsked.delete(tabId);
    reviewJustSent.delete(tabId);
    await workspacesStore.setAutoContinue(tabId, false, null);
    setReason(tabId, `${why} Auto-continue is off.`);
    // Through dispatch with the tab as source, so a muted tab stays quiet (docs/mute.md).
    void dispatch(finished ? 'Task queue finished' : 'Task queue stopped', why, finished ? 'success' : 'info', { tabId });
    // The phone's doorbell (maiLink 0.32, kind `queue`); Rust skips a muted tab.
    void import('$lib/tauri/commands').then((c) => c.mailinkRingQueueStopped(tabId)).catch(() => {});
  }

  return {
    /** Why this tab's queue is paused or stopped, if it is. */
    reasonFor(tabId: string): string | null {
      return reasons.get(tabId) ?? null;
    },

    /** The panel's switch. Turning it on at an idle agent with nothing Active starts the
     *  first task now — no turn end is coming to do it. */
    async setOn(tabId: string, on: boolean, agentIdle: boolean) {
      const { stopAfter, stopScope } = workspacesStore.autoContinueOf(tabId);
      await workspacesStore.setAutoContinue(tabId, on, stopAfter, stopScope);
      setReason(tabId, null);
      reviewAsked.delete(tabId);
      reviewJustSent.delete(tabId);
      if (on && agentIdle) {
        armed.set(tabId, true);
        await advance(tabId);
      }
    },

    /** Draw (or remove) the stop line, recording the run it covers: the tasks at or above it
     *  now (§6.6). Every way a line is drawn comes here: the panel, the phone, an agent's first
     *  line. */
    async setStopAfter(tabId: string, taskId: string | null) {
      const { on } = workspacesStore.autoContinueOf(tabId);
      const place = taskId ? placeOf(tabId) : null;
      const scope = taskId && place ? scopeAt(tabState(tabId, place.ws).order, taskId) : [];
      await workspacesStore.setAutoContinue(tabId, on, taskId, scope);
    },

    /** The human placed these tasks (moved, added, sent back): each joins the run if it now sits
     *  above the drawn line and leaves it if below. Only the tasks the human touched change, so
     *  whatever an agent moved meanwhile stays out (§6.6). Agents' moves never call this. */
    async humanPlaced(tabId: string, ids: string[]) {
      const { on, stopAfter, stopScope } = workspacesStore.autoContinueOf(tabId);
      const place = stopAfter && stopScope.length ? placeOf(tabId) : null;
      if (!place || !ids.length) return;
      const next = placeInScope(tabState(tabId, place.ws).order, stopAfter, stopScope, ids);
      if (next.length !== stopScope.length || next.some((id, i) => id !== stopScope[i])) {
        await workspacesStore.setAutoContinue(tabId, on, stopAfter, next);
      }
    },

    /** "Review now" on a workstream, with or without the switch on. */
    async reviewNow(tabId: string, workspaceId: string, wsId: string | null): Promise<number> {
      const rows = tasksStore
        .forWorkspace(workspaceId)
        .filter((t) => t.tab_id === tabId && (t.workstream_id ?? null) === wsId && isAgentReview(t));
      if (!rows.length) return 0;
      const name = wsId ? (tasksStore.workstream(workspaceId, wsId)?.name ?? null) : null;
      const asked = reviewAsked.get(tabId) ?? new Set<string>();
      for (const t of rows) asked.add(t.id);
      reviewAsked.set(tabId, asked);
      askedVersion++;
      const forget = () => { for (const t of rows) reviewAsked.get(tabId)?.delete(t.id); };
      const ok = await overlordStore.tellTab(tabId, reviewNotice(name, rows, false), 'review_now', forget);
      if (!ok) {
        forget();
        return -1;
      }
      return rows.length;
    },

    async init() {
      // Forget an asked row at the EDGE where it leaves `Review: agent` — whoever moves it
      // (the agent, the panel, the phone) and however quickly it comes back. Sampling this at
      // turn ends missed a row fixed and returned within one turn, and the panel's own status
      // writes never pass through `settleReviewer`. Every task write replaces the store's map
      // (`commit`), so each one re-runs this.
      unlisten.push($effect.root(() => {
        $effect(() => {
          void askedVersion;
          if (!reviewAsked.size) return;
          for (const set of reviewAsked.values()) {
            for (const id of [...set]) {
              const hit = tasksStore.findAnywhere(id);
              if (!hit || !isAgentReview(hit.task)) set.delete(id);
            }
          }
        });
      }));
      unlisten.push(
        await listen<{ tab_id: string | null; gate_held?: boolean; error?: string | null }>('agent-hook-stop', (e) => {
          const { tab_id, gate_held, error } = e.payload;
          if (!tab_id || gate_held || error) return;
          if (armed.get(tab_id) === false) return;
          void advance(tab_id);
        }),
        await listen<{ tab_id: string | null }>('agent-hook-user-prompt', (e) => {
          if (e.payload.tab_id) armed.set(e.payload.tab_id, true);
        }),
      );
    },

    destroy() {
      for (const u of unlisten.splice(0)) u();
    },
  };
}

export const autoContinueStore = createAutoContinueStore();
