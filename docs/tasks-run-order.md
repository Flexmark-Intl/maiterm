# Tasks run order and auto-continue (2026-11-29; steps 1–6 built, not yet tried live)

As built, it differs from the plan below in these ways:
- The row menu says **Move to top** (not "Run next": loose rows always run last, so for them
  "next" would have been untrue), and the workstream menu carries **Run this workstream next**.
- Send to tab has no Undo (the notice is already typed), and the selection bar has no Park
  (the row menu's Park acts on the selection). An Active row can't be sent. A sent row keeps
  its workstream and goes last in it on the other tab, which is not necessarily the end of
  that tab's list; the notice says so.
- A held next-task notice (a draft or dialog in the way) leaves the row To-do until it is
  typed; only then does it go Active, and only if it is still that tab's To-do (the human may
  have finished, dropped or sent it meanwhile). While one is held the engine sends nothing
  else to that tab, switch flipped or not; the notice's own typed/dropped outcome releases it.

docs/tasks.md §6 "Run order, the row menu and auto-continue" is the as-built summary.

**2026-11-30: "Review: you" is gone (§6.5).** Review held up whatever depended on the row and
left the human with nothing to press once they had looked. Review is now only the agent's; work
for the human's look is Done with a "Check it" flag (Looks good / Needs changes), and a second
agent review is a decision card. Where §1–§8 below say "Review: you" or `reviewer: "human"`
waits in review, §6.5 overrides them.

The tab tasks panel becomes the list the agent works through, top to bottom. Four parts:

1. **One row menu** in place of the strip of glyph buttons on every row.
2. **Ordering**: drag tasks and workstreams, make workstreams from the panel, send work to
   another tab.
3. **Two kinds of review**: `Review: you` (only the human can judge it) and `Review: agent`
   (the agent checks its own work with fresh-eyes reviewers, per workstream).
4. **Auto-continue**: a per-tab switch. Each time the agent's turn ends with nothing Active,
   maiTerm hands it the next runnable task, up to a stop line the human places.

Mock and rationale: the "Tasks Run Order" artifact (the human has the link). Where it and this
file differ, this file wins.

## 1. Decisions (Darryl, 2026-11-29)

| Question | Decision |
|---|---|
| Does Review count as finished for the queue? | Yes. The queue moves on; the row stays visible. |
| Agent's task blocked on a question | The queue skips ahead; the task rejoins when answered. |
| Name | Auto-continue. |
| Drag a row onto a tab in the tab strip | Sends it there (same as the menu's Send to tab). |
| When the review pass runs | When each **workstream** finishes (nothing left to start in it), or the stop line is reached inside it. |
| Default reviewer | **agent**. The priming tells the agent to mark the task done with `reviewer: "human"` when it cannot check the work itself (§6.5: Check it). |
| Review for the human (2026-11-30) | Not a review lane. Done with a Check it flag; nothing waits on it. A second agent review is a decision card. |
| "Review now" without auto-continue | Yes, on the workstream menu. |
| Workstreams in parallel | Out of scope: asking an agent to propose a Hive for the pending tasks already does it. |

Overlapping the next task with running reviewers (§7): yes, after steps 1–5 work. The phone
(§8): full controls in v1.

## 2. Facts this plan rests on (read 2026-11-29)

- **Order is the stored `Vec`.** No rank field; `tasksStore.reorder` / `mutate` replace the
  list; `persist` (`stores/tasks.svelte.ts:26`) writes tasks AND workstreams through
  `setWorkspaceTasks`; nothing in `commands/tasks.rs` or `tasks/model.ts` sorts.
  **Still to verify before step 2**: the importer tick and every `mutate` caller
  (`claudeCode.svelte.ts:2299`, `overlord.svelte.ts:2468/2493/2568`) keep relative order.
- **Workstreams display alphabetically** (`TasksPanel.svelte` `groups`, the `.sort`). Their
  stored list order is creation order. Rust drops empty workstreams on persist.
- **The panel shows only this tab's rows**, with Active rows lifted into "Active now". A drag
  must splice into the WHOLE workspace vector, moving only the dragged rows, never another
  tab's.
- **`startTask` (`overlord.svelte.ts:3719`) is human-only and moves the status before
  anything is delivered**, then may relay to the Overlord. Auto-continue must not reuse it as
  is (§6.3).
- **Turn end** is `agent-hook-stop` (`agentState.svelte.ts:606`). `gate_held` means a
  background subagent's permission prompt outlives the turn, and `error` is a failed turn
  (API error, usage limit). `idle_prompt` (`:651`) also sets idle but is NOT a turn end.
- **Handing a task to another tab announces; it does not type** (docs/tasks.md §5) — for an
  AGENT's `assign_to`. A HUMAN's Send to tab carries the human's authority, like Do it.

## 3. Step 1: the row menu (frontend only)

`TasksPanel.svelte`:

- Row shows: grip (hover), run number, title, a chip only for Blocked / Review: you / Review:
  agent. The status chip stops cycling on click; status changes move into the menu.
- One menu, opened by right-click, `⋯` on hover, Shift+F10 / ContextMenu on a focused row:
  Start now, Run next, Stop after this · Send to tab ▸, Move to workstream ▸ (with New
  workstream…), Mark for review ▸ (you / agent) · Park/Unpark, Unassign, Delete (confirm
  inside the menu). Every item is words; no `title=` tooltips (use `Tooltip.svelte` where any
  tooltip remains).
- The guards the old buttons had carry over verbatim: Start/Park held while a prerequisite is
  unfinished (`hasUnmetDeps`), a dropped row offers Restore, unclaimed rows offer Claim.
- The unclaimed / parked / done / dropped toggles move to a footer.
- Menu component: reuse an existing context-menu component if the app has one (check the tab
  strip and the Files column first); otherwise one small shared component, since the
  workstream heading needs the same menu.

## 4. Step 2: ordering and workstreams

- **Workstream order = stored list order.** Replace the alphabetical sort with list order;
  loose ("No workstream") stays last. New `tasksStore.reorderWorkstreams(ws, ids)` +
  `persist`. Agent-created workstreams append, so they land after the human's order.
- **Drag** (pointer events, not HTML5 DnD, matching the Files column's ghost-line approach):
  reorder within a workstream, move between workstreams, reorder workstream blocks by their
  heading. Alt+↑/↓ moves a focused row. Drop indicator is a line; commit once on drop.
- **Multi-select**: Shift/Cmd-click; a bar offers Group into new workstream, Send to tab, Park;
  the row menu acts on the selection.
- **New workstream**: from the drag drop zone under the list, the selection bar, the row menu,
  and + ▸ New workstream in the header. Rename by double-click on a heading (uses the existing
  `renameWorkstream`). Renaming "No workstream" creates a workstream and moves the loose rows
  into it.
- **An empty heading made in the panel is component state** until a task joins it (Rust prunes
  empty workstreams on persist; don't fight that).
- `listTasks` already returns rows in list order; the priming line gains one sentence: "the
  order of your list is the order to work in."

## 5. Step 3: send to tab

- Targets: agent tabs in the SAME workspace, minus strip-hidden tabs (`isStripHidden`: Hive,
  services) and the tab itself. Cross-workspace is out of scope.
- Writes `tab_id` (and appends to the end of the target's order). Because the HUMAN pressed
  it, a short notice is typed into the target through `deliverHuman`, the way Do it is:
  "Your human handed you a task: <title> (id …). It's at the end of your list." It does not
  start it. The receipt says what reached the agent, with the same `told` wording Do it uses.
- Drag onto a tab in `TerminalTabs`: the tab strip becomes a drop target only while a task
  drag is in progress. Workstream menu: Send workstream to tab (all its unfinished rows).
- Undo on the toast restores the previous `tab_id`s.

## 6. Steps 4–5: review kinds and auto-continue

### 6.1 Data

- `Task.reviewer: String` — `""` | `"human"` | `"agent"`, `#[serde(default)]`, a string never an
  enum (memory: serde-enum-variant-downgrade-wipe). **An empty value means plain review that
  waits for the human**, so rows already in Review before this ships are never swept into an
  agent review pass. `"agent"` is STAMPED when a task moves into `review` without a reviewer
  (MCP `updateTasks` and the panel), per the decided default.
- `Task.review_rounds: u32`, `serde(default)`. Incremented when an agent review sends a task
  back to `todo` or `active`. A second agent review of the same task is turned into `reviewer: "human"`
  by maiTerm, so an agent can't loop on its own reviews.
- `Tab.auto_continue: bool` and `Tab.stop_after: Option<String>` (task id), `serde(default)`.
  Reload carries them (whole-record carry). Duplicate / clone clears both
  (`clone_workspace_with_id_mapping`, `duplicateTab`). Not in the share allowlist (default).
- TS mirrors in `tauri/types.ts`; `cargo check --tests` after the schema change.

### 6.2 MCP and priming

- `updateTasks` accepts `reviewer`; `listTasks` returns it.
- `updateTasks` also arranges the list as the panel does (2026-12-01, docs/tasks.md §5): a task's
  `position`, `workstreams` rename/order, and `auto_continue: true` / `stop_after` on the caller's
  own tab. Off, and moving or removing a stop line, are the human's.
- Priming explains: list order is run order; moving to Review defaults to agent review; set
  `reviewer: "human"` when the work needs a person (a UI to look at, a decision, a real host).
- Remember MCP runs against the INSTALLED build: live testing of agent behaviour needs a deploy.

### 6.3 The engine (`stores/autoContinue.svelte.ts`)

Pure decisions in `src/lib/tasks/model.ts` (unit-tested): `runOrder(tabTasks, workstreams)`,
`nextRunnable(order, stopAfter)` (skips blocked, dependency-held, parked, dropped, review;
returns null at the stop line), `workstreamFinished(order, wsId)`.

- **Fires on the `agent-hook-stop` EDGE**, never on the idle level, only when `!error &&
  !gate_held`, and only for this window's tabs with `auto_continue` on, not strip-hidden, not
  in a suspended workspace. A persisted "on" therefore does nothing at launch until a turn ends.
- **At most one advance per stop**: key by tab + the stop event (hook events can arrive twice).
- On a stop: if the tab still has an Active task, do nothing and show "Paused: the agent
  stopped with ‹title› still Active" in the panel. No nagging.
- Otherwise, in order: if the workstream of the task that just left Active is finished and has
  `reviewer: "agent"` rows → send the **review notice** (§6.4). Else if the stop line was reached
  → stop. Else `nextRunnable` → send the **next-task notice**. Else, if a review notice was the last thing sent and its rows are still in review, wait one turn end for background reviewers (§7). Else → queue finished, naming what is still in review.
- **Turning the switch on at an idle agent with nothing Active starts the first task at once**
  (no stop is coming). Turning it on mid-turn waits for the turn to end.
- **Delivery**: a new `overlordStore.queueTask(id)` beside `startTask`, sharing
  `deliverHuman` but: no Overlord relay, and the status moves to Active only when the notice
  was delivered or is held. If it is dropped or the tab is unreachable, auto-continue switches
  itself off with a panel line saying why. The ledger records it as `auto_continue`.
- **Stopping**: switch off, clear `stop_after`, toast "Stopped at your line" / "Queue finished"
  plus the count waiting for your review, via `dispatch()` with `source.tabId` (so mute works).

### 6.4 Notices

Framed so the agent knows where they came from, e.g. `⟦QUEUE⟧`:

- Next task: the title, detail, id, and "N more before the stop line". "Finish anything in
  progress first" is not needed (it only fires with nothing Active).
- Review pass: the workstream name and its `reviewer: "agent"` tasks with ids; review each
  with a reviewer that hasn't seen the work (in Claude, parallel subagents); record each result
  on its task — Done, back to To-do with the finding as a note, or `reviewer: "human"`.
- A fix sent back to To-do sits in an earlier workstream, so walking from the top takes fixes
  first with no special case.

### 6.5 Check it, instead of Review: you (Darryl, 2026-11-30)

"Review: you" stopped progression (a task depending on the row read Blocked, and the queue
skipped it) and wasn't really a review: once the human had looked there was nothing to press
but Set status. So:

- **Review is only the agent's.** `review` + `reviewer: "agent"` is unchanged.
- **Work for the human's look is Done + `Task.awaiting_check`** (Rust `serde(default)`, TS
  `awaiting_check?`). Done counts as done everywhere: prerequisites, the queue, the board's
  lanes. The agent asks for it with `status: "done", reviewer: "human"`; `status: "review",
  reviewer: "human"` (the old ask) and a plain `review` on a row declared `reviewer: "human"`
  land the same way, and the reply's `review_moved` tells the agent. One rule,
  `settleReviewer` (`src/lib/tasks/reviewer.ts`), for the MCP tools and the panel; Rust's
  `Task::migrate_review_for_human` moved rows already in Review: you to flagged Done rows
  once, on load, outside Hives (a Hive worker's report is `review` with no reviewer until the
  queen lands it, and must stay unmet for its dependents). Rust never changes a lane at the
  save gate, where the frontend's copy would not hear of it; it only drops the flag from a row
  that is not Done (`settle_check`). A share file from an older build gets the same conversion on import
  (`share/mod.rs`): its rows never pass through the load migration.
- **The row**: a green strip under it, "Done · the agent asked you to check it", with **Looks
  good** (the flag comes off) and **Needs changes…** (a note box; Send back puts the task back
  in To-do with "Needs changes: …" as the human's note, first in the tab's run order, and tells
  the agent — or, with auto-continue on, leaves it to the queue, starting it at once if the
  agent is idle). The same two are at the top of the row menu. A flagged row shows even while
  Done rows are hidden. Both live in `src/lib/stores/taskCheck.ts`, shared with the phone's
  `POST /tasks/{id}/check` (maiLink 0.35).
- **A second agent review** (a round already counted) becomes a `decision` blocker on the task:
  "Ship it" / "Flag it for me to check" / "Drop it", answered like any other and typed back to
  the agent, which acts on it. It holds only that task; the queue skips ahead.
- The queue's finish message counts "N for you to check" instead of "waiting for your review".
- **A human's own lane move is not the agent's rule** (`settleHumanStatus`, Rust
  `set_status_by_human` for the phone): Review from the panel, board or phone is the agent's
  review, a human move never counts a review round or raises the decision card, and a human's
  own Done is never flagged for their own check. An agent re-sending its list does not re-flag
  a Done row the human already cleared.

### 6.6 The stop line records its run (Darryl, 2026-12-01)

> **Status (2026-12-01, unpushed): under reconsideration.** Review of the built version found
> four cases where the drawn line and the recorded run disagree after the HUMAN's own moves
> (moving the line's task with Alt+arrows/Move to top/drag; a run task moved down once the
> line's task is deleted; Move to top moving a whole workstream lets an agent-placed task in;
> Tab after keyboard focus). Two definitions of the run (a set, and a line under a task) keep
> drifting. Darryl is choosing between: a plain positional line with ONE outcome check on
> every agent task call (undo + refuse if more work lands above any tab's line), letting
> agents cross the line, or patching these cases. Read the board task "Decide how the stop
> line holds against agent changes" before changing this.

Once agents could reorder their own list (`updateTasks` `position`/`workstreams`), a line
keyed only by the task it sits under stopped bounding anything: moving tasks across it,
adding one above it or deleting its task all let the queue run further than the human
drew. Guarding each kind of change was tried and kept leaking, so the line now carries its
run.

- `Tab.stop_scope: Vec<String>` (`serde(default)`, travels with `stop_after`, cleared with
  it, moved on reload, empty on duplicate): the task ids at or above the line in run order
  when it was drawn (`scopeAt`).
- The queue starts only those, in today's order (`runScope`): nothing an agent adds or moves
  joins the run, and a run whose line task was deleted still holds (the panel draws the line
  under the last task of the run).
- Every way of drawing a line records it (`autoContinueStore.setStopAfter`: the panel, the
  phone, an agent's first line).
- The human's own placements change the run task by task (`humanPlaced` → `placeInScope`):
  a task they move (drag, Move to top, Alt+arrows, Move to workstream, a workstream's order),
  add, or send back with Needs changes joins the run if it lands above the drawn line and
  leaves it if below. Only what they touched: re-recording everything above the line at
  their next move let in whatever an agent had put there meanwhile (review, 2026-12-01).
  The drawn line is under its task, or under the last task of the run once that is deleted
  (`lineIndex`), and both the panel and `placeInScope` use that one place.
- A line saved before this has no scope and bounds by position, as before.

## 7. Step 6: start the next task while reviewers run

**Decided 2026-11-29: yes, after steps 1–5 work.** The review notice asks the agent to commit,
start its reviewers in the background against that commit, and end its turn; the turn-end then
advances to the next workstream.

**Built 2026-11-29.** Checked live in tauri:dev with Claude Code 2.1.332: Claude fires Stop
(no `gate_held`) when it ends a turn with a reviewer subagent still running in the background,
then fires another Stop after it has handled that reviewer's report. So:
- The commit-and-background wording goes into the review notice only when something else is
  left to start in this run. With nothing left, the agent may as well wait for its reviewers.
- That first turn end advances to the next workstream as usual.
- If nothing is left and the review notice was the last thing sent, the queue waits one turn
  end ("Waiting for the agent's review of N tasks") for the background reviewers' report. It
  finishes at the next turn end either way, and the message says how many are still in the
  agent's review. It waits only once: a row the agent never settles must not keep the queue on
  forever. Before this rule, the queue said "Queue finished" in the middle of the review.
- A row stays "asked" only while it is in `Review: agent`. The engine forgets it the moment
  any writer moves it out (the agent, the panel, the phone). A watcher on the task store does
  this, rather than a check at turn ends, so a row that comes back gets a fresh pass. What
  stops review loops is `settleReviewer`: an agent review that sends a row back to work
  (To-do or Active) counts a round, and the row's next review is `Review: you`.
- A review that sends a row back to To-do makes it runnable again, in its place in the run
  order.

## 8. Step 7: phone

**Decided 2026-11-29: full phone controls in v1.** One protocol bump (docs/mailink-protocol.md
§13.5) carrying all of it, specced in that doc's §13 before building:

- Tasks carry `reviewer` (`""` | `"human"` | `"agent"`), served in run order.
- `Chat` carries `autoContinue` (bool) and `stopAfter` (task id or null), and the panel's
  paused/stopped reason as text.
- `POST /chats/{tabId}/auto-continue {on}` and `POST /chats/{tabId}/stop-after {taskId|null}`.
  Both go to the window that holds the tab (`mailink/rpc.rs`) and emit a frontend event
  (memory: maiLink backend mutation needs a frontend event); refused for a Hive or service tab.
  Turning it on from the phone follows §6.3 exactly, including starting the first task at an
  idle agent.
- A doorbell kind for "queue finished / stopped at your line", gated by mute like every push.
- The phone app (its own repo) needs the matching UI; the desktop side ships first, and an
  older phone simply ignores the new fields.

**Desktop side built 2026-11-29 as maiLink 0.32** (docs/mailink-protocol.md §13.6): the routes
cross into the owning window (`autoContinue.set` / `autoContinue.stopAfter` in
`stores/mailinkRequests.ts`), the paused/stopped reason is published to Rust
(`stores/queueNotes.svelte.ts` → `mailink/queue.rs`), and the engine's `stop()` rings the
`queue` doorbell. Not yet tried with a phone.

## 9. Docs and tests

- docs/tasks.md §3 (fields), §6 (panel), CLAUDE.md data-model lines for the new Tab fields.
- Vitest for the model functions; Rust tests for the serde defaults and the duplicate clear.
- Live: a real queue of three tasks across two workstreams in a dev tab, auto-continue on,
  confirm one advance per stop, the review pass at the workstream boundary, and the stop line.
