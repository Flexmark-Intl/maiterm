/** Pure task helpers (docs/tasks.md). No runes here — the reactive surface lives in
 *  `stores/tasks.svelte.ts`, so this stays unit-testable and importable from anywhere. */

import type { BlockerKind, BlockerOption, Task, TaskBlocker, TaskNote, TaskStatus, TaskOrigin, Workstream } from '$lib/tauri/types';

/** A task tagged with the workspace it came from. A *view* type only — `workspace_id` is
 *  never persisted, since the workspace already owns the list it is nested in. Used where
 *  a surface spans workspaces (the Overlord board groups the whole window by project). */
export interface TaskRow extends Task {
  workspace_id: string;
}

/** The lanes work FLOWS through, in board order. `backlog` sits LEFTMOST even though new
 *  tasks start in `todo`, because parking something is a move backwards out of the active
 *  flow — which is also what makes dragging a card left to shelve it read correctly.
 *
 *  This is the sequence the panel's ‹ › steppers walk. `dropped` is deliberately NOT in it:
 *  see `TASK_STATUSES`. */
export const FLOW_STATUSES: TaskStatus[] = ['backlog', 'todo', 'active', 'blocked', 'review', 'done'];

/** Every lane, flow plus `dropped`. Board columns and validation read this one.
 *
 *  `dropped` is a lane rather than a stepper stop on purpose. It has to be REACHABLE — an
 *  agent that filed work it had misread previously had only `done` (a lie that also
 *  satisfies dependents legitimately waiting on it) or `backlog` (a lie that hides the row
 *  from every staleness check). And it has to be REVERSIBLE — a card the human can drag
 *  back out, which is what keeps "an agent may retract" from becoming "an agent may
 *  disappear work". But it is not a step in the flow: putting it in the cycle would make
 *  one click past DONE mean "this never should have existed", which is the single worst
 *  adjacency in the vocabulary. */
export const TASK_STATUSES: TaskStatus[] = [...FLOW_STATUSES, 'dropped'];

/** The parking lot (docs/tasks.md §3): next month, future ideas, low-priority.
 *
 *  Exempt from every "is this work in flight" question — staleness rules, the untracked
 *  check, the scan's classification. A parked item is *supposed* to sit untouched for
 *  months; treating it as a stalled task would turn the backlog into a source of
 *  interruptions, which is the opposite of what it is for. */
export function isParked(status: TaskStatus): boolean {
  return status === 'backlog';
}

/** Retracted (docs/tasks.md §3): filed by mistake, superseded, or decided against.
 *
 *  NOT a synonym for done, and the difference is load-bearing in two places. It does not
 *  satisfy a dependent — dropping "migrate the schema" does not migrate the schema, so
 *  anything waiting on it stays blocked and says so, rather than quietly becoming ready
 *  work. And it is not parked — a dropped row is not coming back on its own, so it ages
 *  out of the board like a finished one instead of living in the parking lot forever. */
export function isDropped(status: TaskStatus): boolean {
  return status === 'dropped';
}

/** Off the board for good, whichever way it left: finished or retracted. What the
 *  retention sweep ages out, and where `effectiveStatus` stops deriving a lane. */
export function isRetired(status: TaskStatus): boolean {
  return status === 'done' || isDropped(status);
}

/** Work that is neither retired nor deliberately shelved — what "in flight" means. */
export function isInFlight(task: Task): boolean {
  return !isRetired(task.status) && !isParked(task.status);
}

/** Case/whitespace-normalized title — the dedup key within a tab.
 *
 *  MUST stay in lockstep with `Task::normalize_title` in state/workspace.rs, which
 *  recomputes it on every persist. If the two ever disagree, re-migration stops being
 *  idempotent and a compacted agent duplicates its own list once per restart.
 *
 *  The whitespace class is spelled out because the defaults do NOT agree: Rust's
 *  `char::is_whitespace` (Unicode White_Space) includes U+0085 NEL but not U+FEFF, while
 *  JS `\s` is the mirror image — it matches U+FEFF but not U+0085. Titles arrive pasted
 *  from terminals and transcripts, so a stray BOM is not hypothetical. Both sides use the
 *  union of the two sets. */
const TITLE_WS = /[\s\u0085\uFEFF]+/g;
/** Trailing separators an agent tacks on when restating an item; stripped after whitespace
 *  collapsing so "guard ." and "guard." land on the same key. */
const TITLE_TRAILING = /[.,;:\s\u0085\uFEFF]+$/;

export function normalizeTitle(title: string): string {
  return title
    .replace(TITLE_WS, ' ')
    .replace(TITLE_TRAILING, '')
    .replace(/^ /, '')
    .toLowerCase();
}

/** Does this task have an unmet dependency?
 *
 *  A `blocked_by` id that no longer resolves is treated as met — a deleted prerequisite must
 *  not wedge its dependents forever.
 *
 *  `parked` is the exception that proves it: ids that still exist but are off the list,
 *  because their tab was archived. Those are NOT deleted, so treating them as met silently
 *  unblocked every dependent — a task waiting on "migrate schema" jumped into To-do, and
 *  `listTasks` reported it to agents as ready work, the moment the tab holding the migration
 *  was archived. Unresolvable-and-unknown means gone; unresolvable-but-parked means waiting.
 *
 *  A `dropped` prerequisite is UNMET — it falls out of "only done is met", and that is the
 *  behaviour we want. Retracting a prerequisite is not doing it, so the dependent stays
 *  blocked and the human is shown a real question ("this waits on something nobody intends
 *  to do") rather than the work quietly becoming ready. It is also what stops `dropped`
 *  from being a back door: an agent cannot unblock its own task by dropping the one it is
 *  waiting on. `resolveBlockers` names the offending row and its lane so the reason is on
 *  screen instead of inferred from an id. */
export function hasUnmetDeps(task: Task, all: Task[], parked?: ReadonlySet<string>): boolean {
  if (!task.blocked_by?.length) return false;
  return task.blocked_by.some((id) => {
    const dep = all.find((t) => t.id === id);
    if (dep) return dep.status !== 'done';
    return parked?.has(id) ?? false;
  });
}

/** Status as the UI should render it: an unfinished task with unmet dependencies shows as
 *  blocked regardless of its stored status, so a dependency chain is visible without
 *  anyone having to restate it. The stored value is left alone — this is a view concern.
 *
 *  Retired rows short-circuit, `dropped` as well as `done`: a lane is derived for work that
 *  is still going to happen, and a retracted task with a half-finished prerequisite is not.
 *  Without that, dropping a task moved its card into BLOCKED — the one lane that means the
 *  opposite of retired — and it would sit there being counted as waiting on something. */
export function effectiveStatus(task: Task, all: Task[], parked?: ReadonlySet<string>): TaskStatus {
  if (!isRetired(task.status) && hasUnmetDeps(task, all, parked)) return 'blocked';
  return task.status;
}

/** A `blocked_by` id resolved for display: what it is, where it is, and whether it is
 *  actually holding this task up.
 *
 *  Agents were handed raw ids, which meant scanning the whole list to learn what they were
 *  waiting on — and on a `scope: 'tab'` list the prerequisite frequently wasn't in the
 *  payload at all. `parked` distinguishes the two ways an id fails to resolve: gone
 *  (deleted, no longer blocking) from off-list (parked with an archived tab, still
 *  blocking). */
export interface ResolvedBlocker {
  id: string;
  title: string | null;
  status: TaskStatus | null;
  /** Why this one is or isn't holding the dependent up. */
  state: 'met' | 'waiting' | 'parked' | 'gone';
  /** For a `parked` blocker: the archived tab holding it, so the reader can restore it
   *  (`restoreArchivedTab`) rather than only being told something invisible is in the way. */
  parked_with?: { tab_id: string; tab_name: string };
}

/** Names a parked blocker. Optional — the lane logic only needs `parked` (does it block),
 *  but nothing that has to EXPLAIN a blocked row can work from an id alone. */
export type ParkedLookup = (id: string) => { title: string; status: TaskStatus; tab_id: string; tab_name: string } | undefined;

export function resolveBlockers(
  task: Task,
  all: Task[],
  parked?: ReadonlySet<string>,
  parkedLookup?: ParkedLookup,
): ResolvedBlocker[] {
  return (task.blocked_by ?? []).map((id) => {
    const dep = all.find((t) => t.id === id);
    if (dep) {
      return {
        id,
        title: dep.title,
        status: dep.status,
        state: dep.status === 'done' ? ('met' as const) : ('waiting' as const),
      };
    }
    // Unresolvable: parked with an archived tab (still blocks) or genuinely deleted (does
    // not). `hasUnmetDeps` draws the same line — keep the two in step.
    if (!parked?.has(id)) return { id, title: null, status: null, state: 'gone' as const };
    const held = parkedLookup?.(id);
    return {
      id,
      title: held?.title ?? null,
      status: held?.status ?? null,
      state: 'parked' as const,
      ...(held ? { parked_with: { tab_id: held.tab_id, tab_name: held.tab_name } } : {}),
    };
  });
}

/** The reverse edge: tasks that are waiting on this one. Nothing answered it, and it is
 *  what an agent finishing a task needs before it goes idle — "who did I just unblock". */
export function blocking(task: Task, all: Task[]): Task[] {
  return all.filter((t) => t.id !== task.id && t.blocked_by?.includes(task.id));
}

/**
 * Did a call hand this row to someone else? Compares the owner the row had when the call
 * BEGAN against the owner it has now.
 *
 * Stated over the net effect rather than per-write on purpose. A batch may assign a row
 * twice, assign then release it, or assign it away and back again, and only the net result
 * is true of the stored board — so announcing per-write raised cards for delegations that
 * had been undone, and made the batch and single-update paths disagree about identical
 * final state.
 *
 * Three things are not a delegation: no change of owner, a release (`to` is null — the row
 * goes to the unclaimed pile, which is nobody to notify), and claiming it for yourself,
 * which would raise a card every time an agent picked up its own work.
 */
export function isDelegation(from: string | null, to: string | null, callerTabId: string): to is string {
  return !!to && to !== callerTabId && to !== from;
}

/** One update's dependency edits (`updateTasks`). `blocked_by` replaces the whole set;
 *  `block_on` and `unblock_from` add and remove single edges on top of it. */
export interface EdgeEdit {
  blocked_by?: string[];
  block_on?: string[];
  unblock_from?: string[];
}

export type EdgeResult =
  | { ok: true; edges: string[] }
  | { ok: false; reason: 'self_dependency' | 'unknown_blocker'; bad: string[] };

/**
 * Apply one update's dependency edits, refusing the two edges that would lie.
 *
 * **Validation covers every id the update ASSERTS** — `block_on`, and `blocked_by` too,
 * since a whole-array replace asserts each of its members. Checking only `block_on` left
 * the refusal bypassable through its sibling field: `blocked_by: [self]` recorded the exact
 * edge the refusal exists to stop, and that one cannot be undone from any human surface —
 * both steppers, park and "Do it" are disabled on a dependency-blocked row, and a drag
 * writes the stored status while the effective one stays `blocked`.
 *
 * **Edges merely CARRIED OVER are not re-validated**, and must not be. A row that already
 * holds a bad edge is repaired with `unblock_from`; refusing on the pre-existing edge would
 * refuse the repair too and wedge the row permanently.
 */
export function resolveEdges(
  taskId: string,
  current: readonly string[],
  edit: EdgeEdit,
  exists: (id: string) => boolean,
): EdgeResult {
  const asserted = [...new Set([...(edit.blocked_by ?? []), ...(edit.block_on ?? [])])];
  if (asserted.includes(taskId)) {
    return { ok: false, reason: 'self_dependency', bad: [taskId] };
  }
  // An id resolving to nothing counts as MET (`hasUnmetDeps`) — a deleted prerequisite must
  // not wedge its dependents forever — so accepting one would record an edge that silently
  // does nothing while reading back as a real dependency.
  const bad = asserted.filter((b) => !exists(b));
  if (bad.length) return { ok: false, reason: 'unknown_blocker', bad };

  const edges = new Set(edit.blocked_by ?? current);
  for (const b of edit.block_on ?? []) edges.add(b);
  for (const b of edit.unblock_from ?? []) edges.delete(b);
  return { ok: true, edges: [...edges] };
}

/** Newest notes kept per task. MUST match `TASK_NOTE_CAP` in state/workspace.rs, which
 *  re-trims before disk — a log is for the last few things that happened, an agent in a
 *  retry loop appends forever, and the store persists a WHOLE workspace list on every task
 *  write, so an unbounded field is paid for by every unrelated write too. */
export const TASK_NOTE_CAP = 20;

/** Append one line to a task's log, oldest first, trimmed to the cap.
 *
 *  Returns a new array rather than mutating: every writer here commits whole lists, and a
 *  mutated-in-place vector on a `$state` row is exactly the shape that persists from one
 *  surface while another still holds the pre-append copy. */
export function appendNote(task: Task, text: string, by: TaskNote['by'], now = new Date().toISOString()): TaskNote[] {
  const next = [...(task.notes ?? []), { at: now, text: text.trim(), by }];
  return next.length > TASK_NOTE_CAP ? next.slice(next.length - TASK_NOTE_CAP) : next;
}

export const BLOCKER_KINDS: BlockerKind[] = ['decision', 'action', 'external'];
/** Most choices a decision may offer. MUST match `BLOCKER_OPTION_CAP` in state/workspace.rs. */
export const BLOCKER_OPTION_CAP = 6;
const BLOCKER_TEXT_MAX = 2000;
/** Longest a blocker's question may be. It is the card's headline, read in a glance on a
 *  desktop card and a phone notification; the explanation belongs in `context`. */
export const BLOCKER_QUESTION_MAX = 200;
/** A question that enumerates its own choices — "(a) … (b) …", "(1) … (2) …" — is doing the
 *  options' job. */
const ENUMERATED_CHOICES = [/(?<![\w`])\(a\)[\s\S]*(?<![\w`])\(b\)/i, /(?<![\w`])\(1\)[\s\S]*(?<![\w`])\(2\)/, /(?<![\w`])\(i\)[\s\S]*(?<![\w`])\(ii\)/i];

/** Drop a blocker that no longer describes the task: it lives only while the stored lane is
 *  `blocked`. Every commit applies this, so moving a row out of Blocked by any route (panel,
 *  agent, the answer verb) resolves it without that surface having to remember. Mirrors
 *  `Task::settle_blocker` in Rust, which applies it again before disk and on the phone's
 *  writes. Returns the same object when nothing changes. */
export function settleBlocker(task: Task): Task {
  if (!task.blocker || task.status === 'blocked') return task;
  return { ...task, blocker: null };
}

/** What an agent sends for `blocker` on createTasks/updateTasks. */
export interface BlockerInput {
  kind?: string;
  question?: string;
  context?: string | null;
  options?: { label?: string; detail?: string | null; recommended?: boolean }[];
  command?: string | null;
  pick?: string | null;
  /** A peer's name or handle; resolved to a tab id by the caller (`parseBlocker` only checks
   *  it goes with an action that has a command). */
  run_in?: string | null;
}

/** Rows maiTerm files the human's own questions on, on a Hive coordinator's tab
 *  (`BUDGET_TASK_TITLE` in src-tauri/src/hive/gallery/budget.rs, `PAUSE_TASK_TITLE` and
 *  `ACCOUNT_PAUSE_TASK_TITLE` in hive/fuses.rs). An agent may not make, rename to, or change one: a pre-made or emptied row
 *  would stand where the human's question belongs. */
export const RESERVED_TASK_TITLES = ['Hive budget reached', 'Hive paused: usage limit', 'Hive paused: Claude account'] as const;

export function isReservedTaskTitle(title: string): boolean {
  const n = normalizeTitle(title);
  return RESERVED_TASK_TITLES.some((r) => normalizeTitle(r) === n);
}

/** A question about money: it starts `Budget:`, in any case (`is_budget_question`, budget.rs).
 *  It stays with the human whatever the checkpoints say (docs/hive.md §10.3). */
export function isBudgetQuestion(text: string): boolean {
  return text.trimStart().slice(0, 7).toLowerCase() === 'budget:';
}

/** Why an agent's update to `row` is refused, or null. An agent may ASK a `Budget:` question
 *  (set one on its row) but not change or withdraw one that stands, nor touch maiTerm's
 *  reserved rows, nor rename a row to one. `changesBlocker`: the update sets or clears the
 *  blocker, or moves the status (anything but Blocked settles it). */
export function agentTaskWriteRefusal(
  row: Pick<Task, 'title' | 'blocker'>,
  u: { title?: string; changesBlocker: boolean },
): string | null {
  if (isReservedTaskTitle(row.title)) {
    return `"${row.title}" is maiTerm's own row for a question to your human; agents can't change it. Nothing in this update was applied.`;
  }
  if (u.title?.trim() && isReservedTaskTitle(u.title)) {
    return `"${u.title.trim()}" is a title maiTerm keeps for its own questions to your human. Nothing in this update was applied.`;
  }
  if (u.changesBlocker && row.blocker && isBudgetQuestion(row.blocker.question)) {
    return 'This row carries a Budget: question for your human; only their answer settles it. Nothing in this update was applied.';
  }
  return null;
}

/** Why an agent's `deleteTasks` may not take `row`, or null: deleting a reserved row or a
 *  standing `Budget:` question withdraws it as surely as an update would. The human's own
 *  deletes (panel, phone) never ask. */
export function agentTaskDeleteRefusal(row: Pick<Task, 'title' | 'blocker'>): string | null {
  if (isReservedTaskTitle(row.title)) {
    return `"${row.title}" is maiTerm's own row for a question to your human; agents can't delete it.`;
  }
  if (row.blocker && isBudgetQuestion(row.blocker.question)) {
    return 'This row carries a Budget: question for your human; only their answer settles it, so agents can\'t delete it.';
  }
  return null;
}

export type BlockerParse = { ok: true; blocker: TaskBlocker } | { ok: false; detail: string };

/**
 * Validate an agent's blocker. Refused rather than coerced: a wrong kind puts a question in
 * the wrong queue (an `external` wait shown as a decision asks the human something they
 * cannot answer), and an agent told nothing believes it asked.
 *
 * `dependency` is refused with its own message because it is the natural thing to try, and
 * it is derived from `blocked_by`, never stored.
 */
export function parseBlocker(raw: BlockerInput, by: TaskNote['by'], now = new Date().toISOString()): BlockerParse {
  const kind = raw?.kind as BlockerKind;
  if (raw?.kind === 'dependency') {
    return { ok: false, detail: 'A dependency is not a blocker kind: record it with block_on (task ids), and the task shows as waiting on them by itself.' };
  }
  if (!BLOCKER_KINDS.includes(kind)) {
    return { ok: false, detail: `blocker.kind must be one of ${BLOCKER_KINDS.join(', ')}.` };
  }
  const question = typeof raw?.question === 'string' ? raw.question.trim() : '';
  if (!question) return { ok: false, detail: 'blocker.question is required: one line saying what you need.' };
  if (raw.context !== undefined && raw.context !== null && typeof raw.context !== 'string') {
    return { ok: false, detail: 'blocker.context must be a string.' };
  }
  if (raw.command !== undefined && raw.command !== null && typeof raw.command !== 'string') {
    return { ok: false, detail: 'blocker.command must be a string.' };
  }
  const context = typeof raw.context === 'string' ? raw.context.trim() || null : null;
  const command = typeof raw.command === 'string' ? raw.command.trim() || null : null;
  if ([question, context ?? '', command ?? ''].some((s) => s.length > BLOCKER_TEXT_MAX)) {
    return { ok: false, detail: `Keep blocker text under ${BLOCKER_TEXT_MAX} characters; put the long version in the task's detail.` };
  }
  // The question is the card's headline. Agents put everything in it — choices, the
  // recommendation, caveats — and the human got one bold paragraph and a bare text box.
  if (kind === 'decision' && ENUMERATED_CHOICES.some((re) => re.test(question))) {
    return {
      ok: false,
      detail:
        'blocker.question lists its own choices. Ask one short question, and give each choice as an entry in options ' +
        '(label: the choice, detail: what it costs, recommended: true on the ones you recommend). If the human may pick ' +
        'several of them, set pick: "many".',
    };
  }
  if (question.length > BLOCKER_QUESTION_MAX) {
    return {
      ok: false,
      detail:
        `blocker.question is ${question.length} characters; keep it to one sentence under ${BLOCKER_QUESTION_MAX}. ` +
        'Put what you found and what each choice costs in context' +
        (kind === 'decision' ? ', and the choices themselves in options.' : '.'),
    };
  }
  if (raw.options !== undefined && !Array.isArray(raw.options)) {
    return { ok: false, detail: 'blocker.options must be an array of { label, detail?, recommended? }.' };
  }
  const options: BlockerOption[] = [];
  for (const o of raw.options ?? []) {
    if (o && typeof o === 'object' && o.detail !== undefined && o.detail !== null && typeof o.detail !== 'string') {
      return { ok: false, detail: 'blocker.options[].detail must be a string.' };
    }
    options.push({
      label: typeof o?.label === 'string' ? o.label.trim() : '',
      ...(typeof o?.detail === 'string' && o.detail.trim() ? { detail: o.detail.trim() } : {}),
      ...(o?.recommended ? { recommended: true } : {}),
    });
  }
  if (options.length && kind !== 'decision') {
    return { ok: false, detail: 'Only a decision blocker takes options.' };
  }
  if (options.some((o) => !o.label)) return { ok: false, detail: 'Every option needs a label.' };
  if (options.length > BLOCKER_OPTION_CAP) {
    return { ok: false, detail: `At most ${BLOCKER_OPTION_CAP} options.` };
  }
  if (command && kind !== 'action') {
    return { ok: false, detail: 'Only an action blocker takes a command.' };
  }
  if (raw.run_in !== undefined && raw.run_in !== null && typeof raw.run_in !== 'string') {
    return { ok: false, detail: 'blocker.run_in must be a peer name or handle string.' };
  }
  if (typeof raw.run_in === 'string' && raw.run_in.trim() && !(kind === 'action' && command)) {
    return { ok: false, detail: 'blocker.run_in names where an action\'s command runs, so it needs kind "action" and a command.' };
  }
  const pick = raw.pick ?? null;
  if (pick !== null && pick !== 'one' && pick !== 'many') {
    return { ok: false, detail: 'blocker.pick is "one" (the default) or "many".' };
  }
  if (pick === 'many' && (kind !== 'decision' || options.length < 2)) {
    return { ok: false, detail: 'pick: "many" needs a decision blocker with at least two options to tick.' };
  }
  return {
    ok: true,
    blocker: {
      kind,
      question,
      ...(context ? { context } : {}),
      ...(options.length ? { options } : {}),
      ...(command ? { command } : {}),
      ...(pick === 'many' ? { pick: 'many' as const } : {}),
      asked_at: now,
      asked_by: by,
    },
  };
}

/** A run of text, or a task an agent named by its id. */
export type TaskTextPart = { text: string } | { task: Pick<Task, 'id' | 'title' | 'status'>; token: string };

/**
 * Split agent-written text so a task named by its id can be shown by its title. No surface
 * shows the human a task id, yet agents write them ("actions wait on board c8197575"), and the
 * human then spends a turn asking what it means. A token counts when it is a task's id or a
 * prefix of one at least 6 characters long, among `tasks` (the same project's). A commit hash
 * that happens to prefix a task id would be named as that task, which at 6+ hex characters
 * against one project's list is not worth guarding.
 *
 * Mirrors `name_task_ids` in mailink/board.rs, which does the same for the phone.
 */
export function taskTextParts(text: string, tasks: Pick<Task, 'id' | 'title' | 'status'>[]): TaskTextPart[] {
  if (!tasks.length || !text) return [{ text }];
  const parts: TaskTextPart[] = [];
  let last = 0;
  for (const m of text.matchAll(/(?<![\w-])[0-9a-fA-F][0-9a-fA-F-]{5,35}(?![\w-])/g)) {
    const token = m[0].toLowerCase();
    const task = tasks.find((t) => t.id.toLowerCase().startsWith(token));
    if (!task) continue;
    if (m.index > last) parts.push({ text: text.slice(last, m.index) });
    parts.push({ task, token: m[0] });
    last = m.index + m[0].length;
  }
  if (last < text.length) parts.push({ text: text.slice(last) });
  return parts;
}

/** How each kind reads to the human, everywhere it is shown. */
export const BLOCKER_LABEL: Record<BlockerKind, string> = {
  decision: 'Waiting on your decision',
  action: 'Needs you',
  external: 'Waiting outside',
};

/** The log line recorded when a blocker is set, so the task's history says what was asked. */
export function blockerNote(b: TaskBlocker): string {
  return `${BLOCKER_LABEL[b.kind]}: ${b.question}`;
}

/** The human's answer to a blocker. `asked_at` names the question being answered. */
export interface BlockerAnswer {
  asked_at: string;
  /** Index into a decision's options. */
  option?: number;
  /** The options ticked on a `pick: 'many'` decision; `[]` is "none of them". */
  options?: number[];
  /** Free text: the answer itself for a decision without options, or a comment. */
  text?: string;
}

export type AnswerResult =
  | { ok: true; note: string; message: string }
  | { ok: false; reason: 'no_blocker' | 'stale' | 'bad_answer'; detail: string };

/** Whether the human may tick several of a blocker's options. Mirrors `TaskBlocker::picks_many`. */
export function picksMany(b: Pick<TaskBlocker, 'kind' | 'pick' | 'options'>): boolean {
  return b.kind === 'decision' && b.pick === 'many' && !!b.options?.length;
}

/** A pick-several answer in words: every option is named as chosen or not, so the agent never
 *  has to infer the ones the human left unticked. */
export function pickedLines(labels: string[], picked: number[]): { note: string; message: string } {
  const yes = labels.filter((_, i) => picked.includes(i));
  const no = labels.filter((_, i) => !picked.includes(i));
  const list = (xs: string[]) => xs.map((x) => `\n- ${x}`).join('');
  return {
    note: yes.length ? `do ${yes.join('; ')}${no.length ? `. Not: ${no.join('; ')}` : ''}` : `none of them (${no.join('; ')})`,
    message: yes.length
      ? `Do these:${list(yes)}${no.length ? `\nNot these:${list(no)}` : ''}`
      : `None of them. Not these:${list(no)}`,
  };
}

/**
 * Turn the human's answer into the log line and the message typed to the agent. Pure; the
 * caller applies it (overlordStore.answerBlocker).
 *
 * `asked_at` must match the blocker on the row. An agent can re-ask between the moment a
 * human reads the question and the moment they tap, and an answer to the old question
 * delivered against the new one is worse than none: the options may have changed meaning.
 */
export function answerBlocker(task: Task, answer: BlockerAnswer): AnswerResult {
  const b = task.blocker;
  if (!b || task.status !== 'blocked') {
    return { ok: false, reason: 'no_blocker', detail: 'This task is not waiting on anything to answer. It may already have been answered or moved on.' };
  }
  if (b.asked_at !== answer.asked_at) {
    return { ok: false, reason: 'stale', detail: 'The agent has asked something new since this was shown. Read the new question before answering.' };
  }
  const text = answer.text?.trim() ?? '';
  const opts = b.options ?? [];
  const many = picksMany(b);
  const ref = `task "${task.title}" (id ${task.id})`;
  const close = `\n\nThe task is back in Active. Carry on from here, and close it with updateTasks (task id ${task.id}) when it is done.`;
  if (many && answer.option !== undefined) {
    return { ok: false, reason: 'bad_answer', detail: 'This question takes several picks: tick the ones to do.' };
  }
  if (!many && answer.options !== undefined) {
    return { ok: false, reason: 'bad_answer', detail: 'This question takes one choice.' };
  }
  if (many && answer.options !== undefined) {
    const picked = answer.options;
    if (!picked.every((i) => Number.isInteger(i) && !!opts[i]) || new Set(picked).size !== picked.length) {
      return { ok: false, reason: 'bad_answer', detail: 'That option is not one of the choices offered.' };
    }
    const lines = pickedLines(opts.map((o) => o.label), picked);
    return {
      ok: true,
      note: `Decided: ${lines.note}${text ? ` (${text})` : ''}`,
      message: `[maiTerm] The human answered your question on ${ref}.\nQuestion: ${b.question}\n${lines.message}${text ? `\nThey added: ${text}` : ''}${close}`,
    };
  }
  let choice: string | null = null;
  if (answer.option !== undefined) {
    if (b.kind !== 'decision' || !Number.isInteger(answer.option) || !opts[answer.option]) {
      return { ok: false, reason: 'bad_answer', detail: 'That option is not one of the choices offered.' };
    }
    choice = opts[answer.option].label;
  }
  if (b.kind === 'decision' && !choice && !text) {
    return { ok: false, reason: 'bad_answer', detail: many ? 'Tick the ones to do, or write an answer.' : opts.length ? 'Pick one of the options, or write an answer.' : 'Write an answer.' };
  }

  const comment = text ? `\n${text}` : '';
  // `close`: the task may have been adopted from the runtime's own todo list when the question
  // was set (claudeCode handleUpdateTasks), and then only the agent closes it: say so.
  if (b.kind === 'decision') {
    const said = choice ?? text;
    return {
      ok: true,
      note: `Decided: ${said}${choice && text ? ` (${text})` : ''}`,
      message: `[maiTerm] The human answered your question on ${ref}.\nQuestion: ${b.question}\nAnswer: ${said}${choice ? comment : ''}${close}`,
    };
  }
  // Words with an action are an answer, not a "done": "no, can't" read as done told the agent
  // the thing had happened. Only the bare Done button says it was done.
  if (b.kind === 'action' && text) {
    return {
      ok: true,
      note: `Answered by the human: ${text}`,
      message: `[maiTerm] The human answered what ${ref} was waiting for. They did not say it was done.\nYou asked: ${b.question}\nThe human answered: ${text}${close}`,
    };
  }
  const did = b.kind === 'action' ? 'Done by the human' : 'Cleared by the human';
  return {
    ok: true,
    note: `${did}${text ? `: ${text}` : ''}`,
    message: `[maiTerm] ${b.kind === 'action' ? 'The human has done what' : 'The human says the wait is over on what'} ${ref} was waiting for: ${b.question}${comment}${close}`,
  };
}

/** The log line a dismissed question leaves. */
export const DISMISSED_NOTE = 'Handled in the tab by the human';

/**
 * Close a question without answering it: the human already dealt with it in the agent's own
 * tab, so nothing is typed to the agent and the task goes back to Active. Same stale guard as
 * `answerBlocker`: a question asked since this one was shown is not dismissed with it.
 */
export function dismissBlocker(task: Task, askedAt: string): { ok: true; note: string } | { ok: false; detail: string } {
  const b = task.blocker;
  if (!b || task.status !== 'blocked') {
    return { ok: false, detail: 'This task is not waiting on anything. It may already have been answered or moved on.' };
  }
  if (b.asked_at !== askedAt) {
    return { ok: false, detail: 'The agent has asked something new since this was shown. Read the new question first.' };
  }
  return { ok: true, note: DISMISSED_NOTE };
}

/** Where an action blocker's Run button runs its command (docs/tasks.md §3.1.2). Mirror of
 *  `run_place` in src-tauri/src/mailink/board.rs — change the two together.
 *
 *  `! …` is the agent asking for a line in ITS session: typed into a Claude tab it runs in shell
 *  mode where the agent runs (its ssh host too), and the agent sees the output. Anything else —
 *  agents often leave the `!` off, interactive or not — or a `!` line for another runtime or over
 *  several lines, runs in a new terminal tab beside the agent, where it can prompt. `null`:
 *  nothing to run. */
export function runPlace(command: string | null | undefined, carrierIsClaude: boolean): { place: 'agent' | 'tab'; line: string } | null {
  const c = (command ?? '').trim();
  const bang = c.startsWith('!');
  const line = bang ? c.slice(1).trim() : c;
  if (!line) return null;
  return { place: bang && carrierIsClaude && !line.includes('\n') ? 'agent' : 'tab', line };
}

/** The log line when Run typed the command into the agent's tab: the agent saw its output, so
 *  the question closes with this instead of an answer typed after it. */
export const RAN_IN_AGENT_NOTE = 'Ran the command in the agent’s tab from the card';

/** Map a runtime's own vocabulary onto ours (importer + MCP callers, which speak
 *  Claude's pending/in_progress/completed). Anything unrecognized lands in backlog. */
export function statusFromAgent(status: string | undefined, blocked?: boolean): TaskStatus {
  if (status === 'completed' || status === 'done') return 'done';
  // Retraction has more spellings than any other lane because no runtime agrees on one.
  // Mapping them is the difference between a retracted row landing in `dropped` and it
  // falling through to `todo`, where it reappears as live work the agent already decided
  // against — and would then be asked about by the staleness rules.
  if (status === 'dropped' || status === 'cancelled' || status === 'canceled' || status === 'abandoned') {
    return 'dropped';
  }
  if (blocked) return 'blocked';
  if (status === 'in_progress' || status === 'active') return 'active';
  if (status === 'review') return 'review';
  if (status === 'backlog') return 'backlog';
  // Anything else — including Claude's "pending" — is not-started work, which is `todo`.
  // It must NOT land in `backlog`: that is the parking lot, exempt from staleness, so
  // filing live work there would hide it from the board and from Overlord.
  return 'todo';
}

/** Coerce whatever a caller sent into our vocabulary.
 *
 *  The MCP layer is a hand-rolled JSON-RPC server: `TaskStatus` is a compile-time union
 *  and the declared enum is never enforced at runtime, so an agent carrying its own
 *  vocabulary across (which the migration priming explicitly asks it to do) would
 *  otherwise persist "in_progress"/"completed" verbatim. A status outside the lanes is
 *  invisible on the board — lanes match by equality — and permanently unfinished to
 *  `hasUnmetDeps`, which wedges everything blocked on it. */
export function coerceStatus(status: string | undefined): TaskStatus {
  if (!status) return 'todo';
  return (TASK_STATUSES as string[]).includes(status)
    ? (status as TaskStatus)
    : statusFromAgent(status);
}

/** Same normalization as titles — one rule for every human-typed name here, so
 *  "Auth refactor", "auth refactor" and "Auth Refactor." are one workstream, not three.
 *  Mirrors `Workstream::normalize_name` in Rust. */
export function normalizeWorkstreamName(name: string): string {
  return normalizeTitle(name);
}

export function findWorkstream(list: Workstream[], name: string): Workstream | undefined {
  const key = normalizeWorkstreamName(name);
  return list.find((w) => (w.normalized_name || normalizeWorkstreamName(w.name)) === key);
}

export function makeWorkstream(name: string, now = new Date().toISOString()): Workstream {
  return {
    id: crypto.randomUUID(),
    name: name.trim(),
    normalized_name: normalizeWorkstreamName(name),
    created_at: now,
    updated_at: now,
  };
}

export interface TaskInput {
  title: string;
  detail?: string | null;
  status?: TaskStatus;
  tab_id?: string | null;
  blocked_by?: string[];
  origin?: TaskOrigin;
  workstream_id?: string | null;
  /** Implies `status: 'blocked'`, which `makeTask` sets. */
  blocker?: TaskBlocker | null;
}

/** Build a persistable Task. `normalized_title` is filled in locally so in-memory dedup
 *  works before the round trip; Rust recomputes it authoritatively on persist. */
export function makeTask(input: TaskInput, now = new Date().toISOString()): Task {
  return {
    id: crypto.randomUUID(),
    title: input.title,
    normalized_title: normalizeTitle(input.title),
    detail: input.detail ?? null,
    status: input.blocker ? 'blocked' : (input.status ?? 'todo'),
    tab_id: input.tab_id ?? null,
    // Deduped: createTasks stores the list as sent, and only updateTasks went through
    // resolveEdges, which dedups.
    blocked_by: [...new Set(input.blocked_by ?? [])],
    origin: input.origin ?? 'human',
    workstream_id: input.workstream_id ?? null,
    created_at: now,
    updated_at: now,
    notes: input.blocker ? [{ at: now, text: blockerNote(input.blocker), by: input.blocker.asked_by }] : [],
    ...(input.blocker ? { blocker: input.blocker } : {}),
  };
}

/** Find the existing row an incoming item refers to: same normalized title, on the same
 *  tab or sitting unclaimed in the project backlog.
 *
 *  Tab scoping is deliberate — two agents in one project legitimately both have a "write
 *  the tests" task, and collapsing those would hide one agent's work behind another's.
 *
 *  The unassigned fallback is what makes re-migration survive a tab id change. Tab ids are
 *  not stable across the very events the priming fires on: a reload is a duplicate-then-
 *  close, and a fork mints a new id too, so the resumed agent re-sends a list whose rows
 *  are all tagged with an id that no longer exists. Closing a tab releases its tasks back
 *  to the backlog (`tasksStore.releaseTab`), and matching them here lets the new tab
 *  reclaim its own work instead of creating a second copy of every item, forever, once
 *  per reload. */
export function findDuplicate(
  list: Task[],
  title: string,
  tabId: string | null | undefined,
  workstreamId?: string | null,
): Task | undefined {
  const key = normalizeTitle(title);
  const tab = tabId ?? null;
  const stream = workstreamId ?? null;
  const sameTitle = (t: Task) => (t.normalized_title || normalizeTitle(t.title)) === key;
  const mine = (t: Task) => (t.tab_id ?? null) === tab && sameTitle(t);
  const inStream = (t: Task) => (t.workstream_id ?? null) === stream;

  // 1. Exact match: same tab, same job. Two jobs may each own a task called "write the
  //    tests" — those are different pieces of work and must not collapse.
  const exact = list.find((t) => mine(t) && inStream(t));
  if (exact) return exact;

  // 2. Grouping drift. An agent records its list loose, then after a compact re-sends the
  //    same items under a workstream name (the priming asks it to name its jobs) — or the
  //    reverse. Without this the documented promise that "re-sending your list is safe"
  //    fails on the very flip the priming encourages, and the whole list duplicates.
  //    Only LOOSE rows are adopted: a row already filed under a different job belongs to
  //    that job, and moving it would be a guess.
  const drifted = stream
    ? list.find((t) => mine(t) && !t.workstream_id)
    : // Incoming is loose: reuse a grouped row only when exactly one candidate exists, so
      // an ambiguous title spread across several jobs isn't arbitrarily merged into one.
      ((c) => (c.length === 1 ? c[0] : undefined))(list.filter(mine));
  if (drifted) return drifted;

  // 3. Reclaim work released to the backlog when its previous tab closed (docs/tasks.md
  //    §3). Live rows only: a task that was closed out — finished OR retracted — shouldn't
  //    be resurrected and re-owned because a new tab restated its title. Reclaiming a
  //    dropped row would be the worse of the two, since it puts back exactly the work
  //    somebody decided against.
  if (tab === null) return undefined;
  return list.find((t) => !t.tab_id && !isRetired(t.status) && inStream(t) && sameTitle(t));
}

/** Dedup for the Claude-store importer, which must ignore grouping entirely.
 *
 *  Its source has no workstreams, but a human may since have dragged an imported card into
 *  one. Matching strictly on "loose" would stop recognizing that row and re-import it every
 *  five seconds, forever, leaving the same task on the board twice. */
export function findImportedDuplicate(
  list: Task[],
  title: string,
  tabId: string,
): Task | undefined {
  const key = normalizeTitle(title);
  const sameTitle = (t: Task) => (t.normalized_title || normalizeTitle(t.title)) === key;
  return (
    list.find((t) => t.tab_id === tabId && sameTitle(t)) ??
    list.find((t) => !t.tab_id && !isRetired(t.status) && sameTitle(t))
  );
}

/** One sentence explaining why a row is held, naming the prerequisites and their lanes.
 *
 *  Lives here rather than in a component because the two human surfaces disagreed, and the
 *  board's version was wrong. It read "It moves on its own once that task is done" for
 *  every blocked card — false in precisely the case `dropped` exists for: a RETRACTED
 *  prerequisite is never going to be done, so the card never clears and the reader was
 *  being told to wait for work nobody intends to do. The panel, meanwhile, named the row
 *  but never its lane, so "waiting on Retry queue" looked identical whether that task was
 *  active or retracted.
 *
 *  `listTasks` has shipped `blocked_by[].title` and `.status` to agents all along. The
 *  human was the only one guessing. */
export function explainBlocked(
  task: Task,
  all: Task[],
  parked?: ReadonlySet<string>,
  parkedLookup?: ParkedLookup,
): string | null {
  const unmet = resolveBlockers(task, all, parked, parkedLookup).filter(
    (b) => b.state === 'waiting' || b.state === 'parked',
  );
  if (!unmet.length) return null;

  const name = (b: ResolvedBlocker) => {
    if (!b.title) return 'a task parked with an archived tab';
    const where =
      b.state === 'parked' && b.parked_with
        ? `parked with “${b.parked_with.tab_name}”`
        : b.status
          ? laneName(b.status)
          : null;
    return where ? `“${b.title}” (${where})` : `“${b.title}”`;
  };

  const head = `Waiting on ${unmet.map(name).join(' and ')}.`;
  // A retracted prerequisite is the one that cannot resolve itself. Say so instead of
  // promising a clearance that will never arrive.
  return unmet.some((b) => b.status === 'dropped')
    ? `${head} That work was retracted, so this will not clear on its own — restore it, or retract this one too.`
    : `${head} It clears on its own once that lands.`;
}

/** Lane as it reads in a sentence. `todo` is the only one whose stored value is not the
 *  word a human uses for it. */
export function laneName(status: TaskStatus): string {
  return status === 'todo' ? 'to-do' : status;
}

export interface TransferTabTasksInput {
  sourceTasks: readonly Task[];
  sourceStreams: readonly Workstream[];
  sourceArchivedStreamIds?: ReadonlySet<string>;
  /** Omit (null) when the tab is moving to a workspace in ANOTHER window. */
  targetTasks: readonly Task[] | null;
  targetStreams: readonly Workstream[] | null;
  tabId: string;
}

export interface TransferTabTasksResult {
  movedCount: number;
  movedIds: string[];
  sourceTasks: Task[];
  sourceStreams: Workstream[];
  targetTasks: Task[] | null;
  targetStreams: Workstream[] | null;
}

/** Pure mirror of Rust's `extract_tab_tasks` + `ingest_tab_tasks` (`commands/tasks.rs`).
 *  Carries every task owned by `tabId` from source to target, remaps workstreams by normalized
 *  name (deterministic `-moved` suffix on unrelated ID collision), strips cross-workspace
 *  `blocked_by` edges, and drops source workstreams with no remaining or archived referents. */
export function transferTabTasks(input: TransferTabTasksInput): TransferTabTasksResult {
  const moved: Task[] = [];
  const kept: Task[] = [];
  for (const t of input.sourceTasks) {
    if (t.tab_id === input.tabId) moved.push(t);
    else kept.push(t);
  }
  if (moved.length === 0) {
    return {
      movedCount: 0,
      movedIds: [],
      sourceTasks: [...input.sourceTasks],
      sourceStreams: [...input.sourceStreams],
      targetTasks: input.targetTasks ? [...input.targetTasks] : null,
      targetStreams: input.targetStreams ? [...input.targetStreams] : null,
    };
  }

  const movedIds = new Set(moved.map((t) => t.id));
  const movedIdList = [...movedIds];
  const nextKept = kept.map((t) =>
    t.blocked_by?.some((dep) => movedIds.has(dep))
      ? { ...t, blocked_by: t.blocked_by.filter((dep) => !movedIds.has(dep)) }
      : t,
  );
  const usedStreams = new Set<string>();
  for (const t of moved) if (t.workstream_id) usedStreams.add(t.workstream_id);
  const carriedStreams = input.sourceStreams.filter((w) => usedStreams.has(w.id));

  const archivedIds = input.sourceArchivedStreamIds ?? new Set<string>();
  const keptStreamIds = new Set<string>();
  for (const t of nextKept) if (t.workstream_id) keptStreamIds.add(t.workstream_id);
  const nextSourceStreams = input.sourceStreams.filter(
    (w) => keptStreamIds.has(w.id) || archivedIds.has(w.id),
  );

  if (input.targetTasks === null || input.targetStreams === null) {
    return {
      movedCount: moved.length,
      movedIds: movedIdList,
      sourceTasks: nextKept,
      sourceStreams: nextSourceStreams,
      targetTasks: null,
      targetStreams: null,
    };
  }

  const nextTargetStreams = [...input.targetStreams];
  const idRemap = new Map<string, string>();
  for (const stream of carriedStreams) {
    const norm = normalizeTitle(stream.name);
    const existing = nextTargetStreams.find((w) => normalizeTitle(w.name) === norm);
    if (existing) {
      idRemap.set(stream.id, existing.id);
    } else {
      let nextId = stream.id;
      while (nextTargetStreams.some((w) => w.id === nextId)) {
        nextId += '-moved';
      }
      nextTargetStreams.push({ ...stream, id: nextId, normalized_name: norm });
      idRemap.set(stream.id, nextId);
    }
  }

  const existingTargetTaskIds = new Set(input.targetTasks.map((t) => t.id));
  const nextMoved = moved
    .filter((t) => !existingTargetTaskIds.has(t.id))
    .map((t) => ({
      ...t,
      blocked_by: t.blocked_by?.filter((dep) => movedIds.has(dep)) ?? [],
      workstream_id: t.workstream_id ? (idRemap.get(t.workstream_id) ?? null) : null,
    }));

  return {
    movedCount: moved.length,
    movedIds: movedIdList,
    sourceTasks: nextKept,
    sourceStreams: nextSourceStreams,
    targetTasks: [...input.targetTasks, ...nextMoved],
    targetStreams: nextTargetStreams,
  };
}
