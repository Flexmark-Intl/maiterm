/** Per-window task store (docs/tasks.md).
 *
 *  maiTerm owns task state for every agent tab across every runtime; this store is the
 *  single frontend copy of it. Writers: the side panel (human), the MCP tools (agents,
 *  including SSH tabs), Overlord, and the Claude task-store importer. Everyone goes
 *  through here so there is exactly one in-memory truth and one persistence path.
 *
 *  State is keyed by workspace because that is how it persists — `set_workspace_tasks`
 *  replaces one workspace's whole list, mirroring `setWorkspaceMeshTopics`. Mutations
 *  reassign the Map (Svelte 5 Map reactivity) and persist only the workspace they touched.
 */

import { error as logError } from '@tauri-apps/plugin-log';
import * as commands from '$lib/tauri/commands';
import type { Task, TaskStatus, Workstream } from '$lib/tauri/types';
import { findDuplicate, findWorkstream, isRetired, makeTask, makeWorkstream, normalizeTitle, settleBlocker, transferTabTasks, type TaskInput } from '$lib/tasks/model';
import { moveStream, moveTasks } from '$lib/tasks/runOrder';
import { settleHumanStatus } from '$lib/tasks/reviewer';

function createTasksStore() {
  let byWorkspace = $state<Map<string, Task[]>>(new Map());
  let streamsByWorkspace = $state<Map<string, Workstream[]>>(new Map());
  let loaded = $state(false);
  /** Reference-counted move locks held ONLY across the single Rust move IPC
   *  (`move_tab_to_workspace` / `move_tab_to_window`). While a workspace is locked, no
   *  frontend mutation or `set_workspace_tasks` write can touch it, so Rust moves the exact
   *  in-memory snapshot; async writers (`claudeCode`, `autoContinue`, `overlord`) await
   *  `whenUnlocked()` (~1 ms) and then run against the post-move state. */
  const lockedWorkspaces = new Map<string, { count: number; promise: Promise<void>; resolve: () => void }>();

  /** Persist one workspace's list. Fire-and-forget: the in-memory copy is authoritative
   *  for the UI, and a failed write is logged rather than rolled back (same contract as
   *  the Overlord ledger and mesh topics). */
  function persist(workspaceId: string) {
    if (lockedWorkspaces.has(workspaceId)) return;
    const list = ($state.snapshot(byWorkspace.get(workspaceId) ?? []) as Task[]);
    const streams = ($state.snapshot(streamsByWorkspace.get(workspaceId) ?? []) as Workstream[]);
    commands.setWorkspaceTasks(workspaceId, list, streams).catch((e) =>
      logError(`tasks: persist failed for workspace ${workspaceId}: ${e}`),
    );
  }

  /** Replace one workspace's list in memory and persist it. Every writer comes through here,
   *  so this is where a blocker left behind by a move out of Blocked is dropped: the in-memory
   *  copy then agrees with what Rust writes to disk. */
  function commit(workspaceId: string, list: Task[]) {
    if (lockedWorkspaces.has(workspaceId)) return;
    list = list.map(settleBlocker);
    byWorkspace.set(workspaceId, list);
    byWorkspace = new Map(byWorkspace);
    persist(workspaceId);
  }

  return {
    get loaded() { return loaded; },

    /** All workspace ids that currently hold tasks. */
    get workspaceIds(): string[] { return [...byWorkspace.keys()]; },

    forWorkspace(workspaceId: string): Task[] {
      return byWorkspace.get(workspaceId) ?? [];
    },

    workstreams(workspaceId: string): Workstream[] {
      return streamsByWorkspace.get(workspaceId) ?? [];
    },

    workstream(workspaceId: string, id: string | null | undefined): Workstream | undefined {
      return id ? this.workstreams(workspaceId).find((w) => w.id === id) : undefined;
    },

    /** Resolve a workstream NAME to its id, creating it if new. Agents pass names, not
     *  ids — requiring a round trip just to record work would make the common case worse.
     *  Deduped on the normalized name so near-duplicate spellings stay one job. */
    ensureWorkstream(workspaceId: string, name: string): Workstream | null {
      const trimmed = name.trim();
      if (!trimmed) return null;
      const existing = findWorkstream(this.workstreams(workspaceId), trimmed);
      if (existing) return existing;
      if (lockedWorkspaces.has(workspaceId)) return null;
      const created = makeWorkstream(trimmed);
      streamsByWorkspace.set(workspaceId, [...this.workstreams(workspaceId), created]);
      streamsByWorkspace = new Map(streamsByWorkspace);
      return created;
    },

    renameWorkstream(workspaceId: string, id: string, name: string): boolean {
      if (lockedWorkspaces.has(workspaceId)) return false;
      const list = this.workstreams(workspaceId);
      if (!list.some((w) => w.id === id)) return false;
      streamsByWorkspace.set(
        workspaceId,
        list.map((w) =>
          w.id === id
            ? { ...w, name: name.trim(), normalized_name: normalizeTitle(name), updated_at: new Date().toISOString() }
            : w,
        ),
      );
      streamsByWorkspace = new Map(streamsByWorkspace);
      persist(workspaceId);
      return true;
    },

    /** Tasks in one workstream; pass null for the workspace's loose tasks. */
    inWorkstream(workspaceId: string, workstreamId: string | null): Task[] {
      return this.forWorkspace(workspaceId).filter((t) => (t.workstream_id ?? null) === workstreamId);
    },

    find(workspaceId: string, id: string): Task | undefined {
      return this.forWorkspace(workspaceId).find((t) => t.id === id);
    },

    /** Locate a task without knowing its workspace — the MCP handlers know the calling
     *  tab, not necessarily which list an id came from. */
    findAnywhere(id: string): { workspaceId: string; task: Task } | undefined {
      for (const [workspaceId, list] of byWorkspace) {
        const task = list.find((t) => t.id === id);
        if (task) return { workspaceId, task };
      }
      return undefined;
    },

    /** Load every workspace's list for this window. Idempotent; safe to call on remount. */
    async rehydrate() {
      try {
        const rows = await commands.getWindowTasks();
        byWorkspace = new Map(rows.map(([wsId, list]) => [wsId, list]));
        streamsByWorkspace = new Map(rows.map(([wsId, , streams]) => [wsId, streams]));
        loaded = true;
      } catch (e) {
        logError(`tasks: load failed: ${e}`);
      }
    },

    /** Add one task. Returns the created row, or the existing one when an identical
     *  title is already on the same tab — callers treat creation as idempotent so a
     *  re-primed agent re-sending its list is a no-op rather than a duplication. */
    /** Replace one workspace's copy with what the BACKEND just wrote — a phone edit through
     *  maiLink (`mailink-tasks-changed`). No persist: Rust already saved it, and this store's
     *  whole-list persist would otherwise clobber the phone's row on the next desktop edit,
     *  which is the reason the event exists.
     *
     *  Sets the key even when this store has none for the workspace: a workspace created after
     *  `rehydrate()` (sidebar "+") has no key here, and a "not in the map" guard silently
     *  dropped the phone's rows for it — then the next desktop edit persisted `[newRow]` over
     *  them, on disk. The CALLER (+layout) decides "does this window hold the workspace", from
     *  the workspaces store; the event is app-wide and every window receives it. */
    applyFromBackend(workspaceId: string, tasks: Task[], workstreams: Workstream[]) {
      byWorkspace.set(workspaceId, tasks);
      byWorkspace = new Map(byWorkspace);
      streamsByWorkspace.set(workspaceId, workstreams);
      streamsByWorkspace = new Map(streamsByWorkspace);
    },

    /** Lock `workspaceIds` against frontend task writes across a Rust-side tab move IPC.
     *  Returns an idempotent `unlock()` callback. Must be called BEFORE invoking Rust and
     *  released AFTER both `applyTabMove` and `workspacesStore` have updated synchronously
     *  (or immediately in `catch` when Rust rejects the move, leaving every store untouched). */
    lockForMove(workspaceIds: string[]): () => void {
      const unique = [...new Set(workspaceIds)];
      for (const id of unique) {
        const entry = lockedWorkspaces.get(id);
        if (entry) {
          entry.count += 1;
        } else {
          let resolve!: () => void;
          const promise = new Promise<void>((r) => { resolve = r; });
          lockedWorkspaces.set(id, { count: 1, promise, resolve });
        }
      }
      let released = false;
      return () => {
        if (released) return;
        released = true;
        for (const id of unique) {
          const entry = lockedWorkspaces.get(id);
          if (!entry) continue;
          entry.count -= 1;
          if (entry.count <= 0) {
            lockedWorkspaces.delete(id);
            entry.resolve();
          }
        }
      };
    },

    isLocked(workspaceId?: string): boolean {
      return workspaceId ? lockedWorkspaces.has(workspaceId) : lockedWorkspaces.size > 0;
    },

    /** Wait until any in-flight tab-move lock on `workspaceId` (or any workspace, when omitted)
     *  has released and the post-move `tasksStore` + `workspacesStore` updates have landed. */
    async whenUnlocked(workspaceId?: string): Promise<void> {
      while (true) {
        if (workspaceId) {
          const entry = lockedWorkspaces.get(workspaceId);
          if (!entry) return;
          await entry.promise;
        } else {
          if (lockedWorkspaces.size === 0) return;
          await Promise.all([...lockedWorkspaces.values()].map((e) => e.promise));
        }
      }
    },

    /** Drop a workspace that moved out of this window (`moveWorkspaceToWindow`) without
     *  clobbering unrelated workspaces in this window via whole-window `rehydrate()`. */
    forgetWorkspace(workspaceId: string) {
      if (!byWorkspace.has(workspaceId) && !streamsByWorkspace.has(workspaceId)) return;
      byWorkspace.delete(workspaceId);
      byWorkspace = new Map(byWorkspace);
      streamsByWorkspace.delete(workspaceId);
      streamsByWorkspace = new Map(streamsByWorkspace);
    },

    /** A Hive worker's row, exactly as Rust minted it (docs/hive.md §7.2: `hiveSpawnWorker`'s
     *  `hive.spawn`). Its id is the worker's task folder, so it is taken as is, never through the
     *  title dedup, and replaces a row with that id. Its workstream is the Hive's: added when this
     *  copy lacks it, or the row is filed under the one this copy already has by that name. */
    adoptHiveTask(workspaceId: string, task: Task, workstream: Workstream | null) {
      if (lockedWorkspaces.has(workspaceId)) return;
      let row = task;
      if (workstream) {
        const streams = this.workstreams(workspaceId);
        const same = streams.find((w) => w.id === workstream.id) ?? findWorkstream(streams, workstream.name);
        if (!same) {
          streamsByWorkspace.set(workspaceId, [...streams, workstream]);
          streamsByWorkspace = new Map(streamsByWorkspace);
        } else if (same.id !== workstream.id) {
          row = { ...task, workstream_id: same.id };
        }
      }
      commit(workspaceId, [...this.forWorkspace(workspaceId).filter((t) => t.id !== task.id), row]);
    },

    add(workspaceId: string, input: TaskInput): Task {
      const list = this.forWorkspace(workspaceId);
      const dup = findDuplicate(list, input.title, input.tab_id, input.workstream_id);
      if (dup) {
        const patch: Partial<Task> = {};
        // Reclaimed from the backlog (the caller's previous tab id died) — take ownership
        // so it shows as this tab's work again rather than sitting unassigned. The caller's
        // status wins: it describes the work as it stands now, where the released row's is
        // a snapshot from before its old tab went away.
        if (!dup.tab_id && input.tab_id) {
          patch.tab_id = input.tab_id;
          patch.status = input.status ?? dup.status;
        }
        // Matched a loose row while naming a job — file it, rather than leaving the same
        // work in two places depending on which call happened to record it.
        if (input.workstream_id && !dup.workstream_id) patch.workstream_id = input.workstream_id;
        if (Object.keys(patch).length) this.update(workspaceId, dup.id, patch);
        return dup;
      }
      const task = makeTask(input);
      commit(workspaceId, [...list, task]);
      return task;
    },

    /** Batch add with dedup applied across the batch as well as against what is already
     *  stored, so one `createTasks` call carrying a repeated title can't self-duplicate. */
    addMany(workspaceId: string, inputs: TaskInput[]): Task[] {
      const list = [...this.forWorkspace(workspaceId)];
      const out: Task[] = [];
      let added = false;
      for (const input of inputs) {
        const dup = findDuplicate(list, input.title, input.tab_id, input.workstream_id);
        if (dup) {
          const claimed = { ...dup };
          let touched = false;
          // Reclaimed from the backlog — take ownership back, honouring the caller's
          // status: it describes the work now, where the released row's is a snapshot
          // from before its old tab went away.
          if (!dup.tab_id && input.tab_id) {
            claimed.tab_id = input.tab_id;
            claimed.status = input.status ?? dup.status;
            touched = true;
          }
          // Matched a loose row while naming a job — file it under that job, rather than
          // leaving the same work in two places depending on which call recorded it.
          if (input.workstream_id && !dup.workstream_id) {
            claimed.workstream_id = input.workstream_id;
            touched = true;
          }
          if (touched) {
            claimed.updated_at = new Date().toISOString();
            list[list.indexOf(dup)] = claimed;
            out.push(claimed);
            added = true;
          } else {
            out.push(dup);
          }
          continue;
        }
        const task = makeTask(input);
        list.push(task);
        out.push(task);
        added = true;
      }
      if (added) commit(workspaceId, list);
      return out;
    },

    /** Patch a task. `updated_at` is stamped here so every writer gets it for free. */
    update(workspaceId: string, id: string, patch: Partial<Omit<Task, 'id' | 'created_at'>>): boolean {
      if (lockedWorkspaces.has(workspaceId)) return false;
      const list = this.forWorkspace(workspaceId);
      if (!list.some((t) => t.id === id)) return false;
      commit(
        workspaceId,
        list.map((t) =>
          t.id === id
            ? {
                ...t,
                ...patch,
                normalized_title: patch.title !== undefined ? normalizeTitle(patch.title) : t.normalized_title,
                updated_at: new Date().toISOString(),
              }
            : t,
        ),
      );
      return true;
    },

    /** A lane the HUMAN set (the board's drag and stepper, the Overlord's board actions):
     *  `settleHumanStatus`, never the agent's rule (docs/tasks-run-order.md §6.5). */
    setStatus(workspaceId: string, id: string, status: TaskStatus): boolean {
      const row = this.find(workspaceId, id);
      if (!row) return false;
      return this.update(workspaceId, id, settleHumanStatus(row, status));
    },

    /** Delete one row. Dangling `blocked_by` edges are cleaned up so no task is left blocked
     *  forever by a prerequisite that no longer exists. */
    remove(workspaceId: string, id: string): boolean {
      return this.removeMany(workspaceId, new Set([id])) > 0;
    },

    /** Delete many rows as ONE commit — the human's delete and the agent's `deleteTasks`
     *  (docs/tasks.md §5). The guards on what an agent may delete live in the MCP handler;
     *  this only removes. Returns how many rows went. */
    removeMany(workspaceId: string, ids: ReadonlySet<string>): number {
      if (lockedWorkspaces.has(workspaceId)) return 0;
      const list = this.forWorkspace(workspaceId);
      const kept = list.filter((t) => !ids.has(t.id));
      if (kept.length === list.length) return 0;
      commit(
        workspaceId,
        kept.map((t) =>
          t.blocked_by?.some((b) => ids.has(b)) ? { ...t, blocked_by: t.blocked_by.filter((b) => !ids.has(b)) } : t,
        ),
      );
      return list.length - kept.length;
    },

    /** Forget workstreams nothing points at any more — the in-memory half of the prune Rust
     *  already does on every persist (`set_workspace_tasks`). Without it a deleted job stays
     *  in this copy until the next rehydrate, and `listTasks`' `all_workstreams` keeps
     *  offering its name to agents. `referenced` must include rows parked on archived tabs,
     *  as Rust's does: dropping a workstream they still point at here would make the next
     *  whole-list persist delete it on disk too. Persists when it drops one: Rust prunes only
     *  inside `set_workspace_tasks`, and a workstream emptied some other way (the human
     *  deleting the archived tab that held its last rows) is still on disk with no task
     *  write coming to clear it. */
    pruneWorkstreams(workspaceId: string, referenced: ReadonlySet<string>) {
      if (lockedWorkspaces.has(workspaceId)) return;
      const list = this.workstreams(workspaceId);
      const kept = list.filter((w) => referenced.has(w.id));
      if (kept.length === list.length) return;
      streamsByWorkspace.set(workspaceId, kept);
      streamsByWorkspace = new Map(streamsByWorkspace);
      persist(workspaceId);
    },

    /** Whole-list replace for reordering / drag-and-drop, where order IS the change. */
    reorder(workspaceId: string, list: Task[]) {
      commit(workspaceId, list);
    },

    /** Move tasks into a workstream, before `beforeId`, in the whole workspace list — the
     *  panel's drag, "Run next" and "Move to workstream" (docs/tasks-run-order.md §4). Only
     *  the moved rows change place; another tab's rows keep theirs. */
    moveTasks(workspaceId: string, ids: string[], toWs: string | null, beforeId: string | null, tabId: string) {
      const now = new Date().toISOString();
      const moving = new Set(ids);
      const next = moveTasks(this.forWorkspace(workspaceId), ids, toWs, beforeId, tabId).map((t) =>
        moving.has(t.id) ? { ...t, updated_at: now } : t,
      );
      commit(workspaceId, next);
    },

    /** Workstream order is run order: move one before `beforeId` (null: last). */
    moveWorkstream(workspaceId: string, id: string, beforeId: string | null) {
      if (lockedWorkspaces.has(workspaceId)) return;
      const list = this.workstreams(workspaceId);
      const next = moveStream(list, id, beforeId);
      if (next === list) return;
      streamsByWorkspace.set(workspaceId, next);
      streamsByWorkspace = new Map(streamsByWorkspace);
      persist(workspaceId);
    },

    /** Apply a batch of in-place edits as ONE commit. Callers that touch many rows in a
     *  tick (the importer, the engine's sweeps) must use this rather than looping
     *  `update`, which would fire a persist per row. Returns whether anything changed. */
    mutate(workspaceId: string, fn: (list: Task[]) => Task[] | null): boolean {
      if (lockedWorkspaces.has(workspaceId)) return false;
      const next = fn([...this.forWorkspace(workspaceId)]);
      if (!next) return false;
      commit(workspaceId, next);
      return true;
    },

    /** Reassign a tab's tasks to its replacement, for paths that mint a new id for the
     *  SAME work — reload, and anything else that rebuilds a tab in place.
     *
     *  Preferred over release-and-reclaim whenever the new id is known: it is exact, it
     *  keeps the tasks visible as this tab's throughout, and it cannot be intercepted by
     *  another tab that happens to use the same title. Mirrors agentBridge/agentMesh
     *  `remapTab`, which exist for the same reason. */
    remapTab(oldTabId: string, newTabId: string) {
      if (lockedWorkspaces.size > 0) {
        void this.whenUnlocked().then(() => this.remapTab(oldTabId, newTabId));
        return;
      }
      // A card's command FOR this tab (`blocker.run_in`, docs/tasks.md §3.1.3) follows it too:
      // left on the old id, the card would name a hex id and its Run refuse a tab still open.
      const moves = (t: Task) => t.tab_id === oldTabId || t.blocker?.run_in === oldTabId;
      for (const [workspaceId, list] of [...byWorkspace]) {
        if (!list.some(moves)) continue;
        commit(
          workspaceId,
          list.map((t) => {
            if (!moves(t)) return t;
            const next = t.tab_id === oldTabId ? { ...t, tab_id: newTabId } : { ...t };
            if (next.blocker?.run_in === oldTabId) next.blocker = { ...next.blocker, run_in: newTabId };
            return next;
          }),
        );
      }
    },

    /** Release a closing tab's tasks back to the project backlog.
     *
     *  Tab ids are not durable: a reload is duplicate-then-close and a fork mints a new
     *  id, so tasks tagged with the old id would otherwise be stranded on a tab that no
     *  longer exists — invisible under "this tab", permanently unfinished, and passed over
     *  by the dedup when the resumed agent re-sends the same list. Unassigning them makes
     *  them reclaimable (`findDuplicate`) and honest: a task whose assignee is gone belongs
     *  to the project, not to a ghost. Finished rows are left alone; the sweep handles them.
     *
     *  Every workspace is checked, not just the first match: legacy persisted state (from
     *  before tab moves carried their tasks) can still hold rows attributed to this tab in
     *  another workspace, and stopping early would strand them on an id that no longer exists —
     *  unreachable by the panel, by the importer, and by the dedup. */
    /**
     * Mirror a move Rust has ALREADY made and persisted (tab archive / restore).
     *
     * Local only — deliberately no `persist()`. This store writes WHOLE lists, so persisting
     * here would race the very move it is reflecting. And it must run SYNCHRONOUSLY after the
     * command resolves: an awaited `rehydrate()` leaves the mirror stale for a whole IPC
     * round trip, and any writer touching that workspace in the gap computes its whole-list
     * write from the pre-move copy — putting the rows back on the board while the archived
     * tab also holds them (restore then duplicates the ids, which Svelte's keyed `each`
     * throws on), or, on the restore side, dropping the returned rows from both places at
     * once with no copy left anywhere.
     */
    applyTabArchive(workspaceId: string, tabId: string): Task[] {
      const moved = (byWorkspace.get(workspaceId) ?? []).filter((t) => t.tab_id === tabId);
      for (const [wsId, list] of [...byWorkspace]) {
        if (wsId === workspaceId) {
          byWorkspace.set(wsId, list.filter((t) => t.tab_id !== tabId));
          continue;
        }
        // Legacy rows attributed to this tab in another workspace (from before tab moves
        // carried their tasks) are RELEASED by `archive_tab`, not moved — mirror that here too,
        // or the next whole-list write to that workspace re-attributes them to a tab it no
        // longer has, where the panel shows them as neither `mine` nor `unclaimed` and
        // `findDuplicate` will not reclaim them.
        if (!list.some((t) => t.tab_id === tabId && !isRetired(t.status))) continue;
        byWorkspace.set(
          wsId,
          list.map((t) => (t.tab_id === tabId && !isRetired(t.status) ? { ...t, tab_id: null } : t)),
        );
      }
      byWorkspace = new Map(byWorkspace);
      return moved;
    },

    /** Mirror a move Rust just made in `move_tab_to_workspace` / `move_tab_to_window`.
     *  Local only (no `persist()`): call inside a `lockForMove` barrier right after Rust
     *  succeeds, in the exact same synchronous turn as updating `workspacesStore` and right
     *  before calling `unlock()`. Returns the moved task IDs. Pass `targetWorkspaceId = null`
     *  when the tab left for another window. */
    applyTabMove(
      sourceWorkspaceId: string,
      targetWorkspaceId: string | null,
      tabId: string,
      sourceArchivedStreamIds?: ReadonlySet<string>,
    ): string[] {
      if (targetWorkspaceId === sourceWorkspaceId) return [];
      const res = transferTabTasks({
        sourceTasks: byWorkspace.get(sourceWorkspaceId) ?? [],
        sourceStreams: streamsByWorkspace.get(sourceWorkspaceId) ?? [],
        sourceArchivedStreamIds,
        targetTasks: targetWorkspaceId ? (byWorkspace.get(targetWorkspaceId) ?? []) : null,
        targetStreams: targetWorkspaceId ? (streamsByWorkspace.get(targetWorkspaceId) ?? []) : null,
        tabId,
      });
      if (res.movedCount === 0) return [];
      byWorkspace.set(sourceWorkspaceId, res.sourceTasks);
      streamsByWorkspace.set(sourceWorkspaceId, res.sourceStreams);
      if (targetWorkspaceId && res.targetTasks && res.targetStreams) {
        byWorkspace.set(targetWorkspaceId, res.targetTasks);
        streamsByWorkspace.set(targetWorkspaceId, res.targetStreams);
      }
      byWorkspace = new Map(byWorkspace);
      streamsByWorkspace = new Map(streamsByWorkspace);
      return res.movedIds;
    },

    /** The other half: rows that came back with a restored tab. */
    applyTabRestore(workspaceId: string, rows: Task[]) {
      if (!rows.length) return;
      const list = byWorkspace.get(workspaceId) ?? [];
      const known = new Set(list.map((t) => t.id));
      byWorkspace.set(workspaceId, [...list, ...rows.filter((t) => !known.has(t.id))]);
      byWorkspace = new Map(byWorkspace);
    },

    releaseTab(tabId: string) {
      if (lockedWorkspaces.size > 0) {
        void this.whenUnlocked().then(() => this.releaseTab(tabId));
        return;
      }
      // Snapshot the entries: commit() reassigns the Map underneath the iteration.
      for (const [workspaceId, list] of [...byWorkspace]) {
        if (!list.some((t) => t.tab_id === tabId && !isRetired(t.status))) continue;
        commit(
          workspaceId,
          list.map((t) => (t.tab_id === tabId && !isRetired(t.status) ? { ...t, tab_id: null } : t)),
        );
      }
    },
  };
}

export const tasksStore = createTasksStore();
