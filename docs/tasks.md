# maiTerm Tasks — a first-class project & task system

> Status: **implemented** 2026-08-23 (all eight build tasks). Owner: Darryl.
> Scope: maiTerm owns task state for every agent tab, across every runtime, instead of
> reading each runtime's private task store. Overlord becomes one consumer of it.

## 1. Why stop piggybacking

Overlord's board was fed by mirroring Claude Code's own task state. That broke three
times in two days, and every failure was **silent**:

| What broke | How it surfaced |
|---|---|
| 256 KB transcript tail truncated lists | found by reasoning about the window, not by symptom |
| `~/.claude/todos/` (TodoWrite) went dead — no non-empty write since February; live store moved to `~/.claude/tasks/` (TaskCreate) | found only after reading a store nobody writes to |
| Files are **deleted** once every task completes, so "finished everything" looks identical to "never tracked" | found only because the operator remembered |

The third one was actively harmful: the board froze finished rows (which then aged into
false "stale" cards) and Overlord would have nudged an agent to *start* a task list at the
exact moment it completed one.

**And it can never be uniform.** Verified 2026-08-23:

| Runtime | Task state available to us |
|---|---|
| Claude | `~/.claude/tasks/<session>/<n>.json` — undocumented, moved once already, sweeps on completion |
| Codex | none. `update_plan` exists only inside rollout JSONL → transcript scraping, different format |
| Gemini | none at all |

So the mirror is a Claude-only feature resting on an undocumented format that changes with
the vendor's release cycle — for a subsystem whose whole promise is "don't lose track of
work". It is also **read-only**: the human can't edit an agent's list from the board, and
Overlord can't seed a task. That is a hard ceiling.

> **Decision:** maiTerm owns the store. Every runtime gets the same contract. The Claude
> store is demoted from source-of-truth to a one-way **importer**.

## 2. Shape

> **The phone is a writer too** (2026-09-08, `docs/mailink-protocol.md` §13.3). maiLink reads the
> board over `GET /tasks` and per-tab rows on `chat_detail.tasks` + the WS `tasks` event, and
> writes with `POST /tasks` and `POST /tasks/{id}`. Two things about it are load-bearing here:
>
> - **Those writes go into Rust state directly, then EMIT `mailink-tasks-changed`** so the
>   frontend store replaces its copy. It persists WHOLE lists, so a row it never saw would be
>   clobbered by its next edit. Routing the write through the webview instead was the first
>   design and was wrong: the phone's whole use case is a sleeping desktop, and a webview whose
>   screen is off throttles its timers.
> - **Setting a lane and telling an agent are different acts, and only a human may do the
>   second.** `POST /tasks/{id} {status:"active"}` is silent, permanently — that is what an agent
>   uses to mark its own row as it picks work up. The board's "Do it" is a separate verb,
>   `POST /tasks/{id}/start`, which also types the notice. If the notice were inferred from the
>   transition, every agent that marked its own row Active would type "please pick up this task
>   now" at itself, mid-turn, about the work it is already doing. A distinct endpoint carries the
>   human's intent in its name and is unreachable by an agent updating its status.

```
Workspace.tasks[]          ← source of truth (a workspace IS a project)
  ├─ MCP: listTasks / createTasks / updateTasks   ← agents, every runtime, incl. SSH
  ├─ Side panel (per tab + workspace backlog)     ← humans
  ├─ maiLink (the phone)                          ← the human, remotely — see below
  ├─ Overlord board                               ← one consumer, not the owner
  └─ Claude task store                            ← importer only, never written back
```

### Why MCP and not a JSON file the agent reads directly

A file is faster per call and needs no tool tokens. It still loses, decisively:

- **SSH tabs put the file on the wrong host.** Remote agents are first-class in maiTerm and
  there is already a reverse-tunnel MCP bridge built so they can call local tools. A
  file contract would mean mirroring JSON over that tunnel and reconciling writes from both
  ends — reinventing the fragile machinery this whole change exists to escape.
- **Latency is a non-issue at this granularity.** An MCP round trip is milliseconds against
  a model turn measured in seconds, and agents already call maiterm tools constantly. "MCP
  is slow" is true for chatty per-token work, false for task mutations.
- One writer, validated payloads, atomic updates, and instant UI refresh with no file
  watcher.

Cost accepted: ~3 extra tool schemas in every agent's context. Mitigated by keeping the
surface to three batched tools.

### Keep the importer

The mirror's superpower is that it needs **zero agent cooperation** — a Claude tab that
never learns our tools still populates the board. That signal is free; only the
*dependency* on it was harmful. It becomes a one-way import marked `origin: 'imported'`,
never written back, and never required for correctness.

## 3. Data model

```rust
// src-tauri/src/state/workspace.rs — on Workspace, replacing WindowData.overlord_tasks
pub struct Task {
    pub id: String,
    pub title: String,
    /// Case/whitespace-normalized title — the dedup key within a tab. Recomputed by Rust
    /// on every persist so it can never drift from `title`.
    pub normalized_title: String,
    /// Longer body: acceptance criteria, links, notes. Markdown, human- and agent-editable.
    pub detail: Option<String>,
    /// "backlog" | "active" | "blocked" | "review" | "done"
    pub status: String,
    /// Assignee tab; None = workspace backlog, unassigned.
    pub tab_id: Option<String>,
    /// Task ids that must finish first. A non-done task with unmet deps renders as blocked.
    pub blocked_by: Vec<String>,
    /// "human" | "agent" | "overlord" | "imported"
    pub origin: String,
    pub created_at: String,
    pub updated_at: String,
    /// Append-only progress log, oldest first. Capped at TASK_NOTE_CAP (20).
    pub notes: Vec<TaskNote>,   // { at, text, by }
}
```

> **`topic_id` was pruned 2026-09-10.** It was declared here, documented as "the mesh topic
> that is this task's conversation vehicle", carried through the migration, and served to
> the phone as `topicId` — and **nothing ever set it**. Every construction site in the
> codebase wrote `None`, and `startTopic`/`completeTopic` never took a task id. Wiring it
> would have meant building a writer *and* a reader for a workflow nobody had asked for, on
> a field two docs already described as if it worked. Same class as the inert sweep: a
> declaration is not an implementation, and one that survives long enough starts getting
> quoted back as though it were.

**`origin` is load-bearing, not decoration.** The importer only ever *retires* rows it owns
(`imported`); it will not close out or restate work an agent created over MCP (`agent`) or
a human typed (`human`). Without that line the 5s import tick drags a task the agent just
marked done — or the human just moved to review — back to whatever the runtime's stale
file still says. The done-sweep is asymmetric for the same reason: machine rows age out
after 48h, human rows never do.

**Two normalizers, one key.** `Task::normalize_title` (Rust) and `normalizeTitle`
(`src/lib/tasks/model.ts`) must agree exactly, and their language defaults do *not*:
`char::is_whitespace` counts U+0085 NEL but not U+FEFF, and JS `\s` is the mirror image.
Both spell the class out as the union. Matching tests pin it on each side — if they drift,
a pasted title re-duplicates on every restart.

Ordering is the `Vec` order — no separate rank field; reordering rewrites the vector.

**Storage moves from `WindowData.overlord_tasks` to `Workspace.tasks`** because a workspace
is a project: tasks then survive window moves, travel with a duplicated/exported workspace,
and are naturally scoped for the panel. A one-time migration reassigns existing rows by
their `workspace_id`.

### Tab ids are not durable — tasks survive that

A tab id dies more often than the work does: a reload is duplicate-then-close, and a fork
mints a new id too. Both are events `initSession` fires on, so a resumed agent re-sends a
list whose rows all carry an id that no longer exists — and would create a second copy of
everything, once per reload, forever.

Two mechanisms, and the order matters:

- **Remap where the new id is known.** `reloadTab` mints the replacement itself, so it
  calls `tasksStore.remapTab(old, new)` — exact, keeps the tasks visible as the tab's
  throughout, and cannot be intercepted by another tab using the same title. Reload does
  *not* go through the store's `deleteTab`, so nothing else would have moved them.
- **Release and reclaim where it isn't.** A genuine close (`deleteTab`) releases the tab's
  unfinished tasks to the workspace backlog, and `findDuplicate` reclaims an unassigned row
  for a caller that restates its title — via `createTasks`, or via the importer, which must
  take ownership back as well (every completion path is tab-scoped, so a row left
  unassigned can never be closed out). Finished rows stay assigned: a closed-out task
  should not be resurrected and re-owned because a new tab happened to mention it.

`releaseTab` checks every workspace rather than stopping at the first — legacy state from before
tab moves carried their tasks can still have rows attributed to a tab in an older workspace.

This is also the honest model: a task whose assignee is gone belongs to the project, not to
a ghost.

**Archiving is not a close, so it does not release.** A closed tab is gone; an archived one
is coming back if anyone wants it, and it keeps its scrollback, cwd and ssh context for
exactly that reason. Releasing its rows would have made the one reversible disposition
irreversible for the work: `tab_id` cleared is not recoverable, so restoring the session
returned a tab whose tasks were now indistinguishable from everyone else's unclaimed rows.

So `archive_tab` MOVES the tab's rows out of `Workspace.tasks` onto the archived tab record
(`Tab.archived_tasks`), and `restore_archived_tab` moves them back, still attributed. They
are stored on the tab rather than flagged in place so that nothing which reads
`Workspace.tasks` — board, panel, counts, staleness rules, the untracked check — needs to
know they exist. A row that isn't in the list cannot be shown by something that forgot to
filter it. Both paths call `tasksStore.rehydrate()` afterwards: the frontend mirror persists
whole lists, so a stale copy would put the moved rows straight back.

Deleting an archived tab destroys its rows along with it — that is what makes it the
irreversible one.

Three things follow from "off the list but not gone", each of which was wrong first:

- **A workstream is kept while any task points at it, including a parked one.**
  `set_workspace_tasks` garbage-collects workstreams with no referent, so moving a tab's rows
  off the list left a workstream whose only members were that tab's — and the next task write
  in that workspace deleted the label permanently. Restore then dropped the rows into
  "Ungrouped", and the board's rename silently refused to fix it, because `renameWorkstream`
  no-ops on an id that no longer exists.
- **A parked prerequisite still blocks.** `hasUnmetDeps` treats an unresolvable `blocked_by`
  id as met, which is right for a *deleted* prerequisite and wrong for a parked one: archiving
  the tab holding "migrate schema" moved everything waiting on it into To-do and reported it
  to agents as ready work. It now takes a `parked` set (`workspacesStore.parkedTaskIds`);
  unresolvable-and-unknown means gone, unresolvable-but-parked means waiting.
- **Legacy rows attributed to the tab in another workspace are released, not moved.** Moving a
  tab now carries its tasks with it, but persisted state from before that change can still have
  rows attributed to a tab in another workspace, and `archive_tab` only partitions the workspace
  it is archiving from. Any remaining rows in other workspaces have their `tab_id` cleared — as
  the old archive path did for all of them — because a row attributed to a tab that is not in
  that workspace is neither `mine` nor `unclaimed` in its panel, and nothing can reach it again.

**The mirror is patched synchronously, not rehydrated.** The frontend store persists WHOLE
lists, so it must not be stale for a single await: any writer in the gap computes its write
from the pre-move copy, which on the archive side puts the rows back on the board while the
archived tab also holds them (restore then duplicates the ids, and Svelte's keyed `each`
throws), and on the restore side drops them from both places with no copy anywhere.
`restore_archived_tab` therefore returns the rows on the returned tab — transport only, the
stored one is cloned with the field already empty — so `applyTabArchive`/`applyTabRestore` can
update the mirror in the same synchronous step, without persisting.

On the archive side the patch goes **before** the invoke, not after. Tauri runs these sync
commands in the order the webview sent them, so a `commit()` issued after the patch carries
the post-move list and still lands after `archive_tab` — correct either way. Patching after
the await instead left the mirror stale for the whole flight of `archive_tab`, which is a real
window: a 5s Overlord tick and any agent's MCP task call are both writers. A failed archive
rehydrates, since the mirror then claims something Rust never did.

**Two things the local copy has to carry.** `archiveTab` builds its local archived-tab record
by spreading the LIVE tab, which never has `archived_tasks` — so `parkedTaskIds` stayed empty
for anything archived in the current session, and the parked-dependency fix did nothing until
the next app start re-read the archive from disk. `applyTabArchive` returns the rows it
removed, and they go onto that record. And it mirrors the cross-workspace release too: rows
left in a workspace the tab was dragged out of get `tab_id` cleared locally as well, or the
next whole-list write to that workspace re-attributes them.

**Every consumer of the parked set has to use it.** `effectiveStatus` decides the lane;
`hasUnmetDeps` also feeds the board's `depBlocked`, which disables the ‹ › steppers. When only
the first was given the parked set they disagreed: the card rendered in Blocked with its
steppers live, and four clicks walked the *stored* status to `done`, where `effectiveStatus`
short-circuits — a card jumping to Done for work that never started.

### The lanes, and what `backlog` and `dropped` actually mean

```
BACKLOG   TO-DO   ACTIVE   BLOCKED   REVIEW   DONE  │  DROPPED
   ^         ^                                      │     ^
 parked    new work starts here                     │  retracted
           └────────── the flow ──────────┘         │  (off it)
```

`backlog` is a **parking lot**, not a to-do list: next month, future ideas, low-priority.
It clears mental clutter, keeps good ideas from being lost, and stops low-priority work
from interrupting what's in flight. `todo` is the not-started-yet lane.

That distinction has teeth, and getting it wrong is what the first version did:

- **New work never starts in `backlog`.** It was the default for every task, which made it
  an inbox while the name promised a parking lot. `makeTask`, `coerceStatus`, and
  `statusFromAgent('pending')` all land in `todo`.
- **Parked tasks are exempt from every "is this in flight" question** — `task_stale`, the
  board's stale signals, `no_todo_list`, and the scan's tracked/untracked classification
  (`isInFlight` / `isParked` in `src/lib/tasks/model.ts`). Before this, `task_stale` fired
  on anything not `done`, so a deliberately shelved item aged into a stale signal and
  Overlord injected a directive about it. **A backlog that generates interruptions is the
  opposite of a backlog.**
- **The done-sweep can't reach them** — it only touches `done` rows, so a shelved idea
  survives indefinitely. A parking lot that quietly empties itself is not one.
- **Backlog is LEFTMOST** even though nothing starts there, because parking something is a
  move *backwards* out of the flow. That is also what makes dragging a card left to shelve
  it read correctly.

#### `dropped` — retracted, not finished (2026-09-10)

Six lanes gave an agent that had filed work it misread exactly two exits, and both lie.
`done` says it finished — and, worse, **satisfies every dependent**, so a task legitimately
waiting on the retracted one silently became ready work. `backlog` says it was deliberately
deferred, and parked rows are exempt from every staleness check, which makes it a quiet
place to hide a mistake. Deletion was human-only at the time (§9): an agent tidying
away work it didn't understand is unrecoverable. So the missing verb was never *delete*, it
was **retract**. (Agents gained a guarded `deleteTasks` on 2026-10-04 — see §5 — but
`dropped` is still the exit for a retraction someone may want to see.)

Four properties, each of which is a place the six-lane code was wrong:

- **It does not satisfy a dependent.** `hasUnmetDeps` counts only `done` as met, so this
  falls out — and it is the property that stops `dropped` becoming a back door: an agent
  cannot unblock its own task by dropping the one it was waiting on. The dependent stays
  blocked and `resolveBlockers` names the row and its lane, so the human sees a real
  question rather than work quietly starting.
- **It is retired, so it is swept.** `isRetired` = `done || dropped`, and the retention
  sweep (48h, machine-authored rows only) reads it. A retracted row has less reason to
  linger than a finished one.
- **It is not parked.** A parked idea is still coming; this is not. The panel and board
  count them separately — folding `dropped` into `done` would let "12 done" include four
  tasks nobody did, which is the one number on the board that must not lie.
- **It is reversible.** A lane, not a delete, so the card stays reachable and a human can
  drag it back out (or press ↑ in the panel). That is what keeps "an agent may retract"
  from meaning "an agent may disappear work".

**It is a lane but NOT a step in the flow.** `FLOW_STATUSES` is the six; `TASK_STATUSES` is
all seven. The steppers and the panel's status chip walk the flow only — putting `dropped`
in the cycle would make one click past DONE mean "this should never have existed", the worst
adjacency in the vocabulary. Reaching it is a decision: an agent's `updateTasks`, or a human
drag. Its own steppers are off, and they say why.

**The importer had to learn it too.** `syncMirrorTasks` drove any row it owned toward
whatever the runtime's private store still said, so the 5s tick dragged a dropped row back
to `todo` — forever. It now skips retired rows outright. Same defect existed for `done`,
where it re-opened rows somebody had just closed; the origin rule answers "who may drive
this row", and that is a different question from "is this row still running".

`createTasks` deliberately does not advertise `dropped` in its schema — you retract
something that exists. The clamp accepts it, so nothing breaks if an agent sends it.

Old rows migrate `backlog` → `todo` behind `tasks_backlog_vocabulary_migrated`. The flag is
required: re-running that remap would drag genuinely parked tasks back onto the board.

### 3.1 Blockers: what a Blocked task is waiting for (2026-09-27)

Until now a blocker was the Blocked lane plus free text in `notes`. Nothing could tell
"waiting on your decision" (the relay-deploy card, "needs the human's go-ahead") from
"waiting on eight other tasks", so a decision could only be surfaced by reading every note.
The agent asked its question in its chat output, carried on with other work, and the
question scrolled away. This record is the base for the Workstream Loom (the loom, the
decisions queue, and Focus), and it will be the phone's "prompt me".

```
Task.blocker: Option<TaskBlocker>
TaskBlocker { kind, question, context?, options[{label, detail?, recommended?}], command?,
              pick?, asked_at, asked_by }      // pick: "many" — §3.1.1
```

`context` renders as markdown on every surface (`TaskMarkdown.svelte`, through the transcript
renderer, so raw HTML stays text): write lists as lists. A closing sentence after a list needs a
blank line before it, or it joins the last item.

| kind | means | carries |
|---|---|---|
| `decision` | the human has to choose | `options` (≤ 6; none = free-text answer) |
| `action` | only the human can do it: a sudo, a login, a payment | `command` |
| `external` | waiting on something outside maiTerm: a review, CI, a person | the question says what |

**A blocker is the one way an agent asks its human** (2026-10-23), while the task tools are on
and the window's Overlord doesn't answer escalations (with it, a tab escalates and waits —
docs/overlord.md §9.1.2). Agents asked the same question as a blocker AND with AskUserQuestion,
or a blocker AND a `needs_human` escalation; each channel notified the human, so one question
rang the phone twice, worded differently, and sat in the Decisions twice. The session priming
(`session_priming_text`), the `blocker` field, `replyToOverlord` and the mesh opener all say it.
The doorbell also drops a second push for the same tab within 30 s (docs/mailink-protocol.md
§6), for agents that ask twice anyway.

**Waiting on other tasks is not a kind.** It is derived from `blocked_by` as before, and
`parseBlocker` refuses `dependency` with a pointer to `block_on`. Storing it would give one
fact two sources, which would then disagree.

**One rule decides when a blocker exists: only while the stored lane is `blocked`.** It is
applied at every writer's last step, not remembered by each surface: `settleBlocker` in the
frontend store's `commit`, and `Task::settle_blocker` in `set_workspace_tasks` and on the
phone's writes (`mailink/board.rs`). Moving the row out of Blocked by ANY route (a panel
chip, a board drag, the phone, an agent's status, the future answer verb) is what resolves
it, so nothing can leave a stale question standing on a task that has moved on. The reverse
also holds: setting a blocker moves the task to `blocked`, and an update that sends a
blocker together with another status is refused rather than guessed at.

Set by agents through `createTasks` / `updateTasks` (`blocker`, or `blocker: null` to clear).
Validation refuses rather than coerces (`parseBlocker`). A wrong kind would put the question
in the wrong queue, and an agent that isn't told believes it asked. Setting one appends a
log line ("Waiting on your decision: …") so the history records what was asked. On
`createTasks` it applies to new rows only: a re-sent list after a compact must not re-ask
a question the row already carries.

**A task named by its id is shown by its title.** No surface shows the human a task id, yet
agents write them ("retire or repoint action 9? (board c8197575)" cost a turn of "what does
that mean"). Blocker text and notes render a token that is a task's id, or a 6+ character
prefix of one in the same project, as that task's title: `TaskText.svelte` on the desktop
(via `taskTextParts`), `name_task_ids` in `mailink/board.rs` for the phone. The text is
stored as written, so the agent still reads its own ids. It is not refused at filing: a
refusal costs the agent a turn, can't reach notes without throwing away the rest of an update,
and catches only the id, while the worse half ("action 9", the agent's own vocabulary) only the
instructions can fix. Those are in the `question`/`note` descriptions and the session priming.

Two consequences of the rule, both found in review. **Anything that rewrites a status
deletes the question**, so writers must not supply a status nobody asked for: `createTasks`
passes none when the agent sent none, and a reclaimed row keeps its lane. **Setting a
blocker on an `imported` row adopts it (origin becomes `agent`).** Otherwise the importer,
which re-derives an imported row's status from the runtime's todo file every tick, would
move it out of Blocked within seconds.

**Answering is a human verb** (`overlordStore.answerBlocker`, text from the pure
`answerBlocker` in `tasks/model.ts`). It logs the answer as a human note ("Decided: …",
"Done by the human"), moves the task to Active (which clears the blocker by the rule
above), and types a `[maiTerm] The human answered…` message into the carrying tab. It works
like "Do it": no MCP tool reaches it, because the text is typed with the human's authority.
The move happens even if the paste can't land, and `told` reports `tab` (delivered, or held
behind a dialog or the human's draft and typed when it clears — a busy agent takes it at
once) / `agent` (no agent in the tab, so the Overlord relays it) / `nobody`. The answer names the question it answers (`asked_at`), and
a mismatch is refused as `stale`: an agent can re-ask between the human reading and
tapping, and an answer delivered against a different question is worse than none. The task
panel, the Loom's decisions queue and the phone (`POST /tasks/{id}/answer`, protocol 0.13)
all answer through this one method.

**Dismissing** (`overlordStore.dismissBlocker`, desktop only) closes a question the human
already dealt with in the agent's own tab: the task goes to Active with the note "Handled in
the tab by the human", and **nothing is typed to the agent**, which already has its answer.
Same `asked_at` stale guard, and BlockerCard gives it the same two click guards as an answer,
since it closes whatever question is showing. The phone has no dismiss yet (it would be a wire
change).

### 3.1.1 Pick-several decisions, and the question as a headline (2026-11-02)

Agents asked "which of these should I do?" by cramming everything into `question`: "(a) reword
the question …; (b) lazy-load the reviews …; (c) leave the catalog … Recommended: (a) and (b)".
The card showed one bold paragraph and a bare text box. Single-choice `options` couldn't say
"several of these", which is why the agents gave up on them.

**`pick: "many"`** (`TaskBlocker.pick`, a String kind, absent = pick one) makes a decision's
options checkboxes with one Send. `BlockerCard` pre-ticks the `recommended` ones. The ticks
belong to the question they were made under, like the draft: a re-ask starts again from the
agent's recommendations. Because the ticks are pre-set, Send is refused while the question is
fresh even with a comment typed (§3.1's 1.5 s guard). The answer (`answerBlocker` with
`options: number[]`, `[]` = none) names **every** option as done or not ("Do these: … / Not
these: …"), so the agent never infers what an unticked box meant. Words alone still answer it.
`pick: "many"` is refused unless it's a decision with at least two options. Several separate
cards stay the right tool for unrelated decisions on different tasks. For one change set they
mean three answers typed into the tab and three chances to notify the human, which is what
"one question, one notification" exists to stop.

The phone (maiLink 0.26) gets `pick`, `picks` and `pickContext`, with `options` emptied and the
choices listed in `context`, so a phone too old to tick answers in words instead of with one tap
that means "only this one". A Hive coordinator answers a worker's pick-several question in
words too (`hive/prompts.rs`), and the decision log records the answer as text.

**`parseBlocker` refuses a question doing another field's job**:
- a decision question that enumerates its own choices (`(a) … (b)`, `(1) … (2)`), pointing at
  `options` and `pick: "many"`;
- any question over `BLOCKER_QUESTION_MAX` (200) characters, pointing at `context`.

A refusal costs the agent a turn, and it then asks properly; nothing it asked is lost. The rules
apply only to what agents file: Rust's own blockers (Hive budget, pause and plan questions) don't
go through `parseBlocker`.

### 3.1.2 Run: the card runs its command (2026-11-06)

An `action` card carries the command the human has to run. The human used to copy it into the
agent's tab by hand; **Run** runs it. Where depends on the command (`runPlace` in
`tasks/model.ts`, `run_place` in `mailink/board.rs`: change the two together):

- **`! …`, on a Claude agent's tab, one line**: the agent is asking for a line in its own
  session. Typed there as `! line` (`run_shell_line_in_agent`), Claude runs it in shell mode,
  where the agent runs (its ssh host too), and the agent sees the output and takes a turn on it
  (tested on Claude Code 2.1.319, which enters shell mode on a pasted `! …`). So the question
  closes with the note "Ran the command in the agent's tab from the card", and nothing else is
  typed. It is typed now or refused with the reason, **never held** (`shell_line_refusal`):
  refused over a dialog, a draft, the human's typing, or a message still waiting for the tab.
  **A busy agent is not a refusal** (2026-11-15): Claude queues a `! …` line typed mid-turn
  and runs it when the turn ends, like any message (seen on Claude Code 2.1.325).
- **Anything else**: a new terminal tab beside the agent, in its folder and on its ssh host
  (`placeOfTerminalTab`, what Cmd+T inherits), types the line once the shell (or the ssh hop and
  its bridge) is up. Agents often leave the `!` off, even for commands that need no terminal; a
  tab runs those too, and it is the only place a `sudo` or a login can prompt. The agent sees
  none of it, so the question stays open for "I've done it". The tab opens only in a workspace
  that can run it: not a Hive (its agents are hidden and it takes no new tabs) and not a
  suspended one (no terminal mounts there, so the command would wait, untyped, for someone to
  open the tab). The agent's own workspace first, then the one on screen, then any other.
  Because the question stays open, a second Run on the same question within 30 s, while the
  tab it opened is still there, is refused with a sentence naming that tab: a phone retrying
  after its reply was lost would otherwise run the command twice. After 30 s, or once that tab
  is closed, Run opens another.

Run runs what is on screen, so it takes the card's two guards (§3.1, `BlockerCard`), and it is
human-only like an answer: no MCP tool reaches it. The phone runs it through
`POST /tasks/{id}/run` (docs/mailink-protocol.md, 0.27), served `blocker.run` so its button can
say where; a tab it opens opens in the background.

### 3.1.4 Files on a decision's options (2026-12-12, maiLink 0.37)

An agent that wants the human to choose by looking or listening (logo variants, mixes, video
takes) gives each option a `file`: an absolute path, on the host for an ssh tab, one file per
option. `start_at` (seconds, audio/video) says where in that file the moment shared by all
options starts. maiLink shows the images side by side and plays audio or video on one timeline
the human switches between. The desktop card does the same (`components/tasks/CompareView.svelte`,
opened from the card's thumbnails or its Compare button, the player ported from the phone's: a framed
panel over the dimmed window, its tiles sized to the pictures' shape, and the answer made in it — a
pick-one click only chooses, ticks tick, a note is the card's own draft, and the bar's Send goes
through the card's answer with its guards), reading
the copies through the `decision://` scheme (`mailink/decision_serve.rs`), by asset id, only in a
window showing that open question. A tab kept out of maiLink gets no copies, so its card keeps the
plain list with each option's file name.

- **The files are copied when the question is asked, in Rust** (`mailink/decision_files.rs`,
  called from `process_message` for createTasks/updateTasks before the window sees the call):
  local files with `fs::copy`, remote ones streamed from `ssh cat` over the bridge's socket,
  one at a time and never into memory, at most 1 GB each and 30 s for the whole call. **A file
  that can't be copied refuses the whole ask**, naming the file. An unchanged local file asked
  again reuses its copy (key: tab, path, size, mtime).
- **`asset_id` is only maiTerm's.** Staging strips any the agent wrote before writing its own
  (an agent could otherwise put another tab's stored file on its card). The window's
  `parseBlocker` keeps it as `option.file.asset_id`.
- **The copies are `decision` assets**: not chat turns, not in the Files list, and not evicted
  while their question is open (`assets::pins`, read from every blocked row, parked ones too).
  Open questions may hold at most 4 GB (`MAX_PINNED_BYTES`) of the 10 GB store; an ask past
  that is refused, or later sends would be evicted as soon as they were stored. The rows a
  call re-asks don't count against it.
- **Unclaimed copies go first.** Rust copies before the window decides and can't see every way
  a call ends (a refused row inside `updateTasks`, a duplicate title on `createTasks`), so it
  doesn't try: a decision copy no open question names (answered, refused, replaced) is the
  first thing eviction takes, before any file the human was sent. While a call is in flight its
  copies are held (`assets::Held`, until the window answers), since the window saves the
  question only after it is called. A request dropped while copying deletes what it wrote.
  Remote files are copied again on each ask.
- **Time:** staging may take 30 s, and the window then gets what is left of the task tools'
  45 s, so the call still answers inside the agent's own 60 s.
- **A tab kept out of maiLink** gets no copies; the question and the named paths stand.
- **The human's answer typed back names the file**: `Answer: Take 3 (slower) — /m/take3.wav`,
  and the same per line for pick-several. The log line keeps just the label.
- **A Hive worker's question routed to its coordinator** shows the coordinator each option's
  file (and where to compare from), and tells it to open them and name the chosen path in its
  answer, which it writes in its own words.

### 3.1.3 A command for another agent's tab (2026-11-15)

A coordinator on a mesh asked the human to run a command meant for its peer (the peer's own
permission check had refused it). Run used the card's own tab, so the line was aimed at the
coordinator's session, and nothing on the card said which tab it was for.

An action blocker may now name that tab: `blocker.run_in`, the peer's name or handle exactly as
`sendToBridgedAgent` takes it. maiTerm resolves it at filing (`resolveRunIn` in
`claudeCode.svelte.ts`) and stores the TAB ID (`TaskBlocker.run_in`). **Only a tab the agent
can already message**: a mesh peer (the mesh's own resolver, ambiguity refused) or its live
bridge partner. Anything else is refused, and so is the agent's own tab. Any wider would let an
agent aim a command, run by the human's click, at a session it has nothing to do with.

- **The card says where, in maiTerm's words**: "For <tab> on <host>: Run runs it in that tab,
  not the asking agent's" (`BlockerCard`), from the tab itself, never the agent's text.
- **The card shows on that tab's corner too** (`waitingStore.byTab` files it under both tabs;
  the corner adds "Asked by <asker>" there), and that tab's strip badge counts it.
- **Run runs it there** (`runBlockerCommand`), by §3.1.2's rules applied to THAT tab: a
  one-line `! …` is typed into its Claude agent, anything else opens a new tab beside it, in its
  folder and on its host. If that tab is gone, Run refuses; it never falls back to another tab.
- **The asking agent is told.** On the `agent` path the output reached the peer, not the
  asker, so Run answers the question for the human: "Ran it from the card in <tab>'s tab: …
  <tab>'s agent saw the output, you did not" (`answerBlocker`, same stale guard). The `tab`
  path leaves the question open for "I've done it", as before.
- **The phone** gets `blocker.runIn` (maiLink 0.28): `run` there describes that tab.
- **It is judged when used, not only when filed** (`src/lib/tasks/runIn.ts`, `runInTarget`).
  The agent told after Run is the row's CURRENT carrier, and rows change hands (a claim, a
  release and reclaim, a duplicate, an import) while tab ids are re-minted by reloads. Keeping
  `run_in` right along every such path was tried, and each review found another path. So Run,
  the card's "For …" line and the second corner all ask one question: is that tab still a peer
  of whoever carries the task now? If not, the card says so, offers no Run, and Run refuses.
  At filing, `run_in` is accepted only on a row the caller carries (or takes in that update).
  An agent that later takes the task over takes the question over with it, as with every
  blocker: Run then tells the new carrier (if that tab is still its peer), not the filer.
- **It follows the tab's id where that is known**, so the common cases stay usable:
  `tasksStore.remapTab` (reload) and a workspace duplicate (`clone_workspace_with_id_mapping`)
  map it to the tab's new id. A Workspace Share import maps it through the import's tab map, and
  a peer outside the shared workspace gets an id no tab has.
- **The receipt is true about who heard**: told in the asking tab, passed to the Overlord to
  relay (no agent in that tab could take it), or nobody.

## 4. Workstreams

One agent tab is routinely asked to do two unrelated things. A **workstream** is a named
job inside a workspace ("Auth refactor", "DB migration"); the workspace is still the
project. Tasks with no workstream are loose — shown, dimmed, never hidden.

```rust
pub struct Workstream { id, name, normalized_name, created_at, updated_at }
// Task.workstream_id: Option<String>   — None = loose
```

Design decisions worth not re-litigating:

- **Not called a "task list."** In kanban a list *is* a column, and there are six of those.
  It also collides with the `listTasks` tool.
- **No `tab_id` on the workstream.** Assignment stays on the `Task`, where the
  release/remap machinery that survives tab-id churn already lives. Every task in a
  workstream shares a tab in practice, so the owner is derivable for display; a second
  source of tab truth would fight that machinery.
- **Agents pass a NAME, not an id.** Requiring a round trip before recording work would
  make the common case worse. `ensureWorkstream` creates-or-reuses, deduped on the same
  normalizer titles use, so one job can't become three spellings.
- **Empty workstreams are dropped on persist.** They exist only to group tasks; one with no
  members is a label with no referent, and agents' throwaway names would accumulate.
- **The dedup key includes the workstream.** "Write the tests" for auth and "write the
  tests" for the DB migration are two different pieces of work.

Imported and agent statuses map: `pending → todo`, `in_progress → active`,
`completed → done`, an explicit `backlog → backlog`, plus unmet `blocked_by` → `blocked`.

## 5. MCP surface

Four tools, batched to keep both token cost and round trips down. Registered for every
runtime; they ride the SSH bridge like every other maiterm tool.

```ts
listTasks({ scope?: 'tab' | 'workspace',     // default 'workspace'
            ready?: boolean, status?: TaskStatus[], limit?: number })
  → { workspace, scope, workstreams: [{ workstream: string|null, tasks: [...] }],
      truncated?: { shown, matched, detail }, all_workstreams?: string[],
      warnings?: string[] }

createTasks({ workstream?: string,           // default workstream NAME; created if new, reused if not
              tasks: [{ title, detail?, workstream?, status?, blocked_by?, assign_to_me?, blocker? }] })
  → { created: string[], workstream?, already_tracked?: string[],
      tasks: [{ id, title, status, workstream? }], warnings?: string[] }

updateTasks({ updates?: [{ id, status?, title?, detail?, note?, workstream?,
                           blocked_by?, block_on?, unblock_from?, blocker?, reviewer?,
                           assign_to?,                     // tab id | "me" | null
                           position? }],                   // "top" | "bottom" | task id to sit above
              workstreams?: [{ name, rename_to?, position? }],  // "first" | "last" | name to sit above
              auto_continue?: true, stop_after?: string })      // the CALLER's tab only
  → { updated: string[], missing?: string[], refused?: [{ id, reason, detail }],
      handoffs?: [...], review_moved?: [...], workstreams_updated?: string[],
      workstreams_refused?: [{ workstream, reason, detail }],
      auto_continue?: { on, stop_after?, detail } | { on, refused }, warnings?: string[] }

deleteTasks({ ids?: string[], workstreams?: string[] })     // names; all-or-nothing
  → { deleted: [{ id, title }], workstreams_removed?, workstreams_kept?,
      refused?: [{ id, title, reason, detail }], missing?, unknown_workstreams?,
      warnings?: string[] }
```

**Everything the panel does, an agent can do (2026-12-01).** An agent told to reorder its
workstreams had no way to, so `updateTasks` grew the panel's remaining arrangement actions,
in one tool rather than a new one (a new task tool needs registering in the timeout class,
the identity guard and the Hive allowlists):

- **`position`** on an update: `"top"` (the head of its workstream on its tab, under the
  Active row, as Move to top), `"bottom"`, or a task id on the same tab to sit directly above
  (joining that task's workstream, as a drop on a row). A task moved to another workstream
  without one goes to that workstream's end, as Move to workstream does. Pure:
  `placeTask` in `src/lib/tasks/runOrder.ts`.
- **`workstreams`**: rename (refused onto a name another workstream has) and place first,
  last, or above another. Workstream order is workspace-wide, as in the panel; the loose group
  always runs last. Applied after `updates`, so a workstream an update creates can be placed
  in the same call.
- **`auto_continue: true`** switches the caller's own queue on, and **`stop_after`** draws a
  stop line where there is none. Switching it off and moving or removing a line stay the
  human's: an agent that needs to stop ends its turn with its task Active (the queue pauses)
  or blocks the task with a question. Looks good / Needs changes stay the human's too.
- **Agents may move work across the stop line** (Darryl, 2026-12-01). The line is a plain
  line under its task: the panel shows exactly what will run, and an agent's reordering can
  lengthen or shorten that run. Two other designs were built and dropped because each kept
  leaking in review: per-change guards that refused an agent move putting work above the line,
  and a line that recorded the tasks above it when drawn (it drifted from the line the human
  saw after their own moves).

**Per-task `workstream` and unknown-key warnings (2026-11-24).** Because the MCP layer is
hand-rolled JSON-RPC with no runtime schema enforcement, an unknown key sent by an agent
(such as `notes` instead of `detail`, or `workstream` on a `createTasks` item before per-task
workstreams existed) was silently dropped while the call succeeded. Two fixes:

- `createTasks` now accepts `workstream` on each task item as well as at the top level
  (per-task wins; `""` or `null` overrides a top-level workstream to leave that task loose).
  Each returned task includes its `workstream` when grouped, and the top-level `workstream`
  is returned when every row in the call belongs to the same workstream.
- All four task tools inspect incoming arguments (including nested `blocker` and
  `blocker.options` objects, plus skipped array items missing `title`/`id`) via pure helpers
  in `src/lib/tasks/toolArgs.ts` and return a `warnings` list naming any ignored key with a
  "did you mean …?" hint where applicable — warning rather than refusing so older callers
  keep working while agents see immediately when a field was ignored.

### `detail` is the spec; `notes` is the log (2026-09-10)

`detail` is a whole-field replace, so an agent recording why something was blocked had to
read it, rewrite it, and destroy whatever reasoning was there. There was no other place for
it — `replyToOverlord` carries `blockers[]`, but that is a window-level escalation which
does not attach to the task, so **the board showed rows sitting in Blocked with nothing on
them saying why**. That is now the first thing a card's expansion shows.

`Task.notes: Vec<TaskNote{at, text, by}>`, appended via `updateTasks`'s `note`. Four
decisions:

- **A separate field, not a `detail` convention.** The two answer different questions and
  have different lifetimes: the spec is edited, the log is only ever added to.
- **Capped at `TASK_NOTE_CAP` (20), newest kept.** An agent in a retry loop appends forever,
  and the store persists a WHOLE workspace list on every task write — so an unbounded field
  is paid for by every unrelated write in the project too. Trimmed on append and again by
  Rust before disk, the same defense-in-depth as `normalized_title` and the status clamp.
- **`by` is stamped, never taken from the caller.** "The agent says it is blocked on the
  migration" and "I wrote that down" are different claims about the same row.
- **`listTasks` returns the TAIL, not the log.** Three notes at `scope: 'workspace'`, which
  carries every row in the project; the whole log at `scope: 'tab'`, where narrowing is
  already the ask and it costs nothing.

**`assign_to` (2026-09-10) — an agent could not assign anything, including to itself.**
The phone wrote `tab_id` through `board::UpdatePatch` and the side panel claimed and
unassigned, but MCP had no assignee field at all: no hand-off, no claiming an unassigned
row, no releasing one. The only route was a side effect — `createTasks` restating a title
so `findDuplicate` reclaimed the row — which is invisible in the tool description, works
only when `tab_id` is already null, and reads as "create" while doing "claim".

Three constraints:

- **The target must be a tab in the caller's workspace.** Reaching outside would put a row
  on a tab whose panel cannot show it (the panel reads one workspace's list) and whose
  close would never release it, since `releaseTab` looks for the tab that closed. Exactly
  the unreachable state `archive_tab`'s cross-workspace release exists to prevent.
- **Absent and `null` are different answers.** Absent leaves the assignee alone; `null`
  releases the row. Same rule the phone's patch already follows.
- **A refusal is reported, never swallowed.** `refused: [{id, reason, detail}]` — an agent
  that hands work to a tab and is told nothing believes the hand-off happened and stops
  tracking the task. The assignee is resolved before anything else in the update is
  applied, so a refused hand-off cannot half-write the rest of the same row.

#### Handing a task to another tab announces; it does not type

**An ordinary agent may not put text into another agent's terminal, and `assign_to` does not
change that.** `driveTab` is Overlord-only and `startTask` is human-only, both because
cross-tab injection carries the human's authority — a tab cannot tell an injected line from
something its human typed. An agent that could notify a peer directly would hold that
authority by writing one field of a task update, which is the cheapest imaginable route to
the most privileged act in the app.

So the assignment lands on the board (silent, always works) and the NOTICE goes to whoever
may act on it. `overlordStore.announceHandoff` raises a `task_handoff` escalation when there
is a supervisor — gated on the same three conditions `startTask`'s fallback uses (enabled,
an agent tab exists, target not exempt) — and the reply carries `handoffs: [{id, to, told,
detail}]` either way:

- `told: 'agent'` — the supervisor has it and will decide whether to drive the target.
- `told: 'nobody'` — **not a failure.** The row is assigned and visible on the board and in
  the target's own panel; nobody has been notified. The caller is told so in words, because
  the alternative is an agent that believes it delegated the work and stops tracking it.
  Same `sent ≠ done` rule as `recoverTab` and the phone's `accepted`/`confirmed`.

Claiming a row for yourself or releasing one raises nothing — announcing those would fire a
card every time an agent picked up its own work.

**A hand-off is the NET change of owner across the call, derived after the commit** — for
each row the call touched, the owner it had on entry against the owner it has now
(`isDelegation`). It is deliberately *not* accumulated per write, and that took three
rounds of review to get right, each finding the same class: a record written under one
condition and read under another.

- Recorded alongside the patch, a later refusal in the same iteration `continue`d past the
  write — so a **rejected** update still announced a hand-off. And because `announceHandoff`
  re-read the stored assignee, the escalation named whichever tab already owned the row
  while the reply's `handoffs` named the refused one.
- Moved after the write and keyed by task id, the entry was set but never cleared — so
  `[{T→B}, {T→null}]` in one batch announced a hand-off the same call had **undone**, with
  a receipt reading "the task is assigned to B and shows on its task panel" for a row
  sitting unclaimed. And `[{T→B}, {T→original owner}]` raised a card asking the supervisor
  to consider driving a tab about work it already held — where the single update
  `{T→original owner}` announces nothing, so batch and non-batch disagreed about identical
  final state.

A diff of before against after has nothing to go stale, so all three fall out as "the owner
did not change" without a case each. `announceHandoff` still takes the target it is
describing and refuses if the stored row disagrees — now a pure invariant check, since the
target is read from the committed list.

**`entryOwner` is built in one pass before the mutate, not inside the loop.** Same answer
either way, but inside the loop it needed an `if (!entryOwner.has(id))` guard, and that one
line was all that stood between it and the *intermediate* owner — which is precisely how
the previous revision announced a hand-off for a batch that netted back to where it
started. Outside the loop there is no intermediate state to read by accident.

Worth knowing if you touch this: `isDelegation` is unit-tested but `handleUpdateTasks`
is not, and the part that broke twice was the wiring, not the predicate. Rewiring `from` to
the intermediate owner would pass every existing test. Hence the structural fix above rather
than another test case — but a handler-level test over two or three batch shapes is what
this area actually wants if it is reopened.

**`from` and `to` are both normalized with `?? null`, and that is load-bearing.** `tab_id`
carries `skip_serializing_if = "Option::is_none"` in Rust, so a freshly hydrated row has
`tab_id === undefined`. Without matching normalization on both sides of the diff, every
touched unassigned row would compare `undefined !== null` and announce a hand-off to nobody
— the serde round-trip trap from the top-level CLAUDE.md, in a new place.

`listTasks` returns tasks **grouped by workstream** rather than flat — a flat list invites
an agent to treat two separate jobs as one, which is the thing workstreams exist to stop.

### Filters, and why the list is now bounded (2026-09-10)

`scope` was the only lever, so every call returned the whole project — and the project grows
without limit, since human-origin `done` rows are never swept.

- **`ready`** is the query the tool was always being asked for and could not answer: not
  retired, not parked, no unmet dependency, and yours or unassigned. The dependency part is
  the reason it belongs here rather than in the agent's head — an agent cannot tell whether
  a prerequisite on another tab has landed.
- **`status`** matches the **effective** lane, the one the board and this tool both show.
  Filtering the stored value would omit a task the same call reports as `blocked`.
- **`limit`** defaults to 100 (max 500), and **rows are ranked before they are cut**:
  active → blocked → review → todo → backlog → done → dropped. Cutting in stored order
  drops whatever happens to be last, routinely the task in flight, while a year of finished
  rows survives above it. `truncated: {shown, matched, detail}` appears only when something
  was left out and always carries the way to reach it — a silently short list is
  indistinguishable from a project with fewer tasks in it.
- **`all_workstreams`** rides along on any narrowed call. Grouping only names the jobs with
  rows in the answer, so an agent that filtered would mint a near-duplicate spelling of a
  workstream it could not see.

**Renaming a workstream needs no tool.** Move its tasks with `updateTasks`'s `workstream` in
one call; empty workstreams are dropped on persist (§4), so the old name disappears. A
dedicated tool would cost a schema in every agent's context for something one existing call
already does.

### Dependencies are legible, and edited one edge at a time (2026-09-10)

`blocked_by` was three defects wearing one field:

- **Raw ids.** `blocked_by: ["a3f8…"]` meant scanning the whole list to learn what the task
  waited on — and on a `scope: 'tab'` list the prerequisite is usually on another tab and
  not in the payload at all, so the id resolved to nothing the agent could see. It now comes
  back as `[{id, title, status, state}]`, where `state` is the part that decides anything:
  `met` finished, `waiting` live, `parked` off-list with an archived tab (still blocks),
  `gone` deleted (does not). `resolveBlockers` draws the parked/gone line in exactly the
  same place `hasUnmetDeps` does — if those two ever disagree, a task renders as blocked by
  something the dependency check has already released, or the reverse.
- **Whole-array replace only.** Two agents editing dependencies clobbered each other, since
  the store persists a whole workspace list per write (§8.2). `block_on` and `unblock_from`
  add and remove single edges. When all three arrive together `blocked_by` is the base and
  the incremental edits apply on top, rather than one silently winning.
- **No reverse edge.** Nothing answered "what is waiting on me", which is what an agent
  needs before it goes idle. `blocking` carries it, and is absent on the rows — almost all
  of them — that block nothing.

Two refusals, both because the alternative is an edge that lies. The rule lives in
`resolveEdges` (`src/lib/tasks/model.ts`), pure and unit-tested:

- **An unknown blocker id.** `hasUnmetDeps` treats an unresolvable id as met, so a typo'd id
  would record a dependency that does nothing while reading back as a real one. Parked ids
  are accepted: off the list, still blocking.
- **A self-edge.** Never met, so the row would sit in Blocked forever — and *no human
  control can free it*: both steppers, park and "Do it" are all disabled on a
  dependency-blocked row, and a drag writes the stored status while the effective one stays
  `blocked`. The human's only exits are deleting the task or getting the agent to send
  `unblock_from`.

Which ids get checked is the subtle part, and it was wrong in both directions at first:

- **Every id the update ASSERTS is validated** — `block_on`, and `blocked_by` too, since a
  whole-array replace asserts each of its members. Checking only `block_on` left the
  refusal bypassable through the sibling field three lines away.
- **Edges merely CARRIED OVER are not re-validated**, and must not be. `unblock_from` is
  how a row holding a bad edge gets repaired; refusing on the pre-existing edge would
  refuse the repair too and wedge the row permanently.

**A parked prerequisite is named, and the tab holding it comes with it.** `Tab.archived_tasks`
is off every list the tools read, so a blocker parked with an archived tab resolved to nothing
in the payload — an agent was told it was waiting on something it could neither see nor reach.
`parked_with: {tab_id, tab_name}` makes it actionable: `restoreArchivedTab` takes that id.
`workspacesStore.parkedTasks` is the accessor; `parkedTaskIds` stays for the lane logic, which
only ever needs "does this block".

The side panel's *waiting on* line had the same blind spot and one worse: it listed every
`blocked_by` title including finished ones ("waiting on X" about a prerequisite that had
landed), and a parked blocker fell through to its `|| 'a task that no longer exists'`
fallback — so a row rendered BLOCKED while the line under it said the thing blocking it was
gone. It goes through `resolveBlockers` now, so the panel and `listTasks` cannot disagree
about why a row is held.

**Both human surfaces explain a held row through one `explainBlocked` (2026-09-11).** They
had drifted, and the board's version was false: every dep-blocked card read *"It moves on its
own once that task is done"*, which cannot be true of a **retracted** prerequisite — that
work is never going to be done, so the card never clears and the reader was told to wait for
something nobody intends to do. The panel named the blocking row but never its lane, so
"waiting on Retry queue" read identically whether that row was active or dropped — opposite
facts for whoever decides what to do next. `explainBlocked` names the row AND its lane and
says plainly when a retraction means this will not resolve itself. `listTasks` had shipped
`blocked_by[].title` and `.status` to agents all along; the human was the only one guessing.

- All calls are scoped to the **calling tab's workspace** — a tab cannot read or write
  another project's tasks. Identity comes from the connection→tab affinity that
  `initSession` establishes, same as every other tab-scoped tool.
- `assign_to_me` defaults true on create, so an agent's own tasks land on its lane.
- **Statuses are coerced, not trusted.** The MCP layer is hand-rolled JSON-RPC; the
  declared enum is never enforced at runtime, and the priming explicitly asks agents to
  carry their own statuses across. A raw `"completed"` would render in no lane (lanes match
  by equality), never be swept, and read as permanently unfinished to the dependency check —
  wedging everything blocked on it. `coerceStatus` maps it at the handler and Rust clamps
  again before disk.
- **`deleteTasks` is guarded, not withheld (2026-10-04).** Deletion used to be human-only,
  as cheap insurance against an agent tidying away work it didn't understand. In practice
  it left an agent that had retracted a job it filed by mistake telling its human to go
  delete nine rows by hand — the tools could drop rows but never remove them, nor the
  workstream. The tool takes `ids` and/or `workstreams` (names; every row in each, after
  which the emptied workstream is pruned — the frontend copy via `pruneWorkstreams`, disk by
  `set_workspace_tasks`' own prune). The two risks the rule insured against are refused
  instead, and **a refusal deletes nothing** so a job is never left half on the board:
  - **another tab's in-flight work** (`another_tabs_work`) — that tab re-adds it on its next
    list re-send, and the agent's delete tells nobody (nothing types into a tab on an
    agent's say-so). Retired or unassigned rows on any tab may go;
  - **a prerequisite something unfinished still waits on** (`has_dependents`), including a
    dependent parked on an archived tab. `removeMany` strips the edge, which would release
    the dependent as met — the very back door `dropped` closes. Delete both together, or
    `unblock_from` first;
  - **maiTerm's reserved rows and a standing `Budget:` question** (`reserved`, 2026-10-25,
    `agentTaskDeleteRefusal`): deleting one would withdraw the human's question
    (docs/hive.md §10.3).

  A workstream that rows parked on an archived tab still point at survives the delete
  (`workstreams_kept`), matching Rust's prune — dropping it from the frontend copy alone
  would make the next whole-list persist delete it on disk.
- But a human deletion has to REACH the agent. `findDuplicate` only sees rows that exist,
  so a task the human removed comes straight back on the agent's next list re-send
  (re-prime, resume, compaction). Both delete paths — the board card and the side panel —
  route through `overlordStore.deleteTask`, which tells the owning tab directly when it is
  idle and hands the notice to the Overlord agent to relay when it isn't. See
  `docs/overlord.md` for why this is a notice rather than a directive, and why it is not a
  tombstone.

  **The direct notice is NOT gated on `overlord_enabled` (corrected 2026-09-10).** It was,
  on the reasoning that maiTerm must not type into a terminal for a supervisor the human
  switched off — but that is `startTask`'s reasoning, and `startTask` draws the opposite
  conclusion from it (§6): the human clicked delete, on the tab they were looking at, so
  this is the human speaking. Gating it meant that with Overlord off — most installs —
  deleting a task told the agent nothing and the row came straight back, which is the exact
  hole the notice exists to close, left open for everyone not running a supervisor. Only
  the RELAY is the supervisor's, gated on the same three conditions `startTask` uses
  (enabled, an agent tab exists, target not exempt).

### Priming (decided 2026-08-23: every agent tab)

`initSession` already appends an Overlord standing instruction when the window has an
Overlord workspace. It gains a task instruction on **every** agent tab, so task state is
consistent whether or not anyone is supervising:

> "Track multi-step work with the maiTerm task tools (`createTasks`/`updateTasks`) rather
> than your runtime's own todo list, so your human and this window's board can see it.
> Keep statuses current as you go.
>
> **If you already have a task or todo list for this project, migrate it now**: call
> `createTasks` once with the outstanding items (carry their current status across; skip
> anything already finished), then keep working from the maiTerm list."

The migration clause matters because `initSession` fires on **resume, fork and compact**,
not just on a fresh session — which is exactly when an agent is mid-project with a live
list. Without it, adoption waits for the agent's next multi-step task and everything
already in flight stays invisible to the human and the board. With it, a tab that resumes
into a half-finished plan publishes that plan on its first turn.

Three constraints on that clause:

- **Once, not every turn.** Re-priming on each compact must not re-create the same rows.
  The agent is told to migrate *outstanding* items, and the importer's dedup (§7.3,
  normalized title within a tab) is the mechanical backstop — the instruction alone is not
  relied on for correctness.
- **It overlaps the importer, deliberately.** For a Claude tab both paths can fire: the
  agent ports its list, and the importer mirrors the same store. They converge on the same
  dedup key, so the overlap is redundancy rather than duplication — and it is the only
  route at all for Codex and Gemini, which have no store to import from.
- **Finished work is not migrated.** Items already `completed` stay behind; porting them
  would fill a fresh board with history nobody asked for.

Gated on a `tasks_enabled` preference (default on) so it can be switched off wholesale.

## 6. Side panel

Mirrors the notes panel exactly — that pattern is proven and the muscle memory transfers.

- Component `src/lib/components/tasks/TasksPanel.svelte`, rendered in
  `SplitPane.svelte:183` beside `NotesPanel` (same `{#key activeTab.id}` guard).
- Visibility via `workspacesStore.toggleTasks(tabId)` / `isTasksVisible(tabId)`, copying
  `toggleNotes`/`isNotesVisible` (`workspaces.svelte.ts:2297`, `:2320`).
- Width persisted as a `tasks_width` preference, drag-resized from the left edge like
  `NotesPanel.svelte:198`.
- Keyboard: **Cmd+Shift+E** (Cmd+E is notes).

**Scope: THIS TAB'S WORK ONLY** (trimmed 2026-08-24). The panel answers one question —
"what am I doing here" — and hands every other question to the board.

Content: this tab's tasks grouped by workstream, click-to-edit title/detail, status
cycling, park/unpark, "Do it", claim/unassign, delete, a blocked-by indicator, and
`N parked` / `N done` / `N unclaimed` collapses. One closing line reports how many tasks
are **in flight on other tabs** — a pointer to the board, never a list, and never a raw
row count (that grew with every task the project ever finished, so it shouted loudest
when nothing was happening).

**Workstream headings are unconditional** (2026-09-01). They were hidden below two groups,
on the reasoning that a lone heading labels something with nothing to distinguish it from.
That treats a workstream as a *divider*; it is the name of the **job** the rows belong to,
and that is context the reader needs whether or not a second job is on screen — five rows
under no heading do not say which of your jobs this tab is on. Each heading carries its
visible-row count and its own **add** button, and hiding them also hid that button exactly
when a tab was doing one thing, which is most of the time.

### Adding a task

The inline "Add a task…" field is **gone** (`4edcf31`, `467d522`). It could carry only a
title, and it inferred the workstream — one job in flight and the task joined it, two or
more and it went loose — without ever showing which. Both outcomes were invisible at the
moment of typing, so you learned where a task went later, from the board. The inference
was never the bug; the silence was.

Adding is now a modal (`TaskAddModal.svelte`) carrying **title, description and starting
lane**, opened from either:

- a **workstream heading's `+`** — destination comes from which button was pressed, so
  nothing has to ask, which is what lets the no-picker rule survive; or
- the **panel header's `+`** — the always-available way in, using the same inference the
  old field used, with the destination now named in the modal's subtitle. It is not
  redundant with the heading buttons: a tab with no tasks has no groups, hence no headings
  and no buttons at all, and a tab whose rows are all done or all parked with those filters
  off is in the same state.

Only `todo` / `active` / `backlog` are offered. `blocked` needs something to be blocked on,
`review` needs something to review, and `done` is not a thing you create.

Two traps this created, both found by review:

- **`tasksStore.add` is idempotent by normalized title** and returns the existing row with
  a patch carrying neither `detail` nor, usually, `status`. Ignoring that return threw away
  everything the modal exists to collect — and worse than a no-op in the common case, since
  the button only appears with 2+ groups and one is usually *No workstream*: adding a title
  that matches a LOOSE row files **that** row into the named job, so it vanishes from one
  heading and reappears under another with no description, still in To-do. Compare ids;
  apply the lane either way; fill the description only when the row has none.
- **`autofocus` is not focus.** Svelte compiles it to a microtask that focuses only if
  `document.activeElement === body` — true when a mouse opened the modal (WebKit does not
  mouse-focus buttons), false from the keyboard, where the `+` keeps focus. That button is
  *outside* the backdrop, and the Escape handler is *on* the backdrop, so keyboard users got
  no typing, no Escape, and a mouse-only exit. Focus explicitly on rAF.

### Row actions, and the two axes they act on

`↥` / `↧` write **`Task.tab_id`** and nothing else. A task handed back stays in its lane and
merely stops belonging to this tab. Park writes **`Task.status`**. These are different axes,
and labelling the first "Hand back" described an intent rather than an effect — since it was
also the only control on the row writing ownership rather than status, it read as whichever
one you expected. It now says *"Unassign — drop this tab's claim… Stays in its current lane;
this is not the same as parking it."*

**"Do it"** moves the row to `active` and types a notice at the tab carrying it
(`overlordStore.startTask`), naming the task, its detail and its id. Two rules:

- It is **not** gated on `overlord_enabled`, unlike the delete notice. The human clicked it
  and the text goes to the tab they were looking at, so this is the human typing, not maiTerm
  acting for a supervisor that has been switched off. Only the relay-when-unreachable
  fallback belongs to Overlord, and it is skipped when there is no agent tab.
- The row reports **what actually reached the agent**. "Active on the board" and "the agent
  has been told" are different facts, and a button that implies the second while doing only
  the first is how a task sits Active for an hour with nobody working on it. The status moves
  either way: the human has said what they want, and that stays true whether or not a paste
  could land at that instant.
- **A busy agent is told at once (2026-10-19).** Every board notice — Do it, a blocker answer,
  a delete, "ask why it's blocked", a request outcome — goes through the one gate
  (`deliver_to_agent`, `src-tauri/src/mailink/draft_hold.rs`). An agent mid-turn takes it the
  way it takes the human's own typing. It is held, never refused, while a dialog is open or the
  human is typing or has a draft, and typed when that clears. Only a tab with no agent in it
  (exited, no terminal) falls back to the Overlord relay, and so does a held notice that is
  dropped after 30 minutes. The old rule waited for idle and handed a busy tab to the
  Overlord agent, whose `driveTab` refused it as busy too; a blocker answer was lost that way
  on 2026-10-19.

**All three are held while a prerequisite is unfinished.** They write the STORED status
while the row displays the EFFECTIVE one, so on a dependency-blocked row the chip does not
move: "Unpark — back to To-do" left it reading BLOCKED, and Do it told an agent to start work
whose prerequisite had not landed, with nothing on screen changing. This is verbatim what the
board already guards with `PINNED_WHY` — and unlike the board's steppers, Do it also emits a
terminal injection.

**So is the status chip (2026-09-11).** It was not on this list because it is not a row
*action* — it sits on the row's main line — and that is exactly how it stayed unguarded
after the three above were fixed. It had already been changed to step from the DISPLAYED
status, to stop it looking frozen; but `blocked` is in `FLOW_STATUSES`, so one click on a row
reading BLOCKED stored `review` and changed nothing on screen. When the prerequisite landed,
the task surfaced in **Review** having never been worked. Both readings share one flaw: a
control whose label cannot move must not move the value either. `cycleStatus` now refuses a
dependency-blocked row itself, not only via the `disabled` attribute, so a future keyboard
shortcut cannot reintroduce it.

**`N unclaimed` is not a scope violation, it is the only way a HUMAN reaches that work.**
The panel is the only surface a person has that writes `Task.tab_id` — the board reassigns
workstream and status and never the assignee. So without a claim control, a row released by
`releaseTab` when its tab closed would be unreadable, uneditable and undeletable from every
human surface, forever, while still inflating counts. (Since 2026-09-10 agents write it too,
via `updateTasks`'s `assign_to`. That does not retire this control: the row that strands here
is precisely the one no agent restates.)
Unclaimed work is also genuinely this panel's business: it is the pile you can pick up
*here*, not another tab's work. Collapsed by default; ↧ claims, ↥ unassigns. There is
deliberately no way to add **into** the unclaimed pile: every add claims for this tab, and a
row becomes unclaimed by being released from one or by outliving the tab that held it. That
group is also the one heading with no add button — it is an *assignment* bucket whose rows
come from every job at once, so no destination could be meant by pressing one.

Removed, and why: it also listed **the rest of the project**, offered a **workstream
picker** on every add, and a **per-row workstream dropdown**. All three are *organizing*
work, and organizing has a proper home now — the board
is indexed by workstream (`docs/overlord.md`), where a drag moves a task between jobs and
the whole window is legible at once. Reproducing that in a 280px dock made the panel a
worse board and buried the one list the tab actually needs.

The add modal is **not** that picker returning: it never asks where the task goes, it
*states* it, because the destination came from which button opened it.

`effectiveStatus` still resolves against the whole workspace list, since a prerequisite
can live on another tab; that list is simply never rendered.

### Run order, the row menu and auto-continue (2026-11-29)

Full design and decisions: `docs/tasks-run-order.md`. What changed in this panel:

- **The panel is the run order.** Workstreams render in their STORED order (the loose group
  last), no longer alphabetically; tasks in the workspace list's order. Rows the queue would
  start are numbered; rows it walks past show `↷` and say why (the agent's review,
  Blocked, waiting on a prerequisite). Done work the agent asked the human to look at is not
  in review: it is Done with a "Check it" strip, Looks good / Needs changes (tasks-run-order.md §6.5). The order logic is pure, in `src/lib/tasks/runOrder.ts`,
  shared by the panel and the engine so they cannot disagree about what is next.
- **The row strip is gone.** Park, Do it, unassign, delete and the origin glyph moved into ONE
  menu (`ContextMenu`, opened by right-click, `⋯` or Shift+F10). The status chip no longer
  cycles on click; status is a "Set status" submenu. The guards are the ones the buttons had: a
  dependency-blocked row cannot be started, parked or have its status set. Age and origin show
  in the expanded detail.
- **The panel now organizes.** This reverses the 2026-08-24 trim ("organizing belongs to the
  board") on purpose: once the list is the order the agent works in, arranging it is this tab's
  business. Drag (pointer events, committed once on release) reorders rows, moves them between
  workstreams, reorders workstream blocks, and starts a new workstream from a drop zone; rows
  can be multi-selected (Shift/Cmd-click). Every move goes through `tasksStore.moveTasks` /
  `moveWorkstream`, which splice the WHOLE workspace vector and move only the dragged rows.
  Workstream order is workspace-wide, so reordering in one tab's panel reorders it for all.
- **New workstreams are named before they exist.** The name is typed in place first and the
  workstream created then (`ensureWorkstream`), because `ensureWorkstream` dedupes by name and
  a placeholder would collide. An empty heading made here stays component-only until a row
  lands in it: Rust drops a workstream with no tasks when it saves.
- **Send to tab** (menu, selection bar, or a drag onto a tab in the strip, found by its
  `data-tab-id`) writes `tab_id`, puts each row last in ITS workstream on that tab (it keeps
  its workstream, so where it runs depends on that workstream's place; never an Active row), and types a
  short notice into its agent through `overlordStore.tellTab`. That is the HUMAN's act, like Do
  it, so it carries their authority; an agent's `assign_to` still only announces (§5). Same
  workspace only; never a Hive or service tab.
- **Auto-continue** is the header switch. `stores/autoContinue.svelte.ts` advances on the
  `agent-hook-stop` EDGE (never the idle level; not on `error` or `gate_held`), at most once per
  turn (re-armed by `agent-hook-user-prompt`), through `overlordStore.queueTask`, which moves the
  row to Active only once the notice went through or is held. The stop line is
  `Tab.stop_after`; it is drawn under its task and dragged like a row.

## 7. As built

| Stage | Commits |
|---|---|
| Model + storage (`Task` on `Workspace`, migration off `WindowData`, commands, TS mirrors) | `8b4e7ff` |
| Store + cutover (`tasks.svelte.ts`, `model.ts`; Overlord becomes a consumer; `OverlordTask` pruned) | `73b4b23` |
| MCP tools + priming (incl. the migration clause) | `c0b2b3f` |
| Review fixes (eight defects across S1/S2) | `f699d91` |
| Side panel | `39b5545` |
| Overlord signals retargeted | `c499420` |
| Review fixes (five defects across S3) | `50dd2e3` |
| Workstreams + the backlog redefinition | `93c8388` |
| Board: strips, drag/drop, readable descriptions | `0092900` |
| Board re-indexed by workstream (index + one board) | `e585821` |
| Side panel trimmed back to this-tab-only | `00afb21` |

The importer landed with the cutover rather than as its own stage: once Overlord stopped
owning the rows, `syncMirrorTasks` writing `origin: 'imported'` into the store *was* the
importer.

### Migration

`migrate_app_data` drains `WindowData.overlord_tasks` onto the workspace named by each
row's `workspace_id`; the field is deserialize-only raw JSON, so the next save clears it
and the pass cannot run twice. Two details that matter:

- Legacy `origin: "agent"` rows are relabelled **`imported`**. That origin has been
  redefined as MCP-created work, and the importer only retires `imported` — a mislabelled
  mirror could never be closed out and would age into a permanent false "stale" card
  driving `task_stale` rules.
- A row missing any required field is dropped rather than given a fabricated timestamp.
  `updated_at` is exactly what the staleness rules read, so inventing one hands the row a
  bogus age.

## 8. Open questions

1. **Cross-workspace view.** Resolved per-window (`e585821`): the board is indexed by
   workstream across every workspace in the window, and its "Everything" entry is the
   flat aggregate. Workstream is now the navigation axis, so workspace is a grouping
   header in the index rather than a level you walk through. A *cross-window* view is
   still deferred — task state is per-window, like the rest of the Overlord engine.
2. **Conflict handling.** Two agents in one workspace updating the same task is possible
   but rare; last-write-wins, with `updated_at` making it visible. Note the store persists
   a *whole workspace list* per write, so a writer working from a stale in-memory copy
   overwrites concurrent rows — every mutation path reads and commits synchronously, which
   is what keeps that safe. Anything that mutates after an `await` must re-read first.
3. **Importer collisions.** Resolved: `findDuplicate` (normalized title, scoped to the tab,
   falling back to unclaimed backlog rows) is shared by the importer and `createTasks`, and
   the `origin` rule above decides who may then edit the row.
4. **A tab moved between workspaces (or windows).** Resolved: `move_tab_to_workspace` and
   `move_tab_to_window` carry the moved tab's tasks and referenced workstreams across
   (`extract_tab_tasks` / `ingest_tab_tasks` in `commands/tasks.rs`), merging workstreams by
   normalized name, keeping source workstreams still referenced by remaining or archived tasks,
   and retargeting unmet `when_task_done` follow-ups (`retarget_task_follow_ups`). Same-window
   moves preserve `blocked_by` edges intact — dependency checks (`effectiveStatus`,
   `explainBlocked`, `listTasks`, `deleteTasks`, `autoContinue`, and `mailink::board`) resolve
   across all workspaces in the window so moving a tab never prematurely unblocks downstream
   work; cross-window moves prune cross-window `blocked_by` edges (on moved, remaining,
   archived, and other source-window workspaces). Each workspace carries an in-memory
   `task_rev: u64` bumped on Rust-side writes (moves, phone/maiLink, Hive): `set_workspace_tasks`
   checks `expected_rev` and refuses stale whole-list clobbers, `move_tab_to_workspace` /
   `move_tab_to_window` return the authoritative post-move lists + `rev` directly (with zero
   pre-invoke frontend mutations), and `move_tab_to_window` pushes the target workspace's list
   + `rev` immediately via `mailink-tasks-changed`.

## 9. Rejected

| Rejected | Why |
|---|---|
| Keep mirroring each runtime's private store | Three formats, one undocumented and moving, one scrape-only, one absent. Read-only ceiling. Three silent failures in two days. |
| JSON file the agent reads/writes directly | Wrong host for SSH tabs; needs write reconciliation over the tunnel; no validation or atomicity. Speed advantage is irrelevant next to a model turn. |
| Tasks on `WindowData` (status quo) | A workspace is the project. Window-scoped tasks don't survive moves and don't travel with an exported workspace. |
| Exposing task deletion over MCP | ~~An agent tidying away work it didn't understand is unrecoverable. `done` is enough.~~ Reversed 2026-10-04: it wasn't enough — an agent could retract a mistaken job but not remove it, and handed the cleanup to the human. Shipped as a guarded `deleteTasks` (§5). |
| Per-tab task storage | Tabs are ephemeral (reload mints a new id); projects are not. Tabs are an *assignee*, not an owner. |
