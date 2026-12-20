<script lang="ts">
  /** Per-tab task panel (docs/tasks.md §6, docs/tasks-run-order.md).
   *
   *  Deliberately built on the notes-panel pattern — same dock, same drag-resize, same
   *  per-tab persistence — so the muscle memory transfers and there is one mental model
   *  for "side panel" in maiTerm.
   *
   *  THIS TAB'S WORK ONLY, and since 2026-11-29 IN THE ORDER IT RUNS: workstreams in their
   *  stored order, tasks in the list's order, numbered where the queue would start them. The
   *  human arranges that order here (drag, the row menu), and auto-continue walks it.
   *
   *  Every row action lives in ONE menu (right-click, `⋯`, Shift+F10). The strip of glyph
   *  buttons it replaced needed a tooltip per glyph to be read at all. */
  import { tasksStore } from '$lib/stores/tasks.svelte';
  import { overlordStore } from '$lib/stores/overlord.svelte';
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { workspacesStore } from '$lib/stores/workspaces.svelte';
  import { agentStateStore } from '$lib/stores/agentState.svelte';
  import { BLOCKER_LABEL, effectiveStatus, explainBlocked, hasUnmetDeps, isDropped, isInFlight, isParked, laneName, resolveBlockers, type ParkedLookup } from '$lib/tasks/model';
  import { needsCheck, settleHumanStatus } from '$lib/tasks/reviewer';
  import { looksGood as checkLooksGood, looksGoodMany as checkLooksGoodMany, sendBack as checkSendBack } from '$lib/stores/taskCheck';
  import { isRunnable, moveTasks, runOrder, skipReason, streamOrder } from '$lib/tasks/runOrder';
  import { computeDragScrollVelocity } from '$lib/tasks/dragScroll';
  import { isStripHidden } from '$lib/workspace/hiddenTabs';
  import { fmtAge } from '$lib/overlord/format';
  import type { Task, TaskStatus } from '$lib/tauri/types';
  import Icon from '$lib/components/Icon.svelte';
  import IconButton from '$lib/components/ui/IconButton.svelte';
  import Tooltip from '$lib/components/Tooltip.svelte';
  import ContextMenu, { type MenuItem } from '$lib/components/ContextMenu.svelte';
  import TaskAddModal from './TaskAddModal.svelte';
  import TaskText from './TaskText.svelte';
  import LinkedText from '$lib/components/LinkedText.svelte';
  import { linkParts } from '$lib/utils/linkify';
  import { waitingStore } from '$lib/stores/waiting.svelte';
  import { followUpsStore } from '$lib/stores/followUps.svelte';
  import { autoContinueStore } from '$lib/stores/autoContinue.svelte';

  interface Props {
    tabId: string;
    workspaceId: string;
    onclose: () => void;
  }

  let { tabId, workspaceId, onclose }: Props = $props();

  let editingId = $state<string | null>(null);
  let editValue = $state('');
  let detailFor = $state<string | null>(null);
  let detailValue = $state('');
  let confirmingDelete = $state<string | null>(null);
  /** The group whose add button was pressed, or null when the modal is closed. Holding the
   *  workstream id here is what lets the modal ask nothing about destination. */
  let addingTo = $state<{ workstreamId: string | null; name: string | null } | null>(null);
  /** Receipt for the last row action that typed into a terminal, so the row says whether the
   *  agent was actually told. */
  let startedNote = $state<{ id: string; text: string } | null>(null);
  /** Receipt for an action whose row has left the panel (sent to another tab). */
  let receipt = $state<string | null>(null);
  let showDone = $state(false);
  let showParked = $state(false);
  let showDropped = $state(false);
  let showUnclaimed = $state(false);

  /** The workspace list (rendered and rewritten by moves) and the window-wide dependency
   *  universe (`depAll`, so prerequisites carried to another workspace with their tab still
   *  block downstream tasks here). */
  const all = $derived(tasksStore.forWorkspace(workspaceId));
  const depAll = $derived(tasksStore.allInWindow);
  const mine = $derived(all.filter((t) => t.tab_id === tabId));
  const parkedIds = $derived(workspacesStore.parkedTaskIds);

  /** Finished, parked and dropped work each collapse behind their own count — the panel is
   *  for what's in flight. They stay three separate toggles because they mean three
   *  different things: finished, deliberately not started, and decided against. Folding
   *  dropped into done in particular would let "4 done" include work nobody did. */
  const visible = (list: Task[]) =>
    list.filter(
      (t) =>
        (showDone || t.status !== 'done' || needsCheck(t)) &&
        (showParked || !isParked(t.status)) &&
        (showDropped || !isDropped(t.status)),
    );
  const doneCount = $derived(mine.filter((t) => t.status === 'done').length);
  const parkedCount = $derived(mine.filter((t) => isParked(t.status)).length);
  const droppedCount = $derived(mine.filter((t) => isDropped(t.status)).length);

  /** Work nobody owns: released when a tab closed (`releaseTab`), or created unassigned.
   *
   *  This IS the per-tab panel's business — it is the pile you can pick up here, not
   *  another tab's work. It is also the only place a HUMAN can reach it: the board
   *  reassigns workstream and status but never the assignee, so without this control a
   *  released row would be uneditable and undeletable from every surface a person has. */
  const unclaimed = $derived(all.filter((t) => !t.tab_id && isInFlight(t)));

  /** Work in flight on OTHER tabs. One line, not a list — enough to say the board has more,
   *  never enough to become a second board. */
  const elsewhere = $derived(all.filter((t) => t.tab_id && t.tab_id !== tabId && isInFlight(t)).length);

  const streams = $derived(tasksStore.workstreams(workspaceId));
  const streamIds = $derived(new Set(streams.map((w) => w.id)));
  const workstreamName = (id: string | null | undefined) =>
    id ? (streams.find((w) => w.id === id)?.name ?? null) : null;
  /** The group a row renders in: its workstream, or loose when it names none (or one that is
   *  gone) — the same rule `runOrder` uses, so the numbers and the groups agree. */
  const wsOf = (t: Task): string | null =>
    t.workstream_id && streamIds.has(t.workstream_id) ? t.workstream_id : null;

  /** Tasks this tab's agent is working on right now. They stay IN their workstream, marked
   *  where they are, so the panel reads as one flow (a separate Now section above everything
   *  split the running task from its job, 2026-12-01). Uses `effectiveStatus` so a
   *  stored-`active` task held back by an unmet prerequisite reads Blocked instead. */
  const activeTasks = $derived(mine.filter((t) => effectiveStatus(t, depAll, parkedIds) === 'active'));
  const activeIds = $derived(new Set(activeTasks.map((t) => t.id)));

  /** This tab's rows in the order the queue walks them. */
  const order = $derived(runOrder(mine, streams));

  /** The queue position of every row the queue would START, counting from 1. Rows it walks
   *  past (review, blocked, waiting on a prerequisite) get no number: their place shows `↷`. */
  const runNumber = $derived.by(() => {
    const m = new Map<string, number>();
    let n = 0;
    for (const t of order) if (!activeIds.has(t.id) && isRunnable(t, depAll, parkedIds)) m.set(t.id, ++n);
    return m;
  });

  interface Group {
    key: string;
    wsId: string | null;
    name: string | null;
    list: Task[];
    unclaimed?: boolean;
  }

  /** This tab's work, grouped by job, in RUN order: workstreams as stored, loose last. Headings
   *  are unconditional — a workstream is the name of the job these rows belong to, context the
   *  reader needs whether or not a second job happens to be on screen. */
  const groups = $derived.by<Group[]>(() => {
    const out: Group[] = [];
    for (const key of streamOrder(streams)) {
      // Done rows waiting for the human's check are not in the flow: nothing waits on them, and
      // a finished job left between the running task and the next one hid where the work is.
      const list = visible(order.filter((t) => wsOf(t) === key && !needsCheck(t)));
      if (list.length) out.push({ key: key ?? '', wsId: key, name: workstreamName(key), list });
    }
    if (showUnclaimed && unclaimed.length) {
      out.push({ key: '__unclaimed', wsId: null, name: null, list: unclaimed, unclaimed: true });
    }
    return out;
  });
  /** Done rows the agent asked the human to check, in their own section under the flow. */
  const toCheck = $derived(order.filter(needsCheck));
  /** Rows the stop line can sit under: those the flow shows. A check row is out of the flow. */
  const lineSlots = (): string[] =>
    order.filter((x) => !activeIds.has(x.id) && !needsCheck(x) && visible([x]).length).map((x) => x.id);
  /** The row the stop line is DRAWN under: its own task, or, when that row is not in the flow (a
   *  check row, a hidden Done row), the nearest row above it that is. Same place in the run: the
   *  rows in between are finished. The stored line is left as the human drew it. */
  const lineAt = $derived.by(() => {
    const i = ac.stopAfter ? order.findIndex((t) => t.id === ac.stopAfter) : -1;
    for (let j = i; j >= 0; j--) {
      const t = order[j];
      if (!needsCheck(t) && visible([t]).length) return t.id;
    }
    return null;
  });
  /** This tab's auto-continue switch and stop line (docs/tasks-run-order.md §6). The line is
   *  drawn under its task whether or not the switch is on: it is a plan the human made. */
  const ac = $derived(workspacesStore.autoContinueOf(tabId));
  const acReason = $derived(autoContinueStore.reasonFor(tabId));
  const agentIdle = () => {
    const s = agentStateStore.getState(tabId);
    return !!s && s.state === 'idle';
  };

  async function toggleAuto() {
    await autoContinueStore.setOn(tabId, !ac.on, agentIdle());
  }

  async function reviewNow(g: Group) {
    const n = await autoContinueStore.reviewNow(tabId, workspaceId, g.wsId);
    say(
      n > 0
        ? `Asked the agent to review ${n} task${n === 1 ? '' : 's'} in ${g.name ?? 'the loose tasks'}.`
        : n === 0
          ? `Nothing in ${g.name ?? 'the loose tasks'} is waiting for the agent's review.`
          : 'The review request could not reach the agent in this tab.',
    );
  }

  /** The named workstreams this tab shows, in order — what Move to top / up / down / bottom step through. */
  const shownStreams = $derived(groups.filter((g) => g.wsId).map((g) => g.wsId!));

  const STATUS_LABEL: Record<TaskStatus, string> = {
    backlog: 'Parked',
    todo: 'To-do',
    active: 'Active',
    blocked: 'Blocked',
    review: 'Review',
    done: 'Done',
    dropped: 'Dropped',
  };

  /** The chip a row carries. To-do carries none: it is the default, and the run number says
   *  more about it than a label would. */
  function chipOf(t: Task): { text: string; cls: string } | null {
    const eff = effectiveStatus(t, depAll, parkedIds);
    if (eff === 'todo' || eff === 'active') return null;
    // The check strip under the row says it; a Done chip beside it would say less.
    if (needsCheck(t)) return null;
    if (eff === 'review') return { text: 'Agent reviewing', cls: 'review-agent' };
    return { text: STATUS_LABEL[eff], cls: eff };
  }

  /** Where the HEADER's add button files a task, with no picker to answer: the one job this
   *  tab is working on, else loose. The modal names the destination either way. */
  function openHeaderAdd() {
    // `isInFlight`, not `status !== 'done'`: backlog is the parking lot and is exempt from
    // every other in-flight question in the codebase.
    const inFlight = new Set(mine.filter(isInFlight).map((t) => t.workstream_id ?? ''));
    const only = inFlight.size === 1 ? [...inFlight][0] : '';
    addingTo = {
      workstreamId: only || null,
      name: only ? (tasksStore.workstreams(workspaceId).find((w) => w.id === only)?.name ?? null) : null,
    };
  }

  /** The same sentence the Overlord board shows, so the two surfaces cannot tell the reader
   *  different things about one held row. */
  function blockedWhy(t: Task): string {
    return explainBlocked(t, depAll, parkedIds, parkedLookup) ?? 'Waiting on an unfinished prerequisite.';
  }

  const parkedLookup: ParkedLookup = (id) => {
    const held = workspacesStore.parkedTasks.get(id);
    return held
      ? { title: held.task.title, status: held.task.status, tab_id: held.tabId, tab_name: held.tabName }
      : undefined;
  };

  /** The prerequisites actually holding a task up — `waiting` and `parked`, never `met` or
   *  `gone`. Draws on the same resolver the agent tools use. */
  function unmetBlockers(t: Task) {
    return resolveBlockers(t, depAll, parkedIds, parkedLookup).filter(
      (b) => b.state === 'waiting' || b.state === 'parked',
    );
  }

  /** Set a row's lane from the menu. A dependency-blocked row does not move at all: its chip
   *  reads Blocked whatever is stored, and a control whose label cannot move must not move the
   *  value either (the board holds those cards for the same reason). */
  function setStatus(t: Task, status: TaskStatus) {
    if (hasUnmetDeps(t, depAll, parkedIds) && status !== 'dropped') return;
    // The human's own move (`settleHumanStatus`, docs/tasks-run-order.md §6.5).
    tasksStore.update(workspaceId, t.id, settleHumanStatus(t, status));
    if (isParked(status)) showParked = true;
    if (status === 'done') showDone = true;
    if (isDropped(status)) showDropped = true;
  }

  function startEdit(t: Task) {
    editingId = t.id;
    editValue = t.title;
  }

  /** Edits save as you type, not only on blur.
   *
   *  Closing the panel destroys it with the field still focused, and a browser fires no
   *  blur event when the focused element is removed from the document — so a blur-only
   *  commit loses whatever was typed. Cmd+Shift+E is exactly that path. */
  const SAVE_DEBOUNCE_MS = 400;
  let saveTimer: ReturnType<typeof setTimeout> | null = null;

  function queueSave(fn: () => void) {
    if (saveTimer) clearTimeout(saveTimer);
    saveTimer = setTimeout(fn, SAVE_DEBOUNCE_MS);
  }

  function saveTitle(id: string, title: string) {
    if (title.trim()) tasksStore.update(workspaceId, id, { title: title.trim() });
  }

  function saveDetail(id: string, detail: string) {
    const current = all.find((t) => t.id === id);
    const next = detail.trim();
    if (current && (current.detail ?? '') !== next) {
      tasksStore.update(workspaceId, id, { detail: next || null });
    }
  }

  function commitEdit() {
    const id = editingId;
    if (!id) return;
    if (saveTimer) clearTimeout(saveTimer);
    saveTitle(id, editValue);
    editingId = null;
  }

  function toggleDetail(t: Task) {
    if (detailFor === t.id) {
      commitDetail();
      return;
    }
    detailFor = t.id;
    detailValue = t.detail ?? '';
  }

  /** The row a press landed in, set before the description box's blur. A press inside the open
   *  row (a link under the box, a note being selected) saves without closing it: closing
   *  unmounted the link between mousedown and click, so nothing opened. */
  let pressIn: string | null = null;
  function blurDetail() {
    if (detailFor && pressIn === detailFor) {
      if (saveTimer) clearTimeout(saveTimer);
      saveDetail(detailFor, detailValue);
      return;
    }
    commitDetail();
  }

  function commitDetail() {
    const id = detailFor;
    if (!id) return;
    if (saveTimer) clearTimeout(saveTimer);
    saveDetail(id, detailValue);
    detailFor = null;
  }

  /** Add into the workstream whose button was pressed. Nothing is inferred here — the
   *  destination came from the press, and the lane came from the modal. */
  function addToGroup(v: { title: string; detail: string | null; status: TaskStatus }) {
    if (!addingTo) return;
    // `add` is idempotent by normalized title: a matching row on this tab is returned instead
    // of created, and the patch it applies carries neither `detail` nor, usually, `status`.
    // Compare ids to find out which happened, and say so either way.
    const existing = new Set(tasksStore.forWorkspace(workspaceId).map((t) => t.id));
    const row = tasksStore.add(workspaceId, {
      title: v.title,
      detail: v.detail,
      status: v.status,
      tab_id: tabId,
      origin: 'human',
      workstream_id: addingTo.workstreamId,
    });
    const merged = existing.has(row.id);
    if (merged) {
      // The lane is the human's instruction and applies either way. The description only
      // fills a gap — overwriting one the row already carries would lose whatever it said.
      const patch: Partial<Task> = { status: v.status };
      if (v.detail && !row.detail) patch.detail = v.detail;
      tasksStore.update(workspaceId, row.id, patch);
      note(
        row.id,
        v.detail && row.detail
          ? 'Merged into the task already called that — it kept its own description.'
          : 'Merged into the task already called that.',
      );
    }
    // A row you just touched must not be invisible behind a collapsed toggle.
    if (isParked(v.status)) showParked = true;
    if (v.status === 'done') showDone = true;
    if (isDropped(v.status)) showDropped = true;
    addingTo = null;
  }

  /** This tab's watch scripts waiting to be allowed (docs/follow-ups.md §5.1): a decision this
   *  agent is waiting on, so it sits above its tasks, like a blocked task's question. */
  const approvals = $derived(followUpsStore.pendingApprovals.filter((a) => a.tabId === tabId));

  /** One-row receipt, cleared after a few seconds. */
  function note(id: string, text: string) {
    startedNote = { id, text };
    setTimeout(() => { if (startedNote?.id === id) startedNote = null; }, 6000);
  }

  function say(text: string) {
    receipt = text;
    setTimeout(() => { if (receipt === text) receipt = null; }, 7000);
  }

  // ── Check it (docs/tasks-run-order.md §6.5) ────────────────────────────────────────────
  // A Done row the agent asked the human to look at. It already counts as done; these two
  // are what the human does once they have looked.
  let changesFor = $state<string | null>(null);
  let changesText = $state('');

  function looksGood(t: Task) {
    if (changesFor === t.id) {
      changesFor = null;
      changesText = '';
    }
    const r = checkLooksGood(t.id);
    if (!r.ok) say(r.error);
  }

  function markAllGood() {
    const ids = toCheck.map((t) => t.id);
    if (ids.length === 0) return;
    if (changesFor && ids.includes(changesFor)) {
      changesFor = null;
      changesText = '';
    }
    const r = checkLooksGoodMany(ids);
    if (!r.ok) say(r.error);
  }

  function openChanges(t: Task) {
    changesFor = t.id;
    changesText = '';
    focusSoon('textarea[data-changes]');
  }

  async function sendBack(t: Task, text: string) {
    if (!text.trim()) return;
    changesFor = null;
    const r = await checkSendBack(t.id, text);
    if (!r.ok) {
      say(r.error);
      return;
    }
    say(
      `“${r.title}” is back in To-do with your note, ` +
        (r.place === 'first_loose'
          ? 'first among the tasks in no workstream (those run last). '
          : r.place === 'first'
            ? 'first in the queue. '
            : 'on no tab. ') +
        (r.told === 'delivered'
          ? 'The agent was told.'
          : r.told === 'held'
            ? 'The agent will be told once the draft or dialog in its input box clears.'
            : r.told === 'queue'
              ? 'Auto-continue hands it over when its turn comes.'
              : 'No agent was told.'),
    );
  }

  /** "Start now": move the row to Active and tell this tab's agent to start on it now.
   *
   *  Through the engine, because it types into a terminal and that has to go through the same
   *  guards and ledger as every other injection. Not a supervisor action — the human clicked
   *  it, so it works with Overlord switched off. */
  async function start(t: Task) {
    const r = await overlordStore.startTask(t.id);
    // Say what actually reached the agent. "Active" on the board and "the agent has been
    // told" are different facts.
    note(
      t.id,
      r.told === 'tab'
        ? 'Agent told.'
        : r.told === 'agent'
          ? 'No agent in the tab could take it — Overlord will pass it on.'
          : 'Marked Active. Nothing could be told — the tab is not reachable.',
    );
  }

  function setAssignee(t: Task, mineNow: boolean) {
    tasksStore.update(workspaceId, t.id, { tab_id: mineNow ? tabId : null });
  }

  /** Through the engine, like the board's delete — a task the human removes has to reach
   *  whoever was carrying it, or the agent puts it back on its next list re-send. */
  function remove(id: string) {
    void overlordStore.deleteTask(id);
    confirmingDelete = null;
  }

  // ── Selection ──────────────────────────────────────────────────────────────────────────
  // Shift/Cmd-click picks several rows; the bar and the row menu then act on all of them.
  let selected = $state<string[]>([]);
  const selectedSet = $derived(new Set(selected));
  /** The rows on screen in the run groups, in run order — what a selection can hold. Not
   *  `order`: that keeps every status, so a shift-range would sweep up collapsed Done/Parked/
   *  Dropped rows and the Now rows between its ends, and a bulk "Dropped" would retract
   *  finished work nobody could see. */
  const selectableIds = $derived(groups.filter((g) => !g.unclaimed).flatMap((g) => g.list.filter((t) => !activeIds.has(t.id)).map((t) => t.id)));
  /** The selection in run order, minus anything no longer on screen (finished, collapsed,
   *  gone Active, sent away). */
  const selectedInOrder = $derived(selectableIds.filter((id) => selectedSet.has(id)));
  /** What the selection really holds right now. A row selected and then gone Active (into
   *  Now) or finished stays in `selected` but is out of every bulk action, so it must not
   *  look selected or make its own menu act on the others. */
  const liveSelected = $derived(new Set(selectedInOrder));
  // A row that leaves the run groups leaves the selection for good, so it can't come back
  // selected (sent back to To-do, or finished while Done is shown) without a click.
  $effect(() => {
    if (selected.some((id) => !liveSelected.has(id))) selected = selected.filter((id) => liveSelected.has(id));
  });

  function toggleSelect(t: Task, range: boolean) {
    if (range && selected.length) {
      const ids = selectableIds;
      const [a, b] = [ids.indexOf(selected[selected.length - 1]), ids.indexOf(t.id)].sort((x, y) => x - y);
      if (a >= 0 && b >= 0) {
        selected = [...new Set([...selected, ...ids.slice(a, b + 1)])];
        return;
      }
    }
    selected = selectedSet.has(t.id) ? selected.filter((x) => x !== t.id) : [...selected, t.id];
  }
  /** The rows an action from `t`'s menu applies to: the whole selection when `t` is in it. */
  const targetsFor = (t: Task) => (liveSelected.has(t.id) && selectedInOrder.length > 1 ? selectedInOrder : [t.id]);

  // ── Moving ─────────────────────────────────────────────────────────────────────────────

  /** Move rows to the top of their workstream, and that workstream to the top of this tab's
   *  order, so the queue takes them next. Loose rows always run last, so for them this is
   *  the top of the loose group. */
  const urlsIn = (text: string) => [...new Set(linkParts(text).flatMap((p) => ('url' in p ? [p.url] : [])))];

  function moveToTop(ids: string[]) {
    // Each row stays in its OWN workstream: a selection spanning two jobs moves each part to
    // the top of its job, never files them all into the first row's.
    const byWs = new Map<string | null, string[]>();
    for (const id of ids) {
      const row = all.find((t) => t.id === id);
      if (!row) continue;
      const k = wsOf(row);
      byWs.set(k, [...(byWs.get(k) ?? []), id]);
    }
    for (const [ws, part] of byWs) {
      const head = order.find((t) => wsOf(t) === ws && !ids.includes(t.id) && !activeIds.has(t.id));
      tasksStore.moveTasks(workspaceId, part, ws, head?.id ?? null, tabId);
    }
    // One job: it also goes first, so the queue really takes these next.
    const [only] = byWs.size === 1 ? [...byWs.keys()] : [null];
    if (only && shownStreams[0] && shownStreams[0] !== only) tasksStore.moveWorkstream(workspaceId, only, shownStreams[0]);
  }

  function stepWorkstream(wsId: string, dir: -1 | 1) {
    const i = shownStreams.indexOf(wsId);
    const j = i + dir;
    if (i < 0 || j < 0 || j >= shownStreams.length) return;
    // Before the neighbour going up; before the one after the neighbour going down.
    const before = dir < 0 ? shownStreams[j] : (streams[streams.findIndex((w) => w.id === shownStreams[j]) + 1]?.id ?? null);
    tasksStore.moveWorkstream(workspaceId, wsId, before);
  }

  function moveWorkstreamToEdge(wsId: string, edge: 'top' | 'bottom') {
    if (edge === 'top') {
      const first = shownStreams[0];
      if (!first || first === wsId) return;
      tasksStore.moveWorkstream(workspaceId, wsId, first);
      return;
    }
    const last = shownStreams[shownStreams.length - 1];
    if (!last || last === wsId) return;
    const idx = streams.findIndex((w) => w.id === last);
    const before = idx >= 0 ? (streams[idx + 1]?.id ?? null) : null;
    tasksStore.moveWorkstream(workspaceId, wsId, before);
  }

  // ── New and renamed workstreams ────────────────────────────────────────────────────────
  /** A workstream being named in place. With `ids`, the rows that move into it once named;
   *  without, it becomes an empty heading to drag rows into. */
  let pendingWs = $state<{ ids: string[] } | null>(null);
  /** Headings made here that no row has joined yet. Rust drops a workstream with no tasks
   *  when it saves, so these live only in the panel until a row lands in one. */
  let emptyHeadings = $state<{ key: string; name: string }[]>([]);
  let emptySeq = 0;
  /** The heading whose name is being edited: a workstream id, '' for the loose group. */
  let renaming = $state<string | null>(null);

  function focusSoon(selector: string) {
    // Explicit, not `autofocus`: Svelte's autofocus only fires when nothing else has focus,
    // which is false when the keyboard opened this (CLAUDE.md, "autofocus is not focus").
    requestAnimationFrame(() => panelEl?.querySelector<HTMLInputElement>(selector)?.focus());
  }

  function newWorkstream(ids: string[]) {
    pendingWs = { ids };
    selected = [];
    focusSoon('input[data-pending-ws]');
  }

  function commitPendingWs(name: string) {
    const p = pendingWs;
    pendingWs = null;
    const v = name.trim();
    if (!p || !v) return;
    const w = tasksStore.ensureWorkstream(workspaceId, v);
    if (!w) return;
    if (p.ids.length) tasksStore.moveTasks(workspaceId, p.ids, w.id, null, tabId);
    else emptyHeadings = [...emptyHeadings, { key: `new-${++emptySeq}`, name: w.name }];
  }

  function startRename(key: string) {
    renaming = key;
    focusSoon('input[data-rename]');
  }

  function commitRename(key: string, name: string) {
    // Escape clears `renaming` before the input goes; a blur arriving after that is not a save.
    if (renaming !== key) return;
    renaming = null;
    const v = name.trim();
    if (!v) return;
    if (key === '') {
      // Naming the loose group turns its rows into a real workstream in one step.
      const w = tasksStore.ensureWorkstream(workspaceId, v);
      const loose = order.filter((t) => wsOf(t) === null && !activeIds.has(t.id)).map((t) => t.id);
      if (w && loose.length) tasksStore.moveTasks(workspaceId, loose, w.id, null, tabId);
    } else if (workstreamName(key) !== v) {
      tasksStore.renameWorkstream(workspaceId, key, v);
    }
  }

  /** The workstream id a drop on group `key` lands in, creating one for an empty heading. */
  function resolveGroup(key: string): { ok: boolean; wsId: string | null } {
    if (key === '__unclaimed') return { ok: false, wsId: null };
    const empty = emptyHeadings.find((h) => h.key === key);
    if (empty) {
      const w = tasksStore.ensureWorkstream(workspaceId, empty.name);
      emptyHeadings = emptyHeadings.filter((h) => h.key !== key);
      return { ok: !!w, wsId: w?.id ?? null };
    }
    return { ok: true, wsId: key || null };
  }

  // ── Send to tab ────────────────────────────────────────────────────────────────────────

  /** Tabs in this workspace a task can be handed to: terminal tabs in the strip, not this one.
   *  Hive and service tabs are never targets (`isStripHidden`). */
  const sendTargets = $derived.by(() => {
    const ws = workspacesStore.workspaces.find((w) => w.id === workspaceId);
    if (!ws) return [];
    return ws.panes
      .flatMap((p) => p.tabs)
      .filter((t) => t.id !== tabId && (t.tab_type ?? 'terminal') === 'terminal' && !isStripHidden(t));
  });

  /** Hand rows to another tab: each goes last in its own workstream there, and its agent is told — the
   *  HUMAN pressed this, so the notice carries the human's authority the way Start now does
   *  (docs/tasks-run-order.md §5). It does not start them. */
  async function sendTo(ids: string[], target: { id: string; name: string; custom_name?: boolean }) {
    // Never work in flight here: an Active row would arrive Active on the other tab, whose
    // queue then reads "still Active" at every turn end, while this agent keeps working on a
    // task no longer on its list.
    const rows = ids
      .map((id) => all.find((t) => t.id === id))
      .filter((t): t is Task => !!t && effectiveStatus(t, depAll, parkedIds) !== 'active');
    if (!rows.length) return;
    ids = rows.map((t) => t.id);
    tasksStore.mutate(workspaceId, (list) => {
      let next = list.map((t) => (ids.includes(t.id) ? { ...t, tab_id: target.id, updated_at: new Date().toISOString() } : t));
      for (const t of rows) next = moveTasks(next, [t.id], t.workstream_id ?? null, null, target.id);
      return next;
    });
    selected = [];
    const name = target.name;
    // Each row keeps its workstream and goes last within it on that tab, so WHERE it runs
    // depends on where that workstream sits in the order. Say that, not "the end of your list".
    const list = rows
      .map((t) => `"${t.title}" (task id ${t.id}${t.workstream_id ? `, workstream "${workstreamName(t.workstream_id) ?? ''}"` : ''})`)
      .join(', ');
    const text =
      `Your human handed you ${rows.length === 1 ? `a task: ${list}` : `${rows.length} tasks: ${list}`}. ` +
      `${rows.length === 1 ? "It's" : "They're"} on your maiTerm task list now, last in ${rows.length === 1 ? 'its' : 'their'} workstream. ` +
      `Finish what you're on first; track ${rows.length === 1 ? 'it' : 'them'} with the maiTerm task tools.`;
    const told = agentStateStore.getState(target.id) ? await overlordStore.tellTabOutcome(target.id, text) : 'refused';
    say(
      `Sent ${rows.length === 1 ? `“${rows[0].title}”` : `${rows.length} tasks`} to ${name}. ` +
        (told === 'delivered'
          ? 'Its agent was told.'
          : told === 'held'
            ? 'Its agent will be told once the draft or dialog in its input box clears.'
            : 'No agent there was told — it is on that tab’s list.'),
    );
  }
  const tabLabel = (t: { name: string }) => t.name;
  const sendItems = (ids: () => string[]): MenuItem[] =>
    sendTargets.map((t) => ({ label: tabLabel(t), action: () => void sendTo(ids(), t) }));

  // ── Menus ──────────────────────────────────────────────────────────────────────────────
  let menu = $state<{ x: number; y: number; items: MenuItem[]; anchor?: HTMLElement | null; forId?: string } | null>(null);

  function openMenuAt(e: MouseEvent | null, el: HTMLElement | null, items: MenuItem[], forId?: string) {
    let x = 0, y = 0;
    if (e && e.type === 'contextmenu') {
      x = e.clientX;
      y = e.clientY;
    } else if (el) {
      const r = el.getBoundingClientRect();
      x = r.left;
      y = r.bottom + 2;
    }
    menu = { x, y, items, anchor: e?.type === 'contextmenu' ? null : el, forId };
  }

  function taskMenu(t: Task, isUnclaimed: boolean): MenuItem[] {
    const ids = () => targetsFor(t);
    const many = targetsFor(t).length > 1;
    const depBlocked = hasUnmetDeps(t, depAll, parkedIds);
    const finished = t.status === 'done' || isDropped(t.status);
    const otherStreams = streams.filter((w) => w.id !== wsOf(t));
    const items: MenuItem[] = [];
    if (many) items.push({ label: `${targetsFor(t).length} selected`, action: () => {}, disabled: true });
    if (needsCheck(t) && !many) {
      items.push(
        { label: 'Looks good', action: () => looksGood(t) },
        { label: 'Needs changes…', action: () => openChanges(t) },
        { label: '', action: () => {}, separator: true },
      );
    }
    if (isUnclaimed) {
      items.push({ label: many ? 'Claim for this tab' : 'Claim for this tab', action: () => ids().forEach((id) => tasksStore.update(workspaceId, id, { tab_id: tabId })) });
    } else {
      items.push(
        {
          label: depBlocked ? 'Start now (waiting on a prerequisite)' : 'Start now',
          action: () => void start(t),
          disabled: many || depBlocked || finished,
        },
        { label: 'Move to top', action: () => moveToTop(ids()), disabled: finished },
        ac.stopAfter === t.id || lineAt === t.id
          ? { label: 'Remove the stop line', action: () => void autoContinueStore.setStopAfter(tabId, null) }
          // Not on a check row: it is out of the flow, so a line under it would be drawn nowhere.
          : { label: 'Stop after this', action: () => void autoContinueStore.setStopAfter(tabId, t.id), disabled: many || needsCheck(t) },
      );
    }
    items.push({ label: '', action: () => {}, separator: true });
    const inFlightHere = effectiveStatus(t, depAll, parkedIds) === 'active';
    items.push(
      inFlightHere
        ? { label: 'Send to tab (not while Active)', action: () => {}, disabled: true }
        : { label: 'Send to tab', action: () => {}, submenu: sendItems(ids) },
    );
    if (!isUnclaimed) {
      items.push({
        label: 'Move to workstream',
        action: () => {},
        submenu: [
          { label: 'New workstream…', action: () => newWorkstream(ids()) },
          ...(otherStreams.length || wsOf(t) ? [{ label: '', action: () => {}, separator: true }] : []),
          ...otherStreams.map((w) => ({ label: w.name, action: () => tasksStore.moveTasks(workspaceId, ids(), w.id, null, tabId) })),
          ...(wsOf(t) ? [{ label: 'No workstream', action: () => tasksStore.moveTasks(workspaceId, ids(), null, null, tabId) }] : []),
        ],
      });
      const each = (fn: (row: Task) => void) => () =>
        ids().forEach((id) => {
          const row = all.find((x) => x.id === id);
          if (row) fn(row);
        });
      items.push({
        label: 'Set status',
        action: () => {},
        disabled: depBlocked,
        submenu: [
          { label: 'To-do', action: each((r) => setStatus(r, 'todo')) },
          { label: 'Agent review', action: each((r) => setStatus(r, 'review')) },
          { label: 'Done', action: each((r) => setStatus(r, 'done')) },
          { label: 'Dropped (decided against)', action: each((r) => setStatus(r, 'dropped')) },
        ],
      });
      items.push({ label: '', action: () => {}, separator: true });
      if (isDropped(t.status)) {
        // Only the dropped rows in a mixed selection: a Review or Blocked row beside them keeps its
        // status (a plain write would skip `setStatus` and the reviewer bookkeeping).
        items.push({ label: 'Restore to To-do', action: each((r) => { if (isDropped(r.status)) tasksStore.update(workspaceId, r.id, { status: 'todo' }); }) });
      } else if (!finished) {
        items.push(
          isParked(t.status)
            ? {
                label: 'Unpark',
                // Per row, not only the clicked one: only parked rows, and a dependency-blocked
                // one elsewhere in the selection keeps the hold the old ↑ button gave it.
                action: each((r) => { if (isParked(r.status) && !hasUnmetDeps(r, depAll, parkedIds)) tasksStore.update(workspaceId, r.id, { status: 'todo' }); }),
                disabled: depBlocked,
              }
            : { label: 'Park for later', action: each((r) => setStatus(r, 'backlog')), disabled: depBlocked },
        );
      }
      items.push({
        label: 'Unassign from this tab',
        action: each((r) => setAssignee(r, false)),
      });
    }
    items.push({ label: '', action: () => {}, separator: true });
    items.push({ label: 'Delete…', danger: true, disabled: many, action: () => (confirmingDelete = t.id) });
    return items;
  }

  function groupMenu(g: Group): MenuItem[] {
    const ids = () => g.list.filter((t) => t.status !== 'done' && !isDropped(t.status)).map((t) => t.id);
    if (g.unclaimed) return [];
    const items: MenuItem[] = [
      { label: 'Add a task…', action: () => (addingTo = { workstreamId: g.wsId, name: g.name }) },
      { label: g.wsId ? 'Rename' : 'Name these tasks as a workstream…', action: () => startRename(g.key) },
    ];
    if (g.wsId) {
      const i = shownStreams.indexOf(g.wsId);
      items.push(
        { label: '', action: () => {}, separator: true },
        { label: 'Move to top', action: () => moveWorkstreamToEdge(g.wsId!, 'top'), disabled: i <= 0 },
        { label: 'Move up', action: () => stepWorkstream(g.wsId!, -1), disabled: i <= 0 },
        { label: 'Move down', action: () => stepWorkstream(g.wsId!, 1), disabled: i < 0 || i >= shownStreams.length - 1 },
        { label: 'Move to bottom', action: () => moveWorkstreamToEdge(g.wsId!, 'bottom'), disabled: i < 0 || i >= shownStreams.length - 1 },
      );
    }
    const agentReviews = g.list.filter((t) => t.status === 'review' && (t.reviewer ?? '') === 'agent').length;
    items.push(
      { label: '', action: () => {}, separator: true },
      {
        label: agentReviews ? `Review now (${agentReviews} waiting for the agent)` : 'Review now',
        action: () => void reviewNow(g),
        disabled: !agentReviews,
      },
      { label: 'Send workstream to tab', action: () => {}, submenu: sendItems(ids) },
    );
    // Offer what the workstream's rows can actually take: a parked workstream gets Unpark all, an
    // active one Park all, a mixed one both. Each skips a dependency-blocked row, as the row menu does.
    // Re-read at click time: the menu can stay open while an agent moves a row.
    const rows = () => g.list.map((r) => all.find((x) => x.id === r.id)).filter((r): r is Task => !!r);
    const parkable = () => rows().filter((r) => r.status === 'todo' && !hasUnmetDeps(r, depAll, parkedIds));
    const unparkable = () => rows().filter((r) => isParked(r.status) && !hasUnmetDeps(r, depAll, parkedIds));
    const canUnpark = unparkable().length > 0;
    const canPark = parkable().length > 0;
    if (canUnpark)
      items.push({ label: 'Unpark all', action: () => unparkable().forEach((r) => tasksStore.update(workspaceId, r.id, { status: 'todo' })) });
    if (canPark || !canUnpark)
      items.push({
        label: 'Park all',
        action: () => parkable().forEach((r) => tasksStore.update(workspaceId, r.id, { status: 'backlog' })),
        disabled: !canPark,
      });
    return items;
  }

  const addMenu = (): MenuItem[] => [
    { label: 'Add a task…', action: openHeaderAdd },
    { label: 'New workstream…', action: () => newWorkstream([]) },
  ];

  function rowKeydown(e: KeyboardEvent, t: Task, isUnclaimed: boolean) {
    if ((e.key === 'F10' && e.shiftKey) || e.key === 'ContextMenu') {
      e.preventDefault();
      openMenuAt(null, e.currentTarget as HTMLElement, taskMenu(t, isUnclaimed), t.id);
      return;
    }
    // Alt+↑/↓ moves the row by one place within its workstream, from the keyboard.
    if (e.altKey && (e.key === 'ArrowUp' || e.key === 'ArrowDown') && !isUnclaimed) {
      e.preventDefault();
      const sibs = order.filter((x) => wsOf(x) === wsOf(t) && !activeIds.has(x.id));
      const i = sibs.findIndex((x) => x.id === t.id);
      if (e.key === 'ArrowUp' && i > 0) tasksStore.moveTasks(workspaceId, [t.id], wsOf(t), sibs[i - 1].id, tabId);
      if (e.key === 'ArrowDown' && i >= 0 && i < sibs.length - 1) tasksStore.moveTasks(workspaceId, [t.id], wsOf(t), sibs[i + 2]?.id ?? null, tabId);
      requestAnimationFrame(() => panelEl?.querySelector<HTMLElement>(`[data-row-id="${t.id}"]`)?.focus());
    }
  }

  function rowClick(e: MouseEvent, t: Task, isUnclaimed: boolean) {
    // Only rows a bulk action can act on: not the Now section, not finished or collapsed ones.
    if (isUnclaimed || !selectableIds.includes(t.id)) return;
    if (e.shiftKey || e.metaKey || e.ctrlKey) {
      e.preventDefault();
      toggleSelect(t, e.shiftKey);
    }
  }

  // ── Drag ───────────────────────────────────────────────────────────────────────────────
  // Pointer events, not HTML5 drag-and-drop: the drop targets include the tab strip, which
  // is another component, and the target is found by `elementFromPoint` on its existing
  // `data-tab-id`. The order is written once, on release.
  type DropTarget =
    | { kind: 'row'; id: string; after: boolean; group: string }
    | { kind: 'group'; group: string; after: boolean }
    | { kind: 'newws' }
    | { kind: 'tab'; tabId: string };
  let drag = $state<{
    kind: 'task' | 'ws' | 'stop';
    ids: string[];
    wsId: string | null;
    label: string;
    x: number;
    y: number;
    active: boolean;
  } | null>(null);
  let dropTarget = $state<DropTarget | null>(null);
  let dropLine = $state<number | null>(null);
  let listsEl = $state<HTMLElement | null>(null);
  let litTab: HTMLElement | null = null;
  let startX = 0, startY = 0;
  let scrollRaf: number | null = null;
  let lastScrollTs = 0;
  let scrollRemainder = 0;

  function stopAutoScroll() {
    if (scrollRaf !== null) {
      cancelAnimationFrame(scrollRaf);
      scrollRaf = null;
    }
    lastScrollTs = 0;
    scrollRemainder = 0;
  }

  function lightTab(el: HTMLElement | null) {
    if (litTab === el) return;
    // The strip is another component, so its scoped styles can't be reached from here: an
    // inline outline marks the tab a drop would send the task to, and is removed on release.
    if (litTab) litTab.style.outline = '';
    litTab = el;
    if (el) el.style.outline = '2px solid var(--accent)';
  }

  function beginDrag(e: PointerEvent, d: { kind: 'task' | 'ws' | 'stop'; ids: string[]; wsId: string | null; label: string }) {
    if (e.button !== 0) return;
    e.preventDefault();
    startX = e.clientX;
    startY = e.clientY;
    drag = { ...d, x: e.clientX, y: e.clientY, active: false };
    window.addEventListener('pointermove', onDragMove);
    window.addEventListener('pointerup', onDragEnd);
    window.addEventListener('pointercancel', onDragCancel);
    window.addEventListener('keydown', onDragKey, true);
  }

  function onDragKey(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.stopPropagation();
      endDrag(false);
    }
  }

  function resolveEdgeTarget(edge: 'top' | 'bottom', listRect: DOMRect, base: number) {
    if (!drag?.active || !listsEl) return;
    if (drag.kind === 'ws') {
      const sections = Array.from(
        listsEl.querySelectorAll<HTMLElement>(
          'section[data-group-key]:not([data-group-key="__unclaimed"]):not([data-empty-heading])',
        ),
      );
      if (!sections.length) return;
      let target: HTMLElement | undefined;
      if (edge === 'top') {
        target = sections.find((s) => s.getBoundingClientRect().bottom > listRect.top) ?? sections[0];
      } else {
        for (let i = sections.length - 1; i >= 0; i--) {
          if (sections[i].getBoundingClientRect().top < listRect.bottom) {
            target = sections[i];
            break;
          }
        }
        target ??= sections[sections.length - 1];
      }
      const group = target.dataset.groupKey!;
      const r = target.getBoundingClientRect();
      if (group === '') {
        dropTarget = { kind: 'group', group, after: false };
        dropLine = r.top - base;
      } else {
        const after = edge === 'bottom';
        dropTarget = { kind: 'group', group, after };
        dropLine = (after ? r.bottom : r.top) - base;
      }
      return;
    }

    if (drag.kind === 'stop') {
      const slotSet = new Set(lineSlots());
      const rows = Array.from(
        listsEl.querySelectorAll<HTMLElement>('[data-group-key]:not([data-group-key="__unclaimed"]) [data-row-id]'),
      ).filter((row) => slotSet.has(row.dataset.rowId!));
      if (!rows.length) return;
      let idx: number;
      if (edge === 'top') {
        const found = rows.findIndex((row) => row.getBoundingClientRect().bottom > listRect.top);
        idx = found >= 0 ? found : 0;
      } else {
        idx = rows.length - 1;
        for (let i = rows.length - 1; i >= 0; i--) {
          if (rows[i].getBoundingClientRect().top < listRect.bottom) {
            idx = i;
            break;
          }
        }
      }
      const target = rows[idx];
      const group = target.closest<HTMLElement>('[data-group-key]')?.dataset.groupKey;
      if (group === undefined) return;
      const r = target.getBoundingClientRect();
      // A stop line can only sit under a valid slot: at the very top slot, snap under it
      // rather than above it (where `endDrag` would resolve `ids[-1]` to null and drop it).
      const after = edge === 'bottom' || idx === 0;
      dropTarget = { kind: 'row', id: target.dataset.rowId!, after, group };
      dropLine = (after ? r.bottom : r.top) - base;
      return;
    }

    type EdgeItem =
      | { kind: 'row'; el: HTMLElement; group: string; id: string }
      | { kind: 'group'; el: HTMLElement; group: string };
    const items: EdgeItem[] = [];
    for (const section of listsEl.querySelectorAll<HTMLElement>(
      'section[data-group-key]:not([data-group-key="__unclaimed"])',
    )) {
      const group = section.dataset.groupKey!;
      const rows = section.querySelectorAll<HTMLElement>('[data-row-id]');
      if (rows.length) {
        for (const row of rows) items.push({ kind: 'row', el: row, group, id: row.dataset.rowId! });
      } else {
        items.push({ kind: 'group', el: section, group });
      }
    }
    if (!items.length) return;
    let item: EdgeItem | undefined;
    if (edge === 'top') {
      item = items.find((x) => x.el.getBoundingClientRect().bottom > listRect.top) ?? items[0];
    } else {
      for (let i = items.length - 1; i >= 0; i--) {
        if (items[i].el.getBoundingClientRect().top < listRect.bottom) {
          item = items[i];
          break;
        }
      }
      item ??= items[items.length - 1];
    }
    const r = item.el.getBoundingClientRect();
    if (item.kind === 'row') {
      const after = edge === 'bottom';
      dropTarget = { kind: 'row', id: item.id, after, group: item.group };
      dropLine = (after ? r.bottom : r.top) - base;
    } else {
      dropTarget = { kind: 'group', group: item.group, after: true };
      dropLine = r.bottom - base;
    }
  }

  function updateDropTarget(clientX: number, clientY: number) {
    if (!drag?.active) return;
    const el = document.elementFromPoint(clientX, clientY) as HTMLElement | null;
    dropTarget = null;
    dropLine = null;
    const tabEl = el?.closest<HTMLElement>('.tab[data-tab-id]') ?? null;
    const tabTarget = tabEl?.dataset.tabId;
    if (drag.kind === 'task' && tabEl && tabTarget && tabTarget !== tabId && sendTargets.some((t) => t.id === tabTarget)) {
      lightTab(tabEl);
      dropTarget = { kind: 'tab', tabId: tabTarget };
      return;
    }
    lightTab(null);
    if (!el || !panelEl?.contains(el) || !listsEl) return;
    const listRect = listsEl.getBoundingClientRect();
    if (listRect.height <= 0) return;
    const base = listRect.top - listsEl.scrollTop;
    // When hovering the panel header/footer while auto-scrolling, resolve the edge target
    // directly from the flow DOM rather than probing at a fixed Y offset (which can hit
    // margins, banners, to-check/elsewhere sections, or the scrollbar track).
    if (
      clientY < listRect.top ||
      clientY > listRect.bottom ||
      (!listsEl.contains(el) && (clientY <= listRect.top || clientY >= listRect.bottom))
    ) {
      resolveEdgeTarget(clientY <= listRect.top ? 'top' : 'bottom', listRect, base);
      return;
    }
    if (drag.kind === 'task' && el.closest('[data-newws]')) {
      dropTarget = { kind: 'newws' };
      return;
    }
    const groupEl = el.closest<HTMLElement>('[data-group-key]');
    if (!groupEl) return;
    const group = groupEl.dataset.groupKey!;
    if (group === '__unclaimed') return;
    if (drag.kind === 'ws') {
      if (group === '' && groupEl.dataset.emptyHeading === undefined) {
        // Loose always runs last: dropping "on" it means at the end of the named ones.
        const r = groupEl.getBoundingClientRect();
        dropTarget = { kind: 'group', group, after: false };
        dropLine = r.top - base;
        return;
      }
      if (groupEl.dataset.emptyHeading !== undefined) return;
      const r = groupEl.getBoundingClientRect();
      const after = clientY > r.top + r.height / 2;
      dropTarget = { kind: 'group', group, after };
      dropLine = (after ? r.bottom : r.top) - base;
      return;
    }
    const rowEl = el.closest<HTMLElement>('[data-row-id]');
    if (drag.kind === 'stop' && !rowEl) return;
    if (rowEl && groupEl.contains(rowEl)) {
      const r = rowEl.getBoundingClientRect();
      const after = clientY > r.top + r.height / 2;
      dropTarget = { kind: 'row', id: rowEl.dataset.rowId!, after, group };
      dropLine = (after ? r.bottom : r.top) - base;
    } else {
      const r = groupEl.getBoundingClientRect();
      dropTarget = { kind: 'group', group, after: true };
      dropLine = r.bottom - base;
    }
  }

  function dragScrollVelocity(): number {
    if (!drag?.active || !listsEl || !panelEl || dropTarget?.kind === 'tab') return 0;
    const listRect = listsEl.getBoundingClientRect();
    const panelRect = panelEl.getBoundingClientRect();
    return computeDragScrollVelocity({
      clientX: drag.x,
      clientY: drag.y,
      rect: listRect,
      scrollTop: listsEl.scrollTop,
      scrollHeight: listsEl.scrollHeight,
      clientHeight: listsEl.clientHeight,
      overshootTopPx: Math.max(0, listRect.top - panelRect.top),
      overshootBottomPx: Math.max(0, panelRect.bottom - listRect.bottom),
    });
  }

  function stepAutoScroll(ts: number) {
    scrollRaf = null;
    if (!drag?.active || !listsEl) {
      stopAutoScroll();
      return;
    }
    const v = dragScrollVelocity();
    if (v === 0) {
      stopAutoScroll();
      return;
    }
    const dt = lastScrollTs ? Math.min(0.05, Math.max(0, (ts - lastScrollTs) / 1000)) : 1 / 60;
    lastScrollTs = ts;
    if (scrollRemainder !== 0 && Math.sign(scrollRemainder) !== Math.sign(v)) {
      scrollRemainder = 0;
    }
    scrollRemainder += v * dt;
    const delta = scrollRemainder > 0 ? Math.floor(scrollRemainder) : Math.ceil(scrollRemainder);
    if (delta !== 0) {
      scrollRemainder -= delta;
      const prev = listsEl.scrollTop;
      listsEl.scrollTop = prev + delta;
      if (listsEl.scrollTop === prev) {
        stopAutoScroll();
        return;
      }
      updateDropTarget(drag.x, drag.y);
    }
    scrollRaf = requestAnimationFrame(stepAutoScroll);
  }

  function syncAutoScroll() {
    if (dragScrollVelocity() === 0) {
      stopAutoScroll();
      return;
    }
    if (scrollRaf === null) {
      lastScrollTs = 0;
      scrollRaf = requestAnimationFrame(stepAutoScroll);
    }
  }

  function onDragMove(e: PointerEvent) {
    if (!drag) return;
    if (!drag.active && Math.hypot(e.clientX - startX, e.clientY - startY) < 4) return;
    drag.active = true;
    drag.x = e.clientX;
    drag.y = e.clientY;
    updateDropTarget(e.clientX, e.clientY);
    syncAutoScroll();
  }

  function onDragEnd() {
    endDrag(true);
  }

  function onDragCancel() {
    endDrag(false);
  }

  function endDrag(commit: boolean) {
    stopAutoScroll();
    window.removeEventListener('pointermove', onDragMove);
    window.removeEventListener('pointerup', onDragEnd);
    window.removeEventListener('pointercancel', onDragCancel);
    window.removeEventListener('keydown', onDragKey, true);
    lightTab(null);
    const d = drag;
    const t = dropTarget;
    drag = null;
    dropTarget = null;
    dropLine = null;
    if (!commit || !d?.active || !t) return;
    if (d.kind === 'task') {
      if (t.kind === 'tab') {
        const target = sendTargets.find((x) => x.id === t.tabId);
        if (target) void sendTo(d.ids, target);
      } else if (t.kind === 'newws') {
        newWorkstream(d.ids);
      } else {
        // Released over one of the dragged rows (a jiggle on the grip, a drag dropped back
        // where it began): nothing moves. Treated as "no target" it would append them last.
        if (t.kind === 'row' && d.ids.includes(t.id)) return;
        const g = resolveGroup(t.group);
        if (!g.ok) return;
        let before: string | null = null;
        if (t.kind === 'row') {
          const rows = groups.find((x) => x.key === t.group)?.list.filter((x) => !d.ids.includes(x.id)) ?? [];
          const i = rows.findIndex((x) => x.id === t.id);
          before = t.after ? (rows[i + 1]?.id ?? null) : t.id;
          // Dropped below the last visible row: after the row it was dropped on, which may sit
          // before hidden (done/parked) rows of the same job — still the visible order.
          if (t.after && !rows[i + 1]) before = null;
        }
        tasksStore.moveTasks(workspaceId, d.ids, g.wsId, before, tabId);
      }
      selected = [];
    } else if (d.kind === 'stop' && t.kind === 'row') {
      // Under the row it was dropped on, or above it — under the row before it in the order.
      const ids = lineSlots();
      const i = ids.indexOf(t.id);
      const under = t.after ? t.id : (ids[i - 1] ?? null);
      if (under) void autoContinueStore.setStopAfter(tabId, under);
    } else if (d.kind === 'ws' && d.wsId && t.kind === 'group') {
      let before: string | null;
      if (t.group === '') before = null;
      else if (t.after) before = streams[streams.findIndex((w) => w.id === t.group) + 1]?.id ?? null;
      else before = t.group;
      if (before !== d.wsId) tasksStore.moveWorkstream(workspaceId, d.wsId, before);
    }
  }

  $effect(() => () => {
    // Unmounted mid-drag (the panel closed): drop the window listeners, auto-scroll, and tab outline.
    stopAutoScroll();
    window.removeEventListener('pointermove', onDragMove);
    window.removeEventListener('pointerup', onDragEnd);
    window.removeEventListener('pointercancel', onDragCancel);
    window.removeEventListener('keydown', onDragKey, true);
    if (litTab) litTab.style.outline = '';
  });

  // ── Drag-resize from the left edge (NotesPanel.svelte:198) ──
  let dragging = $state(false);
  let dragStartX = 0;
  let dragStartWidth = 0;
  let panelEl = $state<HTMLElement | null>(null);

  function handleResizePointerDown(e: PointerEvent) {
    e.preventDefault();
    dragging = true;
    dragStartX = e.clientX;
    dragStartWidth = preferencesStore.tasksWidth;
    (e.target as HTMLElement).setPointerCapture(e.pointerId);
  }

  function handleResizePointerMove(e: PointerEvent) {
    if (!dragging) return;
    const delta = dragStartX - e.clientX;
    const paneWidth = panelEl?.parentElement?.clientWidth ?? window.innerWidth;
    const maxWidth = Math.floor(paneWidth * 0.9);
    preferencesStore.setTasksWidth(Math.max(200, Math.min(maxWidth, dragStartWidth + delta)));
  }

  function handleResizePointerUp() {
    dragging = false;
  }
</script>

<svelte:window onpointerdowncapture={() => (pressIn = null)} />

<div
  class="tasks-panel"
  class:dragging-rows={drag?.active}
  bind:this={panelEl}
  style:width="{preferencesStore.tasksWidth}px"
  style:min-width="{preferencesStore.tasksWidth}px"
>
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="resize-handle"
    onpointerdown={handleResizePointerDown}
    onpointermove={handleResizePointerMove}
    onpointerup={handleResizePointerUp}
  ></div>

  <div class="panel-header">
    <span class="title">Tasks</span>
    <span class="spacer"></span>
    <Tooltip text={ac.on
      ? 'On: each time the agent finishes a turn with nothing Active, it gets the next task in this list' + (ac.stopAfter ? ', down to the stop line.' : '.') + ' Click to turn off.'
      : 'Hand the agent the next task in this list each time it finishes one' + (ac.stopAfter ? ', down to the stop line.' : '.')}>
      <button class="auto" aria-pressed={ac.on} onclick={() => void toggleAuto()}>
        <span class="knob" aria-hidden="true"></span>Auto-continue
      </button>
    </Tooltip>
    <IconButton
      tooltip="Add a task or a workstream"
      aria-haspopup="menu"
      onclick={(e: MouseEvent) => openMenuAt(e, e.currentTarget as HTMLElement, addMenu())}
    >
      <Icon name="plus" size={13} />
    </IconButton>
    <IconButton tooltip="Close tasks" onclick={onclose}>
      <Icon name="close" size={13} />
    </IconButton>
  </div>

  <div class="lists" bind:this={listsEl} onscroll={() => { if (drag?.active) updateDropTarget(drag.x, drag.y); }}>
    <!-- Each opens its card in the corner of this tab's terminal (WaitingCorner): the card
         itself was too cramped to answer in here. -->
    {#each approvals as a (a.followUp.id)}
      <button class="waiting-btn approval-slot" data-kind="decision" onclick={() => waitingStore.open(tabId, a.followUp.id)}>
        <span class="wk">A watch script to allow · {fmtAge(a.followUp.created_at)}</span>
        <span class="wq">{a.followUp.due.label ?? 'Watch script'}</span>
      </button>
    {/each}

    {#if acReason}
      <p class="receipt" role="status">{acReason}</p>
    {/if}
    {#if receipt}
      <p class="receipt" role="status">{receipt}</p>
    {/if}

    {#if selectedInOrder.length > 1}
      <div class="selbar" role="toolbar" aria-label="Selected tasks">
        <span>{selectedInOrder.length} selected</span>
        <span class="spacer"></span>
        <button onclick={() => newWorkstream(selectedInOrder)}>Group into new workstream</button>
        <button
          aria-haspopup="menu"
          onclick={(e) => openMenuAt(e, e.currentTarget, sendItems(() => selectedInOrder))}
        >Send to tab</button>
        <button class="clear" aria-label="Clear the selection" onclick={() => (selected = [])}>
          <Icon name="close" size={11} />
        </button>
      </div>
    {/if}

    {#if activeTasks.length === 0 && groups.length === 0 && toCheck.length === 0 && approvals.length === 0 && !pendingWs && emptyHeadings.length === 0}
      <p class="empty">
        {#if mine.length}
          Nothing in flight on this tab — the counts below hold the rest.
        {:else}
          Nothing tracked on this tab yet. Add one with + above — the agent here reads and
          updates the same list, top to bottom.
        {/if}
      </p>
    {/if}

    {#snippet taskRow(t: Task, isUnclaimed: boolean, wsLabel: string | null = null, inNow = false)}
      <!-- `inNow`: the row the agent is running, shown where it sits in its workstream. -->
      {@const why = isUnclaimed || inNow ? null : skipReason(t, depAll, parkedIds)}
      {@const chip = inNow ? null : chipOf(t)}
      {@const n = runNumber.get(t.id)}
      <!-- Focusable so the keyboard can reach the row menu (Shift+F10) and move it (Alt+↑/↓). -->
      <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
      <li
        class="task"
        class:done={t.status === 'done' && !needsCheck(t)}
        class:parked={isParked(t.status)}
        class:dropped={isDropped(t.status)}
        class:sel={liveSelected.has(t.id)}
        class:running={inNow}
        class:menu-open={menu?.forId === t.id}
        class:drag-src={drag?.active && drag.ids.includes(t.id)}
        data-row-id={t.id}
        tabindex="0"
        onkeydown={(e) => { if (e.target === e.currentTarget) rowKeydown(e, t, isUnclaimed); }}
        onclick={(e) => rowClick(e, t, isUnclaimed)}
        onpointerdowncapture={(e) => (pressIn = (e.target as Element | null)?.closest?.('textarea.detail') ? null : t.id)}
        oncontextmenu={(e) => { e.preventDefault(); openMenuAt(e, null, taskMenu(t, isUnclaimed), t.id); }}
      >
        <div class="task-main">
          {#if !isUnclaimed && !inNow}
            <!-- svelte-ignore a11y_no_static_element_interactions -->
            <span
              class="grip"
              aria-hidden="true"
              onpointerdown={(e) =>
                beginDrag(e, {
                  kind: 'task',
                  ids: liveSelected.has(t.id) && selectedInOrder.length > 1 ? selectedInOrder : [t.id],
                  wsId: wsOf(t),
                  label: liveSelected.has(t.id) && selectedInOrder.length > 1 ? `${selectedInOrder.length} tasks` : t.title,
                })}
            >⠿</span>
          {:else}
            <span class="grip-space"></span>
          {/if}
          <span class="num" class:skip={!!why}>
            {#if inNow}
              <span class="active-spinner" aria-hidden="true"></span>
            {:else if n}
              {n}
            {:else if why}
              ↷
            {/if}
          </span>

          <div class="title-col">
            {#if editingId === t.id}
              <input
                class="edit-input"
                data-title-edit
                bind:value={editValue}
                oninput={() => editingId && queueSave(() => saveTitle(editingId!, editValue))}
                onblur={commitEdit}
                onkeydown={(e) => {
                  if (e.key === 'Enter') commitEdit();
                  if (e.key === 'Escape') editingId = null;
                }}
              />
            {:else}
              <button
                class="task-title"
                ondblclick={() => { startEdit(t); focusSoon('input[data-title-edit]'); }}
                onclick={(e) => {
                  if (e.shiftKey || e.metaKey || e.ctrlKey) return; // selection, handled by the row
                  toggleDetail(t);
                }}
              >
                {t.title}{#if chip}<span class="chip {chip.cls}">{chip.text}</span>{/if}
              </button>
            {/if}
            {#if why}
              <span class="why">{t.status === 'blocked' || !hasUnmetDeps(t, depAll, parkedIds) ? why : blockedWhy(t)}</span>
            {/if}
            {#if wsLabel}
              <span class="active-ws">{wsLabel}</span>
            {/if}
          </div>

          {#if confirmingDelete === t.id}
            <span class="confirm">
              <button class="confirm-yes" onclick={() => remove(t.id)}>Delete</button>
              <button class="confirm-no" onclick={() => (confirmingDelete = null)}>Keep</button>
            </span>
          {:else}
            <button
              class="more"
              aria-label="Actions for {t.title}"
              aria-haspopup="menu"
              onclick={(e) => { e.stopPropagation(); openMenuAt(e, e.currentTarget, taskMenu(t, isUnclaimed), t.id); }}
            >⋯</button>
          {/if}
        </div>

        <!-- Only what is actually HOLDING IT UP, naming the holding tab when the prerequisite
             is parked with an archived one, so it is recoverable rather than mysterious. -->
        {#if unmetBlockers(t).length}
          <div class="deps selectable">
            waiting on {unmetBlockers(t)
              .map((b) =>
                b.state === 'parked'
                  ? b.title
                    ? `${b.title} (parked with “${b.parked_with?.tab_name}”)`
                    : 'a task parked with an archived tab'
                  : b.status
                    ? `${b.title} (${laneName(b.status)})`
                    : b.title,
              )
              .join(', ')}
          </div>
        {/if}

        <!-- What the agent stopped on, when it isn't another task: the question stays
             here instead of scrolling away in the agent's output. -->
        {#if t.blocker && t.status === 'blocked'}
          <button class="waiting-btn blocker-slot" data-kind={t.blocker.kind} onclick={() => waitingStore.open(tabId, t.id, t.id)}>
            <span class="wk">{BLOCKER_LABEL[t.blocker.kind]} · {fmtAge(t.blocker.asked_at)}</span>
            <span class="wq"><TaskText text={t.blocker.question} of={t.id} links={false} /></span>
          </button>
        {/if}

        {#if needsCheck(t) && !inNow}
          <div class="check-slot">
            {#if changesFor === t.id}
              <textarea
                class="changes"
                data-changes
                rows="2"
                placeholder="What needs changing?"
                bind:value={changesText}
                onkeydown={(e) => {
                  if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) { e.preventDefault(); void sendBack(t, changesText); }
                  if (e.key === 'Escape') { e.stopPropagation(); changesFor = null; }
                }}
              ></textarea>
              <span class="check-actions">
                <button class="check-btn primary" disabled={!changesText.trim()} onclick={() => void sendBack(t, changesText)}>Send back</button>
                <button class="check-btn" onclick={() => (changesFor = null)}>Cancel</button>
              </span>
            {:else}
              <span class="check-label selectable">Done · the agent asked you to check it</span>
              <span class="check-actions">
                <button class="check-btn primary" onclick={() => looksGood(t)}>Looks good</button>
                <button class="check-btn" onclick={() => openChanges(t)}>Needs changes…</button>
              </span>
            {/if}
          </div>
        {/if}

        {#if detailFor === t.id}
          <textarea
            onfocus={() => (pressIn = null)}
            class="detail"
            placeholder="Notes, acceptance criteria, links…"
            bind:value={detailValue}
            oninput={() => detailFor && queueSave(() => saveDetail(detailFor!, detailValue))}
            onblur={blurDetail}
          ></textarea>
          <!-- The text box can't hold a link, so the addresses in it are listed as links here. -->
          {#if urlsIn(detailValue).length}
            <ul class="detail-links">
              {#each urlsIn(detailValue) as u (u)}<li><LinkedText text={u} /></li>{/each}
            </ul>
          {/if}
          <!-- What the row strip used to say with glyphs and tooltips (age, who added it), in
               words, where there is room for them. -->
          <p class="meta selectable">
            Added {fmtAge(t.created_at)} ago{#if t.origin !== 'human'} by {t.origin === 'imported' ? "an import from the agent's own list" : t.origin}{/if}.
          </p>
        {:else if t.detail}
          <!-- Not a button: text in a button can't be selected, and a link can't sit in one. A click
               that isn't the end of a text selection opens the full text. -->
          <!-- svelte-ignore a11y_no_static_element_interactions -->
          <div
            class="detail-preview selectable"
            role="button"
            tabindex="0"
            onclick={() => { if (!window.getSelection()?.toString()) toggleDetail(t); }}
            onkeydown={(e) => { if (e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); toggleDetail(t); } }}
          ><LinkedText text={t.detail} /></div>
        {/if}

        <!-- The log, below the spec: `detail` says what the task is, these say what happened
             to it. Newest last so it reads as a transcript, and only while expanded. -->
        {#if detailFor === t.id && t.notes?.length}
          <ol class="notes">
            {#each t.notes as n, i (`${n.at}-${i}`)}
              <li class="note" class:by-agent={n.by !== 'human'}>
                <span class="note-when">{fmtAge(n.at)}</span>
                <span class="note-text"><TaskText text={n.text} of={t.id} /></span>
              </li>
            {/each}
          </ol>
        {/if}
        {#if startedNote?.id === t.id}
          <p class="started-note selectable">{startedNote.text}</p>
        {/if}
      </li>
    {/snippet}

    {#each groups as group (group.key)}
      <section class="ws-group" data-group-key={group.key} class:drag-src={drag?.active && drag.kind === 'ws' && drag.wsId === group.wsId && !!group.wsId}>
        <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
        <h4
          class="group"
          oncontextmenu={(e) => { if (group.unclaimed) return; e.preventDefault(); openMenuAt(e, null, groupMenu(group)); }}
        >
          {#if group.wsId && renaming !== group.key}
            <!-- svelte-ignore a11y_no_static_element_interactions -->
            <span
              class="grip ws-grip"
              aria-hidden="true"
              onpointerdown={(e) => beginDrag(e, { kind: 'ws', ids: [], wsId: group.wsId, label: group.name ?? '' })}
            >⠿</span>
          {/if}
          {#if renaming === group.key}
            <input
              class="ws-name-input"
              data-rename
              value={group.wsId ? (group.name ?? '') : ''}
              placeholder="Name this workstream"
              aria-label="Workstream name"
              onblur={(e) => commitRename(group.key, e.currentTarget.value)}
              onkeydown={(e) => {
                if (e.key === 'Enter') e.currentTarget.blur();
                if (e.key === 'Escape') renaming = null;
              }}
            />
          {:else}
            <!-- svelte-ignore a11y_no_static_element_interactions -->
            <span class="group-name" ondblclick={() => !group.unclaimed && startRename(group.key)}>
              {#if group.unclaimed}<span class="group-loose">Unclaimed — nobody is on these</span>
              {:else if group.name}{group.name}
              {:else}<span class="group-loose">No workstream</span>{/if}
            </span>
          {/if}
          <span class="group-count">{group.list.length}</span>
          <!-- Not on the unclaimed pile: that group is an ASSIGNMENT bucket whose rows come from
               every job at once, so there is no destination a press of it could mean. -->
          {#if !group.unclaimed}
            <Tooltip text="Add a task to {group.name ?? 'no workstream'}">
              <button
                class="group-add"
                aria-label="Add a task to {group.name ?? 'no workstream'}"
                onclick={() => (addingTo = { workstreamId: group.wsId, name: group.name })}
              >
                <Icon name="plus" size={11} />
              </button>
            </Tooltip>
            <button
              class="more group-more"
              aria-label="Actions for {group.name ?? 'loose tasks'}"
              aria-haspopup="menu"
              onclick={(e) => openMenuAt(e, e.currentTarget, groupMenu(group))}
            >⋯</button>
          {/if}
        </h4>
        <ul class="task-list">
          {#each group.list as t (t.id)}
            {@render taskRow(t, !!group.unclaimed, null, activeIds.has(t.id))}
            {#if !group.unclaimed && lineAt === t.id && activeIds.has(t.id)}
              <!-- The line's task is the one running: it is the last one. Not draggable from
                   here; the row menu removes it. -->
              <li class="stop-line static">
                <span>Stops after this task</span>
              </li>
            {:else if !group.unclaimed && lineAt === t.id}
              <!-- The stop line: auto-continue runs the task above it and nothing below.
                   Drag it to move it; Alt+↑/↓ moves it from the keyboard. -->
              <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
              <li
                class="stop-line"
                class:drag-src={drag?.active && drag.kind === 'stop'}
                tabindex="0"
                aria-label="Stop line: auto-continue stops after “{t.title}”"
                onpointerdown={(e) => beginDrag(e, { kind: 'stop', ids: [], wsId: null, label: 'Stop here' })}
                onkeydown={(e) => {
                  if (!e.altKey || (e.key !== 'ArrowUp' && e.key !== 'ArrowDown')) return;
                  e.preventDefault();
                  const ids = lineSlots();
                  const i = ids.indexOf(t.id);
                  const j = e.key === 'ArrowUp' ? i - 1 : i + 1;
                  if (i >= 0 && j >= 0 && j < ids.length) {
                    void autoContinueStore.setStopAfter(tabId, ids[j]);
                    requestAnimationFrame(() => panelEl?.querySelector<HTMLElement>('.stop-line')?.focus());
                  }
                }}
              >
                <span>Stop here</span>
                <button
                  class="stop-x"
                  aria-label="Remove the stop line"
                  onpointerdown={(e) => e.stopPropagation()}
                  onclick={() => void autoContinueStore.setStopAfter(tabId, null)}
                >
                  <Icon name="close" size={10} />
                </button>
              </li>
            {/if}
          {/each}
        </ul>
      </section>
    {/each}

    {#each emptyHeadings as h (h.key)}
      <section class="ws-group" data-group-key={h.key} data-empty-heading>
        <h4 class="group">
          <span class="group-name">{h.name}</span>
          <button class="more group-more" aria-label="Remove the empty heading {h.name}" onclick={() => (emptyHeadings = emptyHeadings.filter((x) => x.key !== h.key))}>
            <Icon name="close" size={11} />
          </button>
        </h4>
        <p class="ws-empty">Drag tasks here, or use Move to workstream on a task.</p>
      </section>
    {/each}

    {#if toCheck.length}
      <!-- Out of the flow: finished work nothing waits on, for the human's look. -->
      <section class="to-check" aria-label="For you to check">
        <h4 class="group">
          <span class="group-name">For you to check</span>
          <span class="group-count">{toCheck.length}</span>
          <button type="button" class="check-all-btn" onclick={markAllGood}>Mark all good</button>
        </h4>
        <ul class="task-list">
          {#each toCheck as t (t.id)}
            {@render taskRow(t, false, workstreamName(wsOf(t)))}
          {/each}
        </ul>
      </section>
    {/if}

    {#if pendingWs}
      <section class="ws-group pending">
        <div class="group">
          <input
            class="ws-name-input"
            data-pending-ws
            placeholder="Name the new workstream"
            aria-label="New workstream name"
            onblur={(e) => commitPendingWs(e.currentTarget.value)}
            onkeydown={(e) => {
              if (e.key === 'Enter') e.currentTarget.blur();
              if (e.key === 'Escape') pendingWs = null;
            }}
          />
        </div>
        <p class="ws-empty">
          {pendingWs.ids.length
            ? `${pendingWs.ids.length === 1 ? 'The task moves' : `${pendingWs.ids.length} tasks move`} here once it has a name. Enter to save, Escape to cancel.`
            : 'Enter to save, Escape to cancel.'}
        </p>
      </section>
    {/if}

    {#if drag?.active && drag.kind === 'task'}
      <div class="newws-drop" class:hover={dropTarget?.kind === 'newws'} data-newws>
        Drop here to start a new workstream
      </div>
    {/if}

    {#if dropLine !== null}
      <div class="drop-line" style:top="{dropLine}px" aria-hidden="true"></div>
    {/if}

    {#if elsewhere > 0}
      <!-- A pointer, never a list. The moment this shows other tabs' work it stops being a
           per-tab panel and starts being a cramped second board. -->
      <p class="elsewhere">
        {elsewhere} task{elsewhere === 1 ? '' : 's'} in flight on other tabs{#if preferencesStore.overlordEnabled} — see the board{/if}.
      </p>
    {/if}
  </div>

  {#if unclaimed.length || parkedCount || doneCount || droppedCount}
    <div class="panel-foot">
      {#if unclaimed.length > 0}
        <button class="foot-toggle" aria-pressed={showUnclaimed} onclick={() => (showUnclaimed = !showUnclaimed)}>{unclaimed.length} unclaimed</button>
      {/if}
      {#if parkedCount > 0}
        <button class="foot-toggle" aria-pressed={showParked} onclick={() => (showParked = !showParked)}>{parkedCount} parked</button>
      {/if}
      {#if doneCount > 0}
        <button class="foot-toggle" aria-pressed={showDone} onclick={() => (showDone = !showDone)}>{doneCount} done</button>
      {/if}
      {#if droppedCount > 0}
        <button class="foot-toggle" aria-pressed={showDropped} onclick={() => (showDropped = !showDropped)}>{droppedCount} dropped</button>
      {/if}
    </div>
  {/if}
</div>

{#if drag?.active}
  <div class="drag-ghost" style:left="{drag.x + 12}px" style:top="{drag.y + 8}px" aria-hidden="true">
    {drag.label}
  </div>
{/if}

{#if menu}
  <ContextMenu items={menu.items} x={menu.x} y={menu.y} anchor={menu.anchor ?? null} onclose={() => (menu = null)} />
{/if}

{#if addingTo}
  <TaskAddModal
    workstreamName={addingTo.name}
    onsubmit={addToGroup}
    oncancel={() => (addingTo = null)}
  />
{/if}

<style>
  .tasks-panel {
    display: flex;
    flex-direction: column;
    background: var(--bg-medium);
    border-left: 1px solid var(--bg-light);
    position: relative;
    overflow: hidden;
  }
  .tasks-panel.dragging-rows { cursor: grabbing; user-select: none; }

  .resize-handle {
    position: absolute;
    top: 0;
    left: -3px;
    width: 6px;
    height: 100%;
    cursor: col-resize;
    z-index: 10;
  }
  .resize-handle:hover,
  .resize-handle:active {
    background: var(--accent);
    opacity: 0.3;
  }

  .panel-header {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 8px;
    border-bottom: 1px solid var(--bg-light);
    flex-shrink: 0;
  }
  .title {
    font-size: 11px;
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--fg-dim);
  }
  .spacer { flex: 1; }

  /* The filters, at the foot: they hold the rows that are NOT in the run, so they sit after it
     and leave the header to what acts on the run. */
  .panel-foot {
    border-top: 1px solid var(--bg-light);
    display: flex;
    flex-shrink: 0;
    flex-wrap: wrap;
    gap: 2px 12px;
    padding: 6px 10px;
  }
  .foot-toggle {
    background: none;
    border: none;
    color: var(--fg-dim);
    cursor: pointer;
    font-size: 11px;
    padding: 0;
  }
  .foot-toggle:hover { color: var(--fg); }
  .foot-toggle[aria-pressed='true'] { color: var(--accent); text-decoration: underline; text-underline-offset: 3px; }
  .foot-toggle:focus-visible { outline: 1px solid var(--accent); outline-offset: 2px; }

  /* The run switch: the one control in the header that changes what the agent does next, so
     it is the one that reads as a switch rather than an icon. */
  .auto {
    align-items: center;
    background: none;
    border: 1px solid var(--bg-light);
    border-radius: 999px;
    color: var(--fg-dim);
    cursor: pointer;
    display: flex;
    font-size: 10.5px;
    gap: 6px;
    padding: 2px 8px 2px 3px;
  }
  .auto .knob {
    background: var(--bg-light);
    border-radius: 999px;
    height: 12px;
    position: relative;
    transition: background 0.15s;
    width: 22px;
  }
  .auto .knob::after {
    background: var(--fg-dim);
    border-radius: 50%;
    content: '';
    height: 8px;
    left: 2px;
    position: absolute;
    top: 2px;
    transition: transform 0.15s, background 0.15s;
    width: 8px;
  }
  .auto[aria-pressed='true'] { border-color: color-mix(in srgb, var(--green, #9ece6a) 55%, transparent); color: var(--green, #9ece6a); }
  .auto[aria-pressed='true'] .knob { background: color-mix(in srgb, var(--green, #9ece6a) 35%, transparent); }
  .auto[aria-pressed='true'] .knob::after { background: var(--green, #9ece6a); transform: translateX(10px); }
  .auto:focus-visible { outline: 1px solid var(--accent); outline-offset: 2px; }
  @media (prefers-reduced-motion: reduce) {
    .auto .knob, .auto .knob::after { transition: none; }
  }

  .stop-line {
    align-items: center;
    color: var(--yellow, #e0af68);
    cursor: grab;
    display: flex;
    font-size: 10px;
    gap: 6px;
    margin: 2px 8px;
    touch-action: none;
    user-select: none;
  }
  .stop-line::before, .stop-line::after {
    background: repeating-linear-gradient(90deg, var(--yellow, #e0af68) 0 5px, transparent 5px 9px);
    content: '';
    flex: 1;
    height: 1px;
  }
  .stop-line:focus-visible { outline: 1px solid var(--yellow, #e0af68); outline-offset: 2px; }
  .stop-line.drag-src { opacity: 0.4; }
  .stop-line.static { cursor: default; }
  .stop-x {
    background: none;
    border: none;
    color: var(--fg-dim);
    cursor: pointer;
    display: flex;
    order: 3;
    padding: 1px;
  }
  .stop-x:hover { color: var(--fg); }

  .lists {
    flex: 1;
    overflow-y: auto;
    padding: 4px 0 12px;
    position: relative;
  }

  .empty {
    color: var(--fg-dim);
    font-size: 11px;
    line-height: 1.5;
    margin: 10px 10px 0;
  }

  .receipt {
    background: color-mix(in srgb, var(--accent) 10%, transparent);
    border-radius: 4px;
    color: var(--fg);
    font-size: 11px;
    line-height: 1.4;
    margin: 6px 8px;
    padding: 5px 8px;
  }

  .selbar {
    align-items: center;
    background: color-mix(in srgb, var(--accent) 14%, transparent);
    border-radius: 5px;
    display: flex;
    flex-wrap: wrap;
    font-size: 11px;
    gap: 6px;
    margin: 6px 8px;
    padding: 5px 6px 5px 8px;
  }
  .selbar button {
    background: none;
    border: 1px solid color-mix(in srgb, var(--accent) 45%, transparent);
    border-radius: 4px;
    color: var(--fg);
    cursor: pointer;
    font-size: 11px;
    padding: 1px 7px;
  }
  .selbar button:hover { background: color-mix(in srgb, var(--accent) 22%, transparent); }
  .selbar .clear { border: none; color: var(--fg-dim); display: flex; padding: 2px; }

  .approval-slot { margin: 6px 8px 4px; }
  /* A question in short, coloured by its kind as its card is (BlockerCard); the card opens in
     the terminal's corner. */
  .waiting-btn {
    --kind: var(--orange, #ff9e64);
    display: flex;
    flex-direction: column;
    gap: 2px;
    width: calc(100% - 16px);
    padding: 5px 8px;
    border: 1px solid color-mix(in srgb, var(--kind) 55%, transparent);
    border-left: 3px solid var(--kind);
    border-radius: 4px;
    background: color-mix(in srgb, var(--kind) 12%, transparent);
    color: var(--fg);
    font: inherit;
    font-size: 11px;
    text-align: left;
    cursor: pointer;
    overflow-wrap: anywhere;
  }
  .waiting-btn[data-kind='action'] { --kind: var(--red, #f7768e); }
  .waiting-btn[data-kind='external'] { --kind: var(--cyan, #7dcfff); }
  .waiting-btn:hover,
  .waiting-btn:focus-visible { background: color-mix(in srgb, var(--kind) 22%, transparent); }
  .waiting-btn .wk { color: var(--kind); font-size: 9.5px; text-transform: uppercase; letter-spacing: 0.06em; }
  .waiting-btn .wq {
    font-weight: 600;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }

  .group-loose { font-style: italic; opacity: 0.7; text-transform: none; letter-spacing: 0; }

  .task.running {
    background: color-mix(in srgb, var(--accent) 7%, transparent);
    box-shadow: inset 2px 0 0 var(--accent);
  }

  .to-check {
    border-top: 1px solid var(--bg-light);
    margin-top: 8px;
    padding-top: 2px;
  }

  .to-check .group {
    align-items: center;
  }

  .check-all-btn {
    --kind: var(--green, #9ece6a);
    background: color-mix(in srgb, var(--kind) 18%, transparent);
    border: 1px solid color-mix(in srgb, var(--kind) 45%, transparent);
    border-radius: 3px;
    color: var(--fg);
    cursor: pointer;
    flex: none;
    font: inherit;
    font-size: 10px;
    font-weight: 500;
    letter-spacing: 0;
    padding: 1px 7px;
    text-transform: none;
  }
  .check-all-btn:hover { background: color-mix(in srgb, var(--kind) 30%, transparent); }
  .check-all-btn:focus-visible { outline: 1px solid var(--accent); outline-offset: 1px; }

  .active-spinner {
    animation: active-spin 1.1s linear infinite;
    border: 1.5px solid color-mix(in srgb, var(--accent) 28%, transparent);
    border-radius: 50%;
    border-top-color: var(--accent);
    display: inline-block;
    height: 10px;
    vertical-align: -1px;
    width: 10px;
  }

  @keyframes active-spin {
    to { transform: rotate(360deg); }
  }

  @media (prefers-reduced-motion: reduce) {
    .active-spinner {
      animation: none;
      background: var(--accent);
      border-color: var(--accent);
      height: 6px;
      width: 6px;
    }
  }

  .title-col {
    display: flex;
    flex: 1;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
  }

  .active-ws {
    color: var(--fg-dim);
    font-size: 10px;
    line-height: 1.25;
    opacity: 0.8;
    overflow-wrap: anywhere;
  }

  /* A workstream is a different JOB, and the separation has to outweigh the hairline
     between two rows of the SAME job. */
  .ws-group + .ws-group {
    border-top: 1px solid var(--bg-light);
    margin-top: 16px;
  }
  .ws-group.drag-src { opacity: 0.4; }

  .group {
    align-items: baseline;
    color: var(--fg);
    display: flex;
    font-size: 10px;
    font-weight: 600;
    gap: 6px;
    letter-spacing: 0.08em;
    margin: 10px 8px 5px 4px;
    text-transform: uppercase;
  }

  /* Wraps, deliberately: the heading is the thing that tells two jobs apart, and two long
     names sharing a prefix would clip to the same visible string. */
  .group-name {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .ws-name-input {
    background: var(--bg-dark);
    border: 1px solid var(--accent);
    border-radius: 3px;
    color: var(--fg);
    flex: 1;
    font-size: 11px;
    font-weight: 600;
    min-width: 0;
    padding: 2px 5px;
  }
  .ws-name-input:focus { outline: none; }

  .ws-empty {
    border: 1px dashed var(--bg-light);
    border-radius: 5px;
    color: var(--fg-dim);
    font-size: 11px;
    line-height: 1.4;
    margin: 2px 10px 4px 24px;
    padding: 6px 8px;
  }

  .newws-drop {
    border: 1px dashed var(--accent);
    border-radius: 6px;
    color: var(--accent);
    font-size: 11px;
    margin: 12px 10px 0;
    padding: 10px;
    text-align: center;
  }
  .newws-drop.hover { background: color-mix(in srgb, var(--accent) 16%, transparent); color: var(--fg); }

  .drop-line {
    background: var(--accent);
    border-radius: 2px;
    height: 2px;
    left: 8px;
    pointer-events: none;
    position: absolute;
    right: 8px;
    transform: translateY(-1px);
  }

  .drag-ghost {
    background: var(--bg-medium);
    border: 1px solid var(--accent);
    border-radius: 4px;
    box-shadow: 0 4px 14px rgba(0, 0, 0, 0.35);
    color: var(--fg);
    font-size: 11px;
    max-width: 260px;
    overflow: hidden;
    padding: 3px 8px;
    pointer-events: none;
    position: fixed;
    text-overflow: ellipsis;
    white-space: nowrap; /* a one-line label that follows the pointer; the row itself wraps */
    z-index: 1100;
  }

  /* Says what actually reached the agent. "Active on the board" and "the agent has been
     told" are different facts. */
  .started-note {
    color: var(--fg-dim);
    font-size: 10px;
    line-height: 1.4;
    margin: 3px 0 0 34px;
  }

  .group-add {
    align-items: center;
    background: none;
    border: none;
    border-radius: 4px;
    color: var(--fg-dim);
    cursor: pointer;
    display: flex;
    flex-shrink: 0;
    justify-content: center;
    padding: 2px;
  }
  .group-add:hover { background: var(--bg-light); color: var(--fg); }
  .group-add:focus-visible { outline: 1px solid var(--accent); outline-offset: 1px; }

  .group-count {
    background: var(--bg-light);
    border-radius: 999px;
    color: var(--fg-dim);
    flex-shrink: 0;
    font-size: 9px;
    font-variant-numeric: tabular-nums;
    letter-spacing: 0;
    padding: 1px 6px;
  }

  /* Without this the last row's hairline sat directly above the next group's heading. */
  .task-list .task:last-child { border-bottom: none; }

  .elsewhere {
    border-top: 1px solid var(--bg-light);
    color: var(--fg-dim);
    font-size: 11px;
    line-height: 1.5;
    margin: 12px 10px 0;
    padding-top: 8px;
  }

  .task-list {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .task {
    border-bottom: 1px solid color-mix(in srgb, var(--bg-light) 45%, transparent);
    padding: 4px 6px 4px 2px;
  }
  .task:focus-visible { outline: 1px solid var(--accent); outline-offset: -1px; }
  .task.sel { background: color-mix(in srgb, var(--accent) 16%, transparent); }
  .task.menu-open { background: color-mix(in srgb, var(--bg-light) 40%, transparent); }
  .task.drag-src { opacity: 0.35; }
  .task.done { opacity: 0.5; }
  .task.parked { opacity: 0.62; }
  /* Dimmer than either: parked work is still coming, finished work happened, this is
     neither. The strike-through below is what tells it apart from `done` at a glance. */
  .task.dropped { opacity: 0.42; }

  .task-main {
    align-items: flex-start;
    display: flex;
    gap: 2px;
  }

  .grip, .grip-space {
    color: var(--fg-dim);
    flex: none;
    font-size: 11px;
    line-height: 17px;
    text-align: center;
    user-select: none;
    width: 12px;
  }
  .grip { cursor: grab; opacity: 0; touch-action: none; }
  .task:hover .grip, .task:focus-within .grip, .task.sel .grip,
  .group:hover .grip { opacity: 1; }
  .ws-grip { align-self: center; letter-spacing: 0; text-transform: none; }

  /* The queue position, where the queue would start the row. A row it walks past shows ↷ and
     says why underneath. */
  .num {
    color: var(--fg-dim);
    flex: none;
    font-size: 10px;
    font-variant-numeric: tabular-nums;
    line-height: 17px;
    padding-right: 4px;
    text-align: right;
    width: 20px;
  }
  .num.skip { opacity: 0.8; }

  .task-title {
    background: none;
    border: none;
    color: var(--fg);
    cursor: text;
    font-size: 12px;
    line-height: 17px;
    min-width: 0;
    overflow-wrap: anywhere;
    padding: 0;
    text-align: left;
    width: 100%;
  }
  .task.done .task-title { text-decoration: line-through; }
  /* Same strike as done, but dotted — retracted reads as "crossed out", finished as
     "ruled off". */
  .task.dropped .task-title { text-decoration: line-through dotted; }

  .chip {
    border-radius: 3px;
    display: inline-block;
    font-size: 9.5px;
    line-height: 14px;
    margin-left: 6px;
    padding: 0 5px;
    text-decoration: none;
    vertical-align: 1px;
  }
  .chip.blocked { background: color-mix(in srgb, var(--red, #f7768e) 15%, transparent); color: var(--red, #f7768e); }
  .chip.review-agent { background: color-mix(in srgb, var(--cyan, #7dcfff) 13%, transparent); color: var(--cyan, #7dcfff); }
  .chip.done { background: color-mix(in srgb, var(--green, #9ece6a) 14%, transparent); color: var(--green, #9ece6a); }
  .chip.backlog, .chip.dropped { background: var(--bg-light); color: var(--fg-dim); }

  .why {
    color: var(--fg-dim);
    font-size: 10.5px;
    line-height: 1.35;
  }

  .edit-input {
    background: var(--bg-dark);
    border: 1px solid var(--accent);
    border-radius: 3px;
    color: var(--fg);
    font-size: 12px;
    min-width: 0;
    padding: 2px 4px;
    width: 100%;
  }
  .edit-input:focus { outline: none; }

  .more {
    background: none;
    border: none;
    border-radius: 3px;
    color: var(--fg-dim);
    cursor: pointer;
    flex: none;
    font-size: 13px;
    height: 17px;
    line-height: 1;
    opacity: 0;
    padding: 0 4px;
  }
  .task:hover .more, .task:focus-within .more, .task.menu-open .more,
  .group:hover .more, .more:focus-visible { opacity: 1; }
  .more:hover { background: var(--bg-light); color: var(--fg); }
  .more:focus-visible { outline: 1px solid var(--accent); }
  .group-more { align-self: center; display: flex; align-items: center; }

  .confirm { display: flex; flex: none; gap: 4px; }
  .confirm button {
    background: none;
    border: 1px solid var(--bg-light);
    border-radius: 3px;
    color: var(--fg);
    cursor: pointer;
    font-size: 10.5px;
    padding: 0 6px;
  }
  .confirm .confirm-yes { border-color: var(--red, #f7768e); color: var(--red, #f7768e); }

  .deps {
    color: var(--yellow, #e0af68);
    font-size: 10px;
    margin: 2px 0 0 34px;
    opacity: 0.85;
  }

  .blocker-slot { margin: 4px 0 2px 34px; width: calc(100% - 42px); }

  /* Check it (docs/tasks-run-order.md §6.5): done work the agent asked the human to look at.
     Green, not a warning colour: nothing waits on it. */
  .check-slot {
    --kind: var(--green, #9ece6a);
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 8px;
    margin: 4px 0 2px 34px;
    width: calc(100% - 42px);
    padding: 4px 8px;
    border-left: 3px solid var(--kind);
    border-radius: 4px;
    background: color-mix(in srgb, var(--kind) 10%, transparent);
    font-size: 11px;
  }
  .check-label { color: var(--kind); flex: 1 1 auto; overflow-wrap: anywhere; }
  .check-actions { display: flex; gap: 6px; }
  .check-btn {
    background: none;
    border: 1px solid color-mix(in srgb, var(--kind) 45%, transparent);
    border-radius: 3px;
    color: var(--fg);
    cursor: pointer;
    font: inherit;
    font-size: 11px;
    padding: 1px 8px;
  }
  .check-btn.primary { background: color-mix(in srgb, var(--kind) 22%, transparent); }
  .check-btn:hover:not(:disabled) { background: color-mix(in srgb, var(--kind) 32%, transparent); }
  .check-btn:disabled { opacity: 0.5; cursor: default; }
  .changes {
    flex: 1 1 100%;
    background: var(--bg-dark);
    border: 1px solid var(--bg-light);
    border-radius: 3px;
    color: var(--fg);
    font-family: inherit;
    font-size: 11px;
    padding: 4px 6px;
    resize: vertical;
  }

  .detail {
    background: var(--bg-dark);
    border: 1px solid var(--bg-light);
    border-radius: 3px;
    color: var(--fg);
    font-family: inherit;
    font-size: 11px;
    margin: 4px 0 0 34px;
    min-height: 54px;
    padding: 4px 6px;
    resize: vertical;
    width: calc(100% - 34px);
  }
  .detail:focus {
    border-color: var(--accent);
    outline: none;
  }

  .detail-links {
    font-size: 11px;
    list-style: none;
    margin: 3px 0 0 34px;
    padding: 0;
  }
  .detail-links li { margin: 1px 0; }
  .meta {
    color: var(--fg-dim);
    font-size: 10px;
    margin: 3px 0 0 34px;
  }

  /* The progress log. Indented under the spec and rendered as a transcript. */
  .notes {
    border-left: 1px solid var(--bg-light);
    display: flex;
    flex-direction: column;
    gap: 3px;
    list-style: none;
    margin: 6px 0 0 34px;
    padding: 0 0 0 7px;
  }
  .note {
    color: var(--fg-dim);
    display: flex;
    font-size: 11px;
    gap: 6px;
    line-height: 1.4;
  }
  /* Every note is stamped with who wrote it. */
  .note.by-agent .note-when { color: var(--accent); opacity: 0.75; }
  .note-when {
    flex: none;
    font-variant-numeric: tabular-nums;
    opacity: 0.7;
  }
  .note-text { overflow-wrap: anywhere; }

  .detail-preview {
    background: none;
    border: none;
    color: var(--fg-dim);
    cursor: text;
    display: block;
    font-size: 11px;
    line-height: 1.4;
    margin: 2px 0 0 34px;
    overflow: hidden;
    padding: 0;
    text-align: left;
    text-overflow: ellipsis;
    white-space: nowrap; /* a one-line preview; clicking opens the full text */
    width: calc(100% - 34px);
  }
</style>
