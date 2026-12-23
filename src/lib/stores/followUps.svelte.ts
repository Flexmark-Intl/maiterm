/**
 * Follow-ups — prompts scheduled back into a tab's own agent (docs/follow-ups.md).
 *
 * The follow-ups themselves live on `Tab.follow_ups`, persisted, and Rust is the authority for
 * them: this store changes them only through atomic commands (`addTabFollowUp`,
 * `takeTabFollowUp`, `meetTabFollowUp`) and mirrors the answer. It also runs the delivery tick
 * for THIS window's tabs — every window runs its own, over its own workspaces — and watches this
 * window's stack and tasks for event follow-ups (§5): service edges as they happen, task ends and
 * vanished targets on the tick. A follow-up due on a tab whose agent has exited restarts it first
 * (`resumeAgent`, §6.2) — the one place this store types into a shell.
 *
 * Watch scripts (§5.1) are RUN and met in Rust (`watch.rs`); this store mirrors that through
 * `follow-ups-changed`. It also owns the human's side of their approval: `pendingApprovals` is
 * the script half of the Loom's Decisions queue, `approve` / `reject` answer it, and ONE request
 * toast announces whatever is waiting (`announceApprovals`, settled on every mirror and tick).
 *
 * Delivery (§6.1) goes through `agentDelivery.tryDeliverNow`, never `deliver()`: that one
 * queues, delivers later without a word, can't be withdrawn and forgets on restart. A follow-up
 * is TAKEN off its tab before it is typed, and put back if the inject doesn't happen. That makes
 * delivery at-most-once: a crash in the milliseconds between take and inject loses it. The other
 * order — type, then remove — delivered one follow-up from two tabs whenever a reload moved it
 * mid-delivery, which is an ordinary event rather than a crash.
 */
import { info as logInfo, warn as logWarn, error as logError } from '@tauri-apps/plugin-log';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import * as commands from '$lib/tauri/commands';
import type { FollowUp, Tab } from '$lib/tauri/types';
import { dispatch as notify } from '$lib/stores/notificationDispatch';
import { toastStore } from '$lib/stores/toasts.svelte';
import { workspacesStore } from '$lib/stores/workspaces.svelte';
import { preferencesStore } from '$lib/stores/preferences.svelte';
import { agentStateStore } from '$lib/stores/agentState.svelte';
import { agentDelivery } from '$lib/stores/agentDeliveryLive';
import { terminalsStore } from '$lib/stores/terminals.svelte';
import { stackStore, type ServiceRuntime } from '$lib/stores/stack.svelte';
import { tasksStore } from '$lib/stores/tasks.svelte';
import { activityStore } from '$lib/stores/activity.svelte';
import { resumeCommandFor } from '$lib/stores/agentState.svelte';
import { interpolateShell } from '$lib/stores/triggers.svelte';
import { sessionIdVar } from '$lib/agents/resume';
import {
  resolveCreate, isDue, isExpired, dueAt, envelope, statusOf, serviceOutcome, taskOutcome, isWaitingOnEvent, triggerText, clockText,
  needsApproval,
  isRestartNote,
  hostLabel,
  promptEvidence,
  localScriptFolder,
  type CreateArgs, type EventKind, type Resolved, type ResolvedEvent, type ResolvedScriptHome, type FollowUpStatus,
} from '$lib/followUps/model';
import { isWindows } from '$lib/utils/platform';

/** How often due follow-ups are looked for. Also runs on focus and visibility, because
 *  WKWebView throttles timers in an occluded window — the wall-clock comparison makes a late
 *  tick merely late, never wrong. */
const TICK_MS = 15_000;
const HOUR_MS = 60 * 60_000;
/** How long a relaunched agent gets to come up before maiTerm says it didn't (§6.2). A resume
 *  replays the transcript, which takes a while for a long session. */
const RESUME_WAIT_MS = 2 * 60_000;
/** How long what an event follow-up waits on must stay missing before it counts as gone. Longer
 *  than any move in flight (a workspace's tabs registering one by one take up to 5 s each), and
 *  in practice it is one tick and the next. */
const GONE_CONFIRM_MS = 10_000;
/** The hold reason for a tab with no agent — the one reason resume-then-deliver acts on. */
const NO_AGENT = 'no agent is running in the tab — it goes after an agent starts there';
/** Output this recent means the tab is still printing, and nothing is typed into it (§6.2). */
const OUTPUT_QUIET_MS = 1500;
/** How long a relaunch maiTerm itself asked for waits for that quiet before it refuses. */
export const RELAUNCH_QUIET_WAIT_MS = 20_000;

/** Resolves once `tabId` has printed nothing for `quietMs`, or after `maxMs` whatever it did. */
async function waitForQuiet(tabId: string, quietMs: number, maxMs: number): Promise<void> {
  const deadline = Date.now() + maxMs;
  for (;;) {
    const since = Date.now() - (terminalsStore.getLastOutputAt(tabId) ?? 0);
    if (since >= quietMs || Date.now() >= deadline) return;
    await new Promise(r => setTimeout(r, Math.min(quietMs - since + 50, deadline - Date.now(), 500)));
  }
}

/** Restart notes (§6.4) one tick may act on: a deploy can leave dozens, and every one starts a
 *  turn on the same plan. */
const RESTART_NOTES_PER_TICK = 3;
/** How long after launch the sidebar counts them. One still held then (its host is down, its tab
 *  never opened) is shown by its tab's clock badge alone. */
const RESTART_LINE_MS = 10 * 60_000;

/** A watch script waiting for the human to allow it. */
export interface PendingApproval {
  workspaceId: string;
  tabId: string;
  tabName: string;
  /** On an archived tab: it can be decided, but the tab can't be opened until it is restored. */
  archived: boolean;
  followUp: FollowUp;
}

export interface FollowUpView {
  id: string;
  text: string;
  author: string;
  status: FollowUpStatus;
  /** A time one's due time; an event one's, once its event has happened. */
  due_at: string | null;
  /** A condition one's trigger, "when service `web` is ready"; null for a time one. */
  trigger: string | null;
  /** A watch script waiting for the human to approve it (§5.1) — it does not run until then. */
  awaiting_approval: boolean;
  /** What happened, once an event one's condition is met: "it crashed (exit 1)". */
  outcome: string | null;
  created_at: string;
  expires_at: string | null;
  /** Only for a `due` one: why it hasn't gone yet, as far as the tab itself shows — the
   *  synchronous checks only (the input box and liveness are read at delivery). Null when
   *  nothing about the tab is holding it. */
  waiting: string | null;
}

function createFollowUpsStore() {
  /** Creation times per tab, for the 20-an-hour limit. In memory: a restart resetting the
   *  window is harmless — it is a loop backstop, not an accounting record. */
  const createdAt = new Map<string, number[]>();
  /** Tabs with an inject in flight, so one slow write can't be doubled by the next tick. */
  const delivering = new Set<string>();
  let timer: ReturnType<typeof setInterval> | undefined;
  let running = false;
  let stopTransitions: (() => void) | undefined;
  let stopRustChanges: UnlistenFn | undefined;
  let destroyed = false;
  const stopShellFeed: (() => void)[] = [];
  let restartLine = $state(true);
  let restartLineTimer: ReturnType<typeof setTimeout> | undefined;
  const onWake = () => { void tick(); };
  /** Resumes maiTerm typed, by tab: typed ONCE, then watched — never retyped every tick. Cleared
   *  once the tab is seen with an agent again. In memory: a restart may try once more. */
  const resumes = new Map<string, number>();
  /** Follow-ups the human asked for early on a tab whose agent had to be restarted first: the tick
   *  delivers them once it is up, as it would a due one. */
  const wantedEarly = new Set<string>();
  /** The shell's own OSC 133 marks, per PTY: when it last showed its prompt (A) and last began a
   *  command (B/C). The evidence that a tab is at an EMPTY shell prompt, which a resume needs —
   *  the tty foreground alone can't tell "at a prompt" from "half a command typed at it". */
  const shellPromptAt = new Map<string, number>();
  const shellBeginAt = new Map<string, number>();
  /** Event follow-ups whose service, task or workspace was last seen missing, and since when. */
  const missingSince = new Map<string, number>();

  /** Every tab in this window that can hold follow-ups — live, archived, in a suspended workspace.
   *  An event happens whatever the tab is doing; delivery is what waits for the agent. */
  function* everyTab(): Generator<{ workspaceId: string; tab: Tab }> {
    for (const ws of workspacesStore.workspaces) {
      for (const pane of ws.panes) for (const tab of pane.tabs) yield { workspaceId: ws.id, tab };
      for (const tab of ws.archived_tabs) yield { workspaceId: ws.id, tab };
    }
  }

  function locate(tabId: string): { workspaceId: string; tab: Tab } | null {
    for (const ws of workspacesStore.workspaces) {
      for (const pane of ws.panes) {
        const tab = pane.tabs.find(t => t.id === tabId);
        if (tab) return { workspaceId: ws.id, tab };
      }
      const archived = ws.archived_tabs.find(t => t.id === tabId);
      if (archived) return { workspaceId: ws.id, tab: archived };
    }
    return null;
  }

  /** Mirror what Rust says the list now is. Rust is the authority: every change is one atomic
   *  command there (add, take), and the mirror only ever takes its answer — a list computed here
   *  from the mirror and written back is what lost updates when two changes were in flight. */
  function mirror(tabId: string, list: FollowUp[]) {
    const loc = locate(tabId);
    if (loc) loc.tab.follow_ups = list;
    // Answered anywhere — here, the phone, a cancel — its waiting notification goes with it.
    settleApprovalNotices();
  }

  /** ONE notification for every waiting script, not one each: requests are never evicted, so a
   *  toast per script would let a handful of them fill the corner for hours (review of 30b4844). */
  const APPROVALS_KEY = 'script-approvals';
  /** Approvals already announced this run, so each is announced once. */
  const announced = new Set<string>();

  function pendingApprovals(): PendingApproval[] {
    const unattended = preferencesStore.followUpsScriptsUnattended;
    const now = Date.now();
    const out: PendingApproval[] = [];
    for (const ws of workspacesStore.workspaces) {
      const tabs = [
        ...ws.panes.flatMap(p => p.tabs).map(tab => ({ tab, archived: false })),
        ...ws.archived_tabs.map(tab => ({ tab, archived: true })),
      ];
      for (const { tab, archived } of tabs) {
        for (const f of tab.follow_ups ?? []) {
          if (needsApproval(f, unattended) && !isExpired(f, now)) {
            out.push({ workspaceId: ws.id, tabId: tab.id, tabName: tab.name, archived, followUp: f });
          }
        }
      }
    }
    return out.sort((a, b) => Date.parse(a.followUp.created_at) - Date.parse(b.followUp.created_at));
  }

  /** Tell the human about each script waiting for them, once: a notification that stays until
   *  the script is answered, and opens it where it waits (`openApprovals`). Also at launch, for scripts left
   *  waiting when maiTerm last closed. */
  function announceApprovals() {
    if (!preferencesStore.followUpsLive) return;
    // An archived tab's: not yet. The notice can't be shown for it (`dispatch` only serves tabs in
    // a pane), and marked announced it never would be — it is announced once restored.
    const fresh = pendingApprovals().filter(p => !p.archived && !announced.has(p.followUp.id));
    if (fresh.length === 0) return;
    for (const p of fresh) announced.add(p.followUp.id);
    // The notice is shared but `dispatch` drops one from a muted tab (docs/mute.md), so it goes
    // out under the newest UNMUTED one. Under the newest of all, a muted tab's script would
    // silence an unmuted tab's, which are marked announced above and never rung again.
    const source = fresh.findLast(p => !workspacesStore.isTabMuted(p.tabId));
    if (!source) return;
    // A new question rings again, worded for everything still waiting.
    const { title, body } = approvalsNotice();
    void notify(title, body, 'info', { tabId: source.tabId }, {
      key: APPROVALS_KEY,
      action: openApprovals,
    });
  }

  /** The notice's click: scripts all in one tab open on that tab's corner card; spread over
   *  several, the Loom's Decisions list them together. Read at click time, since the notice
   *  is re-worded as scripts come and go. Dynamic: waiting.svelte imports this store. */
  function openApprovals() {
    const shown = pendingApprovals().filter(p => announced.has(p.followUp.id));
    const tabs = new Set(shown.map(p => p.tabId));
    if (tabs.size !== 1) {
      window.dispatchEvent(new CustomEvent('open-loom', { detail: { mode: 'decisions' } }));
      return;
    }
    const first = shown[0];
    void import('$lib/stores/waiting.svelte').then(({ waitingStore }) => waitingStore.openOnTab(first.tabId, first.followUp.id));
  }

  /** "Allow a watch script?" + the tab; for several, how many and where. */
  function approvalsNotice(): { title: string; body: string } {
    const shown = pendingApprovals().filter(p => announced.has(p.followUp.id));
    if (shown.length <= 1) return { title: 'Allow a watch script?', body: shown[0]?.tabName ?? '' };
    const tabs = [...new Set(shown.map(p => p.tabName))];
    const where = tabs.length > 3 ? `${tabs.slice(0, 3).join(', ')} and ${tabs.length - 3} more` : tabs.join(', ');
    return { title: `Allow ${shown.length} watch scripts?`, body: where };
  }

  /** Forget what was answered; the shared notice goes when nothing it announced still waits, and
   *  is re-worded silently while some do. */
  function settleApprovalNotices() {
    const waiting = new Set(pendingApprovals().map(p => p.followUp.id));
    for (const id of [...announced]) if (!waiting.has(id)) announced.delete(id);
    if (announced.size === 0) toastStore.removeByKey(APPROVALS_KEY);
    else if (toastStore.hasKey(APPROVALS_KEY)) toastStore.updateByKey(APPROVALS_KEY, approvalsNotice());
  }

  /** Remove one — atomically, and only if the tab still holds it. False: it wasn't there. */
  async function take(tabId: string, id: string): Promise<boolean> {
    const loc = locate(tabId);
    if (!loc) return false;
    const list = await commands.takeTabFollowUp(loc.workspaceId, tabId, id);
    if (list === null) return false;
    mirror(tabId, list);
    return true;
  }

  async function add(tabId: string, f: FollowUp): Promise<void> {
    const loc = locate(tabId);
    if (!loc) throw new Error('maiTerm does not know this tab.');
    mirror(tabId, await commands.addTabFollowUp(loc.workspaceId, tabId, f));
  }

  /** Record that an event follow-up's condition happened (§5) — in Rust, once; the first
   *  observation stands. From then on it is due like a time one, and waits only for the agent. */
  async function meet(workspaceId: string, tabId: string, f: FollowUp, outcome: string): Promise<void> {
    try {
      const list = await commands.meetTabFollowUp(workspaceId, tabId, f.id, new Date().toISOString(), outcome);
      if (!list) return; // gone (delivered, cancelled, moved by a reload) or already met
      mirror(tabId, list);
      logInfo(`follow-ups: ${f.id.slice(0, 8)} on tab ${tabId.slice(0, 8)} is due — ${f.due.kind} ${f.due.label ?? ''}: ${outcome}`);
    } catch (e) {
      logError(`follow-ups: marking ${f.id.slice(0, 8)} met failed: ${e}`);
    }
  }

  /** Waiting, unexpired event follow-ups in this window. */
  function* waitingOnEvents(now: number): Generator<{ workspaceId: string; tab: Tab; f: FollowUp }> {
    for (const { workspaceId, tab } of everyTab()) {
      for (const f of tab.follow_ups ?? []) {
        if (isWaitingOnEvent(f) && !isExpired(f, now)) yield { workspaceId, tab, f };
      }
    }
  }

  /** A stack service changed status. The only evidence a service came up or went down is a change
   *  this window's stack store made — so these are met here, as they happen, and never by reading
   *  the status later (it isn't persisted, and reads `stopped` for a service nobody started). */
  function onServiceTransition(serviceId: string, from: string, to: ServiceRuntime) {
    for (const { workspaceId, tab, f } of waitingOnEvents(Date.now())) {
      if (f.due.service_id !== serviceId) continue;
      const outcome = serviceOutcome(f.due.kind, from, to);
      if (outcome) void meet(workspaceId, tab.id, f, outcome);
    }
  }

  /** The conditions that ARE levels: a task that has ended (tasks are persisted), and anything a
   *  follow-up waits on that no longer exists — which fires, with the reason, rather than waiting
   *  a week for nothing (§3). Services stay in the workspace the condition was set in; `task_done`
   *  follow-ups retarget their `workspace_id` when the watched task moves with its tab. */
  async function checkConditions(now: number) {
    const seen = new Set<string>();
    for (const { workspaceId, tab, f } of [...waitingOnEvents(now)]) {
      seen.add(f.id);
      const ws = workspacesStore.workspaces.find(w => w.id === f.due.workspace_id);
      let outcome: string | null;
      let gone = false;
      if (!ws) {
        // This window can't see that workspace's stack or tasks, so nothing here could ever meet it.
        outcome = 'the workspace it was in was closed, or moved to another window';
        gone = true;
      } else if (f.due.kind === 'task_done') {
        // Not loaded is not "deleted": an absent list is no evidence the task is gone — window-wide
        // (`loaded`) or for this workspace (a moved-in workspace's list arrives last).
        if (!tasksStore.loaded || !tasksStore.workspaceIds.includes(ws.id)) {
          missingSince.delete(f.id);
          continue;
        }
        const task = tasksStore.find(ws.id, f.due.task_id ?? '')
          // Parked with an archived tab, the task still exists (`archive_tab` lifts it off the board).
          ?? ws.archived_tabs.flatMap(t => t.archived_tasks ?? []).find(t => t.id === f.due.task_id);
        outcome = taskOutcome(task ? task.status : null);
        gone = !task;
      } else {
        gone = !(ws.stack ?? []).some(s => s.id === f.due.service_id);
        outcome = gone ? 'the service was removed from the stack' : null;
      }
      // "Gone" must be seen twice, GONE_CONFIRM_MS apart. Several ordinary moves leave a thing
      // briefly in neither place this looks: a workspace moved here lands before its task list
      // is applied, an archive lifts a tab's tasks off the board an IPC round trip before they
      // land on the archived tab. Met is permanent — the first observation stands — so a false
      // "deleted" could never be taken back (review of 8344b6f).
      if (gone) {
        const first = missingSince.get(f.id);
        if (first === undefined) { missingSince.set(f.id, now); continue; }
        if (now - first < GONE_CONFIRM_MS) continue;
      } else {
        missingSince.delete(f.id);
      }
      if (outcome) await meet(workspaceId, tab.id, f, outcome);
    }
    for (const id of [...missingSince.keys()]) if (!seen.has(id)) missingSince.delete(id);
  }

  /** What an event trigger names, looked up in the calling tab's project. Refuses a condition that
   *  already holds: these fire on the NEXT change, so "when `web` is ready" for a service that is
   *  ready would wait for it to go down and come back — tell the agent now instead. */
  function resolveEvent(workspaceId: string, kind: EventKind, ref: string): ResolvedEvent {
    const ws = workspacesStore.workspaces.find(w => w.id === workspaceId);
    if (!ws) return { ok: false, reason: 'tab_not_found', detail: 'maiTerm does not know this tab’s project.' };
    if (kind === 'task_done') {
      if (!tasksStore.loaded) return { ok: false, reason: 'not_ready', detail: 'Tasks are still loading — try again in a moment.' };
      const task = tasksStore.find(ws.id, ref)
        ?? ws.archived_tabs.flatMap(t => t.archived_tasks ?? []).find(t => t.id === ref);
      if (!task) {
        const elsewhere = tasksStore.findAnywhere(ref);
        return elsewhere
          ? { ok: false, reason: 'other_project', detail: `Task ${ref} belongs to another project; a follow-up can wait only on this project's tasks.` }
          : { ok: false, reason: 'unknown_task', detail: `No task ${ref} in this project — pass the full id from listTasks.` };
      }
      if (task.status === 'done' || task.status === 'dropped') {
        return { ok: false, reason: 'already_ended', detail: `“${task.title}” has already ended (${task.status}) — act on it now.` };
      }
      return { ok: true, workspace_id: ws.id, task_id: task.id, label: task.title };
    }
    const services = ws.stack ?? [];
    const s = services.find(x => x.id === ref) ?? services.find(x => x.name.toLowerCase() === ref.toLowerCase());
    if (!s) {
      const have = services.length ? `it has: ${services.map(x => x.name).join(', ')}` : 'it has none';
      return { ok: false, reason: 'unknown_service', detail: `No service "${ref}" in this project's stack (${have}). listStack shows them.` };
    }
    const st = stackStore.status(s.id);
    if (kind === 'service_ready' && st === 'ready') {
      return { ok: false, reason: 'already_ready', detail: `\`${s.name}\` is already ready — act on it now. This trigger waits for the NEXT time it comes up.` };
    }
    if (kind === 'service_stopped' && st !== 'starting' && st !== 'running' && st !== 'ready') {
      return { ok: false, reason: 'not_running', detail: `\`${s.name}\` isn't running (${st}), so it can't stop. Start it, or wait for it with when_service_ready.` };
    }
    return { ok: true, workspace_id: ws.id, service_id: s.id, label: s.name };
  }

  /** Why this tab can't take a follow-up right now, or null. Every check is one a live
   *  delivery has to pass — the order is cheapest first, and the one async probe last. */
  /** The synchronous part of the gate: what the tab itself is doing, in words that are TRUE of
   *  it. Checked most-absent first — no terminal, then no agent, then a prompt — because "no
   *  session" read as "not idle" once told a human with no agent running that it would go "when
   *  this turn ends". Null: an agent is there, idle or busy; the async checks decide.
   *
   *  BUSY IS NOT A HOLD (§6.1): an agent mid-turn takes a typed message the way it takes the
   *  human's own — queued, or folded into the running turn. Holding a follow-up until the turn
   *  ended delivered it after the agent had already moved on to whatever it was meant to stop. */
  function tabHold(tab: Tab): string | null {
    // No instance covers suspended and archived tabs AND an ordinary one not opened since launch
    // (terminals mount lazily) — so name none of them.
    if (!terminalsStore.get(tab.id)) return "the tab isn't loaded — it goes once the tab is open and its agent is running";
    const st = agentStateStore.getState(tab.id);
    if (!st) return NO_AGENT;
    if (st.state === 'permission') return 'the agent is waiting on a permission prompt';
    return null;
  }

  /** `toAgent`: the tab's maiterm-tab mod takes the prompt (`agentTakesPrompt`), submitting it
   *  around whatever is in the input box — so neither the box nor keystrokes hold it. */
  async function holdReason(tab: Tab, toAgent: boolean): Promise<string | null> {
    const quick = tabHold(tab);
    if (quick) return quick;
    const st = agentStateStore.getState(tab.id)!;
    // Typing right now: a keystroke this recent may not have reached the screen yet.
    const typed = terminalsStore.getLastTakeoverInputAt(tab.id);
    if (!toAgent && typed !== undefined && Date.now() - typed < 2000) return 'someone is typing in the tab';
    // And, at an idle agent, the screen has settled: a turn that just ended is still printing.
    // Not mid-turn, where output never stops — the box is read off each frame regardless.
    if (st.state === 'idle' && Date.now() - (terminalsStore.getLastOutputAt(tab.id) ?? 0) < 1500) return 'output still arriving';
    // No draft in the input box. Typing into an agent's input fires no hook, so nothing reports
    // a draft, and a paste plus CR would submit it with the follow-up glued on. The box is READ
    // off the screen (mailink/input_box.rs): keystroke timestamps ALONE were tried first and
    // failed both ways — a relaunched agent's own `claude -c` held its follow-ups forever, then
    // type-ahead during boot slipped through. They still guard around the read — the 2 s check
    // above, `deliverOne`'s after-the-gate abort — and decide it where the screen isn't a layout
    // maiTerm recognises: anything typed since this stretch of idle began holds.
    // A draft the box shows doesn't hold one the tab's mod takes (it submits around it). One it
    // can't read still does: should the mod not take it after all, the typed fallback can only
    // refuse a box that reads `has_text`.
    const box = await commands.agentInputBox(tab.id);
    if (!toAgent && box === 'has_text') return "there's a draft in the agent's input box — send or clear it first";
    if (box === 'unknown' && typed !== undefined && typed > (st.idleSince ?? st.updatedAt)) {
      return 'something was typed in the tab since the agent went idle, and its input box can’t be read';
    }
    if (!agentDelivery.canDeliverNow(tab.id)) return 'another message is being delivered';
    // A dialog on screen the hooks haven't reported yet (a permission Notification lags ~6 s):
    // a busy agent is fine, but the paste's CR there would approve it.
    if (await commands.agentDialogOpen(tab.id).catch(() => true)) return 'the agent is waiting on a prompt';
    // A session entry is not an agent: it is cleared by the SessionEnd hook, which never comes
    // when the process is killed or its ssh tunnel is down. Without a live process the paste
    // lands in a shell. Same evidence the Overlord (replState) and comms rely on — and the same
    // known gap: a remote agent that dies while its ssh stays up still reads as live.
    const inst = terminalsStore.get(tab.id);
    if (!inst) return tabHold(tab) ?? "the tab isn't running";
    try {
      const live = await commands.getAgentLiveness(inst.ptyId);
      if (!(live.agent_running || live.ssh_foreground)) return NO_AGENT;
    } catch {
      return NO_AGENT;
    }
    // The probe awaited; state can move under it — and say what it moved to.
    return tabHold(tab);
  }

  /** Where a watch script from this tab would run (§5.1), or why it can't have one. Its folder is
   *  the tab's now; it is fixed at creation, because the script was written against it. */
  async function scriptHome(workspaceId: string, tab: Tab): Promise<ResolvedScriptHome> {
    const ws = workspacesStore.workspaces.find(w => w.id === workspaceId);
    if (tab.overlord_exempt || ws?.overlord_exempt) {
      return { ok: false, reason: 'exempt', detail: 'This tab is exempt from the Overlord, so maiTerm runs no watch scripts for it.' };
    }
    // Is ssh running in the tab right now? null: no answer, which is no evidence either way.
    const inst = terminalsStore.get(tab.id);
    let sshNow: boolean | null = null;
    if (inst) {
      try {
        sshNow = (await commands.getAgentLiveness(inst.ptyId)).ssh_foreground;
      } catch { /* stays null */ }
    }
    // An ssh tab riding one of maiTerm's own bridge tunnels: the script runs on THAT host, over
    // the tunnel's connection, in the folder its agent registered from there. Only while ssh is
    // seen running: a tab back at its local prompt can still be listed on the tunnel briefly.
    let bridged: { host: string | null; cwd: string | null } = { host: null, cwd: null };
    try {
      bridged = await commands.followUpRemoteHome(tab.id);
    } catch { /* no answer: treated as no tunnel, which the checks below refuse for an ssh tab */ }
    if (bridged.host && sshNow) {
      if (!bridged.cwd) {
        return { ok: false, reason: 'no_folder', detail: `maiTerm can’t tell which folder on ${hostLabel(bridged.host)} this tab’s agent is in, so it doesn’t know where to run the script.` };
      }
      return { ok: true, cwd: bridged.cwd, host: bridged.host };
    }
    if (bridged.host) {
      return { ok: false, reason: 'remote_tab', detail: `maiTerm couldn’t confirm this tab is still connected to ${hostLabel(bridged.host)}, so it doesn’t know which machine to run the script on. Try again in a moment.` };
    }
    // Ssh without a tunnel of maiTerm's: running it here would check the wrong machine.
    const remote = { ok: false as const, reason: 'remote_tab', detail: 'This tab runs over ssh, but maiTerm has no connection of its own to that host (its SSH bridge isn’t up), so it can’t run the script there. Use a time follow-up, or a service or task trigger.' };
    if (sshNow || tab.restore_ssh_command || tab.auto_resume_ssh_command) return remote;
    // `last_cwd` is often home-relative ("~/repo"); Rust expands a leading `~` when it runs. The
    // folder is stored in the machine's own spelling (`localScriptFolder`): on Windows, Git Bash's
    // `/c/…` becomes `C:\…` here, once, so approvals and Move project see one path.
    const cwd = localScriptFolder(terminalsStore.getOsc(tab.id)?.cwd || tab.last_cwd || '', isWindows());
    if (!cwd) {
      return { ok: false, reason: 'no_folder', detail: 'maiTerm can’t tell which folder this tab is in, so it doesn’t know where to run the script.' };
    }
    return { ok: true, cwd };
  }

  function recentCreations(tabId: string, now: number): number {
    const kept = (createdAt.get(tabId) ?? []).filter(t => now - t < HOUR_MS);
    createdAt.set(tabId, kept);
    return kept.length;
  }

  /**
   * Resume-then-deliver (§6.2): the tab's agent has exited, so relaunch it with its runtime's OWN
   * resume command for this tab's session, and let the tick deliver once it is up. Null when the
   * resume was typed; otherwise why not, in words a human can act on.
   *
   * It types into a SHELL, which is everything §2 forbids a follow-up's own text, so every check
   * is evidence that the shell is sitting at an empty prompt of its own: no agent process, no ssh
   * (a remote agent can't be seen, and a local resume of its session is the wrong machine), the
   * shell in the foreground, its own OSC 133 prompt as the last thing it did, and nothing typed
   * since that prompt — a half-typed command would get the resume glued onto it. Never the tab's
   * stored `auto_resume_command`: that is free text a user or an imported workspace file set.
   */
  async function resumeAgent(tab: Tab, byHand: boolean, untouched: () => boolean, markless = false): Promise<string | null> {
    if (!byHand && !preferencesStore.followUpsResumeAgent) return `${NO_AGENT} (restarting it for follow-ups is off)`;
    // A session entry can outlive its process (no SessionEnd when it is killed), so "no agent"
    // here may come from the liveness probe with a stale entry still present. Snapshot it, so a
    // REAL change in the gap below — an agent registering — stops the resume.
    const stBefore = agentStateStore.getState(tab.id);
    const stKey = (s: typeof stBefore) => (s ? `${s.sessionId}|${s.state}|${s.updatedAt}|${s.idleSince}` : '');
    // `updatedAt` is not stamped by a session merely starting; `idleSince` is.
    const seenAt = (s: typeof stBefore) => Math.max(s?.updatedAt ?? 0, s?.idleSince ?? 0);
    let typedAt = resumes.get(tab.id);
    // An agent registered after that resume — it came up, and has exited again since.
    if (typedAt !== undefined && stBefore && seenAt(stBefore) > typedAt) {
      resumes.delete(tab.id);
      typedAt = undefined;
    }
    if (typedAt !== undefined) {
      const ago = Date.now() - typedAt;
      if (ago < RESUME_WAIT_MS) return 'maiTerm restarted the agent — it goes once the agent is up';
      // Typed once and watched; it never came up. Saying so beats typing it again every tick.
      if (!byHand) return `maiTerm restarted the agent at ${clockText(typedAt, Date.now())} and it did not come up — start it, or Send now to try again`;
    }
    const loc = locate(tab.id);
    const ws = loc && workspacesStore.workspaces.find(w => w.id === loc.workspaceId);
    if (!ws || ws.archived_tabs.some(t => t.id === tab.id)) return NO_AGENT;
    if (tab.overlord_exempt || ws.overlord_exempt) return `${NO_AGENT} (the tab is exempt from the Overlord, so maiTerm won't restart it)`;
    if (tab.restore_ssh_command || tab.auto_resume_ssh_command) return `${NO_AGENT} — it ran over ssh, so start it on the remote host`;
    const inst = terminalsStore.get(tab.id);
    if (!inst) return tabHold(tab) ?? "the tab isn't running";
    const live = await commands.getAgentLiveness(inst.ptyId);
    if (live.agent_running) return 'an agent process is running in the tab but has not registered with maiTerm — run /maiterm init there';
    if (live.ssh_foreground) return "ssh is running in the tab, and maiTerm can't see whether the agent on the far side is up";
    // A relaunch maiTerm itself asked for (`markless`: hiveRestartWorker, a wake) usually comes
    // right after the agent was stopped, while its exit is still printing: it waits for the
    // quiet (bounded) rather than refusing, and every check below then reads the settled tab.
    if (markless) await waitForQuiet(tab.id, OUTPUT_QUIET_MS, RELAUNCH_QUIET_WAIT_MS);
    const fg = await commands.getPtyForegroundJob(inst.ptyId);
    if (fg.shell_at_prompt !== true) return `${NO_AGENT}, and the tab isn't at a shell prompt${fg.executable ? ` (${fg.executable} is running)` : ''}`;
    // A Hive relaunch (`markless`) also takes a shell whose prompt this webview never heard (a
    // webview reload empties the marks; an idle prompt sends none): the probe below decides.
    const evidence = promptEvidence({
      promptAt: shellPromptAt.get(inst.ptyId),
      beginAt: shellBeginAt.get(inst.ptyId),
      typedAt: terminalsStore.getLastTakeoverInputAt(tab.id),
      markless: markless && !!tab.hive_role,
    });
    if (evidence === 'no_mark') return `${NO_AGENT}, and maiTerm can't see the shell's prompt (no shell integration) — start it yourself`;
    if (evidence === 'running') return 'a command is running in the tab';
    if (evidence === 'typed') return `${NO_AGENT}, and something is typed at the shell prompt — maiTerm won't add to it`;
    if (Date.now() - (terminalsStore.getLastOutputAt(tab.id) ?? 0) < OUTPUT_QUIET_MS) {
      return markless ? `output kept arriving for ${RELAUNCH_QUIET_WAIT_MS / 1000} s — try again once the tab is quiet` : 'output still arriving';
    }
    const runtime = workspacesStore.getTabRuntime(tab.id);
    let text: string;
    if (tab.hive_role) {
      // A Hive agent relaunches only through its builder (docs/hive.md §11.1), whose record picks
      // the session: neither session check below applies, and a refusal types nothing. Called
      // directly rather than through `hiveLaunchLine`, so a refusal is this hold's reason, not a
      // toast on every tick.
      try {
        text = await commands.hiveLaunchCommand(tab.id);
      } catch (e) {
        return `${NO_AGENT}, and maiTerm couldn't relaunch this Hive agent (${e})`;
      }
    } else {
      text = interpolateShell(tab.id, resumeCommandFor(runtime));
      // A `%` left after substitution is a session id the tab never recorded: refuse rather than
      // type a broken command (the Overlord's `no_session_id`).
      if (text.includes('%')) return `${NO_AGENT}, and it has no saved session to resume — start it yourself`;
      // The session must be one THIS machine has. A session id recorded while the agent ran over
      // ssh (typed by hand, so no ssh field on the tab says so) names a remote session, and the
      // tab's shell is now local: resuming it here is the wrong machine (review of 0a090e0).
      const sessionId = interpolateShell(tab.id, `%${sessionIdVar(runtime)}`);
      if (sessionId.includes('%') || !(await commands.agentSessionIsLocal(runtime, sessionId))) {
        return `${NO_AGENT}, and its session isn't on this machine (it may have run over ssh) — start it yourself`;
      }
    }
    // LAST, nearest the write: ask the shell itself whether its command line is empty. Nothing
    // outside the shell knows — a paste or a dropped file stamps no keystroke, and type-ahead
    // entered while the previous command ran lands on this prompt before this prompt's own mark
    // (review of 0a090e0: either would have had the resume glued onto it and run). maiTerm's zsh
    // integration answers; any other shell can't, and holds.
    if (!untouched()) return 'someone is typing in the tab';
    // Rust probes only the tab's own shell, only if it announced the probe, and only while it
    // holds the terminal (a fresh foreground read at the moment of probing).
    const line = await commands.probeShellLine(inst.ptyId);
    if (!line) return `${NO_AGENT}, and maiTerm can't check that the shell's command line is empty (it can for zsh and bash with maiTerm's shell integration, in a tab opened since it was added) — start it yourself`;
    if (line.len > 0) return `${NO_AGENT}, and something is typed at the shell prompt — maiTerm won't add to it`;
    if (!untouched() || stKey(agentStateStore.getState(tab.id)) !== stKey(stBefore)) return 'the tab changed state just before the restart — try again';
    // A plain line, not a bracketed paste: the shell may not have bracketed paste on (macOS bash
    // 3.2), and the line is the runtime's own command — no newline, nothing to escape. In bash it
    // goes behind a Ctrl-G (readline's abort): a prefix key typed ahead during the last command —
    // an Esc, a Ctrl-X — draws nothing, so the grid can't see it, and would eat our first keys;
    // abort cancels it and leaves the line alone (terminal/prompt_line.rs). Then Ctrl-U: with
    // `stty -ixon` / `-iexten` a typed-ahead C-q / C-v (quoted-insert) reaches readline and would
    // take the Ctrl-G as a literal ^G — Ctrl-U deletes it, and on an empty line does nothing
    // (review of 9a58944). Not in zsh, where Ctrl-G aborts the line itself, and where such a
    // prefix makes the probe resolve into it and read non-empty anyway.
    const prefix = line.shell === 'bash' ? '\x07\x15' : '';
    await commands.writeTerminal(inst.ptyId, Array.from(new TextEncoder().encode(`${prefix}${text}\r`)));
    resumes.set(tab.id, Date.now());
    logInfo(`follow-ups: restarted the agent in tab ${tab.id.slice(0, 8)}${byHand ? ' (by hand)' : ''} — typed ${JSON.stringify(text)}`);
    return null;
  }

  /** Deliver the tab's next due follow-up. `restartNotes: false` leaves a restart note for a later
   *  tick. True when a restart note was delivered, or its agent restarted for it. */
  async function deliverDue(tab: Tab, now: number, restartNotes: boolean): Promise<boolean> {
    const due = (tab.follow_ups ?? [])
      .filter(f => isDue(f, now) || (wantedEarly.has(f.id) && !isExpired(f, now)))
      .filter(f => restartNotes || !isRestartNote(f))
      .sort((a, b) => (dueAt(a) ?? now) - (dueAt(b) ?? now));
    if (due.length === 0) return false;
    const f = due[0]; // one per tab per tick: the next goes on a later tick, in due order
    const resumedAt = resumes.get(tab.id);
    const held = await deliverOne(tab, f, now, !isDue(f, now));
    return isRestartNote(f) && (held === null || resumes.get(tab.id) !== resumedAt);
  }

  /** An expired restart note goes, rather than staying listed as expired like one the agent or
   *  the human set: nobody is waiting to hear about it. */
  async function dropExpiredRestartNotes(now: number) {
    for (const { tab } of [...everyTab()]) {
      for (const f of (tab.follow_ups ?? []).filter(x => isRestartNote(x) && isExpired(x, now))) {
        if (await take(tab.id, f.id)) logInfo(`follow-ups: tab ${tab.id.slice(0, 8)} was never told to carry on after the restart — its note expired`);
      }
    }
  }

  /** Deliver one follow-up through the full gate. Null when delivered; otherwise why not, in
   *  words a human can act on. The tick and the human's "Deliver now" both come through here,
   *  so the button can never skip a check the tick makes — only the due time is theirs to
   *  waive. `early`: delivered before it was due, at the human's request. */
  async function deliverOne(tab: Tab, f: FollowUp, now: number, early = false, byHand = false): Promise<string | null> {
    if (delivering.has(tab.id)) return 'another follow-up is being delivered to this tab';
    delivering.add(tab.id);
    let held = false; // taken off the tab and not yet delivered or given back
    // Any human keystroke after this moment aborts the delivery. `holdReason` reads the box
    // and then awaits more (the liveness sweep, the take, the trust check); someone who starts
    // typing inside that window would get the paste landed after their keys and submitted with
    // them. Checked again before the take and, last, just before the paste is written.
    // Where the tab's mod submits it (`toAgent`, decided here at the gate), keys don't count: it
    // goes around the box. But Rust decides again when it is handed over, and if the mod doesn't
    // take it then, it is TYPED — so the typed fallback gets every guard the gate skipped on the
    // mod's account (`typeable`): no keystroke since the gate, none in the last 2 s, and no
    // prompt opened meanwhile (busy is fine, §6.1). The box itself is read again by the
    // injector (agentDeliveryLive).
    const keysAtGate = terminalsStore.getLastTakeoverInputAt(tab.id);
    const toAgent = await commands.agentTakesPrompt(tab.id).catch(() => false);
    const untouched = () => terminalsStore.getLastTakeoverInputAt(tab.id) === keysAtGate;
    const typeable = () => {
      const s = agentStateStore.getState(tab.id)?.state;
      return (
        untouched() &&
        (keysAtGate === undefined || Date.now() - keysAtGate >= 2000) &&
        (s === 'idle' || s === 'active')
      );
    };
    try {
      const reason = await holdReason(tab, toAgent);
      // The agent has exited: restart it (§6.2), and the tick delivers once it is up.
      if (reason === NO_AGENT) return (await resumeAgent(tab, byHand, untouched)) ?? 'maiTerm restarted the agent — it goes once the agent is up';
      if (reason) return reason;
      if (!toAgent && !untouched()) return 'someone is typing in the tab';
      // CLAIM it before typing anything: taken off the tab in Rust, atomically. If a reload has
      // moved it to a replacement tab (or a cancel beat us), the take finds nothing and this
      // tab does nothing — the replacement delivers it. Delivering and then removing is what
      // let one follow-up go out from both tabs.
      if (!(await take(tab.id, f.id))) return 'it is no longer on this tab';
      held = true;
      const r = await agentDelivery.tryDeliverNow(tab.id, envelope(f, now, early), typeable);
      if (r === 'delivered') {
        held = false;
        wantedEarly.delete(f.id);
        resumes.delete(tab.id);
        logInfo(`follow-ups: delivered ${f.id.slice(0, 8)} to tab ${tab.id.slice(0, 8)}${early ? ' (early, by hand)' : ''}`);
        return null;
      }
      // Claimed but not typed — the state moved in the gap. Put it back for the next tick.
      await add(tab.id, f);
      held = false;
      return 'the tab changed state just before delivery — try again';
    } catch (e) {
      // The at-most-once cost, named when it is paid: the tab went away (closed, reloaded, its
      // window shut) between the take and the give-back. Never a generic "failed".
      if (held) logWarn(`follow-ups: ${f.id.slice(0, 8)} LOST — taken from tab ${tab.id.slice(0, 8)} but neither delivered nor given back ("${f.text.slice(0, 60)}"): ${e}`);
      else logError(`follow-ups: delivering ${f.id.slice(0, 8)} to tab ${tab.id.slice(0, 8)} failed: ${e}`);
      return String(e);
    } finally {
      delivering.delete(tab.id);
    }
  }

  async function tick() {
    // Scripts waiting for the human: announced once (incl. ones left waiting at launch), and
    // their notices cleared when the waiver preference or an expiry ended the wait.
    announceApprovals();
    settleApprovalNotices();
    // Off means held, not discarded: pending follow-ups stay on their tabs, visible and
    // cancellable, and go out once the feature is back on (§4).
    // Nor while maiTerm is quitting: a note just left for the next launch is due already.
    if (running || !preferencesStore.followUpsLive || terminalsStore.shuttingDown) return;
    running = true;
    try {
      const now = Date.now();
      // A restarted agent that registered has come up. Forget the restart now, while its session
      // entry is there to see: a clean exit later removes the entry, and the stale stamp would
      // read as "it did not come up" (review of 0a090e0).
      for (const [tabId, at] of [...resumes]) {
        const s = agentStateStore.getState(tabId);
        if (s && Math.max(s.updatedAt, s.idleSince ?? 0) > at) resumes.delete(tabId);
      }
      await checkConditions(now);
      await dropExpiredRestartNotes(now);
      let restartNotes = preferencesStore.restartResumeLive ? RESTART_NOTES_PER_TICK : 0;
      for (const ws of workspacesStore.workspaces) {
        // A suspended workspace's tabs have no agents to deliver to; waking one because a
        // timer fired is the human's call (§6.2). Archived tabs wait for their restore.
        if (ws.suspended) continue;
        for (const pane of ws.panes) {
          for (const tab of pane.tabs) {
            if (terminalsStore.shuttingDown) return;
            if (tab.follow_ups?.length && await deliverDue(tab, now, restartNotes > 0)) restartNotes--;
          }
        }
      }
    } finally {
      running = false;
    }
  }

  return {
    init() {
      if (timer) return;
      timer = setInterval(() => { void tick(); }, TICK_MS);
      restartLineTimer = setTimeout(() => { restartLine = false; }, RESTART_LINE_MS);
      // Subscribed whether or not the feature is live: an event that happens while follow-ups are
      // off is still recorded, so it delivers when they are turned back on (§4 — off is held).
      stopTransitions = stackStore.onTransition(onServiceTransition);
      stopShellFeed.push(
        activityStore.onShellPrompt((_tabId, ptyId) => { shellPromptAt.set(ptyId, Date.now()); }),
        activityStore.onCommandBegin((_tabId, ptyId) => { shellBeginAt.set(ptyId, Date.now()); }),
      );
      // A watch script is met in Rust (`watch.rs`), which says so with the tab's new list. Any
      // window may hear it; `mirror` touches only a tab this window has.
      destroyed = false;
      void listen<{ tab_id: string; follow_ups: FollowUp[] }>('follow-ups-changed', (e) => {
        mirror(e.payload.tab_id, e.payload.follow_ups);
      }).then(un => { if (destroyed) un(); else stopRustChanges = un; });
      window.addEventListener('focus', onWake);
      document.addEventListener('visibilitychange', onWake);
      void tick();
    },

    destroy() {
      if (timer) clearInterval(timer);
      timer = undefined;
      clearTimeout(restartLineTimer);
      destroyed = true;
      stopRustChanges?.();
      stopRustChanges = undefined;
      stopTransitions?.();
      stopTransitions = undefined;
      for (const stop of stopShellFeed.splice(0)) stop();
      window.removeEventListener('focus', onWake);
      document.removeEventListener('visibilitychange', onWake);
    },

    /** Schedule one. `author` is "agent" over MCP, "human" from the UI. */
    async create(tabId: string, args: CreateArgs, author: 'agent' | 'human'): Promise<Resolved> {
      const before = locate(tabId);
      if (!before) return { ok: false, reason: 'tab_not_found', detail: 'maiTerm does not know this tab.' };
      // Settled before the pure resolve, which can't await: only a script asks.
      const home = args.when_script != null ? await scriptHome(before.workspaceId, before.tab) : null;
      const loc = locate(tabId);
      if (!loc) return { ok: false, reason: 'tab_not_found', detail: 'maiTerm does not know this tab.' };
      const now = Date.now();
      const r = resolveCreate(args, {
        now,
        // Expired ones will never be delivered, so they don't hold a slot (§6.3).
        pending: (loc.tab.follow_ups ?? []).filter(f => !isExpired(f, now)).length,
        createdLastHour: recentCreations(tabId, now),
        author,
        newId: () => crypto.randomUUID(),
        resolveEvent: (kind, ref) => resolveEvent(loc.workspaceId, kind, ref),
        resolveScriptHome: home ? () => home : undefined,
      });
      if (!r.ok) return r;
      // Counted before the await, so two creates in flight can't both slip under the limit.
      createdAt.get(tabId)!.push(now);
      await add(tabId, r.followUp);
      // Rust decided the approval; the stored copy says what it decided.
      const stored = locate(tabId)?.tab.follow_ups?.find(f => f.id === r.followUp.id) ?? r.followUp;
      announceApprovals();
      return { ok: true, followUp: stored };
    },

    /** Every watch script in this window waiting for the human to allow it, oldest first: the
     *  script half of the Decisions queue (docs/follow-ups.md §5.1). Archived tabs included — a
     *  script on one waits too, and allowing it now lets it run once the tab is restored. */
    get pendingApprovals(): PendingApproval[] {
      return pendingApprovals();
    },

    /** Agents in this window still to be told to carry on after the restart (§6.4), for the
     *  sidebar. Not ones whose workspace is suspended: those wait for the human. */
    get resumingCount(): number {
      if (!restartLine || !preferencesStore.restartResumeLive) return 0;
      const now = Date.now();
      return workspacesStore.workspaces
        .filter(ws => !ws.suspended)
        .flatMap(ws => ws.panes.flatMap(p => p.tabs))
        .filter(t => t.follow_ups?.some(f => isRestartNote(f) && !isExpired(f, now))).length;
    },

    /** The human's Stop on that line: the agents not told yet aren't. */
    async stopResuming(): Promise<void> {
      for (const { tab } of [...everyTab()]) {
        for (const f of (tab.follow_ups ?? []).filter(isRestartNote)) await take(tab.id, f.id);
      }
      logInfo('follow-ups: the human stopped agents carrying on after the restart');
    },

    /** The human declined a watch script: it never runs, and the agent is TOLD — Rust meets it
     *  as declined, and it is delivered like any met follow-up, so the agent doesn't go on
     *  believing it is watching. False: it was no longer there. */
    async reject(tabId: string, id: string): Promise<boolean> {
      const loc = locate(tabId);
      if (!loc) return false;
      const list = await commands.declineTabFollowUpScript(loc.workspaceId, tabId, id);
      if (!list) return false;
      // It is delivered as declined, never as "sent before it happened".
      wantedEarly.delete(id);
      // Its notice is settled by the mirror: a met script no longer needs approval.
      mirror(tabId, list);
      logInfo(`follow-ups: watch script ${id.slice(0, 8)} on tab ${tabId.slice(0, 8)} declined`);
      return true;
    },

    /** The human approved a watch script on its card (§5.1). False: it is no longer there. */
    async approve(tabId: string, id: string): Promise<boolean> {
      const loc = locate(tabId);
      if (!loc) return false;
      const list = await commands.approveTabFollowUpScript(loc.workspaceId, tabId, id);
      if (!list) return false;
      mirror(tabId, list);
      logInfo(`follow-ups: watch script ${id.slice(0, 8)} on tab ${tabId.slice(0, 8)} approved`);
      return true;
    },

    /** This tab's follow-ups, each with where it stands right now. */
    list(tabId: string): FollowUpView[] {
      const now = Date.now();
      const tab = locate(tabId)?.tab;
      const live = preferencesStore.followUpsLive;
      return (tab?.follow_ups ?? []).map(f => {
        const status = statusOf(f, now);
        const waiting = status !== 'due' ? null : !live ? 'held: follow-ups are off'
          : isRestartNote(f) && !preferencesStore.restartResumeLive ? 'resuming working agents after a restart is off'
          : tab ? tabHold(tab) : null;
        return {
          id: f.id,
          text: f.text,
          author: f.author,
          status,
          due_at: f.due.kind === 'at' ? (f.due.at ?? null) : (f.due.met_at ?? null),
          trigger: triggerText(f),
          awaiting_approval: needsApproval(f, preferencesStore.followUpsScriptsUnattended),
          outcome: f.due.outcome ?? null,
          created_at: f.created_at,
          expires_at: f.expires_at ?? null,
          waiting,
        };
      });
    },

    /** The tab a follow-up list belongs to, live or archived — the same search the store's own
     *  operations use, so a caller can't show "nothing" for a tab the store can see. */
    findTab(tabId: string): { tab: Tab; archived: boolean } | null {
      const loc = locate(tabId);
      if (!loc) return null;
      const ws = workspacesStore.workspaces.find(w => w.id === loc.workspaceId);
      return { tab: loc.tab, archived: !!ws?.archived_tabs.some(t => t.id === tabId) };
    },

    /** Remove one from this tab. False if the tab doesn't hold it. */
    async cancel(tabId: string, id: string): Promise<boolean> {
      if (!(await take(tabId, id))) return false;
      wantedEarly.delete(id);
      logInfo(`follow-ups: ${id.slice(0, 8)} cancelled on tab ${tabId.slice(0, 8)}`);
      return true;
    },

    /** The human's "Deliver now": the full gate, only the due time waived. Null when
     *  delivered; otherwise why it was held. Expired ones stay expired — cancel those. */
    async deliverNow(tabId: string, id: string): Promise<string | null> {
      const loc = locate(tabId);
      const f = loc?.tab.follow_ups?.find(x => x.id === id);
      if (!loc || !f) return 'it is no longer on this tab';
      const now = Date.now();
      if (isExpired(f, now)) return 'it has expired — cancel it, or add a new one';
      if (!preferencesStore.followUpsLive) return 'follow-ups are off (Preferences → Overlord)';
      const due = dueAt(f);
      // Early: before its time, or before its event has happened.
      const early = due == null || due > now;
      const held = await deliverOne(loc.tab, f, now, early, true);
      // The agent had to be restarted first. A due one goes on the next tick anyway; an early one
      // the tick would leave alone, so remember that the human asked for it.
      if (held && early && resumes.has(tabId)) wantedEarly.add(id);
      return held;
    },

    /** Relaunch the exited agent in `tabId` through §6.2's gate (an empty shell prompt of its own,
     *  nothing typed since): a Hive's `hiveRestartWorker` or a wake, whose decision stands in for
     *  the human's click, so the preference doesn't hold it. A Hive tab's shell needn't have
     *  shown a prompt since this webview loaded (`promptEvidence`'s `markless`): the shell's own
     *  line probe still has to answer empty. Null when typed; otherwise why not. */
    async relaunchAgent(tabId: string): Promise<string | null> {
      const tab = locate(tabId)?.tab;
      if (!tab) return 'the tab is gone';
      const keys = terminalsStore.getLastTakeoverInputAt(tabId);
      return resumeAgent(tab, true, () => terminalsStore.getLastTakeoverInputAt(tabId) === keys, true);
    },

    /** Run the tick now (tests). */
    tick,
  };
}

export const followUpsStore = createFollowUpsStore();
